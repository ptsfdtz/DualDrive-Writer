//! Route one character at a time. A join adds a short ink segment and
//! preserves every original polyline, possibly in reverse order.
use crate::motion::{CENTER, P};
use std::collections::HashMap;

/// Greedily connect the closest free ends. No cycles, no deleted strokes.
/// A zero gap preserves the source order and direction verbatim.
pub fn connect(mut strokes: Vec<Vec<P>>, gap_mm: f32) -> Vec<Vec<P>> {
    if !(gap_mm > 0. && gap_mm.is_finite()) || strokes.iter().any(|s| s.len() < 2) {
        return strokes;
    }
    while strokes.len() > 1 {
        let mut best = None;
        let mut shortest = gap_mm;
        for (i, a) in strokes.iter().enumerate() {
            for (j, b) in strokes.iter().enumerate().skip(i + 1) {
                for (ra, p) in [(false, a[a.len() - 1]), (true, a[0])] {
                    for (rb, q) in [(false, b[0]), (true, b[b.len() - 1])] {
                        let d = p.distance(q);
                        if d < shortest || (best.is_none() && d <= shortest) {
                            shortest = d;
                            best = Some((i, j, ra, rb));
                        }
                    }
                }
            }
        }
        let Some((i, j, ra, rb)) = best else { break };
        let mut b = strokes.remove(j);
        let a = &mut strokes[i];
        if ra {
            a.reverse();
        }
        if rb {
            b.reverse();
        }
        let start = usize::from(a.last() == b.first());
        a.extend_from_slice(&b[start..]);
    }
    strokes
}

const COLS: usize = 25;
const ROWS: usize = 32;
const MAX: usize = ROWS * COLS;
pub const EM: f32 = 7.2;
const COLUMN_PITCH: f32 = 7.6;
const ROW_PITCH: f32 = 8.5;

/// Physical A4 layout in millimetres. A cell includes half of the gap on
/// either side of the glyph. Margins are symmetric about the centre.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TextLayout {
    pub size: f32,
    pub spacing: f32,
    pub leading: f32,
    pub left: f32,
    pub top: f32,
    /// 0 = left, 1 = centred, 2 = right.
    pub align: u8,
}

impl Default for TextLayout {
    fn default() -> Self {
        Self {
            size: EM,
            spacing: 0.4,
            leading: 1.3,
            left: 10.,
            top: 12.5,
            align: 0,
        }
    }
}

struct Cell {
    row: usize,
    col: usize,
    x: f32,
    y: f32,
    size: f32,
}

impl TextLayout {
    /// Whole columns and rows. An invalid layout has no usable cells.
    pub fn capacity(self) -> (usize, usize) {
        if !(3.0..=40.).contains(&self.size)
            || !(0.0..=10.).contains(&self.spacing)
            || !(0.0..=20.).contains(&self.leading)
            || !(0.0..=80.).contains(&self.left)
            || !(0.0..=120.).contains(&self.top)
            || self.align > 2
        {
            return (0, 0);
        }
        // Compensate for rounding when a decimal pitch divides the page exactly.
        let columns = ((210. - 2. * self.left) / (self.size + self.spacing) + 1e-5) as usize;
        let rows = ((297. - 2. * self.top) / (self.size + self.leading) + 1e-5) as usize;
        if rows == 0 || columns == 0 {
            (0, 0)
        } else {
            (columns, rows)
        }
    }

    fn cell(self, row: usize, col: usize, count: usize) -> Cell {
        let dx = self.size + self.spacing;
        let dy = self.size + self.leading;
        let spare = (210. - self.left * 2. - count as f32 * dx).max(0.);
        let offset = spare * f32::from(self.align) / 2.;
        Cell {
            row,
            col,
            size: self.size,
            x: self.left + offset + col as f32 * dx + (dx - self.size) / 2.,
            y: self.top + row as f32 * dy + (dy - self.size) / 2.,
        }
    }
}

fn cell_center(i: usize) -> P {
    let x = 10. + (i % COLS) as f32 * COLUMN_PITCH + COLUMN_PITCH / 2.;
    let y = 12.5 + (i / COLS) as f32 * ROW_PITCH + ROW_PITCH / 2.;
    P(297. - y, x)
}

