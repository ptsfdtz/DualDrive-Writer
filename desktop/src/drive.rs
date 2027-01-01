//! One owner of the port. Polling is read-only, each jog is a bounded transaction.
use crate::bus::{self, Status, sum};
use serialport::SerialPort;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

// TS5003-10 reports 0x92 and accepts 0xA7 in hundredths of a motor degree.
// The output shaft turns once per ten motor turns. 0x9C has its own encoder scale.
pub(crate) const REDUCTION: i64 = 10;
const COUNTS_PER_MOTOR_DEGREE: i64 = 100;
pub(crate) const COUNTS_PER_OUTPUT_DEGREE: i64 = COUNTS_PER_MOTOR_DEGREE * REDUCTION;
// A half-cosine velocity ramp has zero acceleration at both joins.
// Evaluate cumulative displacement, then difference rounded positions. This
// avoids rounding drift and losing sub-count increments at low speeds.
pub const PERIOD: Duration = Duration::from_millis(5);
pub const MIN_DEG_S: f64 = 0.5;
pub const CRUISE_DEG_S: f64 = 4.0;
// Independent jog setting. Paired XY motion computes its own shaft rates.
pub const MAX_JOG_DEG_S: f64 = 10.0;
pub const RAMP_SECONDS: f64 = 0.150;
#[cfg(test)]
const CRUISE: f64 = CRUISE_DEG_S * COUNTS_PER_OUTPUT_DEGREE as f64;
pub(crate) const MAX_INCREMENT: i64 = 100;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Ramp {
    pub(crate) distance: f64,
    pub(crate) ramp: f64,
    pub(crate) speed: f64,
    pub(crate) duration: f64,
    entry: f64,
    pub(crate) exit: f64,
    transition: f64,
    rate: f64,
}
impl Ramp {
    pub(crate) fn new(distance: f64, cruise: f64) -> Self {
        Self::profile(distance, 0., cruise, 0., cruise / RAMP_SECONDS).expect("stationary start")
    }

    pub(crate) fn xy(distance: f64, cruise: f64, rate_limit: f64) -> Self {
        Self::joined(distance, 0., cruise, 0., rate_limit).expect("stationary XY start")
    }

    // Mean slope of the XY half-cosine ramp. The path planner supplies
    // the limit in mm/s². Independent jogs use counts/s and Ramp::new.
    fn xy_rate(speed: f64, rate_limit: f64) -> f64 {
        (speed / RAMP_SECONDS + 24. * (speed - 20.).max(0.)).min(rate_limit)
    }

    pub(crate) fn joined(
        distance: f64,
        entry: f64,
        cruise: f64,
        exit: f64,
        rate_limit: f64,
    ) -> Option<Self> {
        Self::profile(
            distance,
            entry,
            cruise,
            exit,
            Self::xy_rate(cruise.max(entry), rate_limit),
        )
    }

    pub(crate) fn retarget_xy(
        self,
        t: f64,
        entry: f64,
        cruise: f64,
        rate_limit: f64,
    ) -> Option<Self> {
        // Once in the final brake, finish it. A new acceleration could overshoot.
        if t >= self.duration - self.ramp {
            return None;
        }
        let distance = self.distance - self.displacement(t);
        let exit = self.exit.min(cruise);
        let rate = Self::xy_rate(cruise.max(entry), rate_limit);
        // Do not lose existing braking capacity on a short segment.
        Self::profile(distance, entry, cruise, exit, rate)
            .or_else(|| Self::profile(distance, entry, cruise, exit, self.rate))
    }

    // A half-cosine transition has mean velocity (entry + exit)/2.
    // Keep velocity continuous when a feed change arrives mid-line. Reserve
    // braking distance first, reducing the attainable peak on short lines.
    fn profile(distance: f64, entry: f64, cruise: f64, exit: f64, rate: f64) -> Option<Self> {
        debug_assert!(cruise.is_finite() && cruise > 0. && entry >= 0.);
        if cruise < exit || 2. * rate * distance + 1e-10 < (entry * entry - exit * exit).abs() {
            return None;
        }
        if distance == 0. {
            return Some(Self {
                distance,
                ramp: 0.,
                speed: 0.,
                duration: 0.,
                entry,
                exit,
                rate,
                transition: 0.,
            });
        }
        let speed = cruise.min((rate * distance + 0.5 * (entry * entry + exit * exit)).sqrt());
        let transition = (speed - entry).abs() / rate;
        let ramp = (speed - exit).max(0.) / rate;
        let flat =
            (distance - 0.5 * ((entry + speed) * transition + (speed + exit) * ramp)).max(0.);
        Some(Self {
            distance,
            ramp,
            speed,
            duration: transition + flat / speed + ramp,
            entry,
            exit,
            rate,
            transition,
        })
    }

    pub(crate) fn velocity(&self, t: f64) -> f64 {
        let edge =
            |dt: f64, duration: f64| 0.5 * (1. - (std::f64::consts::PI * dt / duration).cos());
        if t >= self.duration {
            self.exit
        } else if t <= 0. {
            self.entry
        } else if t < self.transition {
            self.entry + (self.speed - self.entry) * edge(t, self.transition)
        } else if t <= self.duration - self.ramp {
            self.speed
        } else {
            self.exit + (self.speed - self.exit) * edge(self.duration - t, self.ramp)
        }
    }

