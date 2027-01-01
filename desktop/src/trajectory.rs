//! Convert the common paper paths into time-parametrised two-axis moves.
use crate::drive::Ramp;
use crate::kinematics::{self, shaft_rates};
use crate::motion::{CENTER, Motion, P, Rates};

pub const DEMO_SCALE: f32 = 0.05;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Move(P),
    Home,
    Pen(bool),
    Yong,
    JoinedYong,
    Trial,
    Page,
    Survey,
}

#[derive(Clone, Copy, Debug)]
pub struct Order {
    pub action: Action,
    pub scale: f32,
    pub rates: Rates,
}
impl Order {
    pub fn bench(action: Action) -> Self {
        Self {
            action,
            scale: DEMO_SCALE,
            rates: Rates::LIVE,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Line {
    pub from: P,
    pub to: P,
    pub down: bool,
    curve: Ramp,
    length: f64,
    slope: f64,
    requested: f32,
    // Absolute joint derivatives sampled at uniform positions in preflight.
    slopes: Vec<f64>,
    clock: Vec<Knot>,
    peak: f64,
}

#[derive(Clone, Copy, Debug)]
struct Knot {
    time: f64,
    nominal: f64,
    stretch: f64,
}

// Keep commissioning speeds through 20 mm/s. At 12 V the 250 mm/s full
// survey passed (~117.5 deg/s planned), but a command of -161.8 deg/s
// tripped the former left-axis Iq guard. Keep the tested shaft speed.
const BASE_FEED: f32 = 20.;
const BASE_JOINT: f64 = 6.;
const MARGIN: f64 = 0.99;
const BENCH_JOINT: f64 = 120.;
pub fn xy_joint_ceiling() -> f64 {
    BENCH_JOINT.min(6. * kinematics::RATED_RPM_24V)
}

fn cruise(slope: f64, feed: f32) -> f64 {
    // This gives the nominal ramp. The local shaft limit is applied by the
    // time map, so a single steep point cannot slow the entire line.
    let fraction = ((feed - BASE_FEED) / (Rates::LIVE_MAX - BASE_FEED)).clamp(0., 1.);
    let required = (kinematics::worst_slope() * f64::from(Rates::LIVE_MAX) / MARGIN).ceil();
    let joint = BASE_JOINT + (required - BASE_JOINT) * f64::from(fraction);
    if slope > 0. {
        f64::from(feed).min(MARGIN * joint / slope)
    } else {
        f64::from(feed)
    }
}

// Mean acceleration of each half-cosine velocity transition in mm/s².
// Use the original segment length, even after a live feed change near the
// endpoint. A short remainder of a long stroke must keep its original limit.
fn ramp_limit(length: f64, down: bool, feed: f32) -> f64 {
    const BASE: f64 = 2500.;
    if !down || feed <= 100. || length >= 20. {
        return BASE;
    }
    let speed = ((f64::from(feed) - 100.) / 100.).min(1.);
    let x = ((20. - length) / 10.).min(1.);
    let short = x * x * (3. - 2. * x);
    BASE + (5000. - BASE) * speed * short
}

impl Line {
    fn distance_at(&self, u: f64) -> f64 {
        self.length - self.curve.distance + self.curve.displacement(u)
    }

    // Integrate dt/du = max(1, |J(x) * v(u)| / joint_limit), where u is
    // nominal ramp time. Sampling every 0.5 ms spans at most 0.25 mm. Use
    // the same map for positions, velocities, estimates and live retiming.
    fn update_clock(&mut self) {
        self.clock.clear();
        self.peak = self.curve.speed.max(self.curve.velocity(0.));
        let limit = MARGIN * xy_joint_ceiling();
        if self.peak * self.slope <= limit {
            return;
        }
        // A live change from high speed to a crawl may create a very long
        // constant tail. Only the initial braking ramp can need stretching.
        let end = if self.curve.speed * self.slope <= limit {
            self.curve.duration.min(0.25)
        } else {
            self.curve.duration
        };
        let n = (end / 0.0005).ceil().max(1.) as usize;
        self.clock.reserve(n + 1);
        let dt = end / n as f64;
        self.peak = 0.;
        let mut time = 0.;
        for i in 0..=n {
            let u = dt * i as f64;
            let phase = (self.distance_at(u) / self.length).clamp(0., 1.);
            let index = phase * (self.slopes.len() - 1) as f64;
            let k = (index as usize).min(self.slopes.len() - 2);
            let slope = self.slopes[k] + (index - k as f64) * (self.slopes[k + 1] - self.slopes[k]);
            let speed = self.curve.velocity(u);
            let stretch = (speed * slope / limit).max(1.);
            if let Some(last) = self.clock.last() {
                time += dt * (last.stretch + stretch) * 0.5;
            }
            self.clock.push(Knot {
                time,
                nominal: u,
                stretch,
            });
            self.peak = self.peak.max(speed / stretch);
        }
    }

    // Invert the integral of a linearly interpolated stretch within a cell.
    // The rationalized quadratic root is also well-conditioned on flat spans.
    fn nominal_time(&self, t: f64) -> (f64, f64) {
        let Some(end) = self.clock.last() else {
            return (t, 1.);
        };
        if t >= end.time {
            return (end.nominal + (t - end.time), 1.);
        }
        let i = self.clock.partition_point(|k| k.time <= t.max(0.));
        let (a, b) = (self.clock[i - 1], self.clock[i]);
        let dt = t.max(0.) - a.time;
        let slope = (b.stretch - a.stretch) / (b.nominal - a.nominal);
        let stretch = (a.stretch * a.stretch + 2. * slope * dt).sqrt();
        (a.nominal + 2. * dt / (a.stretch + stretch), stretch)
    }
    fn actual_feed(&self, t: f64) -> f64 {
        let (u, stretch) = self.nominal_time(t);
        self.curve.velocity(u) / stretch
    }
    pub fn duration(&self) -> f64 {
        self.curve.duration + self.clock.last().map_or(0., |k| k.time - k.nominal)
    }
    pub fn at(&self, t: f64) -> P {
        if t >= self.duration() {
            return self.to;
        }
        self.from.towards(
            self.to,
            (self.distance_at(self.nominal_time(t).0) / self.length).clamp(0., 1.) as f32,
        )
    }

    /// Peak of this planned leg, including the short-move reduction.
    pub fn peak_feed(&self) -> f64 {
        self.peak
    }
    /// Absolute per-axis velocity bound across this straight segment.
    pub(crate) fn joint_bound(&self) -> f64 {
        (self.slope * self.peak_feed() / MARGIN).min(xy_joint_ceiling())
    }
    pub(crate) fn shaft_velocity(&self, xy: P, t: f64) -> Option<[f64; 2]> {
        if self.length == 0. {
            return Some([0.; 2]);
        }
        let k = self.actual_feed(t) / self.length;
        shaft_rates(
            xy,
            [
                f64::from(self.to.0 - self.from.0) * k,
                f64::from(self.to.1 - self.from.1) * k,
            ],
        )
    }

    pub fn velocity(&self, t: f64) -> f32 {
        self.actual_feed(t) as f32
    }

    pub(crate) fn set_entry(&mut self, entry: f64) -> Result<(), String> {
        if (self.curve.velocity(0.) - entry).abs() > 1e-6 {
            self.curve = Ramp::joined(
                self.length,
                entry,
                cruise(self.slope, self.requested),
                self.curve.exit,
                ramp_limit(self.length, self.down, self.requested),
            )
            .ok_or("笔画衔接速度不可达")?;
            self.update_clock();
        }
        Ok(())
    }

    pub(crate) fn exit(&self) -> f64 {
        self.curve.exit
    }

    /// Re-time only the unexecuted portion. Keep the geometric endpoints
    /// and derivative bound from preflight, also on repeated adjustments.
    /// A true return resets the segment clock to zero.
    pub(crate) fn retime(&mut self, t: f64, feed: f32) -> bool {
        if self.requested == feed {
            return false;
        }
        let prev = cruise(self.slope, self.requested);
        self.requested = feed;
        let next = cruise(self.slope, feed);
        if prev == next {
            return false;
        }
        if let Some(curve) = self.curve.retarget_xy(
            self.nominal_time(t).0,
            self.actual_feed(t),
            next,
            ramp_limit(self.length, self.down, feed),
        ) {
            self.curve = curve;
            self.update_clock();
            return true;
        }
        false
    }
    pub(crate) fn new(from: P, to: P, down: bool, feed: f32) -> Result<Self, String> {
        if from.elbows().is_none() || to.elbows().is_none() {
            return Err("目标超出 A4 纸面，未发送动作".into());
        }
        let distance = from.distance(to);
        let mut slope = 0_f64;
        let mut slopes = Vec::new();
        if distance > 0. {
            // Estimate the worst joint derivative across this line, not just at either end.
            let n = (distance / 0.25).ceil().max(1.) as usize;
            slopes.reserve(n + 1);
            let unit = [
                f64::from(to.0 - from.0) / f64::from(distance),
                f64::from(to.1 - from.1) / f64::from(distance),
            ];
            let mut prev = from.angles();
            for k in 0..=n {
                let p = from.towards(to, k as f32 / n as f32);
                let rates = shaft_rates(p, unit).ok_or("轨迹经过不可达或奇异位置")?;
                slopes.push(rates[0].abs().max(rates[1].abs()));
                let angles = p.angles();
                for j in 0..2 {
                    let diff = f64::from((angles[j] - prev[j]).abs());
                    if !diff.is_finite() || diff > 2. {
                        return Err("轨迹的关节角不连续".into());
                    }
                    slope = slope.max(rates[j].abs());
                }
                prev = angles;
            }
        }
        let mut line = Self {
            from,
            to,
            down,
            curve: Ramp::xy(
                distance as f64,
                cruise(slope, feed),
                ramp_limit(distance as f64, down, feed),
            ),
            length: distance as f64,
            slope,
            requested: feed,
            slopes,
            clock: Vec::new(),
            peak: 0.,
        };
        line.update_clock();
        Ok(line)
    }
}

pub const JOIN_MM: f32 = 0.8;
/// Feed and XY commands are in physical mm. The 16-glyph trial uses the
/// same physical size as the A4 sample, independent of the demo scale.
pub fn plan(start: P, down: bool, order: Order) -> Result<Vec<Line>, String> {
    if !order.rates.valid(Rates::LIVE_MAX) || !(0.01..=1.).contains(&order.scale) {
        return Err("请检查速度和轨迹比例".into());
    }
    let mut m = Motion::default();
    use Action::*;
    match order.action {
        Page | Trial | JoinedYong => {
            let strokes = if order.action == Page {
                let layout = crate::handwriting::layout(
                    include_str!("../../import/hanzi/sample.txt"),
                    include_str!("../../import/hanzi/medians.tsv"),
                    0.08,
                    JOIN_MM,
                )?;
                if layout.chars != 800 {
                    return Err("内置样文长度不符".into());
                }
                layout.strokes
            } else if order.action == Trial {
                crate::handwriting::trial_strokes(JOIN_MM)?
            } else {
                m.demo();
                m.queue.pop_back(); // home is always pen-up
                let mut strokes: Vec<Vec<P>> = Vec::new();
                for step in m.queue {
                    if !step.ink {
                        strokes.push(Vec::new());
                    }
                    strokes
                        .last_mut()
                        .unwrap()
                        .push(CENTER.towards(step.to, order.scale));
                }
                // The demo's final two strokes are 1.09 mm apart at 5%.
                crate::handwriting::connect(strokes, 1.1)
            };
            return plan_document(start, &strokes, order.rates);
        }
        Move(to) => m.queue.push_back(crate::motion::Move { to, ink: down }),
        Home => m.queue.push_back(crate::motion::Move {
            to: CENTER,
            ink: false,
        }),
        Pen(ink) => m.queue.push_back(crate::motion::Move { to: start, ink }),
        Yong => m.demo(),
        Survey => m.survey(),
    }
    let moves = m.queue.into_iter().map(|item| {
        let to = if matches!(order.action, Yong | Survey) {
            CENTER.towards(item.to, order.scale)
        } else {
            item.to
        };
        (to, item.ink)
    });
    plan_moves(start, moves, order.rates)
}

pub fn plan_document(start: P, strokes: &[Vec<P>], rates: Rates) -> Result<Vec<Line>, String> {
    let mut lines = plan_strokes(start, strokes, rates)?;
    let end = lines.last().ok_or("空轨迹")?.to;
    lines.push(Line::new(end, CENTER, false, rates.travel)?);
    Ok(lines)
}

/// Each stroke starts with a pen-up move to its first point.
/// Coordinates are absolute paper mm. No implicit return to the centre.
pub fn plan_strokes(start: P, strokes: &[Vec<P>], rates: Rates) -> Result<Vec<Line>, String> {
    if !rates.valid(Rates::LIVE_MAX) {
        return Err("请检查空移和书写速度".into());
    }
    if strokes.is_empty() || strokes.iter().any(|s| s.len() < 2) {
        return Err("需要至少一笔，每笔至少两个点".into());
    }
    let moves = strokes
        .iter()
        .flat_map(|stroke| stroke.iter().enumerate().map(|(i, &p)| (p, i != 0)));
    plan_moves(start, moves, rates)
}

fn plan_moves(
    start: P,
    moves: impl Iterator<Item = (P, bool)>,
    rates: Rates,
) -> Result<Vec<Line>, String> {
    let mut from = start;
    let mut lines = moves
        .map(|(to, ink)| {
            let line = Line::new(from, to, ink, rates.for_pen(ink))?;
            from = to;
            Ok(line)
        })
        .collect::<Result<Vec<_>, String>>()?;
    if rates.writing > BASE_FEED {
        join_strokes(&mut lines)?;
    }
    Ok(lines)
}

// Keep the original vertices. At gentle bends limit the velocity vector
// change to one sample of acceleration. No blending across Z changes,
// reversals, sharp corners or a diagnostic survey.
fn join_strokes(lines: &mut [Line]) -> Result<(), String> {
    let mut junction = vec![0.; lines.len() + 1];
    for (i, pair) in lines.windows(2).enumerate() {
        let [a, b] = pair else { unreachable!() };
        if !a.down || !b.down || a.length == 0. || b.length == 0. {
            continue;
        }
        let direction = |l: &Line| {
            [
                f64::from(l.to.0 - l.from.0) / l.length,
                f64::from(l.to.1 - l.from.1) / l.length,
            ]
        };
        let [ax, ay] = direction(a);
        let [bx, by] = direction(b);
        let turn = (ax - bx).hypot(ay - by);
        if turn > 0.85 {
            continue;
        }
        let delta = 2000. * crate::machine::PAIR_PERIOD.as_secs_f64();
        let limit = MARGIN * xy_joint_ceiling() / a.slope.max(b.slope);
        junction[i + 1] =
            (delta / turn.max(1e-6)).min(0.85 * a.peak_feed().min(b.peak_feed()).min(limit));
    }
    for (l, ends) in lines.iter_mut().zip(junction.windows(2)) {
        if ends[0] > 0. || ends[1] > 0. {
            l.curve = Ramp::joined(
                l.length,
                ends[0],
                cruise(l.slope, l.requested),
                ends[1],
                ramp_limit(l.length, l.down, l.requested),
            )
            .ok_or("笔画衔接速度预检失败")?;
            l.update_clock();
        }
    }
    Ok(())
}
/// Nominal XY interpolation only. The lift, settling and serial I/O are separate.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    pub travel_s: f64,
    pub writing_s: f64,
    pub travel_peak: f64,
    pub writing_peak: f64,
}
impl Timing {
    pub fn total(self) -> f64 {
        self.travel_s + self.writing_s
    }
    pub fn for_lines(lines: &[Line]) -> Self {
        let mut result = Self::default();
        for line in lines {
            if line.down {
                result.writing_s += line.duration();
                result.writing_peak = result.writing_peak.max(line.peak_feed());
            } else {
                result.travel_s += line.duration();
                result.travel_peak = result.travel_peak.max(line.peak_feed());
            }
        }
        result
    }
}
pub(crate) fn offsets(p: P, directions: [i64; 2]) -> [i64; 2] {
    let zero = CENTER.angles();
    let angle = p.angles();
    std::array::from_fn(|i| ((angle[i] - zero[i]) * 1000.).round() as i64 * directions[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn high_feed_only_accelerates_short_writing_segments() {
        for speed in [1., 20., 97., 100., 150., 200., 500.] {
            assert_eq!(ramp_limit(2., false, speed), 2500.);
            assert_eq!(ramp_limit(20., true, speed), 2500.);
            if speed <= 100. {
                assert_eq!(ramp_limit(4., true, speed), 2500.);
            }
        }
        assert_eq!(ramp_limit(10., true, 150.), 3750.);
        assert_eq!(ramp_limit(10., true, 200.), 5000.);
        assert_eq!(ramp_limit(10., true, 500.), 5000.);
        assert_eq!(ramp_limit(15., true, 200.), 3750.);
        let to = P(CENTER.0 + 4., CENTER.1);
        let travel = Line::new(CENTER, to, false, 200.).unwrap();
        let old = Line::new(CENTER, to, true, 100.).unwrap();
        let fast = Line::new(CENTER, to, true, 200.).unwrap();
        assert_eq!(old.duration(), travel.duration());
        assert!((travel.duration() - 0.08).abs() < 1e-9);
        assert!((fast.duration() - 0.08 / 2_f64.sqrt()).abs() < 1e-9);
        assert_eq!(fast.at(fast.duration()), to);
    }

    #[test]
    fn short_stroke_acceleration_survives_live_changes_and_joins() {
        let mid = P(CENTER.0 + 4., CENTER.1);
        let end = P(CENTER.0 + 8., CENTER.1);
        let mut line = Line::new(CENTER, mid, true, 100.).unwrap();
        assert!(line.retime(0., 200.));
        let new = Line::new(CENTER, mid, true, 200.).unwrap();
        assert_eq!(line.duration(), new.duration());
        let mut lines = vec![line, Line::new(mid, end, true, 200.).unwrap()];
        join_strokes(&mut lines).unwrap();
        let exit = lines[0].exit();
        assert!(exit > 0.);
        assert_eq!(lines[1].velocity(0.), exit as f32);
        assert!(lines.iter().all(|l| l.duration() < new.duration()));
        lines[1].set_entry(0.).unwrap();
        assert_eq!(lines[1].duration(), new.duration());

        // Replanning with less than 10 mm left in a 24 mm line must not
        // promote it to the shorter, faster ramp.
        let long = P(CENTER.0 + 24., CENTER.1);
        let mut ink = Line::new(CENTER, long, true, 100.).unwrap();
        let mut travel = Line::new(CENTER, long, false, 100.).unwrap();
        let t = 0.18;
        assert!(ink.at(t).distance(long) < 10.);
        assert!(ink.retime(t, 200.) && travel.retime(t, 200.));
        assert_eq!(ink.duration(), travel.duration());
        assert_eq!(ink.at(ink.duration()), long);
    }

    #[test]
    fn writing_acceleration_preserves_travel_and_survey_timing() {
        let run = |action, writing| {
            let lines = plan(
                CENTER,
                false,
                Order {
                    rates: Rates {
                        travel: 250.,
                        writing,
                    },
                    ..Order::bench(action)
                },
            )
            .unwrap();
            Timing::for_lines(&lines)
        };
        let old = run(Action::Yong, 97.);
        let fast = run(Action::Yong, 200.);
        assert!((old.writing_s - 0.55005).abs() < 0.0001);
        assert!((run(Action::Yong, 100.).writing_s - 0.54910).abs() < 0.0001);
        assert_eq!(old.travel_s, fast.travel_s);
        assert!(fast.writing_s < 0.75 * old.writing_s);
        assert_eq!(
            run(Action::Survey, 97.).total(),
            run(Action::Survey, 200.).total()
        );
    }

    #[test]
    fn pen_moves_and_scales() {
        let dt = crate::machine::PAIR_PERIOD.as_secs_f64();
        let max_step =
            (BASE_JOINT * dt * crate::drive::COUNTS_PER_OUTPUT_DEGREE as f64).ceil() as u64 + 1;
        for (action, count) in [(Action::Yong, 19), (Action::Survey, 10)] {
            for scale in [DEMO_SCALE, 0.25, 1.] {
                let lines = plan(
                    CENTER,
                    true,
                    Order {
                        action,
                        scale,
                        rates: Rates {
                            travel: 20.,
                            writing: 20.,
                        },
                    },
                )
                .unwrap();
                assert_eq!(lines.len(), count);
                assert!(!lines[0].down && !lines.last().unwrap().down);
                assert_eq!(lines.last().unwrap().to, CENTER);
                let strokes = lines.windows(2).filter(|l| !l[0].down && l[1].down).count();
                assert_eq!(strokes, if action == Action::Yong { 5 } else { 0 });
                let mut old = [0, 0];
                for line in lines {
                    assert_eq!(line.at(line.duration()), line.to);
                    for n in 0..=(line.duration() / dt).ceil() as usize {
                        let xy = line.at(n as f64 * dt);
                        let angles = offsets(xy, [1, 1]);
                        assert_eq!(offsets(xy, [-1, 1]), [-angles[0], angles[1]]);
                        for i in 0..2 {
                            assert!(angles[i].abs_diff(old[i]) <= max_step);
                            assert!(angles[i].abs() < 180_000);
                        }
                        old = angles;
                    }
                }
                assert_eq!(old, [0, 0]);
            }
        }
    }
    #[test]
    fn extended_range_preserves_the_old_profile_and_single_frame_budget() {
        use crate::machine::PAIR_PERIOD;
        assert!((cruise(1., 20.) - 5.94).abs() < 1e-6);
        assert_eq!(xy_joint_ceiling(), 120.);
        assert_eq!(cruise(kinematics::worst_slope(), 500.), 500.);
        let test = Line::new(P(148.5, 33.), P(148.5, 140.), false, Rates::LIVE_MAX).unwrap();
        assert_eq!(test.velocity(test.duration() / 2.), Rates::LIVE_MAX);
        assert!((test.duration() - 0.414).abs() < 1e-6);
        assert_eq!(test.at(0.2), P(148.5, 83.));
        let short = Line::new(CENTER, P(CENTER.0, CENTER.1 + 25.), true, Rates::LIVE_MAX).unwrap();
        assert_eq!(short.peak_feed(), 250.);
        assert_eq!(short.at(short.duration()), short.to);
        for action in [Action::Yong, Action::Survey] {
            for scale in [DEMO_SCALE, 0.25, 1.] {
                let run = |speed| {
                    plan(
                        CENTER,
                        false,
                        Order {
                            action,
                            scale,
                            rates: Rates {
                                travel: speed,
                                writing: speed,
                            },
                        },
                    )
                    .unwrap()
                };
                let base = run(20.);
                let fast = run(Rates::LIVE_MAX);
                for (a, b) in base.iter().zip(&fast) {
                    assert_eq!((a.from, a.to, a.down), (b.from, b.to, b.down));
                    if b.from != b.to {
                        assert!(b.duration() < a.duration());
                    }
                }
                for dt in [PAIR_PERIOD, PAIR_PERIOD * 3 / 2] {
                    let mut prev = [0_i64; 2];
                    let mut peak = 0;
                    let secs = dt.as_secs_f64();
                    for line in &fast {
                        for n in 0..=(line.duration() / secs).ceil() as usize {
                            let angles = offsets(line.at(n as f64 * secs), [1, 1]);
                            for i in 0..2 {
                                peak = peak.max((angles[i] - prev[i]).abs());
                            }
                            prev = angles;
                        }
                    }
                    assert_eq!(prev, [0, 0]);
                    assert!(peak > 0);
                    assert!(peak as f64 <= xy_joint_ceiling() * secs * 1000. + 1.);
                }
            }
        }
    }

    #[test]
    fn offline_strokes_match_demo_without_its_final_home() {
        let mut demo = Motion::default();
        demo.demo();
        let mut strokes: Vec<Vec<P>> = Vec::new();
        for point in demo.queue.iter().take(demo.queue.len() - 1) {
            if !point.ink {
                strokes.push(Vec::new());
            }
            strokes.last_mut().unwrap().push(point.to);
        }
        let rates = Rates::FAST;
        let reference = plan(
            CENTER,
            false,
            Order {
                action: Action::Yong,
                scale: 1.,
                rates,
            },
        )
        .unwrap();
        let lines = plan_strokes(CENTER, &strokes, rates).unwrap();
        assert_eq!(lines.len(), reference.len() - 1);
        for (a, b) in lines.iter().zip(reference) {
            assert_eq!(
                (a.from, a.to, a.down, a.duration(), a.exit()),
                (b.from, b.to, b.down, b.duration(), b.exit())
            );
        }
        assert!(plan_strokes(CENTER, &[], rates).is_err());
        assert!(plan_strokes(CENTER, &[vec![CENTER]], rates).is_err());
        assert!(plan_strokes(CENTER, &[vec![CENTER, P(f32::NAN, 5.)]], rates).is_err());
        assert!(plan_strokes(P(-1., 0.), &strokes, rates).is_err());
        assert!(
            plan_strokes(
                CENTER,
                &strokes,
                Rates {
                    writing: 0.,
                    ..rates
                }
            )
            .is_err()
        );
    }

    #[test]
    fn survey_clock_matches_motion_and_only_slows_steep_sections() {
        let lines = plan(
            CENTER,
            false,
            Order {
                action: Action::Survey,
                scale: 1.,
                rates: Rates {
                    travel: Rates::LIVE_MAX,
                    writing: 100.,
                },
            },
        )
        .unwrap();
        let mut recovered_full_speed = false;
        for line in lines.iter().filter(|l| l.length > 0.) {
            assert_eq!(line.velocity(0.), 0.);
            assert_eq!(line.velocity(line.duration()), 0.);
            assert_eq!(line.at(line.duration()), line.to);
            let mut peak = 0_f32;
            let mut limited = false;
            // Deliberately sample between both the map knots and serial ticks.
            let h = 0.0001;
            for i in 1..(line.duration() / h) as usize {
                let t = i as f64 * h;
                let v = line.velocity(t);
                let p = line.at(t);
                let before = line.at(t - h);
                let after = line.at(t + h);
                let numeric = before.distance(after) / (2. * h as f32);
                assert!((numeric - v).abs() < 0.5, "{numeric} / {v} at {p:?}");
                let rates = line.shaft_velocity(p, t).unwrap();
                assert!(rates.iter().all(|v| v.abs() <= xy_joint_ceiling()));
                limited |= line.nominal_time(t).1 > 1.1;
                peak = peak.max(v);
            }
            assert!((f64::from(peak) - line.peak_feed()).abs() < 0.1);
            recovered_full_speed |= limited && peak == Rates::LIVE_MAX;
        }
        assert!(recovered_full_speed);
    }

    #[test]
    fn retiming_on_a_shaft_limited_span_uses_real_position_and_speed() {
        let mut line = Line::new(P(0., 0.), P(297., 0.), false, Rates::LIVE_MAX).unwrap();
        let t = line.duration() * 0.4;
        let before = line.at(t);
        let feed = line.velocity(t);
        assert!(line.nominal_time(t).1 > 1.5);
        assert!(line.retime(t, 1.));
        assert!(line.at(0.).distance(before) < 0.00005);
        assert!((line.velocity(0.) - feed).abs() < 0.001);
        assert!(line.clock.len() <= 501);
        assert_eq!(line.velocity(1.), 1.);
        // A long slow tail must still advance by 1 mm per second.
        assert!((line.at(2.).distance(line.at(1.)) - 1.).abs() < 0.00005);
        let slow = line.at(2.);
        assert!(line.retime(2., Rates::LIVE_MAX));
        assert!(line.at(0.).distance(slow) < 0.00005);
        assert_eq!(line.velocity(0.), 1.);
        assert_eq!(line.at(line.duration()), line.to);
        assert_eq!(line.velocity(line.duration()), 0.);
    }

    #[test]
    fn pen_down_joins_preserve_vertices_and_velocity_across_gentle_bends_only() {
        let points = [
            P(0., 0.),
            P(110., 0.),
            P(230., 10.),
            P(230., 90.),
            P(230., 40.),
            P(230., 20.),
            P(230., 0.),
        ];
        let mut lines: Vec<_> = points
            .windows(2)
            .enumerate()
            .map(|(i, pair)| Line::new(pair[0], pair[1], i != 4, Rates::LIVE_MAX).unwrap())
            .collect();
        let stopped = Timing::for_lines(&lines);
        join_strokes(&mut lines).unwrap();
        assert!(Timing::for_lines(&lines).writing_s < stopped.writing_s);
        for (i, pair) in lines.windows(2).enumerate() {
            let (a, b) = (&pair[0], &pair[1]);
            assert_eq!(a.at(a.duration()), points[i + 1]);
            assert_eq!(b.at(0.), points[i + 1]);
            assert_eq!(a.velocity(a.duration()), b.velocity(0.));
            // Hard corner, reversal and both sides of a pen change all stop.
            assert_eq!(a.exit() > 0., i == 0);
        }
        // Simulate a pause invalidating a previously planned entry.
        lines[1].set_entry(0.).unwrap();
        assert_eq!(lines[1].velocity(0.), 0.);
        assert_eq!(lines[1].at(lines[1].duration()), points[2]);
    }

    #[test]
    fn changing_travel_or_writing_affects_only_corresponding_legs() {
        let base = Rates {
            travel: 6.,
            writing: 6.,
        };
        let run = |rates| {
            plan(
                CENTER,
                false,
                Order {
                    rates,
                    ..Order::bench(Action::Yong)
                },
            )
            .unwrap()
        };
        let old = run(base);
        let fast_travel = run(Rates {
            travel: Rates::LIVE.travel,
            ..base
        });
        let both = run(Rates::LIVE);
        for ((a, b), c) in old.iter().zip(&fast_travel).zip(&both) {
            assert_eq!((a.from, a.to, a.down), (c.from, c.to, c.down));
            if a.down {
                assert_eq!(a.duration(), b.duration());
                assert!(c.duration() < b.duration());
            } else {
                assert!(b.duration() < a.duration());
                assert_eq!(b.duration(), c.duration());
            }
        }
        let total = |v: &[Line]| v.iter().map(Line::duration).sum::<f64>();
        assert!(total(&both) < 0.65 * total(&old));
        for action in [Action::Survey, Action::Home] {
            let paths = plan(P(145., 102.), true, Order::bench(action)).unwrap();
            assert!(
                paths
                    .iter()
                    .all(|l| !l.down && l.requested == Rates::LIVE.travel)
            );
        }
        for down in [true, false] {
            let path = plan(CENTER, down, Order::bench(Action::Move(P(152., 106.)))).unwrap();
            assert_eq!(path[0].requested, Rates::LIVE.for_pen(down));
        }
    }

    #[test]
    fn repeated_retiming_preserves_position_velocity_geometry_and_joint_bounds() {
        for (from, to) in [
            (CENTER, P(169., 132.)),
            (P(0., 0.), P(297., 210.)),
            (CENTER, P(149., 105.)),
        ] {
            let mut path = Line::new(from, to, true, 3.).unwrap();
            let mut t = 0.;
            let mut last = from;
            let mut changes = 0;
            for i in 0..15000 {
                if i % 7 == 1 {
                    let v = path.velocity(t);
                    let feed = [20., 1., Rates::LIVE_MAX, 7., 38.5, 3., 26.][(i / 7) % 7];
                    if path.retime(t, feed) {
                        t = 0.;
                        changes += 1;
                        assert!(path.at(t).distance(last) < 0.00005);
                        assert!((v - path.velocity(t)).abs() < 0.0001);
                    }
                }
                t += 0.006;
                let xy = path.at(t);
                assert!(xy.distance(to) <= last.distance(to) + 0.00005);
                assert!(xy.distance(last) <= Rates::LIVE_MAX * 0.006 + 0.0001);
                assert!((xy.distance(from) + xy.distance(to) - from.distance(to)).abs() < 0.0001);
                assert!(path.velocity(t) as f64 <= cruise(path.slope, Rates::LIVE_MAX) + 0.0001);
                let joint = offsets(xy, [1, 1]);
                let prev = offsets(last, [1, 1]);
                assert!(
                    joint
                        .iter()
                        .zip(prev)
                        .all(|(a, b)| a.abs_diff(b) <= (xy_joint_ceiling() * 6.) as u64 + 1)
                );
                last = xy;
                if t >= path.duration() {
                    break;
                }
            }
            assert!(
                changes >= 2,
                "{from:?} --> {to:?} accepted {changes} updates"
            );
            assert_eq!(last, to);
            assert_eq!(path.velocity(t), 0.);
        }
    }

    #[test]
    fn final_braking_never_restarts_or_overshoots() {
        let mut l = Line::new(CENTER, P(158.5, 105.), true, 6.).unwrap();
        let end = l.duration();
        let t = end - 0.02;
        assert!(!l.retime(t, 20.));
        assert_eq!(l.duration(), end);
        assert_eq!(l.velocity(end), 0.);
        assert_eq!(l.at(end), l.to);
        assert!(!l.retime(end, 1.));
    }

    #[test]
    fn direct_moves_do_not_change_size() {
        let to = P(CENTER.0 + 10., CENTER.1);
        let l = plan(CENTER, true, Order::bench(Action::Move(to))).unwrap();
        assert_eq!(l[0].to, to);
        assert!(l[0].down);
        assert_eq!(
            plan(to, true, Order::bench(Action::Pen(false))).unwrap()[0].duration(),
            0.
        );
        assert!(plan(CENTER, false, Order::bench(Action::Move(P(-1., 84.)))).is_err());
    }
}
