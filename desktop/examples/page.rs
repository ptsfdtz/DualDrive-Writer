//! Estimate one A4 page offline. No serial connection and no executable job.
use dualdrive_writer::{
    handwriting::{EM, Layout, layout, svg},
    machine::PAIR_PERIOD,
    motion::{CENTER, Rates},
    trajectory::{Action, Line, Order, Timing, plan, plan_strokes},
};
use std::{fs, path::PathBuf};

// Mean of 10 actual transitions in fast2_95_16.csv. Excludes the initial
// pen-up confirmation and the preceding XY stability check.
const Z_MS: f64 = 282.3725;
const HELP: &str = "page [--text UTF8.txt] [--travel mm/s] [--write mm/s] [--switch-ms ms | --overlap-ms ms [--travel-extra-ms ms]] [--xy-factor F] [--tolerance-mm 0..0.2] [--join-mm 0..1.5] [--svg path.svg]
仅离线估时。默认 25 列 × 32 行、800 个汉字、250/100 mm/s。空白不占格，缺字会报错。
--switch-ms 是串行时单次抬笔或落笔耗时。--overlap-ms 是并行时从上一笔结束到下一笔开始的最短总时长，含抬落、空移和等待。
--travel-extra-ms 是每次空移无法与 XY 重叠的起笔与收尾总耗时，仅用于并行模式，默认 0。
--xy-factor 为 XY 实测时间与逐段取整时间的比值，默认 1，至少为 1。
--join-mm 允许同字内短距离连写，默认 0 表示逐笔书写。--svg 可导出 A4 纵向实际规划笔迹。";

struct Options {
    file: PathBuf,
    rates: Rates,
    switch_ms: f64,
    overlap_ms: Option<f64>,
    travel_extra_ms: f64,
    xy_factor: f64,
    tolerance: f32,
    join_mm: Option<f32>,
    svg: Option<PathBuf>,
}

fn resources() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let local = parent.join("hanzi");
        if local.join("medians.tsv").is_file() {
            return local;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../import/hanzi")
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        file: resources().join("sample.txt"),
        rates: Rates::FAST,
        switch_ms: Z_MS,
        overlap_ms: None,
        travel_extra_ms: 0.,
        xy_factor: 1.,
        tolerance: 0.08,
        join_mm: None,
        svg: None,
    };
    let mut seen = std::collections::HashSet::new();
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err(HELP.into());
        };
        if !seen.insert(flag.as_str()) {
            return Err(HELP.into());
        }
        match flag.as_str() {
            "--text" => o.file = value.into(),
            "--travel" => o.rates.travel = value.parse().map_err(|_| HELP)?,
            "--write" => o.rates.writing = value.parse().map_err(|_| HELP)?,
            "--switch-ms" => o.switch_ms = value.parse().map_err(|_| HELP)?,
            "--overlap-ms" => o.overlap_ms = Some(value.parse().map_err(|_| HELP)?),
            "--travel-extra-ms" => o.travel_extra_ms = value.parse().map_err(|_| HELP)?,
            "--xy-factor" => o.xy_factor = value.parse().map_err(|_| HELP)?,
            "--tolerance-mm" => o.tolerance = value.parse().map_err(|_| HELP)?,
            "--join-mm" => o.join_mm = Some(value.parse().map_err(|_| HELP)?),
            "--svg" => o.svg = Some(value.into()),
            _ => return Err(HELP.into()),
        }
    }
    if !o.rates.valid(Rates::LIVE_MAX)
        || !(0.0..=0.2).contains(&o.tolerance)
        || o.join_mm.is_some_and(|gap| !(0.0..=1.5).contains(&gap))
        || o.svg.as_ref().is_some_and(|path| {
            path == &o.file
                || !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        })
        || !o.switch_ms.is_finite()
        || o.switch_ms < 0.
        || o.switch_ms > 60000.
        || !o.xy_factor.is_finite()
        || o.xy_factor < 1.
        || !(0.0..=120000.).contains(&o.travel_extra_ms)
        || (o.overlap_ms.is_none() && seen.contains("--travel-extra-ms"))
        || o.overlap_ms
            .is_some_and(|ms| !(0.0..=120000.).contains(&ms) || seen.contains("--switch-ms"))
    {
        return Err(HELP.into());
    }
    Ok(o)
}

