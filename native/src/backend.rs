//! Everything that touches SQLite, the keyring or the network runs here, on
//! one worker thread with its own Tokio runtime, never on the UI thread. A job
//! returns a closure that applies its result to the app state; the waker asks
//! the window to run `poll`, which applies the finished ones in order.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use quill_core::db;
use rune::Waker;
use sqlx::SqlitePool;

use crate::app::App;

pub type Apply = Box<dyn FnOnce(&mut App) + Send>;
type Job = Box<dyn FnOnce(&Ctx) -> Apply + Send>;

pub struct Ctx {
    pub pool: SqlitePool,
    pub rt: tokio::runtime::Runtime,
    pub outbox: Outbox,
    /// The folder holding `quill.db`, where the System panel says the generation ledger is.
    pub data_dir: PathBuf,
    /// What turns embed with: the bundled MiniLM.
    pub embed: &'static dyn quill_core::embed::Embed,
}

/// Where work that outlives a job (a streaming assistant turn on the runtime)
/// posts its results; the same queue and waker the worker uses.
#[derive(Clone, Default)]
pub struct Outbox {
    done: Arc<Mutex<Vec<Apply>>>,
    waker: Arc<Mutex<Option<Waker>>>,
}

impl Outbox {
    pub fn post(&self, apply: Apply) {
        if let Ok(mut queue) = self.done.lock() {
            queue.push(apply);
        }
        if let Some(w) = self.waker.lock().ok().and_then(|w| w.clone()) {
            w();
        }
    }
}

/// What a test's turns embed with: fixed vectors, since no model is installed where the tests run.
#[cfg(test)]
pub(crate) static TEST_EMBED: std::sync::OnceLock<&'static dyn quill_core::embed::Embed> = std::sync::OnceLock::new();

/// What turns embed with: the bundled MiniLM.
fn embedder() -> &'static dyn quill_core::embed::Embed {
    #[cfg(test)]
    if let Some(embed) = TEST_EMBED.get() {
        return *embed;
    }
    crate::embed::local()
}

impl Ctx {
    /// `live` is the app itself rather than a test: it records each provider call's tokens
    /// for the Usage panel (`quill_core::usage`).
    pub fn open(data_dir: &Path, live: bool) -> Result<Ctx, String> {
        std::fs::create_dir_all(data_dir).map_err(|e| format!("could not create {}: {e}", data_dir.display()))?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| format!("could not start the background runtime: {e}"))?;
        let pool = rt.block_on(db::init_pool_at(&data_dir.join("quill.db"))).map_err(|e| e.to_string())?;
        rt.block_on(quill_core::workspace::ensure_schema(&pool)).map_err(|e| e.to_string())?;
        if live {
            quill_core::usage::install(pool.clone());
        }
        Ok(Ctx { pool, rt, outbox: Outbox::default(), data_dir: data_dir.to_path_buf(), embed: embedder() })
    }

    pub fn block<F: std::future::Future>(&self, f: F) -> F::Output {
        self.rt.block_on(f)
    }
}

pub struct Backend {
    jobs: Sender<Job>,
    outbox: Outbox,
}

impl Backend {
    pub fn start(mut ctx: Ctx) -> Backend {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let outbox = Outbox::default();
        ctx.outbox = outbox.clone();
        let spawned = std::thread::Builder::new().name("quill-backend".into()).spawn(move || {
            for job in inbox {
                let apply = job(&ctx);
                ctx.outbox.post(apply);
            }
        });
        if let Err(e) = spawned {
            eprintln!("quill-native: could not start the backend thread: {e}");
        }
        Backend { jobs, outbox }
    }

    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut slot) = self.outbox.waker.lock() {
            *slot = Some(waker);
        }
    }

    pub fn run(&self, job: impl FnOnce(&Ctx) -> Apply + Send + 'static) {
        if self.jobs.send(Box::new(job)).is_err() {
            eprintln!("quill-native: the backend thread has stopped; a request was dropped");
        }
    }

    /// Work that needs no database and would hold up the queue (drawing
    /// textures), on a thread of its own; its result is applied like a job's.
    pub fn spawn(&self, name: &str, work: impl FnOnce() -> Apply + Send + 'static) {
        let outbox = self.outbox.clone();
        if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(move || outbox.post(work())) {
            eprintln!("quill-native: could not start {name}: {e}");
        }
    }

    pub fn finished(&self) -> Vec<Apply> {
        self.outbox.done.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
    }
}

/// `QUILL_DATA_DIR` or `--data-dir` picks the folder holding `quill.db`;
/// otherwise the Tauri app's own folder, so both apps share one library.
pub fn data_dir(args: &[String]) -> Result<PathBuf, String> {
    let flag = args.iter().position(|a| a == "--data-dir").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    if let Some(dir) = flag.or_else(|| std::env::var_os("QUILL_DATA_DIR").map(PathBuf::from)) {
        return Ok(dir);
    }
    db::database_path()
        .map_err(|e| e.to_string())?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "no data directory".into())
}
