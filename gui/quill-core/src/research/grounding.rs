//! Claim extraction and corpus grounding (`utilis/grounding.py`).
//!
//! Small models confabulate plausible, specific, checkable detail: measurements,
//! dates, grants, named researchers. Two findings shaped the Python module:
//! corpus absence is an *unverified* signal, never a verdict, and precision is
//! only a fabrication signal in some domains, so every precision rule is
//! profile-gated. A claim may only reach the output corroborated, or be removed.
//!
//! Python's `re` has look-arounds the `regex` crate lacks; the numeric and year
//! patterns that use them are matched by hand below, backtracking in the order
//! the Python alternatives are tried.

use std::collections::{BTreeSet, HashSet};

use serde_json::{json, Value};

use super::scan::{numerics, years, Chars};
use super::text::{re, round3, split_after};
use crate::verify::py_strip;

/// The grounding rules block the writer's prompt carries (`GROUNDING_RULES`).
pub const GROUNDING_RULES: &str = "\nGROUNDING:\n- State a figure, date, measurement, or named source ONLY if it appears in the\n  research context below. Do not round, estimate, or infer numbers.\n- If the context does not supply the specific value, describe the finding\n  qualitatively (\"substantial\", \"in several stages\", \"over many decades\")\n  without inventing a number, name, institution, or grant.\n- Never invent a named person, institution, publication, grant, or budget.\n";

/// Domain policy: precision rules are only meaningful per domain.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub name: String,
    pub decimal_precision_is_signal: bool,
    pub round_specificity_is_signal: bool,
    pub authority_clusters_are_signal: bool,
    pub external_search_cap: usize,
    pub max_rewrite_attempts: usize,
}

impl Default for Profile {
    fn default() -> Self {
        Self::named("general", false, false)
    }
}

impl Profile {
    fn named(name: &str, decimal: bool, round: bool) -> Self {
        Self {
            name: name.into(),
            decimal_precision_is_signal: decimal,
            round_specificity_is_signal: round,
            authority_clusters_are_signal: true,
            external_search_cap: 3,
            max_rewrite_attempts: 2,
        }
    }

    /// `Profile.detect`: a heuristic choice from the concept and prompt.
    pub fn detect(concept: &str, prompt: &str) -> Self {
        let blob = format!("{concept} {prompt}").to_lowercase();
        let any = |words: &[&str]| words.iter().any(|word| blob.contains(word));
        let history = any(&[
            "colosseum",
            "stadium",
            "amphitheatre",
            "amphitheater",
            "roman",
            "empire",
            "ancient",
            "medieval",
            "archaeolog",
            "heritage",
            "ruins",
            "monument",
            "dynasty",
            "civilisation",
            "civilization",
            "antiquity",
        ]);
        let engineering = any(&[
            "circuit",
            "sensor",
            "pcb",
            "embedded",
            "firmware",
            "algorithm",
            "throughput",
            "latency",
            "microcontroller",
            "simulation",
            "protocol",
            "bandwidth",
            "model",
        ]) && !history;
        if history {
            Self::named("historical", true, true)
        } else if engineering {
            Self::named("engineering", false, false)
        } else {
            Self::default()
        }
    }

    /// `Profile.from_env`: `GROUNDING_PROFILE` forces a profile, else `fallback`.
    pub fn from_env(fallback: Option<Self>) -> Self {
        Self::forced(
            &std::env::var("GROUNDING_PROFILE").unwrap_or_default(),
            fallback,
        )
    }

    /// The profile a `GROUNDING_PROFILE` value names, else `fallback`.
    pub(super) fn forced(raw: &str, fallback: Option<Self>) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "historical" => Self::named("historical", true, true),
            "engineering" => Self::named("engineering", false, false),
            "general" => Self::default(),
            _ => fallback.unwrap_or_default(),
        }
    }
}

/// One checkable claim pulled out of prose.
#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    pub text: String,
    /// `numeric`, `year`, `person`, `institution`, `grant`, `press` or `quote`.
    pub kind: String,
    pub value: String,
    pub unit: String,
    /// `corroborated`, `absent` or `escalated`.
    pub signal: String,
    pub precision_signal: bool,
    pub detail: String,
}