    pub(crate) fn displacement(&self, t: f64) -> f64 {
        if t >= self.duration {
            return self.distance;
        }
        if t <= 0. {
            return 0.;
        }
        let edge = |dt: f64, duration: f64| {
            let w = std::f64::consts::PI / duration;
            0.5 * (dt - (w * dt).sin() / w)
        };
        if t < self.transition {
            self.entry * t + (self.speed - self.entry) * edge(t, self.transition)
        } else if t <= self.duration - self.ramp {
            self.speed * t + 0.5 * (self.entry - self.speed) * self.transition
        } else {
            self.distance
                - self.exit * (self.duration - t)
                - (self.speed - self.exit) * edge(self.duration - t, self.ramp)
        }
    }
}

#[derive(Clone, Copy)]
struct Profile {
    distance: i64,
    curve: Ramp,
}
impl Profile {
    fn new(step: Step, speed: f64) -> Self {
        let distance = step.counts();
        Self {
            distance,
            curve: Ramp::new(distance as f64, speed * COUNTS_PER_OUTPUT_DEGREE as f64),
        }
    }
    fn target(&self, t: f64) -> i64 {
        (self.curve.displacement(t).round() as i64).clamp(0, self.distance)
    }
    fn path(&self, t: f64, round_trip: bool) -> (i64, bool) {
        if round_trip && t >= self.curve.duration {
            // Reverse at zero commanded speed without releasing the position loop.
            (
                self.distance - self.target(t - self.curve.duration),
                t >= self.curve.duration * 2.,
            )
        } else {
            (self.target(t), !round_trip && t >= self.curve.duration)
        }
    }
}

pub(crate) fn encoder_delta(raw: u16, origin: u16) -> i64 {
    // All allowed jogs are shorter than half a turn, including wrap at zero.
    let ticks = raw.wrapping_sub(origin) as i16;
    (f64::from(ticks) * 360. * COUNTS_PER_OUTPUT_DEGREE as f64 / 65536.).round() as i64
}

pub fn output_degrees(counts: i64) -> f64 {
    counts as f64 / COUNTS_PER_OUTPUT_DEGREE as f64
}
/// 0x9C/A7 speed is in motor degrees per second, before the gearbox.
pub fn output_speed(raw: i16) -> f64 {
    f64::from(raw) / REDUCTION as f64
}

pub fn encoder_degrees(raw: u16) -> f64 {
    f64::from(raw) * 360. / 65536.
}