// Douglas-Peucker on each stroke independently, preserving both endpoints.
fn simplify(s: &[P], tol: f32, out: &mut Vec<P>) {
    let a = s[0];
    let b = s[s.len() - 1];
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let denom = (dx * dx + dy * dy).max(f32::EPSILON);
    let mut far = None;
    let mut max = tol;
    for (i, p) in s.iter().enumerate().skip(1).take(s.len() - 2) {
        let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / denom).clamp(0., 1.);
        let d = (p.0 - a.0 - dx * t).hypot(p.1 - a.1 - dy * t);
        if d > max {
            max = d;
            far = Some(i);
        }
    }
    if let Some(k) = far {
        simplify(&s[..=k], tol, out);
        simplify(&s[k..], tol, out);
    } else {
        out.push(b);
    }
}

pub struct Layout {
    pub chars: usize,
    pub original: usize,
    pub strokes: Vec<Vec<P>>,
    strokes_per_char: Vec<usize>,
}

/// Lay out a portrait A4 page, returning coordinates in the controller frame.
pub fn layout(text: &str, data: &str, tol: f32, join_mm: f32) -> Result<Layout, String> {
    if !(0.0..=0.2).contains(&tol) || !(0.0..=1.5).contains(&join_mm) {
        return Err("请检查简化容差与连写间距".into());
    }
    let glyphs = data
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .collect::<HashMap<_, _>>();
    let chars = text
        .trim_start_matches('\u{feff}')
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<Vec<_>>();
    if !(1..=MAX).contains(&chars.len()) {
        return Err(format!("每页需要 1～{MAX} 个字，收到 {} 个", chars.len()));
    }
    let mut strokes = Vec::new();
    let mut original = 0;
    let mut strokes_per_char = Vec::with_capacity(chars.len());
    for (i, c) in chars.iter().enumerate() {
        let cell = TextLayout::default().cell(i / COLS, i % COLS, COLS);
        let glyph = make_glyph(cell, *c, &glyphs, tol)?;
        original += glyph.len();
        let joined = connect(glyph, join_mm);
        strokes_per_char.push(joined.len());
        strokes.extend(joined);
    }
    Ok(Layout {
        chars: chars.len(),
        original,
        strokes,
        strokes_per_char,
    })
}

fn make_glyph(
    cell: Cell,
    c: char,
    glyphs: &HashMap<&str, &str>,
    tol: f32,
) -> Result<Vec<Vec<P>>, String> {
    let Cell {
        row,
        col,
        x,
        y,
        size,
    } = cell;
    if let Some(paths) = crate::symbols::glyph(c) {
        return Ok(paths
            .into_iter()
            .map(|path| {
                path.into_iter()
                    .map(|(u, v)| P(297. - (y + v * size), x + u * size))
                    .collect()
            })
            .collect());
    }
    let entry = glyphs
        .get(c.encode_utf8(&mut [0; 4]) as &str)
        .ok_or_else(|| format!("第 {} 行第 {} 列的「{c}」没有笔迹数据", row + 1, col + 1))?;
    let mut glyph = Vec::new();
    for part in entry.split('\t') {
        let mut raw = Vec::new();
        for pair in part.split_whitespace() {
            let (u, v) = pair.split_once(',').ok_or("笔画坐标不完整")?;
            let col = x + u.parse::<f32>().map_err(|_| "坏横坐标")? * size / 1024.;
            let row = y + (900. - v.parse::<f32>().map_err(|_| "坏纵坐标")?) * size / 1024.;
            // Map a portrait page into the controller's landscape coordinates.
            let p = P(297. - row, col);
            if p.elbows().is_none() {
                return Err(format!("「{c}」笔画超出纸面"));
            }
            raw.push(p);
        }
        if !(2..=1024).contains(&raw.len()) {
            return Err(format!("「{c}」笔画数据不完整"));
        }
        if tol == 0. {
            glyph.push(raw);
        } else {
            let mut smoothed = vec![raw[0]];
            simplify(&raw, tol, &mut smoothed);
            glyph.push(smoothed);
        }
    }
    Ok(glyph)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Style {
    Original,
    Neat,
    #[default]
    Fast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Typeface {
    #[default]
    Single,
    Kai,
    Song,
    Hei,
    Fang,
    YaHei,
}

impl Typeface {
    pub fn name(self) -> &'static str {
        match self {
            Self::Single => "单线",
            Self::Kai => "楷体",
            Self::Song => "宋体",
            Self::Hei => "黑体",
            Self::Fang => "仿宋",
            Self::YaHei => "雅黑",
        }
    }

    fn path(self) -> Option<std::path::PathBuf> {
        let file = match self {
            Self::Single => return None,
            Self::Kai => "simkai.ttf",
            Self::Song => "simsun.ttc",
            Self::Hei => "simhei.ttf",
            Self::Fang => "simfang.ttf",
            Self::YaHei => "msyh.ttc",
        };
        let windows = std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .unwrap_or_else(|| r"C:\Windows".into());
        Some(std::path::PathBuf::from(windows).join("Fonts").join(file))
    }
}

#[derive(Default)]
struct Outline(kurbo::BezPath);

impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x as f64, y as f64));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x as f64, y as f64));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to((x1 as f64, y1 as f64), (x as f64, y as f64));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.curve_to(
            (x1 as f64, y1 as f64),
            (x2 as f64, y2 as f64),
            (x as f64, y as f64),
        );
    }
    fn close(&mut self) {
        self.0.close_path();
    }
}

