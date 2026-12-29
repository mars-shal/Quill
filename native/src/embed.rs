//! Local sentence embeddings, the same ones the Python sidecar computes.
//!
//! `utilis/embeddings.py` embeds with fastembed's all-MiniLM-L6-v2 (the
//! `Qdrant/all-MiniLM-L6-v2-onnx` export); the claim audit, concept engine and
//! research thresholds are tuned against it. This module runs that model with
//! ONNX Runtime and repeats fastembed's preprocessing step for step, so the
//! vectors agree to float precision:
//!
//! * the tokenizer is `tokenizer.json` read by `tokenizers` 0.23.2, the same
//!   Rust core as fastembed's wheel: BERT normalizer, WordPiece, `[CLS]`/`[SEP]`
//!   template, padding to the longest text of the batch;
//! * texts are truncated to `model_max_length` of `tokenizer_config.json` (256)
//!   from the right;
//! * the model gets `input_ids`, `attention_mask` and `token_type_ids` (zeros);
//! * the token vectors are mean-pooled over the attention mask (summed in f64)
//!   and L2-normalised with the same 1e-12 floor;
//! * texts go through the model 32 at a time, as `Embedder.embed` batches them.
//!
//! The model is loaded on the first call, so a launch that never embeds pays
//! nothing, and a missing model is an error string from `embed`, never a panic.
//! Loading and inference take a while: call it from `App::run`, not from a
//! view or an event handler.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use quill_core::embed::Embed;
use tokenizers::{Tokenizer, TruncationDirection, TruncationParams};

/// Names a directory holding the model files; wins over every other place.
pub const MODEL_DIR_ENV: &str = "QUILL_EMBED_MODEL_DIR";
/// The folder `native/scripts/build-tools.sh` fills and `bundle.sh` ships.
const MODEL_DIR: &str = "minilm";
/// The files fastembed reads for this model (`config.json` and
/// `special_tokens_map.json` only repeat what `tokenizer.json` already holds).
const MODEL_FILES: [&str; 3] = ["model.onnx", "tokenizer.json", "tokenizer_config.json"];
/// How fastembed's cache names the repository; the build's cache is in `build/`.
const FASTEMBED_REPO_DIR: &str = "models--Qdrant--all-MiniLM-L6-v2-onnx";
/// `Embedder.embed`'s default batch size.
const BATCH: usize = 32;

fn is_model_dir(dir: &Path) -> bool {
    MODEL_FILES.iter().all(|file| dir.join(file).is_file())
}

/// The newest-looking snapshot of the model in a fastembed cache: the revision
/// `refs/main` names, else any snapshot that holds all the files.
fn fastembed_snapshot(cache: &Path) -> Option<PathBuf> {
    let repo = cache.join(FASTEMBED_REPO_DIR);
    if let Ok(rev) = std::fs::read_to_string(repo.join("refs/main")) {
        let dir = repo.join("snapshots").join(rev.trim());
        if is_model_dir(&dir) {
            return Some(dir);
        }
    }
    let mut snapshots: Vec<PathBuf> =
        std::fs::read_dir(repo.join("snapshots")).ok()?.flatten().map(|e| e.path()).collect();
    snapshots.sort();
    snapshots.into_iter().find(|dir| is_model_dir(dir))
}

/// Finds the model directory: the explicit directory when one is given (and
/// then only it), else `minilm/` where `quill_core::sidecar::bundled_tool`
/// looks for the other tools (beside the executable, `../Resources` in a macOS
/// `.app`, `../share/quill-native` in a Linux package), else a fastembed cache.
fn locate(explicit: Option<PathBuf>, exe_dir: Option<&Path>, cache: Option<&Path>) -> Result<PathBuf, String> {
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
    if let Some(cache) = cache {
        if let Some(dir) = fastembed_snapshot(cache) {
            return Ok(dir);
        }
        tried.push(cache.join(FASTEMBED_REPO_DIR));
    }
    let tried: Vec<String> = tried.iter().map(|dir| dir.display().to_string()).collect();
    Err(format!(
        "the embedding model is not installed (looked in {}); set {MODEL_DIR_ENV} to a folder with {}",
        tried.join(", "),
        MODEL_FILES.join(", ")
    ))
}

/// Development builds fall back to the repository's own fastembed model cache.
fn dev_cache() -> Option<PathBuf> {
    cfg!(debug_assertions).then(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../build/fastembed-cache"))
}

/// The model `native/scripts/build-tools.sh` staged in `native/target/tools/minilm`, when it is there.
fn staged_model() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tools").join(MODEL_DIR);
    is_model_dir(&dir).then_some(dir)
}

