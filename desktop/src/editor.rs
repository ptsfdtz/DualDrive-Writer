//! UTF-8 buffer with GPUI's UTF-16 composition and selection API.
use crate::{DARK, TEAL};
use gpui::{prelude::*, *};
use std::ops::Range;

const ROW: f32 = 21.;
const HEIGHT: f32 = 4. * ROW;

pub struct Editor {
    focus: FocusHandle,
    pub text: String,
    anchor: usize,
    cursor: usize,
    marked: Option<Range<usize>>,
    lines: Vec<(Range<usize>, ShapedLine)>,
    origin: Point<Pixels>,
    scroll: ScrollHandle,
    selecting: bool,
    follow: bool,
}

fn from16(s: &str, n: usize) -> usize {
    let mut count = 0;
    for (i, c) in s.char_indices() {
        if count >= n {
            return i;
        }
        count += c.len_utf16();
    }
    s.len()
}
impl Editor {
    pub fn new(text: String, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text,
            anchor: 0,
            cursor: 0,
            marked: None,
            lines: Vec::new(),
            origin: point(px(0.), px(0.)),
            scroll: ScrollHandle::new(),
            selecting: false,
            follow: false,
        }
    }
    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.marked = None;
        self.cursor = 0;
        self.anchor = 0;
        self.follow = true;
        cx.notify()
    }
    fn to16(&self, n: usize) -> usize {
        self.text[..n].encode_utf16().count()
    }
    fn utf8(&self, r: Range<usize>) -> Range<usize> {
        from16(&self.text, r.start)..from16(&self.text, r.end)
    }
    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }
    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        cx: &mut Context<Self>,
    ) -> usize {
        let r = range
            .map(|r| self.utf8(r))
            .or(self.marked.take())
            .unwrap_or_else(|| self.selection());
        let start = r.start;
        self.text.replace_range(r, text);
        self.cursor = start + text.len();
        self.anchor = self.cursor;
        self.follow = true;
        cx.notify();
        start
    }
    fn pos(&self, i: usize) -> Point<Pixels> {
        let row = self
            .lines
            .partition_point(|(r, _)| r.start <= i)
            .saturating_sub(1);
        let Some((r, line)) = self.lines.get(row) else {
            return self.origin;
        };
        self.origin
            + point(
                line.x_for_index(i.clamp(r.start, r.end) - r.start),
                px(row as f32 * ROW),
            )
    }
    fn index(&self, p: Point<Pixels>) -> usize {
        let row = (f32::from(p.y - self.origin.y) / ROW).floor().max(0.) as usize;
        let Some((r, line)) = self.lines.get(row) else {
            return self.text.len();
        };
        (r.start + line.closest_index_for_x(p.x - self.origin.x)).min(r.end)
    }
    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let k = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        let cursor = self.cursor;
        let prev = self.text[..cursor]
            .char_indices()
            .next_back()
            .map_or(0, |p| p.0);
        let next = self.text[cursor..]
            .chars()
            .next()
            .map_or(cursor, |c| cursor + c.len_utf8());
        let r = self.selection();
        match (m.control, k) {
            (true, "a") => {
                self.anchor = 0;
                self.cursor = self.text.len();
            }
            (true, "v") => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.replace(None, &t.replace("\r\n", "\n").replace('\r', "\n"), cx);
                }
            }
            (true, "x" | "c") => {
                if !r.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.text[r].to_string()));
                    if k == "x" {
                        self.replace(None, "", cx);
                    }
                }
            }
            (false, "backspace" | "delete") => {
                if r.is_empty() {
                    self.anchor = if k == "backspace" { prev } else { next };
                }
                self.replace(None, "", cx);
            }
            (false, "enter") => {
                self.replace(None, "\n", cx);
            }
            (_, "left" | "right" | "home" | "end" | "up" | "down") => {
                let at = self.pos(cursor);
                self.cursor = match k {
                    "home" => 0,
                    "end" => self.text.len(),
                    "up" | "down" => self.index(
                        at + point(px(0.), px(if k == "up" { -ROW + 1. } else { ROW + 1. })),
                    ),
                    "left" if !r.is_empty() && !m.shift => r.start,
                    "right" if !r.is_empty() && !m.shift => r.end,
                    "left" => prev,
                    _ => next,
                };
                if !m.shift {
                    self.anchor = self.cursor;
                }
            }
            _ => return,
        }
        self.follow = true;
        cx.stop_propagation();
        w.prevent_default();
        cx.notify();
    }
}
impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.utf8(r);
        *actual = Some(self.to16(r.start)..self.to16(r.end));
        Some(self.text[r].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let r = self.selection();
        Some(UTF16Selection {
            range: self.to16(r.start)..self.to16(r.end),
            reversed: self.cursor < self.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|r| self.to16(r.start)..self.to16(r.end))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(r, text, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        sel: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.replace(r, text, cx);
        self.marked = (!text.is_empty()).then_some(i..i + text.len());
        if let Some(sel) = sel {
            self.anchor = i + from16(text, sel.start);
            self.cursor = i + from16(text, sel.end);
        }
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let i = self.utf8(r).start;
        Some(Bounds::new(self.pos(i), size(px(1.), px(ROW))))
    }
    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.to16(self.index(pt)))
    }
}
impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for Editor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font = font("Microsoft YaHei UI");
        let mut lines = Vec::new();
        let mut start = 0;
        let shape = |s: &str| {
            w.text_system().shape_line(
                s.to_owned().into(),
                px(14.),
                &[TextRun {
                    len: s.len(),
                    font: font.clone(),
                    color: rgb(DARK).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
        };
        for part in self.text.split('\n') {
            let mut left = part;
            loop {
                let end = left.char_indices().nth(42).map_or(left.len(), |p| p.0);
                let mut line = shape(&left[..end]);
                let n = if line.width > px(270.) {
                    let n = line.index_for_x(px(270.)).unwrap_or(end);
                    let n = if n == 0 {
                        left.chars().next().unwrap().len_utf8()
                    } else {
                        n
                    };
                    line = shape(&left[..n]);
                    n
                } else {
                    end
                };
                lines.push((start..start + n, line));
                start += n;
                left = &left[n..];
                if left.is_empty() {
                    break;
                }
            }
            start += 1;
        }
        self.lines = lines;
        let height = self.lines.len() as f32 * ROW;
        let focus = self.focus.clone();
        let entity = cx.entity();
        let selected = self.selection();
        if self.follow {
            let y = f32::from(self.pos(self.cursor).y - self.origin.y);
            let mut offset = self.scroll.offset();
            let old = offset.y;
            offset.y = px(f32::from(old).clamp(-y, (HEIGHT - ROW - y).min(0.)));
            self.scroll.set_offset(offset);
            self.follow = false;
        }
        let content = canvas(
            |_, _, _| (),
            move |b, _, w, cx| {
                w.handle_input(&focus, ElementInputHandler::new(b, entity.clone()), cx);
                entity.update(cx, |ed, cx| {
                    ed.origin = b.origin;
                    for (row, (range, line)) in ed.lines.iter().enumerate() {
                        let origin = b.origin + point(px(0.), px(ROW * row as f32));
                        if focus.is_focused(w)
                            && selected.end > range.start
                            && selected.start < range.end
                        {
                            let x0 = line.x_for_index(selected.start.saturating_sub(range.start));
                            let x1 = line.x_for_index(selected.end.min(range.end) - range.start);
                            w.paint_quad(fill(
                                Bounds::new(origin + point(x0, px(0.)), size(x1 - x0, px(ROW))),
                                rgb(0xbfe9e5),
                            ));
                        }
                        let _ = line.paint(origin, px(ROW), w, cx);
                    }
                    if selected.is_empty() && focus.is_focused(w) {
                        w.paint_quad(fill(
                            Bounds::new(ed.pos(ed.cursor), size(px(1.6), px(ROW))),
                            rgb(TEAL),
                        ));
                    }
                });
            },
        )
        .w_full()
        .h(px(height.max(HEIGHT)))
        .flex_shrink_0();
        div()
            .id("document-editor")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .cursor_text()
            .w_full()
            .h(px(HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ed, e: &MouseDownEvent, w, cx| {
                    ed.focus.focus(w);
                    ed.cursor = ed.index(e.position);
                    if !e.modifiers.shift {
                        ed.anchor = ed.cursor;
                    }
                    ed.selecting = true;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|ed, e: &MouseMoveEvent, _, cx| {
                if ed.selecting && e.dragging() {
                    ed.cursor = ed.index(e.position);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|ed, _, _, _| ed.selecting = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|ed, _, _, _| ed.selecting = false),
            )
            .child(content)
    }
}
#[cfg(test)]
mod tests {
    use super::from16;
    #[test]
    fn ime_offsets_are_utf16() {
        let s = "A字🙂Z";
        assert_eq!(from16(s, 2), 4);
        assert_eq!(from16(s, 4), 8);
        assert_eq!(from16(s, 80), s.len());
    }
}
