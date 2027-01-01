//! PNG/JPEG to single-pen paths. Coordinates are pixel edges, x right, y down.
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

type Path = Vec<[f32; 2]>;
const MAX_PATHS: usize = 4_000;
const MAX_VERTICES: usize = 24_000;
const COMPLEX: &str = "图片细节过多，请降低分辨率、调节阈值或换用简洁的线稿";
const LARGE: &str = "图片过大，请缩小至单边 8192 像素以内、总计 1600 万像素以内";

/// Darker pixels are ink. A larger threshold includes lighter tones.
/// Preserve white paper at the top of the range, including transparent PNGs.
pub fn trace(bytes: &[u8], threshold: u8, hatch: bool) -> Result<Vec<Path>, String> {
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("图片超过 32 MB，请压缩后再导入".into());
    }
    let Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg)) = image::guess_format(bytes) else {
        return Err("请选择 PNG 或 JPEG 图片".into());
    };
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(160 * 1024 * 1024);
    reader.limits(limits);
    let error = |e| match e {
        image::ImageError::Limits(_) => LARGE,
        _ => "无法解码图片，请检查文件是否完整",
    };
    let mut decoder = reader.into_decoder().map_err(error)?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 16_000_000 {
        return Err(LARGE.into());
    }
    let orientation = decoder.orientation().map_err(error)?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(error)?;
    img.apply_orientation(orientation);
    let gray = img.into_luma_alpha8();
    let w = gray.width() as usize;
    let ink: Vec<bool> = gray
        .pixels()
        .map(|p| {
            let [l, a] = p.0;
            let darkness = (u16::from(255 - l) * u16::from(a) + 127) / 255;
            255 - darkness <= u16::from(threshold.min(254))
        })
        .collect();
    drop(gray);
    if !ink.contains(&true) {
        return Err("未找到深色图形，请提高灰度阈值或更换图片".into());
    }
    if hatch {
        scanlines(&ink, w)
    } else {
        contours(&ink, w)
    }
}

/// Alternate both the order and direction of the runs. Each white interval
/// splits the line, so the pen never draws across a hole.
fn scanlines(ink: &[bool], w: usize) -> Result<Vec<Path>, String> {
    let top = ink.iter().position(|&b| b).unwrap() / w;
    let bottom = ink.iter().rposition(|&b| b).unwrap() / w + 1;
    let pitch = (bottom - top).div_ceil(400);
    let mut paths = Vec::new();
    let mut reverse = false;
    for start in (top..bottom).step_by(pitch) {
        let end = (start + pitch).min(bottom);
        // Prefer the middle row. If it's empty, retain thin isolated marks.
        let Some(y) = (start..end)
            .filter(|&y| ink[y * w..(y + 1) * w].contains(&true))
            .min_by_key(|y| y.abs_diff((start + end) / 2))
        else {
            continue;
        };
        let row = &ink[y * w..(y + 1) * w];
        let cy = y as f32 + 0.5;
        let first = paths.len();
        let mut x = 0;
        while x < w {
            if !row[x] {
                x += 1;
                continue;
            }
            let a = x;
            while x < w && row[x] {
                x += 1;
            }
            if paths.len() >= MAX_PATHS {
                return Err(COMPLEX.into());
            }
            let mut line = vec![[a as f32, cy], [x as f32, cy]];
            if reverse {
                line.reverse();
            }
            paths.push(line);
        }
        if reverse {
            paths[first..].reverse();
        }
        reverse = !reverse;
    }
    Ok(paths)
}

fn contours(ink: &[bool], w: usize) -> Result<Vec<Path>, String> {
    let h = ink.len() / w;
    let stride = w + 1;
    // At each grid vertex store a bit per outgoing edge (east, south, west,
    // north). All borders keep ink on the right, including the rims of holes.
    let mut edges = vec![0u8; stride * (h + 1)];
    for (y, row) in ink.chunks_exact(w).enumerate() {
        for (x, &dark) in row.iter().enumerate() {
            if !dark {
                continue;
            }
            let i = y * stride + x;
            if y == 0 || !ink[(y - 1) * w + x] {
                edges[i] |= 1;
            }
            if x + 1 == w || !row[x + 1] {
                edges[i + 1] |= 2;
            }
            if y + 1 == h || !ink[(y + 1) * w + x] {
                edges[i + 1 + stride] |= 4;
            }
            if x == 0 || !row[x - 1] {
                edges[i + stride] |= 8;
            }
        }
    }
    let point = |v: usize| [(v % stride) as f32, (v / stride) as f32];
    let mut paths = Vec::new();
    let mut vertices = 0;
    for seed in 0..edges.len() {
        while edges[seed] != 0 {
            if paths.len() >= MAX_PATHS {
                return Err(COMPLEX.into());
            }
            let mut path = vec![point(seed)];
            let mut at = seed;
            let mut dir = edges[seed].trailing_zeros();
            loop {
                edges[at] &= !(1 << dir);
                at = match dir {
                    0 => at + 1,
                    1 => at + stride,
                    2 => at - 1,
                    _ => at - stride,
                };
                if at == seed {
                    break;
                }
                // Right first separates dark islands touching at a corner.
                let next = [(dir + 1) % 4, dir, (dir + 3) % 4]
                    .into_iter()
                    .find(|&d| edges[at] & (1 << d) != 0)
                    .ok_or("轮廓未闭合，请更换图片")?;
                if next != dir {
                    path.push(point(at));
                    if path.len() > 200_000 {
                        return Err(COMPLEX.into());
                    }
                }
                dir = next;
            }
            path.push(point(seed));
            let simple = simplify(&path);
            vertices += simple.len();
            if vertices > MAX_VERTICES {
                return Err(COMPLEX.into());
            }
            paths.push(simple);
        }
    }
    Ok(paths)
}

