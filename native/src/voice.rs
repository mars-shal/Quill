//! Voice notes in the composer (`startVoice`, `stopVoice` and `transcribeBlob`
//! in ChatPanel.jsx). The web records in the WebView; native records with the
//! desktop's own recorder as a child process, to 16 kHz mono WAV, which is the
//! web's fallback format too, and sends it to the provider's speech-to-text. The
//! transcript joins whatever is already in the composer.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use quill_core::chat;

use crate::app::App;

/// The recorders tried in order, `{out}` standing for the WAV file. Each stops
/// cleanly on SIGINT, writing a complete header.
pub const RECORDERS: [&[&str]; 3] = [
    &["pw-record", "--rate", "16000", "--channels", "1", "--format", "s16", "{out}"],
    &["parecord", "--rate=16000", "--channels=1", "--format=s16le", "--file-format=wav", "{out}"],
    &["arecord", "-q", "-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "wav", "{out}"],
];

#[derive(Debug, Default)]
pub enum State {
    #[default]
    Idle,
    Recording {
        child: Child,
        path: PathBuf,
    },
    Transcribing,
    Error(String),
}

pub struct Voice {
    pub state: State,
    /// Overridden by tests to stand in for a microphone.
    pub recorders: Vec<Vec<String>>,
}

impl Default for Voice {
    fn default() -> Self {
        Voice {
            state: State::Idle,
            recorders: RECORDERS.iter().map(|r| r.iter().map(|s| s.to_string()).collect()).collect(),
        }
    }
}

impl Voice {
    pub fn recording(&self) -> bool {
        matches!(self.state, State::Recording { .. })
    }
}

/// The first recorder that starts, writing to `path`.
fn spawn_recorder(recorders: &[Vec<String>], path: &std::path::Path) -> Option<Child> {
    recorders.iter().find_map(|spec| {
        let args: Vec<String> = spec.iter().map(|a| a.replace("{out}", &path.to_string_lossy())).collect();
        let (program, rest) = args.split_first()?;
        Command::new(program).args(rest).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()
    })
}

/// `startVoice`.
pub fn start(app: &mut App) {
    if app.voice.recording() || matches!(app.voice.state, State::Transcribing) {
        return;
    }
    let path = std::env::temp_dir().join(format!("quill-voice-{}-{}.wav", std::process::id(), crate::local::now_ms()));
    app.voice.state = match spawn_recorder(&app.voice.recorders, &path) {
        Some(child) => State::Recording { child, path },
        None => State::Error(
            "No audio recorder was found. Install PipeWire (pw-record), PulseAudio (parecord) or ALSA (arecord) to record.".into(),
        ),
    };
}

/// `stopVoice`: the recorder is asked to finish (SIGINT, so the WAV header is
/// written), then the file is read and transcribed off the UI thread.
pub fn stop(app: &mut App) {
    let State::Recording { mut child, path } = std::mem::take(&mut app.voice.state) else { return };
    app.voice.state = State::Transcribing;
    app.run(move |ctx| {
        let _ = Command::new("kill").args(["-INT", &child.id().to_string()]).status();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while child.try_wait().ok().flatten().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let bytes = std::fs::read(&path).unwrap_or_default();
        let _ = std::fs::remove_file(&path);
        let heard = if bytes.len() <= 44 {
            Err("No audio was captured.".to_string())
        } else {
            ctx.block(chat::transcribe(&ctx.pool, &BASE64.encode(&bytes), "audio/wav", "quill-voice.wav"))
                .map(|v| v["text"].as_str().unwrap_or_default().trim().to_string())
                .map_err(|e| e.to_string())
        };
        Box::new(move |app: &mut App| heard_back(app, heard))
    });
}

fn heard_back(app: &mut App, heard: Result<String, String>) {
    app.voice.state = match heard {
        Ok(text) if text.is_empty() => State::Error("No speech was detected.".into()),
        Ok(text) => {
            let composer = &mut app.assistant.composer;
            let current = composer.text.trim().to_string();
            *composer = rune::TextEdit::new(if current.is_empty() { text } else { format!("{current} {text}") });
            composer.set_caret(composer.text.len());
            State::Idle
        }
        Err(e) => {
            if e != "No audio was captured." {
                app.toast(e.clone(), true);
            }
            State::Error(e)
        }
    };
}

/// A recorder left running when the app closes is stopped with it.
impl Drop for Voice {
    fn drop(&mut self) {
        if let State::Recording { child, path } = &mut self.state {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(path);
        }
    }
}