fn find_model_dir() -> Result<PathBuf, String> {
    let explicit = std::env::var_os(MODEL_DIR_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| cfg!(debug_assertions).then(staged_model).flatten());
    let exe_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf));
    locate(explicit, exe_dir.as_deref(), dev_cache().as_deref())
}

/// fastembed's truncation length: a positive integer `model_max_length` (or
/// `max_length`) of `tokenizer_config.json`, the smaller when both are given.
fn max_context(config: &Path) -> Result<usize, String> {
    let text = std::fs::read_to_string(config).map_err(|e| format!("could not read {}: {e}", config.display()))?;
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("could not parse {}: {e}", config.display()))?;
    ["model_max_length", "max_length"]
        .iter()
        .filter_map(|key| json.get(key).and_then(serde_json::Value::as_u64).filter(|n| *n > 0))
        .filter_map(|n| usize::try_from(n).ok())
        .min()
        .ok_or_else(|| format!("{} gives no usable model_max_length", config.display()))
}

/// ONNX Runtime allows one environment per process: every session borrows this one, so a
/// second embedder (or two loading at once) cannot fail with "only one environment". The OCR
/// engine (`ocr.rs`) shares it.
pub(crate) fn environment() -> Result<&'static Environment, String> {
    static ENVIRONMENT: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENVIRONMENT
        .get_or_init(|| ort::init().build().map_err(|e| format!("ONNX Runtime could not start: {e}")))
        .as_ref()
        .map_err(Clone::clone)
}

/// The loaded model: ONNX session plus the tokenizer.
struct Engine {
    session: Session,
    tokenizer: Tokenizer,
}

impl Engine {
    fn load(dir: &Path) -> Result<Engine, String> {
        let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| format!("could not read the tokenizer in {}: {e}", dir.display()))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: max_context(&dir.join("tokenizer_config.json"))?,
                direction: TruncationDirection::Right,
                ..TruncationParams::default()
            }))
            .map_err(|e| format!("could not set up truncation: {e}"))?;
        let model = dir.join("model.onnx");
        let environment = environment()?;
        let load = || -> Result<Session, ort::Error> {
            Session::builder(environment)?
                .with_optimization_level(GraphOptimizationLevel::Level3)?
                .commit_from_file(&model)
        };
        let session = load().map_err(|e| format!("ONNX Runtime could not load {}: {e}", model.display()))?;
        Ok(Engine { session, tokenizer })
    }

    /// One batch: the vectors of `texts`, in order.
    fn embed_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let encodings = self
            .tokenizer
            .encode_batch(texts.iter().map(String::as_str).collect::<Vec<_>>(), true)
            .map_err(|e| format!("could not tokenize: {e}"))?;
        let rows = encodings.len();
        let width = encodings.first().map_or(0, |e| e.len());
        let mut ids = Vec::with_capacity(rows * width);
        let mut mask = Vec::with_capacity(rows * width);
        for encoding in &encodings {
            if encoding.len() != width {
                return Err("the tokenizer did not pad the batch to one length".to_string());
            }
            ids.extend(encoding.get_ids().iter().map(|&id| i64::from(id)));
            mask.extend(encoding.get_attention_mask().iter().map(|&m| i64::from(m)));
        }
        let run_error = |e: ort::Error| format!("embedding failed: {e}");
        let wants = |name: &str| self.session.inputs().iter().any(|input| input.name() == name);
        let mut inputs = vec![("input_ids", Tensor::from_array(([rows, width], ids)).map_err(run_error)?.into_dyn())];
        if wants("attention_mask") {
            inputs.push((
                "attention_mask",
                Tensor::from_array(([rows, width], mask.clone())).map_err(run_error)?.into_dyn(),
            ));
        }
        if wants("token_type_ids") {
            let types = vec![0i64; rows * width];
            inputs.push(("token_type_ids", Tensor::from_array(([rows, width], types)).map_err(run_error)?.into_dyn()));
        }
        let outputs = self.session.run(inputs).map_err(run_error)?;
        let (shape, hidden) = outputs[0].try_extract_tensor::<f32>().map_err(run_error)?;
        if shape.len() != 3 || shape[0] as usize != rows || shape[1] as usize != width {
            return Err(format!("the model returned an unexpected shape {shape:?}"));
        }
        Ok(mean_pool_normalized(hidden, &mask, rows, width, shape[2] as usize))
    }
}

