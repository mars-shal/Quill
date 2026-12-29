//! Parity with RapidOCR 3.10, the engine the sidecar ran.
//!
//! `tests/fixtures/ocr/reference.json` holds what the real RapidOCR produced on
//! three synthetic pages and on small hand-built cases for each post-processing
//! step (`tests/fixtures/ocr/generate.py` makes it). The step tests need no
//! model; the page tests run the bundled models and are skipped, with a note,
//! on a machine that has none. Nothing here downloads anything.

use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use quill_core::ocr::{Image, Line, Ocr, PageRenderer};
use serde_json::Value;

use super::shape::{convex_hull, find_contours, min_area_rect, offset_polygon};
use super::*;

fn fixtures() -> &'static Value {
    static FIXTURES: OnceLock<Value> = OnceLock::new();
    FIXTURES.get_or_init(|| serde_json::from_str(include_str!("../../tests/fixtures/ocr/reference.json")).unwrap())
}

fn png_rgb(bytes: &[u8]) -> Image {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
    let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buffer).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgb);
    buffer.truncate(info.buffer_size());
    Image::new(info.width, info.height, buffer).unwrap()
}

fn page_image(name: &str) -> Image {
    let bytes = match name {
        "lines.png" => &include_bytes!("../../tests/fixtures/ocr/lines.png")[..],
        "rotated.png" => &include_bytes!("../../tests/fixtures/ocr/rotated.png")[..],
        "upside.png" => &include_bytes!("../../tests/fixtures/ocr/upside.png")[..],
        other => panic!("no fixture picture {other}"),
    };
    png_rgb(bytes)
}

fn numbers(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|v| if v.is_array() { numbers(v) } else { vec![v.as_f64().unwrap()] })
        .collect()
}

fn decode_u8(value: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(value.as_str().unwrap()).unwrap()
}

/// The models for the page tests: `QUILL_OCR_MODEL_DIR`, else the development
/// folders. A machine without any cannot run them.
fn model_dir() -> Option<PathBuf> {
    let explicit = std::env::var_os(MODEL_DIR_ENV).filter(|v| !v.is_empty()).map(PathBuf::from);
    match locate(explicit, None, &development_dirs()) {
        Ok(dir) => Some(dir),
        Err(why) => {
            eprintln!("skipping: {why}");
            None
        }
    }
}

/// One engine for every test, so the models load once.
fn shared() -> Option<&'static LocalOcr> {
    static ENGINE: OnceLock<Option<LocalOcr>> = OnceLock::new();
    ENGINE.get_or_init(|| model_dir().map(LocalOcr::from_dir)).as_ref()
}

fn touch_models(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    for file in MODEL_FILES {
        std::fs::write(dir.join(file), b"x").unwrap();
    }
}

// ---------------------------------------------------------------------------
// Where the models are

#[test]
fn explicit_directory_wins_and_is_never_second_guessed() {
    let tmp = tempfile::tempdir().unwrap();
    let (explicit, exe) = (tmp.path().join("chosen"), tmp.path().join("bin"));
    touch_models(&explicit);
    touch_models(&exe.join(MODEL_DIR));
    assert_eq!(locate(Some(explicit.clone()), Some(&exe), &[]).unwrap(), explicit);
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let err = locate(Some(empty), Some(&exe), &[]).unwrap_err();
    assert!(err.contains(MODEL_DIR_ENV) && err.contains(DETECTOR), "{err}");
}

#[test]
fn bundled_models_are_found_where_the_other_tools_are() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("app/bin");
    std::fs::create_dir_all(&exe).unwrap();
    for place in ["", "../Resources", "../share/quill-native"] {
        let models = exe.join(place).join(MODEL_DIR);
        touch_models(&models);
        assert_eq!(locate(None, Some(&exe), &[]).unwrap(), exe.join(place).join(MODEL_DIR));
        std::fs::remove_dir_all(&models).unwrap();
    }
}