struct OutlineFont<'a> {
    face: ttf_parser::Face<'a>,
    name: &'static str,
    han_center: f32,
    latin_center: f32,
}

impl<'a> OutlineFont<'a> {
    fn parse(bytes: &'a [u8], name: &'static str) -> Result<Self, String> {
        // The regular Song and YaHei faces are at index 0 of their collections.
        let face = ttf_parser::Face::parse(bytes, 0)
            .map_err(|_| format!("无法解析本机的{name}字体文件"))?;
        let center = |ch| {
            face.glyph_bounding_box(face.glyph_index(ch)?)
                .map(|b| (f32::from(b.y_max) + f32::from(b.y_min)) / 2.)
        };
        // A common baseline preserves the vertical position of punctuation,
        // descenders, and short strokes such as the single bar in 一.
        let han_center = center('国')
            .unwrap_or_else(|| (f32::from(face.ascender()) + f32::from(face.descender())) / 2.);
        let latin_center = center('H').unwrap_or(han_center);
        Ok(Self {
            face,
            name,
            han_center,
            latin_center,
        })
    }

    fn glyph(&self, cell: Cell, ch: char) -> Result<Vec<Vec<P>>, String> {
        use kurbo::PathEl;
        let missing = || {
            format!(
                "第 {} 行第 {} 列的「{ch}」没有可绘制的{}轮廓",
                cell.row + 1,
                cell.col + 1,
                self.name
            )
        };
        let id = self
            .face
            .glyph_index(ch)
            .filter(|id| id.0 != 0)
            .ok_or_else(missing)?;
        let mut outline = Outline::default();
        let bounds = self
            .face
            .outline_glyph(id, &mut outline)
            .ok_or_else(missing)?;
        let em = f32::from(self.face.units_per_em());
        let [l, r, b, t] = [bounds.x_min, bounds.x_max, bounds.y_min, bounds.y_max].map(f32::from);
        // Keep 1 em at the configured physical size. A glyph larger than the
        // em square may shrink uniformly to fit but never stretches to fill it.
        let units = em.max(r - l).max(t - b);
        let scale = cell.size / units;
        let cx = if ch.is_ascii_alphanumeric() {
            (l + r) / 2.
        } else {
            f32::from(
                self.face
                    .glyph_hor_advance(id)
                    .unwrap_or(self.face.units_per_em()),
            ) / 2.
        };
        let cy = if ch.is_ascii() {
            self.latin_center
        } else {
            self.han_center
        };
        let origin_x = (units / 2. - cx).clamp(-l, units - r);
        let baseline = (units / 2. + cy).clamp(t, units + b);
        let map = |p: kurbo::Point| {
            P(
                297. - (cell.y + (baseline - p.y as f32) * scale),
                cell.x + (origin_x + p.x as f32) * scale,
            )
        };
        let mut paths: Vec<Vec<P>> = Vec::new();
        kurbo::flatten(&outline.0, 0.04 / f64::from(scale), |element| {
            if let PathEl::MoveTo(p) = element {
                paths.push(vec![map(p)]);
            } else if let Some(line) = paths.last_mut() {
                let point = match element {
                    PathEl::LineTo(p) => map(p),
                    PathEl::ClosePath => line[0],
                    _ => return,
                };
                if line.last() != Some(&point) {
                    line.push(point);
                }
            }
        });
        paths.retain(|s| s.len() >= 3);
        if paths.is_empty() {
            return Err(missing());
        }
        Ok(paths)
    }
}

