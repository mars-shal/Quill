//! Stable source and passage identities for research verification
//! (`utilis/passages.py`).
//!
//! `Source -> Passage -> Claim`: a source key prefers a DOI, then the URL; a
//! passage key is the source key plus its ordinal. Offsets are in characters,
//! as Python's `str` indexes them.

use serde_json::{json, Map, Value};

use super::text::{re, split_after};
use crate::verify::py_strip;

/// SHA-1 of `data`. `hashlib.sha1` names the sources, so the digest has to be
/// the same; nothing else here depends on it being strong.
pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend(((data.len() as u64) * 8).to_be_bytes());
    for block in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (word, bytes) in w.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (slot, add) in state.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(add);
        }
    }
    let mut digest = [0u8; 20];
    for (bytes, word) in digest.chunks_exact_mut(4).zip(state) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn clen(text: &str) -> usize {
    text.chars().count()
}

/// `_clean`: line endings normalised, runs of blanks collapsed, blank-line runs
/// cut to one, trimmed.
fn clean(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = re!(r"[ \t]+").replace_all(&text, " ");
    let text = re!(r"\n{3,}").replace_all(&text, "\n\n");
    py_strip(&text).to_string()
}

/// `_key`: the first 16 hex digits of the SHA-1 of the lowercased, trimmed value.
fn key(value: &str) -> String {
    let digest = sha1(py_strip(value).to_lowercase().as_bytes());
    digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()[..16]
        .to_string()
}

/// `source_id`: a DOI first, a URL second.
pub fn source_id(url: &str, doi: &str) -> Result<String, String> {
    let doi = py_strip(doi).to_lowercase();
    if !doi.is_empty() {
        return Ok(format!("src_{}", key(&format!("doi:{doi}"))));
    }
    let url = py_strip(url);
    if !url.is_empty() {
        return Ok(format!("src_{}", key(&format!("url:{url}"))));
    }
    Err("source_id needs a DOI or URL".into())
}

/// A page or paper that evidence is drawn from.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub id: String,
    pub url: String,
    pub doi: String,
    pub title: String,
    /// `web`, `pdf` or `abstract`.
    pub kind: String,
    pub is_pdf: bool,
    pub ocr: bool,
    pub venue: String,
    pub year: Option<i64>,
    pub text: String,
    pub meta: Map<String, Value>,
}

impl Source {
    /// `Source.build`: the id from the DOI or URL, the text cleaned.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        url: &str,
        doi: &str,
        title: &str,
        kind: &str,
        is_pdf: bool,
        ocr: bool,
        venue: &str,
        year: Option<i64>,
        text: &str,
    ) -> Result<Self, String> {
        Ok(Self {
            id: source_id(url, doi)?,
            url: url.to_string(),
            doi: doi.to_string(),
            title: title.to_string(),
            kind: kind.to_string(),
            is_pdf,
            ocr,
            venue: venue.to_string(),
            year,
            text: clean(text),
            meta: Map::new(),
        })
    }

    /// `Source.to_dict`.
    pub fn to_value(&self, include_text: bool) -> Value {
        let mut data = json!({
            "id": self.id,
            "url": self.url,
            "doi": self.doi,
            "title": self.title,
            "kind": self.kind,
            "is_pdf": self.is_pdf,
            "ocr": self.ocr,
            "venue": self.venue,
            "year": self.year,
        });
        if let Some(map) = data.as_object_mut() {
            map.extend(self.meta.clone());
            if include_text {
                map.insert("text".into(), json!(self.text));
            }
        }
        data
    }
}

/// A chunk of a source's text with a stable id and character offsets.
#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    pub id: String,
    pub source_id: String,
    pub ordinal: usize,
    pub text: String,
    pub start: usize,
    pub end: usize,
}

impl Passage {
    /// `Passage.to_dict`.
    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "source_id": self.source_id,
            "ordinal": self.ordinal,
            "text": self.text,
            "chars": clen(&self.text),
            "start": self.start,
            "end": self.end,
        })
    }
}