#[test]
fn a_partial_folder_does_not_count_and_nothing_found_says_where_it_looked() {
    let tmp = tempfile::tempdir().unwrap();
    let models = tmp.path().join(MODEL_DIR);
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join(DETECTOR), b"x").unwrap();
    let err = locate(None, Some(tmp.path()), &[tmp.path().join("dev")]).unwrap_err();
    assert!(
        err.contains("not installed") && err.contains(MODEL_DIR) && err.contains("dev") && err.contains(MODEL_DIR_ENV),
        "{err}"
    );
    touch_models(&tmp.path().join("dev"));
    assert_eq!(locate(None, Some(tmp.path()), &[tmp.path().join("dev")]).unwrap(), tmp.path().join("dev"));
}

#[test]
fn missing_models_are_an_error_string_not_a_panic() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = LocalOcr::from_dir(tmp.path().join("nowhere"));
    assert!(engine.ready().is_err());
    let image = Image::new(2, 2, vec![255; 12]).unwrap();
    assert!(engine.recognise(&image).is_err(), "a failed load must be retried, not cached");
}

// ---------------------------------------------------------------------------
// Post-processing steps against the Python's own intermediate results

#[test]
fn db_post_processing_gives_rapidocrs_boxes_and_scores() {
    for (index, case) in fixtures()["db"].as_array().unwrap().iter().enumerate() {
        let (width, height) = (case["width"].as_u64().unwrap() as usize, case["height"].as_u64().unwrap() as usize);
        let dest = numbers(&case["dest"]);
        let pred: Vec<f32> = decode_u8(&case["pred"]).iter().map(|&v| f32::from(v) / 255.0).collect();
        let found = detect::boxes_from_map(&pred, width, height, dest[1] as usize, dest[0] as usize);
        let expected_boxes = numbers(&case["boxes"]);
        let expected_scores = numbers(&case["scores"]);
        let got: Vec<f64> = found.iter().flat_map(|d| d.quad.iter().flatten().map(|&v| f64::from(v))).collect();
        assert_eq!(got.len(), expected_boxes.len(), "case {index}: box count");
        // OpenCV's float32 corner arithmetic leaves noise (a corner at 9.9999995 truncates to 9
        // where the exact 10 stays 10); a box whose corners sit near a whole number can move by
        // a pixel (one box of the sixty-odd here). Everything else, in the same order, is exact.
        let off = got.iter().zip(&expected_boxes).filter(|(a, b)| a != b).count();
        let slack = (dest[1] / width as f64).ceil(); // a map pixel, in destination pixels
        assert!(
            got.iter().zip(&expected_boxes).all(|(a, b)| (a - b).abs() <= slack),
            "case {index}: {got:?} vs {expected_boxes:?}"
        );
        assert!(off <= 8, "case {index}: {off} coordinates differ: {got:?} vs {expected_boxes:?}");
        assert_eq!(found.len(), expected_scores.len(), "case {index}");
        for (detected, score) in found.iter().zip(expected_scores) {
            assert!((detected.score - score).abs() < 1e-6, "case {index}: {} vs {score}", detected.score);
        }
    }
}

fn hull_of(points: &[Vec<f64>]) -> Vec<(i64, i64)> {
    let ints: Vec<(i32, i32)> = points.iter().map(|p| (p[0] as i32, p[1] as i32)).collect();
    let mut hull: Vec<(i64, i64)> = convex_hull(&ints).into_iter().map(|(x, y)| (x as i64, y as i64)).collect();
    hull.sort_unstable();
    hull
}

fn pairs(value: &Value) -> Vec<Vec<f64>> {
    value.as_array().unwrap().iter().map(numbers).collect()
}

