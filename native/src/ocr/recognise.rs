//! Line classification and recognition: the direction classifier's and the
//! CRNN recogniser's input, and CTC greedy decoding with the model's own
//! character dictionary (`rapidocr/ch_ppocr_cls`, `rapidocr/ch_ppocr_rec`).

use super::mat::Mat;

/// `cls_image_shape` of PP-OCRv4's classifier: channels, height, width.
const CLS_HEIGHT: usize = 48;
const CLS_WIDTH: usize = 192;
/// `cls_thresh`: a line is turned only when "180" scores above this.
const CLS_THRESH: f32 = 0.9;
/// `rec_img_shape`: the recogniser's height and base width.
pub(super) const REC_HEIGHT: usize = 48;
const REC_WIDTH: usize = 320;
/// Lines sent through a model together (`cls_batch_num`, `rec_batch_num`).
pub(super) const BATCH: usize = 6;

/// Indices of `mats` ordered by width over height, narrowest first
/// (`np.argsort` of the aspect ratios; ties keep their order).
pub(super) fn by_aspect(mats: &[Mat]) -> Vec<usize> {
    let ratio = |m: &Mat| m.width as f64 / m.height as f64;
    let mut order: Vec<usize> = (0..mats.len()).collect();
    order.sort_by(|&a, &b| ratio(&mats[a]).total_cmp(&ratio(&mats[b])));
    order
}

/// `resize_norm_img`: the line resized to `height` (width kept in proportion, at
/// most `width`), scaled to -1..1, channels first, padded with zeros to `width`.
fn normalised(mat: &Mat, height: usize, width: usize) -> Vec<f32> {
    let ratio = mat.width as f64 / mat.height as f64;
    let resized_width =
        if (height as f64 * ratio).ceil() as usize > width { width } else { (height as f64 * ratio).ceil() as usize };
    let resized = mat.resize(resized_width.max(1), height);
    let mut data = vec![0f32; 3 * height * width];
    for y in 0..height {
        for x in 0..resized.width {
            for c in 0..3 {
                let sample = f32::from(resized.data[(y * resized.width + x) * 3 + c]);
                data[(c * height + y) * width + x] = (sample / 255.0 - 0.5) / 0.5;
            }
        }
    }
    data
}

/// The classifier's batch tensor for `lines` (all 48 x 192).
pub(super) fn cls_tensor(lines: &[&Mat]) -> Vec<f32> {
    lines.iter().flat_map(|line| normalised(line, CLS_HEIGHT, CLS_WIDTH)).collect()
}

/// The classifier's batch shape for `count` lines.
pub(super) fn cls_shape(count: usize) -> [usize; 4] {
    [count, 3, CLS_HEIGHT, CLS_WIDTH]
}

/// `ClsPostProcess` and the rotation: whether the line is upside down, from the
/// two class probabilities (`0`, `180`).
pub(super) fn is_upside_down(probabilities: &[f32]) -> bool {
    let (label, score) =
        if probabilities[1] > probabilities[0] { (1, probabilities[1]) } else { (0, probabilities[0]) };
    label == 1 && score > CLS_THRESH
}

/// The recogniser's batch tensor for `lines`: every line padded to the widest
/// aspect ratio of the batch (at least 320 / 48). Returns the data and its shape.
pub(super) fn rec_tensor(lines: &[&Mat]) -> (Vec<f32>, [usize; 4]) {
    let base = REC_WIDTH as f64 / REC_HEIGHT as f64;
    let max_ratio = lines.iter().map(|l| l.width as f64 / l.height as f64).fold(base, f64::max);
    let width = (REC_HEIGHT as f64 * max_ratio) as usize;
    let data = lines.iter().flat_map(|line| normalised(line, REC_HEIGHT, width)).collect();
    (data, [lines.len(), 3, REC_HEIGHT, width])
}

/// Python's `str.splitlines`: lines end at `\n`, `\r`, `\r\n` and the other
/// Unicode line boundaries, and a final boundary starts no empty line.
fn py_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            lines.push(&text[start..index]);
            let mut end = index + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
                chars.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// The recogniser's characters: index 0 is the CTC blank, then the model's
/// dictionary, then a space (`CTCLabelDecode.get_character`).
pub(super) struct Dictionary {
    chars: Vec<String>,
}

