//! The OpenCV operations RapidOCR's pipeline uses, on 8-bit three-channel images.
//!
//! RapidOCR reads pictures with OpenCV, so its models see BGR pixels resized,
//! warped and rotated by OpenCV's routines. Each function here repeats one of
//! them closely enough that the models get the same input: `resize` is
//! `INTER_LINEAR` with OpenCV's 11-bit fixed-point weights, `warp_perspective` is
//! `INTER_CUBIC` with `BORDER_REPLICATE` and OpenCV's 1/32-pixel source
//! coordinates, and the rest only move pixels.

use quill_core::ocr::Image;

/// An 8-bit image of interleaved blue, green and red samples.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mat {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// One output sample's two source samples and their weights (out of 2048).
struct Tap {
    first: usize,
    second: usize,
    weight_first: i64,
    weight_second: i64,
}

/// `cv2.resize`'s linear taps along one axis.
fn taps(source: usize, target: usize) -> Vec<Tap> {
    let scale = source as f64 / target as f64;
    (0..target)
        .map(|index| {
            let mut position = ((index as f64 + 0.5) * scale - 0.5) as f32;
            let mut first = position.floor() as i64;
            position -= first as f32;
            if first < 0 {
                first = 0;
                position = 0.0;
            }
            let first = (first as usize).min(source - 1);
            Tap {
                first,
                second: (first + 1).min(source - 1),
                weight_first: i64::from(((1.0 - position) * 2048.0).round_ties_even() as i32),
                weight_second: i64::from((position * 2048.0).round_ties_even() as i32),
            }
        })
        .collect()
}

/// The cubic convolution weights (a = -0.75) of OpenCV's 32-step lookup table.
fn cubic_table() -> [[f32; 4]; 32] {
    const A: f32 = -0.75;
    let mut table = [[0.0; 4]; 32];
    for (step, row) in table.iter_mut().enumerate() {
        let x = step as f32 / 32.0;
        row[0] = ((A * (x + 1.0) - 5.0 * A) * (x + 1.0) + 8.0 * A) * (x + 1.0) - 4.0 * A;
        row[1] = ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0;
        row[2] = ((A + 2.0) * (1.0 - x) - (A + 3.0)) * (1.0 - x) * (1.0 - x) + 1.0;
        row[3] = 1.0 - row[0] - row[1] - row[2];
    }
    table
}

impl Mat {
    pub fn zeros(width: usize, height: usize) -> Self {
        Self { width, height, data: vec![0; width * height * 3] }
    }

    /// `cv2.cvtColor(RGB2BGR)` of a picture.
    pub fn from_rgb(image: &Image) -> Self {
        let mut data = image.rgb.clone();
        data.as_chunks_mut::<3>().0.iter_mut().for_each(|pixel| pixel.swap(0, 2));
        Self { width: image.width as usize, height: image.height as usize, data }
    }

    fn at(&self, x: usize, y: usize) -> &[u8] {
        let start = (y * self.width + x) * 3;
        &self.data[start..start + 3]
    }

    /// `cv2.resize(img, (width, height))` with the default `INTER_LINEAR`.
    pub fn resize(&self, width: usize, height: usize) -> Self {
        if width == self.width && height == self.height {
            return self.clone();
        }
        let columns = taps(self.width, width);
        let rows = taps(self.height, height);
        let mut out = Self::zeros(width, height);
        let mut line = vec![0i64; width * 3 * 2];
        for (y, row) in rows.iter().enumerate() {
            for (slot, source_y) in [row.first, row.second].into_iter().enumerate() {
                for (x, tap) in columns.iter().enumerate() {
                    let (left, right) = (self.at(tap.first, source_y), self.at(tap.second, source_y));
                    for c in 0..3 {
                        line[slot * width * 3 + x * 3 + c] =
                            i64::from(left[c]) * tap.weight_first + i64::from(right[c]) * tap.weight_second;
                    }
                }
            }
            let (top, bottom) = line.split_at(width * 3);
            for (i, out_sample) in out.data[y * width * 3..(y + 1) * width * 3].iter_mut().enumerate() {
                let value = top[i] * row.weight_first + bottom[i] * row.weight_second;
                *out_sample = ((value + (1 << 21)) >> 22).clamp(0, 255) as u8;
            }
        }
        out
    }

