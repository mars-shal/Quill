//! One model call, made from Rust: the request the sidecar's `Agent.model` sent.
//!
//! The thin assist routes (inline completion, the questionnaire, the concept readout and
//! the rest) were one prompt and one call each, routed through the Python sidecar only
//! because that is where the provider client lived. [`complete`] is that client: it speaks
//! the same three wire shapes `utilis/model.py` does (`/chat/completions`, `/responses`,
//! and a CLI agent's one-shot invocation), adds the same English-only instruction, caps
//! OpenRouter's output the same way, retries the same failures, and retries once with a
//! corrective instruction when a model answers with a tool call nobody offered.

use std::time::Duration;

use serde_json::{json, Value};

use crate::chat::ResolvedProvider;
use crate::error::{AppError, AppResult};

/// Appended to every system prompt, word for word as `Agent._LANGUAGE_DIRECTIVE`.
const LANGUAGE_DIRECTIVE: &str = "\n\nLANGUAGE: Write every response in English only. Do not answer in \
Arabic or any other language, even if the request, the source material, or the surrounding text is in \
another language. Transliterate or translate foreign terms into English where a term is needed.";

/// The corrective instruction for a model that emitted a tool call with no tools offered.
const NO_TOOLS: &str = "\n\nIMPORTANT: You have NO tools available. Do not emit tool calls, function \
calls, or JSON of the form {\"name\": ..., \"arguments\": ...}. Answer directly in the required format \
using only your own knowledge.";

/// One request: the user's text, the system prompt, and optional overrides.
#[derive(Debug, Default, Clone, Copy)]
pub struct Call<'a> {
    pub prompt: &'a str,
    pub system: &'a str,
    /// A model other than the provider's default (the thinking or writing slot).
    pub model: Option<&'a str>,
    pub temperature: Option<f32>,
    /// An output ceiling for this call (token-saving mode); wins over OpenRouter's default cap.
    pub max_tokens: Option<u32>,
}

/// Sends one call to `provider` and returns the visible answer, `""` when the model gave
/// none (a reasoning-only or refused turn), as the sidecar did.
pub async fn complete(provider: &ResolvedProvider, call: Call<'_>) -> AppResult<String> {
    let model = call
        .model
        .filter(|m| !m.trim().is_empty())
        .unwrap_or(&provider.model)
        .trim();
    if model.is_empty() {
        return Err(AppError::Validation(
            "no model configured: set one on the provider before running".into(),
        ));
    }
    let instructions = format!("{}{LANGUAGE_DIRECTIVE}", call.system);
    if provider.protocol == "cli" {
        return complete_cli(provider, model, call.prompt, &instructions).await;
    }
    let mut request = Request {
        provider,
        model,
        prompt: call.prompt,
        instructions,
        temperature: call.temperature,
        max_tokens: call.max_tokens.or_else(|| output_cap(provider)),
    };
    match send_with_retry(&request).await {
        Ok(text) => Ok(text),
        Err(Failure { status, body, .. })
            if status == 402 || status == 400 && body.contains("afford") =>
        {
            // OpenRouter refuses a request whose output ceiling the balance cannot cover and
            // names what it can afford; one retry under that ceiling usually succeeds.
            let affordable = number_after(&body, "afford").unwrap_or(1152);
            let target = request
                .max_tokens
                .unwrap_or(2048)
                .min(affordable.saturating_sub(128))
                .max(256);
            if request.max_tokens.is_some_and(|current| target >= current) {
                return Err(provider_error(status, &body, model));
            }
            request.max_tokens = Some(target);
            send_with_retry(&request)
                .await
                .map_err(|f| f.into_error(model))
        }
        Err(Failure {
            status: 400, body, ..
        }) if is_tool_use_error(&body) => {
            request.instructions.push_str(NO_TOOLS);
            send_with_retry(&request)
                .await
                .map_err(|f| f.into_error(model))
        }
        Err(failure) => Err(failure.into_error(model)),
    }
}

