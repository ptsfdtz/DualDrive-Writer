//! Independent per-mode feeds. Dragging updates only the selected speed, never starts a job.
use crate::{DARK, MINT, RULE, TEAL, WHITE, Writer, col, label, row, scene};
use dualdrive_writer::{
    drive::{CRUISE_DEG_S, MAX_JOG_DEG_S, MIN_DEG_S},
    machine::Phase,
    motion::{P, Rates},
    servo::PenProfile,
    trajectory::{Action, Order, Timing, plan},
};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preferences {
    pub live: Rates,
    pub sim: Rates,
    pub jog: f32,
    #[serde(default)]
    pub pen_profile: PenProfile,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            live: Rates::LIVE,
            sim: Rates::SIM,
            jog: CRUISE_DEG_S as f32,
            pen_profile: PenProfile::default(),
        }
    }
}
impl Preferences {
    fn path() -> Option<PathBuf> {
        let base =
            std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("XDG_CONFIG_HOME"))?;
        Some(
            PathBuf::from(base)
                .join("DualDrive-Writer")
                .join("speeds.toml"),
        )
    }
    fn read(path: &Path) -> Option<Self> {
        let prefs: Self = toml::from_str(&fs::read_to_string(path).ok()?).ok()?;
        (prefs.live.valid(Rates::LIVE_MAX)
            && prefs.sim.valid(Rates::SIM_MAX)
            && (MIN_DEG_S..=MAX_JOG_DEG_S).contains(&f64::from(prefs.jog)))
        .then_some(prefs)
    }
    fn save(&self, path: &Path) -> io::Result<()> {
        let data = toml::to_string(self).map_err(io::Error::other)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, data)?;
        fs::rename(tmp, path)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Travel,
    Writing,
    Jog,
}

#[derive(Clone, Copy)]
struct Range {
    min: f32,
    max: f32,
    step: f32,
    // (fraction of track, value) separating fine and fast adjustment.
    split: Option<(f32, f32)>,
}
impl Range {
    fn for_kind(kind: Kind, live: bool) -> Self {
        match kind {
            Kind::Jog => Self {
                min: MIN_DEG_S as f32,
                max: MAX_JOG_DEG_S as f32,
                step: 0.5,
                split: None,
            },
            _ if live => Self {
                min: 1.,
                max: Rates::LIVE_MAX,
                step: 0.5,
                split: Some((0.6, 100.)),
            },
            _ => Self {
                min: 1.,
                max: Rates::SIM_MAX,
                step: 1.,
                split: None,
            },
        }
    }
    fn at(self, fraction: f32) -> f32 {
        let t = fraction.clamp(0., 1.);
        let (k, mid) = self.split.unwrap_or((1., self.max));
        let value = if t <= k {
            self.min + (mid - self.min) * t / k
        } else {
            mid + (self.max - mid) * (t - k) / (1. - k)
        };
        self.min + ((value - self.min) / self.step).round() * self.step
    }

    fn fraction(self, value: f32) -> f32 {
        let (k, mid) = self.split.unwrap_or((1., self.max));
        let v = value.clamp(self.min, self.max);
        if v <= mid {
            k * (v - self.min) / (mid - self.min)
        } else {
            k + (1. - k) * (v - mid) / (self.max - mid)
        }
    }
}
#[derive(Clone, Copy)]
struct Drag {
    kind: Kind,
    left: f32,
    width: f32,
    range: Range,
}

#[derive(Clone, Copy)]
struct Estimate {
    start: P,
    scale: f32,
    rates: Rates,
    joined: bool,
    yong: Timing,
    survey: f64,
}
impl Estimate {
    fn new(start: P, scale: f32, rates: Rates, joined: bool) -> Result<Self, String> {
        let time = |action| -> Result<Timing, String> {
            let lines = plan(
                start,
                false,
                Order {
                    action,
                    scale,
                    rates,
                },
            )?;
            Ok(Timing::for_lines(&lines))
        };
        Ok(Self {
            start,
            scale,
            rates,
            joined,
            yong: time(if joined {
                Action::JoinedYong
            } else {
                Action::Yong
            })?,
            survey: time(Action::Survey)?.total(),
        })
    }
}

