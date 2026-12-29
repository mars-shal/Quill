//! Quill's local core: SQLite persistence, the Yjs update store, credentials,
//! settings, providers, export, import and legacy migration.
//!
//! Nothing here depends on a UI toolkit. The Tauri app (`gui/src-tauri`) and
//! the native Rune app (`native/`) both call these modules directly, so the
//! two front ends share one source of truth for every stored byte.

pub mod account;
pub mod assist;
pub mod audit;
pub mod backup;
pub mod chat;
pub mod cli_tools;
pub mod collab;
pub mod concepts;
pub mod connectors_dropbox;
pub mod connectors_orcid;
pub mod connectors_zotero;
pub mod convert;
pub mod db;
pub mod docparse;
pub mod doctype;
pub mod documents;
pub mod embed;
pub mod error;
pub mod export;
mod html_entities;
pub mod images;
pub mod import;
pub mod knowledge_graph;
pub mod legacy;
pub mod llm;
pub mod model_catalog;
pub mod ocr;
pub mod openrouter;
pub mod pipeline;
pub mod plagiarism;
pub mod pocketbase;
pub mod prose;
pub mod providers;
pub mod research;
pub mod search;
pub mod secrets;
pub mod settings;
pub mod sidecar;
pub mod style;
pub mod usage;
pub mod verify;
pub mod websearch;
pub mod workspace;
pub mod writing;
pub mod ydoc;
