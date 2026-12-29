//! Contours, rectangles and polygon offsets: the geometry of DB post-processing.
//!
//! DB (Differentiable Binarization) turns the detector's probability map into
//! text boxes with OpenCV and pyclipper calls. This file repeats them:
//!
//! * `find_contours` is `cv2.findContours(RETR_LIST, CHAIN_APPROX_NONE)` (Suzuki
//!   and Abe's border following, outer borders and hole borders alike). Only the
//!   convex hull of a contour is ever used, and the hull of every border pixel
//!   equals the hull of OpenCV's simplified chain;
//! * `min_area_rect` is `cv2.minAreaRect` by trying every hull edge;
//! * `fill_poly` is `cv2.fillPoly`, edges included;
//! * `offset_polygon` is Clipper's `ClipperOffset` with round joins, the library
//!   behind pyclipper, including its integer rounding of every offset point.

use std::f64::consts::PI;

/// `cv2.findContours` over a binary mask (non-zero is foreground), each contour
/// as the `(x, y)` pixels of its border.
pub(super) fn find_contours(mask: &[u8], width: usize, height: usize) -> Vec<Vec<(i32, i32)>> {
    // Clockwise from east, in (row, column) steps; counter-clockwise is backwards.
    const DIRS: [(isize, isize); 8] = [(0, 1), (1, 1), (1, 0), (1, -1), (0, -1), (-1, -1), (-1, 0), (-1, 1)];
    let stride = width + 2;
    let mut f = vec![0i32; stride * (height + 2)];
    for y in 0..height {
        for x in 0..width {
            f[(y + 1) * stride + x + 1] = i32::from(mask[y * width + x] != 0);
        }
    }
    let at = |row: usize, col: usize, dir: usize| -> usize {
        let (dr, dc) = DIRS[dir];
        (row as isize + dr) as usize * stride + (col as isize + dc) as usize
    };
    // The direction of `to` as seen from `from`, which are 8-neighbours.
    let dir_of = |from: (usize, usize), to: (usize, usize)| -> usize {
        let step = (to.0 as isize - from.0 as isize, to.1 as isize - from.1 as isize);
        DIRS.iter().position(|d| *d == step).unwrap_or(0)
    };
    let mut contours = Vec::new();
    let mut nbd = 1;
    for i in 1..=height {
        for j in 1..=width {
            let here = f[i * stride + j];
            if here == 0 {
                continue;
            }
            let start_dir = if here == 1 && f[i * stride + j - 1] == 0 {
                4 // an outer border, entered from the west
            } else if here >= 1 && f[i * stride + j + 1] == 0 {
                0 // a hole border, entered from the east
            } else {
                continue;
            };
            nbd += 1;
            // Step 3.1: the first non-zero neighbour clockwise from the entry.
            let Some(first) = (0..8).map(|t| (start_dir + t) % 8).find(|&d| f[at(i, j, d)] != 0) else {
                f[i * stride + j] = -nbd;
                contours.push(vec![(j as i32 - 1, i as i32 - 1)]);
                continue;
            };
            let first = ((i as isize + DIRS[first].0) as usize, (j as isize + DIRS[first].1) as usize);
            let (mut previous, mut current) = (first, (i, j));
            let mut points = Vec::new();
            loop {
                // Step 3.3: counter-clockwise from the neighbour after `previous`.
                let k = dir_of(current, previous);
                let mut east_was_zero = false;
                let mut next = previous;
                for t in 1..=8 {
                    let d = (k + 8 - t) % 8;
                    let index = at(current.0, current.1, d);
                    if f[index] != 0 {
                        next = (index / stride, index % stride);
                        break;
                    }
                    east_was_zero |= d == 0;
                }
                // Step 3.4: label the pixel.
                let cell = current.0 * stride + current.1;
                if east_was_zero {
                    f[cell] = -nbd;
                } else if f[cell] == 1 {
                    f[cell] = nbd;
                }
                points.push((current.1 as i32 - 1, current.0 as i32 - 1));
                // Step 3.5: back at the start pixel with the first neighbour next.
                if next == (i, j) && current == first {
                    break;
                }
                previous = current;
                current = next;
            }
            contours.push(points);
        }
    }
    contours
}

