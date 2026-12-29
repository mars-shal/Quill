//! The assistant's small helpers, answered in Rust instead of by the sidecar.
//!
//! Each function here is one of the sidecar's thin routes (`api.py`'s `_complete`,
//! `_questionnaire`, ...) with the same prompt, the same limits and the same reply shape,
//! so `chat::*` can call it in place of the HTTP request and every caller keeps parsing
//! what it always parsed. The model call itself is [`llm::complete`].

use serde_json::{json, Value};

use crate::chat::{ChatTurn, ResolvedProvider};
use crate::error::{AppError, AppResult};
use crate::llm::{self, Call};

/// The last `n` characters of `text` (Python's `text[-n:]`, by code point).
fn tail(text: &str, n: usize) -> &str {
    let count = text.chars().count();
    if count <= n {
        return text;
    }
    let skip = text.char_indices().nth(count - n).map_or(0, |(i, _)| i);
    &text[skip..]
}

/// The first `n` characters of `text` (Python's `text[:n]`, by code point).
pub(crate) fn head(text: &str, n: usize) -> &str {
    text.char_indices().nth(n).map_or(text, |(i, _)| &text[..i])
}

/// `_complete`: the next few words at the caret, one line of at most 180 characters.
pub async fn complete(provider: &ResolvedProvider, before: &str, after: &str) -> AppResult<String> {
    let before = tail(before, 4000);
    let after = tail(after, 1200);
    if before.trim().chars().count() < 8 {
        return Ok(String::new());
    }
    let prompt = format!("BEFORE:\n{before}\n\nAFTER:\n{after}\n\nWrite only the continuation that belongs at the caret.");
    let system = "You continue a writer's sentence in their own voice. Return only the continuation, one line, at \
most 14 words, no quotes, no explanation. If no continuation is obvious, return an empty string.";
    let reply = llm::complete(
        provider,
        Call {
            prompt: &prompt,
            system,
            ..Default::default()
        },
    )
    .await?;
    let line = reply
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    Ok(head(line, 180).to_string())
}

