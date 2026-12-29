//! Local OCR for scanned PDFs, the engine the Python sidecar's `utilis/ocr.py` ran.
//!
//! The sidecar reads scans with RapidOCR: PaddleOCR's PP-OCRv6 text detector (DB),
//! a text-direction classifier and the PP-OCRv6 CRNN recogniser with CTC decoding,
//! all ONNX models. This module runs the same three models with the ONNX Runtime
//! environment `embed.rs` already starts, and repeats RapidOCR's pre- and
//! post-processing step for step so the results agree:
//!
//! * `detect.rs`: page fitting (at most 2000 and at least 30 pixels a side, sides
//!   rounded to 32), strip padding, the detector's input, DB post-processing
//!   (threshold, 2x2 dilation, contours, minimum-area rectangles, box score,
//!   Clipper's polygon offset with ratio 1.6), reading order and perspective crops;
//! * `recognise.rs`: the direction classifier (turn a line when "180" scores above
//!   0.9), the recogniser's batches and CTC greedy decoding with the dictionary
//!   stored in the recogniser model's own metadata;
//! * `mat.rs`, `shape.rs`: the OpenCV and pyclipper calls those steps make;
//! * `pdf.rs`: pages rendered by `hayro`, a pure-Rust PDF rasteriser.
//!
//! The models (about 31 MB) are found like the embedding model: `QUILL_OCR_MODEL_DIR`,
//! else `ocr/` beside the executable, in `../Resources` (a macOS `.app`) or
//! `../share/quill-native` (a Linux package), else, in a debug build, the build
//! tools folder and the repository's Python environment. They load on the first
//! page, and a missing model is an error string, never a panic. Reading a page takes
//! seconds: call it from `App::run`, not from a view or an event handler.

// The engine is a seam for the attachment and research paths; its callers land with them.
#![allow(dead_code)]

mod detect;
mod mat;
mod pdf;
mod recognise;
mod shape;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use quill_core::ocr::{Image, Line, Ocr, PdfOcr};

use mat::Mat;
use recognise::Dictionary;

/// Names a directory holding the model files; wins over every other place.
pub const MODEL_DIR_ENV: &str = "QUILL_OCR_MODEL_DIR";
/// The folder `native/scripts/build-tools.sh` fills and `bundle.sh` ships.
const MODEL_DIR: &str = "ocr";
const DETECTOR: &str = "PP-OCRv6_det_small.onnx";
const CLASSIFIER: &str = "ch_ppocr_mobile_v2.0_cls_mobile.onnx";
const RECOGNISER: &str = "PP-OCRv6_rec_small.onnx";
const MODEL_FILES: [&str; 3] = [DETECTOR, CLASSIFIER, RECOGNISER];
/// `Global.text_score`: lines the recogniser is less sure of than this are dropped.
const TEXT_SCORE: f64 = 0.5;

fn is_model_dir(dir: &Path) -> bool {
    MODEL_FILES.iter().all(|file| dir.join(file).is_file())
}

/// Finds the model directory: the explicit directory when one is given (and then
/// only it), else `ocr/` where `quill_core::sidecar::bundled_tool` looks for the
/// other tools, else the development folders.
fn locate(explicit: Option<PathBuf>, exe_dir: Option<&Path>, development: &[PathBuf]) -> Result<PathBuf, String> {
    if let Some(dir) = explicit {
        return if is_model_dir(&dir) {
            Ok(dir)
        } else {
            Err(format!("{MODEL_DIR_ENV} is {}, which does not hold {}", dir.display(), MODEL_FILES.join(", ")))
        };
    }
    let mut tried = Vec::new();
    if let Some(exe_dir) = exe_dir {
        for base in [exe_dir.to_path_buf(), exe_dir.join("../Resources"), exe_dir.join("../share/quill-native")] {
            let dir = base.join(MODEL_DIR);
            if is_model_dir(&dir) {
                return Ok(dir);
            }
            tried.push(dir);
        }
    }
    for dir in development {
        if is_model_dir(dir) {
            return Ok(dir.clone());
        }
        tried.push(dir.clone());
    }
    let tried: Vec<String> = tried.iter().map(|dir| dir.display().to_string()).collect();
    Err(format!(
        "the OCR models are not installed (looked in {}); set {MODEL_DIR_ENV} to a folder with {}",
        tried.join(", "),
        MODEL_FILES.join(", ")
    ))
}