impl Claim {
    fn new(text: String, kind: &str, value: String, detail: String) -> Self {
        Self {
            text,
            kind: kind.into(),
            value,
            unit: String::new(),
            signal: "absent".into(),
            precision_signal: false,
            detail,
        }
    }

    /// `Claim.to_dict`.
    pub fn to_value(&self) -> Value {
        json!({
            "text": self.text.chars().take(80).collect::<String>(),
            "kind": self.kind,
            "value": self.value,
            "unit": self.unit,
            "signal": self.signal,
            "precision_signal": self.precision_signal,
            "detail": self.detail,
        })
    }
}

// ---------------------------------------------------------------------------
// Extraction
// ---------------------------------------------------------------------------

/// Claims in the order found, without repeats of the same kind and text.
#[derive(Default)]
struct Collector {
    claims: Vec<Claim>,
    seen: HashSet<(String, String)>,
}

impl Collector {
    fn push(&mut self, claim: Claim) {
        if self
            .seen
            .insert((claim.kind.clone(), claim.text.to_lowercase()))
        {
            self.claims.push(claim);
        }
    }
}

/// `extract_claims`: checkable claims out of prose, deterministically. No LLM.
pub fn extract_claims(text: &str, profile: &Profile) -> Vec<Claim> {
    let doc = Chars::new(text);
    let mut out = Collector::default();

    for year in years(&doc.chars) {
        let matched = doc.slice(year.start, year.end);
        out.push(Claim::new(
            py_strip(&matched).to_string(),
            "year",
            year.year,
            doc.sentence_around(year.start, year.end),
        ));
    }

    for m in numerics(&doc.chars) {
        let unit = py_strip(&m.unit).to_string();
        let num = m.num.replace(',', "");
        if unit.is_empty() && num.chars().count() < 3 {
            continue; // bare small integers are ordinals, not measurements
        }
        if matches!(
            unit.to_lowercase().as_str(),
            "" | "ad" | "bc" | "ce" | "bce"
        ) && num.chars().count() < 4
        {
            continue;
        }
        let matched = doc.slice(m.start, m.end);
        let matched = py_strip(&matched).to_string();
        let mut claim = Claim::new(
            matched.clone(),
            "numeric",
            num,
            doc.sentence_around(m.start, m.end),
        );
        claim.unit = unit;
        claim.precision_signal =
            re!(r"(?i)\A(?:\d+\.\d+\s*(?:m|km|cm|mm|%|m\x{b2}|m2|kg|\x{b0}C)?\b)\z")
                .is_match(&matched);
        out.push(claim);
    }

    let mut collect = |pattern: &regex::Regex,
                       kind: &str,
                       value: &dyn Fn(&regex::Captures) -> String,
                       cap: usize| {
        for caps in pattern.captures_iter(text) {
            let whole = caps.get(0).expect("group 0");
            let (start, end) = (doc.at(whole.start()), doc.at(whole.end()));
            out.push(Claim::new(
                py_strip(whole.as_str()).chars().take(cap).collect(),
                kind,
                value(&caps),
                doc.sentence_around(start, end),
            ));
        }
    };
    collect(
        re!(r"\b(?:Dr|Prof|Professor|Mr|Ms|Mrs)\.?\s+([A-Z][a-z]+(?:\s+[A-Z][a-z]+){0,2})"),
        "person",
        &|caps| caps[1].to_string(),
        usize::MAX,
    );
    collect(
        re!(
            r"\b([A-Z][\w&.\-]*(?:\s+[A-Z][\w&.\-]*){0,4})\s+(University|Institute|Polytechnic|Academy|Council|Laboratory|Laboratories|Faculty|College|Foundation|Society|Association)\b"
        ),
        "institution",
        &|caps| format!("{} {}", &caps[1], &caps[2]),
        usize::MAX,
    );
    collect(
        re!(
            r"(?i)[\x{20ac}$\x{a3}]\s?[\d,]+(?:\s?(?:million|thousand|billion|m|bn|k))?|\b(?:grant|award|funding|budget|allocation)\b[^.;]{0,60}"
        ),
        "grant",
        &|caps| py_strip(&caps[0]).chars().take(40).collect(),
        80,
    );
    collect(
        re!(
            r"\b([A-Z][\w&.\-]+\s+Press|Journal of [A-Z][\w\s]{2,40}|Transactions of [A-Z][\w\s]{2,40})\b"
        ),
        "press",
        &|caps| caps[1].to_string(),
        usize::MAX,
    );
    for caps in re!(r#"["\x{201c}]([^"\x{201d}\n]{4,120})["\x{201d}]"#).captures_iter(text) {
        let whole = caps.get(0).expect("group 0");
        let value = caps[1]
            .trim_matches(&[' ', ',', '.', ';', ':', '!', '?'][..])
            .to_string();
        // Pure-number quotes ("2014") are already year claims.
        if value.chars().count() < 3 || !value.chars().any(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        let (start, end) = (doc.at(whole.start()), doc.at(whole.end()));
        out.push(Claim::new(
            py_strip(whole.as_str()).to_string(),
            "quote",
            value,
            doc.sentence_around(start, end),
        ));
    }
    let mut claims = out.claims;

    if profile.round_specificity_is_signal {
        for claim in claims.iter_mut() {
            if claim.kind == "numeric"
                && !claim.precision_signal
                && !claim.unit.is_empty()
                && !claim.value.contains('.')
                && claim.value.chars().count() >= 3
            {
                claim.precision_signal = true;
                if claim.detail.is_empty() {
                    claim.detail = "round/precise measurement".into();
                }
            }
        }
    }
    if profile.decimal_precision_is_signal {
        for claim in claims.iter_mut() {
            if matches!(claim.kind.as_str(), "numeric" | "year") && claim.value.contains('.') {
                claim.precision_signal = true;
            }
        }
    }
    claims
}

// ---------------------------------------------------------------------------
// Corroboration
// ---------------------------------------------------------------------------

/// `_norm_tokens`: lowercase `[a-z0-9]+` runs.
fn norm_tokens(value: &str) -> Vec<String> {
    re!(r"[a-z0-9]+")
        .find_iter(&value.to_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

/// The corpus, tokenised once and reused across claims.
pub struct CorpusIndex {
    tokens: Vec<String>,
    lower_text: String,
}

impl CorpusIndex {
    pub fn new(corpus: &str) -> Self {
        Self {
            tokens: norm_tokens(corpus),
            lower_text: corpus.to_lowercase(),
        }
    }
}

/// Python's `format(x, "g")`: six significant digits, exponent form outside 1e-4..1e6.
fn format_g(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    if !x.is_finite() {
        return if x.is_nan() {
            "nan"
        } else if x > 0.0 {
            "inf"
        } else {
            "-inf"
        }
        .into();
    }
    let trim = |s: &str| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s.to_string()
        }
    };
    let sci = format!("{x:.5e}");
    let (mantissa, exponent) = sci.split_once('e').expect("an exponent");
    let exponent: i32 = exponent.parse().expect("an integer exponent");
    if !(-4..6).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exponent.abs())
    } else {
        trim(&format!("{x:.*}", (5 - exponent).max(0) as usize))
    }
}

