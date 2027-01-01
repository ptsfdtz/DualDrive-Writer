#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod bench;
mod design;
mod editor;
mod live;
mod scene;
mod speed;
mod workspace;

use dualdrive_writer::{bus, motion};
use gpui::{prelude::*, *};
use motion::{CENTER, Motion, P};
use std::{cell::Cell, rc::Rc, sync::mpsc, time::Instant};

const DARK: u32 = 0x182d43;
const FAINT: u32 = 0x607388;
const RULE: u32 = 0xdce4eb;
const WHITE: u32 = 0xffffff;
const TEAL: u32 = scene::RIGHT;
const RED: u32 = 0xbb3938;
const MINT: u32 = 0xe2f4f1;
type Scan = Result<[bus::Status; 2], String>;

struct Writer {
    studio: workspace::Studio,
    hardware: bool,
    bench: bench::Bench,
    live: live::Live,
    next_view: Option<Cmd>,
    motion: Motion,
    speeds: speed::Speeds,
    focus: FocusHandle,
    view: Rc<Cell<scene::View>>,
    paper: bool,
    diagnostic: bool,
    reading: Option<mpsc::Receiver<Scan>>,
    result: Option<Scan>,
    replaying: bool,
    message: String,
    last: Instant,
}
#[derive(Clone, Copy, PartialEq)]
enum Cmd {
    Step(f32),
    Pen(bool),
    Jog(f32, f32),
    Center,
    Demo,
    Trial,
    Page,
    Survey,
    Pause,
    Stop,
    Clear,
    View(bool),
    Diagnose,
    Read,
    Replay,
    Hardware,
    Studio,
    ToggleMode,
    Connect,
    Scale(f32),
}
fn row() -> Div {
    div().flex().items_center()
}
fn col() -> Div {
    div().flex().flex_col()
}
fn label(t: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .text_color(rgb(FAINT))
        .child(t.into())
}
fn title(t: &'static str) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(16.))
        .child(t)
}
fn rule() -> Div {
    div().w_full().h(px(1.)).flex_shrink_0().bg(rgb(RULE))
}
fn card() -> Div {
    col()
        .bg(rgb(WHITE))
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(RULE))
        .overflow_hidden()
}
fn badge(t: &'static str, c: u32) -> Div {
    row()
        .gap_2()
        .child(div().size(px(8.)).rounded_full().bg(rgb(c)))
        .child(label(t))
}
fn value(name: &'static str, v: String, c: u32) -> Div {
    col().gap_1().child(label(name)).child(
        div()
            .text_size(px(19.))
            .text_color(rgb(c))
            .font_family("Consolas")
            .font_weight(FontWeight::BOLD)
            .child(v),
    )
}

