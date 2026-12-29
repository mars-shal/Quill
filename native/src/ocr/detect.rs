//! Text detection: RapidOCR's page preparation, the DB detector's input and
//! its post-processing into text boxes, reading order, and the line crops.
//!
//! Every constant is the one `rapidocr/config.yaml` ships for PP-OCRv6 small
//! (`limit_side_len` 736, `thresh` 0.3, `box_thresh` 0.5, `unclip_ratio` 1.6,
//! `use_dilation`, `score_mode` fast, `min_side_len` 30, `max_side_len` 2000,
//! `min_height` 30, `width_height_ratio` 8).

use super::mat::{Mat, perspective_transform};
use super::shape::{convex_hull, fill_poly, find_contours, min_area_rect, offset_polygon};

const LIMIT_SIDE: f64 = 736.0;
const THRESH: f32 = 0.3;
const BOX_THRESH: f64 = 0.5;
const MAX_CANDIDATES: usize = 1000;
const UNCLIP_RATIO: f64 = 1.6;
const MIN_SIZE: f32 = 3.0;
const MIN_SIDE: usize = 30;
const MAX_SIDE: usize = 2000;
const MIN_HEIGHT: usize = 30;
const WIDTH_HEIGHT_RATIO: usize = 8;
/// Boxes whose top-left corners are within this many pixels vertically share a line.
const SAME_LINE: f32 = 10.0;

/// A text box in the detector's image: corners clockwise from the top left.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Detected {
    pub quad: [[f32; 2]; 4],
    pub score: f64,
}

/// `int(round(value / 32) * 32)`: Python's round, halves to even.
fn multiple_of_32(value: usize) -> usize {
    ((value as f64 / 32.0).round_ties_even() * 32.0) as usize
}

/// `resize_image_within_bounds`: the page shrunk to at most 2000 pixels a side
/// and grown to at least 30, each side rounded to a multiple of 32, with the
/// factors that undo it (original over resized, height then width).
pub(super) fn fit_page(page: &Mat) -> Result<(Mat, f64, f64), String> {
    let (mut mat, mut ratio_h, mut ratio_w) = (page.clone(), 1.0, 1.0);
    let rescale = |mat: &Mat, ratio: f64| -> Result<(Mat, f64, f64), String> {
        let height = multiple_of_32((mat.height as f64 * ratio) as usize);
        let width = multiple_of_32((mat.width as f64 * ratio) as usize);
        if height == 0 || width == 0 {
            return Err("the page is too small to read".into());
        }
        Ok((mat.resize(width, height), mat.height as f64 / height as f64, mat.width as f64 / width as f64))
    };
    if mat.height.max(mat.width) > MAX_SIDE {
        let ratio = MAX_SIDE as f64 / mat.height.max(mat.width) as f64;
        (mat, ratio_h, ratio_w) = rescale(&mat, ratio)?;
    }
    if mat.height.min(mat.width) < MIN_SIDE {
        let ratio = MIN_SIDE as f64 / mat.height.min(mat.width) as f64;
        (mat, ratio_h, ratio_w) = rescale(&mat, ratio)?;
    }
    Ok((mat, ratio_h, ratio_w))
}

/// `apply_vertical_padding`: a strip too short or too wide for the detector gets
/// black rows above and below. Returns the image and the rows added on top.
pub(super) fn pad_strip(mat: &Mat) -> (Mat, usize) {
    if mat.height <= MIN_HEIGHT || mat.width as f64 / mat.height as f64 > WIDTH_HEIGHT_RATIO as f64 {
        let new_height = (mat.width / WIDTH_HEIGHT_RATIO).max(MIN_HEIGHT) * 2;
        let rows = new_height.abs_diff(mat.height) / 2;
        return (mat.with_black_rows(rows), rows);
    }
    (mat.clone(), 0)
}

/// `DetPreProcess`: the page resized so its short side reaches 736 (never
/// shrunk), both sides multiples of 32, scaled to -1..1, channels first.
/// Returns the tensor data with its height and width.
pub(super) fn input_tensor(mat: &Mat) -> Result<(Vec<f32>, usize, usize), String> {
    let (h, w) = (mat.height, mat.width);
    let ratio = if (h.min(w) as f64) < LIMIT_SIDE { LIMIT_SIDE / h.min(w) as f64 } else { 1.0 };
    let height = multiple_of_32((h as f64 * ratio) as usize);
    let width = multiple_of_32((w as f64 * ratio) as usize);
    if height == 0 || width == 0 {
        return Err("the page is too small to read".into());
    }
    let resized = mat.resize(width, height);
    let scale = (1.0f64 / 255.0) as f32;
    let mut data = vec![0f32; 3 * height * width];
    for (i, pixel) in resized.data.as_chunks::<3>().0.iter().enumerate() {
        for (c, &sample) in pixel.iter().enumerate() {
            data[c * height * width + i] = ((f64::from(f32::from(sample) * scale) - 0.5) / 0.5) as f32;
        }
    }
    Ok((data, height, width))
}