/// `n:,` for a non-negative integer given as digits.
fn with_commas(digits: &str) -> String {
    let (sign, digits) = digits.strip_prefix('-').map_or(("", digits), |d| ("-", d));
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{sign}{out}")
}

/// `_value_variants`: the value and the spellings a corpus may use for it.
fn value_variants(value: &str) -> Vec<String> {
    let mut out = vec![value.to_string()];
    if let Ok(number) = value.trim().parse::<f64>() {
        if number.is_finite() && number.fract() == 0.0 {
            let digits = format!("{number:.0}");
            out.push(with_commas(&digits));
            out.push(digits);
        }
        out.push(format_g(number));
    }
    let mut seen = HashSet::new();
    out.retain(|v| !v.is_empty() && seen.insert(v.clone()));
    out
}

fn value_present(value: &str, index: &CorpusIndex) -> bool {
    if value.is_empty() {
        return false;
    }
    if index.lower_text.contains(&value.to_lowercase()) {
        return true;
    }
    value.trim().parse::<f64>().is_ok()
        && value_variants(value)
            .iter()
            .any(|v| index.lower_text.contains(&v.to_lowercase()))
}

const STOP: &[&str] = &[
    "the", "and", "for", "that", "with", "from", "this", "which", "were", "was", "are", "have",
    "has", "had", "not", "but", "they", "them", "their", "its", "his", "her", "into", "over",
    "under", "during", "while", "after", "before", "between", "about", "also", "more", "than",
    "then", "when", "where", "these", "those", "such", "been", "being", "does", "did", "can",
    "could", "would", "should", "may", "might", "will", "shall", "there",
];

