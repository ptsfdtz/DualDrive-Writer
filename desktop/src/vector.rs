//! SVG centre lines for the plotter. All contours keep the same coordinate frame.
//! Colour, stroke thickness and fills are not additional pen passes.
use kurbo::{BezPath, PathEl, Point, Shape};
use std::collections::HashMap;
use usvg::{Node, roxmltree, tiny_skia_path::PathSegment};

const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_LINES: usize = 4096;
const MAX_POINTS: usize = 60_000;
const COMPLEX: &str = "SVG 过于复杂，请简化路径或分图导入（最多 4096 条线、6 万点）";
const EMPTY: &str = "SVG 没有可绘制的线条，请检查图层和描边";
const EFFECT: &str = "SVG 包含裁剪、蒙版、图案或滤镜，请先展开为普通路径";
type Lines = Vec<Vec<[f32; 2]>>;

/// Import an uncompressed UTF-8 SVG as independent polylines, +X right and +Y down.
/// A later placement step fits the whole drawing to the paper in millimetres.
pub fn import_svg(bytes: &[u8]) -> Result<Lines, String> {
    if bytes.len() > MAX_FILE {
        return Err("SVG 文件超过 4 MiB，请精简后再导入".into());
    }
    let source = std::str::from_utf8(bytes).map_err(|_| "请导入 UTF-8 编码的普通 SVG 文件")?;
    let xml = roxmltree::Document::parse_with_options(
        source.trim_start_matches('\u{feff}'),
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 25_000,
        },
    )
    .map_err(|e| format!("SVG 格式有误，请使用不含 DTD 的普通 SVG · {e}"))?;
    preflight(&xml)?;
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree =
        usvg::Tree::from_xmltree(&xml, &options).map_err(|e| format!("无法解析 SVG 图形 · {e}"))?;
    let mut path = BezPath::new();
    collect(tree.root(), &mut path)?;
    flatten(&path)
}

// usvg intentionally ignores some elements and truncates malformed paths.
// Reject them before conversion so the user cannot accidentally plot a partial file.
fn preflight(xml: &roxmltree::Document<'_>) -> Result<(), String> {
    if xml.root_element().tag_name().name() != "svg" {
        return Err("文件不是 SVG 图形".into());
    }
    let ids: HashMap<_, _> = xml
        .descendants()
        .filter_map(|n| n.attribute("id").map(|id| (id, n)))
        .collect();
    let mut expanded = 0usize;
    let mut commands = 0usize;
    for node in xml.descendants().filter(|n| n.is_element()) {
        if node.ancestors().take(65).count() > 64 {
            return Err(COMPLEX.into());
        }
        if node.attributes().any(|a| {
            matches!(a.name(), "clip-path" | "mask" | "filter") && a.value().trim() != "none"
        }) {
            return Err(EFFECT.into());
        }
        let tag = node.tag_name().name();
        match tag {
            "text" | "textPath" | "tspan" | "flowRoot" => {
                return Err("SVG 中有文字，请先将文字转换为路径".into());
            }
            "image" | "feImage" => return Err("SVG 中有图片，请先将位图转换为矢量路径".into()),
            "clipPath" | "mask" | "pattern" | "filter" => return Err(EFFECT.into()),
            "script" | "foreignObject" | "switch" | "animate" | "animateTransform"
            | "animateMotion" | "set" => {
                return Err(format!("不支持 SVG 元素 {tag}，请导出静态路径"));
            }
            "use" => {
                let target = node
                    .attributes()
                    .find(|a| a.name() == "href")
                    .and_then(|a| a.value().strip_prefix('#'))
                    .and_then(|id| ids.get(id))
                    .ok_or("SVG 引用无效或指向外部文件，请先展开克隆对象")?;
                expanded += target.range().len();
                if expanded > MAX_FILE * 2 {
                    return Err(COMPLEX.into());
                }
                if target.descendants().any(|n| n.tag_name().name() == "use") {
                    return Err("SVG 包含嵌套克隆，请先展开克隆对象".into());
                }
            }
            "path" => {
                let d = node.attribute("d").ok_or("SVG 路径缺少 d 属性")?;
                for part in svgtypes::PathParser::from(d) {
                    part.map_err(|e| format!("SVG 路径指令无效 · {e}"))?;
                    commands += 1;
                }
            }
            "polygon" | "polyline" => {
                let data = node.attribute("points").ok_or("SVG 折线缺少坐标")?;
                let count = svgtypes::NumberListParser::from(data)
                    .try_fold(0usize, |n, item| item.map(|_| n + 1))
                    .map_err(|_| "SVG 折线坐标无效")?;
                if count < 4 || !count.is_multiple_of(2) {
                    return Err("SVG 折线坐标不完整".into());
                }
                commands += count / 2;
            }
            _ => {}
        }
        if commands > MAX_POINTS {
            return Err(COMPLEX.into());
        }
        if let Some(t) = node.attribute("transform")
            && svgtypes::TransformListParser::from(t).any(|item| item.is_err())
        {
            return Err("SVG 图形变换参数无效".into());
        }
    }
    Ok(())
}