#[derive(Default)]
pub struct Speeds {
    estimate: Cell<Option<Estimate>>,
    pub prefs: Preferences,
    drag: Option<Drag>,
    save_error: bool,
}
impl Speeds {
    pub fn load() -> Self {
        let prefs = Preferences::path()
            .and_then(|p| Preferences::read(&p))
            .unwrap_or_default();
        Self {
            prefs,
            ..Default::default()
        }
    }
    fn save(&mut self) {
        self.save_error = Preferences::path().is_none_or(|p| self.prefs.save(&p).is_err());
    }
}

impl Writer {
    fn set_pen_profile(&mut self, profile: PenProfile) {
        self.speeds.prefs.pen_profile = profile;
        self.live.set_pen_profile(profile);
    }
    pub fn pen_profiles(&self, cx: &mut Context<Self>) -> Div {
        let choices = [
            ("pen-gentle", "轻柔", PenProfile::Gentle),
            ("pen-standard", "标准", PenProfile::Standard),
            ("pen-fast", "快速", PenProfile::Fast),
        ];
        row()
            .gap(px(5.))
            .child(label("抬落笔"))
            .children(choices.into_iter().map(|(id, caption, profile)| {
                let selected = self.speeds.prefs.pen_profile == profile;
                label(caption)
                    .id(id)
                    .px(px(8.))
                    .rounded(px(5.))
                    .text_color(rgb(if selected { TEAL } else { DARK }))
                    .bg(rgb(if selected { MINT } else { 0xf0f4f8 }))
                    .cursor_pointer()
                    .hover(|b| b.bg(rgb(0xd2efeb)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_pen_profile(profile);
                        this.speeds.save();
                        cx.notify();
                    }))
            }))
    }

    fn set_xy_rates(&mut self, rates: Rates) {
        if self.live.enabled {
            if let Err(error) = self.live.set_rates(rates) {
                self.message = error;
                return;
            }
            self.speeds.prefs.live = rates;
        } else {
            self.speeds.prefs.sim = rates;
        }
        self.motion.rates = rates;
    }
    fn speed_value(&self, kind: Kind) -> f32 {
        match kind {
            Kind::Travel => self.motion.rates.travel,
            Kind::Writing => self.motion.rates.writing,
            Kind::Jog => self.speeds.prefs.jog,
        }
    }
    fn set_speed(&mut self, kind: Kind, value: f32) {
        let mut rates = self.motion.rates;
        match kind {
            Kind::Travel => rates.travel = value,
            Kind::Writing => rates.writing = value,
            Kind::Jog => {
                self.speeds.prefs.jog = value;
                return;
            }
        }
        self.set_xy_rates(rates);
    }
    fn drag_speed(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if let Some(drag) = self.speeds.drag {
            let value = drag.range.at((f32::from(x) - drag.left) / drag.width);
            if value != self.speed_value(drag.kind) {
                self.set_speed(drag.kind, value);
                cx.notify();
            }
        }
    }
    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        if self.speeds.drag.take().is_some() {
            self.speeds.save();
            cx.notify();
        }
    }
    pub fn speed_root(&self, cx: &mut Context<Self>) -> Div {
        col()
            .size_full()
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if e.dragging() {
                    this.drag_speed(e.position.x, cx);
                } else {
                    this.finish_drag(cx);
                }
            }))
            .capture_any_mouse_up(cx.listener(|this, e: &MouseUpEvent, _, cx| {
                if e.button == MouseButton::Left && this.speeds.drag.is_some() {
                    this.drag_speed(e.position.x, cx);
                    this.finish_drag(cx);
                }
            }))
    }
    fn speed_slider(
        &self,
        cx: &mut Context<Self>,
        kind: Kind,
        caption: &'static str,
        active: bool,
    ) -> Div {
        let range = Range::for_kind(kind, self.live.enabled);
        let v = self.speed_value(kind);
        let fraction = range.fraction(v);
        let color = if kind == Kind::Travel { 0x396caf } else { TEAL };
        let step_button = |increment: bool| {
            let change = if increment { range.step } else { -range.step };
            let next = (v + change).clamp(range.min, range.max);
            row()
                .id((
                    if increment { "speed-add" } else { "speed-sub" },
                    kind as usize,
                ))
                .size(px(24.))
                .justify_center()
                .rounded(px(6.))
                .bg(rgb(0xf0f4f8))
                .text_color(rgb(if next == v { 0xaebdcc } else { DARK }))
                .text_size(px(17.))
                .child(if increment { "+" } else { "−" })
                .when(next != v, |b| {
                    b.cursor_pointer()
                        .hover(|b| b.bg(rgb(0xe1eaf2)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_speed(kind, next);
                            this.speeds.save();
                            cx.notify();
                        }))
                })
        };
        let dec = step_button(false);
        let inc = step_button(true);
        let track = Rc::new(Cell::new((0f32, 0f32)));
        let layout = track.clone();
        let slider = div()
            .id(("speed-track", kind as usize))
            .flex_1()
            .h(px(28.))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    let (left, width) = track.get();
                    if width > 0. {
                        this.speeds.drag = Some(Drag {
                            kind,
                            left,
                            width,
                            range,
                        });
                        this.drag_speed(e.position.x, cx);
                    }
                }),
            )
            .child(
                canvas(
                    move |b, _, _| {
                        let width = (f32::from(b.size.width) - 16.).max(1.);
                        layout.set((f32::from(b.origin.x) + 8., width));
                        width
                    },
                    move |b, width, win, _| {
                        let start = b.origin + point(px(8.), b.size.height * 0.5);
                        let p = start - point(px(0.), px(2.));
                        scene::rect(win, p, width, 4., 2., RULE);
                        if fraction > 0. {
                            scene::rect(win, p, width * fraction, 4., 2., color);
                        }
                        if let Some((k, _)) = range.split {
                            scene::rect(
                                win,
                                start + point(px(width * k - 1.), px(-4.)),
                                2.,
                                8.,
                                1.,
                                color,
                            );
                        }
                        let knob = start + point(px(width * fraction), px(0.));
                        scene::dot(win, knob, 7., color);
                        scene::dot(win, knob, 3.5, WHITE);
                    },
                )
                .size_full(),
            );
        row()
            .gap(px(5.))
            .h(px(29.))
            .child(
                row()
                    .w(px(45.))
                    .gap(px(5.))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(if active {
                        color
                    } else {
                        RULE
                    })))
                    .child(label(caption).text_color(rgb(if active { color } else { DARK }))),
            )
            .child(dec)
            .child(slider)
            .child(inc)
            .child(
                div()
                    .w(px(47.))
                    .text_right()
                    .text_size(px(15.))
                    .font_family("Consolas")
                    .text_color(rgb(color))
                    .font_weight(FontWeight::BOLD)
                    .child(if range.step == 1. {
                        format!("{v:.0}")
                    } else {
                        format!("{v:.1}")
                    }),
            )
    }
    // Keep inverse kinematics off the per-frame hot path. No planner calls while moving.
    pub fn timing(&self) -> Div {
        if self.live.pending {
            let feedback = self.live.state.map(|s| (s.phase, s.feed));
            let info = match feedback {
                Some((Phase::Travel, feed)) => {
                    format!("空移   {:.1} / {:.1} mm/s", feed, self.motion.rates.travel)
                }
                Some((Phase::Writing, feed)) => {
                    format!("书写   {:.1} / {:.1} mm/s", feed, self.motion.rates.writing)
                }
                Some((Phase::Paused, _)) => "已暂停，继续时使用新速度".into(),
                Some((Phase::Lifting, _)) => "抬笔中".into(),
                Some((Phase::Lowering, _)) => "落笔中".into(),
                _ => "等待到位".into(),
            };
            let reading = self
                .live
                .state
                .map(|s| {
                    let [a, b] = s.speed.map(dualdrive_writer::drive::output_speed);
                    format!("左 {a:+.1}    右 {b:+.1} °/s")
                })
                .unwrap_or_else(|| "—".into());
            return col()
                .child(
                    row()
                        .justify_between()
                        .child(label("指令 / 设定"))
                        .child(label(info).text_color(rgb(TEAL))),
                )
                .child(
                    row()
                        .justify_between()
                        .child(label("轴速回读"))
                        .child(label(reading)),
                );
        }
        let start = self.motion.pen;
        let scale = self.live.scale;
        let rates = self.motion.rates;
        let cache = &self.speeds.estimate;
        let joined = self.speeds.prefs.pen_profile == PenProfile::Fast;
        let est = match cache.get() {
            Some(e) if (e.start, e.scale, e.rates, e.joined) == (start, scale, rates, joined) => e,
            _ => match Estimate::new(start, scale, rates, joined) {
                Ok(e) => {
                    cache.set(Some(e));
                    e
                }
                Err(_) => return row().child(label("当前轨迹无法估时")),
            },
        };
        col()
            .child(
                row()
                    .justify_between()
                    .child(label("仅 XY 预计"))
                    .child(label(format!("永  {:.1} s", est.yong.total())).text_color(rgb(DARK)))
                    .child(label(format!("巡检  {:.1} s", est.survey)).text_color(rgb(DARK))),
            )
            .child(
                row().justify_between().child(label("永字峰速")).child(
                    label(format!(
                        "空移 {:.1}    书写 {:.1} mm/s",
                        est.yong.travel_peak, est.yong.writing_peak
                    ))
                    .text_color(rgb(TEAL)),
                ),
            )
    }
    fn speed_header(
        &self,
        cx: &mut Context<Self>,
        jog: bool,
        name: impl Into<SharedString>,
    ) -> Div {
        row()
            .justify_between()
            .h(px(22.))
            .child(label(name))
            .when(!jog && self.live.enabled && !self.speeds.save_error, |r| {
                [
                    ("speed-trial", Rates::TRIAL),
                    ("speed-fast", Rates::FAST),
                    (
                        "speed-optimized",
                        Rates {
                            travel: 250.,
                            writing: 200.,
                        },
                    ),
                ]
                .into_iter()
                .filter(|(id, _)| *id != "speed-optimized" || self.studio.active)
                .fold(r, |row, (id, rates)| {
                    row.child(
                        label(format!("{}/{}", rates.travel, rates.writing))
                            .id(id)
                            .text_color(rgb(TEAL))
                            .px_1()
                            .rounded(px(4.))
                            .bg(rgb(if self.motion.rates == rates {
                                MINT
                            } else {
                                WHITE
                            }))
                            .cursor_pointer()
                            .hover(|b| b.bg(rgb(MINT)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_xy_rates(rates);
                                this.speeds.save();
                                cx.notify();
                            })),
                    )
                })
            })
            .when(self.speeds.save_error, |r| {
                r.child(label("未保存").text_color(rgb(crate::RED)))
            })
            .child(
                label(if jog || !self.live.enabled {
                    "恢复默认"
                } else {
                    "默认"
                })
                .id("speed-reset")
                .text_color(rgb(TEAL))
                .px_1()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|b| b.bg(rgb(MINT)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if jog {
                        this.speeds.prefs.jog = CRUISE_DEG_S as f32;
                    } else if this.live.enabled {
                        this.set_xy_rates(Rates::LIVE);
                        this.set_pen_profile(PenProfile::default());
                    } else {
                        this.set_xy_rates(Rates::SIM);
                    }
                    this.speeds.save();
                    cx.notify();
                })),
            )
    }
    pub fn speed_panel(&self, cx: &mut Context<Self>) -> Div {
        let phase = if self.live.enabled {
            self.live.state.and_then(|s| match s.phase {
                Phase::Travel => Some(Kind::Travel),
                Phase::Writing => Some(Kind::Writing),
                _ => None,
            })
        } else if self.motion.busy() && !self.motion.paused {
            Some(if self.motion.down {
                Kind::Writing
            } else {
                Kind::Travel
            })
        } else {
            None
        };
        col()
            .gap(px(2.))
            .child(self.speed_header(
                cx,
                false,
                format!(
                    "1–{} mm/s",
                    Range::for_kind(Kind::Travel, self.live.enabled).max
                ),
            ))
            .child(self.speed_slider(cx, Kind::Travel, "空移", phase == Some(Kind::Travel)))
            .child(self.speed_slider(cx, Kind::Writing, "书写", phase == Some(Kind::Writing)))
    }
    pub fn jog_speed(&self, cx: &mut Context<Self>, pending: bool) -> Div {
        col()
            .child(self.speed_header(
                cx,
                true,
                format!(
                    "{}点动  /  {}–{} °/s",
                    if pending { "下次" } else { "" },
                    MIN_DEG_S,
                    MAX_JOG_DEG_S
                ),
            ))
            .child(self.speed_slider(cx, Kind::Jog, "单轴", false))
    }
}