type Result<T> = std::result::Result<T, String>;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    One,
    Two,
}
impl Axis {
    pub fn id(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Feedback {
    pub status: Status,
    pub speed: i16,
    pub encoder: u16,
    pub iq: i16,
    pub angle: i64,
}

impl Feedback {
    pub(crate) fn check_device(&self) -> Result<()> {
        let s = self.status;
        if s.fault != 0 {
            return Err(format!("驱动故障 0x{:02X} {}", s.fault, s.faults()));
        }
        if s.state != 0 {
            return Err(format!("驱动状态 0x{:02X}，不自动使能", s.state));
        }
        Ok(())
    }
    pub fn check(&self) -> Result<()> {
        self.check_device()?;
        if self.speed != 0 {
            return Err("轴未静止".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub axes: [Feedback; 2],
    pub at: Instant,
}
impl Sample {
    pub fn check(&self) -> Result<()> {
        if self.at.elapsed() > Duration::from_millis(600) {
            return Err("反馈过期".into());
        }
        for (i, a) in self.axes.iter().enumerate() {
            a.check().map_err(|e| format!("ID {}  {e}", i + 1))?
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Frame {
    Gains,
    Acceleration,
    Status,
    Speed,
    Angle,
    Step(i32),
    Stop,
}
impl Frame {
    pub(crate) fn encode(self, axis: Axis) -> Vec<u8> {
        let cmd = match self {
            Self::Gains => 0x30,
            Self::Acceleration => 0x33,
            Self::Status => 0x9a,
            Self::Speed => 0x9c,
            Self::Angle => 0x92,
            Self::Step(_) => 0xa7,
            Self::Stop => 0x81,
        };
        let mut tx = vec![0x3e, cmd, axis.id(), if cmd == 0xa7 { 4 } else { 0 }];
        tx.push(sum(&tx));
        if let Self::Step(increment) = self {
            let data = increment.to_le_bytes();
            tx.extend(data);
            tx.push(sum(&data));
        }
        tx
    }
    fn len(self) -> usize {
        match self {
            Self::Gains => 12,
            Self::Acceleration => 10,
            Self::Stop => 5,
            Self::Angle => 14,
            _ => 13,
        }
    }
    fn validate(self, tx: &[u8], rx: &[u8]) -> Result<()> {
        if matches!(self, Self::Stop) && rx == tx {
            return Ok(());
        }
        if rx.len() != self.len()
            || rx.len() < 6
            || rx[..3] != tx[..3]
            || rx[3] as usize + 6 != rx.len()
            || sum(&rx[..4]) != rx[4]
            || sum(&rx[5..rx.len() - 1]) != rx[rx.len() - 1]
        {
            return Err(format!("ID {} 指令 {:02X} 回包不匹配", tx[2], tx[1]));
        }
        Ok(())
    }
}

// One request, one verified reply. This reader cannot write or replay a step.
// Read just enough for a candidate, so an echo or a few stray bytes do not
// consume the next message or impose a full port timeout on the normal path.
fn receive_frame(input: &mut impl std::io::Read, frame: Frame, tx: &[u8]) -> Result<Vec<u8>> {
    let len = frame.len();
    let mut head = [0x3e, tx[1], tx[2], len.saturating_sub(6) as u8, 0];
    head[4] = sum(&head[..4]);
    let mut buffer = [0u8; 64];
    let (mut start, mut end) = (0, 0);
    let mut checksum = false;
    let mut echo = false;
    let mut wrong_id = false;
    let mut wrong_cmd = false;
    let mut wrong_head = false;
    let began = Instant::now();
    let fail = loop {
        while start < end {
            let tail = &buffer[start..end];
            if !matches!(frame, Frame::Stop) && tail.starts_with(tx) {
                echo = true;
                start += tx.len();
                continue;
            }
            if tail.starts_with(&head) {
                if tail.len() < len {
                    break;
                }
                if frame.validate(tx, &tail[..len]).is_ok() {
                    return Ok(tail[..len].to_vec());
                }
                checksum = true;
            } else if head.starts_with(tail) || tx.starts_with(tail) {
                break;
            } else if tail[0] == 0x3e && tail.len() >= 5 {
                if tail[1] != tx[1] {
                    wrong_cmd = true;
                } else if tail[2] != tx[2] {
                    wrong_id = true;
                } else {
                    wrong_head = true;
                }
            }
            start += 1;
        }
        if end == buffer.len() {
            break "超出同步窗口".to_owned();
        }
        if began.elapsed() >= Duration::from_millis(20) {
            break "超时".to_owned();
        }
        let until = (start + len).min(buffer.len());
        match input.read(&mut buffer[end..until]) {
            Ok(0) => break "应答不完整".to_owned(),
            Ok(n) => end += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => break "超时".to_owned(),
            Err(e) => break e.to_string(),
        }
    };
    let reason = if checksum {
        "数据校验失败"
    } else if wrong_id {
        "应答轴号不符"
    } else if wrong_cmd {
        "应答指令不符"
    } else if wrong_head {
        "帧头校验或长度不符"
    } else if echo {
        "只有回显，无有效应答"
    } else if end > 0 {
        "应答不完整或帧头错位"
    } else {
        "未收到应答"
    };
    let hint = if matches!(frame, Frame::Step(_)) {
        "，未重发位移"
    } else {
        ""
    };
    Err(format!(
        "ID {} 指令 {:02X} {reason}{hint}\n{fail} · {:.2} ms · TX={tx:02X?} RX={:02X?}",
        tx[2],
        tx[1],
        began.elapsed().as_secs_f64() * 1000.,
        &buffer[..end]
    ))
}

pub(crate) trait Link {
    // Keep the actual scheduler on the serial link. Test links can advance
    // an exact 5/6 ms clock or inject a late wake without touching hardware.
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn wait_until(&mut self, due: Instant) {
        let wait = due.saturating_duration_since(self.now());
        if !wait.is_zero() {
            thread::sleep(wait);
        }
    }
    fn exchange(&mut self, axis: Axis, f: Frame) -> Result<Vec<u8>>;
}
impl Link for Box<dyn SerialPort> {
    fn exchange(&mut self, axis: Axis, f: Frame) -> Result<Vec<u8>> {
        use std::io::Write;
        let tx = f.encode(axis);
        if !matches!(f, Frame::Stop) && self.bytes_to_read().map_err(|e| e.to_string())? != 0 {
            return Err("总线出现额外数据".into());
        }
        self.write_all(&tx).map_err(|e| e.to_string())?;
        receive_frame(self, f, &tx)
    }
}
/// Firmware values as reported by 0x30 and 0x33. Each gain pair is [Kp, Ki].
#[derive(Debug, PartialEq, Eq)]
pub struct Parameters {
    pub position: [u8; 2],
    pub speed: [u8; 2],
    pub torque: [u8; 2],
    pub acceleration_raw: i32,
}

fn read_parameters_at(link: &mut impl Link, axis: Axis) -> Result<Parameters> {
    // Both TS5003-10s return six gain bytes, despite the manual saying seven.
    let gains = link.exchange(axis, Frame::Gains)?;
    let accel = link.exchange(axis, Frame::Acceleration)?;
    Ok(Parameters {
        position: [gains[5], gains[6]],
        speed: [gains[7], gains[8]],
        torque: [gains[9], gains[10]],
        acceleration_raw: i32::from_le_bytes(accel[5..9].try_into().unwrap()),
    })
}

pub fn read_parameters() -> Result<[Parameters; 2]> {
    let mut port = bus::open()?;
    Ok([
        read_parameters_at(&mut port, Axis::One)?,
        read_parameters_at(&mut port, Axis::Two)?,
    ])
}

fn angle(link: &mut impl Link, axis: Axis) -> Result<i64> {
    let rx = link.exchange(axis, Frame::Angle)?;
    Ok(i64::from_le_bytes(rx[5..13].try_into().unwrap()))
}
fn read_axis(link: &mut impl Link, axis: Axis) -> Result<Feedback> {
    let rx = link.exchange(axis, Frame::Status)?;
    let status = bus::decode(&Frame::Status.encode(axis).try_into().unwrap(), &rx)?;
    let b = link.exchange(axis, Frame::Speed)?;
    Ok(Feedback {
        status,
        speed: i16::from_le_bytes([b[8], b[9]]),
        iq: i16::from_le_bytes([b[6], b[7]]),
        encoder: u16::from_le_bytes([b[10], b[11]]),
        angle: angle(link, axis)?,
    })
}
pub(crate) fn poll(link: &mut impl Link) -> Result<Sample> {
    Ok(Sample {
        axes: [read_axis(link, Axis::One)?, read_axis(link, Axis::Two)?],
        at: Instant::now(),
    })
}

pub(crate) fn stop_both(link: &mut impl Link) -> Result<()> {
    // Always try the second axis, even if the first acknowledgement is missing.
    let a = link.exchange(Axis::One, Frame::Stop);
    let b = link.exchange(Axis::Two, Frame::Stop);
    if a.is_err() || b.is_err() {
        return Err("停止回包不完整，请立即检查实机并切断驱动电源".into());
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Step {
    #[default]
    Tenth,
    One,
    Five,
    Ten,
}
impl Step {
    fn counts(self) -> i64 {
        match self {
            Self::Tenth => COUNTS_PER_OUTPUT_DEGREE / 10,
            Self::One => COUNTS_PER_OUTPUT_DEGREE,
            Self::Five => 5 * COUNTS_PER_OUTPUT_DEGREE,
            Self::Ten => 10 * COUNTS_PER_OUTPUT_DEGREE,
        }
    }
    pub fn degrees(self) -> f64 {
        output_degrees(self.counts())
    }
}
#[derive(Clone, Copy)]
struct Jog {
    step: Step,
    speed: f64,
    axis: Axis,
    positive: bool,
    round_trip: bool,
    reference: Sample,
}
fn jog(
    link: &mut impl Link,
    job: Jog,
    cancel: &AtomicBool,
    mut feedback: impl FnMut(Sample),
) -> Result<(Sample, String)> {
    let axis = job.axis;
    let index = (axis.id() - 1) as usize;
    let before = poll(link)?;
    before.check()?;
    job.reference.check()?;
    for (now, old) in before.axes.iter().zip(job.reference.axes) {
        if now.angle.abs_diff(old.angle) > 15 {
            return Err("预检时轴位置已变化".into());
        }
    }
    let start = before.axes[index].angle;
    if cancel.load(Ordering::SeqCst) {
        return Err("点动已取消".into());
    }
    let profile = Profile::new(job.step, job.speed);
    let direction = if job.positive { 1 } else { -1 };
    let requested = if job.round_trip {
        0
    } else {
        direction * profile.distance
    };
    let other = if axis == Axis::One {
        Axis::Two
    } else {
        Axis::One
    };
    let movement = (|| {
        let begin = link.now();
        let mut due = begin;
        let mut last = begin;
        let mut elapsed = Duration::ZERO;
        let mut sent = 0;
        let mut peak = 0;
        let mut current = before;
        let mut cycle = 0;
        loop {
            link.wait_until(due);
            if cancel.load(Ordering::SeqCst) {
                return Err("点动中止".into());
            }
            let now = link.now();
            // Stretch the jog instead of chasing missed scheduler slots at high speed.
            let dt = now.duration_since(last);
            elapsed += dt.min(PERIOD * 3 / 2);
            let (position, finished) = profile.path(elapsed.as_secs_f64(), job.round_trip);
            let target = direction * position;
            let increment = target - sent;
            if dt > Duration::from_millis(25) || increment.abs() > MAX_INCREMENT {
                return Err("控制周期超时，未追发增量".into());
            }
            last = now;
            // At most one position command per tick. No retransmission, no
            // zero-velocity barrier. Each reply includes encoder, speed and Iq.
            let frame = if increment == 0 {
                Frame::Speed
            } else {
                Frame::Step(increment as i32)
            };
            let b = link.exchange(axis, frame)?;
            sent = target;
            let active = &mut current.axes[index];
            active.speed = i16::from_le_bytes([b[8], b[9]]);
            active.iq = i16::from_le_bytes([b[6], b[7]]);
            active.encoder = u16::from_le_bytes([b[10], b[11]]);
            let offset = encoder_delta(active.encoder, before.axes[index].encoder);
            peak = peak.max(direction * offset);
            active.angle = start.saturating_add(offset);
            if active.speed.unsigned_abs() >= 160 || offset.abs_diff(sent) > 155 {
                return Err(format!(
                    "跟随异常，偏差 {:+.3}°，转速 {}，Iq {}",
                    output_degrees(offset - sent),
                    active.speed,
                    active.iq
                ));
            }
            current.at = Instant::now();
            // Stagger auxiliary reads so no tick has more than two exchanges.
            match cycle % 10 {
                1 | 6 => {
                    let (id, k) = if cycle % 10 == 1 {
                        (axis, index)
                    } else {
                        (other, 1 - index)
                    };
                    let rx = link.exchange(id, Frame::Status)?;
                    current.axes[k].status =
                        bus::decode(&Frame::Status.encode(id).try_into().unwrap(), &rx)?;
                    current.axes[k].check_device()?;
                }
                3 | 8 => {
                    let idle = angle(link, other)?;
                    if idle.abs_diff(before.axes[1 - index].angle) > 15 {
                        return Err("另一轴位置发生变化".into());
                    }
                    current.axes[1 - index].angle = idle;
                }
                _ => {}
            }
            feedback(current);
            cycle += 1;
            if finished {
                break;
            }
            due += PERIOD;
            if due <= now {
                // Skip a missed time slot instead of sending a burst.
                due = now + PERIOD;
            }
        }
        if job.round_trip && peak.abs_diff(profile.distance) > 35 {
            return Err(format!(
                "折返点偏差过大，实际 {:+.3}°",
                output_degrees(direction * peak)
            ));
        }
        // Only the final position needs to settle. Verify with 0x92 before release.
        let finish = Instant::now();
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("点动中止".into());
            }
            let s = poll(link)?;
            s.axes[index].check_device()?;
            s.axes[1 - index].check()?;
            if s.axes[1 - index]
                .angle
                .abs_diff(before.axes[1 - index].angle)
                > 15
            {
                return Err("收尾时反馈异常".into());
            }
            feedback(s);
            let reached = s.axes[index].angle;
            if finish.elapsed() >= Duration::from_millis(125)
                && reached.saturating_sub(start).abs_diff(requested) <= 35
                && s.axes[index].speed.unsigned_abs() <= 3
            {
                return Ok((reached, direction * peak));
            }
            if finish.elapsed() > Duration::from_millis(500) {
                return Err("终点位置未稳定".into());
            }
            thread::sleep(Duration::from_millis(4));
        }
    })();
    // An ACK timeout cannot establish that the device did not receive the step.
    link.exchange(axis, Frame::Stop)
        .map_err(|_| "停止指令未确认，请检查实机")?;
    let (reached, peak) = movement?;
    thread::sleep(Duration::from_millis(120));
    let mut after = poll(link)?;
    for _ in 0..4 {
        if after.check().is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(45));
        after = poll(link)?;
    }
    after.check()?;
    let delta = reached.saturating_sub(start);
    let settled = after.axes[index].angle.saturating_sub(start);
    if delta.abs_diff(requested) > 35
        || settled.abs_diff(requested) > 100
        || before.axes[1 - index]
            .angle
            .abs_diff(after.axes[1 - index].angle)
            > 15
    {
        return Err(format!(
            "反馈异常，到位 {:+.3}°，停止后 {:+.3}°",
            output_degrees(delta),
            output_degrees(settled)
        ));
    }
    let drift = if settled.abs_diff(requested) > 55.min(job.step.counts() as u64 / 5) {
        "  ·  停止后回弹"
    } else {
        ""
    };
    let turn = if job.round_trip {
        format!("折返 {:+.3}°   ·   ", output_degrees(peak))
    } else {
        String::new()
    };
    Ok((
        after,
        format!(
            "ID {}   {turn}目标 {:+.1}°   ·   停止前 {:+.3}°   ·   停止后 {:+.3}°{drift}",
            axis.id(),
            output_degrees(requested),
            output_degrees(delta),
            output_degrees(settled)
        ),
    ))
}

pub enum Event {
    Data(Sample),
    Done(Sample, String),
    Stopped(Sample, String),
    Error(String),
}
enum Request {
    Jog(Jog),
    Stop,
    Close,
}
pub struct Session {
    requests: mpsc::Sender<Request>,
    pub events: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Session {
    pub fn connect() -> Self {
        let (tx, rx) = mpsc::channel();
        let (events, inbox) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let worker = thread::spawn(move || {
            if let Err(e) = run(rx, &events, &signal) {
                let _ = events.send(Event::Error(e));
            }
        });
        Self {
            requests: tx,
            events: inbox,
            cancel,
            worker: Some(worker),
        }
    }
    pub fn step(&self, axis: Axis, positive: bool, reference: Sample, step: Step) -> bool {
        self.step_at(axis, positive, reference, step, CRUISE_DEG_S)
    }
    pub fn step_at(
        &self,
        axis: Axis,
        positive: bool,
        reference: Sample,
        step: Step,
        speed: f64,
    ) -> bool {
        if !(MIN_DEG_S..=MAX_JOG_DEG_S).contains(&speed) {
            return false;
        }
        self.submit(Jog {
            axis,
            positive,
            reference,
            step,
            speed,
            round_trip: false,
        })
    }
    pub fn stroke(&self, axis: Axis, positive: bool, reference: Sample, step: Step) -> bool {
        self.submit(Jog {
            axis,
            positive,
            reference,
            step,
            round_trip: true,
            speed: CRUISE_DEG_S,
        })
    }
    fn submit(&self, job: Jog) -> bool {
        self.requests.send(Request::Jog(job)).is_ok()
    }
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.requests.send(Request::Stop);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.requests.send(Request::Close);
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}
fn run(
    rx: mpsc::Receiver<Request>,
    events: &mpsc::Sender<Event>,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut port = bus::open()?;
    let last = poll(&mut port)?;
    let _ = events.send(Event::Data(last));
    loop {
        let event = match rx.recv_timeout(Duration::from_millis(180)) {
            Ok(Request::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Ok(Request::Stop) => {
                stop_both(&mut port)?;
                thread::sleep(Duration::from_millis(100));
                let last = poll(&mut port)?;
                if last.axes.iter().any(|a| a.speed != 0) {
                    return Err("停止后仍报告转速，请立即检查实机".into());
                }
                cancel.store(false, Ordering::SeqCst);
                Event::Stopped(last, "双轴已收到停止指令，回读转速为 0".into())
            }
            Ok(Request::Jog(job)) => match jog(&mut port, job, cancel, |s| {
                let _ = events.send(Event::Data(s));
            }) {
                // A stop/close request follows the cancellation flag. Process it before accepting another jog.
                _ if cancel.load(Ordering::SeqCst) => continue,
                Ok((data, msg)) => Event::Done(data, msg),
                Err(e) => {
                    stop_both(&mut port)?;
                    thread::sleep(Duration::from_millis(120));
                    let last = poll(&mut port)?;
                    if last.axes.iter().any(|a| a.speed != 0) {
                        return Err(format!("{e}，停止后仍有转速"));
                    }
                    Event::Stopped(last, format!("{e}，已停止，转速为 0"))
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let last = poll(&mut port)?;
                Event::Data(last)
            }
        };
        if events.send(event).is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn observed_stationary_positions_match_output_encoder() {
        for (raw, encoder) in [
            (212787, 38736),
            (159083, 28960),
            (213895, 38938),
            (159107, 28964),
        ] {
            let shaft = output_degrees(raw);
            assert!((shaft - encoder_degrees(encoder)).abs() < 360. / 65536.);
        }
        assert_eq!(output_degrees(-360000), -360.);
        assert_eq!(output_degrees(360050 - 359950), 0.1);
        assert_eq!(output_degrees(-100), -0.1);
    }

    #[test]
    fn jog_choices_and_wire_payloads() {
        assert!(Step::default() == Step::Tenth);
        for (step, ticks) in [
            (Step::Tenth, 100),
            (Step::One, 1000),
            (Step::Five, 5000),
            (Step::Ten, 10000),
        ] {
            for direction in [-1, 1] {
                let mut prev = 0;
                let mut total = 0;
                let profile = Profile::new(step, CRUISE_DEG_S);
                for tick in 0..=1000 {
                    let next = profile.target(tick as f64 * 0.005);
                    let increment = (next - prev) * direction;
                    assert!((0..=21).contains(&(next - prev)));
                    let tx = Frame::Step(increment as i32).encode(Axis::Two);
                    assert_eq!(&tx[..5], &[62, 167, 2, 4, 235]);
                    assert_eq!(tx[9], sum(&tx[5..9]));
                    total += i32::from_le_bytes(tx[5..9].try_into().unwrap()) as i64;
                    prev = next;
                }
                assert_eq!(total, direction * ticks);
            }
        }
    }

    #[derive(Default)]
    pub(crate) struct Fake {
        clock: Option<Instant>,
        angles: [i64; 2],
        steps: usize,
        increments: Vec<i64>,
        stops: Vec<Axis>,
        lost_ack: bool,
        fault: u8,
    }
    impl Link for Fake {
        fn now(&self) -> Instant {
            self.clock.unwrap_or_else(Instant::now)
        }
        fn wait_until(&mut self, due: Instant) {
            self.clock = Some(due);
        }
        fn exchange(&mut self, axis: Axis, f: Frame) -> Result<Vec<u8>> {
            let i = axis.id() as usize - 1;
            let tx = f.encode(axis);
            let enc = ((self.angles[i].rem_euclid(360000) as f64 * 65536. / 360000.).round() as i64
                as u16)
                .to_le_bytes();
            let data = match f {
                Frame::Gains => vec![100, 100, 40, 30, 50, 50],
                Frame::Acceleration => 0i32.to_le_bytes().to_vec(),
                Frame::Status => vec![31, 172, 4, 0, 0, 0, self.fault],
                Frame::Speed => vec![31, 0, 0, 0, 0, enc[0], enc[1]],
                Frame::Angle => self.angles[i].to_le_bytes().to_vec(),
                Frame::Step(_) => {
                    self.steps += 1;
                    self.increments
                        .push(i32::from_le_bytes(tx[5..9].try_into().unwrap()) as i64);
                    self.angles[i] += i32::from_le_bytes(tx[5..9].try_into().unwrap()) as i64;
                    if self.lost_ack {
                        return Err("timeout".into());
                    }
                    vec![31, 0, 0, 0, 0, enc[0], enc[1]]
                }
                Frame::Stop => {
                    self.stops.push(axis);
                    return Ok(tx);
                }
            };
            let mut rx = tx[..3].to_vec();
            rx.push(data.len() as u8);
            rx.push(sum(&rx));
            rx.extend(&data);
            rx.push(sum(&data));
            f.validate(&tx, &rx)?;
            Ok(rx)
        }
    }
    fn job(link: &mut Fake) -> Jog {
        Jog {
            axis: Axis::Two,
            positive: false,
            round_trip: false,
            step: Step::One,
            speed: CRUISE_DEG_S,
            reference: poll(link).unwrap(),
        }
    }
    #[test]
    fn ramps_are_symmetric_and_short_jogs_reduce_peak_speed() {
        for step in [Step::Tenth, Step::One, Step::Five, Step::Ten] {
            let p = Profile::new(step, CRUISE_DEG_S);
            assert!(p.curve.ramp <= RAMP_SECONDS && p.curve.speed <= CRUISE);
            assert!((p.curve.speed / p.curve.ramp - CRUISE / RAMP_SECONDS).abs() < 1e-6);
            assert_eq!(p.curve.speed < CRUISE, step == Step::Tenth);
            assert_eq!(p.target(0.005), 0);
            assert_eq!(p.target(p.curve.duration - 0.005), p.distance);
            for i in 0..=100 {
                let t = p.curve.duration * i as f64 / 100.;
                assert!((p.target(t) + p.target(p.curve.duration - t) - p.distance).abs() <= 1);
            }
            assert_eq!(p.path(p.curve.duration, true), (p.distance, false));
            assert_eq!(p.path(p.curve.duration * 2., true), (0, true));
            assert_eq!(p.path(p.curve.duration + 0.003, false), (p.distance, true));
        }
    }

    #[test]
    fn encoder_wrap_in_both_directions() {
        assert_eq!(encoder_delta(1, 65535), 11);
        assert_eq!(encoder_delta(65535, 1), -11);
        assert_eq!(encoder_delta(350, 64975), 5004);
    }

    #[test]
    fn read_back_actual_pid_frame_and_check_corruption() {
        let tx = Frame::Gains.encode(Axis::One);
        let mut rx = [
            0x3e, 0x30, 1, 6, 0x75, 0x64, 0x64, 0x28, 0x1e, 0x32, 0x32, 0x72,
        ];
        Frame::Gains.validate(&tx, &rx).unwrap();
        rx[9] ^= 1;
        assert!(Frame::Gains.validate(&tx, &rx).is_err());
        let mut link = Fake::default();
        let p = read_parameters_at(&mut link, Axis::Two).unwrap();
        assert_eq!(p.position, [100, 100]);
        assert_eq!(p.speed, [40, 30]);
        assert_eq!(p.torque, [50, 50]);
        assert_eq!(p.acceleration_raw, 0);
        assert_eq!(link.steps, 0);
        assert!(link.stops.is_empty());
    }

    #[test]
    fn stroke_returns_to_start_and_stops_only_once() {
        let mut link = Fake::default();
        let mut j = job(&mut link);
        j.round_trip = true;
        j.step = Step::Tenth;
        let (after, _) = jog(&mut link, j, &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(
            link.increments.iter().filter(|n| **n < 0).sum::<i64>(),
            -100
        );
        assert_eq!(link.increments.iter().filter(|n| **n > 0).sum::<i64>(), 100);
        assert_eq!(link.stops, [Axis::Two]);
        assert_eq!(after.axes.map(|x| x.angle), [0, 0]);
    }

    #[test]
    fn extended_jog_keeps_the_existing_frame_bound() {
        let mut link = Fake::default();
        let mut j = job(&mut link);
        j.speed = MAX_JOG_DEG_S;
        j.step = Step::Five;
        let (after, _) = jog(&mut link, j, &AtomicBool::new(false), |_| {}).unwrap();
        assert!(link.increments.iter().all(|n| n.abs() <= MAX_INCREMENT));
        assert_eq!(after.axes.map(|x| x.angle), [0, -5000]);
        assert_eq!(link.stops, [Axis::Two]);
        assert_eq!(output_speed(-100), -10.);
    }

    #[test]
    fn reverse_output_degree_only_drives_selected_axis() {
        let mut link = Fake {
            angles: [212787, 159083],
            ..Default::default()
        };
        let j = job(&mut link);
        let (after, msg) = jog(&mut link, j, &AtomicBool::new(false), |_| {}).unwrap();
        assert!(link.steps > 30);
        assert!(link.increments.iter().all(|n| (-100..0).contains(n)));
        assert_eq!(link.stops, [Axis::Two]);
        assert_eq!(after.axes.map(|x| x.angle), [212787, 158083]);
        assert!(msg.contains("-1.000°"));
    }
    #[test]
    fn stop_even_if_step_ack_lost() {
        let mut link = Fake {
            lost_ack: true,
            ..Default::default()
        };
        let j = job(&mut link);
        assert!(jog(&mut link, j, &AtomicBool::new(false), |_| {}).is_err());
        assert_eq!(link.steps, 1);
        assert_eq!(link.stops, [Axis::Two]);
    }
    #[test]
    fn cancel_between_chunks() {
        let mut link = Fake::default();
        let j = job(&mut link);
        let cancel = AtomicBool::new(false);
        assert!(
            jog(&mut link, j, &cancel, |s| {
                if s.axes[1].angle != 0 {
                    cancel.store(true, Ordering::SeqCst)
                }
            })
            .is_err()
        );
        assert!(link.steps > 0 && link.steps < 30);
        assert_eq!(link.stops, [Axis::Two]);
    }
    #[test]
    fn no_motion_on_fault_stale_data_or_position_change() {
        let mut link = Fake::default();
        let mut j = job(&mut link);
        let cancel = AtomicBool::new(false);
        link.fault = 2;
        assert!(jog(&mut link, j, &cancel, |_| {}).is_err());
        link.fault = 0;
        link.angles[0] = 200;
        assert!(jog(&mut link, j, &cancel, |_| {}).is_err());
        link.angles[0] = 0;
        j.reference.at -= Duration::from_secs(1);
        assert!(jog(&mut link, j, &cancel, |_| {}).is_err());
        assert_eq!(link.steps, 0);
    }

    #[test]
    fn drive_faults_are_authoritative_and_telemetry_is_retained() {
        let mut axis = poll(&mut Fake::default()).unwrap().axes[0];
        axis.status.volts = 23.94;
        axis.status.amps = 0.37;
        axis.status.temperature = 52;
        axis.iq = -170;
        assert!(axis.check().is_ok());
        axis.status.fault = 2;
        assert!(axis.check().is_err());
        axis.status.fault = 0;
        axis.status.state = 1;
        assert!(axis.check().is_err());
        axis.status.state = 0;
        axis.speed = 2;
        assert!(axis.check().is_err());
    }

    fn sample_step(id: u8) -> Vec<u8> {
        let mut b = vec![0x3e, 0xa7, id, 7, 0, 35, 0, 0, 3, 0, 0xdb, 0x10, 0];
        b[4] = sum(&b[..4]);
        b[12] = sum(&b[5..12]);
        b
    }
    #[test]
    fn aligned_or_shifted_step_ack_is_received_once() {
        let f = Frame::Step(18);
        let tx = f.encode(Axis::One);
        let ok = sample_step(1);
        let mut bad = ok.clone();
        bad[12] ^= 1;
        for prefix in [
            vec![],
            tx.clone(),
            vec![0, 0xff, 0x3e, 0xa7],
            sample_step(2),
            bad,
            vec![0x3e, 0x9c, 1, 7, 1],
        ] {
            let data = [prefix, ok.clone(), vec![0x99, 0x98]].concat();
            let mut input = data.as_slice();
            assert_eq!(receive_frame(&mut input, f, &tx).unwrap(), ok);
            assert_eq!(input, [0x99, 0x98]);
        }
    }
    #[test]
    fn split_echo_and_ack_can_arrive_one_byte_at_a_time() {
        struct Split<'a>(&'a [u8]);
        impl std::io::Read for Split<'_> {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(&mut b[..1])
            }
        }
        let f = Frame::Step(-57);
        let tx = f.encode(Axis::Two);
        let ok = sample_step(2);
        let data = [tx.clone(), ok.clone()].concat();
        assert_eq!(receive_frame(&mut Split(&data), f, &tx).unwrap(), ok);
        let stop = Frame::Stop.encode(Axis::One);
        assert_eq!(
            receive_frame(&mut Split(&stop), Frame::Stop, &stop).unwrap(),
            stop
        );
    }
    #[test]
    fn unverified_ack_never_moves_software_position_forward() {
        let f = Frame::Step(18);
        let tx = f.encode(Axis::One);
        let ok = sample_step(1);
        for i in 0..ok.len() {
            let mut bad = ok.clone();
            bad[i] ^= 1;
            let err = receive_frame(&mut bad.as_slice(), f, &tx).unwrap_err();
            assert!(err.contains("未重发位移") && err.contains("RX="));
        }
        for bytes in [
            vec![],
            tx.clone(),
            sample_step(2),
            ok[..9].to_vec(),
            vec![0x3e; 80],
        ] {
            assert!(receive_frame(&mut bytes.as_slice(), f, &tx).is_err());
        }
    }

    #[test]
    fn recorded_a7_frames_survive_alignment_noise_without_writes() {
        use std::io::{BufRead, BufReader};
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../import/高速台架实测.zip");
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        let bytes = |hex: &str| {
            (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect::<Vec<u8>>()
        };
        let mut counts = [0; 2];
        for i in 0..archive.len() {
            let entry = archive.by_index(i).unwrap();
            if !entry.name().ends_with(".csv") {
                continue;
            }
            let mut lines = BufReader::new(entry).lines();
            if !lines.next().is_some_and(|s| s.unwrap().ends_with(",tx,rx")) {
                continue;
            }
            for line in lines {
                let line = line.unwrap();
                let mut it = line.rsplit(',');
                let (Some(rx), Some(tx)) = (it.next(), it.next()) else {
                    continue;
                };
                if !tx.starts_with("3ea7") {
                    continue;
                }
                let (tx, rx) = (bytes(tx), bytes(rx));
                let axis = if tx[2] == 1 { Axis::One } else { Axis::Two };
                let frame = Frame::Step(i32::from_le_bytes(tx[5..9].try_into().unwrap()));
                assert_eq!(tx, frame.encode(axis));
                assert_eq!(receive_frame(&mut rx.as_slice(), frame, &tx).unwrap(), rx);
                let shifted = [&[0xff, 0x3e, 0][..], &tx, &rx].concat();
                assert_eq!(
                    receive_frame(&mut shifted.as_slice(), frame, &tx).unwrap(),
                    rx
                );
                counts[usize::from(tx[2] - 1)] += 1;
            }
        }
        assert_eq!(counts, [10023, 10735]);
    }
}