    /// `cv2.rotate(img, cv2.ROTATE_180)`.
    pub fn rotated_180(&self) -> Self {
        let mut data = Vec::with_capacity(self.data.len());
        for pixel in self.data.as_chunks::<3>().0.iter().rev() {
            data.extend_from_slice(pixel);
        }
        Self { width: self.width, height: self.height, data }
    }

    /// `np.rot90(img)`: a quarter turn counter-clockwise.
    pub fn rotated_90_ccw(&self) -> Self {
        let mut out = Self::zeros(self.height, self.width);
        for y in 0..out.height {
            for x in 0..out.width {
                let start = (y * out.width + x) * 3;
                out.data[start..start + 3].copy_from_slice(self.at(out.height - 1 - y, x));
            }
        }
        out
    }

    /// `cv2.copyMakeBorder` with black rows above and below.
    pub fn with_black_rows(&self, rows: usize) -> Self {
        let mut data = vec![0u8; rows * self.width * 3];
        data.extend_from_slice(&self.data);
        data.resize(data.len() + rows * self.width * 3, 0);
        Self { width: self.width, height: self.height + 2 * rows, data }
    }

    /// `cv2.warpPerspective(img, M, (width, height), flags=INTER_CUBIC,
    /// borderMode=BORDER_REPLICATE)`, given the matrix that maps output pixels
    /// to source pixels (row-major 3x3).
    pub fn warp_perspective(&self, to_source: &[f64; 9], width: usize, height: usize) -> Self {
        let table = cubic_table();
        let (max_x, max_y) = (self.width as i64 - 1, self.height as i64 - 1);
        let mut out = Self::zeros(width, height);
        for y in 0..height {
            let (x0, y0, w0) = (
                to_source[1] * y as f64 + to_source[2],
                to_source[4] * y as f64 + to_source[5],
                to_source[7] * y as f64 + to_source[8],
            );
            for x in 0..width {
                let w = w0 + to_source[6] * x as f64;
                let w = if w == 0.0 { 0.0 } else { 32.0 / w };
                let fx = ((x0 + to_source[0] * x as f64) * w).clamp(f64::from(i32::MIN), f64::from(i32::MAX));
                let fy = ((y0 + to_source[3] * x as f64) * w).clamp(f64::from(i32::MIN), f64::from(i32::MAX));
                let (qx, qy) = (fx.round_ties_even() as i32, fy.round_ties_even() as i32);
                let (sx, sy) = (i64::from(qx >> 5), i64::from(qy >> 5));
                let (wx, wy) = (&table[(qx & 31) as usize], &table[(qy & 31) as usize]);
                for c in 0..3 {
                    let mut total = 0.0f32;
                    for (j, weight_y) in wy.iter().enumerate() {
                        let row = (sy + j as i64 - 1).clamp(0, max_y) as usize;
                        let mut across = 0.0f32;
                        for (i, weight_x) in wx.iter().enumerate() {
                            let column = (sx + i as i64 - 1).clamp(0, max_x) as usize;
                            across += weight_x * f32::from(self.at(column, row)[c]);
                        }
                        total += weight_y * across;
                    }
                    out.data[(y * width + x) * 3 + c] = total.round_ties_even().clamp(0.0, 255.0) as u8;
                }
            }
        }
        out
    }
}