/// `cv2.dilate` with a 2x2 block of ones.
fn dilate_2x2(mask: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0u8; mask.len()];
    for y in 0..height {
        for x in 0..width {
            let mut value = mask[y * width + x];
            if x > 0 {
                value = value.max(mask[y * width + x - 1]);
            }
            if y > 0 {
                value = value.max(mask[(y - 1) * width + x]);
                if x > 0 {
                    value = value.max(mask[(y - 1) * width + x - 1]);
                }
            }
            out[y * width + x] = value;
        }
    }
    out
}

/// `get_mini_boxes`: the smallest rectangle around some points, its corners
/// ordered top left, top right, bottom right, bottom left, and its short side.
fn mini_box(points: &[(i32, i32)]) -> ([[f32; 2]; 4], f32) {
    let (corners, short) = min_area_rect(&convex_hull(points));
    let mut sorted = corners;
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let (first, fourth) = if sorted[1][1] > sorted[0][1] { (0, 1) } else { (1, 0) };
    let (second, third) = if sorted[3][1] > sorted[2][1] { (2, 3) } else { (3, 2) };
    ([sorted[first], sorted[second], sorted[third], sorted[fourth]], short)
}

/// `box_score_fast`: the mean probability inside the box.
fn box_score(pred: &[f32], width: usize, height: usize, quad: &[[f32; 2]; 4]) -> f64 {
    let bound = |values: [f32; 4], max: usize, up: bool| -> usize {
        let extreme = if up {
            values.iter().copied().fold(f32::MIN, f32::max).ceil()
        } else {
            values.iter().copied().fold(f32::MAX, f32::min).floor()
        };
        (extreme as i64).clamp(0, max as i64 - 1) as usize
    };
    let xs = quad.map(|p| p[0]);
    let ys = quad.map(|p| p[1]);
    let (xmin, xmax) = (bound(xs, width, false), bound(xs, width, true));
    let (ymin, ymax) = (bound(ys, height, false), bound(ys, height, true));
    let (box_w, box_h) = (xmax - xmin + 1, ymax - ymin + 1);
    let shifted: Vec<(i32, i32)> =
        quad.iter().map(|p| ((p[0] - xmin as f32) as i32, (p[1] - ymin as f32) as i32)).collect();
    let mask = fill_poly(&shifted, box_w, box_h);
    let (mut sum, mut count) = (0.0f64, 0usize);
    for y in 0..box_h {
        for x in 0..box_w {
            if mask[y * box_w + x] != 0 {
                sum += f64::from(pred[(ymin + y) * width + xmin + x]);
                count += 1;
            }
        }
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

/// `unclip`: the box grown by `area * 1.6 / perimeter`, as the contour of the
/// grown polygon.
fn unclip(quad: &[[f32; 2]; 4]) -> Vec<(i32, i32)> {
    let points: Vec<[f64; 2]> = quad.iter().map(|p| [f64::from(p[0]), f64::from(p[1])]).collect();
    let mut area = 0.0;
    let mut length = 0.0;
    for i in 0..4 {
        let (a, b) = (points[i], points[(i + 1) % 4]);
        area += a[0] * b[1] - b[0] * a[1];
        length += (b[0] - a[0]).hypot(b[1] - a[1]);
    }
    let distance = area.abs() / 2.0 * UNCLIP_RATIO / length;
    // pyclipper takes integers: floats are truncated toward zero.
    let path: Vec<(i64, i64)> = quad.iter().map(|p| (p[0] as i64, p[1] as i64)).collect();
    offset_polygon(&path, distance).into_iter().map(|(x, y)| (x as i32, y as i32)).collect()
}

/// `order_points_clockwise`: top left, top right, bottom right, bottom left.
fn clockwise(points: &[[i32; 2]; 4]) -> [[f32; 2]; 4] {
    let mut by_x = *points;
    by_x.sort_by_key(|p| p[0]);
    let mut left = [by_x[0], by_x[1]];
    left.sort_by_key(|p| p[1]);
    let mut right = [by_x[2], by_x[3]];
    right.sort_by_key(|p| p[1]);
    [left[0], right[0], right[1], left[1]].map(|p| [p[0] as f32, p[1] as f32])
}

/// `DBPostProcess`: text boxes in a `dest_width` x `dest_height` image from the
/// detector's probability map (`width` x `height`).
pub(super) fn boxes_from_map(
    pred: &[f32],
    width: usize,
    height: usize,
    dest_width: usize,
    dest_height: usize,
) -> Vec<Detected> {
    let segmentation: Vec<u8> = pred.iter().map(|&p| u8::from(p > THRESH)).collect();
    let mask = dilate_2x2(&segmentation, width, height);
    let mut found = Vec::new();
    // OpenCV lists the contours last found first; the candidate cap keeps the first 1000 of that.
    for contour in find_contours(&mask, width, height).iter().rev().take(MAX_CANDIDATES) {
        let (quad, short) = mini_box(contour);
        if short < MIN_SIZE {
            continue;
        }
        let score = box_score(pred, width, height, &quad);
        if BOX_THRESH > score {
            continue;
        }
        let (grown, short) = mini_box(&unclip(&quad));
        if short < MIN_SIZE + 2.0 {
            continue;
        }
        let scaled = grown.map(|p| {
            let x = (p[0] / width as f32 * dest_width as f32).round_ties_even().clamp(0.0, dest_width as f32);
            let y = (p[1] / height as f32 * dest_height as f32).round_ties_even().clamp(0.0, dest_height as f32);
            [x as i32, y as i32]
        });
        let mut quad = clockwise(&scaled);
        for p in &mut quad {
            p[0] = p[0].clamp(0.0, dest_width as f32 - 1.0).trunc();
            p[1] = p[1].clamp(0.0, dest_height as f32 - 1.0).trunc();
        }
        let norm = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) as i32;
        if norm(quad[0], quad[1]) <= 3 || norm(quad[0], quad[3]) <= 3 {
            continue;
        }
        found.push(Detected { quad, score });
    }
    found
}

/// `TextDetector.sorted_boxes`: top to bottom, and left to right within a line.
pub(super) fn reading_order(mut boxes: Vec<Detected>) -> Vec<Detected> {
    boxes.sort_by(|a, b| a.quad[0][1].total_cmp(&b.quad[0][1]));
    let mut line = 0usize;
    let mut keyed: Vec<(usize, Detected)> = Vec::with_capacity(boxes.len());
    for detected in boxes {
        if let Some((_, previous)) = keyed.last()
            && detected.quad[0][1] - previous.quad[0][1] >= SAME_LINE
        {
            line += 1;
        }
        keyed.push((line, detected));
    }
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.quad[0][0].total_cmp(&b.1.quad[0][0])));
    keyed.into_iter().map(|(_, detected)| detected).collect()
}