/// `_questionnaire`: two to four multiple-choice questions about what the request leaves
/// open, as `{"questions": [...]}`.
pub async fn questionnaire(
    provider: &ResolvedProvider,
    messages: &[ChatTurn],
    draft: &str,
    token_saving: bool,
) -> AppResult<Value> {
    let start = messages.len().saturating_sub(8);
    let turns: Vec<(String, &str)> = messages[start..]
        .iter()
        .filter(|t| !t.content.trim().is_empty())
        .map(|t| {
            (
                if t.role.is_empty() {
                    "user".to_string()
                } else {
                    t.role.clone()
                },
                t.content.trim(),
            )
        })
        .collect();
    if turns.is_empty() {
        return Err(AppError::Validation("messages contained no text".into()));
    }
    let draft = head(draft.trim(), 6000);
    let conversation = turns
        .iter()
        .map(|(role, text)| format!("{role}: {text}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let prompt = format!(
        "A writer asked for this and the request leaves decisions open:\n\n{conversation}\n\nDRAFT (may be empty):\n{}\n\n\
Write the 2-4 questions that would most change the result. Each question must be answerable by choosing one of its \
options. Return JSON only, with no markdown fences:\n\
{{\"questions\":[{{\"header\":\"<=12 chars\",\"question\":\"...\",\"multiSelect\":false,\"options\":[{{\"label\":\"short \
answer\",\"description\":\"what choosing it means\"}}]}}]}}",
        if draft.is_empty() { "(empty)" } else { draft }
    );
    let system = "You design concise clarifying questionnaires. Return only valid JSON. Never ask for information \
already present in the request or the draft. Prefer 2-4 questions and 2-4 options per question.";
    // Token-saving mode capped this call at 700 output tokens: a cheap interview is the point of the mode.
    let call = Call {
        prompt: &prompt,
        system,
        temperature: Some(0.2),
        max_tokens: token_saving.then_some(700),
        ..Default::default()
    };
    let reply = llm::complete(provider, call).await?;
    Ok(json!({ "questions": parse_questionnaire(&reply)? }))
}

/// `_parse_questionnaire`: the questions in a model's reply, tolerating a fence, a stray
/// preamble, the `,"{header"` slip and trailing commas, and trimmed to the panel's sizes.
pub fn parse_questionnaire(reply: &str) -> AppResult<Vec<Value>> {
    let fail = |m: &str| AppError::Other(m.to_string());
    let mut text = reply.trim();
    if let Some(rest) = text.strip_prefix("```") {
        text = rest.strip_prefix("json").unwrap_or(rest).trim_start();
        text = text.strip_suffix("```").unwrap_or(text).trim_end();
    }
    let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) else {
        return Err(fail("the model did not return a questionnaire"));
    };
    if end <= start {
        return Err(fail("the model did not return a questionnaire"));
    }
    let mut body = text[start..=end].to_string();
    for key in ["header", "question", "multiSelect", "options"] {
        body = body.replace(&format!(",\"{{{key}\""), &format!(",{{\"{key}\""));
    }
    let payload: Value = serde_json::from_str(&body)
        .or_else(|first| serde_json::from_str(&json_repair_lite(&body)).map_err(|_| first))
        .map_err(|e| fail(&format!("the questionnaire was not valid JSON: {e}")))?;
    let raw = payload
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("the model returned no questions"))?;
    let mut questions = Vec::new();
    for entry in raw.iter().take(4) {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let text_of =
            |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").trim().to_string();
        let question = text_of(entry.get("question"));
        if question.is_empty() {
            continue;
        }
        let mut options = Vec::new();
        for option in entry
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let (label, description) = match option {
                Value::String(s) => (s.trim().to_string(), String::new()),
                Value::Object(o) => (text_of(o.get("label")), text_of(o.get("description"))),
                _ => continue,
            };
            if !label.is_empty() {
                options.push(
                    json!({ "label": head(&label, 80), "description": head(&description, 160) }),
                );
            }
        }
        if options.is_empty() {
            continue;
        }
        options.truncate(4);
        let header = text_of(entry.get("header"));
        let header = if header.is_empty() {
            "Question".to_string()
        } else {
            header
        };
        let multi = entry.get("multiSelect").is_some_and(|v| match v {
            Value::Bool(b) => *b,
            Value::Null => false,
            Value::Number(n) => n.as_f64() != Some(0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        });
        questions.push(json!({
            "header": head(header.trim(), 16),
            "question": head(&question, 240),
            "multiSelect": multi,
            "options": options,
        }));
    }
    if questions.is_empty() {
        return Err(fail("the model returned no usable questions"));
    }
    Ok(questions)
}

/// `conceptAudit.concept_map`: one sentence naming the request's subject, how clearly the
/// request states it, and the terms it depends on, defined only from the request and draft.
/// A failed call or an unreadable reply is the request's own words at confidence 0 with
/// `"fallback": true`: the card is an aid and must never block the write behind it.
pub async fn concept(provider: &ResolvedProvider, prompt: &str, draft: &str) -> Value {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return json!({ "concept": "", "confidence": 0.0, "terms": [] });
    }
    let draft = head(head(draft.trim(), 12_000), 6000);
    let instructions = format!(
        "REQUEST:\n{}\n\nDRAFT (may be empty):\n{}\n\nReturn JSON only, with no markdown fences:\n\
{{\"concept\":\"one sentence naming the subject, at most 30 words\",\n \"confidence\":0.0,\n \"terms\":[{{\"term\":\"a term from \
the request or draft\",\n           \"definition\":\"what this text means by it, using only the text\"}}]}}\n\nRules:\n\
- Define 3-8 terms that carry the argument.\n- A definition is a restatement, not new information.\n\
- Confidence is 0.0-1.0: how clearly the request states its own subject.\n",
        head(prompt, 4000),
        if draft.is_empty() { "(empty)" } else { draft }
    );
    let system = "You restate a writer's subject and define the terms it uses. Return only valid JSON. Define \
only what the request or draft already contains: never add facts, examples, numbers, citations or sources. If a \
term cannot be defined from the supplied text, leave it out.";
    let fallback = || json!({ "concept": clean_text(prompt, 240), "confidence": 0.0, "terms": [], "fallback": true });
    let call = Call {
        prompt: &instructions,
        system,
        temperature: Some(0.0),
        ..Default::default()
    };
    let reply = match llm::complete(provider, call).await {
        Ok(reply) => reply,
        Err(error) => {
            tracing::warn!(%error, "concept readout: the model call failed");
            return fallback();
        }
    };
    let Some(data) = parse_object(&reply) else {
        return fallback();
    };
    let concept = clean_text(
        data.get("concept").and_then(Value::as_str).unwrap_or(""),
        240,
    );
    let mut terms = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in data
        .get("terms")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let field = |name: &str, limit| {
            clean_text(item.get(name).and_then(Value::as_str).unwrap_or(""), limit)
        };
        let (term, definition) = (field("term", 80), field("definition", 240));
        if term.is_empty() || definition.is_empty() || !seen.insert(term.to_lowercase()) {
            continue;
        }
        terms.push(json!({ "term": term, "definition": definition }));
        if terms.len() >= 12 {
            break;
        }
    }
    json!({
        "concept": if concept.is_empty() { clean_text(prompt, 240) } else { concept },
        "confidence": confidence(data.get("confidence")),
        "terms": terms,
    })
}

