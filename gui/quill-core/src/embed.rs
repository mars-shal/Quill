//! The seam for local sentence embeddings.
//!
//! The Python pipeline embeds text with `utilis/embeddings.py` (fastembed,
//! all-MiniLM-L6-v2). The native app runs the same model through ONNX Runtime,
//! and that dependency lives in the native crate: this module holds only the
//! trait it implements and the small helpers every caller shares, so
//! `quill-core` (and with it the Tauri app) stays free of ONNX.
//!
//! The helpers reproduce what the Python `Embedder` offers its callers, so a
//! threshold tuned against one means the same against the other.

/// A sentence embedder. Implementations may be slow (model load, inference):
/// call them from background work, never from the UI thread.
pub trait Embed: Send + Sync {
    /// One vector per input text, in order. A model that cannot be loaded is
    /// an error string, never a panic.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
}

/// `Embedder.embed`: embeds the texts that are not blank and returns one vector
/// for each of them. Blank texts are dropped, so the result can be shorter than
/// the input (the Python side does the same); an input with nothing to embed
/// returns an empty list without touching the model.
pub fn embed_texts(embedder: &dyn Embed, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
    let items: Vec<String> = texts
        .iter()
        .filter(|t| !t.trim().is_empty())
        .cloned()
        .collect();
    if items.is_empty() {
        return Ok(Vec::new());
    }
    embedder.embed(&items)
}

/// `Embedder.embed_one`: the vector for a single text.
pub fn embed_one(embedder: &dyn Embed, text: &str) -> Result<Vec<f32>, String> {
    embed_texts(embedder, &[text.to_string()])?
        .into_iter()
        .next()
        .ok_or_else(|| "nothing to embed: the text is blank".to_string())
}

/// `Embedder.cosine`: cosine similarity in -1..1. Empty vectors, vectors of
/// different lengths and zero vectors score 0; the sums run in `f64`, as
/// Python's do, and the result is clamped against rounding.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0f64, 0.0f64, 0.0f64);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let (na, nb) = (na.sqrt(), nb.sqrt());
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    (dot / (na * nb)).clamp(-1.0, 1.0) as f32
}

/// `Embedder.similarity`: cosine mapped to 0..1, where 0.5 is the neutral,
/// independent baseline the concept, research and plagiarism thresholds use.
pub fn similarity(a: &[f32], b: &[f32]) -> f32 {
    (cosine(a, b) + 1.0) / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Records what it was asked to embed and answers with the text length.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<Vec<String>>>);

    impl Embed for Recorder {
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
            self.0.lock().unwrap().push(texts.to_vec());
            Ok(texts.iter().map(|t| vec![t.len() as f32]).collect())
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn cosine_of_identical_opposite_and_orthogonal_vectors() {
        assert!(close(cosine(&[1.0, 2.0, 3.0], &[1.0, 2.0, 3.0]), 1.0));
        assert!(close(cosine(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]), -1.0));
        assert!(close(cosine(&[1.0, 0.0], &[0.0, 1.0]), 0.0));
        assert!(close(cosine(&[3.0, 4.0], &[4.0, 3.0]), 24.0 / 25.0));
    }

    #[test]
    fn cosine_degenerate_inputs_score_zero() {
        assert_eq!(cosine(&[], &[]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 1.0]), 0.0);
        assert_eq!(cosine(&[1.0, 1.0], &[0.0, 0.0]), 0.0);
    }

    #[test]
    fn cosine_is_clamped_against_rounding() {
        let v = [0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7];
        let c = cosine(&v, &v);
        assert!((-1.0..=1.0).contains(&c));
    }

    #[test]
    fn similarity_maps_cosine_onto_zero_to_one() {
        assert!(close(similarity(&[1.0, 0.0], &[1.0, 0.0]), 1.0));
        assert!(close(similarity(&[1.0, 0.0], &[-1.0, 0.0]), 0.0));
        assert!(close(similarity(&[1.0, 0.0], &[0.0, 1.0]), 0.5));
        assert!(close(similarity(&[], &[1.0]), 0.5));
    }

    #[test]
    fn embed_texts_skips_blank_texts_like_the_python_embedder() {
        let rec = Recorder::default();
        let texts = [
            "one".to_string(),
            "  \n".to_string(),
            String::new(),
            "three".to_string(),
        ];
        let out = embed_texts(&rec, &texts).unwrap();
        assert_eq!(out, vec![vec![3.0], vec![5.0]]);
        assert_eq!(
            rec.0.lock().unwrap().as_slice(),
            [vec!["one".to_string(), "three".to_string()]]
        );
    }

    #[test]
    fn embed_texts_with_nothing_to_embed_never_calls_the_model() {
        let rec = Recorder::default();
        assert!(embed_texts(&rec, &[]).unwrap().is_empty());
        assert!(embed_texts(&rec, &[" ".to_string()]).unwrap().is_empty());
        assert!(rec.0.lock().unwrap().is_empty());
    }

    #[test]
    fn embed_one_returns_the_single_vector_or_an_error_for_blank_text() {
        let rec = Recorder::default();
        assert_eq!(embed_one(&rec, "abcd").unwrap(), vec![4.0]);
        assert!(embed_one(&rec, "   ").is_err());
    }
}