impl Dictionary {
    pub fn new(mut chars: Vec<String>) -> Self {
        chars.push(" ".to_string());
        chars.insert(0, "blank".to_string());
        Self { chars }
    }

    /// The dictionary stored in the model's `character` metadata, one per line.
    pub fn from_metadata(text: &str) -> Self {
        Self::new(py_splitlines(text).into_iter().map(str::to_string).collect())
    }

    /// How many classes the model must output.
    pub fn len(&self) -> usize {
        self.chars.len()
    }

    /// `CTCLabelDecode.decode` with `remove_duplicate`: the text and mean
    /// confidence of each row of `preds` (`rows` x `steps` x `vocab`).
    pub fn decode(&self, preds: &[f32], rows: usize, steps: usize, vocab: usize) -> Vec<(String, f64)> {
        let round5 = |value: f64| (value * 1e5).round() / 1e5;
        (0..rows)
            .map(|row| {
                let mut text = String::new();
                let mut confidences = Vec::new();
                let mut previous = None;
                for step in 0..steps {
                    let scores = &preds[(row * steps + step) * vocab..][..vocab];
                    let (index, best) = scores
                        .iter()
                        .enumerate()
                        .fold((0, f32::MIN), |(bi, bv), (i, &v)| if v > bv { (i, v) } else { (bi, bv) });
                    let repeated = previous == Some(index);
                    previous = Some(index);
                    if repeated || index == 0 {
                        continue;
                    }
                    text.push_str(&self.chars[index]);
                    confidences.push(round5(f64::from(best)));
                }
                let mean = if confidences.is_empty() {
                    0.0
                } else {
                    confidences.iter().sum::<f64>() / confidences.len() as f64
                };
                (text, round5(mean))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_matches_python() {
        assert_eq!(py_splitlines("a\nb\r\nc\rd"), vec!["a", "b", "c", "d"]);
        assert_eq!(py_splitlines("a\n\nb\n"), vec!["a", "", "b"]);
        assert_eq!(py_splitlines("x\u{2028}y\u{85}z\x0c"), vec!["x", "y", "z"]);
        assert!(py_splitlines("").is_empty());
    }

    #[test]
    fn the_dictionary_gets_a_blank_in_front_and_a_space_behind() {
        let dict = Dictionary::new(vec!["a".into(), "b".into()]);
        assert_eq!(dict.chars, vec!["blank", "a", "b", " "]);
        assert_eq!(dict.len(), 4);
    }

    #[test]
    fn ctc_collapses_repeats_and_drops_blanks() {
        let dict = Dictionary::new(vec!["a".into(), "b".into()]); // blank=0 a=1 b=2 space=3
        let hot = |class: usize, p: f32| {
            let mut row = [0.0f32; 4];
            row[class] = p;
            row
        };
        // a a blank a b b -> "aab"
        let steps = [hot(1, 0.9), hot(1, 0.8), hot(0, 0.99), hot(1, 0.7), hot(2, 0.6), hot(2, 0.5)];
        let preds: Vec<f32> = steps.iter().flatten().copied().collect();
        let out = dict.decode(&preds, 1, 6, 4);
        assert_eq!(out[0].0, "aab");
        assert!((out[0].1 - (0.9 + 0.7 + 0.6) / 3.0).abs() < 1e-5);
        let silent = dict.decode(&[0.9, 0.0, 0.0, 0.0], 1, 1, 4);
        assert_eq!(silent[0], (String::new(), 0.0));
    }

    #[test]
    fn a_line_is_turned_only_when_the_classifier_is_sure() {
        assert!(is_upside_down(&[0.05, 0.95]));
        assert!(!is_upside_down(&[0.2, 0.8]));
        assert!(!is_upside_down(&[0.95, 0.05]));
    }

    #[test]
    fn the_recogniser_pads_a_batch_to_its_widest_line() {
        let narrow = Mat::zeros(48, 48);
        let wide = Mat::zeros(960, 48);
        let (data, shape) = rec_tensor(&[&narrow, &wide]);
        assert_eq!(shape, [2, 3, 48, 960]);
        assert_eq!(data.len(), 2 * 3 * 48 * 960);
        let (_, shape) = rec_tensor(&[&narrow]);
        assert_eq!(shape, [1, 3, 48, 320]);
    }
}