/// The convex hull of integer points, counter-clockwise, without collinear points.
pub(super) fn convex_hull(points: &[(i32, i32)]) -> Vec<(f64, f64)> {
    let mut sorted: Vec<(i64, i64)> = points.iter().map(|&(x, y)| (i64::from(x), i64::from(y))).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.len() < 3 {
        return sorted.into_iter().map(|(x, y)| (x as f64, y as f64)).collect();
    }
    let cross = |o: (i64, i64), a: (i64, i64), b: (i64, i64)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut hull: Vec<(i64, i64)> = Vec::new();
    // The lower chain left to right, then the upper chain back.
    let mut floor = 2;
    for &p in sorted.iter().chain(sorted.iter().rev().skip(1)) {
        while hull.len() >= floor && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0 {
            hull.pop();
        }
        hull.push(p);
        if p == sorted[sorted.len() - 1] && floor == 2 {
            floor = hull.len() + 1;
        }
    }
    hull.pop();
    hull.into_iter().map(|(x, y)| (x as f64, y as f64)).collect()
}

/// The smallest enclosing rectangle of a convex hull (`cv2.minAreaRect`): its
/// four corners as `cv2.boxPoints` would give them, as `f32`, and its shorter side.
pub(super) fn min_area_rect(hull: &[(f64, f64)]) -> ([[f32; 2]; 4], f32) {
    if hull.len() < 3 {
        // A point or a segment: no area, and the corners are the ends.
        let first = hull.first().copied().unwrap_or((0.0, 0.0));
        let last = hull.last().copied().unwrap_or(first);
        let corner = |p: (f64, f64)| [p.0 as f32, p.1 as f32];
        return ([corner(first), corner(last), corner(last), corner(first)], 0.0);
    }
    let mut best_area = f64::MAX;
    let mut best = ([(0.0, 0.0); 4], 0.0);
    for index in 0..hull.len() {
        let (a, b) = (hull[index], hull[(index + 1) % hull.len()]);
        let length = (b.0 - a.0).hypot(b.1 - a.1);
        let u = ((b.0 - a.0) / length, (b.1 - a.1) / length);
        let v = (-u.1, u.0);
        let (mut u_min, mut u_max, mut v_min, mut v_max) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in hull {
            let (pu, pv) = (p.0 * u.0 + p.1 * u.1, p.0 * v.0 + p.1 * v.1);
            u_min = u_min.min(pu);
            u_max = u_max.max(pu);
            v_min = v_min.min(pv);
            v_max = v_max.max(pv);
        }
        let area = (u_max - u_min) * (v_max - v_min);
        if area < best_area {
            let at = |pu: f64, pv: f64| (u.0 * pu + v.0 * pv, u.1 * pu + v.1 * pv);
            let corners = [at(u_min, v_min), at(u_max, v_min), at(u_max, v_max), at(u_min, v_max)];
            best_area = area;
            best = (corners, (u_max - u_min).min(v_max - v_min));
        }
    }
    let (corners, short) = best;
    (corners.map(|(x, y)| [x as f32, y as f32]), short as f32)
}

/// `cv::clipLine`: the part of a segment inside a `width` x `height` image, found
/// with OpenCV's own integer steps so the pixels drawn afterwards agree with it.
/// `None` when nothing of the segment is inside.
fn clip_line(width: i64, height: i64, from: (i64, i64), to: (i64, i64)) -> Option<((i64, i64), (i64, i64))> {
    let (right, bottom) = (width - 1, height - 1);
    let (mut x1, mut y1, mut x2, mut y2) = (from.0, from.1, to.0, to.1);
    let code =
        |x: i64, y: i64| i32::from(x < 0) + i32::from(x > right) * 2 + i32::from(y < 0) * 4 + i32::from(y > bottom) * 8;
    let (mut c1, mut c2) = (code(x1, y1), code(x2, y2));
    if c1 & c2 == 0 && c1 | c2 != 0 {
        if c1 & 12 != 0 {
            let a = if c1 < 8 { 0 } else { bottom };
            x1 += ((a - y1) as f64 * (x2 - x1) as f64 / (y2 - y1) as f64) as i64;
            y1 = a;
            c1 = i32::from(x1 < 0) + i32::from(x1 > right) * 2;
        }
        if c2 & 12 != 0 {
            let a = if c2 < 8 { 0 } else { bottom };
            x2 += ((a - y2) as f64 * (x2 - x1) as f64 / (y2 - y1) as f64) as i64;
            y2 = a;
            c2 = i32::from(x2 < 0) + i32::from(x2 > right) * 2;
        }
        if c1 & c2 == 0 && c1 | c2 != 0 {
            if c1 != 0 {
                let a = if c1 == 1 { 0 } else { right };
                y1 += ((a - x1) as f64 * (y2 - y1) as f64 / (x2 - x1) as f64) as i64;
                x1 = a;
                c1 = 0;
            }
            if c2 != 0 {
                let a = if c2 == 1 { 0 } else { right };
                y2 += ((a - x2) as f64 * (y2 - y1) as f64 / (x2 - x1) as f64) as i64;
                x2 = a;
                c2 = 0;
            }
        }
    }
    (c1 | c2 == 0).then_some(((x1, y1), (x2, y2)))
}

