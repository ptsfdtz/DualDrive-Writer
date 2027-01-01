//! Editable project coordinates are millimetres on the portrait page.
//! Only document() converts them to the machine's landscape frame.
use dualdrive_writer::{
    handwriting::{Document, Style, TextLayout, Typeface},
    motion::P,
};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;
pub type Pt = [f32; 2];
pub type Lines = Vec<Vec<Pt>>;
const CENTER: Pt = [105., 148.5];
pub const MAX_FILE: u64 = 16 * 1024 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Tool {
    #[default]
    Select,
    Pen,
    Line,
    Box,
    Ellipse,
    Star,
}
impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Self::Select => "选择",
            Self::Pen => "画笔",
            Self::Line => "直线",
            Self::Box => "矩形",
            Self::Ellipse => "椭圆",
            Self::Star => "星形",
        }
    }
    pub fn shape(self, points: &[Pt]) -> Vec<Pt> {
        if points.len() < 2 {
            return vec![];
        }
        let [x, y] = points[0];
        let [u, v] = points[points.len() - 1];
        let (a, b) = ((u - x) * 0.5, (v - y) * 0.5);
        match self {
            Self::Select => vec![],
            Self::Pen => points.to_vec(),
            Self::Line => vec![[x, y], [u, v]],
            _ if a.abs() < 0.1 || b.abs() < 0.1 => vec![],
            Self::Box => vec![[x, y], [u, y], [u, v], [x, v], [x, y]],
            Self::Star | Self::Ellipse => {
                let star = self == Self::Star;
                let n = if star {
                    10
                } else {
                    ((a.abs().max(b.abs()) / 0.06).sqrt() * 3.)
                        .ceil()
                        .clamp(20., 200.) as usize
                };
                let mut result: Vec<Pt> = (0..n)
                    .map(|i| {
                        let t = TAU * i as f32 / n as f32;
                        let r = if star && i % 2 == 1 { 0.41 } else { 1. };
                        [x + a + r * a.abs() * t.sin(), y + b - r * b.abs() * t.cos()]
                    })
                    .collect();
                result.push(result[0]);
                result
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub name: String,
    pub visible: bool,
    pub paths: Lines,
}

#[derive(Clone, Copy, Debug)]
pub enum Change {
    Shift(f32, f32),
    Scale(f32),
    Mirror,
    Turn,
    Center,
    Fit,
    Hide,
    Copy,
    Delete,
    Earlier,
    Later,
}
pub fn distance2(a: Pt, b: Pt) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}

impl Layer {
    pub fn new(name: impl Into<String>, mut paths: Lines) -> Self {
        for path in &mut paths {
            path.dedup();
        }
        paths.retain(|p| p.len() >= 2);
        Self {
            name: name.into(),
            visible: true,
            paths,
        }
    }
    pub fn extent(&self) -> [f32; 4] {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for &[x, y] in self.paths.iter().flatten() {
            b[0] = b[0].min(x);
            b[1] = b[1].min(y);
            b[2] = b[2].max(x);
            b[3] = b[3].max(y);
        }
        b
    }
    pub fn hit(&self, [x, y]: Pt, tol: f32) -> bool {
        let [l, t, r, b] = self.extent();
        if !self.visible || x < l - tol || x > r + tol || y < t - tol || y > b + tol {
            return false;
        }
        self.paths.iter().any(|line| {
            line.windows(2).any(|p| {
                let [x1, y1] = p[0];
                let [x2, y2] = p[1];
                let (u, v) = (x2 - x1, y2 - y1);
                let s = (((x - x1) * u + (y - y1) * v) / (u * u + v * v).max(1e-9)).clamp(0., 1.);
                distance2([x, y], [x1 + s * u, y1 + s * v]) <= tol * tol
            })
        })
    }
    pub fn transform(&mut self, change: Change) {
        let [l, t, r, b] = self.extent();
        if self.paths.is_empty() {
            return;
        }
        let center = [(l + r) / 2., (t + b) / 2.];
        let (mut w, mut h) = (r - l, b - t);
        if matches!(change, Change::Turn) {
            std::mem::swap(&mut w, &mut h);
        }
        let limit = (210. / w.max(0.001)).min(297. / h.max(0.001));
        let mut target = center;
        let mut factor = 1.;
        match change {
            Change::Shift(x, y) => {
                target[0] += x;
                target[1] += y;
            }
            Change::Scale(k) => {
                factor = k.max(0.5 / w.max(h).max(0.001));
            }
            Change::Center => target = CENTER,
            Change::Fit => {
                target = CENTER;
                factor = (190. / w.max(0.000001)).min(272. / h.max(0.000001));
            }
            _ => {}
        }
        factor = factor.min(limit);
        for i in 0..2 {
            let max = [210_f32, 297.][i];
            let half = (factor * [w, h][i] * 0.5).min(max / 2.);
            target[i] = target[i].clamp(half, max - half);
        }
        for p in self.paths.iter_mut().flatten() {
            let (x, y) = (p[0] - center[0], p[1] - center[1]);
            let (x, y) = match change {
                Change::Mirror => (-x, y),
                Change::Turn => (-y, x),
                _ => (x, y),
            };
            *p = [
                (x * factor + target[0]).clamp(0., 210.),
                (y * factor + target[1]).clamp(0., 297.),
            ];
        }
    }
    pub fn imported(name: &str, paths: Lines) -> Result<Self, String> {
        let mut layer = Self::new(name, paths);
        if layer.paths.is_empty()
            || layer
                .paths
                .iter()
                .flatten()
                .flatten()
                .any(|x| !x.is_finite() || x.abs() > 1e10)
        {
            return Err("图形没有可用的线条或坐标无效".into());
        }
        layer.transform(Change::Fit);
        Ok(layer)
    }

    pub fn template(index: u8) -> Self {
        let mut paths = vec![];
        match index {
            0 => Self::new(
                "画框",
                vec![
                    Tool::Box.shape(&[[9., 9.], [201., 288.]]),
                    Tool::Box.shape(&[[12., 12.], [198., 285.]]),
                ],
            ),
            1 => {
                for k in 0..=30 {
                    let y = 13.5 + 9. * k as f32;
                    paths.push(vec![[15., y], [195., y]]);
                }
                Self::new("横线纸", paths)
            }
            2 => {
                for k in 0..=27 {
                    let y = 13.5 + k as f32 * 10.;
                    paths.push(vec![[15., y], [195., y]]);
                }
                for k in 0..=18 {
                    let x = 15. + k as f32 * 10.;
                    paths.push(vec![[x, 13.5], [x, 283.5]]);
                }
                Self::new("方格纸", paths)
            }
            _ => {
                let mut line: Vec<_> = (0..1440)
                    .map(|i| {
                        let t = i as f32 * TAU / 1440.;
                        [
                            105. + 53. * (3. * t).cos() + 34. * (11. * t).cos(),
                            148.5 + 53. * (3. * t).sin() - 34. * (11. * t).sin(),
                        ]
                    })
                    .collect();
                line.push(line[0]);
                Self::new("万花尺", vec![line])
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    #[serde(default)]
    pub font: Typeface,
    #[serde(default)]
    pub page: usize,
    pub version: u8,
    pub text: String,
    pub style: Style,
    pub layout: TextLayout,
    pub text_visible: bool,
    pub art_first: bool,
    pub optimize: bool,
    pub art: Vec<Layer>,
}
impl Default for Project {
    fn default() -> Self {
        Self {
            page: 0,
            font: Typeface::default(),
            version: 1,
            text: String::new(),
            style: Style::Fast,
            layout: TextLayout::default(),
            text_visible: true,
            art_first: false,
            optimize: true,
            art: Vec::new(),
        }
    }
}
impl Project {
    pub fn check(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err("请选择版本 1 的 DDW 工程".into());
        }
        if self.text.len() > 64 * 1024 || self.layout.capacity() == (0, 0) {
            return Err("请检查文字长度和排版尺寸".into());
        }
        if self.art.len() > 512
            || self.art.iter().map(|l| l.paths.len()).sum::<usize>() > 5000
            || self
                .art
                .iter()
                .flat_map(|l| l.paths.iter())
                .map(Vec::len)
                .sum::<usize>()
                > 65000
        {
            return Err("图形过于复杂，请减少图层或简化线条".into());
        }
        for l in &self.art {
            if l.paths.is_empty()
                || l.name.len() > 512
                || l.paths.iter().any(|path| {
                    path.len() < 2
                        || path.windows(2).all(|w| w[0] == w[1])
                        || path
                            .iter()
                            .any(|p| !(0.0..=210.).contains(&p[0]) || !(0.0..=297.).contains(&p[1]))
                })
            {
                return Err("图层为空或坐标超出 A4 页面".into());
            }
        }
        Ok(())
    }
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let doc: Self =
            serde_json::from_slice(bytes).map_err(|e| format!("无法读取 DDW 工程 · {e}"))?;
        doc.check()?;
        Ok(doc)
    }
    // Explicit line breaks and automatic wrapping use the same cell counts as the typesetter.
    pub fn pages(&self) -> Vec<String> {
        let (cols, rows) = self.layout.capacity();
        if cols == 0 || !self.text_visible || self.text.is_empty() {
            return vec![String::new()];
        }
        let mut pages = vec![];
        let mut page = String::new();
        let mut row = 0;
        for line in self
            .text
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .split_terminator('\n')
        {
            let mut chars = line.chars().peekable();
            loop {
                if row == rows {
                    pages.push(std::mem::take(&mut page));
                    row = 0;
                }
                if row > 0 {
                    page.push('\n');
                }
                page.extend(chars.by_ref().take(cols));
                row += 1;
                if chars.peek().is_none() {
                    break;
                }
            }
        }
        pages.push(page);
        pages
    }
    pub fn document(&self) -> Result<Document, String> {
        self.check()?;
        let pages = self.pages();
        let page = &pages[self.page.min(pages.len() - 1)];
        let text = if page.trim().is_empty() {
            None
        } else {
            Some(Document::with_font(
                page,
                self.style,
                self.layout,
                self.font,
            )?)
        };
        let chars = text.as_ref().map_or(0, |t| t.chars);
        let original = text.as_ref().map_or(0, |t| t.original);
        let mut letters = text.map_or_else(Vec::new, |t| t.strokes);
        let mut strokes = vec![];
        let mut pos = CENTER;
        if !self.art_first {
            if let Some(&P(x, y)) = letters.last().and_then(|s| s.last()) {
                pos = [y, 297. - x];
            }
            strokes.append(&mut letters);
        }
        let mut baseline = vec![];
        let mut count = 0;
        for layer in self.art.iter().filter(|l| l.visible) {
            let order = shorter(&layer.paths, pos, self.optimize);
            baseline.extend(
                layer
                    .paths
                    .iter()
                    .map(|l| l.iter().map(|&[x, y]| P(297. - y, x)).collect::<Vec<_>>()),
            );
            for (i, reverse) in order {
                let mut line: Vec<_> = layer.paths[i]
                    .iter()
                    .map(|&[x, y]| P(297. - y, x))
                    .collect();
                if reverse {
                    line.reverse();
                }
                line.dedup();
                if line.len() < 2 {
                    return Err("线条过短，请放大图形".into());
                }
                let &P(x, y) = line.last().unwrap();
                pos = [y, 297. - x];
                count += 1;
                strokes.push(line);
            }
        }
        strokes.append(&mut letters);
        let result = Document::from_strokes(chars, original + count, strokes)?;
        if self.optimize && count > 1 {
            if self.art_first {
                baseline.extend_from_slice(&result.strokes[count..]);
            } else {
                baseline.splice(
                    0..0,
                    result.strokes[..result.strokes.len() - count]
                        .iter()
                        .cloned(),
                );
            }
            let plain = Document::from_strokes(chars, original + count, baseline)?;
            if plain.travel_mm < result.travel_mm {
                return Ok(plain);
            }
        }
        Ok(result)
    }

    pub fn change(&mut self, i: usize, change: Change) -> Option<usize> {
        if i >= self.art.len() {
            return None;
        }
        let n = self.art.len();
        match change {
            Change::Delete => {
                self.art.remove(i);
                return self.art.len().checked_sub(1).map(|j| i.min(j));
            }
            Change::Copy => {
                let mut copy = self.art[i].clone();
                copy.transform(Change::Shift(5., 5.));
                self.art.insert(i + 1, copy);
                return Some(i + 1);
            }
            Change::Earlier if i > 0 => {
                self.art.swap(i, i - 1);
                return Some(i - 1);
            }
            Change::Later if i + 1 < n => {
                self.art.swap(i, i + 1);
                return Some(i + 1);
            }
            Change::Earlier | Change::Later => {}
            Change::Hide => self.art[i].visible = !self.art[i].visible,
            _ => self.art[i].transform(change),
        }
        Some(i)
    }
}

// Graphical paths may be reversed, never bridged. Compare complete travel
// against the original including the cost to exit the layer.
fn shorter(lines: &[Vec<Pt>], start: Pt, enable: bool) -> Vec<(usize, bool)> {
    let orig: Vec<_> = (0..lines.len()).map(|i| (i, false)).collect();
    if !enable || lines.len() < 2 {
        return orig;
    }
    let ends: Vec<_> = lines.iter().map(|p| [p[0], p[p.len() - 1]]).collect();
    let mut remaining: Vec<_> = (0..lines.len()).collect();
    let mut selected = Vec::with_capacity(lines.len());
    let mut pos = start;
    while !remaining.is_empty() {
        let (mut best, mut pick, mut rev) = (f32::INFINITY, 0, false);
        for (j, &i) in remaining.iter().enumerate() {
            for d in [0, 1] {
                let dist = distance2(pos, ends[i][d]);
                if dist < best {
                    best = dist;
                    pick = j;
                    rev = d == 1;
                }
            }
        }
        let i = remaining.swap_remove(pick);
        pos = ends[i][usize::from(!rev)];
        selected.push((i, rev));
    }
    let air = |list: &[(usize, bool)]| {
        let mut last = start;
        let mut sum = 0.;
        for &(i, reverse) in list {
            sum += distance2(last, ends[i][usize::from(reverse)]).sqrt();
            last = ends[i][usize::from(!reverse)];
        }
        sum + distance2(last, CENTER).sqrt()
    };
    if air(&selected) < air(&orig) {
        selected
    } else {
        orig
    }
}
#[cfg(test)]
mod tests;