#[derive(Clone, Debug)]
pub struct Document {
    pub chars: usize,
    pub original: usize,
    pub strokes: Vec<Vec<P>>,
    pub travel_mm: f32,
    pub writing_mm: f32,
}

fn dictionary() -> &'static HashMap<&'static str, &'static str> {
    static GLYPHS: std::sync::OnceLock<HashMap<&str, &str>> = std::sync::OnceLock::new();
    GLYPHS.get_or_init(|| {
        include_str!("../../import/hanzi/medians.tsv")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once('\t'))
            .collect()
    })
}

impl Document {
    pub fn sample() -> &'static str {
        include_str!("../../import/hanzi/sample.txt")
    }
    pub fn new(text: &str, style: Style) -> Result<Self, String> {
        Self::with_layout(text, style, TextLayout::default())
    }

    pub fn with_layout(text: &str, style: Style, layout: TextLayout) -> Result<Self, String> {
        Self::compose(text, style, layout, true, |cell, ch| {
            make_glyph(cell, ch, dictionary(), 0.08)
        })
    }

    pub fn with_font(
        text: &str,
        style: Style,
        layout: TextLayout,
        font: Typeface,
    ) -> Result<Self, String> {
        let Some(path) = font.path() else {
            return Self::with_layout(text, style, layout);
        };
        // Font files are local to Windows. Never replace a missing family with
        // another font, as that could alter a saved project's pen paths.
        let bytes = std::fs::read(&path).map_err(|_| {
            format!(
                "无法读取{}，请安装 Windows 字体 {} 或选择单线",
                font.name(),
                path.display()
            )
        })?;
        let face = OutlineFont::parse(&bytes, font.name())?;
        Self::compose(text, style, layout, false, |cell, ch| face.glyph(cell, ch))
    }

    fn compose(
        text: &str,
        style: Style,
        layout: TextLayout,
        single_line: bool,
        build_glyph: impl Fn(Cell, char) -> Result<Vec<Vec<P>>, String>,
    ) -> Result<Self, String> {
        let (columns, rows) = layout.capacity();
        if columns == 0 {
            return Err("排版参数无效，请检查字号、间距和页边距".into());
        }
        // Buffer one row at a time so that alignment accounts for all spaces
        // and each wrapped row gets its own offset.
        let mut groups = Vec::new();
        let mut original = 0;
        let mut points = 0;
        let mut row = 0;
        let text = text
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let mut cells = Vec::with_capacity(columns);
        for line in text.split_terminator('\n') {
            let mut chars = line.chars().peekable();
            loop {
                if row >= rows {
                    return Err(format!(
                        "内容超过一页 {columns} 列 × {rows} 行，请调整排版或分开书写"
                    ));
                }
                cells.clear();
                cells.extend(chars.by_ref().take(columns));
                for (col, &c) in cells.iter().enumerate() {
                    if c.is_whitespace() {
                        continue;
                    }
                    let cell = layout.cell(row, col, cells.len());
                    let glyph = build_glyph(cell, c)?;
                    original += glyph.len();
                    if !single_line {
                        points += glyph.iter().map(Vec::len).sum::<usize>();
                        if points > 65_000 || original > 5_000 {
                            return Err(
                                "字体轮廓超过 6.5 万点或 5000 条线，请分开排版或选择单线".into()
                            );
                        }
                    }
                    let paths = if single_line && style == Style::Fast && c.is_alphanumeric() {
                        connect(glyph, crate::trajectory::JOIN_MM)
                    } else {
                        glyph
                    };
                    groups.push(paths);
                }
                row += 1;
                if chars.peek().is_none() {
                    break;
                }
            }
        }
        let chars = groups.len();
        if chars == 0 {
            return Err("请输入书写内容".into());
        }
        let strokes: Vec<Vec<P>> = match style {
            Style::Original => groups.into_iter().flatten().collect(),
            Style::Neat | Style::Fast => crate::routing::optimize(groups, style == Style::Fast),
        };
        Self::from_strokes(chars, original, strokes)
    }

    /// Validate the final, ordered path in the controller frame. Text and
    /// vector paths share the same physical length and return-to-centre rules.
    pub fn from_strokes(
        chars: usize,
        original: usize,
        strokes: Vec<Vec<P>>,
    ) -> Result<Self, String> {
        if strokes.is_empty() {
            return Err("没有可绘制的轨迹".into());
        }
        let mut prev = CENTER;
        let mut travel_mm = 0.;
        let mut writing_mm = 0.;
        for (i, s) in strokes.iter().enumerate() {
            if s.len() < 2 {
                return Err(format!("第 {} 条轨迹不足两个点", i + 1));
            }
            if s.iter().any(|p| p.elbows().is_none()) {
                return Err(format!("第 {} 条轨迹坐标无效或超出 A4 纸面", i + 1));
            }
            travel_mm += prev.distance(s[0]);
            writing_mm += s.windows(2).map(|w| w[0].distance(w[1])).sum::<f32>();
            prev = s[s.len() - 1];
        }
        travel_mm += prev.distance(CENTER);
        Ok(Self {
            chars,
            original,
            strokes,
            travel_mm,
            writing_mm,
        })
    }

    pub fn svg(&self) -> String {
        svg(&self.strokes)
    }

    pub fn estimate_seconds(
        &self,
        rates: crate::motion::Rates,
        profile: crate::servo::PenProfile,
    ) -> f64 {
        use crate::servo::PenProfile;
        let Ok(lines) = crate::trajectory::plan_document(CENTER, &self.strokes, rates) else {
            return f64::NAN;
        };
        let step = crate::machine::PAIR_PERIOD.as_secs_f64();
        let parallel = profile == PenProfile::Fast
            && crate::servo::Setup::load().is_ok_and(|s| s.can_overlap());
        let ms = match profile {
            PenProfile::Gentle => 420.,
            PenProfile::Standard => 264.,
            PenProfile::Fast => 169.,
        };
        let mut total = 0.;
        for (i, l) in lines.iter().enumerate() {
            let xy = (l.duration() / step).ceil() * step * 1.215;
            if l.down {
                total += xy;
                continue;
            }
            let weight = if i == 0 || i + 1 == lines.len() {
                0.5
            } else {
                1.
            };
            total += if parallel {
                (xy + weight * 0.143).max(weight * 0.225)
            } else {
                xy + weight * (2. * ms + 104.) / 1000.
            };
        }
        total
    }
}