struct Request<'a> {
    provider: &'a ResolvedProvider,
    model: &'a str,
    prompt: &'a str,
    instructions: String,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
}

/// A provider answer that was not a success, or a request that never reached it (status 0).
struct Failure {
    status: u16,
    body: String,
    retry_after: Option<f64>,
}

impl Failure {
    fn into_error(self, model: &str) -> AppError {
        provider_error(self.status, &self.body, model)
    }
}

fn provider_error(status: u16, body: &str, model: &str) -> AppError {
    if status == 0 {
        return AppError::Other(format!("could not reach the provider: {body}"));
    }
    let reason = serde_json::from_str::<Value>(body).ok().and_then(|v| {
        let error = v.get("error")?;
        error
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| error.as_str())
            .map(str::to_string)
    });
    AppError::Other(match reason.filter(|r| !r.is_empty()) {
        Some(reason) => format!("{model}: {reason}"),
        None => format!("{model}: the provider refused the request ({status})"),
    })
}

/// OpenRouter treats an omitted `max_tokens` as the model's whole window, which a small
/// balance cannot cover; the sidecar capped it at `QUILL_OPENROUTER_MAX_TOKENS` (2048).
fn output_cap(provider: &ResolvedProvider) -> Option<u32> {
    provider
        .base_url
        .to_lowercase()
        .contains("openrouter.ai")
        .then(|| {
            std::env::var("QUILL_OPENROUTER_MAX_TOKENS")
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(2048)
        })
}

/// `reasoning_effort` for the models that honour it (`QUILL_REASONING_EFFORT`, default
/// `low`), matched by prefix as `utilis/ratelimit.py` does.
fn reasoning_effort(model: &str) -> Option<String> {
    let effort = std::env::var("QUILL_REASONING_EFFORT")
        .unwrap_or_else(|_| "low".into())
        .trim()
        .to_lowercase();
    (!effort.is_empty() && (model.starts_with("openai/gpt-oss") || model.starts_with("gpt-oss")))
        .then_some(effort)
}

/// The request body for the provider's wire shape.
fn body(request: &Request<'_>) -> Value {
    let mut body = if request.provider.protocol == "openai_responses" {
        let mut body = json!({ "model": request.model, "input": request.prompt, "instructions": request.instructions });
        if let Some(cap) = request.max_tokens {
            body["max_output_tokens"] = json!(cap);
        }
        body
    } else {
        let mut body = json!({
            "model": request.model,
            "messages": [
                { "role": "system", "content": request.instructions },
                { "role": "user", "content": request.prompt },
            ],
        });
        if let Some(cap) = request.max_tokens {
            body["max_tokens"] = json!(cap);
        }
        body
    };
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    if let Some(effort) = reasoning_effort(request.model) {
        body["reasoning_effort"] = json!(effort);
    }
    body
}