/// Development builds look in the build tools folder, then in the repository's
/// Python environment, where RapidOCR keeps the same files.
fn development_dirs() -> Vec<PathBuf> {
    if !cfg!(debug_assertions) {
        return Vec::new();
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut dirs = vec![manifest.join("target/tools").join(MODEL_DIR)];
    for lib in ["lib", "Lib"] {
        let Ok(versions) = std::fs::read_dir(manifest.join("../.venv").join(lib)) else { continue };
        let mut versions: Vec<PathBuf> = versions.flatten().map(|entry| entry.path()).collect();
        versions.sort();
        dirs.extend(versions.into_iter().map(|version| version.join("site-packages/rapidocr/models")));
        dirs.push(manifest.join("../.venv").join(lib).join("site-packages/rapidocr/models"));
    }
    dirs
}

fn find_model_dir() -> Result<PathBuf, String> {
    let explicit = std::env::var_os(MODEL_DIR_ENV).filter(|v| !v.is_empty()).map(PathBuf::from);
    let exe_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf));
    locate(explicit, exe_dir.as_deref(), &development_dirs())
}

/// The three loaded models and the recogniser's dictionary.
struct Engine {
    detector: Session,
    classifier: Session,
    recogniser: Session,
    dictionary: Dictionary,
}

/// Runs one session on a single `f32` input named `x` and returns the first
/// output with its shape.
fn infer(session: &mut Session, data: Vec<f32>, shape: [usize; 4]) -> Result<(Vec<usize>, Vec<f32>), String> {
    let failed = |e: ort::Error| format!("OCR inference failed: {e}");
    let tensor = Tensor::from_array((shape, data)).map_err(failed)?;
    let outputs = session.run(vec![("x", tensor.into_dyn())]).map_err(failed)?;
    let (shape, values) = outputs[0].try_extract_tensor::<f32>().map_err(failed)?;
    Ok((shape.iter().map(|&d| d.max(0) as usize).collect(), values.to_vec()))
}

impl Engine {
    fn load(dir: &Path) -> Result<Engine, String> {
        let environment = crate::embed::environment()?;
        let open = |file: &str| -> Result<Session, String> {
            let path = dir.join(file);
            let build = || -> Result<Session, ort::Error> {
                Session::builder(environment)?
                    .with_optimization_level(GraphOptimizationLevel::Level3)?
                    .commit_from_file(&path)
            };
            build().map_err(|e| format!("ONNX Runtime could not load {}: {e}", path.display()))
        };
        let recogniser = open(RECOGNISER)?;
        let characters = recogniser
            .metadata()
            .map_err(|e| format!("could not read the recogniser's metadata: {e}"))?
            .custom("character")
            .ok_or("the recogniser model carries no character dictionary")?;
        Ok(Engine {
            detector: open(DETECTOR)?,
            classifier: open(CLASSIFIER)?,
            recogniser,
            dictionary: Dictionary::from_metadata(&characters),
        })
    }

    /// The detector's boxes on `img`, in reading order.
    fn detect(&mut self, img: &Mat) -> Result<Vec<detect::Detected>, String> {
        let (data, height, width) = detect::input_tensor(img)?;
        let (shape, map) = infer(&mut self.detector, data, [1, 3, height, width])?;
        let [_, _, out_height, out_width] = shape[..] else {
            return Err(format!("the detector returned an unexpected shape {shape:?}"));
        };
        let boxes = detect::boxes_from_map(&map, out_width, out_height, img.width, img.height);
        Ok(detect::reading_order(boxes))
    }

    /// `TextClassifier`: turns the lines that are upside down.
    fn straighten(&mut self, mut lines: Vec<Mat>) -> Result<Vec<Mat>, String> {
        let order = recognise::by_aspect(&lines);
        for batch in order.chunks(recognise::BATCH) {
            let refs: Vec<&Mat> = batch.iter().map(|&i| &lines[i]).collect();
            let (_, probabilities) =
                infer(&mut self.classifier, recognise::cls_tensor(&refs), recognise::cls_shape(batch.len()))?;
            if probabilities.len() != batch.len() * 2 {
                return Err("the classifier returned an unexpected shape".into());
            }
            for (&line, pair) in batch.iter().zip(probabilities.as_chunks::<2>().0) {
                if recognise::is_upside_down(pair) {
                    lines[line] = lines[line].rotated_180();
                }
            }
        }
        Ok(lines)
    }