/// OpenCV's 8-connected line (`LineIterator`), calling `plot` for each pixel: from
/// the left end, one step along the longer axis each time and one along the other
/// whenever the error goes negative, so a tie steps late.
fn line(from: (i32, i32), to: (i32, i32), mut plot: impl FnMut(i32, i32)) {
    let (start, end) = if to.0 < from.0 { (to, from) } else { (from, to) };
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let (step_y, dy_len) = (if dy < 0 { -1 } else { 1 }, dy.abs());
    let y_major = dy_len > dx;
    let (major, minor) = if y_major { (dy_len, dx) } else { (dx, dy_len) };
    let (mut x, mut y, mut error) = (start.0, start.1, major - 2 * minor);
    for _ in 0..=major {
        plot(x, y);
        if y_major {
            y += step_y;
        } else {
            x += 1;
        }
        if error < 0 {
            error += 2 * major - 2 * minor;
            if y_major {
                x += 1;
            } else {
                y += step_y;
            }
        } else {
            error -= 2 * minor;
        }
    }
}

/// `cv2.fillPoly` of one polygon into a `width` x `height` mask of 0 and 1:
/// the inside by scan lines and the outline, so edge pixels count.
pub(super) fn fill_poly(points: &[(i32, i32)], width: usize, height: usize) -> Vec<u8> {
    let mut mask = vec![0u8; width * height];
    let mut set = |x: i32, y: i32| {
        if x >= 0 && y >= 0 && (x as usize) < width && (y as usize) < height {
            mask[y as usize * width + x as usize] = 1;
        }
    };
    let (top, bottom) = (points.iter().map(|p| p.1).min().unwrap_or(0), points.iter().map(|p| p.1).max().unwrap_or(0));
    for y in top.max(0)..=bottom.min(height as i32 - 1) {
        let mut crossings: Vec<f64> = Vec::new();
        for index in 0..points.len() {
            let (a, b) = (points[index], points[(index + 1) % points.len()]);
            if a.1 == b.1 || y < a.1.min(b.1) || y >= a.1.max(b.1) {
                continue;
            }
            crossings.push(f64::from(a.0) + f64::from(y - a.1) * f64::from(b.0 - a.0) / f64::from(b.1 - a.1));
        }
        crossings.sort_by(f64::total_cmp);
        for pair in crossings.as_chunks::<2>().0 {
            for x in (pair[0].ceil() as i32)..=(pair[1].floor() as i32) {
                set(x, y);
            }
        }
    }
    for index in 0..points.len() {
        let (a, b) = (points[index], points[(index + 1) % points.len()]);
        let clipped =
            clip_line(width as i64, height as i64, (i64::from(a.0), i64::from(a.1)), (i64::from(b.0), i64::from(b.1)));
        if let Some((from, to)) = clipped {
            line((from.0 as i32, from.1 as i32), (to.0 as i32, to.1 as i32), &mut set);
        }
    }
    mask
}

/// Clipper's `Round`: half away from zero.
fn round(value: f64) -> i64 {
    value.round() as i64
}

/// Clipper's polygon area (positive when counter-clockwise with y up).
fn clipper_area(path: &[(i64, i64)]) -> f64 {
    if path.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut previous = path[path.len() - 1];
    for &point in path {
        sum += (previous.0 as f64 + point.0 as f64) * (previous.1 as f64 - point.1 as f64);
        previous = point;
    }
    -sum * 0.5
}