// plan_strokes inserts one pen-up move per stroke, even at zero distance.
// Appending Home gives N-1 full changes and two half changes for N strokes.
struct PageClock {
    writing_s: f64,
    travel_s: Vec<f64>,
}

impl PageClock {
    fn new(lines: &[Line], factor: f64) -> Self {
        let step = PAIR_PERIOD.as_secs_f64();
        let mut writing_ticks = 0.;
        let mut travel_s = Vec::new();
        for line in lines {
            let ticks = (line.duration() / step).ceil();
            if line.down {
                writing_ticks += ticks;
            } else {
                travel_s.push(ticks * step * factor);
            }
        }
        Self {
            writing_s: writing_ticks * step * factor,
            travel_s,
        }
    }

    fn total(&self, gap_s: f64, extra_s: f64) -> f64 {
        self.writing_s
            + self
                .travel_s
                .iter()
                .enumerate()
                .map(|(i, &travel)| {
                    let weight = if i == 0 || i + 1 == self.travel_s.len() {
                        0.5
                    } else {
                        1.
                    };
                    (travel + weight * extra_s).max(weight * gap_s)
                })
                .sum::<f64>()
    }

    fn max_gap(&self, budget_s: f64, extra_s: f64) -> Option<f64> {
        if self.total(0., extra_s) > budget_s {
            return None;
        }
        let (mut lo, mut hi) = (0., budget_s / (self.travel_s.len() - 1) as f64);
        for _ in 0..40 {
            let mid = (lo + hi) / 2.;
            if self.total(mid, extra_s) <= budget_s {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some(lo)
    }
}

fn main() -> Result<(), String> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    let o = options(&args)?;
    let text = fs::read_to_string(&o.file).map_err(|e| format!("{} {e}", o.file.display()))?;
    let data = fs::read_to_string(resources().join("medians.tsv"))
        .map_err(|e| format!("读取 hanzi/medians.tsv 失败 {e}"))?;
    let Layout {
        chars: n,
        original,
        strokes,
        ..
    } = layout(&text, &data, o.tolerance, o.join_mm.unwrap_or(0.))?;
    let mut lines = plan_strokes(CENTER, &strokes, o.rates)?;
    let end = lines.last().ok_or("空轨迹")?.to;
    lines.extend(plan(
        end,
        true,
        Order {
            action: Action::Home,
            scale: 1.,
            rates: o.rates,
        },
    )?);
    let step = PAIR_PERIOD.as_secs_f64();
    let timing = Timing::for_lines(&lines);
    let clock = PageClock::new(&lines, o.xy_factor);
    let xy_s = clock.total(0., 0.);
    if !xy_s.is_finite() {
        return Err("XY 耗时超出计算范围".into());
    }
    if let Some(path) = &o.svg {
        fs::write(path, svg(&strokes)).map_err(|e| format!("写入 {} 失败 {e}", path.display()))?;
        println!("已导出 A4 纵向书写轨迹 {}", path.display());
    }
    let count = 2 * strokes.len();
    let z_s = count as f64 * o.switch_ms / 1000.;
    let distance = |down| {
        lines
            .iter()
            .filter(|l| l.down == down)
            .map(|l| f64::from((l.to.0 - l.from.0).hypot(l.to.1 - l.from.1)))
            .sum::<f64>()
    };
    println!(
        "离线估时  A4  {n} 字  {} 笔  {count} 次抬或落  {:.2} 笔/字",
        strokes.len(),
        strokes.len() as f64 / n as f64
    );
    if let Some(gap) = o.join_mm {
        let merged = original - strokes.len();
        println!(
            "字内连写 {gap} mm  原始 {original} 笔  合并后 {} 笔  减少 {merged} 次抬落组合（{:.2}%）",
            strokes.len(),
            merged as f64 * 100. / original as f64
        );
    }
    println!(
        "空移/书写 {}/{} mm/s  字框 {EM} mm  简化容差 {} mm",
        o.rates.travel, o.rates.writing, o.tolerance
    );
    println!(
        "空移 {:.3} m / {:.2} s  书写 {:.3} m / {:.2} s  共 {} 段",
        distance(false) / 1000.,
        timing.travel_s,
        distance(true) / 1000.,
        timing.writing_s,
        lines.len()
    );
    println!(
        "XY 连续 {:.2} s  逐段按 {:.1} ms 取整 {:.2} s",
        timing.total(),
        step * 1000.,
        xy_s / o.xy_factor
    );
    if o.xy_factor != 1. {
        println!("XY 时间乘以 {} 后为 {xy_s:.2} s", o.xy_factor);
    }
    if let Some(ms) = o.overlap_ms {
        let extra = o.travel_extra_ms / 1000.;
        let total = clock.total(ms / 1000., extra);
        let serial = xy_s + strokes.len() as f64 * ms.max(o.travel_extra_ms) / 1000.;
        println!(
            "抬落与空移重叠  {} 次完整换笔，每次至少 {ms:.3} ms，空移另需不可重叠开销 {:.3} ms，首尾两项均按一半计",
            strokes.len() - 1,
            o.travel_extra_ms
        );
        println!(
            "空移覆盖 {:.2} s  额外等待 {:.2} s  并行估时 {:.2} min",
            (serial - total).max(0.),
            total - xy_s,
            total / 60.
        );
        if let Some(limit) = clock.max_gap(1800., extra) {
            println!(
                "30 min 目标下，完整换笔时长参数上限 {:.2} ms",
                limit * 1000.
            );
        } else {
            println!("XY 与不可重叠开销合计已超 30 min");
        }
        println!(
            "逐段比较完整换笔时长与空移加不可重叠开销，取较大值。未计入参数以外的停稳、串口切换及带载误差。"
        );
        return Ok(());
    }
    println!(
        "每次抬或落 {:.3} ms  合计 {:.2} s  XY 加换笔 {:.2} min",
        o.switch_ms,
        z_s,
        (xy_s + z_s) / 60.
    );
    for goal in [30., 27.] {
        let remaining = goal * 60. - xy_s;
        if remaining >= 0. {
            println!(
                "{goal} min 目标下，非 XY 开销平均上限 {:.2} ms/次（含等待、通讯等）",
                remaining * 1000. / count as f64
            );
        } else {
            println!("仅 XY 已超 {goal} min");
        }
    }
    println!("估算含换字、换行和首尾回中。未计入换笔参数之外的停稳、串口及装配误差。");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dualdrive_writer::motion::P;
    #[test]
    fn page_has_800_cells_and_no_missing_strokes() {
        let text = fs::read_to_string(resources().join("sample.txt")).unwrap();
        let data = fs::read_to_string(resources().join("medians.tsv")).unwrap();
        let Layout {
            chars,
            original,
            strokes,
            ..
        } = layout(&text, &data, 0.08, 0.).unwrap();
        assert_eq!((chars, original, strokes.len()), (800, 5588, 5588));
        let lines = plan_strokes(CENTER, &strokes, Rates::FAST).unwrap();
        assert_eq!(lines.iter().filter(|l| !l.down).count(), strokes.len());
        assert!(Timing::for_lines(&lines).total() > 0.);
    }
    #[test]
    fn joining_and_svg_keep_all_vertices_and_never_connect_characters() {
        // Each glyph spans 7.2 mm. Adjacent characters are just 0.4 mm
        // apart, so a page-wide join would also merge the two characters.
        let data = "一\t0,900 512,900\t544,900 1024,900";
        let plain = layout("一一", data, 0., 0.).unwrap();
        let joined = layout("一一", data, 0., 0.6).unwrap();
        assert_eq!(
            (plain.strokes.len(), joined.original, joined.strokes.len()),
            (4, 4, 2)
        );
        assert_eq!(joined.strokes.concat(), plain.strokes.concat());
        let image = svg(&joined.strokes);
        assert!(image.contains("width=\"210mm\" height=\"297mm\" viewBox=\"0 0 210 297\""));
        assert_eq!(image.matches("<path d=\"M").count(), 2);
        assert!(image.contains("M10.2000 13.1500L13.8000 13.1500L14.0250 13.1500L17.4000 13.1500"));
        assert!(image.contains("M17.8000 13.1500"));
    }
    #[test]
    fn overlap_uses_each_gap_including_zero_length_and_page_edges() {
        let clock = PageClock {
            writing_s: 0.5,
            travel_s: vec![0.15, 0., 0.3, 0.02],
        };
        // At 200 ms the first trip and the long middle trip mask all pen time.
        assert!((clock.total(0.2, 0.) - 1.25).abs() < 1e-9);
        assert!((clock.max_gap(1.25, 0.).unwrap() - 0.2).abs() < 1e-9);
        assert!(clock.max_gap(0.9, 0.).is_none());
        let one = PageClock {
            writing_s: 0.5,
            travel_s: vec![0., 0.],
        };
        assert!((one.total(0.2, 0.) - 0.7).abs() < 1e-9);
    }
    #[test]
    fn unmasked_time_is_added_to_travel_before_comparing_with_gap() {
        let clock = PageClock {
            writing_s: 0.5,
            travel_s: vec![0.15, 0., 0.3, 0.02],
        };
        // Costs are 0.18, 0.20, 0.36 and 0.10. Only two trips gain time.
        assert!((clock.total(0.2, 0.06) - 1.34).abs() < 1e-9);
        assert!((clock.max_gap(1.34, 0.06).unwrap() - 0.2).abs() < 1e-9);
        assert!(clock.max_gap(1.1, 0.06).is_none());
        assert!((clock.total(0., 0.06) - 1.15).abs() < 1e-9);
    }
    #[test]
    fn factor_scales_rounded_xy_before_overlap() {
        let stroke = vec![CENTER, P(CENTER.0 + 1., CENTER.1)];
        let lines = plan_strokes(CENTER, &[stroke], Rates::FAST).unwrap();
        let clock = PageClock::new(&lines, 1.2);
        let step = PAIR_PERIOD.as_secs_f64();
        assert_eq!(
            clock.writing_s,
            (lines[1].duration() / step).ceil() * step * 1.2
        );
        assert_eq!(clock.travel_s, [0.]);
    }
    #[test]
    fn no_silent_truncation_or_unsupported_glyphs() {
        let data = "一\t0,900 500,898 1024,900";
        assert!(layout("一。", data, 0.08, 0.).is_ok());
        assert!(layout("一⭐", data, 0.08, 0.).is_err());
        assert!(layout(&"一".repeat(801), data, 0.08, 0.).is_err());
        assert!(layout(" ", data, 0.08, 0.).is_err());
        assert!(layout("一", "一\t0,0", 0.08, 0.).is_err());
        let full = layout("一", data, 0., 0.).unwrap().strokes;
        let reduced = layout("一", data, 0.08, 0.).unwrap().strokes;
        assert_eq!(reduced[0], vec![full[0][0], full[0][2]]);
        for bad in [
            "--switch-ms NaN",
            "--write 501",
            "--travel -1",
            "--tolerance-mm 2",
            "--text",
            "--switch-ms 0 --switch-ms 1",
            "--switch-ms 1 --overlap-ms 2",
            "--overlap-ms NaN",
            "--overlap-ms -1",
            "--travel-extra-ms 0",
            "--overlap-ms 100 --travel-extra-ms -1",
            "--overlap-ms 100 --travel-extra-ms NaN",
            "--xy-factor 0.9",
            "--xy-factor inf",
            "--join-mm 1.51",
            "--join-mm -0.1",
            "--join-mm NaN",
            "--svg out.txt",
            "--text same.svg --svg same.svg",
        ] {
            assert!(
                options(&bad.split_whitespace().map(String::from).collect::<Vec<_>>()).is_err()
            );
        }
    }
}