/// Remove sub-pixel staircase corners with a bounded-depth Douglas–Peucker
/// pass. Small shapes keep exact corners, even in a large source image.
fn simplify(path: &[[f32; 2]]) -> Path {
    fn reduce(path: &[[f32; 2]], tol2: f32, depth: u8, out: &mut Path) {
        let [x, y] = path[0];
        let [u, v] = path[path.len() - 1];
        let (dx, dy) = (u - x, v - y);
        let denom = (dx * dx + dy * dy).max(1.);
        let mut far = 0;
        let mut limit = tol2;
        for (i, &[a, b]) in path.iter().enumerate().skip(1).take(path.len() - 2) {
            let t = (((a - x) * dx + (b - y) * dy) / denom).clamp(0., 1.);
            let d2 = (a - x - t * dx).powi(2) + (b - y - t * dy).powi(2);
            if d2 > limit {
                far = i;
                limit = d2;
            }
        }
        if far == 0 {
            out.push([u, v]);
        } else if depth == 0 {
            out.extend_from_slice(&path[1..]);
        } else {
            reduce(&path[..=far], tol2, depth - 1, out);
            reduce(&path[far..], tol2, depth - 1, out);
        }
    }
    let [x, y] = path[0];
    let extent = path
        .iter()
        .map(|&[a, b]| (a - x).abs().max((b - y).abs()))
        .fold(0.0, f32::max);
    let mut result = vec![path[0]];
    reduce(path, (extent / 200.).min(0.85).powi(2), 20, &mut result);
    if result.len() < 4 {
        path.to_vec()
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GrayImage, Rgba, RgbaImage};

    fn bytes(img: DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut file = Cursor::new(Vec::new());
        img.write_to(&mut file, format).unwrap();
        file.into_inner()
    }

    #[test]
    fn png_composites_alpha_on_white_before_thresholding() {
        let mut image = RgbaImage::new(4, 1);
        image.put_pixel(0, 0, Rgba([0, 0, 0, 128]));
        image.put_pixel(1, 0, Rgba([255; 4]));
        image.put_pixel(3, 0, Rgba([0, 0, 0, 255]));
        let file = bytes(image.into(), ImageFormat::Png);
        assert_eq!(
            trace(&file, 126, true).unwrap(),
            [vec![[3., 0.5], [4., 0.5]]]
        );
        assert_eq!(trace(&file, 127, true).unwrap().len(), 2);
        assert_eq!(trace(&file, 255, false).unwrap().len(), 2);
    }

    #[test]
    fn jpeg_rectangle_has_four_corners_and_one_closure() {
        let file = bytes(GrayImage::new(24, 16).into(), ImageFormat::Jpeg);
        let paths = trace(&file, 127, false).unwrap();
        assert_eq!(
            paths,
            [vec![[0., 0.], [24., 0.], [24., 16.], [0., 16.], [0., 0.]]]
        );
    }

    #[test]
    fn all_small_masks_close_and_conserve_signed_area() {
        for bits in 1u32..512 {
            let ink: Vec<bool> = (0..9).map(|n| (bits & (1 << n)) != 0).collect();
            let paths = contours(&ink, 3).unwrap();
            let mut twice_area = 0.;
            for path in paths {
                assert!(path.len() >= 4);
                assert_eq!(path.first(), path.last());
                for pair in path.windows(2) {
                    let [x, y] = pair[0];
                    let [a, b] = pair[1];
                    assert_ne!([x, y], [a, b]);
                    twice_area += x * b - y * a;
                }
            }
            assert_eq!(twice_area, 2. * bits.count_ones() as f32);
        }
        assert_eq!(contours(&[true, false, false, true], 2).unwrap().len(), 2);
        let dark = [true; 9];
        let mut ring = dark;
        ring[4] = false;
        assert_eq!(contours(&ring, 3).unwrap().len(), 2);
    }

    #[test]
    fn alternating_hatches_preserve_holes() {
        let mut ring = [true; 9];
        ring[4] = false;
        assert_eq!(
            scanlines(&ring, 3).unwrap(),
            [
                vec![[0., 0.5], [3., 0.5]],
                vec![[3., 1.5], [2., 1.5]],
                vec![[1., 1.5], [0., 1.5]],
                vec![[0., 2.5], [3., 2.5]],
            ]
        );
    }

    #[test]
    fn long_staircase_is_simplified_and_not_collapsed() {
        let ink: Vec<bool> = (0..256 * 256).map(|i| i % 256 <= i / 256).collect();
        let paths = contours(&ink, 256).unwrap();
        assert_eq!(paths.len(), 1);
        assert!((4..10).contains(&paths[0].len()));
        assert_eq!(paths[0].first(), paths[0].last());
    }

    #[test]
    fn invalid_blank_huge_or_complex_input_is_not_silently_truncated() {
        let empty = bytes(RgbaImage::new(1, 1).into(), ImageFormat::Png);
        assert!(trace(&empty, 255, false).is_err());
        assert!(trace(b"invalid", 128, true).is_err());
        assert!(trace(&empty[..10], 128, true).is_err());
        let huge = bytes(GrayImage::new(8193, 1).into(), ImageFormat::Png);
        assert_eq!(trace(&huge, 128, false).unwrap_err(), LARGE);
        let noise: Vec<bool> = (0..101 * 101).map(|i| i % 2 == 0).collect();
        assert_eq!(contours(&noise, 101).unwrap_err(), COMPLEX);
        assert_eq!(scanlines(&noise, 101).unwrap_err(), COMPLEX);
    }
}
