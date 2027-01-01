//! UI state for a live writing session. The UI never advances the real trajectory.
use crate::{
    Cmd,
    motion::{CENTER, Motion, P, Rates},
};
use dualdrive_writer::{
    machine::{Event, Phase, Session, State},
    servo::PenProfile,
    trajectory::{Action, DEMO_SCALE, Order},
};
use std::sync::mpsc::TryRecvError;

pub struct Live {
    pub enabled: bool,
    pub scale: f32,
    link: Option<Session>,
    pub state: Option<State>,
    pub pending: bool,
    pub progress: f32,
    closing: bool,
    pub fault: bool,
    ink_line: Option<usize>,
    started: Option<std::time::Instant>,
    peak: [f64; 2],
    peak_iq: [u16; 2],
}
impl Default for Live {
    fn default() -> Self {
        Self {
            enabled: true,
            scale: DEMO_SCALE,
            link: None,
            state: None,
            pending: false,
            progress: 0.,
            closing: false,
            fault: false,
            ink_line: None,
            started: None,
            peak: [0.; 2],
            peak_iq: [0; 2],
        }
    }
}
pub fn initial_motion(rates: Rates) -> Motion {
    let mut m = Motion::default();
    m.step = 1.;
    m.rates = rates;
    m
}

impl Live {
    pub fn connected(&self) -> bool {
        self.link.is_some()
    }
    pub fn busy(&self) -> bool {
        self.pending || self.closing || (self.connected() && self.state.is_none())
    }
    pub fn status(&self) -> &'static str {
        if self.fault {
            "连接异常"
        } else if self.closing {
            "正在停止"
        } else if !self.connected() {
            "待连接"
        } else if self.state.is_none() {
            "连接中"
        } else if self.state.is_some_and(|s| s.phase == Phase::Paused) {
            "已暂停"
        } else if self.pending {
            "执行中"
        } else {
            "三轴在线"
        }
    }
    pub fn pen_label(&self) -> &'static str {
        match self.state {
            None => "笔位未知",
            Some(s) if s.phase == Phase::Lifting => "抬笔中",
            Some(s) if s.phase == Phase::Lowering => "落笔中",
            Some(s) if !s.pen.torque => "舵机空闲",
            Some(s) if s.down => "落笔",
            Some(_) => "抬笔",
        }
    }
    pub fn connect(&mut self, profile: PenProfile) {
        if self.link.is_none() {
            self.state = None;
            self.progress = 0.;
            self.fault = false;
            self.link = Some(Session::connect());
        }
        self.set_pen_profile(profile);
    }
    pub fn set_pen_profile(&self, profile: PenProfile) {
        if let Some(link) = &self.link {
            link.set_pen_profile(profile);
        }
    }
    pub fn close(&mut self, emergency: bool) {
        if let Some(link) = &self.link {
            if emergency {
                link.stop()
            } else {
                link.disconnect()
            }
            self.closing = true;
        }
    }
    pub fn pause(&self, paused: bool) {
        if let Some(link) = &self.link {
            link.pause(paused);
        }
    }
    pub fn set_rates(&self, rates: Rates) -> Result<(), String> {
        if let Some(link) = &self.link {
            link.set_rates(rates)?;
        }
        Ok(())
    }
    pub fn submit(&mut self, action: Action, rates: Rates, profile: PenProfile) -> String {
        if self.busy() {
            return "正在执行上一条指令".into();
        }
        if let Action::Move(p) = action
            && p.elbows().is_none()
        {
            return "目标超出 A4 纸面，未发送动作".into();
        }
        self.connect(profile);
        let action = if action == Action::Yong && profile == PenProfile::Fast {
            Action::JoinedYong
        } else {
            action
        };
        let order = Order {
            action,
            scale: self.scale,
            rates,
        };
        let result = self.link.as_ref().unwrap().submit(order);
        self.begin(result)
    }
    pub fn submit_document(
        &mut self,
        doc: &dualdrive_writer::handwriting::Document,
        rates: Rates,
        profile: PenProfile,
    ) -> String {
        if self.busy() {
            return "正在执行上一条指令".into();
        }
        self.connect(profile);
        let result = self.link.as_ref().unwrap().submit_document(doc, rates);
        self.begin(result)
    }
    fn begin(&mut self, result: Result<(), String>) -> String {
        match result {
            Ok(()) => {
                self.pending = true;
                self.progress = 0.;
                self.started = None;
                self.peak = [0.; 2];
                self.peak_iq = [0; 2];
                if self.state.is_some() {
                    "正在检查轨迹".into()
                } else {
                    "正在连接 COM5 并核对三轴".into()
                }
            }
            Err(e) => e,
        }
    }
    fn record(&mut self, s: State, m: &mut Motion) {
        // A final segment can be in flight for some time. Only Finished confirms 100%.
        if self.pending && !self.closing && s.lines > 0 {
            self.progress = (s.line.saturating_sub(1) as f32 / s.lines as f32).min(0.9999);
        }
        // Lines are confirmed by both A7/9C replies. Keep only their endpoints,
        // never join two strokes or append unexecuted future segments.
        if s.phase == Phase::Writing && s.down && s.xy != m.pen {
            if self.ink_line == Some(s.line)
                && let Some(last) = m.ink.last_mut()
                && last.1 == m.pen
            {
                last.1 = s.xy;
            } else {
                m.ink.push((m.pen, s.xy));
            }
            self.ink_line = Some(s.line);
        } else if s.phase != Phase::Writing {
            self.ink_line = None;
        }
        m.pen = s.xy;
        m.down = s.down;
        self.state = Some(s);
    }
    fn reset(&mut self, m: &mut Motion) {
        self.link = None;
        self.state = None;
        self.ink_line = None;
        self.pending = false;
        self.closing = false;
        m.paused = false;
        m.down = false;
        m.pen = CENTER;
    }
    pub fn update(&mut self, m: &mut Motion, note: &mut String) {
        while let Some(link) = &self.link {
            let event = match link.events.try_recv() {
                Ok(e) => e,
                Err(TryRecvError::Empty) => break,
                Err(_) => Event::Error("实机工作线程中断，请检查驱动".into()),
            };
            match event {
                Event::Ready(s) => {
                    m.ink.clear();
                    self.record(s, m);
                    *note = "COM5 已连接，当前双轴姿态作为纸面中心".into();
                }
                Event::Progress(s) => {
                    self.record(s, m);
                    if self.pending && !self.closing {
                        self.started.get_or_insert(s.at);
                        for (top, raw) in self.peak.iter_mut().zip(s.speed) {
                            *top = top.max(dualdrive_writer::drive::output_speed(raw).abs());
                        }
                        for (top, raw) in self.peak_iq.iter_mut().zip(s.iq) {
                            *top = (*top).max(raw.unsigned_abs());
                        }
                        let action = match s.phase {
                            Phase::Lifting => "抬笔",
                            Phase::Lowering => "落笔",
                            Phase::Writing => "书写",
                            Phase::Travel => "空移",
                            Phase::Paused => "已抬笔暂停",
                            Phase::Holding => "已到位",
                            Phase::Ready => "就绪",
                        };
                        *note = if matches!(s.phase, Phase::Travel | Phase::Writing) {
                            format!(
                                "{action}   ·   指令 {:.1} mm/s   ·   第 {} / {} 段",
                                s.feed, s.line, s.lines
                            )
                        } else {
                            format!("{action}   ·   第 {} / {} 段", s.line, s.lines)
                        };
                    }
                }
                Event::Finished(s) => {
                    self.record(s, m);
                    if self.closing {
                        continue;
                    }
                    self.progress = 1.;
                    self.pending = false;
                    m.paused = false;
                    let elapsed =
                        s.at.duration_since(self.started.unwrap_or(s.at))
                            .as_secs_f32();
                    let [left, right] = self.peak;
                    let [il, ir] = self.peak_iq;
                    *note = format!(
                        "完成 {} 段 · {elapsed:.2} s · 左右峰值 {left:.1}/{right:.1} °/s · Iq {il}/{ir} · 舵机 {}",
                        s.lines, s.pen.raw
                    );
                }
                Event::Closed => {
                    self.reset(m);
                    *note = "COM5 已断开，下一次动作将以当前姿态建立中心".into();
                }
                Event::Error(error) => {
                    self.reset(m);
                    self.fault = true;
                    *note = error.lines().next().unwrap_or("串口异常").to_owned();
                }
            }
        }
    }
}

