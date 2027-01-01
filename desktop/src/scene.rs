use crate::motion::{BASES, Motion, P};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

pub const LEFT: u32 = 0x334967;
pub const RIGHT: u32 = 0x087f80;
const PEN: u32 = 0xf27a35;
#[derive(Clone, Copy, Default)]
pub struct View {
    x: f32,
    y: f32,
    s: f32,
}
impl View {
    fn fit(b: Bounds<Pixels>, paper_only: bool, field: f32) -> Self {
        let w = f32::from(b.size.width);
        let h = f32::from(b.size.height);
        let (width, height, mid) = if paper_only {
            (355. * field, 252. * field, 105.)
        } else {
            (550., 530., -28.)
        };
        let s = (w / width).min(h / height);
        Self {
            x: f32::from(b.origin.x) + w / 2. - 148.5 * s,
            y: f32::from(b.origin.y) + h / 2. - mid * s,
            s,
        }
    }
    fn screen(self, p: P) -> Point<Pixels> {
        point(px(self.x + self.s * p.0), px(self.y + self.s * p.1))
    }
    pub fn paper(self, p: Point<Pixels>) -> P {
        P(
            (f32::from(p.x) - self.x) / self.s,
            (f32::from(p.y) - self.y) / self.s,
        )
    }
}

pub(crate) fn rect(win: &mut Window, p: Point<Pixels>, w: f32, h: f32, r: f32, c: u32) {
    win.paint_quad(quad(
        Bounds::new(p, size(px(w), px(h))),
        px(r),
        rgb(c),
        px(0.),
        rgb(c),
        BorderStyle::default(),
    ));
}
pub(crate) fn dot(win: &mut Window, p: Point<Pixels>, r: f32, c: u32) {
    rect(win, p - point(px(r), px(r)), 2. * r, 2. * r, r, c)
}
fn line(win: &mut Window, a: Point<Pixels>, b: Point<Pixels>, width: f32, c: u32) {
    if a == b {
        return;
    }
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(a);
    path.line_to(b);
    if let Ok(path) = path.build() {
        win.paint_path(path, rgb(c))
    }
}
fn bar(win: &mut Window, a: Point<Pixels>, b: Point<Pixels>, w: f32, c: u32) {
    line(win, a, b, w, c);
    for p in [a, b] {
        dot(win, p, w / 2., c)
    }
}
fn between(a: Point<Pixels>, b: Point<Pixels>, t: f32) -> Point<Pixels> {
    a + (b - a) * t
}

/// Relative motor angle over the last 30 seconds. Both traces use the same scale.
pub fn trace(samples: Vec<(f32, [f32; 2])>, span: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, win, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let at = |age: f32, y: f32| {
                bounds.origin + point(px((1. - age / 30.) * w), px(h * (0.5 - 0.45 * y / span)))
            };
            for x in 0..=6 {
                line(
                    win,
                    at(x as f32 * 5., span),
                    at(x as f32 * 5., -span),
                    1.,
                    0xe2eaf1,
                )
            }
            for y in [-1., -0.5, 0., 0.5, 1.] {
                line(
                    win,
                    at(30., y * span),
                    at(0., y * span),
                    1.,
                    if y == 0. { 0xaebdcc } else { 0xe2eaf1 },
                )
            }
            for (i, c) in [LEFT, RIGHT].into_iter().enumerate() {
                let mut path = PathBuilder::stroke(px(2.));
                let mut last = None;
                for (age, angles) in &samples {
                    let p = at(*age, angles[i]);
                    if last.is_none() {
                        path.move_to(p)
                    } else {
                        path.line_to(p)
                    }
                    last = Some(p)
                }
                if samples.len() > 1
                    && let Ok(p) = path.build()
                {
                    win.paint_path(p, rgb(c))
                }
                if let Some(p) = last {
                    dot(win, p, 3., c)
                }
            }
        },
    )
    .size_full()
}