/// The 3x3 matrix that maps each of four points to its partner
/// (`cv2.getPerspectiveTransform(from, to)`), row-major with the last entry 1.
pub(super) fn perspective_transform(from: &[[f64; 2]; 4], to: &[[f64; 2]; 4]) -> Option<[f64; 9]> {
    let mut system = [[0.0f64; 9]; 8];
    for i in 0..4 {
        let ([x, y], [u, v]) = (from[i], to[i]);
        system[i] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
        system[i + 4] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
    }
    for column in 0..8 {
        let pivot = (column..8).max_by(|&a, &b| system[a][column].abs().total_cmp(&system[b][column].abs()))?;
        if system[pivot][column].abs() < 1e-12 {
            return None;
        }
        system.swap(column, pivot);
        let pivot_row = system[column];
        for (index, row) in system.iter_mut().enumerate() {
            if index != column {
                let factor = row[column] / pivot_row[column];
                for (value, pivot_value) in row.iter_mut().zip(pivot_row).skip(column) {
                    *value -= factor * pivot_value;
                }
            }
        }
    }
    let mut matrix = [1.0; 9];
    for (i, entry) in matrix.iter_mut().take(8).enumerate() {
        *entry = system[i][8] / system[i][i];
    }
    Some(matrix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: usize, height: usize) -> Mat {
        let mut mat = Mat::zeros(width, height);
        for (i, sample) in mat.data.iter_mut().enumerate() {
            *sample = (i * 7 % 256) as u8;
        }
        mat
    }

    #[test]
    fn resizing_to_the_same_size_changes_nothing() {
        let mat = gradient(5, 4);
        assert_eq!(mat.resize(5, 4), mat);
    }

    #[test]
    fn halving_averages_two_by_two_blocks() {
        let mut mat = Mat::zeros(2, 2);
        for (i, value) in [10u8, 20, 30, 41].into_iter().enumerate() {
            mat.data[i * 3..i * 3 + 3].fill(value);
        }
        // (10 + 20 + 30 + 41) / 4 = 25.25
        assert_eq!(mat.resize(1, 1).data, vec![25, 25, 25]);
    }

    #[test]
    fn a_flat_image_stays_flat_at_any_size() {
        let mut mat = Mat::zeros(7, 5);
        mat.data.fill(133);
        assert!(mat.resize(23, 11).data.iter().all(|&v| v == 133));
        assert!(mat.resize(3, 2).data.iter().all(|&v| v == 133));
    }

    #[test]
    fn quarter_and_half_turns_move_pixels_like_numpy() {
        let mut mat = Mat::zeros(3, 2);
        for i in 0..6 {
            mat.data[i * 3..i * 3 + 3].fill(i as u8);
        }
        // rows [0 1 2] [3 4 5]; rot90 counter-clockwise gives [2 5] [1 4] [0 3].
        let turned = mat.rotated_90_ccw();
        assert_eq!((turned.width, turned.height), (2, 3));
        let values: Vec<u8> = turned.data.chunks(3).map(|p| p[0]).collect();
        assert_eq!(values, vec![2, 5, 1, 4, 0, 3]);
        let half: Vec<u8> = mat.rotated_180().data.chunks(3).map(|p| p[0]).collect();
        assert_eq!(half, vec![5, 4, 3, 2, 1, 0]);
    }

    #[test]
    fn the_identity_warp_copies_the_image() {
        let mat = gradient(9, 6);
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        assert_eq!(mat.warp_perspective(&identity, 9, 6), mat);
    }

    #[test]
    fn four_point_transform_maps_the_points() {
        let from = [[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [0.0, 5.0]];
        let to = [[2.0, 1.0], [12.0, 3.0], [11.0, 9.0], [1.0, 6.0]];
        let m = perspective_transform(&from, &to).unwrap();
        for (point, expected) in from.iter().zip(&to) {
            let w = m[6] * point[0] + m[7] * point[1] + m[8];
            let x = (m[0] * point[0] + m[1] * point[1] + m[2]) / w;
            let y = (m[3] * point[0] + m[4] * point[1] + m[5]) / w;
            assert!((x - expected[0]).abs() < 1e-9 && (y - expected[1]).abs() < 1e-9);
        }
    }
}