/// fastembed's `normalize(mean_pooling(...))`: the mean of each text's token
/// vectors over the attention mask, summed in f64, then divided by its L2 norm
/// (floored at 1e-12) and rounded to f32 last.
fn mean_pool_normalized(hidden: &[f32], mask: &[i64], rows: usize, width: usize, dim: usize) -> Vec<Vec<f32>> {
    (0..rows)
        .map(|row| {
            let mut sum = vec![0.0f64; dim];
            let mut count = 0.0f64;
            for token in 0..width {
                if mask[row * width + token] == 0 {
                    continue;
                }
                count += 1.0;
                let vector = &hidden[(row * width + token) * dim..][..dim];
                for (total, value) in sum.iter_mut().zip(vector) {
                    *total += f64::from(*value);
                }
            }
            let count = count.max(1e-9);
            sum.iter_mut().for_each(|total| *total /= count);
            let norm = sum.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-12);
            sum.iter().map(|v| (v / norm) as f32).collect()
        })
        .collect()
}

/// The local MiniLM embedder. Cheap to create; the model loads on first use
/// and a failed load is retried on the next call (the model may have been
/// installed meanwhile).
pub struct LocalEmbedder {
    dir: Option<PathBuf>,
    engine: Mutex<Option<Engine>>,
}

impl LocalEmbedder {
    /// Finds the model the way the bundled tools are found, at first use.
    pub fn new() -> Self {
        LocalEmbedder { dir: None, engine: Mutex::new(None) }
    }

    /// Uses the model in `dir` instead of searching.
    #[cfg(test)]
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        LocalEmbedder { dir: Some(dir.into()), engine: Mutex::new(None) }
    }
}

impl Default for LocalEmbedder {
    fn default() -> Self {
        Self::new()
    }
}

impl Embed for LocalEmbedder {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut guard = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            let dir = match &self.dir {
                Some(dir) => dir.clone(),
                None => find_model_dir()?,
            };
            *guard = Some(Engine::load(&dir)?);
        }
        let engine = guard.as_mut().ok_or("the embedding model is not loaded")?;
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(BATCH) {
            vectors.extend(engine.embed_batch(batch)?);
        }
        Ok(vectors)
    }
}

