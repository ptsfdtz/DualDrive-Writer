//! CLI for the unloaded pair. With no argument, only read status and exit.
//! Reuse precisely the same worker as the GPUI application.
mod common;
use dualdrive_writer::drive::{self, Axis, Event, Sample, Session, Step, output_degrees};
use std::time::Duration;

fn report(s: Sample) {
    for (i, a) in s.axes.iter().enumerate() {
        eprintln!(
            "ID {}  {:.3} deg  {:.2} V  {:.2} A  {} C  speed={}  Iq={}  fault=0x{:02X}",
            i + 1,
            output_degrees(a.angle),
            a.status.volts,
            a.status.amps,
            a.status.temperature,
            a.speed,
            a.iq,
            a.status.fault
        )
    }
}
fn next(s: &Session) -> Result<Event, String> {
    s.events
        .recv_timeout(Duration::from_secs(2))
        .map_err(|e| e.to_string())
}
fn parameters() -> Result<(), String> {
    let params = drive::read_parameters()?;
    println!("axis,position_kp,position_ki,speed_kp,speed_ki,torque_kp,torque_ki,acceleration_raw");
    for (i, p) in params.iter().enumerate() {
        println!(
            "{},{},{},{},{},{},{},{}",
            i + 1,
            p.position[0],
            p.position[1],
            p.speed[0],
            p.speed[1],
            p.torque[0],
            p.torque[1],
            p.acceleration_raw
        );
    }
    eprintln!(
        "Output shaft: {} deg/s, {:.0} ms half-cosine ramp, {} ms period",
        drive::CRUISE_DEG_S,
        drive::RAMP_SECONDS * 1000.,
        drive::PERIOD.as_millis()
    );
    Ok(())
}
fn main() -> Result<(), String> {
    common::install()?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    let usage = "bench [status | params | jog <1|2> <+0.1|-0.1|+1|-1|+5|-5> | stroke <1|2> <+0.1|-0.1|+1|-1>]";
    let cmd = match args.as_slice() {
        [] => None,
        [s] if s == "status" => None,
        [s] if s == "params" => return parameters(),
        [s, id, d] if s == "jog" || s == "stroke" => {
            let axis = match id.as_str() {
                "1" => Axis::One,
                "2" => Axis::Two,
                _ => return Err(usage.into()),
            };
            let step = match d.as_str() {
                "+0.1" | "-0.1" => Step::Tenth,
                "+1" | "-1" => Step::One,
                "+5" | "-5" if s == "jog" => Step::Five,
                _ => return Err(usage.into()),
            };
            Some((axis, d.starts_with('+'), step, s == "stroke"))
        }
        _ => return Err(usage.into()),
    };
    let link = Session::connect();
    let first = match next(&link)? {
        Event::Data(s) => s,
        Event::Error(e) => return Err(e),
        _ => return Err("unexpected event".into()),
    };
    report(first);
    let Some((axis, positive, step, round_trip)) = cmd else {
        return Ok(());
    };
    first.check()?;
    if common::interrupted() {
        return Err("Interrupted".into());
    }
    let i = (axis.id() - 1) as usize;
    let start = first.axes[i].angle;
    let mut data = Vec::new();
    let queued = if round_trip {
        link.stroke(axis, positive, first, step)
    } else {
        link.step(axis, positive, first, step)
    };
    if !queued {
        return Err("link closed".into());
    }
    let mut stopping = false;
    let (last, note, completed) = loop {
        if common::interrupted() && !stopping {
            link.stop();
            stopping = true;
        }
        match next(&link)? {
            Event::Data(s) => data.push(s),
            Event::Done(s, note) => break (s, note, true),
            Event::Stopped(s, note) => break (s, note, false),
            Event::Error(e) => return Err(e),
        }
    };
    drop(link);
    report(last);
    eprintln!("{note}");
    let check = last.check();
    println!("elapsed_ms,delta_deg,encoder,speed_raw,iq_raw,volts,temperature_C,fault");
    for s in &data {
        let a = s.axes[i];
        println!(
            "{:.3},{:.3},{},{},{},{:.2},{},{}",
            s.at.duration_since(data[0].at).as_secs_f64() * 1000.,
            output_degrees(a.angle.saturating_sub(start)),
            a.encoder,
            a.speed,
            a.iq,
            a.status.volts,
            a.status.temperature,
            a.status.fault
        );
    }
    check?;
    if !completed {
        return Err("motion not confirmed".into());
    }
    Ok(())
}