#[cfg(test)]
mod tests {
    use super::{Estimate, Kind, PenProfile, Preferences, Range, Rates, fs};
    #[test]
    fn thumbs_clamp_at_endpoints_and_snap_to_each_step() {
        for (kind, live, low, high, delta) in [
            (Kind::Travel, true, 1., 500., 0.5),
            (Kind::Writing, true, 1., 500., 0.5),
            (Kind::Writing, false, 1., 120., 1.),
            (Kind::Jog, true, 0.5, 10., 0.5),
        ] {
            let range = Range::for_kind(kind, live);
            assert_eq!(range.at(-0.1), low);
            assert_eq!(range.at(1.1), high);
            if high == 500. {
                assert_eq!(range.at(0.6), 100.);
                assert_eq!(range.at(0.8), 300.);
            }
            for n in 0..=(((high - low) / delta) as usize) {
                let value = low + n as f32 * delta;
                assert_eq!(range.at(range.fraction(value)), value);
            }
        }
    }
    #[test]
    fn three_speed_settings_round_trip_and_reject_bad_data() {
        let path =
            std::env::temp_dir().join(format!("writer-speed-test-{}.toml", std::process::id()));
        let mut settings = Preferences::default();
        settings.save(&path).unwrap();
        settings.live.writing = 73.5;
        settings.live.travel = 500.;
        settings.sim.travel = 112.;
        settings.jog = 10.;
        settings.save(&path).unwrap();
        assert_eq!(Preferences::read(&path), Some(settings));
        settings.live.writing = Rates::LIVE_MAX + 0.5;
        settings.save(&path).unwrap();
        assert_eq!(Preferences::read(&path), None);
        fs::write(&path, "broken").unwrap();
        assert_eq!(Preferences::read(&path), None);
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn legacy_speeds_keep_all_rates_and_pen_profile_round_trips() {
        let path =
            std::env::temp_dir().join(format!("writer-pen-test-{}.toml", std::process::id()));
        fs::write(&path, "jog = 4.5\n[live]\ntravel = 250.0\nwriting = 97.0\n[sim]\ntravel = 110.0\nwriting = 52.0\n").unwrap();
        let mut prefs = Preferences::read(&path).unwrap();
        assert_eq!(
            prefs.live,
            Rates {
                travel: 250.,
                writing: 97.
            }
        );
        assert_eq!(
            prefs.sim,
            Rates {
                travel: 110.,
                writing: 52.
            }
        );
        assert_eq!(prefs.jog, 4.5);
        assert_eq!(prefs.pen_profile, PenProfile::Fast);
        for profile in [PenProfile::Gentle, PenProfile::Standard, PenProfile::Fast] {
            prefs.pen_profile = profile;
            prefs.save(&path).unwrap();
            assert_eq!(Preferences::read(&path), Some(prefs));
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn estimates_use_real_limits_and_ignore_writing_for_survey() {
        use dualdrive_writer::motion::CENTER;
        let first = Estimate::new(CENTER, 0.05, Rates::LIVE, false).unwrap();
        assert!((first.yong.total() - 6.231).abs() < 0.001);
        assert!((first.survey - 4.814).abs() < 0.001);
        let slower = Estimate::new(
            CENTER,
            0.05,
            Rates {
                writing: 3.,
                ..Rates::LIVE
            },
            false,
        )
        .unwrap();
        assert_eq!(first.survey, slower.survey);
        assert!(first.yong.total() < slower.yong.total());
        assert!(
            Estimate::new(CENTER, 1., Rates::LIVE, false)
                .unwrap()
                .yong
                .total()
                > first.yong.total()
        );
    }
}