/// `ClipperOffset(JT_ROUND, ET_CLOSEDPOLYGON).Execute(delta)` for one polygon,
/// with pyclipper's defaults (arc tolerance 0.25): the polygon grown by `delta`,
/// rounded corners drawn as arcs, every point rounded to an integer.
pub(super) fn offset_polygon(path: &[(i64, i64)], delta: f64) -> Vec<(i64, i64)> {
    let mut source: Vec<(i64, i64)> = Vec::with_capacity(path.len());
    for &point in path {
        if source.last() != Some(&point) {
            source.push(point);
        }
    }
    while source.len() > 1 && source.first() == source.last() {
        source.pop();
    }
    if source.len() < 3 || delta <= 0.0 {
        return source;
    }
    if clipper_area(&source) < 0.0 {
        source.reverse();
    }
    let count = source.len();
    let normals: Vec<(f64, f64)> = (0..count)
        .map(|i| {
            let (a, b) = (source[i], source[(i + 1) % count]);
            if a == b {
                return (0.0, 0.0);
            }
            let (dx, dy) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
            let scale = 1.0 / dx.hypot(dy);
            (dy * scale, -(dx * scale))
        })
        .collect();
    const ARC_TOLERANCE: f64 = 0.25;
    let y = if ARC_TOLERANCE > delta * 0.25 { delta * 0.25 } else { ARC_TOLERANCE };
    let steps = (PI / (1.0 - y / delta).acos()).min(delta * PI);
    let (sin, cos) = ((2.0 * PI / steps).sin(), (2.0 * PI / steps).cos());
    let steps_per_rad = steps / (2.0 * PI);
    let mut out = Vec::new();
    let mut k = count - 1;
    for j in 0..count {
        let (nk, nj) = (normals[k], normals[j]);
        let point = source[j];
        let moved = |n: (f64, f64)| (round(point.0 as f64 + n.0 * delta), round(point.1 as f64 + n.1 * delta));
        let sin_a = (nk.0 * nj.1 - nj.0 * nk.1).clamp(-1.0, 1.0);
        let near_straight = (sin_a * delta).abs() < 1.0;
        let cos_a = nk.0 * nj.0 + nj.1 * nk.1;
        if near_straight && cos_a > 0.0 {
            out.push(moved(nk));
        } else if sin_a * delta < 0.0 {
            out.push(moved(nk));
            out.push(point);
            out.push(moved(nj));
        } else {
            let angle = sin_a.atan2(nk.0 * nj.0 + nk.1 * nj.1);
            let arc = ((steps_per_rad * angle.abs()).round() as i64).max(1);
            let (mut x, mut yy) = nk;
            for _ in 0..arc {
                out.push((round(point.0 as f64 + x * delta), round(point.1 as f64 + yy * delta)));
                let previous_x = x;
                x = x * cos - sin * yy;
                yy = previous_x * sin + yy * cos;
            }
            out.push(moved(nj));
        }
        k = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_solid_block_has_one_outer_border() {
        let mut mask = vec![0u8; 8 * 6];
        for y in 1..4 {
            for x in 2..6 {
                mask[y * 8 + x] = 1;
            }
        }
        let contours = find_contours(&mask, 8, 6);
        assert_eq!(contours.len(), 1);
        let hull = convex_hull(&contours[0]);
        assert_eq!(hull, vec![(2.0, 1.0), (5.0, 1.0), (5.0, 3.0), (2.0, 3.0)]);
    }

    #[test]
    fn a_ring_has_an_outer_and_a_hole_border() {
        let mut mask = vec![0u8; 9 * 9];
        for y in 1..8 {
            for x in 1..8 {
                mask[y * 9 + x] = u8::from(!(3..6).contains(&x) || !(3..6).contains(&y));
            }
        }
        assert_eq!(find_contours(&mask, 9, 9).len(), 2);
    }

    #[test]
    fn the_smallest_rectangle_of_a_tilted_square_is_the_square() {
        let hull = convex_hull(&[(5, 0), (10, 5), (5, 10), (0, 5)]);
        let (corners, short) = min_area_rect(&hull);
        assert!((short - 50f32.sqrt()).abs() < 1e-4, "{short}");
        let mut xs: Vec<f32> = corners.iter().map(|c| c[0]).collect();
        xs.sort_by(f32::total_cmp);
        assert!((xs[0] - 0.0).abs() < 1e-4 && (xs[3] - 10.0).abs() < 1e-4);
    }

    #[test]
    fn fill_poly_includes_the_outline() {
        let mask = fill_poly(&[(1, 1), (4, 1), (4, 3), (1, 3)], 6, 5);
        let filled: usize = mask.iter().map(|&v| usize::from(v)).sum();
        assert_eq!(filled, 4 * 3);
    }

    #[test]
    fn offsetting_a_rectangle_grows_it_by_the_distance_on_every_side() {
        let grown = offset_polygon(&[(10, 10), (110, 10), (110, 30), (10, 30)], 5.0);
        let (min_x, max_x) = (grown.iter().map(|p| p.0).min().unwrap(), grown.iter().map(|p| p.0).max().unwrap());
        let (min_y, max_y) = (grown.iter().map(|p| p.1).min().unwrap(), grown.iter().map(|p| p.1).max().unwrap());
        assert_eq!((min_x, max_x, min_y, max_y), (5, 115, 5, 35));
    }
}