    /// `TextRecognizer`: the text and confidence of each line.
    fn read_lines(&mut self, lines: &[Mat]) -> Result<Vec<(String, f64)>, String> {
        let mut results = vec![(String::new(), 0.0); lines.len()];
        for batch in recognise::by_aspect(lines).chunks(recognise::BATCH) {
            let refs: Vec<&Mat> = batch.iter().map(|&i| &lines[i]).collect();
            let (data, shape) = recognise::rec_tensor(&refs);
            let (out_shape, preds) = infer(&mut self.recogniser, data, shape)?;
            let [rows, steps, vocab] = out_shape[..] else {
                return Err(format!("the recogniser returned an unexpected shape {out_shape:?}"));
            };
            if rows != batch.len() || vocab != self.dictionary.len() {
                return Err(format!("the recogniser's output {out_shape:?} does not match its dictionary"));
            }
            for (&line, decoded) in batch.iter().zip(self.dictionary.decode(&preds, rows, steps, vocab)) {
                results[line] = decoded;
            }
        }
        Ok(results)
    }

    /// `RapidOCR.__call__` on one page.
    fn run(&mut self, image: &Image) -> Result<Vec<Line>, String> {
        let original = Mat::from_rgb(image);
        let (page, ratio_h, ratio_w) = detect::fit_page(&original)?;
        let (strip, top) = detect::pad_strip(&page);
        let boxes = self.detect(&strip)?;
        if boxes.is_empty() {
            return Ok(Vec::new());
        }
        let crops = boxes.iter().map(|b| detect::crop(&strip, &b.quad)).collect::<Result<Vec<_>, _>>()?;
        let upright = self.straighten(crops)?;
        let texts = self.read_lines(&upright)?;
        let (max_x, max_y) = (original.width as f32, original.height as f32);
        let lines = boxes
            .iter()
            .zip(texts)
            .filter(|(_, (text, score))| !text.trim().is_empty() && *score >= TEXT_SCORE)
            .map(|(found, (text, score))| Line {
                text,
                confidence: score as f32,
                quad: found.quad.map(|[x, y]| {
                    [(x * ratio_w as f32).clamp(0.0, max_x), ((y - top as f32) * ratio_h as f32).clamp(0.0, max_y)]
                }),
            })
            .collect();
        Ok(lines)
    }
}

/// The bundled PP-OCRv6 engine. Cheap to create; the models load on first use,
/// and a failed load is retried on the next call (the models may have been
/// installed meanwhile).
pub struct LocalOcr {
    dir: Option<PathBuf>,
    engine: Mutex<Option<Engine>>,
}

impl LocalOcr {
    /// Finds the models the way the bundled tools are found, at first use.
    pub fn new() -> Self {
        LocalOcr { dir: None, engine: Mutex::new(None) }
    }

    /// Uses the models in `dir` instead of searching.
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        LocalOcr { dir: Some(dir.into()), engine: Mutex::new(None) }
    }

    fn with_engine<T>(&self, work: impl FnOnce(&mut Engine) -> Result<T, String>) -> Result<T, String> {
        let mut guard = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            let dir = match &self.dir {
                Some(dir) => dir.clone(),
                None => find_model_dir()?,
            };
            *guard = Some(Engine::load(&dir)?);
        }
        work(guard.as_mut().ok_or("the OCR models are not loaded")?)
    }
}

impl Default for LocalOcr {
    fn default() -> Self {
        Self::new()
    }
}

impl Ocr for LocalOcr {
    fn ready(&self) -> Result<(), String> {
        self.with_engine(|_| Ok(()))
    }

    fn recognise(&self, image: &Image) -> Result<Vec<Line>, String> {
        self.with_engine(|engine| engine.run(image))
    }
}

/// The app-wide recogniser, so the models load once per process.
fn shared() -> std::sync::Arc<LocalOcr> {
    static SHARED: OnceLock<std::sync::Arc<LocalOcr>> = OnceLock::new();
    SHARED.get_or_init(|| std::sync::Arc::new(LocalOcr::new())).clone()
}

/// The app-wide OCR for PDFs, so the models load once per process.
pub fn pdf_engine() -> PdfOcr {
    static ENGINE: OnceLock<PdfOcr> = OnceLock::new();
    ENGINE.get_or_init(|| PdfOcr::new(shared(), std::sync::Arc::new(pdf::Hayro))).clone()
}

/// Whether the bundled models are installed and load: what the System panel reports.
pub fn ready() -> Result<(), String> {
    shared().ready()
}