#[test]
fn clippers_offset_matches_pyclippers() {
    for (index, case) in fixtures()["offset"].as_array().unwrap().iter().enumerate() {
        let path: Vec<(i64, i64)> = pairs(&case["box"]).iter().map(|p| (p[0] as i64, p[1] as i64)).collect();
        let grown = offset_polygon(&path, case["distance"].as_f64().unwrap());
        let ours: Vec<Vec<f64>> = grown.iter().map(|&(x, y)| vec![x as f64, y as f64]).collect();
        assert_eq!(hull_of(&ours), hull_of(&pairs(&case["grown"])), "case {index}");
    }
}

#[test]
fn minimum_area_rectangles_match_opencvs() {
    // Only the area: a triangle has two equal smallest rectangles (an altitude falls inside two
    // of its sides), and OpenCV and this pick different ones.
    let area = |c: &[[f64; 2]]| {
        let side = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
        side(c[0], c[1]) * side(c[1], c[2])
    };
    for (index, case) in fixtures()["min_rect"].as_array().unwrap().iter().enumerate() {
        let points: Vec<(i32, i32)> = pairs(&case["points"]).iter().map(|p| (p[0] as i32, p[1] as i32)).collect();
        let (corners, _) = min_area_rect(&convex_hull(&points));
        let ours: Vec<[f64; 2]> = corners.iter().map(|c| [f64::from(c[0]), f64::from(c[1])]).collect();
        let theirs: Vec<[f64; 2]> = pairs(&case["corners"]).iter().map(|c| [c[0], c[1]]).collect();
        let (ours_area, theirs_area) = (area(&ours), area(&theirs));
        assert!(
            (ours_area - theirs_area).abs() <= 1e-3 * theirs_area.max(1.0),
            "case {index}: {ours_area} vs {theirs_area}"
        );
    }
}

#[test]
fn contours_enclose_the_same_pixels_as_opencvs() {
    for (index, case) in fixtures()["contours"].as_array().unwrap().iter().enumerate() {
        let (width, height) = (case["width"].as_u64().unwrap() as usize, case["height"].as_u64().unwrap() as usize);
        let mask = decode_u8(&case["mask"]);
        let mut ours: Vec<Vec<(i64, i64)>> = find_contours(&mask, width, height)
            .iter()
            .map(|contour| {
                let as_pairs: Vec<Vec<f64>> = contour.iter().map(|&(x, y)| vec![f64::from(x), f64::from(y)]).collect();
                hull_of(&as_pairs)
            })
            .collect();
        let mut theirs: Vec<Vec<(i64, i64)>> =
            case["contours"].as_array().unwrap().iter().map(|c| hull_of(&pairs(c))).collect();
        ours.sort();
        theirs.sort();
        assert_eq!(ours, theirs, "case {index}");
    }
}