const ANCHOR_WINDOW: usize = 40;
const PROXIMITY_MIN: f64 = 0.34;

/// `_proximity_support`: the best fraction of the claim's anchor terms found near
/// an occurrence of the value in the corpus.
///
/// Requiring only that the digits appear is worthless (every four-digit year
/// collides with some date in a long article); requiring the claim's own
/// vocabulary *near* the number separates a corroborated figure from a coincidence.
fn proximity_support(value: &str, tokens: &[String], index: &CorpusIndex) -> f64 {
    let value_tokens: BTreeSet<String> = norm_tokens(value).into_iter().collect();
    let anchors: BTreeSet<&String> = tokens
        .iter()
        .filter(|t| {
            t.chars().count() > 3 && !STOP.contains(&t.as_str()) && !value_tokens.contains(*t)
        })
        .collect();
    if anchors.is_empty() {
        return 0.0;
    }
    let corpus = &index.tokens;
    let mut best = 0.0f64;
    for variant in value_variants(value) {
        let needle = norm_tokens(&variant);
        let span = needle.len();
        if span == 0 || corpus.len() < span {
            continue;
        }
        for (i, window) in corpus.windows(span).enumerate() {
            if window != needle.as_slice() {
                continue;
            }
            let near: BTreeSet<&String> = corpus
                [i.saturating_sub(ANCHOR_WINDOW)..(i + ANCHOR_WINDOW + span).min(corpus.len())]
                .iter()
                .collect();
            let fraction = anchors.intersection(&near).count() as f64 / anchors.len() as f64;
            if fraction > best {
                best = fraction;
                if best >= 0.999 {
                    return 1.0;
                }
            }
        }
    }
    round3(best)
}

/// `corroborate`: whether the claim's value appears in the corpus next to its
/// own context. Sets the claim's signal and detail.
pub fn corroborate(claim: &mut Claim, index: &CorpusIndex) -> bool {
    let value = py_strip(&claim.value).to_string();
    let basis = if claim.detail.is_empty() {
        &claim.text
    } else {
        &claim.detail
    };
    let tokens = norm_tokens(basis);
    if !value_present(&value, index) {
        claim.signal = "absent".into();
        claim.detail = format!("{} [value not in corpus]", claim.detail);
        return false;
    }
    if claim.kind == "quote" {
        // The quoted phrase appearing IS the corroboration.
        claim.signal = "corroborated".into();
        claim.detail = format!("{} [quoted phrase in corpus]", claim.detail);
        return true;
    }
    let support = proximity_support(&value, &tokens, index);
    let entity = matches!(
        claim.kind.as_str(),
        "person" | "institution" | "press" | "grant"
    );
    if support >= PROXIMITY_MIN {
        claim.signal = "corroborated".into();
        claim.detail = format!("{} [proximity={support:.2}]", claim.detail);
        return true;
    }
    claim.signal = "absent".into();
    let label = if entity {
        "entity proximity"
    } else {
        "proximity"
    };
    claim.detail = format!("{} [{label}={support:.2}]", claim.detail);
    false
}

