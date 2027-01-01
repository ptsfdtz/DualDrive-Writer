//! The document displayed, exported and submitted always has the same stroke order.
mod actions;
mod controls;
mod drawing;
use crate::design::{Change, Layer, Project, Pt, Tool, distance2};
use crate::{
    Cmd, DARK, FAINT, MINT, RED, RULE, TEAL, WHITE, Writer, badge, card, col, editor::Editor,
    label, row, rule, scene, title,
};
use dualdrive_writer::handwriting::{TextLayout, Typeface};
use dualdrive_writer::{
    handwriting::{Document, Style},
    motion::{CENTER, P, Rates},
    servo::PenProfile,
};
use gpui::{prelude::*, *};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

const AMBER: u32 = 0xc57423;
const PAPER: u32 = 0xe9eef3;
const SAMPLE_LEN: usize = 100;

fn sample() -> String {
    Document::sample()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{feff}')
        .take(SAMPLE_LEN)
        .collect()
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Panel {
    #[default]
    Text,
    Layout,
    Art,
    Layers,
}
#[derive(Clone)]
struct Gesture {
    tool: Tool,
    samples: Vec<Pt>,
    moving: Option<usize>,
}

struct Paths {
    bounds: Bounds<Pixels>,
    full: bool,
    show_travel: bool,
    origin: Point<Pixels>,
    scale: f32,
    ink: Vec<Path<Pixels>>,
    travel: Vec<Path<Pixels>>,
}

pub struct Studio {
    pub active: bool,
    pub submitted: bool,
    editor: Entity<Editor>,
    project: Project,
    history: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    panel: Panel,
    selected: Option<usize>,
    instrument: Tool,
    drag: Option<Gesture>,
    grid: bool,
    snap: bool,
    threshold: u8,
    hatch: bool,
    last_image: Option<(String, std::sync::Arc<[u8]>, usize)>,
    loading: bool,
    sheets: Rc<Vec<(String, String)>>,
    sheet: usize,
    page_count: usize,
    zoom: f32,
    pan: Pt,
    pan_drag: Option<(Point<Pixels>, Pt)>,
    document: Option<std::sync::Arc<Document>>,
    pending_estimate: Option<(Rates, PenProfile)>,
    generation: u64,
    problem: Option<String>,
    time: Option<(Rates, PenProfile, f64)>,
    full: bool,
    show_travel: bool,
    paths: Rc<RefCell<Option<Paths>>>,
}

struct Snapshot {
    project: Project,
    sheets: Rc<Vec<(String, String)>>,
    sheet: usize,
}
impl Studio {
    pub fn new(cx: &mut Context<Writer>) -> Self {
        let content = sample();
        let editor = cx.new(|cx| Editor::new(content.clone(), cx));
        cx.observe(&editor, |writer, editor, cx| {
            let text = &editor.read(cx).text;
            if !writer.live.busy() && writer.studio.project.text != *text {
                writer.studio.checkpoint();
                writer.studio.project.text = text.clone();
                writer.studio.project.text_visible = true;
                writer.studio.plan(cx);
            }
        })
        .detach();
        let mut studio = Self {
            active: true,
            submitted: false,
            editor,
            project: Project {
                text: content,
                ..Default::default()
            },
            history: vec![],
            redo: vec![],
            panel: Panel::Text,
            selected: None,
            instrument: Tool::Select,
            drag: None,
            grid: true,
            snap: false,
            threshold: 150,
            hatch: false,
            last_image: None,
            loading: false,
            sheet: 0,
            sheets: Rc::default(),
            page_count: 1,
            zoom: 1.,
            pan: [0., 0.],
            pan_drag: None,
            document: None,
            pending_estimate: None,
            generation: 0,
            problem: None,
            time: None,
            full: false,
            show_travel: false,
            paths: Default::default(),
        };
        studio.plan(cx);
        studio
    }
    fn checkpoint(&mut self) {
        if self.history.len() >= 25 {
            self.history.remove(0);
        }
        self.history.push(Snapshot {
            project: self.project.clone(),
            sheets: self.sheets.clone(),
            sheet: self.sheet,
        });
        self.redo.clear();
    }
    fn plan(&mut self, cx: &mut Context<Writer>) {
        self.page_count = self.project.pages().len();
        self.project.page = self.project.page.min(self.page_count - 1);
        self.drag = None;
        self.pan_drag = None;
        self.submitted = false;
        self.time = None;
        self.pending_estimate = None;
        self.problem = None;
        self.document = None;
        self.paths = Default::default();
        self.generation += 1;
        let generation = self.generation;
        let project = self.project.clone();
        cx.spawn(async move |this, cx| {
            // Debounce IME composition and discard results from earlier edits.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(85))
                .await;
            if this
                .read_with(cx, |writer, _| writer.studio.generation)
                .ok()
                != Some(generation)
            {
                return;
            }
            let doc = cx
                .background_executor()
                .spawn(async move { project.document() })
                .await;
            let _ = this.update(cx, |writer, cx| {
                let studio = &mut writer.studio;
                if studio.generation != generation {
                    return;
                }
                match doc {
                    Ok(doc) => studio.document = Some(std::sync::Arc::new(doc)),
                    Err(e) => studio.problem = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn estimate(
        &mut self,
        rates: Rates,
        profile: PenProfile,
        cx: &mut Context<Writer>,
    ) -> Option<f64> {
        let doc = self.document.as_ref()?;
        if let Some((r, p, t)) = self.time
            && r == rates
            && p == profile
        {
            return Some(t);
        }
        if self.pending_estimate != Some((rates, profile)) {
            self.pending_estimate = Some((rates, profile));
            let doc = doc.clone();
            let generation = self.generation;
            cx.spawn(async move |this, cx| {
                // Collapse rapid speed slider events and never block the GPUI render thread.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(40))
                    .await;
                if this
                    .read_with(cx, |t, _| {
                        t.studio.generation == generation
                            && t.studio.pending_estimate == Some((rates, profile))
                    })
                    .ok()
                    != Some(true)
                {
                    return;
                }
                let total = cx
                    .background_executor()
                    .spawn(async move { doc.estimate_seconds(rates, profile) })
                    .await;
                let _ = this.update(cx, |t, cx| {
                    let s = &mut t.studio;
                    if s.generation == generation && s.pending_estimate == Some((rates, profile)) {
                        s.pending_estimate = None;
                        s.time = Some((rates, profile, total));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        None
    }
}

fn time_label(t: f64) -> String {
    let sec = t.ceil() as usize;
    format!("{:02}:{:02}", sec / 60, sec % 60)
}

fn tool(
    cx: &mut Context<Writer>,
    text: &'static str,
    selected: bool,
    enabled: bool,
    action: impl Fn(&mut Writer, &mut Window, &mut Context<Writer>) + 'static,
) -> Stateful<Div> {
    row()
        .id(text)
        .justify_center()
        .h(px(30.))
        .px_2()
        .rounded(px(6.))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .bg(rgb(if selected { MINT } else { 0xf2f5f8 }))
        .text_color(rgb(if !enabled {
            0x9eacb9
        } else if selected {
            TEAL
        } else {
            DARK
        }))
        .child(text)
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|b| b.bg(rgb(0xd7eceb)).text_color(rgb(0x075d5a)))
                .on_click(cx.listener(move |this, _, w, cx| {
                    action(this, w, cx);
                    cx.notify();
                }))
        })
}

impl Writer {
    fn replace_content(&mut self, text: String, cx: &mut Context<Self>) {
        if self.live.busy() {
            return;
        }
        self.studio
            .editor
            .update(cx, |ed, cx| ed.set_text(text, cx));
    }
    fn export_svg(&self, cx: &mut Context<Self>) {
        let Some(doc) = self.studio.document.clone() else {
            return;
        };
        let dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default();
        let picker = cx.prompt_for_new_path(&dir, Some("书写轨迹.svg"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = picker.await else {
                return;
            };
            // Don't overwrite a different file when a suffix was omitted.
            let result = if path.extension().is_none() {
                path.set_extension("svg");
                use std::io::Write;
                std::fs::File::create_new(&path).and_then(|mut f| f.write_all(doc.svg().as_bytes()))
            } else if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("svg"))
            {
                std::fs::write(&path, doc.svg())
            } else {
                Err(std::io::Error::other("请使用 .svg 扩展名"))
            };
            let _ = this.update(cx, |writer, cx| {
                writer.message = match result {
                    Ok(()) => format!("已导出 {}", path.display()),
                    Err(e) => format!("导出失败 · {e}"),
                };
                cx.notify();
            });
        })
        .detach();
    }
    fn start_document(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.studio.document.as_ref() else {
            return;
        };
        if self.live.busy()
            || self.studio.loading
            || self.studio.drag.is_some()
            || self.studio.editor.read(cx).text != self.studio.project.text
        {
            return;
        }
        self.focus.focus(w);
        self.message =
            self.live
                .submit_document(doc, self.motion.rates, self.speeds.prefs.pen_profile);
        self.studio.submitted = self.live.pending;
        if self.live.pending {
            self.motion.ink.clear();
        }
    }
    fn job_controls(&self, cx: &mut Context<Self>, ready: bool) -> Div {
        let live = &self.live;
        let busy = live.busy();
        let active = live.pending;
        let ratio = if self.studio.submitted {
            live.progress
        } else {
            0.
        };
        let enabled = ready && !busy && !self.studio.loading && self.studio.drag.is_none();
        let caption = match (
            live.connected(),
            self.studio.project.art.iter().any(|l| l.visible),
        ) {
            (true, true) => "开始绘制",
            (false, true) => "连接并绘制",
            (true, false) => "开始书写",
            (false, false) => "连接并书写",
        };
        let caption = if self.studio.page_count > 1 {
            if live.connected() {
                "绘写当前页"
            } else {
                "连接并绘写本页"
            }
        } else {
            caption
        };
        let action = if active {
            self.button(
                cx,
                if self.motion.paused {
                    "继续任务"
                } else {
                    "暂停任务"
                },
                Cmd::Pause,
            )
        } else {
            tool(
                cx,
                if busy { "请稍候" } else { caption },
                false,
                enabled,
                Self::start_document,
            )
            .flex_1()
            .bg(rgb(if enabled { TEAL } else { 0xa5b6c4 }))
            .text_color(rgb(WHITE))
        };
        col()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(RULE))
            .p_4()
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(title(if active {
                        "绘写进度"
                    } else if ratio >= 1. {
                        "绘写完成"
                    } else if self.studio.submitted && !busy && !live.connected() {
                        if live.fault {
                            "任务中断"
                        } else {
                            "已停止"
                        }
                    } else {
                        "任务进度"
                    }))
                    .child(label(format!("{}%", (ratio * 100.) as u32))),
            )
            .child(
                div()
                    .rounded_full()
                    .h(px(5.))
                    .w_full()
                    .bg(rgb(0xe8eef3))
                    .overflow_hidden()
                    .child(div().h_full().w(relative(ratio)).bg(rgb(TEAL))),
            )
            .child(
                row()
                    .gap_2()
                    .child(
                        action
                            .h(px(42.))
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        row()
                            .w(px(104.))
                            .child(self.button(cx, "停止 Esc", Cmd::Stop).h(px(42.))),
                    ),
            )
    }
    pub fn studio_view(&mut self, cx: &mut Context<Self>) -> Div {
        let connected = self.live.connected();
        let indicator = if self.live.fault {
            RED
        } else if connected {
            TEAL
        } else {
            FAINT
        };
        let eta = self
            .studio
            .estimate(self.motion.rates, self.speeds.prefs.pen_profile, cx);
        let ready = eta.is_some_and(f64::is_finite);
        let head = row()
            .flex_shrink_0()
            .h(px(56.))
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
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .child("DualDrive Writer"),
            )
            .child(label("图文工作台").text_color(rgb(TEAL)))
            .child(div().flex_1())
            .child(badge(self.live.status(), indicator))
            .child(row().w(px(118.)).child(self.button(
                cx,
                if connected {
                    "断开 COM5"
                } else {
                    "连接 COM5"
                },
                Cmd::Connect,
            )))
            .child(
                row()
                    .w(px(94.))
                    .child(self.button(cx, "手动控制", Cmd::Studio)),
            )
            .child(
                row()
                    .w(px(94.))
                    .child(self.button(cx, "电机调试", Cmd::Hardware)),
            );
        let foot = row()
            .flex_shrink_0()
            .min_h(px(38.))
            .px_5()
            .py_1()
            .gap_3()
            .bg(rgb(WHITE))
            .border_t_1()
            .border_color(rgb(RULE))
            .child(badge(self.live.pen_label(), AMBER))
            .child(
                label(self.message.clone())
                    .flex_1()
                    .text_color(rgb(if self.live.fault { RED } else { DARK })),
            );
        self.speed_root(cx)
            .bg(rgb(0xf0f4f7))
            .text_color(rgb(DARK))
            .font_family("Microsoft YaHei UI")
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|t, e: &KeyDownEvent, _, cx| {
                if e.is_held {
                    return;
                }
                if !t.live.busy() && e.keystroke.modifiers.control {
                    match e.keystroke.key.as_str() {
                        "z" => t.history_step(e.keystroke.modifiers.shift, cx),
                        "y" => t.history_step(true, cx),
                        "s" => t.save_project(cx),
                        "o" => t.open_file(true, cx),
                        _ => return,
                    }
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                match e.keystroke.key.as_str() {
                    "escape" if t.studio.drag.is_some() || t.studio.pan_drag.is_some() => {
                        t.studio.drag = None;
                        t.studio.pan_drag = None;
                    }
                    "escape" => t.act(Cmd::Stop),
                    "space" if t.live.pending => t.act(Cmd::Pause),
                    _ => return,
                }
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|t, e: &MouseMoveEvent, _, cx| {
                if t.studio.drag.is_some() || t.studio.pan_drag.is_some() {
                    if e.dragging() {
                        t.draw_motion(e.position, cx);
                    } else {
                        t.studio.drag = None;
                        t.studio.pan_drag = None;
                        cx.notify();
                    }
                }
            }))
            .capture_any_mouse_up(cx.listener(|t, e: &MouseUpEvent, _, cx| {
                if e.button == MouseButton::Left
                    && (t.studio.drag.is_some() || t.studio.pan_drag.is_some())
                {
                    t.draw_end(e.position, cx);
                }
            }))
            .child(head)
            .child(self.file_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .gap_3()
                    .p_3()
                    .child(self.proof(cx, eta))
                    .child(self.settings(cx, ready)),
            )
            .child(foot)
    }
}

fn statistic(title: &'static str, number: String, color: u32) -> Div {
    col().gap_1().child(label(title)).child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(17.))
            .text_color(rgb(color))
            .child(number),
    )
}
impl Writer {
    fn proof(&self, cx: &mut Context<Self>, eta: Option<f64>) -> Div {
        let s = &self.studio;
        let doc = s.document.clone();
        let show_travel = s.show_travel;
        let full = s.full;
        let header = row()
            .px_3()
            .h(px(44.))
            .flex_shrink_0()
            .gap_1()
            .child(title("画布"))
            .child(div().flex_1())
            .child(tool(cx, "整页", full, true, |t, _, _| {
                t.studio.reset_view(true)
            }))
            .child(tool(cx, "内容", !full, true, |t, _, _| {
                t.studio.reset_view(false)
            }))
            .child(tool(cx, "辅助线", s.grid, true, |t, _, _| {
                t.studio.grid = !t.studio.grid
            }))
            .child(
                tool(cx, "空移线", show_travel, true, |t, _, _| {
                    t.studio.show_travel = !t.studio.show_travel
                })
                .when(show_travel, |b| b.text_color(rgb(AMBER)).bg(rgb(0xffefda))),
            )
            .child(tool(
                cx,
                "导出 SVG",
                false,
                doc.is_some() && !s.loading,
                |t, _, cx| t.export_svg(cx),
            ));
        let stats = row()
            .flex_shrink_0()
            .px_4()
            .h(px(62.))
            .justify_between()
            .when_some(doc.as_ref(), |r, d| {
                r.child(statistic("字数", d.chars.to_string(), DARK))
                    .child(statistic("笔段", d.strokes.len().to_string(), DARK))
                    .child(statistic(
                        "绘写",
                        format!("{:.2} m", d.writing_mm / 1000.),
                        DARK,
                    ))
                    .child(statistic(
                        "空移",
                        format!("{:.2} m", d.travel_mm / 1000.),
                        AMBER,
                    ))
                    .child(statistic(
                        "预计用时",
                        eta.filter(|x| x.is_finite())
                            .map_or_else(|| "—".into(), time_label),
                        TEAL,
                    ))
            })
            .when(doc.is_none(), |r| {
                let pending = s.problem.is_none();
                let msg = match s.problem.as_deref() {
                    Some("没有可绘制的轨迹") => "画布为空，输入文字、导入图形或拖动画笔",
                    Some(e) => e,
                    None => "正在生成笔迹…",
                };
                r.child(label(msg.to_owned()).text_color(rgb(
                    if pending || msg.starts_with("画布") {
                        FAINT
                    } else {
                        RED
                    },
                )))
            });
        let cache = s.paths.clone();
        let ink = if s.submitted {
            self.motion.ink.clone()
        } else {
            vec![]
        };
        let pen = (s.submitted && self.live.pending && self.live.state.is_some())
            .then_some(self.motion.pen);
        let (grid, layout) = (s.grid, s.project.layout);
        let (zoom, pan) = (s.zoom, s.pan);
        let gesture = s.drag.clone();
        let editing = !self.live.busy() && !s.loading;
        let active = s
            .selected
            .and_then(|i| s.project.art.get(i))
            .filter(|l| editing && l.visible && !s.submitted);
        let selected = active.map(Layer::extent);
        let moving = gesture
            .as_ref()
            .and_then(|g| g.moving)
            .and_then(|i| s.project.art.get(i))
            .cloned();
        let detail = if s.loading {
            "正在导入…".to_owned()
        } else if let Some(g) = &s.drag {
            let [x, y] = *g.samples.last().unwrap();
            format!("X {x:.1}    Y {y:.1} mm")
        } else if let Some([l, t, r, b]) = selected {
            format!("{:.1} × {:.1} mm", r - l, b - t)
        } else {
            format!(
                "{} 个可见图层",
                s.project.art.iter().filter(|l| l.visible).count()
                    + usize::from(s.project.text_visible && !s.project.text.trim().is_empty())
            )
        };
        let surface = canvas(
            |_, _, _| (),
            move |bounds, _, win, _| {
                if bounds.size.width <= px(48.) || bounds.size.height <= px(48.) {
                    return;
                }
                let mut paths = cache.borrow_mut();
                if !paths.as_ref().is_some_and(|v| {
                    v.bounds == bounds && v.full == full && v.show_travel == show_travel
                }) {
                    let blank = Document {
                        chars: 0,
                        original: 0,
                        strokes: vec![],
                        travel_mm: 0.,
                        writing_mm: 0.,
                    };
                    *paths = Some(Paths::build(
                        doc.as_deref().unwrap_or(&blank),
                        bounds,
                        full,
                        show_travel,
                        zoom,
                        pan,
                    ));
                }
                let p = paths.as_ref().unwrap();
                p.paint(win, &ink, pen, grid, layout);
                p.paint_handles(win, selected, gesture.as_ref(), moving.as_ref());
            },
        )
        .size_full();
        let area = col()
            .id("art-paper")
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .bg(rgb(PAPER))
            .on_scroll_wheel(cx.listener(|t, e: &ScrollWheelEvent, _, cx| {
                let dy = f32::from(e.delta.pixel_delta(px(20.)).y);
                if dy.abs() > 0.01 {
                    t.studio
                        .magnify((dy * 0.008).clamp(-0.4, 0.4).exp(), Some(e.position));
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .when(editing, |a| {
                a.when(s.instrument != Tool::Select, |b| {
                    b.cursor(CursorStyle::Crosshair)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|t, e: &MouseDownEvent, w, cx| t.draw_begin(e.position, w, cx)),
                )
            })
            .child(surface);
        card()
            .min_w(px(0.))
            .flex_1()
            .child(header)
            .child(self.drawing_bar(cx))
            .child(area)
            .child(
                row()
                    .h(px(30.))
                    .flex_shrink_0()
                    .px_4()
                    .justify_between()
                    .child(label("A4"))
                    .child(self.page_bar(cx))
                    .child(self.zoom_bar(cx))
                    .child(if eta.is_some_and(|s| !s.is_finite()) {
                        label("轨迹不可执行，请检查参数").text_color(rgb(RED))
                    } else {
                        label(detail)
                    }),
            )
            .child(rule())
            .child(stats)
    }
}

fn portrait(p: P) -> (f32, f32) {
    (p.1, 297. - p.0)
}

impl Paths {
    fn build(
        doc: &Document,
        bounds: Bounds<Pixels>,
        full: bool,
        show_travel: bool,
        zoom: f32,
        pan: Pt,
    ) -> Self {
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        let (x, y, w, h) = if full || doc.strokes.is_empty() {
            (0., 0., 210., 297.)
        } else {
            let (mut left, mut top, mut right, mut bottom) = (210_f32, 297_f32, 0_f32, 0_f32);
            for &p in doc.strokes.iter().flatten() {
                let (x, y) = portrait(p);
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = bottom.max(y);
            }
            let w = (right - left + 24.).clamp(45., 210.);
            let h = (bottom - top + 25.).clamp(32., 297.);
            (
                ((left + right - w) * 0.5).clamp(0., 210. - w),
                ((top + bottom - h) * 0.5).clamp(0., 297. - h),
                w,
                h,
            )
        };
        let scale = zoom * ((width - 44.) / w).min((height - 40.) / h);
        let origin = bounds.origin
            + point(
                px((width - w * scale) / 2. - x * scale + pan[0]),
                px((height - h * scale) / 2. - y * scale + pan[1]),
            );
        let mut ret = Self {
            bounds,
            full,
            show_travel,
            origin,
            scale,
            ink: vec![],
            travel: vec![],
        };
        let mut last = CENTER;
        for group in doc.strokes.chunks(150) {
            let mut ink = PathBuilder::stroke(px((scale * 0.32).max(0.74)));
            let mut travel = PathBuilder::stroke(px((scale * 0.13).clamp(0.7, 1.4)));
            for stroke in group {
                if show_travel {
                    travel.move_to(ret.map(last));
                    travel.line_to(ret.map(stroke[0]));
                }
                ink.move_to(ret.map(stroke[0]));
                for &p in &stroke[1..] {
                    ink.line_to(ret.map(p));
                }
                last = *stroke.last().unwrap();
            }
            if show_travel && let Ok(path) = travel.build() {
                ret.travel.push(path);
            }
            if let Ok(path) = ink.build() {
                ret.ink.push(path);
            }
        }
        if show_travel {
            let mut travel = PathBuilder::stroke(px(0.7));
            travel.move_to(ret.map(last));
            travel.line_to(ret.map(CENTER));
            if let Ok(path) = travel.build() {
                ret.travel.push(path);
            }
        }
        ret
    }
    fn map(&self, p: P) -> Point<Pixels> {
        let (x, y) = portrait(p);
        self.origin + point(px(self.scale * x), px(self.scale * y))
    }
    fn paint(
        &self,
        win: &mut Window,
        done: &[(P, P)],
        pen: Option<P>,
        grid: bool,
        layout: TextLayout,
    ) {
        let sc = self.scale;
        let at = |x: f32, y: f32| self.origin + point(px(x * sc), px(y * sc));
        scene::rect(
            win,
            self.origin + point(px(2.), px(3.)),
            210. * sc,
            297. * sc,
            1.,
            0xd6dee5,
        );
        scene::rect(win, self.origin, 210. * sc, 297. * sc, 1., WHITE);
        // Print-area guides stay off the exported drawing and the machine path.
        if grid {
            let (_, rows) = layout.capacity();
            for i in 0..=rows {
                scene::rect(
                    win,
                    at(
                        layout.left,
                        layout.top + i as f32 * (layout.size + layout.leading),
                    ),
                    (210. - 2. * layout.left) * sc,
                    0.75,
                    0.,
                    0xe5edf2,
                );
            }
            for x in [layout.left, 210. - layout.left] {
                scene::rect(
                    win,
                    at(x, layout.top),
                    0.8,
                    (297. - 2. * layout.top) * sc,
                    0.,
                    0xe0eaee,
                );
            }
        }
        for p in &self.travel {
            win.paint_path(p.clone(), rgb(0xe8aa68));
        }
        for p in &self.ink {
            win.paint_path(
                p.clone(),
                rgb(if done.is_empty() { DARK } else { 0xabbac8 }),
            );
        }
        for chunk in done.chunks(1200) {
            let mut path = PathBuilder::stroke(px((0.32 * sc).max(1.)));
            for &(a, b) in chunk {
                path.move_to(self.map(a));
                path.line_to(self.map(b));
            }
            if let Ok(path) = path.build() {
                win.paint_path(path, rgb(TEAL));
            }
        }
        if let Some(p) = pen {
            scene::dot(win, self.map(p), 5., WHITE);
            scene::dot(win, self.map(p), 3.6, AMBER);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Bounds, CENTER, Document, P, Paths, SAMPLE_LEN, Style, point, portrait, px, sample, size,
        time_label,
    };
    #[test]
    fn preview_maps_the_landscape_table_to_a_portrait_page() {
        assert_eq!(portrait(CENTER), (105., 148.5));
        assert_eq!(portrait(P(297., 0.)), (0., 0.));
        assert_eq!(portrait(P(0., 210.)), (210., 297.));
    }
    #[test]
    fn starter_text_and_zoom_are_valid() {
        let text = sample();
        assert!(text.chars().count() <= SAMPLE_LEN);
        let doc = Document::new(&text, Style::Fast).unwrap();
        let b = Bounds::new(point(px(10.), px(15.)), size(px(520.), px(420.)));
        for full in [false, true] {
            let paths = Paths::build(&doc, b, full, true, 1., [0., 0.]);
            assert!(!paths.ink.is_empty());
            assert!(!paths.travel.is_empty());
            assert!(
                doc.strokes
                    .iter()
                    .flatten()
                    .all(|&p| b.contains(&paths.map(p)))
            );
        }
        assert_eq!(time_label(59.9), "01:00");
    }
}