/// The visible text of a reply, `""` when there is none.
fn answer(protocol: &str, reply: &Value) -> String {
    if protocol == "openai_responses" {
        if let Some(text) = reply.get("output_text").and_then(Value::as_str) {
            return text.to_string();
        }
        let parts = reply
            .get("output")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        return parts
            .filter_map(|item| item.get("content").and_then(Value::as_array))
            .flatten()
            .filter(|part| {
                part.get("type")
                    .and_then(Value::as_str)
                    .is_none_or(|t| t == "output_text")
            })
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("");
    }
    reply
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Sends the request, retrying 429s, 5xx and unreachable endpoints with backoff
/// (`QUILL_RETRIES`, default 3; `Retry-After` when the provider sends one).
async fn send_with_retry(request: &Request<'_>) -> Result<String, Failure> {
    let retries: u32 = std::env::var("QUILL_RETRIES")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(3);
    let mut attempt = 0;
    loop {
        match send(request).await {
            Ok(text) => return Ok(text),
            Err(failure) if retryable(failure.status) && attempt < retries => {
                let delay = failure
                    .retry_after
                    .unwrap_or(0.8 * 2f64.powi(attempt as i32));
                tracing::warn!(
                    status = failure.status,
                    attempt,
                    "provider call failed; retrying in {delay:.1}s"
                );
                tokio::time::sleep(Duration::from_secs_f64(delay.min(30.0))).await;
                attempt += 1;
            }
            Err(failure) => return Err(failure),
        }
    }
}

fn retryable(status: u16) -> bool {
    status == 0 || status == 429 || (500..600).contains(&status)
}

async fn send(request: &Request<'_>) -> Result<String, Failure> {
    let provider = request.provider;
    let path = if provider.protocol == "openai_responses" {
        "responses"
    } else {
        "chat/completions"
    };
    let endpoint = format!("{}/{path}", provider.base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| Failure {
            status: 0,
            body: e.to_string(),
            retry_after: None,
        })?;
    // A local model server has no key, and an empty bearer is a 401 on gateways that check
    // the header's shape: send none, as `chat_direct` and `model_catalog` do.
    let mut builder = client
        .post(&endpoint)
        .header("Accept-Encoding", "identity")
        .json(&body(request));
    if !provider.api_key.is_empty() {
        builder = builder.bearer_auth(&provider.api_key);
    }
    let res = builder.send().await.map_err(|e| Failure {
        status: 0,
        body: e.to_string(),
        retry_after: None,
    })?;
    let status = res.status().as_u16();
    let retry_after = res
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .map(|s| s.max(0.0));
    let text = res.text().await.map_err(|e| Failure {
        status: 0,
        body: e.to_string(),
        retry_after: None,
    })?;
    if !(200..300).contains(&status) {
        return Err(Failure {
            status,
            body: text,
            retry_after,
        });
    }
    let reply: Value = serde_json::from_str(&text).map_err(|e| Failure {
        status: 502,
        body: format!("the provider's reply was not JSON: {e}"),
        retry_after: None,
    })?;
    let text = answer(&provider.protocol, &reply);
    crate::usage::record_reply(
        request.model,
        &reply,
        request.prompt,
        &request.instructions,
        &text,
    )
    .await;
    Ok(text)
}

fn is_tool_use_error(body: &str) -> bool {
    let body = body.to_lowercase();
    body.contains("tool")
        && (body.contains("tool_use_failed")
            || body.contains("tool call")
            || body.contains("tool choice"))
}

/// The first number after `word` in `text`.
fn number_after(text: &str, word: &str) -> Option<u32> {
    let rest = &text[text.find(word)? + word.len()..];
    let digits: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Runs a CLI agent (`protocol: "cli"`): `base_url` is the command prefix (`opencode run
/// --format json`, `codex exec --json`, `claude -p --output-format json`, `llm`), the turn
/// rides as the last argument, and the answer is read off stdout. The tool's own login is
/// the credential.
async fn complete_cli(
    provider: &ResolvedProvider,
    model: &str,
    prompt: &str,
    instructions: &str,
) -> AppResult<String> {
    let mut argv = shlex::split(provider.base_url.trim())
        .filter(|argv| !argv.is_empty())
        .ok_or_else(|| AppError::Validation("cli provider has no command: set it to the agent's one-shot invocation, e.g. 'opencode run --format json'".into()))?;
    let tool = std::path::Path::new(&argv[0])
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // The provider id names the transport; a real model id rides with the flag these tools
    // share, and the pseudo-model that matches the tool keeps the CLI's own default.
    if !model.is_empty() && !argv.iter().any(|a| a == "--model") && model.to_lowercase() != tool {
        argv.extend(["--model".to_string(), model.to_string()]);
    }
    let message = if instructions.is_empty() {
        prompt.to_string()
    } else {
        format!("{instructions}\n\n{prompt}").trim().to_string()
    };
    argv.push(message);
    let timeout: u64 = std::env::var("QUILL_CLI_TIMEOUT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(600);
    let mut command = tokio::process::Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(Duration::from_secs(timeout), command.output())
        .await
        .map_err(|_| AppError::Other(format!("{} timed out after {timeout}s", argv[0])))?
        .map_err(|e| AppError::Other(format!("could not run {}: {e}", argv[0])))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() && stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let code = output
            .status
            .code()
            .map_or_else(|| "a signal".to_string(), |c| c.to_string());
        return Err(AppError::Other(format!(
            "{} exited {code}: {}",
            argv[0],
            stderr.trim().chars().take(400).collect::<String>()
        )));
    }
    let answer = cli_answer(&stdout);
    crate::usage::record_estimated(model, prompt, instructions, &answer).await;
    Ok(answer)
}

/// The answer in a CLI's stdout: the text of its JSONL events across the shapes the common
/// tools print (`part.text`, `text`, `item.text`, `result`), else the raw output with ANSI
/// colour and the tool's own `> ` chatter lines removed.
fn cli_answer(stdout: &str) -> String {
    let texts: Vec<String> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|event| {
            let text = event
                .pointer("/part/text")
                .or_else(|| event.get("text"))
                .or_else(|| event.pointer("/item/text"))
                .or_else(|| event.get("result"));
            text.and_then(Value::as_str).map(str::to_string)
        })
        .collect();
    if !texts.is_empty() {
        return texts.join("\n").trim().to_string();
    }
    strip_ansi(stdout)
        .lines()
        .filter(|line| !line.trim_start().starts_with("> "))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::Receiver;

    /// A provider stand-in: answers each request with the next `(status, body)` in turn and
    /// hands every request body back.
    pub(crate) fn provider_server(replies: Vec<(u16, String)>) -> (String, Receiver<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let base = format!(
            "http://127.0.0.1:{}",
            listener.local_addr().expect("local addr").port()
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (status, reply) in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let body_start = loop {
                    let read = stream.read(&mut buf).unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..read]);
                    if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..split]).to_lowercase();
                        let length = head
                            .lines()
                            .find_map(|l| {
                                l.strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        while raw.len() < split + 4 + length {
                            let read = stream.read(&mut buf).unwrap_or(0);
                            if read == 0 {
                                break;
                            }
                            raw.extend_from_slice(&buf[..read]);
                        }
                        break split + 4;
                    }
                };
                let _ = tx.send(serde_json::from_slice(&raw[body_start..]).unwrap_or(Value::Null));
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (base, rx)
    }

    pub(crate) fn provider(base: &str, protocol: &str) -> ResolvedProvider {
        ResolvedProvider {
            id: "compatible".into(),
            vendor: "compatible".into(),
            protocol: protocol.into(),
            base_url: base.into(),
            model: "test-model".into(),
            thinking_model: String::new(),
            writing_model: String::new(),
            api_key: "test-key".into(),
        }
    }

    pub(crate) fn chat_reply(text: &str) -> String {
        json!({ "choices": [{ "message": { "content": text } }] }).to_string()
    }

    #[tokio::test]
    async fn chat_completions_send_the_system_prompt_with_the_language_rule() {
        let (base, seen) = provider_server(vec![(200, chat_reply("Hello there"))]);
        let call = Call {
            prompt: "Say hi",
            system: "Be brief.",
            temperature: Some(0.2),
            ..Default::default()
        };
        let got = complete(&provider(&base, "openai_chat"), call)
            .await
            .expect("an answer");
        assert_eq!(got, "Hello there");
        let body = seen.recv().expect("the request");
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["messages"][1]["content"], "Say hi");
        let system = body["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with("Be brief.") && system.contains("English only"));
        assert!((body["temperature"].as_f64().unwrap() - 0.2).abs() < 1e-6);
    }

    #[tokio::test]
    async fn the_responses_protocol_sends_input_and_instructions() {
        let reply = json!({ "output": [{ "content": [{ "type": "output_text", "text": "From responses" }] }] }).to_string();
        let (base, seen) = provider_server(vec![(200, reply)]);
        let call = Call {
            prompt: "Q",
            system: "S",
            ..Default::default()
        };
        assert_eq!(
            complete(&provider(&base, "openai_responses"), call)
                .await
                .unwrap(),
            "From responses"
        );
        let body = seen.recv().unwrap();
        assert_eq!(body["input"], "Q");
        assert!(body["instructions"].as_str().unwrap().starts_with('S'));
    }

    #[tokio::test]
    async fn a_rate_limit_is_retried_and_a_bad_request_is_not() {
        let (base, _seen) =
            provider_server(vec![(429, "{}".into()), (200, chat_reply("after retry"))]);
        assert_eq!(
            complete(
                &provider(&base, "openai_chat"),
                Call {
                    prompt: "p",
                    ..Default::default()
                }
            )
            .await
            .unwrap(),
            "after retry"
        );

        let refused = json!({ "error": { "message": "model not found" } }).to_string();
        let (base, _seen) = provider_server(vec![(404, refused)]);
        let err = complete(
            &provider(&base, "openai_chat"),
            Call {
                prompt: "p",
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("model not found"), "{err}");
    }

    #[tokio::test]
    async fn an_unaffordable_ceiling_retries_under_what_the_balance_covers() {
        let refused = json!({ "error": { "message": "This request requires more credits. You can only afford 900 tokens." } }).to_string();
        let (base, seen) = provider_server(vec![(402, refused), (200, chat_reply("fits"))]);
        // A path segment naming OpenRouter turns on its output cap without leaving loopback.
        let mut p = provider(&base, "openai_chat");
        p.base_url = format!("{base}/openrouter.ai");
        assert_eq!(
            complete(
                &p,
                Call {
                    prompt: "p",
                    ..Default::default()
                }
            )
            .await
            .unwrap(),
            "fits"
        );
        assert_eq!(seen.recv().unwrap()["max_tokens"], 2048);
        assert_eq!(seen.recv().unwrap()["max_tokens"], 772);
    }

    #[tokio::test]
    async fn a_stray_tool_call_is_corrected_once() {
        let refused = json!({ "error": { "message": "tool call validation failed", "code": "tool_use_failed" } }).to_string();
        let (base, seen) = provider_server(vec![(400, refused), (200, chat_reply("plain answer"))]);
        assert_eq!(
            complete(
                &provider(&base, "openai_chat"),
                Call {
                    prompt: "p",
                    ..Default::default()
                }
            )
            .await
            .unwrap(),
            "plain answer"
        );
        let _ = seen.recv();
        assert!(seen.recv().unwrap()["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("NO tools"));
    }

    #[test]
    fn cli_output_is_read_from_jsonl_events_or_raw_text() {
        let jsonl = "{\"type\":\"step\"}\n{\"part\":{\"text\":\"first\"}}\n{\"item\":{\"text\":\"second\"}}\n";
        assert_eq!(cli_answer(jsonl), "first\nsecond");
        assert_eq!(cli_answer("{\"result\":\"done\"}"), "done");
        assert_eq!(
            cli_answer("> build · model\n\u{1b}[32mplain\u{1b}[0m answer\n"),
            "plain answer"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cli_provider_runs_its_command_with_the_turn_as_the_last_argument() {
        let mut p = provider("", "cli");
        // `echo` stands in for the agent: its stdout is the turn it was handed.
        p.base_url = "echo".into();
        p.model = "echo".into();
        let got = complete(
            &p,
            Call {
                prompt: "the prompt",
                system: "the rules",
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            got.starts_with("the rules") && got.ends_with("the prompt"),
            "{got}"
        );
        p.model = "gpt-x".into();
        let got = complete(
            &p,
            Call {
                prompt: "q",
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(got.starts_with("--model gpt-x"), "{got}");
    }

    #[test]
    fn reasoning_effort_goes_only_to_models_that_take_it() {
        assert_eq!(
            reasoning_effort("openai/gpt-oss-120b").as_deref(),
            Some("low")
        );
        assert_eq!(reasoning_effort("llama-3.3-70b"), None);
    }
}