/// Speech-to-text models per host, tried in order (`_TRANSCRIBE_DEFAULTS`).
const TRANSCRIBE_DEFAULTS: [(&str, [&str; 2]); 4] = [
    (
        "api.groq.com",
        ["whisper-large-v3", "whisper-large-v3-turbo"],
    ),
    (
        "openrouter.ai",
        ["openai/whisper-1", "openai/whisper-large-v3"],
    ),
    ("api.openai.com", ["whisper-1", "gpt-4o-mini-transcribe"]),
    ("api.puter.com", ["openai/whisper-1", "whisper-1"]),
];

/// `_transcribe_models`: `QUILL_TRANSCRIBE_MODEL`, else the host's defaults, never the chat model.
fn transcribe_models(base_url: &str) -> Vec<String> {
    if let Some(model) = std::env::var("QUILL_TRANSCRIBE_MODEL")
        .ok()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
    {
        return vec![model];
    }
    let base = base_url.to_lowercase();
    let models = if base.is_empty() {
        ["whisper-1", "gpt-4o-mini-transcribe"]
    } else {
        TRANSCRIBE_DEFAULTS
            .iter()
            .find(|(host, _)| base.contains(host))
            .map_or(["whisper-1", "whisper-large-v3"], |(_, m)| *m)
    };
    models.iter().map(|m| m.to_string()).collect()
}