fn collect(group: &usvg::Group, out: &mut BezPath) -> Result<(), String> {
    if group.opacity().get() == 0. {
        return Ok(());
    }
    if group.clip_path().is_some() || group.mask().is_some() || !group.filters().is_empty() {
        return Err(EFFECT.into());
    }
    for node in group.children() {
        let path = match node {
            Node::Group(g) => {
                collect(g, out)?;
                continue;
            }
            Node::Path(p) => p,
            _ => return Err("请将图片和文字转成路径再导入".into()),
        };
        let stroke = path.stroke().filter(|s| s.opacity().get() > 0.);
        let fill = path.fill().filter(|s| s.opacity().get() > 0.);
        if !path.is_visible() || (stroke.is_none() && fill.is_none()) {
            continue;
        }
        if stroke.is_some_and(|s| s.dasharray().is_some()) {
            return Err("SVG 包含虚线，请先将虚线拆成单独的路径".into());
        }
        if path.data().len() + out.elements().len() > MAX_POINTS {
            return Err(COMPLEX.into());
        }
        let map = |mut p: usvg::tiny_skia_path::Point| -> Result<Point, String> {
            path.abs_transform().map_point(&mut p);
            if !(p.x.abs() <= 1e9 && p.y.abs() <= 1e9) {
                return Err("SVG 坐标超出有效范围".into());
            }
            Ok(Point::new(p.x.into(), p.y.into()))
        };
        for segment in path.data().segments() {
            match segment {
                PathSegment::MoveTo(p) => out.move_to(map(p)?),
                PathSegment::LineTo(p) => out.line_to(map(p)?),
                PathSegment::QuadTo(c, p) => out.quad_to(map(c)?, map(p)?),
                PathSegment::CubicTo(a, b, p) => out.curve_to(map(a)?, map(b)?, map(p)?),
                PathSegment::Close => out.close_path(),
            }
        }
    }
    Ok(())
}

fn flatten(path: &BezPath) -> Result<Lines, String> {
    let bounds = path.bounding_box();
    let extent = bounds.width().max(bounds.height());
    if extent <= 0. {
        return Err(EMPTY.into());
    }
    // Use a single tolerance for the whole document in its transformed frame.
    let tolerance = extent * 0.10 / 190.;
    let mut lines: Lines = Vec::new();
    let mut count = 0;
    kurbo::flatten(path, tolerance, |el| {
        if count > MAX_POINTS || lines.len() > MAX_LINES {
            return;
        }
        if let PathEl::MoveTo(p) = el {
            if lines.last().is_some_and(|s| s.len() < 2) {
                lines.pop();
            }
            lines.push(vec![[p.x as f32, p.y as f32]]);
            count += 1;
        } else if let Some(line) = lines.last_mut() {
            let pt = match el {
                PathEl::LineTo(p) => [p.x as f32, p.y as f32],
                PathEl::ClosePath => line[0],
                _ => return,
            };
            if line.last() != Some(&pt) {
                line.push(pt);
                count += 1;
            }
        }
    });
    if count > MAX_POINTS || lines.len() > MAX_LINES {
        return Err(COMPLEX.into());
    }
    lines.retain(|s| s.len() > 1);
    if lines.is_empty() {
        return Err(EMPTY.into());
    }
    if lines.iter().flatten().flatten().any(|v| !v.is_finite()) {
        return Err("SVG 曲线坐标无效".into());
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn read(content: &str) -> Result<Lines, String> {
        import_svg(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200" viewBox="0 0 100 100" stroke="black" fill="none">{content}</svg>"#).as_bytes())
    }

    #[test]
    fn imports_our_own_ink_without_combining_lifts() {
        use crate::handwriting::{Document, Style};
        let doc = Document::new("永 A", Style::Fast).unwrap();
        let lines = import_svg(doc.svg().as_bytes()).unwrap();
        assert_eq!(lines.len(), doc.strokes.len());
        for (line, original) in lines.iter().zip(doc.strokes) {
            for (point, ink) in line.iter().zip(original) {
                let [x, y] = [point[0] * 25.4 / 96., point[1] * 25.4 / 96.];
                assert!((x - ink.1).abs() < 0.001 && (y - (297. - ink.0)).abs() < 0.001);
            }
        }
    }

    #[test]
    fn transformations_and_subpaths_keep_their_relationships() {
        let lines = read(r#"<g transform="translate(10 20)"><path transform="scale(2)" d="M1 2L1 2L4 2v4z M5 7l0 3"/></g><g opacity="0"><line x2="88"/></g>"#).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], [[24., 48.], [36., 48.], [36., 64.], [24., 48.]]);
        assert_eq!(lines[1], [[40., 68.], [40., 80.]]);
    }

    #[test]
    fn flatten_curves_shapes_and_references() {
        let lines = read(
            r##"<defs><rect id="box" width="10" height="5"/></defs>
            <use href="#box" x="5"/><circle cx="50" cy="50" r="45"/>
            <polygon points="1,1 2,3 4,5"/><polyline points="5,6 6,7"/>
            <path d="M0 0 Q10 20 20 0 C40 40 60 20 70 0 A10 10 0 0 0 90 0"/>"##,
        )
        .unwrap();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0][0], [10., 0.]);
        for line in &lines[..3] {
            assert_eq!(line.first(), line.last());
        }
        assert!(lines[1].len() > 36);
        assert!(lines[4].len() > 20);
        assert_eq!(lines[4].last(), Some(&[180., 0.]));
        assert!(
            lines
                .iter()
                .all(|line| line.windows(2).all(|p| p[0] != p[1]))
        );
    }

    #[test]
    fn errors_instead_of_partial_drawings() {
        for element in [
            "<text>abc</text>",
            "<image href='file.svg'/>",
            "<use href='external.svg'/>",
            "<clipPath/>",
            "<mask/>",
            "<foreignObject/>",
            "<path d='M0 0L8 4Z q3'/>",
            "<polyline points='0 1 2'/>",
            "<path d='M0 0L5 5' stroke-dasharray='2 4'/>",
        ] {
            assert!(
                read(&format!("<line x2='9'/>{element}")).is_err(),
                "{element}"
            );
        }
        assert!(read("").is_err());
        assert!(read("<line x2='5'/>").is_ok());
        assert!(read(&"<line x2='5'/>".repeat(MAX_LINES + 1)).is_err());
        assert!(import_svg(&vec![0; MAX_FILE + 1]).is_err());
    }
}
