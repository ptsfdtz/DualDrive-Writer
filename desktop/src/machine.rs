//! One worker owns COM5 from the first read through the final three-device stop.
//! Only this worker advances live XY. The GPUI event loop consumes feedback.
use crate::drive::{self, Axis, Frame, Link, Sample};
use crate::motion::{CENTER, P, Rates};
use crate::servo::{self, Position, Setup, Transfer};
use crate::trajectory::{self, Line, Order, offsets};
use serialport::SerialPort;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, String>;
const AXES: [Axis; 2] = [Axis::One, Axis::Two];
// Two ~1.7 ms exchanges per pair. A staggered status read can extend a
// tick slightly. Never send more displacement to make up a late reply.
pub const PAIR_PERIOD: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Ready,
    Lifting,
    Lowering,
    Travel,
    Writing,
    Paused,
    Holding,
}
#[derive(Clone, Copy, Debug)]
pub struct State {
    /// Sample time in the serial worker, independent of UI / stdout latency.
    pub at: Instant,
    pub xy: P,
    pub down: bool,
    pub pen: Position,
    pub target: [i64; 2],
    pub measured: [i64; 2],
    pub speed: [i16; 2],
    /// Latest signed torque-current register, not amperes.
    pub iq: [i16; 2],
    /// Receipt times of the two unicast replies during Travel / Writing.
    pub reply_at: [Instant; 2],
    /// Interpolated XY speed in mm/s, after acceleration and joint limits.
    pub feed: f32,
    pub phase: Phase,
    pub line: usize,
    pub lines: usize,
}
pub enum Event {
    Ready(State),
    Progress(State),
    Finished(State),
    Closed,
    Error(String),
}

trait Hardware: Link {
    fn start_pen(&mut self, cfg: Setup, down: bool) -> Result<()>;
    fn pen_progress(
        &mut self,
        cfg: Setup,
        task: Transfer,
        stop: &AtomicBool,
    ) -> Result<(Position, bool)>;
    fn pen_status(&mut self, cfg: Setup) -> Result<Position>;
    fn set_pen(&mut self, cfg: Setup, down: bool, stop: &AtomicBool) -> Result<Position>;
    fn release_pen(&mut self) -> Result<()>;
    fn recover_bus(&mut self) -> Result<()> {
        Ok(())
    }
}
impl Hardware for Box<dyn SerialPort> {
    fn start_pen(&mut self, cfg: Setup, down: bool) -> Result<()> {
        servo::start_move(&mut **self, cfg, down)
    }
    fn pen_progress(
        &mut self,
        cfg: Setup,
        task: Transfer,
        stop: &AtomicBool,
    ) -> Result<(Position, bool)> {
        servo::progress(&mut **self, cfg, task, stop)
    }
    fn pen_status(&mut self, cfg: Setup) -> Result<Position> {
        servo::inspect(&mut **self, cfg)
    }
    fn set_pen(&mut self, cfg: Setup, down: bool, stop: &AtomicBool) -> Result<Position> {
        servo::position(&mut **self, cfg, down, stop)
    }
    fn release_pen(&mut self) -> Result<()> {
        servo::release(&mut **self)
    }
    fn recover_bus(&mut self) -> Result<()> {
        self.set_baud_rate(1_000_000).map_err(|e| e.to_string())?;
        self.clear(serialport::ClearBuffer::Input)
            .map_err(|e| e.to_string())
    }
}

#[derive(Default)]
struct Control {
    stop: AtomicBool,
    pause: AtomicBool,
    force_stop: AtomicBool,
    rates: [AtomicU32; 2],
    pen_profile: AtomicU8,
}
impl Control {
    fn set_rates(&self, rates: Rates) -> Result<()> {
        if !rates.valid(Rates::LIVE_MAX) {
            return Err(format!(
                "空移和书写速度须在 1～{} mm/s 之间",
                Rates::LIVE_MAX
            ));
        }
        for (dest, value) in self.rates.iter().zip([rates.travel, rates.writing]) {
            dest.store(value.to_bits(), Ordering::Relaxed);
        }
        Ok(())
    }
    fn rate(&self, down: bool, initial: Rates) -> f32 {
        let v = self.rates[usize::from(down)].load(Ordering::Relaxed);
        if v == 0 {
            initial.for_pen(down)
        } else {
            f32::from_bits(v)
        }
    }
    fn check(&self) -> Result<()> {
        if self.stop.load(Ordering::SeqCst) {
            Err("运动已中止".into())
        } else {
            Ok(())
        }
    }
}

/// One A7 reply can still describe a previous setpoint. Keep only two
/// issued increments for the velocity/position check, never future targets.
/// Below 10 deg/s keep the original absolute checks.
#[derive(Default, Clone, Copy)]
struct Tracking {
    last_step: i64,
    motor_dps: [i32; 2],
}
impl Tracking {
    fn violation(
        &mut self,
        target: i64,
        step: i64,
        actual: i64,
        predicted: i32,
        measured: i16,
    ) -> Option<&'static str> {
        let [a, b] = self.motor_dps;
        let low = predicted.min(a).min(b).min(0);
        let high = predicted.max(a).max(b).max(0);
        let speed = i32::from(measured);
        let (position_ok, speed_ok) = if high.max(-low) <= 100 {
            (actual.abs_diff(target) <= 155, speed.abs() < 160)
        } else {
            let last = target - step;
            let older = last - self.last_step;
            let min = target.min(last).min(older);
            let max = target.max(last).max(older);
            (
                actual >= min - 155 && actual <= max + 155,
                speed > low - 160 && speed < high + 160,
            )
        };
        self.last_step = step;
        self.motor_dps = [b, predicted];
        match (position_ok, speed_ok) {
            (true, true) => None,
            (false, true) => Some("位置跟随超差"),
            (true, false) => Some("瞬时转速越界"),
            (false, false) => Some("位置和转速越界"),
        }
    }
    #[cfg(test)]
    fn accepts(
        &mut self,
        target: i64,
        step: i64,
        actual: i64,
        predicted: i32,
        measured: i16,
    ) -> bool {
        self.violation(target, step, actual, predicted, measured)
            .is_none()
    }
}

// Carry the serial clock and feedback window across non-stop pen-down joins.
#[derive(Clone, Copy)]
struct Join {
    feed: f64,
    last: Instant,
    pen_check: Instant,
    history: [Tracking; 2],
    cycle: usize,
}

// Store the last second of replies in memory. No formatting or filesystem
// work on a live motion tick. Flush only after the stop sequence has run.
struct Reply {
    ms: f64,
    axis: u8,
    line: usize,
    feed: f32,
    target: i64,
    step: i64,
    encoder: u16,
    measured: i64,
    predicted: i32,
    speed: i16,
    iq: i16,
    temp: i8,
}