#[test]
fn ctc_decoding_matches_rapidocrs() {
    for (index, case) in fixtures()["ctc"].as_array().unwrap().iter().enumerate() {
        let chars: Vec<String> =
            case["vocab"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
        let dictionary = Dictionary::new(chars);
        let steps = case["steps"].as_u64().unwrap() as usize;
        let preds: Vec<f32> = numbers(&case["preds"]).into_iter().map(|v| v as f32).collect();
        let vocab = dictionary.len();
        let rows = preds.len() / (steps * vocab);
        let decoded = dictionary.decode(&preds, rows, steps, vocab);
        let expected = case["lines"].as_array().unwrap();
        assert_eq!(decoded.len(), expected.len());
        for ((text, score), want) in decoded.iter().zip(expected) {
            assert_eq!(text, want[0].as_str().unwrap(), "case {index}");
            assert!((score - want[1].as_f64().unwrap()).abs() < 1e-5, "case {index}: {score} vs {}", want[1]);
        }
    }
}

#[test]
fn the_perspective_crop_matches_opencvs() {
    let reference = &fixtures()["crop"];
    let page = Mat::from_rgb(&page_image(reference["image"].as_str().unwrap()));
    let quad: Vec<f32> = numbers(&reference["box"]).into_iter().map(|v| v as f32).collect();
    let quad = [[quad[0], quad[1]], [quad[2], quad[3]], [quad[4], quad[5]], [quad[6], quad[7]]];
    let crop = detect::crop(&page, &quad).unwrap();
    let expected = png_rgb(include_bytes!("../../tests/fixtures/ocr/crop.png"));
    assert_eq!((crop.width as u32, crop.height as u32), (expected.width, expected.height));
    let ours = Mat { width: crop.width, height: crop.height, data: crop.data }.data;
    let theirs = Mat::from_rgb(&expected).data;
    let total: u64 = ours.iter().zip(&theirs).map(|(&a, &b)| u64::from(a.abs_diff(b))).sum();
    let mean = total as f64 / ours.len() as f64;
    assert!(mean < 1.0, "mean absolute difference {mean}");
}

// ---------------------------------------------------------------------------
// Pages through the real models

fn assert_near_quad(ours: &[[f32; 2]; 4], theirs: &[f64], slack: f32, what: &str) {
    for (corner, want) in ours.iter().zip(theirs.chunks(2)) {
        assert!(
            (f64::from(corner[0]) - want[0]).abs() <= f64::from(slack)
                && (f64::from(corner[1]) - want[1]).abs() <= f64::from(slack),
            "{what}: {ours:?} vs {theirs:?}"
        );
    }
}

#[test]
fn detection_finds_rapidocrs_boxes() {
    let Some(ocr) = shared() else { return };
    for page in fixtures()["pages"].as_array().unwrap() {
        let image = page_image(page["image"].as_str().unwrap());
        let found = ocr
            .with_engine(|engine| {
                let (fitted, ..) = detect::fit_page(&Mat::from_rgb(&image))?;
                let (strip, _) = detect::pad_strip(&fitted);
                engine.detect(&strip)
            })
            .unwrap();
        let expected = pairs(&page["det"]["boxes"]);
        assert_eq!(found.len(), expected.len(), "{}: box count", page["image"]);
        for (detected, want) in found.iter().zip(&expected) {
            // Different ONNX Runtime builds may move a map pixel across the threshold.
            assert_near_quad(&detected.quad, &numbers(&Value::from(want.clone())), 1.0, "box");
        }
        // RapidOCR sorts the boxes but not their scores, so its scores follow the
        // contours' order: compare them as sets.
        let mut ours: Vec<f64> = found.iter().map(|d| d.score).collect();
        let mut theirs = numbers(&page["det"]["scores"]);
        ours.sort_by(f64::total_cmp);
        theirs.sort_by(f64::total_cmp);
        for (score, want) in ours.iter().zip(&theirs) {
            assert!((score - want).abs() < 0.01, "{ours:?} vs {theirs:?}");
        }
    }
}

#[test]
fn pages_are_read_with_rapidocrs_text_and_confidence() {
    let Some(ocr) = shared() else { return };
    for page in fixtures()["pages"].as_array().unwrap() {
        let name = page["image"].as_str().unwrap();
        let lines = ocr.recognise(&page_image(name)).unwrap();
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        let expected: Vec<&str> =
            page["final"]["txts"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
        assert_eq!(texts, expected, "{name}");
        let scores = numbers(&page["final"]["scores"]);
        let boxes = pairs(&page["final"]["boxes"]);
        for ((line, score), want) in lines.iter().zip(scores).zip(&boxes) {
            assert!((f64::from(line.confidence) - score).abs() < 0.01, "{name}: {} vs {score}", line.confidence);
            assert_near_quad(&line.quad, &numbers(&Value::from(want.clone())), 1.5, name);
        }
    }
}

// ---------------------------------------------------------------------------
// A scanned PDF, end to end

/// A one-page PDF holding one picture and no text layer: a scan. The page is
/// sized so that rendering at 200 dpi gives the picture back pixel for pixel.
fn scanned_pdf(image: &Image) -> Vec<u8> {
    let (width_pt, height_pt) = (f64::from(image.width) * 72.0 / 200.0, f64::from(image.height) * 72.0 / 200.0);
    let content = format!("q {width_pt} 0 0 {height_pt} 0 0 cm /Scan Do Q");
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width_pt} {height_pt}] \
             /Resources << /XObject << /Scan 5 0 R >> >> /Contents 4 0 R >>"
        )
        .into_bytes(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
    ];
    let mut picture = format!(
        "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB \
         /BitsPerComponent 8 /Length {} >>\nstream\n",
        image.width,
        image.height,
        image.rgb.len()
    )
    .into_bytes();
    picture.extend_from_slice(&image.rgb);
    picture.extend_from_slice(b"\nendstream");
    objects.push(picture);

    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n", index + 1).bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    pdf.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes());
    pdf
}

