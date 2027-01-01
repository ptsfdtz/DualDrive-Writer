//! Real COM5 bench: no arguments -> read-only. Every action uses the GPUI worker.
mod common;
use dualdrive_writer::{
    kinematics::{NO_LOAD_RPM_24V, RATED_RPM_24V, directional_limit, shaft_rates, worst_slope},
    machine::{Event, Phase, Session, State},
    motion::{CENTER, Rates},
    servo::PenProfile,
    trajectory::{Action, Order, Timing, plan, xy_joint_ceiling},
};
use std::{
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

fn output(data: &[(f64, State)]) {
    if data.is_empty() {
        return;
    }
    println!(
        "elapsed_ms,line,phase,x_mm,y_mm,down,z_raw,left_target,right_target,left_feedback,right_feedback,left_speed,right_speed,feed_mm_s,left_iq,right_iq,left_rx_ms,right_rx_ms"
    );
    for (ms, s) in data {
        let rx = if matches!(s.phase, Phase::Travel | Phase::Writing) {
            let [l, r] = s
                .reply_at
                .map(|instant| ms - s.at.saturating_duration_since(instant).as_secs_f64() * 1000.);
            format!("{l:.3},{r:.3}")
        } else {
            ",".into()
        };
        println!(
            "{ms:.3},{},{:?},{:.5},{:.5},{},{},{},{},{},{},{},{},{:.3},{},{},{rx}",
            s.line,
            s.phase,
            s.xy.0,
            s.xy.1,
            u8::from(s.down),
            s.pen.raw,
            s.target[0],
            s.target[1],
            s.measured[0],
            s.measured[1],
            s.speed[0],
            s.speed[1],
            s.feed,
            s.iq[0],
            s.iq[1]
        );
    }
}
fn execute(link: &Session, orders: &[Order], data: &mut Vec<(f64, State)>) -> Result<(), String> {
    let mut pending = orders.iter();
    let mut start = Instant::now();
    let mut active = false;
    let mut closing = false;
    let mut last = None;
    loop {
        if common::interrupted() && !closing {
            link.stop();
            closing = true;
        }
        let event = match link.events.recv_timeout(Duration::from_millis(40)) {
            Ok(e) => e,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(_) => return Err("COM5 worker closed unexpectedly".into()),
        };
        match event {
            Event::Ready(s) => {
                let hw = s.pen.protection;
                eprintln!(
                    "HLS unload[19]=0x{:02X} protection[28]={} delay[38]={}ms limit[44]={} phase[69]={}",
                    hw.unload, hw.current, hw.delay_ms, hw.goal_current, s.pen.current
                );
                eprintln!(
                    "COM5 | ID 1 + 2 1 Mbps | HLS ID 3 115200 | position {} | torque {} | {:.1} V | {} C",
                    s.pen.raw, s.pen.torque, s.pen.volts, s.pen.temperature
                );
                start = s.at;
            }
            Event::Progress(s) => {
                if active {
                    if last != Some((s.line, s.phase))
                        && matches!(
                            s.phase,
                            Phase::Lifting
                                | Phase::Lowering
                                | Phase::Travel
                                | Phase::Writing
                                | Phase::Paused
                        )
                    {
                        eprintln!(
                            "{:>6.2}s {}/{} {:?}  Z={}  XY=({:.3},{:.3})",
                            s.at.duration_since(start).as_secs_f64(),
                            s.line,
                            s.lines,
                            s.phase,
                            s.pen.raw,
                            s.xy.0,
                            s.xy.1
                        );
                    }
                    last = Some((s.line, s.phase));
                    data.push((s.at.duration_since(start).as_secs_f64() * 1000., s));
                }
            }
            Event::Finished(s) => {
                active = false;
                eprintln!(
                    "End XY=({:.3},{:.3}) Z={} target={:?}, measured={:?}",
                    s.xy.0, s.xy.1, s.pen.raw, s.target, s.measured
                );
            }
            Event::Error(e) => return Err(e),
            Event::Closed => {
                if common::interrupted() {
                    return Err("Interrupted, stopped".into());
                }
                if !orders.is_empty() {
                    eprintln!("Stopped, servo torque off");
                }
                return Ok(());
            }
        }
        if !active && !closing {
            if let Some(&job) = pending.next() {
                link.submit(job)?;
                active = true;
            } else {
                link.disconnect();
                closing = true;
            }
        }
    }
}
const USAGE: &str = "write [status | (pen | pen-cycle) [--profile gentle|standard|fast] | limits [--rpm output_rpm] | (plan | yong | joined | survey | trial16 | plan16 | page800) [--travel mm/s] [--write mm/s] [--scale 5|25|100]]\ntrial16 and page800 drive all three devices at actual size (4x4 or full A4), no --scale. plan16 is offline.";

fn pen_profile(args: &[String]) -> Result<PenProfile, String> {
    match args {
        [] => Ok(PenProfile::default()),
        [key, val] if key == "--profile" => match val.as_str() {
            "gentle" => Ok(PenProfile::Gentle),
            "standard" => Ok(PenProfile::Standard),
            "fast" => Ok(PenProfile::Fast),
            _ => Err(USAGE.into()),
        },
        _ => Err(USAGE.into()),
    }
}

fn limits(options: &[String]) -> Result<(), String> {
    let mut cases = vec![
        ("24V rated", RATED_RPM_24V),
        ("24V no-load", NO_LOAD_RPM_24V),
    ];
    match options {
        [] => {}
        [key, raw] if key == "--rpm" => {
            let rpm = raw.parse::<f64>().map_err(|_| USAGE)?;
            if !(rpm > 0. && rpm <= NO_LOAD_RPM_24V) {
                return Err(format!("Expected output rpm in (0, {NO_LOAD_RPM_24V}]"));
            }
            cases.push(("user input", rpm));
        }
        _ => return Err(USAGE.into()),
    }
    println!(
        "TS5003-10 | output after reduction | kinematic bounds only, no load dynamics or serial I/O"
    );
    println!(
        "case,output_rpm,center_x_mm_s,center_y_mm_s,center_45deg_mm_s,a4_all_directions_mm_s"
    );
    for (title, rpm) in cases {
        let vmax = |angle| directional_limit(CENTER, angle, rpm).expect("valid center");
        println!(
            "{title},{rpm:.3},{:.3},{:.3},{:.3},{:.3}",
            vmax(0.),
            vmax(90.),
            vmax(45.),
            rpm * 6. / worst_slope()
        );
    }
    let feed = f64::from(Rates::LIVE_MAX);
    for angle in [0_f64, 90., 45.] {
        let (dy, dx) = angle.to_radians().sin_cos();
        let [l, r] = shaft_rates(CENTER, [feed * dx, feed * dy]).unwrap();
        println!("{feed} mm/s at center, {angle:.0} deg: L {l:+.3} R {r:+.3} output deg/s");
    }
    println!(
        "A4 worst case {:.6} deg/mm | {feed} mm/s requires {:.3} deg/s ({:.3} rpm) | XY planner ceiling {:.1} deg/s",
        worst_slope(),
        feed * worst_slope(),
        feed * worst_slope() / 6.,
        xy_joint_ceiling()
    );
    Ok(())
}

fn feeds(args: &[String]) -> Result<Rates, String> {
    let mut travel = None;
    let mut writing = None;
    for pair in args.chunks(2) {
        let [key, raw] = pair else {
            return Err(USAGE.into());
        };
        let target = match key.as_str() {
            "--travel" if travel.is_none() => &mut travel,
            "--write" if writing.is_none() => &mut writing,
            _ => return Err(USAGE.into()),
        };
        *target = Some(raw.parse::<f32>().map_err(|_| USAGE)?);
    }
    let rates = Rates {
        travel: travel.unwrap_or(Rates::LIVE.travel),
        writing: writing.unwrap_or(Rates::LIVE.writing),
    };
    if !rates.valid(Rates::LIVE_MAX) {
        return Err(format!(
            "Expected travel and writing feeds of 1..{} mm/s",
            Rates::LIVE_MAX
        ));
    }
    Ok(rates)
}

fn parse_job(options: &[String]) -> Result<(Rates, Option<f32>), String> {
    let mut speed_args = Vec::new();
    let mut scale = None;
    for pair in options.chunks(2) {
        if pair[0] == "--scale" {
            if scale.is_some() || pair.len() != 2 {
                return Err(USAGE.into());
            }
            scale = Some(match pair[1].as_str() {
                "5" => 0.05,
                "25" => 0.25,
                "100" => 1.,
                _ => return Err(USAGE.into()),
            });
        } else {
            speed_args.extend_from_slice(pair);
        }
    }
    Ok((feeds(&speed_args)?, scale))
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| "status".into());
    let options: Vec<_> = args.collect();
    if cmd == "limits" {
        return limits(&options);
    }
    let (rates, scale, profile) = if matches!(cmd.as_str(), "pen" | "pen-cycle") {
        (Rates::LIVE, None, pen_profile(&options)?)
    } else {
        let (rates, scale) = parse_job(&options)?;
        (rates, scale, PenProfile::default())
    };
    let tasks = match cmd.as_str() {
        "status" if options.is_empty() => vec![],
        "pen" => vec![Action::Pen(false), Action::Pen(true)],
        "pen-cycle" => vec![Action::Pen(true), Action::Pen(false)],
        "yong" => vec![Action::Yong],
        "joined" => vec![Action::JoinedYong],
        "trial16" if scale.is_none() => vec![Action::Trial],
        "page800" if scale.is_none() => vec![Action::Page],
        "plan16" if scale.is_none() => {
            let lines = plan(
                CENTER,
                false,
                Order {
                    rates,
                    ..Order::bench(Action::Trial)
                },
            )?;
            let ticks = |ink| {
                lines
                    .iter()
                    .filter(|l| l.down == ink)
                    .map(|l| (l.duration() / 0.005).ceil() as usize)
                    .sum::<usize>()
            };
            let strokes = lines.iter().filter(|l| !l.down).count() - 1;
            eprintln!(
                "16 glyphs, {} strokes, {} segments, travel {}ms writing {}ms",
                strokes,
                lines.len(),
                5 * ticks(false),
                5 * ticks(true)
            );
            println!("line,down,x,y,ms");
            for (i, l) in lines.iter().enumerate() {
                println!(
                    "{},{},{},{},{}",
                    i + 1,
                    u8::from(l.down),
                    l.to.0,
                    l.to.1,
                    5. * (l.duration() / 0.005).ceil()
                );
            }
            return Ok(());
        }
        "survey" => vec![Action::Survey],
        "plan" => {
            eprintln!(
                "Travel {} mm/s | Writing {} mm/s | XY only, excludes Z and I/O",
                rates.travel, rates.writing
            );
            for scale in [0.05, 0.25, 1.]
                .into_iter()
                .filter(|s| scale.is_none_or(|v| v == *s))
            {
                for action in [Action::Yong, Action::Survey] {
                    let lines = plan(
                        CENTER,
                        false,
                        Order {
                            action,
                            scale,
                            rates,
                        },
                    )?;
                    let t = Timing::for_lines(&lines);
                    eprintln!(
                        "{action:?}  {:.0}%  {} segments  XY {:.3}s  (travel {:.3}s + writing {:.3}s)  peak travel {:.2} writing {:.2} mm/s",
                        scale * 100.,
                        lines.len(),
                        t.total(),
                        t.travel_s,
                        t.writing_s,
                        t.travel_peak,
                        t.writing_peak
                    );
                }
            }
            return Ok(());
        }
        "--help" | "-h" if options.is_empty() => {
            eprintln!("{USAGE}");
            return Ok(());
        }
        _ => return Err(USAGE.into()),
    };
    let orders = tasks
        .into_iter()
        .map(|a| Order {
            rates,
            scale: scale.unwrap_or(dualdrive_writer::trajectory::DEMO_SCALE),
            ..Order::bench(a)
        })
        .collect::<Vec<_>>();
    common::install()?;
    let mut data = vec![];
    let link = Session::connect();
    link.set_pen_profile(profile);
    let result = execute(&link, &orders, &mut data);
    drop(link);
    if matches!(cmd.as_str(), "pen" | "pen-cycle") {
        for w in data.windows(2) {
            let (begin, s) = w[0];
            let (end, done) = w[1];
            if matches!(s.phase, Phase::Lowering | Phase::Lifting) && done.phase == Phase::Holding {
                eprintln!(
                    "{profile:?} {:?} {:.1} ms, raw {} -> {}, limit {}, peak {} ({:.1} mA), speed peak {}, overshoot {}",
                    s.phase,
                    end - begin,
                    s.pen.raw,
                    done.pen.raw,
                    done.pen.protection.goal_current,
                    done.pen.peak_current,
                    f32::from(done.pen.peak_current) * dualdrive_writer::servo::MA_PER_COUNT,
                    done.pen.peak_speed,
                    done.pen.overshoot
                );
            }
        }
    }
    output(&data);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_named_pen_profiles_are_accepted() {
        let parse =
            |s: &str| pen_profile(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
        assert_eq!(parse(""), Ok(PenProfile::Fast));
        assert_eq!(parse("--profile gentle"), Ok(PenProfile::Gentle));
        assert_eq!(parse("--profile standard"), Ok(PenProfile::Standard));
        assert_eq!(parse("--profile fast"), Ok(PenProfile::Fast));
        for bad in [
            "--profile",
            "--profile rapid",
            "--profile fast --profile gentle",
            "--speed 50",
            "--scale 100",
        ] {
            assert!(parse(bad).is_err());
        }
    }
    #[test]
    fn scales_require_an_explicit_valid_percentage() {
        let parse =
            |s: &str| parse_job(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
        assert_eq!(parse("").unwrap(), (Rates::LIVE, None));
        assert_eq!(
            parse("--travel 250 --scale 25 --write 100").unwrap(),
            (Rates::FAST, Some(0.25))
        );
        for bad in [
            "--scale",
            "--scale 1",
            "--scale 0.25",
            "--scale 5 --scale 100",
            "--scale 5x",
            "--scale 500",
        ] {
            assert!(parse(bad).is_err());
        }
    }
    fn parse(s: &str) -> Result<Rates, String> {
        feeds(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
    }
    #[test]
    fn separate_flags_preserve_the_other_default() {
        assert_eq!(parse("").unwrap(), Rates::LIVE);
        assert_eq!(
            parse("--write 4.5").unwrap(),
            Rates {
                writing: 4.5,
                ..Rates::LIVE
            }
        );
        assert_eq!(
            parse("--travel 1").unwrap(),
            Rates {
                travel: 1.,
                ..Rates::LIVE
            }
        );
        assert_eq!(
            parse("--write 500 --travel 482.5").unwrap(),
            Rates {
                travel: 482.5,
                writing: 500.
            }
        );
        for invalid in [
            "--write",
            "--travel 0.5",
            "--travel -1",
            "--write 500.1",
            "--travel 500.5",
            "--write nan",
            "--write inf",
            "--write 3 --write 7",
            "--feed 20",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }
}