impl Writer {
    fn allowed(&self, cmd: Cmd) -> bool {
        use Cmd::*;
        if self.live.enabled {
            return match cmd {
                Stop => self.live.connected(),
                View(_) => true,
                Pause => self.live.pending,
                Diagnose | Read | Replay => false,
                Clear => !self.live.busy() && !self.motion.ink.is_empty(),
                _ => !self.live.busy(),
            };
        }
        match cmd {
            Stop | View(_) | Step(_) => true,
            ToggleMode => !self.motion.busy() && self.reading.is_none(),
            Connect | Scale(_) | Trial | Page => false,
            Read | Replay => self.diagnostic && self.reading.is_none(),
            Pause => self.motion.busy(),
            Hardware | Diagnose => !self.motion.busy() && self.reading.is_none(),
            Clear => !self.motion.busy() && !self.motion.ink.is_empty(),
            _ => !self.motion.busy() && !self.diagnostic,
        }
    }
    fn travel(&mut self, to: P) {
        if self.live.enabled {
            if !self.live.busy() {
                self.message = self.live.submit(
                    dualdrive_writer::trajectory::Action::Move(to),
                    self.motion.rates,
                    self.speeds.prefs.pen_profile,
                );
            }
            return;
        }
        if self.motion.busy() || self.diagnostic {
            return;
        }
        self.message = if self.motion.go(to) {
            self.last = Instant::now();
            format!("定位至  X {:.1}   Y {:.1} mm", to.0, to.1)
        } else {
            "目标超出 A4 纸面，已拒绝移动".into()
        };
    }
    fn act(&mut self, cmd: Cmd) {
        use Cmd::*;
        if !self.allowed(cmd) {
            return;
        }
        if self.live.enabled {
            if let Some(action) = live::action(cmd, self.motion.pen, self.motion.step) {
                if matches!(cmd, Demo | Survey | Trial | Page) {
                    self.paper = true;
                }
                self.message =
                    self.live
                        .submit(action, self.motion.rates, self.speeds.prefs.pen_profile);
                return;
            }
            match cmd {
                Stop => {
                    self.live.close(true);
                    self.message = "正在停止双轴并关闭舵机扭矩".into();
                    return;
                }
                Pause => {
                    self.motion.paused = !self.motion.paused;
                    self.live.pause(self.motion.paused);
                    self.message = if self.motion.paused {
                        "正在抬笔暂停"
                    } else {
                        "正在恢复轨迹"
                    }
                    .into();
                    return;
                }
                Hardware | ToggleMode if self.live.connected() => {
                    self.live.close(false);
                    self.message = "正在断开三轴".into();
                    self.next_view = Some(cmd);
                    return;
                }
                _ => {}
            }
        }
        let m = &mut self.motion;
        match cmd {
            Studio => {
                self.studio.active = !self.studio.active;
                self.studio.submitted = false;
                self.message = if self.studio.active {
                    "预览与导出不会移动设备，开始时仅执行当前页"
                } else {
                    "手动控制 · 点击纸面将直接定位"
                }
                .into();
            }
            Scale(f) => {
                self.live.scale = f;
                self.paper = true;
                self.message = format!("预设轨迹 {:.0}%  ·  手动点动仍按实际毫米", f * 100.);
            }
            Connect => {
                if self.live.connected() {
                    self.live.close(false);
                    self.message = "正在断开三轴".into();
                } else {
                    self.live.connect(self.speeds.prefs.pen_profile);
                    self.message = "正在读取 COM5 双轴与舵机".into();
                }
            }
            ToggleMode => {
                self.live.enabled = !self.live.enabled;
                self.live.fault = false;
                self.paper = self.live.enabled;
                self.diagnostic = false;
                self.result = None;
                *m = if self.live.enabled {
                    live::initial_motion(self.speeds.prefs.live)
                } else {
                    let mut sim = Motion::default();
                    sim.rates = self.speeds.prefs.sim;
                    sim
                };
                self.message = if self.live.enabled {
                    "空载台架，点击动作将连接实机"
                } else {
                    "离线仿真，不下发运动指令"
                }
                .into();
            }
            Step(n) => m.step = n,
            Pen(d) => {
                m.down = d;
                self.message = if d {
                    "已落笔，移动将留下笔迹"
                } else {
                    "已抬笔"
                }
                .into()
            }
            Jog(x, y) => {
                let to = P(m.pen.0 + x * m.step, m.pen.1 + y * m.step);
                self.travel(to)
            }
            Center => {
                m.down = false;
                self.travel(CENTER)
            }
            Clear => {
                m.ink.clear();
                self.message = "已清空笔迹".into()
            }
            Stop => {
                m.stop();
                self.message = "仿真已停止，已抬笔".into()
            }
            Pause => {
                m.paused = !m.paused;
                self.last = Instant::now();
                self.message = if m.paused {
                    "已暂停"
                } else {
                    "继续仿真"
                }
                .into()
            }
            Survey => {
                m.survey();
                self.last = Instant::now();
                self.message = "抬笔巡检中心、四角和边中点".into()
            }
            Demo => {
                m.demo();
                self.last = Instant::now();
                self.message = "正在试写「永」".into()
            }
            Trial | Page => {} // Only available from the live panel.
            View(v) => self.paper = v,
            Hardware => {
                self.hardware = true;
                self.diagnostic = false;
                self.result = None;
            }
            Diagnose => {
                self.diagnostic = !self.diagnostic;
                self.result = None;
                self.replaying = false;
            }
            Replay => {
                self.replaying = true;
                self.result = Some(bus::replay());
            }
            Read => {
                self.replaying = false;
                let (send, recv) = mpsc::channel();
                self.result = None;
                self.reading = Some(recv);
                std::thread::spawn(move || {
                    let _ = send.send(bus::snapshot());
                });
            }
        }
    }
    fn button(&self, cx: &mut Context<Self>, name: &'static str, cmd: Cmd) -> Stateful<Div> {
        use Cmd::*;
        let m = &self.motion;
        let selected = match cmd {
            Step(n) => n == m.step,
            Scale(f) => f == self.live.scale,
            View(b) => b == self.paper,
            Pen(b) => {
                b == m.down && (!self.live.enabled || self.live.state.is_some_and(|s| s.pen.torque))
            }
            _ => false,
        };
        let enabled = self.allowed(cmd);
        let (bg, fg, edge, hover) = if !enabled {
            (0xf4f6f8, 0x92a0af, 0xe9edf1, 0xf4f6f8)
        } else if selected {
            (MINT, TEAL, 0x85c8c2, 0xd2efeb)
        } else if matches!(cmd, Demo | Read) {
            (TEAL, WHITE, TEAL, 0x066d6d)
        } else if cmd == Stop {
            (0xffefee, RED, 0xf4c9c6, 0xffdedc)
        } else {
            (WHITE, DARK, RULE, 0xeff4f8)
        };
        row()
            .id(name)
            .justify_center()
            .h(px(35.))
            .px(px(10.))
            .flex_1()
            .rounded(px(7.))
            .bg(rgb(bg))
            .border_1()
            .border_color(rgb(edge))
            .text_color(rgb(fg))
            .text_size(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .child(name)
            .when(enabled, |b| {
                b.cursor_pointer()
                    .hover(move |b| b.bg(rgb(hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.act(cmd);
                        cx.notify()
                    }))
            })
    }
    fn buttons(&self, cx: &mut Context<Self>, items: &[(&'static str, Cmd)]) -> Div {
        row()
            .gap_2()
            .children(items.iter().map(|&(t, c)| self.button(cx, t, c)))
    }
    fn controls(&self, cx: &mut Context<Self>) -> Div {
        use Cmd::*;
        let m = &self.motion;
        let up = self.button(cx, "↑", Jog(0., -1.));
        let down = self.button(cx, "↓", Jog(0., 1.));
        let pad = col()
            .gap_1()
            .items_center()
            .child(row().w(px(74.)).child(up.text_size(px(21.))))
            .child(
                row()
                    .w(px(238.))
                    .gap_2()
                    .child(self.button(cx, "←", Jog(-1., 0.)).text_size(px(21.)))
                    .child(self.button(cx, "回中", Center).bg(rgb(0xeaf0f5)))
                    .child(self.button(cx, "→", Jog(1., 0.)).text_size(px(21.))),
            )
            .child(row().w(px(74.)).child(down.text_size(px(21.))));
        let live = self.live.enabled;
        let panel = col()
            .px_4()
            .py_3()
            .gap(px(5.))
            .child(
                row()
                    .justify_between()
                    .child(title("手动控制"))
                    .child(label("XY  点动")),
            )
            .child(pad)
            .child(label("步长  /  mm"))
            .child(self.buttons(
                cx,
                &[
                    ("0.1", Step(0.1)),
                    ("1", Step(1.)),
                    ("5", Step(5.)),
                    ("10", Step(10.)),
                ],
            ))
            .child(self.speed_panel(cx))
            .child(rule())
            .child(row().justify_between().child(title("笔架")).child(if live {
                self.pen_profiles(cx)
            } else {
                label("HLS3950M  ·  仿真")
            }))
            .child(if live {
                self.buttons(cx, &[("抬笔", Pen(false)), ("落笔", Pen(true))])
            } else {
                self.buttons(cx, &[("抬笔  4 mm", Pen(false)), ("落笔  0 mm", Pen(true))])
            })
            .child(rule())
            .child(if live {
                row()
                    .justify_between()
                    .child(title("实机轨迹"))
                    .child(label(format!(
                        "永  {:.2} × {:.2} mm",
                        125. * self.live.scale,
                        132. * self.live.scale
                    )))
            } else {
                row().child(title("轨迹仿真"))
            })
            .when(live, |p| {
                p.child(self.buttons(
                    cx,
                    &[
                        ("5%", Scale(0.05)),
                        ("25%", Scale(0.25)),
                        ("100%", Scale(1.)),
                    ],
                ))
                .child(self.timing())
            })
            .child(self.buttons(
                cx,
                &[
                    (
                        if live {
                            "写「永」"
                        } else {
                            "试写「永」"
                        },
                        Demo,
                    ),
                    ("九点巡检", Survey),
                ],
            ))
            .when(live, |p| {
                p.child(self.buttons(cx, &[("试写 16 字", Trial), ("A4 连写 800 字", Page)]))
            })
            .child(self.buttons(
                cx,
                &[
                    (if m.paused { "继续" } else { "暂停" }, Pause),
                    (
                        if live {
                            "三轴停止  Esc"
                        } else {
                            "停止  Esc"
                        },
                        Stop,
                    ),
                ],
            ));
        card().w(px(322.)).flex_shrink_0().child(
            div()
                .id("controls")
                .overflow_y_scroll()
                .size_full()
                .child(panel),
        )
    }
    fn diagnostics(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = col()
            .p_5()
            .gap_3()
            .child(title("双轴只读诊断"))
            .child(label("TS5003-10   /   RS-485"))
            .child(rule())
            .child("COM5    ·    1 Mbps    ·    8N1")
            .child(label("CH340    1A86 / 7523"))
            .child(label("仅发送 0x9A 状态查询，读完释放串口。"))
            .child(
                row()
                    .gap_2()
                    .child(self.button(
                        cx,
                        if self.reading.is_some() {
                            "查询中…"
                        } else {
                            "实机读取一次"
                        },
                        Cmd::Read,
                    ))
                    .child(self.button(cx, "回放历史帧", Cmd::Replay)),
            )
            .child(rule());
        match &self.result {
            Some(Ok(data)) => {
                panel = panel.child(if self.replaying {
                    label("历史样本  ·  非实时读数").text_color(rgb(0xbb5418))
                } else {
                    label("本次快照  ·  串口已关闭")
                });
                for (i, s) in data.iter().enumerate() {
                    panel = panel
                        .child(
                            row()
                                .justify_between()
                                .child(format!("ID  {}", i + 1))
                                .child(label(format!("状态 0x{:02X}", s.state))),
                        )
                        .child(format!(
                            "{:.2} V      {:.2} A      {} °C",
                            s.volts, s.amps, s.temperature
                        ))
                        .child(
                            div()
                                .text_color(rgb(if s.fault == 0 { TEAL } else { RED }))
                                .child(format!("故障字  0x{:02X}  {}", s.fault, s.faults())),
                        )
                        .child(rule());
                }
            }
            Some(Err(error)) => {
                panel = panel.child(div().text_color(rgb(RED)).child(error.clone()))
            }
            None => panel = panel.child(label("尚无本次读数")),
        }
        panel = panel
            .child(label(
                "左侧始终显示仿真位置。电机左右映射、零位和方向待标定。",
            ))
            .child(row().child(self.button(cx, "返回手动控制", Cmd::Diagnose)));
        card().w(px(322.)).flex_shrink_0().child(
            div()
                .id("diagnostics")
                .overflow_y_scroll()
                .size_full()
                .child(panel),
        )
    }
    fn workspace(&self, cx: &mut Context<Self>) -> Div {
        let m = &self.motion;
        let [l, r] = m.pen.angles();
        let live = self.live.enabled;
        let field = if live && self.paper {
            self.live
                .scale
                .max((m.pen.0 - CENTER.0).abs() / CENTER.0)
                .max((m.pen.1 - CENTER.1).abs() / CENTER.1)
                .min(1.)
        } else {
            1.
        };
        let angle = |idx: usize| {
            self.live
                .state
                .map(|s| format!("{:+.3}°", s.measured[idx] as f64 / 1000.))
                .unwrap_or_else(|| "—".into())
        };
        let pen = self
            .live
            .state
            .map(|s| s.pen.raw.to_string())
            .unwrap_or_else(|| "—".into());
        let scene = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .bg(rgb(0xf0f4f8))
            .child(scene::preview(m, self.view.clone(), self.paper, field))
            .child(
                div()
                    .absolute()
                    .top_4()
                    .left_4()
                    .child(label(if live && field < 1. {
                        "纸面中心放大  ·  轨迹预览"
                    } else {
                        "A4    297 × 210 mm"
                    })),
            )
            .child(
                div()
                    .absolute()
                    .bottom_4()
                    .left_4()
                    .child(label(if field <= 0.1 {
                        "1 mm 网格"
                    } else if field < 1. {
                        "5 mm 网格"
                    } else {
                        "10 mm 网格"
                    })),
            )
            .child(
                div()
                    .absolute()
                    .bottom_4()
                    .right_4()
                    .child(label("X →    Y ↓")),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    let p = this.view.get().paper(e.position);
                    if p.elbows().is_some() {
                        this.travel(P((p.0 * 10.).round() / 10., (p.1 * 10.).round() / 10.));
                        cx.notify()
                    }
                }),
            );
        card()
            .flex_1()
            .min_w(px(0.))
            .child(
                row()
                    .h(px(60.))
                    .px_5()
                    .justify_between()
                    .child(title(if live {
                        "实机书写"
                    } else {
                        "仿真工作区"
                    }))
                    .child(
                        row()
                            .w(px(168.))
                            .gap_2()
                            .child(self.button(cx, "机构", Cmd::View(false)))
                            .child(self.button(cx, "纸面", Cmd::View(true))),
                    )
                    .child(
                        row()
                            .w(px(98.))
                            .child(self.button(cx, "清空笔迹", Cmd::Clear)),
                    ),
            )
            .child(rule())
            .child(scene)
            .child(rule())
            .child(
                row()
                    .h(px(81.))
                    .px_5()
                    .justify_between()
                    .child(value(
                        if live { "目标 X / mm" } else { "X / mm" },
                        format!("{:.2}", m.pen.0),
                        DARK,
                    ))
                    .child(value(
                        if live { "目标 Y / mm" } else { "Y / mm" },
                        format!("{:.2}", m.pen.1),
                        DARK,
                    ))
                    .child(if live {
                        value("左轴 Δ", angle(0), scene::LEFT)
                    } else {
                        value("左臂角度", format!("{l:.2}°"), scene::LEFT)
                    })
                    .child(if live {
                        value("右轴 Δ", angle(1), scene::RIGHT)
                    } else {
                        value("右臂角度", format!("{r:.2}°"), scene::RIGHT)
                    })
                    .child(if live {
                        value("舵机原值", pen, 0xc56224)
                    } else {
                        value(
                            "笔高  /  mm",
                            if m.down { "0.0" } else { "4.0" }.into(),
                            0xc56224,
                        )
                    }),
            )
    }
}

impl Render for Writer {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.hardware {
            return self.real_panel(w, cx);
        }
        if self.live.enabled {
            self.live.update(&mut self.motion, &mut self.message);
            if self.live.connected() {
                w.request_animation_frame();
            } else if let Some(cmd) = self.next_view.take()
                && !self.live.fault
            {
                self.act(cmd);
                if self.hardware {
                    return self.real_panel(w, cx);
                }
            }
        }
        if let Some(rx) = &self.reading {
            match rx.try_recv() {
                Ok(data) => {
                    self.result = Some(data);
                    self.reading = None;
                }
                Err(mpsc::TryRecvError::Empty) => w.request_animation_frame(),
                Err(_) => {
                    self.result = Some(Err("查询中断".into()));
                    self.reading = None;
                }
            }
        }
        if !self.live.enabled && self.motion.busy() && !self.motion.paused {
            let now = Instant::now();
            self.motion.tick((now - self.last).as_secs_f32());
            self.last = now;
            if self.motion.busy() {
                w.request_animation_frame()
            } else {
                self.message = "移动完成".into()
            }
        }
        if self.live.enabled && self.studio.active {
            return self.studio_view(cx);
        }
        let m = &self.motion;
        let header = row()
            .h(px(64.))
            .flex_shrink_0()
            .px_5()
            .gap_3()
            .bg(rgb(WHITE))
            .border_b_1()
            .border_color(rgb(RULE))
            .child(
                row()
                    .size(px(34.))
                    .rounded(px(9.))
                    .bg(rgb(TEAL))
                    .justify_center()
                    .text_color(rgb(WHITE))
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
            .child(div().flex_1())
            .child(
                row()
                    .gap_2()
                    .bg(rgb(if self.live.enabled { MINT } else { 0xeaf0f5 }))
                    .rounded(px(6.))
                    .px_3()
                    .py_1()
                    .text_color(rgb(if self.live.enabled { TEAL } else { FAINT }))
                    .child(if self.live.enabled {
                        "实机 · 空载台架"
                    } else {
                        "仿真模式"
                    }),
            )
            .when(self.live.enabled, |h| {
                h.child(row().w(px(120.)).child(self.button(
                    cx,
                    if self.live.connected() {
                        "断开 COM5"
                    } else {
                        "连接 COM5"
                    },
                    Cmd::Connect,
                )))
                .child(
                    row()
                        .w(px(110.))
                        .child(self.button(cx, "书写工作台", Cmd::Studio)),
                )
            })
            .when(!self.live.enabled, |h| {
                h.child(row().w(px(138.)).child(self.button(
                    cx,
                    if self.diagnostic {
                        "返回仿真"
                    } else {
                        "RS-485 诊断"
                    },
                    Cmd::Diagnose,
                )))
            })
            .child(row().w(px(98.)).child(self.button(
                cx,
                if self.live.enabled {
                    "离线仿真"
                } else {
                    "实机书写"
                },
                Cmd::ToggleMode,
            )))
            .when(self.live.enabled, |h| {
                h.child(
                    row()
                        .w(px(100.))
                        .child(self.button(cx, "停止 Esc", Cmd::Stop)),
                )
            });
        let footer = row()
            .px_5()
            .h(px(39.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(RULE))
            .bg(rgb(WHITE))
            .gap_4()
            .child(badge(
                if self.live.enabled {
                    self.live.status()
                } else if m.paused {
                    "已暂停"
                } else if m.busy() {
                    "移动中"
                } else {
                    "就绪"
                },
                if self.live.fault { RED } else { TEAL },
            ))
            .child(badge(
                if self.live.enabled {
                    self.live.pen_label()
                } else if m.down {
                    "落笔"
                } else {
                    "抬笔"
                },
                0xf27a35,
            ))
            .child(
                label(self.message.clone()).text_color(rgb(if self.live.fault {
                    RED
                } else {
                    DARK
                })),
            )
            .child(div().flex_1())
            .child(label(if self.reading.is_some() {
                "正在读取 COM5"
            } else if self.live.enabled {
                "RS-485 + TTL"
            } else {
                "仿真预览"
            }));
        self.speed_root(cx)
            .bg(rgb(0xeaf0f5))
            .text_color(rgb(DARK))
            .font_family("Microsoft YaHei UI")
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                use Cmd::*;
                let c = match e.keystroke.key.as_str() {
                    "escape" => Stop,
                    "space" => Pause,
                    "left" => Jog(-1., 0.),
                    "right" => Jog(1., 0.),
                    "up" => Jog(0., -1.),
                    "down" => Jog(0., 1.),
                    _ => return,
                };
                if !e.is_held {
                    this.act(c);
                    cx.notify()
                }
            }))
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .gap_4()
                    .p_4()
                    .child(self.workspace(cx))
                    .child(if self.diagnostic {
                        self.diagnostics(cx)
                    } else {
                        self.controls(cx)
                    }),
            )
            .child(footer)
    }
}
fn main() {
    Application::new().run(|cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1160.), px(780.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(860.), px(560.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("DualDrive Writer".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    focus.focus(window);
                    let weak: WeakEntity<Writer> = cx.weak_entity();
                    window.on_window_should_close(cx, move |_, cx| {
                        let _ = weak.update(cx, |this, _| {
                            this.live.close(false);
                            this.live = Default::default();
                            this.bench = Default::default();
                        });
                        true
                    });
                    let speeds = speed::Speeds::load();
                    Writer {
                        studio: workspace::Studio::new(cx),
                        motion: live::initial_motion(speeds.prefs.live),
                        speeds,
                        hardware: false,
                        live: Default::default(),
                        next_view: None,
                        bench: Default::default(),
                        focus,
                        last: Instant::now(),
                        view: Default::default(),
                        diagnostic: false,
                        reading: None,
                        result: None,
                        replaying: false,
                        paper: true,
                        message: "滚轮缩放 · 选择工具拖动空白处平移 · 仅输出当前页，连接时双轴姿态作为纸面中心。"
                            .into(),
                    }
                })
            },
        )
        .unwrap();
        cx.activate(true)
    });
}
