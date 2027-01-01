//! Independent axis commissioning. A writing session is closed before entering.
use crate::{
    DARK, FAINT, MINT, RED, RULE, TEAL, WHITE, Writer, badge, card, col, label, row, rule, title,
};
use dualdrive_writer::drive::{
    Axis, Event, Sample, Session, Step, encoder_degrees, output_degrees, output_speed,
};
use gpui::{prelude::*, *};
use std::{
    collections::VecDeque,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Bench {
    history: VecDeque<(Instant, [f32; 2])>,
    log: VecDeque<(String, String)>,
    start: Option<Instant>,
    session: Option<Session>,
    sample: Option<Sample>,
    origin: Option<[i64; 2]>,
    step: Step,
    pending: bool,
    fault: bool,
    note: String,
    refresh: Option<Task<()>>,
}
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Connect,
    Back,
    SetStep(Step),
    Zero,
    Stop,
    Jog(Axis, bool),
}

impl Bench {
    fn record(&mut self, s: Sample) {
        if let Some(origin) = self.origin {
            let angles = std::array::from_fn(|i| {
                output_degrees(s.axes[i].angle.saturating_sub(origin[i])) as f32
            });
            self.history.push_back((s.at, angles));
            while self
                .history
                .front()
                .is_some_and(|(at, _)| at.elapsed() > Duration::from_secs(30))
            {
                self.history.pop_front();
            }
        }
        self.sample = Some(s)
    }
    fn log_note(&mut self) {
        let seconds = self
            .start
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_secs();
        self.log.push_back((
            format!("{:02}:{:02}", seconds / 60, seconds % 60),
            self.note.clone(),
        ));
        if self.log.len() > 100 {
            self.log.pop_front();
        }
    }
    fn ready(&self) -> bool {
        self.session.is_some() && !self.pending && self.sample.is_some_and(|s| s.check().is_ok())
    }
    fn allowed(&self, action: Action) -> bool {
        match action {
            Action::Connect | Action::Back => !self.pending,
            Action::Stop => self.session.is_some() && self.sample.is_some(),
            Action::SetStep(_) => !self.pending,
            Action::Zero => self.ready(),
            Action::Jog(..) => self.ready(),
        }
    }
    fn update(&mut self) {
        while let Some(link) = &self.session {
            match link.events.try_recv() {
                Ok(Event::Data(sample)) => {
                    if self.origin.is_none() {
                        self.origin = Some(sample.axes.map(|a| a.angle));
                        self.note = "COM5 已连接，正在监测双轴".into();
                        self.log_note();
                    }
                    self.record(sample)
                }
                Ok(Event::Done(sample, msg) | Event::Stopped(sample, msg)) => {
                    self.record(sample);
                    self.note = msg;
                    self.log_note();
                    self.pending = false;
                }
                Err(TryRecvError::Empty) => break,
                error => {
                    self.note = if let Ok(Event::Error(msg)) = error {
                        msg
                    } else {
                        "通信中断，请检查连接".into()
                    };
                    self.session = None;
                    self.pending = false;
                    self.fault = true;
                    self.log_note();
                    self.refresh = None;
                }
            }
        }
    }
    pub fn stop(&mut self) {
        if let Some(link) = &self.session {
            link.stop();
            self.pending = true;
            self.note = "正在发送双轴停止并核对转速".into()
        }
    }
}
impl Writer {
    fn handle_bench(&mut self, a: Action, cx: &mut Context<Self>) {
        let b = &mut self.bench;
        if !b.allowed(a) {
            return;
        }
        match a {
            Action::Back => {
                self.hardware = false;
                self.message = "空载台架，首次动作将以当前双轴姿态建立中心".into();
                *b = Bench::default()
            }
            Action::Connect => {
                let connect = b.session.is_none();
                *b = Bench {
                    step: b.step,
                    log: std::mem::take(&mut b.log),
                    start: b.start,
                    ..Default::default()
                };
                if !connect {
                    b.note = "串口已断开".into();
                    b.log_note();
                }
                if connect {
                    b.note = "正在核对 COM5 和两台电机".into();
                    b.session = Some(Session::connect());
                    b.refresh = Some(cx.spawn(async move |this, cx| {
                        loop {
                            Timer::after(Duration::from_millis(80)).await;
                            if this.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    }));
                }
            }
            Action::SetStep(step) => b.step = step,
            Action::Zero => {
                b.origin = b.sample.map(|s| s.axes.map(|a| a.angle));
                b.history.clear();
                b.note = "相对角度已归零，未修改电机参数".into();
                b.log_note();
            }
            Action::Stop => b.stop(),
            Action::Jog(axis, positive) => {
                if let (Some(link), Some(sample)) = (&b.session, b.sample) {
                    let speed = self.speeds.prefs.jog;
                    b.pending = link.step_at(axis, positive, sample, b.step, f64::from(speed));
                    b.note = format!(
                        "ID {}   正在点动  {}{}°  ·  {speed:.1}°/s",
                        axis.id(),
                        if positive { "+" } else { "−" },
                        b.step.degrees()
                    );
                    b.log_note();
                }
            }
        }
        cx.notify()
    }
    fn bench_button(
        &self,
        cx: &mut Context<Self>,
        name: &'static str,
        action: Action,
    ) -> Stateful<Div> {
        let enabled = self.bench.allowed(action);
        let (bg, fg, hover) = if action == Action::Stop && !enabled {
            (0x693c47, 0xefced0, 0x693c47)
        } else if !enabled {
            (0xf0f3f6, 0x8696a6, 0xf0f3f6)
        } else if action == Action::SetStep(self.bench.step) {
            (MINT, TEAL, 0xd2efeb)
        } else if action == Action::Stop {
            (RED, WHITE, 0x9e2826)
        } else if matches!(action, Action::Jog(..))
            || (action == Action::Connect && self.bench.session.is_none())
        {
            (TEAL, WHITE, 0x04686b)
        } else {
            (WHITE, DARK, 0xeaf0f5)
        };
        row()
            .id(match action {
                Action::Jog(axis, positive) => {
                    ElementId::Name(format!("axis-{}-{positive}", axis.id()).into())
                }
                _ => name.into(),
            })
            .h(px(41.))
            .flex_1()
            .justify_center()
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(if fg == WHITE { bg } else { RULE }))
            .bg(rgb(bg))
            .text_color(rgb(fg))
            .child(name)
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(move |e| e.bg(rgb(hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.handle_bench(action, cx)))
            })
    }

    fn axis_panel(&self, axis: Axis) -> Div {
        let b = &self.bench;
        let i = (axis.id() - 1) as usize;
        let data = b.sample.map(|s| s.axes[i]);
        let color = [crate::scene::LEFT, TEAL][i];
        let state = if b.session.is_none() {
            badge(if b.fault { "上次反馈" } else { "离线" }, FAINT)
        } else if let Some(x) = data {
            if x.status.fault != 0 {
                badge("故障", RED)
            } else if x.speed != 0 {
                badge("运行", TEAL)
            } else {
                badge("在线", TEAL)
            }
        } else {
            badge("连接中", FAINT)
        };
        let readings = if let (Some(x), Some(origin)) = (data, b.origin) {
            let d = x.angle.saturating_sub(origin[i]);
            [
                format!("{:+.3}°", output_degrees(d)),
                format!("{:.3}°", output_degrees(x.angle)),
                format!("{:.2} V", x.status.volts),
                format!("{:.2} A", x.status.amps),
                format!("{} °C", x.status.temperature),
                format!("{:+.1} °/s", output_speed(x.speed)),
                format!("{:.3}°", encoder_degrees(x.encoder)),
                format!("0x{:02X}", x.status.fault),
            ]
        } else {
            std::array::from_fn(|_| "—".to_string())
        };
        let mut panel = card()
            .p_4()
            .flex_1()
            .gap_2()
            .child(
                row()
                    .gap_2()
                    .child(div().w(px(4.)).h(px(18.)).rounded_md().bg(rgb(color)))
                    .child(title(if i == 0 { "电机  01" } else { "电机  02" }))
                    .child(div().flex_1())
                    .child(state),
            )
            .child(rule())
            .child(label("输出轴相对角度"))
            .child(
                div()
                    .font_family("Consolas")
                    .text_color(rgb(color))
                    .text_size(px(31.))
                    .font_weight(FontWeight::BOLD)
                    .child(readings[0].clone()),
            );
        for (idx, name) in [
            "输出轴多圈",
            "母线电压",
            "母线电流",
            "温度",
            "输出轴转速",
            "编码器单圈",
            "故障字",
        ]
        .iter()
        .enumerate()
        {
            panel = panel.child(
                row().justify_between().child(label(*name)).child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(readings[idx + 1].clone()),
                ),
            )
        }
        panel
    }
    fn jog_panel(&self, cx: &mut Context<Self>) -> Div {
        let b = &self.bench;
        let mut panel = card()
            .w(px(313.))
            .p_4()
            .gap(px(6.))
            .child(
                row()
                    .justify_between()
                    .child(title("手动控制"))
                    .child(label("输出轴  10∶1")),
            )
            .child(rule())
            .child(self.jog_speed(cx, b.pending))
            .child(label("点动步长"))
            .child(
                row()
                    .gap_2()
                    .child(self.bench_button(cx, "0.1°", Action::SetStep(Step::Tenth)))
                    .child(self.bench_button(cx, "1°", Action::SetStep(Step::One)))
                    .child(self.bench_button(cx, "5°", Action::SetStep(Step::Five)))
                    .child(self.bench_button(cx, "10°", Action::SetStep(Step::Ten))),
            );
        let [minus, plus] = match b.step {
            Step::Tenth => ["反转  −0.1°", "正转  +0.1°"],
            Step::One => ["反转  −1°", "正转  +1°"],
            Step::Five => ["反转  −5°", "正转  +5°"],
            Step::Ten => ["反转  −10°", "正转  +10°"],
        };
        for axis in [Axis::One, Axis::Two] {
            panel = panel
                .child(badge(
                    if axis == Axis::One { "ID  1" } else { "ID  2" },
                    if axis == Axis::One {
                        crate::scene::LEFT
                    } else {
                        TEAL
                    },
                ))
                .child(
                    row()
                        .gap_2()
                        .child(self.bench_button(cx, minus, Action::Jog(axis, false)))
                        .child(self.bench_button(cx, plus, Action::Jog(axis, true))),
                )
        }
        panel
            .child(div().flex_1())
            .child(row().child(self.bench_button(cx, "相对归零", Action::Zero)))
    }
    fn graph(&self) -> Div {
        let b = &self.bench;
        let mut span = 0.1f32;
        let samples = b
            .history
            .iter()
            .filter_map(|(at, angles)| {
                let age = at.elapsed().as_secs_f32();
                if age > 30. {
                    return None;
                }
                span = span.max(angles[0].abs()).max(angles[1].abs());
                Some((age, *angles))
            })
            .collect::<Vec<_>>();
        let span = (span * 10.).ceil() / 10.;
        let area = if samples.is_empty() {
            row()
                .size_full()
                .justify_center()
                .child(label("连接后显示角度变化"))
        } else {
            div().size_full().child(crate::scene::trace(samples, span))
        };
        card()
            .p_4()
            .flex_1()
            .gap_2()
            .child(
                row()
                    .gap_3()
                    .child(title("输出轴相对角度"))
                    .child(div().flex_1())
                    .child(badge("ID 1", crate::scene::LEFT))
                    .child(badge("ID 2", TEAL)),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .rounded_md()
                    .bg(rgb(0xf5f8fa))
                    .child(area),
            )
            .child(
                row()
                    .justify_between()
                    .child(label("最近 30 秒"))
                    .child(label(format!("±{span:.1}°"))),
            )
    }
    fn log_panel(&self) -> Div {
        let b = &self.bench;
        let mut log = col().gap_2();
        if b.log.is_empty() {
            log = log.child(label("等待连接 COM5"))
        }
        for (time, line) in b.log.iter().rev() {
            log = log.child(
                row()
                    .gap_3()
                    .child(
                        div()
                            .font_family("Consolas")
                            .text_size(px(12.))
                            .text_color(rgb(FAINT))
                            .child(time.clone()),
                    )
                    .child(div().flex_1().text_size(px(13.)).child(line.clone())),
            )
        }
        card()
            .p_4()
            .gap_3()
            .flex_1()
            .child(
                row()
                    .justify_between()
                    .child(title("操作记录"))
                    .child(label("最新在上")),
            )
            .child(rule())
            .child(
                div()
                    .id("activity-log")
                    .overflow_y_scroll()
                    .flex_1()
                    .child(log),
            )
    }
    pub(super) fn real_panel(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> Div {
        self.bench.update();
        let b = &self.bench;
        let connected = b.session.is_some();
        let status = if b.fault {
            "连接异常"
        } else if !connected {
            "未连接"
        } else if b.sample.is_none() {
            "连接中"
        } else if b.pending {
            "执行中"
        } else if b.ready() {
            "已连接"
        } else {
            "检查反馈"
        };
        let header = row()
            .px_5()
            .gap_3()
            .h(px(68.))
            .flex_shrink_0()
            .bg(rgb(DARK))
            .text_color(rgb(WHITE))
            .child(
                row()
                    .size(px(34.))
                    .rounded(px(9.))
                    .bg(rgb(TEAL))
                    .justify_center()
                    .font_weight(FontWeight::BOLD)
                    .child("W"),
            )
            .child(
                div()
                    .font_family("Segoe UI")
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(20.))
                    .child("DualDrive Writer"),
            )
            .child(div().text_color(rgb(0xb9cbda)).child("电机调试"))
            .child(div().flex_1())
            .child(
                row()
                    .w(px(124.))
                    .child(self.bench_button(cx, "返回书写", Action::Back)),
            )
            .child(row().w(px(130.)).child(self.bench_button(
                cx,
                if connected {
                    "断开串口"
                } else {
                    "连接 COM5"
                },
                Action::Connect,
            )))
            .child(
                row()
                    .w(px(162.))
                    .child(self.bench_button(cx, "双轴停止   Esc", Action::Stop)),
            );
        let info = row()
            .gap_3()
            .child(badge(
                status,
                if b.fault {
                    RED
                } else if connected {
                    TEAL
                } else {
                    FAINT
                },
            ))
            .child(label("TS5003-10   ×   2    ·    输出轴角度"))
            .child(div().flex_1())
            .child(label("RS-485     COM5    ·    1 Mbps    ·    8N1"));
        let issue = b
            .sample
            .filter(|_| connected && !b.pending)
            .and_then(|s| s.check().err());
        let alert = issue.is_some() || b.fault;
        let note = issue.unwrap_or_else(|| {
            if b.note.is_empty() {
                "连接后可直接点动，角度按输出轴显示".into()
            } else {
                b.note.clone()
            }
        });
        let body = col()
            .p_4()
            .gap_4()
            .child(info)
            .child(
                div()
                    .flex()
                    .gap_4()
                    .h(px(388.))
                    .child(self.axis_panel(Axis::One))
                    .child(self.axis_panel(Axis::Two))
                    .child(self.jog_panel(cx)),
            )
            .child(
                div()
                    .flex()
                    .h(px(184.))
                    .gap_4()
                    .child(self.graph())
                    .child(self.log_panel()),
            );
        let footer = row()
            .px_5()
            .h(px(42.))
            .flex_shrink_0()
            .gap_3()
            .bg(rgb(WHITE))
            .border_t_1()
            .border_color(rgb(RULE))
            .child(
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(rgb(if alert { RED } else { TEAL })),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(if alert { RED } else { DARK }))
                    .child(note),
            )
            .child(div().flex_1())
            .child(label(if let (true, Some(s)) = (connected, b.sample) {
                format!("反馈更新  {} ms 前", s.at.elapsed().as_millis())
            } else {
                "空载点动".into()
            }));
        self.speed_root(cx)
            .bg(rgb(0xeaf0f5))
            .text_color(rgb(DARK))
            .font_family("Microsoft YaHei UI")
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && !e.is_held {
                    this.bench.stop();
                    cx.notify()
                }
            }))
            .child(header)
            .child(
                div()
                    .id("real-body")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(footer)
    }
}