/// The app-wide embedder, so the model loads once per process.
pub fn local() -> &'static LocalEmbedder {
    static LOCAL: OnceLock<LocalEmbedder> = OnceLock::new();
    LOCAL.get_or_init(LocalEmbedder::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quill_core::embed::{cosine, embed_one};
    use serde_json::Value;

    fn touch_model(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        for file in MODEL_FILES {
            std::fs::write(dir.join(file), b"x").unwrap();
        }
    }

    #[test]
    fn explicit_directory_wins_and_is_never_second_guessed() {
        let tmp = tempfile::tempdir().unwrap();
        let (explicit, exe) = (tmp.path().join("chosen"), tmp.path().join("bin"));
        touch_model(&explicit);
        touch_model(&exe.join(MODEL_DIR));
        assert_eq!(locate(Some(explicit.clone()), Some(&exe), None).unwrap(), explicit);

        let empty = tmp.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let err = locate(Some(empty), Some(&exe), None).unwrap_err();
        assert!(err.contains(MODEL_DIR_ENV) && err.contains("model.onnx"), "{err}");
    }

    #[test]
    fn bundled_model_is_found_in_the_places_the_other_tools_are() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("app/bin");
        std::fs::create_dir_all(&exe).unwrap();
        for place in ["", "../Resources", "../share/quill-native"] {
            let model = exe.join(place).join(MODEL_DIR);
            touch_model(&model);
            assert_eq!(locate(None, Some(&exe), None).unwrap(), exe.join(place).join(MODEL_DIR));
            std::fs::remove_dir_all(&model).unwrap();
        }
    }

    #[test]
    fn a_partial_bundle_directory_does_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let model = tmp.path().join(MODEL_DIR);
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(model.join("model.onnx"), b"x").unwrap();
        assert!(locate(None, Some(tmp.path()), None).is_err());
    }

    #[test]
    fn a_fastembed_cache_is_used_by_revision_or_by_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join(FASTEMBED_REPO_DIR);
        touch_model(&repo.join("snapshots/aaa"));
        touch_model(&repo.join("snapshots/bbb"));
        assert_eq!(locate(None, None, Some(tmp.path())).unwrap(), repo.join("snapshots/aaa"));
        std::fs::create_dir_all(repo.join("refs")).unwrap();
        std::fs::write(repo.join("refs/main"), "bbb\n").unwrap();
        assert_eq!(locate(None, None, Some(tmp.path())).unwrap(), repo.join("snapshots/bbb"));
    }

    #[test]
    fn nothing_found_is_an_error_that_says_where_it_looked() {
        let tmp = tempfile::tempdir().unwrap();
        let err = locate(None, Some(tmp.path()), Some(tmp.path())).unwrap_err();
        assert!(err.contains("not installed") && err.contains(MODEL_DIR) && err.contains(MODEL_DIR_ENV), "{err}");
    }

    #[test]
    fn a_missing_model_is_an_error_string_not_a_panic() {
        let tmp = tempfile::tempdir().unwrap();
        let embedder = LocalEmbedder::from_dir(tmp.path().join("nowhere"));
        assert!(embedder.embed(&["hello".to_string()]).is_err());
        assert!(embed_one(&embedder, "hello").is_err(), "a failed load must be retried, not cached");
    }

    #[test]
    fn max_context_takes_the_smaller_positive_integer() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("tokenizer_config.json");
        std::fs::write(&config, r#"{"model_max_length": 256, "max_length": 128}"#).unwrap();
        assert_eq!(max_context(&config).unwrap(), 128);
        std::fs::write(&config, r#"{"model_max_length": 1e30}"#).unwrap();
        assert!(max_context(&config).is_err());
        std::fs::write(&config, r#"{"model_max_length": 256}"#).unwrap();
        assert_eq!(max_context(&config).unwrap(), 256);
    }

    #[test]
    fn pooling_averages_the_unmasked_tokens_and_normalises() {
        // One text of three tokens (the last is padding) with a two-wide hidden state.
        let hidden = [3.0, 0.0, 3.0, 4.0, 100.0, 100.0];
        let out = mean_pool_normalized(&hidden, &[1, 1, 0], 1, 3, 2);
        // mean = (3, 2); norm = sqrt(13)
        let norm = 13.0f64.sqrt();
        assert!((f64::from(out[0][0]) - 3.0 / norm).abs() < 1e-6);
        assert!((f64::from(out[0][1]) - 2.0 / norm).abs() < 1e-6);
    }

    fn fixtures() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/embed_cases.json")).unwrap()
    }

    fn floats(value: &Value) -> Vec<f32> {
        value.as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect()
    }

    /// The model directory for the parity tests: `QUILL_EMBED_MODEL_DIR`, else the model
    /// `build-tools.sh` staged, else the repository's build cache. A machine with none of them
    /// cannot run them.
    fn model_for_tests() -> Option<PathBuf> {
        let explicit =
            std::env::var_os(MODEL_DIR_ENV).filter(|v| !v.is_empty()).map(PathBuf::from).or_else(staged_model);
        let cache = Path::new(env!("CARGO_MANIFEST_DIR")).join("../build/fastembed-cache");
        match locate(explicit, None, Some(&cache)) {
            Ok(dir) => Some(dir),
            Err(why) => {
                eprintln!("skipping: {why}");
                None
            }
        }
    }

    #[test]
    fn vectors_match_the_python_embedder() {
        let Some(dir) = model_for_tests() else { return };
        let cases = fixtures();
        let texts: Vec<String> =
            cases["texts"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect();
        let expected: Vec<Vec<f32>> = cases["vectors"].as_array().unwrap().iter().map(floats).collect();
        let embedder = LocalEmbedder::from_dir(dir);
        let got = embedder.embed(&texts).unwrap();
        assert_eq!(got.len(), expected.len());
        for (i, (got, want)) in got.iter().zip(&expected).enumerate() {
            assert_eq!(got.len(), 384);
            let worst = got.iter().zip(want).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(worst < 1e-4, "text {i} differs from fastembed by {worst}");
        }
        let cosines = cases["cosine"].as_array().unwrap();
        for (i, a) in got.iter().enumerate() {
            let want = floats(&cosines[i]);
            for (j, b) in got.iter().enumerate() {
                let diff = (cosine(a, b) - want[j]).abs();
                assert!(diff < 1e-5, "cosine({i}, {j}) differs from Python by {diff}");
            }
        }
    }

    #[test]
    fn batching_does_not_change_the_vectors() {
        let Some(dir) = model_for_tests() else { return };
        let cases = fixtures();
        let texts: Vec<String> =
            cases["texts"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect();
        let expected: Vec<Vec<f32>> = cases["vectors"].as_array().unwrap().iter().map(floats).collect();
        // 3 batches of 32/32/5 with texts of very different lengths in each.
        let many: Vec<String> = (0..69).map(|i| texts[i % texts.len()].clone()).collect();
        let got = LocalEmbedder::from_dir(dir).embed(&many).unwrap();
        assert_eq!(got.len(), many.len());
        for (i, vector) in got.iter().enumerate() {
            let worst =
                vector.iter().zip(&expected[i % texts.len()]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(worst < 1e-4, "text {i} drifted by {worst} when batched");
        }
    }
}