/// `_normalize_audio`: the MIME type without codec parameters, and a filename whose
/// extension matches it.
fn normalize_audio(filename: &str, mime: &str) -> (String, String) {
    let mime = mime.split(';').next().unwrap_or("").trim().to_lowercase();
    let mime = if mime.is_empty() {
        "audio/webm".to_string()
    } else {
        mime
    };
    let ext = match mime.as_str() {
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "audio/webm" => Some("webm"),
        "audio/ogg" | "audio/opus" => Some("ogg"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Some("m4a"),
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/aac" => Some("aac"),
        "audio/flac" => Some("flac"),
        _ => None,
    };
    let name = filename
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let path = std::path::Path::new(&name);
    let name = match ext {
        Some(ext) => {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .filter(|s| !s.is_empty());
            format!("{}.{ext}", stem.unwrap_or_else(|| "recording".into()))
        }
        None if name.is_empty() => "recording.webm".into(),
        None if path.extension().is_none() => format!("{name}.webm"),
        None => name,
    };
    (name, mime)
}

/// `_transcribe`: one voice recording (base64) as `{"text", "model"}` through the provider's
/// `/audio/transcriptions`, trying the host's speech models in turn. The errors are the
/// sidecar's, word for word, because they are what the reader sees.
pub async fn transcribe(
    provider: &ResolvedProvider,
    audio: &str,
    mime: &str,
    filename: &str,
) -> AppResult<Value> {
    use base64::Engine as _;
    let refuse = |m: String| AppError::Validation(m);
    if !matches!(
        provider.protocol.as_str(),
        "openai_chat" | "openai_responses"
    ) {
        return Err(refuse(format!(
            "Voice transcription needs an OpenAI-compatible provider, but the active provider uses protocol '{}'. \
Choose Groq, OpenAI, OpenRouter, or a local endpoint with /audio/transcriptions, or set QUILL_TRANSCRIBE_MODEL.",
            provider.protocol
        )));
    }
    let encoded = audio.trim();
    if encoded.is_empty() {
        return Err(refuse("audio is required".into()));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| refuse("audio must be base64".into()))?;
    if bytes.is_empty() {
        return Err(refuse("the recording was empty".into()));
    }
    if bytes.len() > 24 * 1024 * 1024 {
        return Err(refuse("recording is too large".into()));
    }
    let (filename, mime) = normalize_audio(filename, mime);
    let models = transcribe_models(&provider.base_url);
    let endpoint = format!(
        "{}/audio/transcriptions",
        provider.base_url.trim_end_matches('/')
    );
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| AppError::Other(e.to_string()))?;
    let mut last: Option<(u16, String)> = None;
    for (index, model) in models.iter().enumerate() {
        let (content_type, body) = multipart(model, &filename, &mime, &bytes);
        let mut request = client
            .post(&endpoint)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body);
        if !provider.api_key.is_empty() {
            request = request.bearer_auth(&provider.api_key);
        }
        let (status, text) = match request.send().await {
            Ok(res) => (res.status().as_u16(), res.text().await.unwrap_or_default()),
            Err(error) if error.is_timeout() => {
                return Err(AppError::Other(
                    "The recording took too long to transcribe. Try a shorter clip.".into(),
                ));
            }
            Err(error) => {
                return Err(AppError::Other(format!(
                    "transcription request failed: {error}"
                )))
            }
        };
        if (200..300).contains(&status) {
            let text = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_string))
                .unwrap_or(text);
            return Ok(json!({ "text": text.trim(), "model": model }));
        }
        let model_error = is_transcribe_model_error(status, &text);
        last = Some((status, text));
        if !(model_error && index + 1 < models.len()) {
            break;
        }
        tracing::warn!(model, "transcription model unavailable; trying the next");
    }
    let (status, text) = last.unwrap_or_default();
    let place = if provider.base_url.is_empty() {
        "the active provider"
    } else {
        provider.base_url.as_str()
    };
    Err(refuse(if is_transcribe_model_error(status, &text) {
        format!(
            "None of the transcription models ({}) are available for {place}. Set QUILL_TRANSCRIBE_MODEL to a valid model id.",
            models.join(", ")
        )
    } else if status == 404
        && (text.to_lowercase().contains("audio/transcriptions")
            || text.to_lowercase().contains("not found")
            || text.is_empty())
    {
        let place = if provider.base_url.is_empty() {
            "The active provider"
        } else {
            provider.base_url.as_str()
        };
        format!("{place} does not expose /audio/transcriptions. Choose Groq, OpenAI, OpenRouter, or a local server that supports it.")
    } else {
        let reason = serde_json::from_str::<Value>(&text).ok().and_then(|v| {
            let e = v.get("error")?;
            e.get("message")
                .and_then(Value::as_str)
                .or_else(|| e.as_str())
                .map(str::to_string)
        });
        reason.unwrap_or_else(|| format!("Error code: {status} - {text}"))
    }))
}

/// `_is_transcribe_model_error`: the provider refused the model, not the request.
fn is_transcribe_model_error(status: u16, body: &str) -> bool {
    let text = body.to_lowercase();
    (status == 404 && text.contains("model"))
        || (text.contains("model")
            && [
                "not found",
                "does_not_exist",
                "does not exist",
                "model_not_found",
                "decommissioned",
                "invalid model",
                "unknown model",
            ]
            .iter()
            .any(|marker| text.contains(marker)))
}

/// A `multipart/form-data` body with the `model` field and the `file` part.
fn multipart(model: &str, filename: &str, mime: &str, audio: &[u8]) -> (String, Vec<u8>) {
    let boundary = format!("quill{}", uuid::Uuid::new_v4().simple());
    let mut body = Vec::with_capacity(audio.len() + 512);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n"
        )
        .as_bytes(),
    );
    let safe_name = filename.replace(['"', '\r', '\n'], "_");
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe_name}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes(),
    );
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// `_clean_text`: whitespace collapsed, cut to `limit` characters, trimmed.
fn clean_text(text: &str, limit: usize) -> String {
    head(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        limit,
    )
    .trim()
    .to_string()
}