pub fn action(cmd: Cmd, pen: P, step: f32) -> Option<Action> {
    match cmd {
        Cmd::Demo => Some(Action::Yong),
        Cmd::Trial => Some(Action::Trial),
        Cmd::Page => Some(Action::Page),
        Cmd::Survey => Some(Action::Survey),
        Cmd::Jog(x, y) => Some(Action::Move(P(pen.0 + x * step, pen.1 + y * step))),
        Cmd::Center => Some(Action::Home),
        Cmd::Pen(down) => Some(Action::Pen(down)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feedback_draws_only_completed_strokes() {
        let mut live = Live::default();
        let mut m = initial_motion(Rates::LIVE);
        let mut s = State {
            at: std::time::Instant::now(),
            xy: CENTER,
            down: false,
            pen: dualdrive_writer::servo::Position {
                raw: 2934,
                moving: false,
                torque: true,
                temperature: 32,
                volts: 12.,
                current: 0,
                protection: Default::default(),
                peak_current: 0,
                peak_speed: 0,
                overshoot: 0,
            },
            target: [0; 2],
            measured: [0; 2],
            speed: [0; 2],
            iq: [0; 2],
            reply_at: [std::time::Instant::now(); 2],
            feed: 0.,
            phase: Phase::Ready,
            line: 0,
            lines: 19,
        };
        let lines =
            dualdrive_writer::trajectory::plan(CENTER, false, Order::bench(Action::Yong)).unwrap();
        live.begin(Ok(()));
        s.lines = lines.len();
        for (idx, segment) in lines.iter().enumerate() {
            s.line = idx + 1;
            s.phase = if segment.down {
                Phase::Writing
            } else {
                Phase::Travel
            };
            s.down = segment.down;
            for t in [0., 0.33, 0.67, 1.] {
                s.xy = segment.at(segment.duration() * t);
                live.record(s, &mut m);
            }
        }
        assert_eq!(m.ink.len(), lines.iter().filter(|s| s.down).count());
        assert_eq!(
            m.ink
                .windows(2)
                .filter(|pair| pair[0].1 != pair[1].0)
                .count(),
            4
        );
        assert_eq!(m.pen, CENTER);
        assert!(!m.down);
        // A stop or fault on the last segment never acknowledges completion.
        assert!(live.progress > 0. && live.progress < 1.);
        live.reset(&mut m);
        assert!(live.progress < 1.);
        live.begin(Ok(()));
        assert_eq!(live.progress, 0.);
    }
    #[test]
    fn all_writing_controls_route_to_the_worker() {
        assert!(Live::default().enabled);
        for (cmd, expected) in [
            (Cmd::Demo, Action::Yong),
            (Cmd::Survey, Action::Survey),
            (Cmd::Center, Action::Home),
            (Cmd::Pen(false), Action::Pen(false)),
            (Cmd::Pen(true), Action::Pen(true)),
            (Cmd::Jog(1., 0.), Action::Move(P(149.5, 105.))),
            (Cmd::Jog(0., -1.), Action::Move(P(148.5, 104.))),
        ] {
            assert_eq!(action(cmd, CENTER, 1.), Some(expected));
        }
        assert!(action(Cmd::Clear, CENTER, 1.).is_none());
    }
}