pub fn preview(m: &Motion, view: Rc<Cell<View>>, paper_only: bool, field: f32) -> impl IntoElement {
    let pen = m.pen;
    let down = m.down;
    let ink = m.ink.clone();
    canvas(
        move |b, _, _| {
            let v = View::fit(b, paper_only, field);
            view.set(v);
            v
        },
        move |b, v, win, _| {
            let s = v.s;
            if s <= 0. {
                return;
            }
            let at = |x, y| v.screen(P(x, y));
            let offset = |x, y| point(px(x), px(y));
            for x in 0..(f32::from(b.size.width) / 20.) as i32 {
                for y in 0..(f32::from(b.size.height) / 20.) as i32 {
                    dot(
                        win,
                        b.origin + offset(10. + x as f32 * 20., 10. + y as f32 * 20.),
                        0.85,
                        0xcbd5df,
                    )
                }
            }
            let origin = at(0., 0.);
            rect(
                win,
                origin + offset(2., 4.),
                297. * s,
                210. * s,
                1.,
                0xdce3e9,
            );
            rect(
                win,
                origin - offset(1., 1.),
                297. * s + 2.,
                210. * s + 2.,
                1.,
                0xb7c5d3,
            );
            rect(win, origin, 297. * s, 210. * s, 1., 0xffffff);
            let pitch = if field <= 0.1 {
                1.
            } else if field < 1. {
                5.
            } else {
                10.
            };
            let a = v.paper(b.origin);
            let z = v.paper(b.origin + point(b.size.width, b.size.height));
            for i in (a.0.max(0.) / pitch).ceil() as i32..=(z.0.min(297.) / pitch).floor() as i32 {
                let x = i as f32 * pitch;
                line(win, at(x, a.1.max(0.)), at(x, z.1.min(210.)), 0.7, 0xeaf0f5);
            }
            for i in (a.1.max(0.) / pitch).ceil() as i32..=(z.1.min(210.) / pitch).floor() as i32 {
                let y = i as f32 * pitch;
                line(win, at(a.0.max(0.), y), at(z.0.min(297.), y), 0.7, 0xeaf0f5);
            }
            for x in [0., 297.] {
                for y in [0., 210.] {
                    let p = at(x, y);
                    line(
                        win,
                        p,
                        p + offset(if x == 0. { 10. } else { -10. }, 0.),
                        2.,
                        0x788da1,
                    );
                    line(
                        win,
                        p,
                        p + offset(0., if y == 0. { 10. } else { -10. }),
                        2.,
                        0x788da1,
                    );
                }
            }
            let mark_scale = s.min(1.6);
            for (a, b) in ink {
                bar(win, v.screen(a), v.screen(b), 2.2 * mark_scale, 0x26364b)
            }
            let tip = v.screen(pen);
            if !paper_only {
                let elbows = pen.elbows().unwrap();
                let mount = at(65., -181.);
                rect(win, mount, 167. * s, 62. * s, 10. * s, 0xb4c3d2);
                rect(
                    win,
                    mount + offset(1., 1.),
                    167. * s - 2.,
                    62. * s - 2.,
                    9. * s,
                    0xdde5ec,
                );
                for x in [73., 224.] {
                    for y in [-173., -127.] {
                        dot(win, at(x, y), 2.5 * s, 0x879bac)
                    }
                }
                for i in 0..2 {
                    let a = v.screen(BASES[i]);
                    let b = v.screen(elbows[i]);
                    let c = [LEFT, RIGHT][i];
                    let light = [0x758eae, 0x49afac][i];
                    for (from, to, w) in [(a, b, 19.), (b, tip, 13.)] {
                        bar(
                            win,
                            from + offset(1., 3.),
                            to + offset(1., 3.),
                            w * s,
                            0xc5d0da,
                        );
                        bar(win, from, to, w * s, c);
                        bar(
                            win,
                            between(from, to, 0.16),
                            between(from, to, 0.84),
                            w * s * 0.38,
                            light,
                        );
                        bar(
                            win,
                            between(from, to, 0.18),
                            between(from, to, 0.82),
                            w * s * 0.19,
                            c,
                        );
                    }
                    for (p, r) in [(a, 24.), (b, 14.)] {
                        dot(win, p, r * s, c);
                        dot(win, p, r * s * 0.75, 0xf7fafc);
                        dot(win, p, r * s * 0.54, c);
                        dot(win, p, r * s * 0.25, light);
                    }
                    for (x, y) in [(0., -15.), (0., 15.), (-15., 0.), (15., 0.)] {
                        dot(win, a + offset(x * s, y * s), 1.6 * s, c);
                    }
                }
            }
            dot(win, tip, 11. * mark_scale, 0xffffff);
            dot(win, tip, 9. * mark_scale, PEN);
            if !down {
                dot(win, tip, 5.5 * mark_scale, 0xffffff)
            }
            dot(win, tip, 2.4 * mark_scale, 0x9a4319);
        },
    )
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::{Bounds, P, View, point, px, size};
    #[test]
    fn hit_test() {
        for paper in [true, false] {
            for field in [0.05, 0.25, 1.] {
                let v = View::fit(
                    Bounds::new(point(px(38.), px(58.)), size(px(720.), px(490.))),
                    paper,
                    field,
                );
                let p = v.paper(v.screen(P(137., 203.)));
                assert!((p.0 - 137.).abs() < 0.001 && (p.1 - 203.).abs() < 0.001);
            }
        }
    }
}