/// `verify`: corroborate a section's claims and summarise the outcome.
pub fn verify(claims: &mut [Claim], corpus: &str, profile: &Profile) -> Value {
    let index = CorpusIndex::new(corpus);
    for claim in claims.iter_mut() {
        corroborate(claim, &index);
    }
    let absent: Vec<&Claim> = claims
        .iter()
        .filter(|c| c.signal != "corroborated")
        .collect();
    let precision = absent.iter().filter(|c| c.precision_signal).count();
    let authority: Vec<&&Claim> = absent
        .iter()
        .filter(|c| {
            profile.authority_clusters_are_signal
                && matches!(
                    c.kind.as_str(),
                    "person" | "institution" | "grant" | "press"
                )
        })
        .collect();
    let kinds: BTreeSet<&str> = authority.iter().map(|c| c.kind.as_str()).collect();
    // Python's `a or (b and c)` leaves an empty list behind when nothing is
    // suspect; callers only read its truthiness, so the shape is kept.
    let escalate = if kinds.len() >= 2 {
        json!(true)
    } else if authority.is_empty() {
        json!([])
    } else {
        json!(authority
            .iter()
            .any(|c| matches!(c.kind.as_str(), "person" | "grant")))
    };
    json!({
        "total": claims.len(),
        "corroborated": claims.len() - absent.len(),
        "unverified": absent.len(),
        "precision_suspects": precision,
        "authority_suspects": authority.len(),
        "escalate": escalate,
        "escalate_queries": authority
            .iter()
            .take(profile.external_search_cap)
            .map(|c| c.text.clone())
            .collect::<Vec<_>>(),
        "claims": claims.iter().map(Claim::to_value).collect::<Vec<_>>(),
    })
}

/// `strip_unverified`: sentences whose claims are all unverified are removed, so
/// the surrounding argument survives and the claim never reaches the output.
pub fn strip_unverified(text: &str, claims: &[Claim]) -> (String, usize) {
    if !claims.iter().any(|c| c.signal != "corroborated") {
        return (text.to_string(), 0);
    }
    let mut kept = Vec::new();
    let mut dropped = 0;
    for sentence in split_after(text, &['.', '!', '?']) {
        let offending = claims.iter().any(|c| {
            c.signal != "corroborated"
                && (sentence.contains(&c.text)
                    || (!c.detail.is_empty()
                        && sentence.contains(&c.detail.chars().take(40).collect::<String>())))
        });
        let vouched = claims
            .iter()
            .any(|c| c.signal == "corroborated" && sentence.contains(&c.text));
        if offending && !vouched {
            dropped += 1;
            continue;
        }
        kept.push(sentence);
    }
    (py_strip(&kept.join(" ")).to_string(), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(claims: &[Claim], kind: &str) -> Vec<String> {
        claims
            .iter()
            .filter(|c| c.kind == kind)
            .map(|c| c.text.clone())
            .collect()
    }

    #[test]
    fn numbers_and_years_are_matched_like_the_python_patterns() {
        let claims = extract_claims(
            "The arena held 50,000 spectators; it was 189 m tall, cost $2.5 million, opened in AD 800 and 1968. See 12 notes and 5 apples.",
            &Profile::default(),
        );
        assert_eq!(texts(&claims, "year"), ["189", "AD 800", "1968"]);
        let numeric = texts(&claims, "numeric");
        assert!(numeric.contains(&"50,000".to_string()), "{numeric:?}");
        assert!(numeric.contains(&"189 m".to_string()), "{numeric:?}");
        assert!(
            !numeric.iter().any(|t| t == "12" || t == "5"),
            "bare small integers are ordinals: {numeric:?}"
        );
    }

    #[test]
    fn g_format_follows_python() {
        assert_eq!(format_g(1928.0), "1928");
        assert_eq!(format_g(2500000.0), "2.5e+06");
        assert_eq!(format_g(0.6), "0.6");
        assert_eq!(format_g(12345.678), "12345.7");
        assert_eq!(format_g(0.00001234), "1.234e-05");
        assert_eq!(with_commas("2500000"), "2,500,000");
    }

    #[test]
    fn a_figure_is_corroborated_only_next_to_its_own_context() {
        let corpus = "The amphitheatre arena had seats for 50,000 spectators in total.";
        let mut claims = extract_claims("The arena seated 50,000 spectators.", &Profile::default());
        let report = verify(&mut claims, corpus, &Profile::default());
        assert_eq!(report["corroborated"], 1, "{report}");
        let mut invented =
            extract_claims("The arena seated 70,000 spectators.", &Profile::default());
        let report = verify(&mut invented, corpus, &Profile::default());
        assert_eq!(report["unverified"], 1, "{report}");
    }
}