/// Characters `from..from + count` of `text`.
fn slice_chars(text: &str, from: usize, count: usize) -> String {
    text.chars().skip(from).take(count).collect()
}

/// `_split_units`: paragraphs first, then sentences, then a hard split.
fn split_units(text: &str, max_chars: usize) -> Vec<String> {
    let mut units = Vec::new();
    for paragraph in re!(r"\n(?:\s|[\x1c-\x1f])*\n").split(text) {
        let paragraph = clean(paragraph);
        if paragraph.is_empty() {
            continue;
        }
        if clen(&paragraph) <= max_chars {
            units.push(paragraph);
            continue;
        }
        let mut current = String::new();
        for sentence in split_after(&paragraph, &['.', '!', '?'])
            .iter()
            .map(|s| py_strip(s))
            .filter(|s| !s.is_empty())
        {
            let length = clen(sentence);
            if length > max_chars {
                if !current.is_empty() {
                    units.push(std::mem::take(&mut current));
                }
                for from in (0..length).step_by(max_chars) {
                    units.push(slice_chars(sentence, from, max_chars));
                }
                continue;
            }
            if !current.is_empty() && clen(&current) + 1 + length > max_chars {
                units.push(std::mem::replace(&mut current, sentence.to_string()));
            } else {
                current = py_strip(&format!("{current} {sentence}")).to_string();
            }
        }
        if !current.is_empty() {
            units.push(current);
        }
    }
    units
}

/// `chunk_text`: prose split into readable passage units without losing characters.
pub fn chunk_text(text: &str, max_chars: usize) -> Vec<String> {
    let clean = clean(text);
    if clean.is_empty() {
        return Vec::new();
    }
    if clen(&clean) <= max_chars {
        return vec![clean];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    for unit in split_units(&clean, max_chars) {
        if !current.is_empty() && clen(&current) + 2 + clen(&unit) > max_chars {
            chunks.push(std::mem::replace(&mut current, unit));
        } else {
            current = py_strip(&format!("{current}\n\n{unit}")).to_string();
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// `build_passages`: passage records with stable ids and character offsets.
pub fn build_passages(source: &Source, max_chars: usize) -> Vec<Passage> {
    let text = clean(&source.text);
    let mut passages = Vec::new();
    let mut cursor = 0usize;
    for (ordinal, chunk) in chunk_text(&text, max_chars).into_iter().enumerate() {
        let cursor_byte = text
            .char_indices()
            .nth(cursor)
            .map_or(text.len(), |(at, _)| at);
        let start = text[cursor_byte..].find(&chunk).map_or(cursor, |at| {
            cursor + clen(&text[cursor_byte..cursor_byte + at])
        });
        let end = start + clen(&chunk);
        passages.push(Passage {
            id: format!("{}:p{ordinal:03}", source.id),
            source_id: source.id.clone(),
            ordinal,
            text: chunk,
            start,
            end,
        });
        cursor = end;
    }
    passages
}

/// `build_corpus`: `(source_rows, passage_rows)` for a research payload.
pub fn build_corpus(sources: &[Source], max_chars: usize) -> (Vec<Value>, Vec<Value>) {
    let mut source_rows = Vec::new();
    let mut passage_rows = Vec::new();
    for source in sources {
        source_rows.push(source.to_value(false));
        passage_rows.extend(
            build_passages(source, max_chars)
                .iter()
                .map(Passage::to_value),
        );
    }
    (source_rows, passage_rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(digest: [u8; 20]) -> String {
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_matches_the_published_vectors() {
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn a_source_needs_a_doi_or_a_url() {
        assert!(source_id("", "  ").is_err());
        assert_eq!(
            source_id("https://a.example/x", "").unwrap(),
            source_id(" https://a.example/x ", "").unwrap()
        );
        assert_ne!(
            source_id("https://a.example/x", "10.1/A").unwrap(),
            source_id("https://a.example/x", "").unwrap()
        );
        assert_eq!(
            source_id("u", "10.1/A").unwrap(),
            source_id("v", "10.1/a").unwrap()
        );
    }
}