/// `_confidence`: a number (or numeric string) clamped to 0..1 and rounded to 3 places.
fn confidence(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        Some(Value::Bool(b)) => Some(f64::from(u8::from(*b))),
        _ => None,
    };
    number
        .filter(|n| n.is_finite())
        .map_or(0.0, |n| (n.clamp(0.0, 1.0) * 1000.0).round() / 1000.0)
}

/// The JSON object in a model reply: inside a fence, the whole reply, or the outermost
/// braces, repairing the usual slips when a strict parse fails.
pub(crate) fn parse_object(reply: &str) -> Option<serde_json::Map<String, Value>> {
    let raw = reply.trim();
    let fenced = raw.find("```").and_then(|start| {
        let rest = &raw[start + 3..];
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        rest.find("```").map(|end| rest[..end].trim())
    });
    let candidate = fenced.unwrap_or(raw);
    let braces = candidate
        .find('{')
        .zip(candidate.rfind('}'))
        .filter(|(s, e)| e > s)
        .map(|(s, e)| &candidate[s..=e]);
    [Some(candidate), braces]
        .into_iter()
        .flatten()
        .find_map(|text| {
            serde_json::from_str::<Value>(text)
                .or_else(|_| serde_json::from_str::<Value>(&json_repair_lite(text)))
                .ok()
                .and_then(|v| v.as_object().cloned())
        })
}