/// `get_rotate_crop_image`: the box straightened into a rectangle, turned a
/// quarter when it is much taller than wide.
pub(super) fn crop(img: &Mat, quad: &[[f32; 2]; 4]) -> Result<Mat, String> {
    let norm = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
    let width = norm(quad[0], quad[1]).max(norm(quad[2], quad[3])) as usize;
    let height = norm(quad[0], quad[3]).max(norm(quad[1], quad[2])) as usize;
    if width == 0 || height == 0 {
        return Err("a text box has no area".into());
    }
    let source = quad.map(|p| [f64::from(p[0]), f64::from(p[1])]);
    let (w, h) = (width as f64, height as f64);
    let standard = [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]];
    let to_source = perspective_transform(&standard, &source).ok_or("a text box is degenerate")?;
    let warped = img.warp_perspective(&to_source, width, height);
    Ok(if height as f64 / width as f64 >= 1.5 { warped.rotated_90_ccw() } else { warped })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sides_round_to_multiples_of_32_with_halves_to_even() {
        assert_eq!(multiple_of_32(2000), 1984); // 62.5 rounds to 62
        assert_eq!(multiple_of_32(1414), 1408);
        assert_eq!(multiple_of_32(48), 64); // 1.5 rounds to 2
        assert_eq!(multiple_of_32(16), 0); // 0.5 rounds to 0
    }

    #[test]
    fn a_page_is_fitted_like_rapidocr() {
        let (fitted, ratio_h, ratio_w) = fit_page(&Mat::zeros(1654, 2339)).unwrap();
        assert_eq!((fitted.width, fitted.height), (1408, 1984));
        assert!((ratio_h - 2339.0 / 1984.0).abs() < 1e-12 && (ratio_w - 1654.0 / 1408.0).abs() < 1e-12);
        let (small, ..) = fit_page(&Mat::zeros(1100, 640)).unwrap();
        assert_eq!((small.width, small.height), (1100, 640));
        let (thin, ..) = fit_page(&Mat::zeros(400, 20)).unwrap();
        assert_eq!((thin.width, thin.height), (608, 32));
    }

    #[test]
    fn a_short_or_wide_strip_is_padded_top_and_bottom() {
        let (padded, rows) = pad_strip(&Mat::zeros(400, 20));
        // new height = max(400 / 8, 30) * 2 = 100; (100 - 20) / 2 rows on each side
        assert_eq!((rows, padded.height), (40, 100));
        let (same, rows) = pad_strip(&Mat::zeros(100, 100));
        assert_eq!((rows, same.height), (0, 100));
    }

    #[test]
    fn reading_order_groups_lines_and_goes_left_to_right() {
        let at =
            |x: f32, y: f32| Detected { quad: [[x, y], [x + 5.0, y], [x + 5.0, y + 5.0], [x, y + 5.0]], score: 1.0 };
        let ordered = reading_order(vec![at(50.0, 31.0), at(10.0, 50.0), at(5.0, 30.0), at(20.0, 5.0)]);
        let corners: Vec<(f32, f32)> = ordered.iter().map(|d| (d.quad[0][0], d.quad[0][1])).collect();
        assert_eq!(corners, vec![(20.0, 5.0), (5.0, 30.0), (50.0, 31.0), (10.0, 50.0)]);
    }
}
