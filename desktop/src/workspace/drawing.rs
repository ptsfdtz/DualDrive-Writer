use super::*;

impl Studio {
    pub(super) fn magnify(&mut self, factor: f32, at: Option<Point<Pixels>>) {
        if self.drag.is_some() {
            return;
        }
        let new = (self.zoom * factor).clamp(0.25, 12.);
        let ratio = new / self.zoom;
        let offset = if let (Some(p), Some(view)) = (at, self.paths.borrow().as_ref()) {
            let v = p - view.bounds.center();
            [f32::from(v.x), f32::from(v.y)]
        } else {
            [0., 0.]
        };
        for (value, anchor) in self.pan.iter_mut().zip(offset) {
            *value = anchor + (*value - anchor) * ratio;
        }
        self.zoom = new;
        self.paths = Default::default();
        self.pan_drag = None;
    }
    fn position(&self, screen: Point<Pixels>, outside: bool) -> Option<Pt> {
        let paths = self.paths.borrow();
        let path = paths.as_ref()?;
        let raw = screen - path.origin;
        let (x, y) = (f32::from(raw.x) / path.scale, f32::from(raw.y) / path.scale);
        if !outside && (!(0.0..=210.).contains(&x) || !(0.0..=297.).contains(&y)) {
            return None;
        }
        let step = if self.snap { 1. } else { 0.05 };
        Some([
            ((x / step).round() * step).clamp(0., 210.),
            ((y / step).round() * step).clamp(0., 297.),
        ])
    }
}
impl Writer {
    pub(super) fn draw_begin(
        &mut self,
        pos: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_design() {
            return;
        }
        self.focus.focus(w);
        let s = &mut self.studio;
        let point = s.position(pos, false);
        if s.instrument == Tool::Select {
            let tol = s.paths.borrow().as_ref().map_or(2., |p| 6. / p.scale);
            let hit = point.and_then(|p| s.project.art.iter().rposition(|l| l.hit(p, tol)));
            s.selected = hit;
            if hit.is_none() {
                s.pan_drag = Some((pos, s.pan));
                cx.notify();
                return;
            }
            s.panel = Panel::Layers;
        } else {
            s.selected = None;
        }
        let Some(point) = point else {
            self.message = "请在白色纸面内起笔".into();
            cx.notify();
            return;
        };
        s.submitted = false;
        s.drag = Some(Gesture {
            tool: s.instrument,
            samples: vec![point],
            moving: s.selected,
        });
        cx.notify();
    }
    pub(super) fn draw_motion(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let s = &mut self.studio;
        if let Some((origin, pan)) = s.pan_drag {
            let delta = pos - origin;
            s.pan = [pan[0] + f32::from(delta.x), pan[1] + f32::from(delta.y)];
            s.paths = Default::default();
            cx.notify();
            return;
        }
        let Some(pt) = s.position(pos, true) else {
            return;
        };
        let Some(drag) = s.drag.as_mut() else {
            return;
        };
        if drag.tool == Tool::Pen {
            if drag.samples.len() < 6000 && distance2(*drag.samples.last().unwrap(), pt) > 0.025 {
                drag.samples.push(pt);
            }
        } else {
            drag.samples.truncate(1);
            drag.samples.push(pt);
        }
        cx.notify();
    }
    pub(super) fn draw_end(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.draw_motion(pos, cx);
        self.studio.pan_drag = None;
        let Some(g) = self.studio.drag.take() else {
            return;
        };
        if !self.can_design() {
            return;
        }
        if let Some(i) = g.moving {
            let delta = g.shift();
            if self.studio.selected == Some(i) && distance2([0., 0.], delta) > 0.01 {
                self.change_layer(Change::Shift(delta[0], delta[1]), cx);
            }
        } else {
            let pts = g.tool.shape(&g.samples);
            if pts.len() > 1 {
                self.add_art(Layer::new(g.tool.name(), vec![pts]), cx);
            }
        }
        cx.notify();
    }
}
impl Gesture {
    fn shift(&self) -> Pt {
        let [x, y] = self.samples[0];
        let [a, b] = *self.samples.last().unwrap();
        [a - x, b - y]
    }
}
impl Paths {
    pub(super) fn paint_handles(
        &self,
        win: &mut Window,
        selected: Option<[f32; 4]>,
        drag: Option<&Gesture>,
        moving: Option<&Layer>,
    ) {
        let at = |[x, y]: Pt| self.origin + point(px(self.scale * x), px(self.scale * y));
        if let Some([l, t, r, b]) = selected {
            let (w, h) = ((r - l) * self.scale + 6., (b - t) * self.scale + 6.);
            let offset = point(px(3.), px(3.));
            let start = at([l, t]) - offset;
            scene::rect(win, start, w, 1., 0., TEAL);
            scene::rect(win, start, 1., h, 0., TEAL);
            scene::rect(win, start + point(px(w), px(0.)), 1., h, 0., TEAL);
            scene::rect(win, start + point(px(0.), px(h)), w, 1., 0., TEAL);
            for (x, y) in [(0., 0.), (w, 0.), (0., h), (w, h)] {
                scene::dot(win, start + point(px(x), px(y)), 2.8, TEAL);
            }
        }
        let Some(g) = drag else {
            return;
        };
        let mut path = PathBuilder::stroke(px((self.scale * 0.32).max(1.5)));
        if let Some(layer) = moving {
            let [dx, dy] = g.shift();
            for line in &layer.paths {
                for (i, &[x, y]) in line.iter().enumerate() {
                    if i == 0 {
                        path.move_to(at([x + dx, y + dy]));
                    } else {
                        path.line_to(at([x + dx, y + dy]));
                    }
                }
            }
        } else {
            for (i, p) in g.tool.shape(&g.samples).into_iter().enumerate() {
                if i == 0 {
                    path.move_to(at(p));
                } else {
                    path.line_to(at(p));
                }
            }
        }
        if let Ok(path) = path.build() {
            win.paint_path(path, rgb(TEAL));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{Bounds, Document, Paths, Style, point, px, size};
    #[test]
    fn zoom_and_pan_change_view_not_physical_paths() {
        let doc = Document::new("山", Style::Original).unwrap();
        let before = doc.svg();
        let bounds = Bounds::new(point(px(10.), px(15.)), size(px(520.), px(420.)));
        let a = Paths::build(&doc, bounds, true, false, 1., [0., 0.]);
        let b = Paths::build(&doc, bounds, true, false, 3., [12., -24.]);
        assert!((b.scale / a.scale - 3.).abs() < 1e-5);
        let d = b.map(doc.strokes[0][0]) - bounds.center();
        let diff = a.map(doc.strokes[0][0]) - bounds.center();
        assert!((f32::from(d.x) - 3. * f32::from(diff.x) - 12.).abs() < 0.01);
        assert!((f32::from(d.y) - 3. * f32::from(diff.y) + 24.).abs() < 0.01);
        assert_eq!(doc.svg(), before);
    }
}