struct Machine<H: Hardware> {
    hardware: H,
    setup: Setup,
    origin: Sample,
    replies: std::collections::VecDeque<Reply>,
    state: State,
    active: bool,
    pen_known: bool,
    fast_confirmed: bool,
    control: Arc<Control>,
}
impl<H: Hardware> Machine<H> {
    fn open(mut hardware: H, setup: Setup, control: Arc<Control>) -> Result<Self> {
        let origin = drive::poll(&mut hardware)?;
        origin.check()?;
        let pen = hardware.pen_status(setup)?;
        let state = State {
            at: Instant::now(),
            xy: CENTER,
            down: false,
            pen,
            target: [0, 0],
            measured: [0, 0],
            speed: [0, 0],
            iq: [0, 0],
            reply_at: [origin.at; 2],
            feed: 0.,
            phase: Phase::Ready,
            line: 0,
            lines: 0,
        };
        let mut machine = Self {
            hardware,
            setup,
            origin,
            replies: std::collections::VecDeque::with_capacity(512),
            state,
            active: false,
            pen_known: false,
            fast_confirmed: false,
            control,
        };
        machine.read_axes(15)?;
        Ok(machine)
    }
    fn emit(&mut self, report: &mut impl FnMut(State)) {
        if !matches!(self.state.phase, Phase::Travel | Phase::Writing) {
            self.state.feed = 0.;
        }
        self.state.at = self.hardware.now();
        report(self.state);
    }
    fn read_axes(&mut self, limit: u64) -> Result<()> {
        let sample = drive::poll(&mut self.hardware)?;
        for (i, a) in sample.axes.iter().enumerate() {
            a.check_device()?;
            let val = a.angle.saturating_sub(self.origin.axes[i].angle);
            self.state.measured[i] = val;
            self.state.speed[i] = a.speed;
            self.state.iq[i] = a.iq;
            if a.speed.unsigned_abs() >= 160 || val.abs_diff(self.state.target[i]) > limit {
                return Err(format!(
                    "ID {} 偏差 {:+.3}°，速度 {}，Iq {}",
                    i + 1,
                    drive::output_degrees(val.saturating_sub(self.state.target[i])),
                    a.speed,
                    a.iq
                ));
            }
        }
        Ok(())
    }
    fn read_pen(&mut self) -> Result<()> {
        let actual = self.hardware.pen_status(self.setup)?;
        if self.pen_known
            && (!actual.torque || actual.raw.abs_diff(self.setup.goal(self.state.down)) > 8)
        {
            return Err(format!("舵机未保持目标，当前 {}", actual.raw));
        }
        self.state.pen = actual;
        Ok(())
    }
    fn monitor(&mut self) -> Result<()> {
        self.read_axes(if self.active { 45 } else { 15 })?;
        self.read_pen()
    }
    fn settle(&mut self) -> Result<()> {
        let start = Instant::now();
        let mut count = 0;
        loop {
            self.control.check()?;
            self.read_axes(155)?;
            if (0..2).all(|i| {
                self.state.target[i].abs_diff(self.state.measured[i]) <= 25
                    && self.state.speed[i].unsigned_abs() <= 3
            }) {
                count += 1;
                if count >= 2 {
                    return Ok(());
                }
            } else {
                count = 0;
            }
            if start.elapsed() > Duration::from_millis(450) {
                return Err("双轴未在终点稳定".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
    fn pen(&mut self, down: bool, report: &mut impl FnMut(State)) -> Result<()> {
        if self.pen_known && down == self.state.down {
            return Ok(());
        }
        self.settle()?;
        self.control.check()?;
        self.state.phase = if down {
            Phase::Lowering
        } else {
            Phase::Lifting
        };
        self.emit(report);
        self.active = true;
        let cfg = servo::PenProfile::from_byte(self.control.pen_profile.load(Ordering::Relaxed))
            .apply(self.setup);
        self.state.pen = self.hardware.set_pen(cfg, down, &self.control.stop)?;
        self.fast_confirmed = cfg.can_overlap();
        self.pen_known = true;
        self.state.down = down;
        self.read_axes(45)?;
        self.state.phase = Phase::Holding;
        self.emit(report);
        Ok(())
    }
    fn fast_ready(&self) -> bool {
        self.fast_confirmed
            && self.control.pen_profile.load(Ordering::Relaxed) == servo::PenProfile::Fast as u8
    }
    fn start_z(&mut self, down: bool, report: &mut impl FnMut(State)) -> Result<()> {
        self.control.check()?;
        self.hardware.start_pen(self.setup, down)?;
        self.state.phase = if down {
            Phase::Lowering
        } else {
            Phase::Lifting
        };
        self.emit(report);
        Ok(())
    }
    fn sample_z(&mut self, task: Transfer) -> Result<bool> {
        self.control.check()?;
        let (mut pos, ready) = self
            .hardware
            .pen_progress(self.setup, task, &self.control.stop)?;
        pos.protection = self.state.pen.protection;
        self.state.pen = pos;
        Ok(ready)
    }
    fn reverse_z(&mut self, report: &mut impl FnMut(State)) -> Result<bool> {
        let started = self.sample_z(Transfer::Reverse)?;
        if started {
            self.state.phase = Phase::Lowering;
            self.emit(report);
        }
        Ok(started)
    }
    fn finish_z(&mut self, down: bool, report: &mut impl FnMut(State)) -> Result<()> {
        self.sample_z(Transfer::Settle(down))?;
        self.state.down = down;
        self.state.phase = Phase::Holding;
        self.emit(report);
        Ok(())
    }
    fn pause_if_requested(&mut self, report: &mut impl FnMut(State)) -> Result<bool> {
        self.control.check()?;
        if !self.control.pause.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let restore = self.state.down;
        self.settle()?;
        self.pen(false, report)?;
        self.state.phase = Phase::Paused;
        self.emit(report);
        while self.control.pause.load(Ordering::SeqCst) {
            self.control.check()?;
            self.monitor()?;
            thread::sleep(Duration::from_millis(30));
        }
        self.control.check()?;
        if restore {
            self.pen(true, report)?;
        }
        Ok(true)
    }

    fn pair(
        &mut self,
        path: &Line,
        t: f64,
        dt: Duration,
        cycle: usize,
        history: &mut [Tracking; 2],
    ) -> Result<()> {
        let xy = path.at(t);
        let desired = offsets(xy, self.setup.directions);
        let rates = path.shaft_velocity(xy, t).ok_or("无法解算当前轴速度")?;
        let bound = path.joint_bound();
        if rates
            .iter()
            .any(|v| !v.is_finite() || v.abs() > bound + 0.01)
        {
            return Err("关节速度超出轨迹预检范围".into());
        }
        // Compute both step limits before the first write. Two counts
        // cover endpoint rounding. No catch-up bursts after a delayed tick.
        let max_step =
            ((bound * dt.as_secs_f64() * drive::COUNTS_PER_OUTPUT_DEGREE as f64).ceil() as i64 + 2)
                .max(drive::MAX_INCREMENT);
        let inc: [i64; 2] = std::array::from_fn(|i| desired[i] - self.state.target[i]);
        if inc.iter().any(|x| x.abs() > max_step) {
            return Err("双轴插补步幅超限，未追发".into());
        }
        for (i, axis) in AXES.into_iter().enumerate() {
            self.control.check()?;
            let frame = if inc[i] == 0 {
                Frame::Speed
            } else {
                Frame::Step(inc[i] as i32)
            };
            let b = self.hardware.exchange(axis, frame).map_err(|e| {
                format!(
                    "第 {} 段 · {e}\n轴 {} · 增量 {} · 目标 {}",
                    self.state.line,
                    axis.id(),
                    inc[i],
                    desired[i]
                )
            })?;
            self.state.reply_at[i] = self.hardware.now();
            let encoder = u16::from_le_bytes([b[10], b[11]]);
            let speed = i16::from_le_bytes([b[8], b[9]]);
            let iq = i16::from_le_bytes([b[6], b[7]]);
            let actual = drive::encoder_delta(encoder, self.origin.axes[i].encoder);
            let predicted =
                (rates[i] * (self.setup.directions[i] * drive::REDUCTION) as f64).round() as i32;
            if self.replies.len() == 512 {
                self.replies.pop_front();
            }
            self.replies.push_back(Reply {
                ms: self.state.reply_at[i]
                    .saturating_duration_since(self.origin.at)
                    .as_secs_f64()
                    * 1000.,
                axis: axis.id(),
                line: self.state.line,
                feed: path.velocity(t),
                target: desired[i],
                step: inc[i],
                encoder,
                measured: actual,
                predicted,
                speed,
                iq,
                temp: b[5] as i8,
            });
            let issue = history[i].violation(desired[i], inc[i], actual, predicted, speed);
            if let Some(cause) = issue {
                return Err(format!(
                    "ID {} {cause} · 第 {} 段 · XY {:.1} mm/s · Iq {iq} · 回读 {:.1} / 指令 {:.1} °/s · 角差 {:+.3}°",
                    axis.id(),
                    self.state.line,
                    path.velocity(t),
                    drive::output_speed(speed),
                    f64::from(predicted) / drive::REDUCTION as f64,
                    drive::output_degrees(actual - desired[i])
                ));
            }
            self.state.measured[i] = actual;
            self.state.speed[i] = speed;
            self.state.iq[i] = iq;
            self.state.target[i] = desired[i];
        }
        if cycle % 5 == 2 {
            let i = (cycle / 5) % 2;
            let axis = AXES[i];
            let b = self.hardware.exchange(axis, Frame::Status)?;
            let mut info = self.origin.axes[i];
            info.status = crate::bus::decode(&Frame::Status.encode(axis).try_into().unwrap(), &b)?;
            info.check_device()
                .map_err(|e| format!("ID {} {e}", axis.id()))?;
        }
        self.state.xy = xy;
        Ok(())
    }
    fn line(
        &mut self,
        mut path: Line,
        rates: Rates,
        join: &mut Option<Join>,
        before_stroke: bool,
        report: &mut impl FnMut(State),
    ) -> Result<()> {
        let paused = self.pause_if_requested(report)?;
        let prior = join
            .take()
            .filter(|_| !paused && self.state.down && path.down);
        path.set_entry(prior.map_or(0., |j| j.feed))?;
        // Poll at zero-speed stops. Do not switch baud rates in a moving join.
        let mut transfer = before_stroke
            && !path.down
            && path.from != path.to
            && self.pen_known
            && self.state.down
            && self.fast_ready();
        let mut lowering = false;
        let mut lift_at = None;
        if transfer {
            self.start_z(false, report)?;
            lift_at = Some(self.hardware.now());
            // The previous stroke ended at zero requested speed. Verify both
            // axes while the lift starts. The next travel ramps from zero.
            self.read_axes(155)?;
            self.sample_z(Transfer::Clearance)?;
            self.state.down = false;
        } else {
            if prior.is_none()
                && self.pen_known
                && path.down == self.state.down
                && !(path.down && self.fast_ready() && self.state.phase == Phase::Holding)
            {
                self.read_pen()?;
            }
            self.pen(path.down, report)?;
            transfer = before_stroke && !path.down && path.from != path.to && self.fast_ready();
        }
        if path.from == path.to {
            return Ok(());
        }
        let start = self.hardware.now();
        let mut due = prior.map_or(start, |j| j.last + PAIR_PERIOD);
        let mut last = prior.map_or(start, |j| j.last);
        let mut pen_check = prior.map_or(start, |j| j.pen_check);
        let mut elapsed = Duration::ZERO;
        let mut history = prior.map_or([Tracking::default(); 2], |j| j.history);
        let mut cycle = prior.map_or(0, |j| j.cycle);
        loop {
            self.hardware.wait_until(due);
            self.control.check()?;
            if self.control.pause.load(Ordering::SeqCst) {
                if transfer {
                    if lowering {
                        self.start_z(false, report)?;
                        lowering = false;
                    }
                    self.finish_z(false, report)?;
                    transfer = false;
                }
                self.pause_if_requested(report)?;
                // Reset timing even if resume arrived during the lift.
                // Resume with a new ramp at the held point. Paused time never
                // advances the interpolator and cannot cause a catch-up move.
                path = Line::new(
                    self.state.xy,
                    path.to,
                    path.down,
                    self.control.rate(path.down, rates),
                )?;
                due = self.hardware.now();
                last = due;
                pen_check = due;
                elapsed = Duration::ZERO;
                history = [Tracking::default(); 2];
            }
            let now = self.hardware.now();
            if now.duration_since(last) > Duration::from_millis(25) {
                return Err("双轴控制周期超时，未追发".into());
            }
            if !lowering && path.retime(elapsed.as_secs_f64(), self.control.rate(path.down, rates))
            {
                elapsed = Duration::ZERO;
            }
            // A TTL poll or scheduler stall must not cause a large position
            // jump on the next pair. Stretch the line instead.
            let max_dt = if path.joint_bound() > 10. {
                PAIR_PERIOD
            } else {
                PAIR_PERIOD * 3 / 2
            };
            let dt = now.duration_since(last).min(max_dt);
            elapsed += dt;
            last = now;
            let t = elapsed.as_secs_f64();
            self.state.phase = if path.down {
                Phase::Writing
            } else {
                Phase::Travel
            };
            self.pair(&path, t, dt, cycle, &mut history)?;
            self.state.feed = path.velocity(t);
            self.emit(report);
            cycle += 1;
            if t >= path.duration() {
                if path.exit() > 0. {
                    *join = Some(Join {
                        feed: path.exit(),
                        last,
                        pen_check,
                        history,
                        cycle,
                    });
                }
                break;
            }
            if transfer
                && !lowering
                && path.duration() - t <= 0.060
                && lift_at.is_none_or(|a| {
                    self.hardware.now().duration_since(a) >= Duration::from_millis(32)
                })
                && !self.control.pause.load(Ordering::SeqCst)
            {
                lowering = self.reverse_z(report)?;
                // One port, two baud rates. Exclude the TTL transaction
                // from trajectory time and never compensate with a jump.
                due = self.hardware.now();
                last = due - PAIR_PERIOD;
                pen_check = due;
                continue;
            }
            if self.hardware.now().duration_since(pen_check) >= Duration::from_secs(1)
                && path.duration() - t > 0.5
            {
                self.read_pen()?;
                pen_check = self.hardware.now();
                due = pen_check;
                continue;
            }
            // Avoid sending a compressed burst following a late Windows wake-up.
            due = (due + PAIR_PERIOD).max(now + PAIR_PERIOD * 9 / 10);
        }
        if transfer {
            if !lowering {
                let wait = Instant::now();
                while !self.reverse_z(report)? {
                    if wait.elapsed() > Duration::from_millis(450) {
                        return Err("换笔时未达到抬笔高度".into());
                    }
                }
            }
            self.settle()?;
            self.finish_z(true, report)?;
        }
        Ok(())
    }

    fn execute(&mut self, order: Order, report: impl FnMut(State)) -> Result<()> {
        self.control.check()?;
        let lines = trajectory::plan(self.state.xy, self.state.down, order)?;
        self.execute_lines(lines, order.rates, report)
    }
    fn execute_lines(
        &mut self,
        lines: Vec<Line>,
        rates: Rates,
        mut report: impl FnMut(State),
    ) -> Result<()> {
        self.control.check()?;
        self.replies.clear();
        self.monitor()?;
        self.state.lines = lines.len();
        let mut join = None;
        let mut lines = lines.into_iter().peekable();
        self.state.line = 0;
        while let Some(line) = lines.next() {
            self.state.line += 1;
            let before_stroke = lines.peek().is_some_and(|next| next.down);
            self.line(line, rates, &mut join, before_stroke, &mut report)?;
        }
        self.settle()?;
        self.read_pen()?;
        self.state.phase = Phase::Holding;
        self.emit(&mut report);
        Ok(())
    }
    fn write_trace(&self, mut csv: impl std::io::Write) -> std::io::Result<()> {
        writeln!(
            csv,
            "elapsed_ms,id,line,feed_mm_s,target_mdeg,step_mdeg,encoder,feedback_mdeg,expected_deg_s,measured_deg_s,iq_raw,temp_C"
        )?;
        for r in &self.replies {
            writeln!(
                csv,
                "{:.3},{},{},{:.2},{},{},{},{},{:.1},{:.1},{},{}",
                r.ms,
                r.axis,
                r.line,
                r.feed,
                r.target,
                r.step,
                r.encoder,
                r.measured,
                f64::from(r.predicted) / drive::REDUCTION as f64,
                drive::output_speed(r.speed),
                r.iq,
                r.temp
            )?;
        }
        Ok(())
    }
    fn save_fault(&self, reason: &str) -> std::io::Result<()> {
        let Some(base) =
            std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        else {
            return Ok(());
        };
        let dir = std::path::PathBuf::from(base).join("DualDrive-Writer");
        std::fs::create_dir_all(&dir)?;
        let mut csv = Vec::new();
        self.write_trace(&mut csv)?;
        std::fs::write(dir.join("last-fault.csv"), csv)?;
        std::fs::write(dir.join("last-fault.txt"), reason)
    }
    fn shutdown(&mut self) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        // A bad or missing response on one channel must not suppress the other.
        let recovery = self.hardware.recover_bus();
        let axes = drive::stop_both(&mut self.hardware);
        let pen = self.hardware.release_pen();
        thread::sleep(Duration::from_millis(130));
        let stopped = drive::poll(&mut self.hardware);
        if recovery.is_err()
            || axes.is_err()
            || pen.is_err()
            || !stopped.is_ok_and(|s| s.axes.iter().all(|a| a.speed == 0))
        {
            return Err("三轴停止未完全确认，请立即检查驱动电源和舵机".into());
        }
        Ok(())
    }
}
impl<H: Hardware> Drop for Machine<H> {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

enum Request {
    Run(Order),
    Document(Vec<Vec<P>>, Rates),
    Close,
}
pub struct Session {
    tx: mpsc::Sender<Request>,
    pub events: mpsc::Receiver<Event>,
    control: Arc<Control>,
    handle: Option<thread::JoinHandle<()>>,
}
impl Session {
    pub fn connect() -> Self {
        let (tx, rx) = mpsc::channel();
        let (out, events) = mpsc::channel();
        let control = Arc::new(Control::default());
        let signal = control.clone();
        let handle = thread::spawn(move || {
            let result = run(rx, &out, signal);
            let _ = out.send(match result {
                Ok(()) => Event::Closed,
                Err(e) => Event::Error(e),
            });
        });
        Session {
            tx,
            events,
            control,
            handle: Some(handle),
        }
    }
    pub fn submit(&self, order: Order) -> Result<()> {
        self.control.check()?;
        self.set_rates(order.rates)?;
        self.tx
            .send(Request::Run(order))
            .map_err(|_| "实机串口已关闭".into())
    }
    /// Take an immutable snapshot of exactly the strokes the user previewed.
    pub fn submit_document(&self, doc: &crate::handwriting::Document, rates: Rates) -> Result<()> {
        self.control.check()?;
        self.set_rates(rates)?;
        self.tx
            .send(Request::Document(doc.strokes.clone(), rates))
            .map_err(|_| "实机串口已关闭".into())
    }
    /// Update only the requested feed. No COM5 traffic and no motion request.
    pub fn set_rates(&self, rates: Rates) -> Result<()> {
        self.control.set_rates(rates)
    }
    /// Read once per new pen transition. Never retarget a move in flight.
    pub fn set_pen_profile(&self, profile: servo::PenProfile) {
        self.control
            .pen_profile
            .store(profile as u8, Ordering::Relaxed);
    }
    pub fn pause(&self, paused: bool) {
        self.control.pause.store(paused, Ordering::SeqCst);
    }
    pub fn stop(&self) {
        self.control.force_stop.store(true, Ordering::SeqCst);
        self.disconnect();
    }
    pub fn disconnect(&self) {
        self.control.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Request::Close);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.disconnect();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn run(
    rx: mpsc::Receiver<Request>,
    out: &mpsc::Sender<Event>,
    control: Arc<Control>,
) -> Result<()> {
    let setup = Setup::load()?;
    let mut machine = Machine::open(crate::bus::open()?, setup, control.clone())?;
    let send = |event| {
        out.send(event)
            .map_err(|_| "实机反馈通道已关闭".to_string())
    };
    let result = (|| {
        send(Event::Ready(machine.state))?;
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(request) => {
                    let report = |s| {
                        let _ = out.send(Event::Progress(s));
                    };
                    match request {
                        Request::Run(order) => machine.execute(order, report)?,
                        Request::Document(strokes, rates) => {
                            let lines =
                                trajectory::plan_document(machine.state.xy, &strokes, rates)?;
                            machine.execute_lines(lines, rates, report)?;
                        }
                        Request::Close => break,
                    }
                    control.pause.store(false, Ordering::SeqCst);
                    send(Event::Finished(machine.state))?;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    machine.monitor()?;
                    machine.state.at = Instant::now();
                    send(Event::Progress(machine.state))?;
                }
            }
        }
        Ok(())
    })();
    machine.active |= control.force_stop.load(Ordering::SeqCst);
    let stopped = machine.shutdown();
    if let Err(reason) = stopped.as_ref().and(result.as_ref())
        && (stopped.is_err() || !control.stop.load(Ordering::SeqCst))
    {
        let context = match (&stopped, &result) {
            (Err(shutdown), Err(motion)) => format!("{shutdown}\n原始异常 {motion}"),
            _ => reason.clone(),
        };
        let _ = machine.save_fault(&context);
    }
    stopped?;
    if control.stop.load(Ordering::SeqCst) {
        Ok(())
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::tests::Fake;
    use crate::trajectory::Action;
    #[derive(Default)]
    struct Rig {
        bus: Fake,
        fail_pen: bool,
        lose_step: bool,
        step_iq: Option<i16>,
        speed_error: bool,
        delay: Duration,
        pen: Option<bool>,
        transitions: Vec<bool>,
        pen_params: Vec<(u8, u16)>,
        steps: [usize; 2],
        stops: Vec<Axis>,
        released: bool,
    }
    impl Link for Rig {
        fn now(&self) -> Instant {
            self.bus.now()
        }
        fn wait_until(&mut self, due: Instant) {
            self.bus.wait_until(due + std::mem::take(&mut self.delay));
        }
        fn exchange(&mut self, axis: Axis, f: Frame) -> Result<Vec<u8>> {
            if let Frame::Stop = f {
                self.stops.push(axis);
            }
            if let Frame::Step(_) = f {
                self.steps[axis.id() as usize - 1] += 1;
                if self.lose_step {
                    return Err("missing ACK".into());
                }
            }
            let mut reply = self.bus.exchange(axis, f)?;
            if let Frame::Step(_) = f
                && let Some(iq) = self.step_iq
            {
                reply[6..8].copy_from_slice(&iq.to_le_bytes());
                if self.speed_error {
                    reply[8..10].copy_from_slice(&3000i16.to_le_bytes());
                }
                reply[12] = crate::bus::sum(&reply[5..12]);
            }
            Ok(reply)
        }
    }
    impl Hardware for Rig {
        fn start_pen(&mut self, cfg: Setup, down: bool) -> Result<()> {
            self.set_pen(cfg, down, &AtomicBool::new(false)).map(|_| ())
        }
        fn pen_progress(
            &mut self,
            cfg: Setup,
            task: Transfer,
            stop: &AtomicBool,
        ) -> Result<(Position, bool)> {
            assert_eq!(self.pen, Some(task == Transfer::Settle(true)));
            let pos = self.pen_status(cfg)?;
            if task == Transfer::Reverse {
                self.set_pen(cfg, true, stop)?;
            }
            Ok((pos, true))
        }
        fn pen_status(&mut self, cfg: Setup) -> Result<Position> {
            Ok(Position {
                raw: cfg.goal(self.pen.unwrap_or(true)),
                moving: false,
                torque: self.pen.is_some(),
                temperature: 32,
                volts: 12.,
                current: 1,
                protection: Default::default(),
                peak_current: 1,
                peak_speed: 0,
                overshoot: 0,
            })
        }
        fn set_pen(&mut self, cfg: Setup, down: bool, _: &AtomicBool) -> Result<Position> {
            self.transitions.push(down);
            self.pen_params.push((cfg.pen_acceleration, cfg.pen_speed));
            if self.fail_pen {
                return Err("舵机未到位".into());
            }
            self.pen = Some(down);
            self.pen_status(cfg)
        }
        fn release_pen(&mut self) -> Result<()> {
            self.released = true;
            self.pen = None;
            Ok(())
        }
    }
    fn setup() -> Machine<Rig> {
        Machine::open(
            Rig::default(),
            Setup::parse(servo::TEST_SETUP).unwrap(),
            Arc::default(),
        )
        .unwrap()
    }
    #[test]
    fn changing_the_pen_profile_applies_only_to_the_next_transition() {
        let mut m = setup();
        m.setup.pen_speed = 18;
        m.setup.pen_acceleration = 115;
        let ctrl = m.control.clone();
        m.pen(true, &mut |_| {}).unwrap();
        ctrl.pen_profile
            .store(servo::PenProfile::Standard as u8, Ordering::Relaxed);
        m.pen(true, &mut |_| {}).unwrap();
        m.pen(false, &mut |_| {}).unwrap();
        ctrl.pen_profile
            .store(servo::PenProfile::Gentle as u8, Ordering::Relaxed);
        m.pen(true, &mut |_| {}).unwrap();
        assert_eq!(m.hardware.pen_params, [(115, 18), (95, 16), (14, 6)]);
        assert_eq!(m.hardware.steps, [0, 0]);
        assert_eq!(m.state.xy, CENTER);
        m.shutdown().unwrap();
    }

    #[test]
    fn iq_is_telemetry_during_a_complete_move() {
        let mut m = setup();
        m.hardware.step_iq = Some(168);
        let mut saw_iq = false;
        m.execute(
            Order {
                scale: 0.01,
                ..Order::bench(Action::Yong)
            },
            |s| {
                saw_iq |= s.iq.contains(&168);
            },
        )
        .unwrap();
        assert!(saw_iq);
        m.shutdown().unwrap();
    }

    #[test]
    fn speed_trip_keeps_the_fault_frame_and_stops_without_a_retry() {
        let mut m = setup();
        m.hardware.step_iq = Some(168);
        m.hardware.speed_error = true;
        let err = m.execute(Order::bench(Action::Survey), |_| {}).unwrap_err();
        assert!(err.contains("ID 1 瞬时转速越界") && err.contains("Iq 168"));
        assert!(err.contains("第 2 段") && err.contains("mm/s"));
        m.shutdown().unwrap();
        assert_eq!(m.hardware.steps, [1, 0]);
        assert_eq!(m.hardware.stops, [Axis::One, Axis::Two]);
        assert!(m.hardware.released);
        let mut csv = Vec::new();
        m.write_trace(&mut csv).unwrap();
        let s = String::from_utf8(csv).unwrap();
        let fields = s.lines().last().unwrap().split(',').collect::<Vec<_>>();
        assert_eq!((fields[1], fields[2], fields[10]), ("1", "2", "168"));
        assert_eq!(fields.len(), s.lines().next().unwrap().split(',').count());
    }

    #[test]
    fn complete_character_has_five_pen_downs_and_no_intermediate_stop() {
        let mut m = setup();
        let order = Order {
            action: Action::Yong,
            scale: 0.01,
            rates: Rates::LIVE,
        };
        let mut last = Instant::now();
        let mut segments = std::collections::BTreeSet::new();
        let mut last_xy = CENTER;
        m.execute(order, |s| {
            assert!(s.at >= last);
            last = s.at;
            if matches!(s.phase, Phase::Writing | Phase::Travel) {
                assert_eq!(s.down, s.phase == Phase::Writing);
                assert!(s.pen.torque && !s.pen.moving);
                assert!(s.xy.distance(last_xy) < 0.14);
                last_xy = s.xy;
                segments.insert(s.line);
            }
        })
        .unwrap();
        assert_eq!(segments.len(), 19);
        assert_eq!(
            m.hardware.transitions,
            [
                false, true, false, true, false, true, false, true, false, true, false
            ]
        );
        assert_eq!(m.state.xy, CENTER);
        assert_eq!(m.state.measured, [0, 0]);
        assert!(m.hardware.stops.is_empty());
        m.shutdown().unwrap();
    }
    #[test]
    fn pause_restores_pen_and_finishes_same_line() {
        let mut m = setup();
        m.execute(Order::bench(Action::Pen(true)), |_| {}).unwrap();
        let control = m.control.clone();
        let mut paused = false;
        let goal = P(149.5, 105.);
        m.execute(Order::bench(Action::Move(goal)), |s| {
            if !paused && s.phase == Phase::Writing && s.xy.0 > 148.7 {
                control.pause.store(true, Ordering::SeqCst);
            }
            if s.phase == Phase::Paused {
                assert!(!s.down && s.xy != goal);
                paused = true;
                control.pause.store(false, Ordering::SeqCst);
            }
        })
        .unwrap();
        assert!(paused && m.state.down);
        assert_eq!(m.hardware.transitions, [true, false, true]);
        assert_eq!(m.state.xy, goal);
        assert_eq!(m.state.measured, offsets(goal, [1, 1]));
        m.shutdown().unwrap();
    }
    #[test]
    fn lost_servo_and_drive_frames_never_replay() {
        for fail in [true, false] {
            let mut m = setup();
            m.hardware.fail_pen = fail;
            m.hardware.lose_step = !fail;
            let order = Order::bench(Action::Move(P(149., 105.)));
            assert!(m.execute(order, |_| {}).is_err());
            assert_eq!(m.hardware.steps.iter().sum::<usize>(), usize::from(!fail));
            m.shutdown().unwrap();
            assert!(m.hardware.released);
            assert_eq!(m.hardware.stops, [Axis::One, Axis::Two]);
        }
    }
    #[test]
    fn pen_and_motion_have_one_stop_and_a_common_origin() {
        let mut m = setup();
        for action in [
            Action::Pen(true),
            Action::Move(P(148.9, 105.1)),
            Action::Home,
        ] {
            m.execute(Order::bench(action), |_| {}).unwrap();
        }
        assert_eq!(m.state.xy, CENTER);
        assert_eq!(m.state.measured, [0, 0]);
        assert_eq!(m.hardware.transitions, [true, false]);
        assert!(m.hardware.steps.iter().all(|n| *n > 0));
        assert!(m.hardware.stops.is_empty());
        m.shutdown().unwrap();
        assert_eq!(m.hardware.stops, [Axis::One, Axis::Two]);
    }
    #[test]
    fn stop_while_paused_lifts_and_does_not_resume() {
        let mut m = setup();
        m.execute(Order::bench(Action::Pen(true)), |_| {}).unwrap();
        let control = m.control.clone();
        let order = Order::bench(Action::Move(P(149.5, 105.)));
        let r = m.execute(order, |s| {
            if s.phase == Phase::Writing && s.target != [0, 0] {
                control.pause.store(true, Ordering::SeqCst);
            }
            if s.phase == Phase::Paused {
                control.stop.store(true, Ordering::SeqCst);
            }
        });
        assert!(r.is_err());
        assert_eq!(m.hardware.transitions, [true, false]);
        assert_ne!(m.state.xy, P(149.5, 105.));
        m.shutdown().unwrap();
        assert!(m.hardware.released);
    }
    #[test]
    fn live_adjustment_slews_only_the_active_speed_without_an_extra_job() {
        let mut m = setup();
        let c = m.control.clone();
        let mut rates = Rates {
            travel: 5.,
            writing: 3.,
        };
        c.set_rates(rates).unwrap();
        assert!(m.hardware.transitions.is_empty());
        assert_eq!(m.hardware.steps, [0, 0]);
        let mut stage = 0;
        let mut last = 0_f32;
        let goal = P(CENTER.0 + 6., CENTER.1);
        m.execute(
            Order {
                rates,
                ..Order::bench(Action::Move(goal))
            },
            |s| {
                if s.phase != Phase::Travel {
                    assert_eq!(s.feed, 0.);
                    return;
                }
                let dx = s.xy.0 - CENTER.0;
                assert!((s.feed - last).abs() < 1.1);
                last = s.feed;
                match stage {
                    0 if dx > 0.65 => {
                        assert_eq!(s.feed, 5.);
                        rates.writing = 1.;
                        c.set_rates(rates).unwrap();
                        stage = 1;
                    }
                    1 if dx > 1.1 => {
                        assert_eq!(s.feed, 5.);
                        rates.travel = 10.;
                        c.set_rates(rates).unwrap();
                        stage = 2;
                    }
                    2 if dx > 3. => {
                        assert_eq!(s.feed, 10.);
                        rates.travel = 4.;
                        c.set_rates(rates).unwrap();
                        stage = 3;
                    }
                    3 if dx > 4.5 => {
                        assert_eq!(s.feed, 4.);
                        stage = 4;
                    }
                    _ => {}
                }
            },
        )
        .unwrap();
        assert_eq!(stage, 4);
        assert_eq!(m.state.xy, goal);
        assert_eq!(m.state.measured, offsets(goal, [1, 1]));
        assert_eq!(m.hardware.transitions, [false]);
        assert!(m.hardware.stops.is_empty());
        m.shutdown().unwrap();
    }
    #[test]
    fn tracking_accepts_delayed_feedback_only_on_the_commanded_path() {
        for dir in [1_i64, -1] {
            let mut history = Tracking::default();
            for i in 1..=5 {
                let goal = i * 300 * dir;
                let reply = (i - 2).max(0) * 300 * dir;
                assert!(history.accepts(
                    goal,
                    300 * dir,
                    reply,
                    500 * dir as i32,
                    490 * dir as i16
                ));
            }
            let mut late = history;
            assert!(!late.accepts(1800 * dir, 300 * dir, 900 * dir, 500 * dir as i32, 0));
            let mut wrong = history;
            assert!(!wrong.accepts(
                1800 * dir,
                300 * dir,
                1500 * dir,
                500 * dir as i32,
                -220 * dir as i16
            ));
            let mut ahead = history;
            assert!(!ahead.accepts(
                1800 * dir,
                300 * dir,
                1956 * dir,
                500 * dir as i32,
                500 * dir as i16
            ));
            assert!(!history.accepts(
                1800 * dir,
                300 * dir,
                1500 * dir,
                500 * dir as i32,
                660 * dir as i16
            ));
        }
        assert!(!Tracking::default().accepts(155, 30, -1, 50, 45));
        assert!(!Tracking::default().accepts(100, 25, 90, 42, 160));
    }

    #[test]
    fn high_feed_accepts_signed_encoder_feedback_two_samples_behind() {
        // An A7 reply can carry an earlier encoder sample. Model two frames
        // of latency and estimate speed from the intervening displacement.
        let dt = PAIR_PERIOD.as_secs_f64();
        let corners = [P(0., 0.), P(297., 0.), P(297., 210.), P(0., 210.), CENTER];
        for from in corners {
            for to in corners.into_iter().filter(|p| *p != from) {
                let line = Line::new(from, to, false, Rates::LIVE_MAX).unwrap();
                let directions = [-1, 1];
                let mut history = [Tracking::default(); 2];
                let mut last = offsets(from, directions);
                let mut older = last;
                for k in 0..=(line.duration() / dt).ceil() as usize {
                    let t = k as f64 * dt;
                    let xy = line.at(t);
                    let goal = offsets(xy, directions);
                    let rates = line.shaft_velocity(xy, t).unwrap();
                    for i in 0..2 {
                        let predicted =
                            (rates[i] * (directions[i] * drive::REDUCTION) as f64).round() as i32;
                        let measured = ((last[i] - older[i]) as f64 * drive::REDUCTION as f64
                            / (dt * drive::COUNTS_PER_OUTPUT_DEGREE as f64))
                            .round() as i16;
                        let enc = (older[i] as f64 * 65536. / 360_000.).round() as i32 as u16;
                        let actual = drive::encoder_delta(enc, 0);
                        assert!(
                            history[i].accepts(
                                goal[i],
                                goal[i] - last[i],
                                actual,
                                predicted,
                                measured
                            ),
                            "{from:?} to {to:?}, axis {i}, t={t}, predicted {predicted}, measured {measured}"
                        );
                    }
                    older = last;
                    last = goal;
                }
                assert_eq!(last, offsets(to, directions));
            }
        }
    }

    #[test]
    fn full_feed_can_cruise_pause_resume_and_finish_at_the_same_target() {
        let mut m = setup();
        let start = P(148.5, 33.);
        m.execute(Order::bench(Action::Move(start)), |_| {})
            .unwrap();
        m.execute(Order::bench(Action::Pen(true)), |_| {}).unwrap();
        let c = m.control.clone();
        let goal = P(148.5, 152.);
        let rates = Rates {
            travel: 20.,
            writing: Rates::LIVE_MAX,
        };
        c.set_rates(rates).unwrap();
        let mut paused = false;
        let mut peak = 0_f32;
        let mut slowed = false;
        let mut last = start;
        m.execute(
            Order {
                rates,
                ..Order::bench(Action::Move(goal))
            },
            |s| {
                if s.phase == Phase::Paused {
                    assert!(!s.down);
                    paused = true;
                    c.set_rates(Rates {
                        writing: 35.,
                        ..rates
                    })
                    .unwrap();
                    c.pause.store(false, Ordering::SeqCst);
                }
                if s.phase == Phase::Writing {
                    peak = peak.max(s.feed);
                    assert!(s.xy.1 >= last.1 && s.xy.distance(last) < 3.001);
                    last = s.xy;
                    if !paused && s.xy.1 > start.1 + 64. {
                        c.pause.store(true, Ordering::SeqCst);
                    }
                    if paused {
                        assert!(s.feed <= 35.);
                        slowed |= s.feed == 35.;
                    }
                }
            },
        )
        .unwrap();
        assert!(paused && slowed);
        assert_eq!(peak, 500.);
        assert_eq!(m.state.xy, goal);
        assert_eq!(m.state.measured, offsets(goal, [1, 1]));
        assert_eq!(m.hardware.transitions, [false, true, false, true]);
        m.shutdown().unwrap();
    }

    #[test]
    fn all_scales_and_mixed_feeds_replay_through_the_pair_worker() {
        let mut m = setup();
        for rates in [
            Rates::TRIAL,
            Rates {
                travel: 100.,
                writing: 100.,
            },
            Rates {
                travel: 500.,
                writing: 30.,
            },
            Rates {
                travel: 30.,
                writing: 500.,
            },
            Rates {
                travel: 500.,
                writing: 500.,
            },
        ] {
            let max_step = (crate::kinematics::worst_slope()
                * f64::from(rates.travel.max(rates.writing))
                * PAIR_PERIOD.as_secs_f64()
                * drive::COUNTS_PER_OUTPUT_DEGREE as f64)
                .ceil() as u64
                + 2;
            for scale in [0.05, 0.25, 1.] {
                for action in [Action::Yong, Action::Survey] {
                    let order = Order {
                        action,
                        scale,
                        rates,
                    };
                    let lines = trajectory::plan(CENTER, false, order).unwrap();
                    let timing = trajectory::Timing::for_lines(&lines);
                    let mut peaks = [0_f64; 2];
                    let mut prev = [0_i64; 2];
                    m.control.set_rates(rates).unwrap();
                    m.execute(order, |s| {
                        assert!(
                            s.target
                                .iter()
                                .zip(prev)
                                .all(|(target, old)| target.abs_diff(old) <= max_step)
                        );
                        prev = s.target;
                        let i = usize::from(s.down);
                        peaks[i] = peaks[i].max(f64::from(s.feed));
                    })
                    .unwrap();
                    assert!(m.hardware.stops.is_empty());
                    assert_eq!(m.state.xy, CENTER);
                    assert_eq!(m.state.measured, [0, 0]);
                    assert!(!m.state.down);
                    // Sampling on a serial tick can miss the exact continuous-time peak.
                    for (index, (planned, sampled)) in [timing.travel_peak, timing.writing_peak]
                        .into_iter()
                        .zip(peaks)
                        .enumerate()
                    {
                        assert!(sampled <= planned + 0.001);
                        let discrete = lines
                            .iter()
                            .filter(|l| usize::from(l.down) == index)
                            .flat_map(|l| {
                                let tick = PAIR_PERIOD.as_secs_f64();
                                (0..=(l.duration() / tick).ceil() as usize)
                                    .map(move |n| f64::from(l.velocity(n as f64 * tick)))
                            })
                            .fold(0_f64, f64::max);
                        assert!((sampled - discrete).abs() < 0.01, "{sampled} / {discrete}");
                    }
                }
            }
        }
        m.shutdown().unwrap();
    }
    #[test]
    fn late_tick_stops_before_a_high_speed_command() {
        let mut m = setup();
        m.hardware.delay = Duration::from_millis(26);
        let order = Order {
            rates: Rates {
                travel: 500.,
                writing: 500.,
            },
            ..Order::bench(Action::Yong)
        };
        let err = m.execute(order, |_| {}).unwrap_err();
        assert!(err.contains("超时"));
        assert_eq!(m.hardware.steps, [0, 0]);
        m.shutdown().unwrap();
        assert!(m.hardware.released);
        assert_eq!(m.hardware.stops, [Axis::One, Axis::Two]);
    }
    #[test]
    fn invalid_adjustments_leave_both_previous_rates_intact() {
        let c = Control::default();
        c.set_rates(Rates::LIVE).unwrap();
        for bad in [f32::NAN, f32::INFINITY, 0., -1., Rates::LIVE_MAX + 0.1] {
            for rates in [
                Rates {
                    travel: bad,
                    writing: 1.,
                },
                Rates {
                    travel: 3.,
                    writing: bad,
                },
            ] {
                assert!(c.set_rates(rates).is_err());
                for down in [true, false] {
                    assert_eq!(c.rate(down, Rates::SIM), Rates::LIVE.for_pen(down));
                }
            }
        }
    }
    #[test]
    fn invalid_job_and_read_only_open_never_send_motion() {
        let mut m = setup();
        assert!(
            m.execute(Order::bench(Action::Move(P(900., 0.))), |_| {})
                .is_err()
        );
        m.shutdown().unwrap();
        assert_eq!(m.hardware.steps, [0, 0]);
        assert!(m.hardware.stops.is_empty());
        assert!(!m.hardware.released);
    }

    fn fast_rig() -> Machine<Rig> {
        let mut m = setup();
        m.setup.pen_acceleration = 0;
        m.setup.pen_speed = 90;
        m.setup.pen_overlap = true;
        m
    }

    #[test]
    #[ignore = "Explicit full page offline acceptance test"]
    fn whole_page_replays_without_hardware_and_returns_to_center() {
        let mut m = fast_rig();
        let rates = Rates {
            travel: 500.,
            writing: 500.,
        };
        let mut drops = 0;
        let mut strokes = 0;
        let mut prev = false;
        let mut early = false;
        let mut overlaps = 0;
        let mut max_line = 0;
        m.execute(
            Order {
                action: Action::Page,
                scale: 0.05,
                rates,
            },
            |s| {
                max_line = max_line.max(s.line);
                match s.phase {
                    Phase::Lowering => {
                        drops += 1;
                        early = true;
                    }
                    Phase::Travel => {
                        assert!(!s.down);
                        if early {
                            overlaps += 1;
                            early = false;
                        }
                        prev = false;
                    }
                    Phase::Writing => {
                        assert!(s.down && s.pen.torque);
                        assert_eq!(s.pen.raw, 2886);
                        strokes += usize::from(!prev);
                        prev = true;
                        early = false;
                    }
                    _ => {}
                }
            },
        )
        .unwrap();
        assert_eq!((strokes, drops, max_line), (3570, 3570, 22357));
        assert!(overlaps > 3000);
        assert_eq!(m.state.xy, CENTER);
        assert!(!m.state.down);
        m.shutdown().unwrap();
    }

    #[test]
    fn pausing_an_early_drop_raises_before_restarting_travel() {
        let mut m = fast_rig();
        let control = m.control.clone();
        let mut requested = false;
        let mut paused = false;
        m.execute(
            Order {
                rates: Rates::FAST,
                ..Order::bench(Action::JoinedYong)
            },
            |s| {
                if s.phase == Phase::Lowering && !requested {
                    control.pause.store(true, Ordering::SeqCst);
                    requested = true;
                }
                if s.phase == Phase::Paused {
                    assert!(!s.down);
                    assert_eq!(s.pen.raw, 2934);
                    paused = true;
                    control.pause.store(false, Ordering::SeqCst);
                }
                if s.phase == Phase::Travel {
                    assert!(!s.down);
                }
                if s.phase == Phase::Writing {
                    assert!(s.down);
                }
            },
        )
        .unwrap();
        assert!(requested && paused);
        assert_eq!(m.state.xy, CENTER);
        m.shutdown().unwrap();
    }

    #[test]
    fn studio_jobs_replay_the_preview_on_a_fake_link() {
        use crate::handwriting::{Document, Style};
        let rates = Rates {
            travel: 250.,
            writing: 200.,
        };
        for style in [Style::Original, Style::Neat, Style::Fast] {
            let doc = Document::new("永。\nA4", style).unwrap();
            let lines = trajectory::plan_document(CENTER, &doc.strokes, rates).unwrap();
            let mut expected = doc.strokes.iter().flatten();
            for line in &lines[..lines.len() - 1] {
                assert_eq!(Some(&line.to), expected.next());
            }
            assert!(expected.next().is_none());
            let mut m = fast_rig();
            let mut seen = vec![false; lines.len()];
            m.execute_lines(lines, rates, |s| {
                if s.phase == Phase::Writing {
                    assert!(s.down);
                    seen[s.line - 1] = true;
                }
            })
            .unwrap();
            assert_eq!(
                seen.iter().filter(|&&ink| ink).count(),
                doc.strokes
                    .iter()
                    .flat_map(|s| s.windows(2))
                    .filter(|w| w[0] != w[1])
                    .count()
            );
            assert_eq!(m.state.xy, CENTER);
            assert!(!m.state.down);
            m.shutdown().unwrap();
        }
    }
}