/// The two slips small models make in JSON that a strict parser refuses: a trailing comma
/// before `}` or `]`, and a missing comma between two objects (`}{`). The sidecar handed
/// these to `json_repair`; these are the cases it repaired in practice.
pub(crate) fn json_repair_lite(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if in_string {
            out.push(c);
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            ',' => {
                let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
                if !matches!(next, Some('}') | Some(']')) {
                    out.push(c);
                }
            }
            '{' if out.trim_end().ends_with('}') => {
                out.push(',');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_names_follow_their_mime_type() {
        assert_eq!(
            normalize_audio("C:\\clips\\note.webm", "audio/wav; codecs=1"),
            ("note.wav".into(), "audio/wav".into())
        );
        assert_eq!(
            normalize_audio("", ""),
            ("recording.webm".into(), "audio/webm".into())
        );
        assert_eq!(
            normalize_audio("clip", "audio/x-unknown"),
            ("clip.webm".into(), "audio/x-unknown".into())
        );
        assert_eq!(
            normalize_audio("clip.weird", "audio/x-unknown"),
            ("clip.weird".into(), "audio/x-unknown".into())
        );
        assert_eq!(
            transcribe_models("https://api.groq.com/openai/v1")[0],
            "whisper-large-v3"
        );
        assert_eq!(
            transcribe_models("http://localhost:8080/v1"),
            ["whisper-1", "whisper-large-v3"]
        );
    }

    #[tokio::test]
    async fn transcription_falls_through_unavailable_models_and_names_them_when_all_fail() {
        use base64::Engine as _;
        let audio = base64::engine::general_purpose::STANDARD.encode(b"RIFF fake wav bytes");
        let gone =
            json!({ "error": { "message": "The model `whisper-1` does not exist" } }).to_string();
        let ok = json!({ "text": "  hello from the estuary " }).to_string();
        let (base, _seen) = provider_server(vec![(404, gone.clone()), (200, ok)]);
        let p = provider(&base, "openai_chat");
        let got = transcribe(&p, &audio, "audio/wav", "quill-voice.wav")
            .await
            .unwrap();
        assert_eq!(
            got,
            json!({ "text": "hello from the estuary", "model": "whisper-large-v3" })
        );

        let (base, _seen) = provider_server(vec![(404, gone.clone()), (404, gone)]);
        let err = transcribe(
            &provider(&base, "openai_chat"),
            &audio,
            "audio/wav",
            "a.wav",
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("None of the transcription models (whisper-1, whisper-large-v3)"),
            "{err}"
        );
        let err = transcribe(&provider(&base, "cli"), &audio, "audio/wav", "a.wav")
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("needs an OpenAI-compatible provider"),
            "{err}"
        );
        let err = transcribe(&provider(&base, "openai_chat"), "%%%", "audio/wav", "a.wav")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("audio must be base64"), "{err}");
    }

    #[tokio::test]
    async fn the_concept_card_trims_dedupes_and_falls_back_to_the_request() {
        let reply = "```json\n{\"concept\":\"  Tidal   light on mudflats \",\"confidence\":\"1.7\",\"terms\":[\
{\"term\":\"Bright band\",\"definition\":\"the reflection\"},{\"term\":\"bright band\",\"definition\":\"again\"},\
{\"term\":\"Tide\",\"definition\":\"\"},]}\n```";
        let (base, seen) = provider_server(vec![
            (200, chat_reply(reply)),
            (200, chat_reply("not json at all")),
        ]);
        let p = provider(&base, "openai_chat");
        let card = concept(&p, "Write about tidal light", "").await;
        assert_eq!(
            card,
            json!({ "concept": "Tidal light on mudflats", "confidence": 1.0, "terms": [{ "term": "Bright band", "definition": "the reflection" }] })
        );
        let body = seen.recv().unwrap();
        assert_eq!(body["temperature"], 0.0);
        assert!(body["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("DRAFT (may be empty):\n(empty)"));
        let card = concept(&p, "  Write   about tidal light ", "").await;
        assert_eq!(
            card,
            json!({ "concept": "Write about tidal light", "confidence": 0.0, "terms": [], "fallback": true })
        );
    }
    use crate::llm::tests::{chat_reply, provider, provider_server};

    #[tokio::test]
    async fn completion_returns_the_first_line_and_skips_short_contexts() {
        let (base, seen) = provider_server(vec![(
            200,
            chat_reply("\n  the tide came in.\nsecond line"),
        )]);
        let p = provider(&base, "openai_chat");
        assert_eq!(
            complete(&p, "Morning light on the estuary,", "")
                .await
                .unwrap(),
            "the tide came in."
        );
        let body = seen.recv().unwrap();
        let user = body["messages"][1]["content"].as_str().unwrap();
        assert!(
            user.starts_with("BEFORE:\nMorning light") && user.ends_with("belongs at the caret.")
        );
        assert_eq!(
            complete(&p, "  short ", "").await.unwrap(),
            "",
            "fewer than 8 characters asks nothing"
        );
    }

    #[test]
    fn the_questionnaire_parser_matches_the_sidecar() {
        let reply = "Here you go:\n```json\n{\"questions\":[{\"header\":\"Audience and scope here\",\"question\":\"Who reads it?\",\
\"multiSelect\":false,\"options\":[{\"label\":\"Experts\",\"description\":\"Assume the field\"},\"Students\",{\"label\":\"\"}]},\
\"{header\":\"Empty\",\"question\":\"\",\"options\":[\"a\"]},{\"header\":\"Length\",\"question\":\"How long?\",\"multiSelect\":1,\
\"options\":[\"Short\",\"Long\",]}]}\n```";
        let questions = parse_questionnaire(reply).unwrap();
        assert_eq!(questions.len(), 2, "{questions:?}");
        assert_eq!(questions[0]["header"], "Audience and sco");
        assert_eq!(questions[0]["options"].as_array().unwrap().len(), 2);
        assert_eq!(
            questions[0]["options"][1],
            json!({ "label": "Students", "description": "" })
        );
        assert_eq!(questions[1]["multiSelect"], true);
        assert!(parse_questionnaire("no json here").is_err());
        assert!(parse_questionnaire("{\"questions\":[]}").is_err());
    }

    #[tokio::test]
    async fn the_questionnaire_asks_with_the_last_eight_turns_and_the_draft() {
        let reply = json!({ "questions": [{ "header": "Tone", "question": "Which tone?", "options": ["Warm", "Formal"] }] }).to_string();
        let (base, seen) = provider_server(vec![(200, chat_reply(&reply))]);
        let turns: Vec<ChatTurn> = (0..10)
            .map(|i| ChatTurn {
                role: "user".into(),
                content: format!("turn {i}"),
            })
            .collect();
        let got = questionnaire(&provider(&base, "openai_chat"), &turns, "a draft", true)
            .await
            .unwrap();
        assert_eq!(got["questions"][0]["header"], "Tone");
        let body = seen.recv().unwrap();
        let user = body["messages"][1]["content"].as_str().unwrap();
        assert!(
            !user.contains("turn 1\n") && user.contains("user: turn 2") && user.contains("a draft")
        );
        assert_eq!(body["max_tokens"], 700);
        assert!((body["temperature"].as_f64().unwrap() - 0.2).abs() < 1e-6);
    }
}