use std::fmt::Write;
pub fn svg(strokes: &[Vec<P>]) -> String {
    let mut out = String::from(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="210mm" height="297mm" viewBox="0 0 210 297">
<title>A4 书写轨迹</title>
<desc>Stroke medians from Make Me a Hanzi. Fonts © 1999 Arphic Technology Co., Ltd. and contributors, Arphic Public License. Layout and paths adapted by DualDrive Writer.</desc>
<g fill="none" stroke="#141414" stroke-width="0.32" stroke-linejoin="round" stroke-linecap="round">
"##,
    );
    // Invert the landscape transform. A new path for each contact keeps all
    // bridges and stroke vertices while excluding every pen-up move.
    for stroke in strokes {
        out.push_str("<path d=\"M");
        for (index, &P(x, y)) in stroke.iter().enumerate() {
            if index > 0 {
                out.push('L');
            }
            write!(out, "{y:.4} {:.4}", 297. - x).unwrap();
        }
        out.push_str("\"/>\n");
    }
    out.push_str("</g>\n</svg>\n");
    out
}

/// The first 16 characters, translated into a centered 4×4 test patch.
/// Each glyph retains the same scale, orientation and joins as the full page.
pub fn trial_strokes(join_mm: f32) -> Result<Vec<Vec<P>>, String> {
    let text = include_str!("../../import/hanzi/sample.txt")
        .trim_start_matches('\u{feff}')
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(16)
        .collect::<String>();
    let data = include_str!("../../import/hanzi/medians.tsv");
    let mut page = layout(&text, data, 0.08, join_mm)?;
    if page.chars != 16 {
        return Err("试写样文不足 16 字".into());
    }
    let mut start = 0;
    for (i, count) in page.strokes_per_char.iter().copied().enumerate() {
        let old = cell_center(i);
        let x = CENTER.0 - ((i / 4) as f32 - 1.5) * ROW_PITCH;
        let y = CENTER.1 + ((i % 4) as f32 - 1.5) * COLUMN_PITCH;
        for p in page.strokes[start..start + count].iter_mut().flatten() {
            *p = P(x + (p.0 - old.0), y + (p.1 - old.1));
            if (p.0 - CENTER.0).abs() > 18. || (p.1 - CENTER.1).abs() > 18. || p.elbows().is_none()
            {
                return Err(format!("第 {} 格试写超出中心范围", i + 1));
            }
        }
        start += count;
    }
    Ok(page.strokes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_line_font_matches_legacy_document_and_remains_portable() {
        let text = "清早 9";
        let old = Document::new(text, Style::Fast).unwrap();
        let new = Document::with_font(
            text,
            Style::Fast,
            TextLayout::default(),
            Typeface::default(),
        )
        .unwrap();
        assert_eq!(old.strokes, new.strokes);
        assert_eq!(Typeface::default().name(), "单线");
        assert!(OutlineFont::parse(b"not a font", "楷体").is_err());
    }

    #[test]
    fn local_font_outlines_keep_holes_and_do_not_join_independent_contours() {
        let mut examples = std::collections::HashSet::new();
        let layout = TextLayout {
            size: 12.,
            align: 1,
            ..Default::default()
        };
        for font in [
            Typeface::Kai,
            Typeface::Song,
            Typeface::Hei,
            Typeface::Fang,
            Typeface::YaHei,
        ] {
            let text = "永 8\nA。";
            let document = Document::with_font(text, Style::Original, layout, font);
            if !font.path().unwrap().is_file() {
                // The CJK fonts are optional components on Windows.
                assert!(document.unwrap_err().contains(font.name()));
                continue;
            }
            let original = document.unwrap();
            let fast = Document::with_font(text, Style::Fast, layout, font).unwrap();
            assert_eq!(fast.chars, 4);
            assert_eq!(fast.original, original.strokes.len());
            assert_eq!(fast.original, fast.strokes.len());
            assert!(fast.strokes.len() >= 7);
            assert!(fast.strokes.iter().all(|s| s.first() == s.last()));
            assert!((fast.writing_mm - original.writing_mm).abs() < 0.005);
            assert!(fast.travel_mm <= original.travel_mm + 0.005);
            assert!(examples.insert(fast.svg()), "{}", font.name());
        }
    }

    #[test]
    fn font_cells_follow_alignment_and_missing_glyph_reports_its_location() {
        let font = Typeface::Song;
        if !font.path().unwrap().is_file() {
            return;
        }
        let layout = TextLayout {
            size: 16.,
            align: 1,
            ..Default::default()
        };
        let doc = Document::with_font("A", Style::Fast, layout, font).unwrap();
        let (min, max) = doc
            .strokes
            .iter()
            .flatten()
            .map(|p| p.1)
            .fold((210_f32, 0_f32), |(l, r), x| (l.min(x), r.max(x)));
        assert!((min + max - 210.).abs() < 0.05);
        assert!(max - min <= layout.size);
        let bad = Document::with_font("永\n \u{10ffff}", Style::Fast, layout, font).unwrap_err();
        assert!(bad.contains("第 2 行第 2 列") && bad.contains(font.name()));
    }

    #[test]
    fn trial_is_the_first_sixteen_glyphs_translated_without_scaling() {
        let text = include_str!("../../import/hanzi/sample.txt")
            .trim_start_matches('\u{feff}')
            .chars()
            .filter(|c| !c.is_whitespace())
            .take(16)
            .collect::<String>();
        let data = include_str!("../../import/hanzi/medians.tsv");
        for gap in [0., 0.6, 1.5] {
            let page = layout(&text, data, 0.08, gap).unwrap();
            let trial = trial_strokes(gap).unwrap();
            assert_eq!(trial.len(), page.strokes.len());
            let mut k = 0;
            for (i, count) in page.strokes_per_char.iter().enumerate() {
                let center = P(
                    CENTER.0 + 12.75 - (i / 4) as f32 * 8.5,
                    CENTER.1 - 11.4 + (i % 4) as f32 * 7.6,
                );
                for _ in 0..*count {
                    assert_eq!(trial[k].len(), page.strokes[k].len());
                    for (&p, &original) in trial[k].iter().zip(&page.strokes[k]) {
                        assert!((p.0 - CENTER.0).abs() <= 18.);
                        assert!((p.1 - CENTER.1).abs() <= 18.);
                        assert!((p.0 - center.0 - (original.0 - 280.25)).abs() < 0.0001);
                        assert!(
                            (p.1 - center.1 - (original.1 - 13.8 - i as f32 * 7.6)).abs() < 0.0001
                        );
                    }
                    k += 1;
                }
            }
            assert_eq!(k, trial.len());
        }
        assert!(trial_strokes(f32::NAN).is_err());
    }

    #[test]
    fn reverses_only_to_join_neighbours_in_the_same_glyph() {
        let raw = vec![
            vec![P(0., 0.), P(1., 0.)],
            vec![P(2., 1.), P(1., 0.3)],
            vec![P(4., 4.), P(5., 4.)],
        ];
        assert_eq!(connect(raw.clone(), 0.), raw);
        let joined = connect(raw.clone(), 0.4);
        assert_eq!(
            joined,
            vec![
                vec![P(0., 0.), P(1., 0.), P(1., 0.3), P(2., 1.)],
                raw[2].clone()
            ]
        );
    }
    #[test]
    fn coincident_points_do_not_cause_a_zero_length_line() {
        let r = connect(
            vec![vec![P(1., 2.), P(2., 3.)], vec![P(1., 2.), P(1., 1.)]],
            0.5,
        );
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].len(), 3);
    }

    #[test]
    fn editor_line_breaks_spaces_and_missing_shapes() {
        let first = Document::new("清", Style::Original).unwrap();
        let spaced = Document::new(" 清\r\n清", Style::Original).unwrap();
        let a = first.strokes[0][0];
        let b = spaced.strokes[0][0];
        let c = spaced.strokes[first.strokes.len()][0];
        assert!((b.1 - a.1 - COLUMN_PITCH).abs() < 0.001);
        assert!((c.0 - a.0 + ROW_PITCH).abs() < 0.001);
        let wrapped = Document::new(&("一".repeat(COLS) + "\n清"), Style::Original).unwrap();
        assert_eq!(wrapped.strokes[COLS][0], c);
        assert!(
            Document::new("清⭐", Style::Fast)
                .unwrap_err()
                .contains('⭐')
        );
        assert!(Document::new(" \r\n", Style::Fast).is_err());
        assert!(Document::new(&("\n".repeat(ROWS) + "清"), Style::Fast).is_err());
    }

    #[test]
    fn default_cells_and_styles_roundtrip_without_changing_the_old_grid() {
        let settings = TextLayout::default();
        assert_eq!(settings.capacity(), (25, 32));
        assert_eq!(toml::from_str::<TextLayout>("").unwrap(), settings);
        let cell = settings.cell(1, 1, 3);
        assert_eq!(cell.x, 10. + COLUMN_PITCH + (COLUMN_PITCH - EM) / 2.);
        assert_eq!(cell.y, 12.5 + ROW_PITCH + (ROW_PITCH - EM) / 2.);
        #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        struct Options {
            style: Style,
            layout: TextLayout,
        }
        let opt = Options {
            style: Style::Neat,
            layout: TextLayout {
                align: 2,
                ..settings
            },
        };
        assert_eq!(
            toml::from_str::<Options>(&toml::to_string(&opt).unwrap()).unwrap(),
            opt
        );
    }

    #[test]
    fn alignment_uses_the_actual_width_of_each_wrapped_line_and_preserves_blank_rows() {
        let settings = TextLayout {
            size: 20.,
            spacing: 5.,
            leading: 10.,
            left: 80.,
            top: 100.,
            align: 0,
        };
        assert_eq!(settings.capacity(), (2, 3));
        for align in 0..=2 {
            let doc = Document::with_layout(
                "一一一\r\n一",
                Style::Original,
                TextLayout { align, ..settings },
            )
            .unwrap();
            let a = doc.strokes[0][0];
            let b = doc.strokes[1][0];
            let c = doc.strokes[2][0];
            let d = doc.strokes[3][0];
            assert!((b.1 - a.1 - 25.).abs() < 0.001);
            assert!((c.0 - a.0 + 30.).abs() < 0.001);
            assert!((c.1 - a.1 - 12.5 * f32::from(align)).abs() < 0.001);
            assert!((d.1 - c.1).abs() < 0.001);
        }
        let blank = Document::with_layout("一\n\n一", Style::Original, settings).unwrap();
        assert!((blank.strokes[0][0].0 - blank.strokes[1][0].0 - 60.).abs() < 0.001);
        assert!(Document::with_layout("一一一一一一一", Style::Neat, settings).is_err());
        assert!(
            Document::with_layout("一一一⭐", Style::Fast, settings)
                .unwrap_err()
                .contains("第 2 行第 2 列")
        );
    }

    #[test]
    fn invalid_layout_and_bad_imports_fail_cleanly() {
        let settings = TextLayout::default();
        for bad in [
            TextLayout {
                size: f32::NAN,
                ..settings
            },
            TextLayout {
                left: -1.,
                ..settings
            },
            TextLayout {
                align: 3,
                ..settings
            },
            TextLayout {
                top: 120.,
                leading: 20.,
                size: 40.,
                ..settings
            },
        ] {
            assert_eq!(bad.capacity(), (0, 0));
            assert!(Document::with_layout("一", Style::Neat, bad).is_err());
        }
        for strokes in [
            vec![],
            vec![vec![]],
            vec![vec![CENTER]],
            vec![vec![CENTER, P(f32::NAN, 1.)]],
            vec![vec![CENTER, P(1., f32::INFINITY)]],
            vec![vec![CENTER, P(298., 1.)]],
        ] {
            assert!(Document::from_strokes(0, 1, strokes).is_err());
        }
        let draw = Document::from_strokes(
            0,
            1,
            vec![vec![P(CENTER.0 + 3., CENTER.1), P(CENTER.0, CENTER.1 + 4.)]],
        )
        .unwrap();
        assert_eq!(draw.chars, 0);
        assert_eq!(draw.writing_mm, 5.);
        assert_eq!(draw.travel_mm, 7.);
    }

    #[test]
    fn styles_optimize_different_costs_and_export_actual_strokes() {
        let text = "清早我沿着河边的小路去上学天刚放";
        let raw = Document::new(text, Style::Original).unwrap();
        let neat = Document::new(text, Style::Neat).unwrap();
        let fast = Document::new(text, Style::Fast).unwrap();
        assert_eq!(raw.original, 114);
        assert_eq!(neat.strokes.len(), 114);
        assert_eq!(fast.strokes.len(), 73);
        assert!(neat.travel_mm < raw.travel_mm);
        assert!((raw.writing_mm - neat.writing_mm).abs() < 0.02);
        assert_eq!(fast.svg().matches("<path d=").count(), fast.strokes.len());
        let rates = crate::motion::Rates {
            travel: 250.,
            writing: 200.,
        };
        let t = fast.estimate_seconds(rates, crate::servo::PenProfile::Fast);
        assert!(t.is_finite() && t > 0.);
        assert!(Document::new("Hello, 2027！你好。", Style::Fast).is_ok());
    }
    #[test]
    fn routing_matches_the_sixteen_character_bench_patch() {
        let raw = trial_strokes(0.8).unwrap();
        let mut groups = vec![Vec::new(); 16];
        for s in raw {
            let c = (((s[0].1 - CENTER.1) / COLUMN_PITCH) + 1.5).round() as usize;
            let r = (((CENTER.0 - s[0].0) / ROW_PITCH) + 1.5).round() as usize;
            groups[4 * r + c].push(s);
        }
        for (time, mm) in [(false, 241.04), (true, 248.10)] {
            let paths = crate::routing::optimize(groups.clone(), time);
            let mut pen = CENTER;
            let mut air = 0.;
            for s in paths {
                air += pen.distance(s[0]);
                pen = *s.last().unwrap();
            }
            air += pen.distance(CENTER);
            assert!((air - mm).abs() < 0.02, "{time} {air}");
        }
    }
}