/// The first 625 rows of the first fixture page: four printed lines.
fn scan_picture() -> Image {
    let page = page_image("lines.png");
    let rows = 625usize;
    Image::new(page.width, rows as u32, page.rgb[..rows * page.width as usize * 3].to_vec()).unwrap()
}

const SCAN_LINES: [&str; 4] = [
    "Quarterly Report 2026",
    "The quick brown fox jumps over the lazy dog.",
    "Invoice 4821 is due on 31 March, total 1,250.00 USD",
    "Scanned pages must be read by the local engine.",
];

#[test]
fn the_renderer_gives_a_scans_picture_back_at_200_dpi() {
    let picture = scan_picture();
    let pages = pdf::Hayro.render(&scanned_pdf(&picture), 8, 200).unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!((pages[0].width, pages[0].height), (picture.width, picture.height));
    // A white page with dark text: the mean must stay close to the picture's.
    let mean = |image: &Image| image.rgb.iter().map(|&v| u64::from(v)).sum::<u64>() as f64 / image.rgb.len() as f64;
    assert!((mean(&pages[0]) - mean(&picture)).abs() < 2.0, "{} vs {}", mean(&pages[0]), mean(&picture));
}

#[test]
fn a_scanned_pdf_is_read_through_the_models() {
    let Some(dir) = model_dir() else { return };
    let engine = quill_core::ocr::PdfOcr::new(Arc::new(LocalOcr::from_dir(dir)), Arc::new(pdf::Hayro));
    let pdf = scanned_pdf(&scan_picture());

    // The text layer is empty, so the scan is read and replaces it.
    let outcome = quill_core::ocr::read_if_thin(String::new(), &pdf, Some(&engine));
    assert_eq!(outcome.error, "");
    assert!(outcome.ocr);
    assert_eq!(outcome.text.lines().collect::<Vec<_>>(), SCAN_LINES);

    // Without an engine the same scan is reported unavailable and stays empty.
    let without = quill_core::ocr::read_if_thin(String::new(), &pdf, None);
    assert_eq!((without.text.as_str(), without.ocr, without.error.as_str()), ("", false, "ocr_unavailable"));
}

#[test]
fn a_scanned_pdf_converts_to_markdown_with_ocr_and_fails_without() {
    let Some(dir) = model_dir() else { return };
    let engine = quill_core::ocr::PdfOcr::new(Arc::new(LocalOcr::from_dir(dir)), Arc::new(pdf::Hayro));
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("scan.pdf");
    std::fs::write(&path, scanned_pdf(&scan_picture())).unwrap();

    assert!(quill_core::convert::to_markdown(&path).is_err(), "a scan has no text layer");
    match quill_core::convert::to_markdown_with_ocr(&path, &engine).unwrap() {
        quill_core::convert::Converted::Markdown(text) => {
            assert_eq!(text.lines().collect::<Vec<_>>(), SCAN_LINES);
        }
        other => panic!("expected Markdown, got {other:?}"),
    }
}

#[test]
fn a_page_with_no_text_reads_as_no_lines() {
    let Some(ocr) = shared() else { return };
    let blank = Image::new(640, 480, vec![255; 640 * 480 * 3]).unwrap();
    assert_eq!(ocr.recognise(&blank).unwrap(), Vec::<Line>::new());
}
