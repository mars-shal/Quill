//! What a writer keeps around their documents: tag colours, a link manager, a board per
//! document, a knowledge bank (per document, with entries shared to a global pool), mind
//! maps and writing styles. The native app and the MCP server both work through here.
//!
//! These tables are created with `CREATE TABLE IF NOT EXISTS` by [`ensure_schema`] rather
//! than as a migration, so a Tauri build that predates them still opens the database: its
//! migrator only checks the migrations it knows, and it never reads these tables.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::documents::{self, UpdateDocument};
use crate::error::{AppError, AppResult};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS workspace_tags (
    name        TEXT PRIMARY KEY NOT NULL,
    color       TEXT,
    created_at  TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS workspace_links (
    id           TEXT PRIMARY KEY NOT NULL,
    url          TEXT NOT NULL,
    title        TEXT NOT NULL DEFAULT '',
    note         TEXT NOT NULL DEFAULT '',
    tags_json    TEXT NOT NULL DEFAULT '[]',
    document_id  TEXT,
    created_at   TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS workspace_boards (
    document_id  TEXT PRIMARY KEY NOT NULL,
    data_json    TEXT NOT NULL,
    updated_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS workspace_knowledge (
    id           TEXT PRIMARY KEY NOT NULL,
    document_id  TEXT,
    global       INTEGER NOT NULL DEFAULT 0,
    kind         TEXT NOT NULL DEFAULT 'note',
    title        TEXT NOT NULL DEFAULT '',
    body         TEXT NOT NULL DEFAULT '',
    source       TEXT NOT NULL DEFAULT '',
    tags_json    TEXT NOT NULL DEFAULT '[]',
    created_at   TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_workspace_knowledge_document ON workspace_knowledge (document_id);
CREATE TABLE IF NOT EXISTS workspace_maps (
    id           TEXT PRIMARY KEY NOT NULL,
    document_id  TEXT,
    title        TEXT NOT NULL DEFAULT 'Untitled map',
    data_json    TEXT NOT NULL DEFAULT '{\"nodes\":[]}',
    created_at   TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS workspace_styles (
    id           TEXT PRIMARY KEY NOT NULL,
    name         TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    profile_json TEXT NOT NULL DEFAULT '{}',
    samples_json TEXT NOT NULL DEFAULT '[]',
    active       INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
;
CREATE TABLE IF NOT EXISTS workspace_files (
    document_id TEXT PRIMARY KEY NOT NULL,
    path TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS workspace_presence (
    document_id TEXT NOT NULL,
    agent TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT '',
    near TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (document_id, agent)
);
CREATE TABLE IF NOT EXISTS workspace_research (
    document_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    data_json TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (document_id, kind)
);
CREATE TABLE IF NOT EXISTS workspace_research_entities (
    version TEXT NOT NULL,
    concept TEXT NOT NULL,
    entity TEXT NOT NULL,
    PRIMARY KEY (version, concept)
);
CREATE TABLE IF NOT EXISTS usage_daily (
    day TEXT NOT NULL,
    model TEXT NOT NULL,
    prompt INTEGER NOT NULL DEFAULT 0,
    completion INTEGER NOT NULL DEFAULT 0,
    total INTEGER NOT NULL DEFAULT 0,
    calls INTEGER NOT NULL DEFAULT 0,
    estimated_calls INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, model)
)";

/// Creates the workspace tables when they are missing. Safe to call on every open.
pub async fn ensure_schema(pool: &SqlitePool) -> AppResult<()> {
    for statement in SCHEMA.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query(statement).execute(pool).await?;
    }
    Ok(())
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

fn strings(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

fn json_of<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}

fn required(value: &str, what: &str) -> AppResult<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::Validation(format!("{what} cannot be empty")));
    }
    Ok(value.to_string())
}

// Files on disk

/// The Markdown file on disk a document is kept in step with, when it has one.
pub async fn linked_file(pool: &SqlitePool, document_id: &str) -> AppResult<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT path FROM workspace_files WHERE document_id = ?")
            .bind(document_id)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn link_file(pool: &SqlitePool, document_id: &str, path: &str) -> AppResult<()> {
    let path = required(path, "The file path")?;
    sqlx::query("INSERT INTO workspace_files (document_id, path) VALUES (?, ?) ON CONFLICT(document_id) DO UPDATE SET path = excluded.path")
        .bind(document_id)
        .bind(path)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn unlink_file(pool: &SqlitePool, document_id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM workspace_files WHERE document_id = ?")
        .bind(document_id)
        .execute(pool)
        .await?;
    Ok(())
}

// Tags

/// A label as the tag manager shows it: its colour and how many documents carry it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub color: Option<String>,
    pub documents: usize,
}

/// Every label in use or given a colour, by name.
pub async fn list_tags(pool: &SqlitePool) -> AppResult<Vec<Tag>> {
    let docs = documents::list(pool, false).await?;
    let mut tags: std::collections::BTreeMap<String, Tag> = std::collections::BTreeMap::new();
    for doc in &docs {
        for name in &doc.collections {
            tags.entry(name.clone())
                .or_insert_with(|| Tag {
                    name: name.clone(),
                    color: None,
                    documents: 0,
                })
                .documents += 1;
        }
    }
    for row in sqlx::query("SELECT name, color FROM workspace_tags")
        .fetch_all(pool)
        .await?
    {
        let name: String = row.try_get("name")?;
        let color: Option<String> = row.try_get("color")?;
        tags.entry(name.clone())
            .or_insert_with(|| Tag {
                name,
                color: None,
                documents: 0,
            })
            .color = color;
    }
    Ok(tags.into_values().collect())
}

/// Creates a label that no document carries yet, or recolours one.
pub async fn save_tag(pool: &SqlitePool, name: &str, color: Option<&str>) -> AppResult<()> {
    let name = required(name, "A tag name")?;
    sqlx::query(
        "INSERT INTO workspace_tags (name, color) VALUES (?1, ?2)
         ON CONFLICT(name) DO UPDATE SET color = excluded.color",
    )
    .bind(&name)
    .bind(color.map(str::trim).filter(|c| !c.is_empty()))
    .execute(pool)
    .await?;
    Ok(())
}

/// Renames a label on every document that carries it. Renaming onto a label that already
/// exists merges the two, each document keeping one copy.
pub async fn rename_tag(pool: &SqlitePool, from: &str, to: &str) -> AppResult<usize> {
    let to = required(to, "A tag name")?;
    let mut changed = 0;
    for doc in documents::list(pool, true).await? {
        if !doc.collections.iter().any(|c| c == from) {
            continue;
        }
        let mut next: Vec<String> = Vec::new();
        for c in doc.collections {
            let c = if c == from { to.clone() } else { c };
            if !next.contains(&c) {
                next.push(c);
            }
        }
        documents::update(
            pool,
            UpdateDocument {
                id: doc.id,
                collections: Some(next),
                ..Default::default()
            },
        )
        .await?;
        changed += 1;
    }
    let color: Option<String> =
        sqlx::query_scalar("SELECT color FROM workspace_tags WHERE name = ?1")
            .bind(from)
            .fetch_optional(pool)
            .await?
            .flatten();
    sqlx::query("DELETE FROM workspace_tags WHERE name = ?1")
        .bind(from)
        .execute(pool)
        .await?;
    if color.is_some() {
        sqlx::query(
            "INSERT INTO workspace_tags (name, color) VALUES (?1, ?2) ON CONFLICT(name) DO NOTHING",
        )
        .bind(&to)
        .bind(color)
        .execute(pool)
        .await?;
    }
    Ok(changed)
}

/// Removes a label from every document and forgets its colour. The documents stay.
pub async fn delete_tag(pool: &SqlitePool, name: &str) -> AppResult<usize> {
    let mut changed = 0;
    for doc in documents::list(pool, true).await? {
        if !doc.collections.iter().any(|c| c == name) {
            continue;
        }
        let next: Vec<String> = doc.collections.into_iter().filter(|c| c != name).collect();
        documents::update(
            pool,
            UpdateDocument {
                id: doc.id,
                collections: Some(next),
                ..Default::default()
            },
        )
        .await?;
        changed += 1;
    }
    sqlx::query("DELETE FROM workspace_tags WHERE name = ?1")
        .bind(name)
        .execute(pool)
        .await?;
    Ok(changed)
}

// Links

/// A saved link: a reference, a source, anything worth coming back to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub id: String,
    pub url: String,
    pub title: String,
    pub note: String,
    pub tags: Vec<String>,
    /// The document it was saved for, when it was.
    pub document_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

fn row_to_link(row: &sqlx::sqlite::SqliteRow) -> Result<Link, sqlx::Error> {
    Ok(Link {
        id: row.try_get("id")?,
        url: row.try_get("url")?,
        title: row.try_get("title")?,
        note: row.try_get("note")?,
        tags: strings(&row.try_get::<String, _>("tags_json")?),
        document_id: row.try_get("document_id")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Links, newest first: those saved for `document_id` when one is given, else all of them.
/// `query` keeps those whose URL, title, note or tags contain it.
pub async fn list_links(
    pool: &SqlitePool,
    document_id: Option<&str>,
    query: &str,
) -> AppResult<Vec<Link>> {
    let rows = sqlx::query("SELECT * FROM workspace_links ORDER BY created_at DESC, rowid DESC")
        .fetch_all(pool)
        .await?;
    let q = query.trim().to_lowercase();
    Ok(rows
        .iter()
        .filter_map(|r| row_to_link(r).ok())
        .filter(|l| document_id.is_none_or(|d| l.document_id.as_deref() == Some(d)))
        .filter(|l| {
            q.is_empty()
                || [&l.url, &l.title, &l.note]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&q))
                || l.tags.iter().any(|t| t.to_lowercase().contains(&q))
        })
        .collect())
}

/// Saves a link: a new one when `link.id` is empty, else the one with that id.
pub async fn save_link(pool: &SqlitePool, link: Link) -> AppResult<Link> {
    let url = required(&link.url, "A link")?;
    let id = if link.id.is_empty() {
        new_id()
    } else {
        link.id.clone()
    };
    sqlx::query(
        "INSERT INTO workspace_links (id, url, title, note, tags_json, document_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET url = excluded.url, title = excluded.title, note = excluded.note,
           tags_json = excluded.tags_json, document_id = excluded.document_id, updated_at = datetime('now')",
    )
    .bind(&id)
    .bind(&url)
    .bind(link.title.trim())
    .bind(link.note.trim())
    .bind(json_of(&link.tags))
    .bind(link.document_id.as_deref().filter(|d| !d.is_empty()))
    .execute(pool)
    .await?;
    let row = sqlx::query("SELECT * FROM workspace_links WHERE id = ?1")
        .bind(&id)
        .fetch_one(pool)
        .await?;
    Ok(row_to_link(&row)?)
}

pub async fn delete_link(pool: &SqlitePool, id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM workspace_links WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

// Boards

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub note: String,
    /// A knowledge entry or link it stands for, when it does.
    #[serde(default)]
    pub knowledge_id: Option<String>,
    #[serde(default)]
    pub link_id: Option<String>,
    /// A label colour, as CSS.
    #[serde(default)]
    pub color: Option<String>,
    /// A picture shown as the card's cover, as a `data:image/...` URL.
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Column {
    pub id: String,
    pub title: String,
    pub cards: Vec<Card>,
}

/// A document's board: columns of cards for arranging ideas and research.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Board {
    pub columns: Vec<Column>,
}

impl Board {
    /// The board a document starts with.
    pub fn starter() -> Board {
        let column = |title: &str| Column {
            id: new_id(),
            title: title.into(),
            cards: Vec::new(),
        };
        Board {
            columns: vec![
                column("Ideas"),
                column("Research"),
                column("Drafting"),
                column("Done"),
            ],
        }
    }

    /// Saves `card` into column `column`: in place when a card with its id is on the board,
    /// else at the column's end with a new id. Returns its id, or None for an empty title
    /// or a missing column.
    pub fn put_card(&mut self, column: usize, mut card: Card) -> Option<String> {
        card.title = card.title.trim().to_string();
        if card.title.is_empty() || column >= self.columns.len() {
            return None;
        }
        if !card.id.is_empty() {
            for c in &mut self.columns {
                if let Some(slot) = c.cards.iter_mut().find(|k| k.id == card.id) {
                    *slot = card.clone();
                    return Some(card.id);
                }
            }
        }
        card.id = new_id();
        let id = card.id.clone();
        self.columns[column].cards.push(card);
        Some(id)
    }

    /// The card with `id` and the column holding it.
    pub fn find(&self, id: &str) -> Option<(usize, usize)> {
        self.columns
            .iter()
            .enumerate()
            .find_map(|(c, col)| col.cards.iter().position(|k| k.id == id).map(|k| (c, k)))
    }

    /// Adds a card to the column at `column`, or the first one.
    pub fn add_card(&mut self, column: usize, title: &str, note: &str) -> Option<String> {
        let title = title.trim();
        if title.is_empty() {
            return None;
        }
        let col = self.columns.get_mut(column).or(None)?;
        let id = new_id();
        col.cards.push(Card {
            id: id.clone(),
            title: title.into(),
            note: note.trim().into(),
            ..Default::default()
        });
        Some(id)
    }

    /// Moves a card to `index` in the column at `column` (the end when past it).
    pub fn move_card(&mut self, id: &str, column: usize, index: usize) -> bool {
        let Some((from, at)) = self.find(id) else {
            return false;
        };
        if column >= self.columns.len() {
            return false;
        }
        let card = self.columns[from].cards.remove(at);
        let cards = &mut self.columns[column].cards;
        cards.insert(index.min(cards.len()), card);
        true
    }

    pub fn remove_card(&mut self, id: &str) -> bool {
        let Some((c, k)) = self.find(id) else {
            return false;
        };
        self.columns[c].cards.remove(k);
        true
    }

    /// Adds an empty column at `index` (the end when past it) and returns its id.
    pub fn add_column(&mut self, title: &str, index: usize) -> Option<String> {
        let title = title.trim();
        if title.is_empty() {
            return None;
        }
        let id = new_id();
        let at = index.min(self.columns.len());
        self.columns.insert(
            at,
            Column {
                id: id.clone(),
                title: title.into(),
                cards: Vec::new(),
            },
        );
        Some(id)
    }

    /// Renames the column with `id`; false when there is none or the title is empty.
    pub fn rename_column(&mut self, id: &str, title: &str) -> bool {
        let title = title.trim();
        match self.columns.iter_mut().find(|c| c.id == id) {
            Some(column) if !title.is_empty() => {
                column.title = title.into();
                true
            }
            _ => false,
        }
    }
}

pub async fn get_board(pool: &SqlitePool, document_id: &str) -> AppResult<Board> {
    let data: Option<String> =
        sqlx::query_scalar("SELECT data_json FROM workspace_boards WHERE document_id = ?1")
            .bind(document_id)
            .fetch_optional(pool)
            .await?;
    Ok(data
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or_else(Board::starter))
}

pub async fn save_board(pool: &SqlitePool, document_id: &str, board: &Board) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO workspace_boards (document_id, data_json) VALUES (?1, ?2)
         ON CONFLICT(document_id) DO UPDATE SET data_json = excluded.data_json, updated_at = datetime('now')",
    )
    .bind(document_id)
    .bind(json_of(board))
    .execute(pool)
    .await?;
    Ok(())
}

// Research records

/// What the research engine keeps per document, mirroring the Python store's
/// `research:{id}` and `written:{id}` keys: the research payload (pages, corpus,
/// sources and passages with stable ids) the later claim audit reads, and the
/// writer's result.
pub(crate) async fn save_record(
    pool: &SqlitePool,
    document_id: &str,
    kind: &str,
    data: &Value,
) -> AppResult<()> {
    let document_id = required(document_id, "The document id")?;
    sqlx::query(
        "INSERT INTO workspace_research (document_id, kind, data_json) VALUES (?1, ?2, ?3)
         ON CONFLICT(document_id, kind) DO UPDATE SET data_json = excluded.data_json, updated_at = datetime('now')",
    )
    .bind(document_id)
    .bind(kind)
    .bind(json_of(data))
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn load_record(
    pool: &SqlitePool,
    document_id: &str,
    kind: &str,
) -> AppResult<Option<Value>> {
    let json: Option<String> = sqlx::query_scalar(
        "SELECT data_json FROM workspace_research WHERE document_id = ?1 AND kind = ?2",
    )
    .bind(document_id)
    .bind(kind)
    .fetch_optional(pool)
    .await?;
    Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
}

/// Keeps a document's research payload (`research:{id}`), replacing the last one.
pub async fn save_research(pool: &SqlitePool, document_id: &str, payload: &Value) -> AppResult<()> {
    save_record(pool, document_id, "research", payload).await
}

/// The research payload last saved for a document, if any.
pub async fn load_research(pool: &SqlitePool, document_id: &str) -> AppResult<Option<Value>> {
    load_record(pool, document_id, "research").await
}

/// Keeps a document's written result (`written:{id}`), replacing the last one.
pub async fn save_written(pool: &SqlitePool, document_id: &str, payload: &Value) -> AppResult<()> {
    save_record(pool, document_id, "written", payload).await
}

/// The written result last saved for a document, if any.
pub async fn load_written(pool: &SqlitePool, document_id: &str) -> AppResult<Option<Value>> {
    load_record(pool, document_id, "written").await
}

/// The entity the research engine resolved for a concept (`entity:{version}:{concept}`).
pub async fn research_entity(
    pool: &SqlitePool,
    version: &str,
    concept: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT entity FROM workspace_research_entities WHERE version = ?1 AND concept = ?2",
    )
    .bind(version)
    .bind(concept)
    .fetch_optional(pool)
    .await?)
}

pub async fn save_research_entity(
    pool: &SqlitePool,
    version: &str,
    concept: &str,
    entity: &str,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO workspace_research_entities (version, concept, entity) VALUES (?1, ?2, ?3)
         ON CONFLICT(version, concept) DO UPDATE SET entity = excluded.entity",
    )
    .bind(version)
    .bind(concept)
    .bind(entity)
    .execute(pool)
    .await?;
    Ok(())
}

// Knowledge

/// A note, source or quotation kept for a document, or shared to the global pool that
/// every document (and the assistant, and MCP agents) can draw on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Knowledge {
    pub id: String,
    pub document_id: Option<String>,
    pub global: bool,
    /// `note`, `source` or `quote`.
    pub kind: String,
    pub title: String,
    pub body: String,
    /// Where it came from: a URL, a citation, a page.
    pub source: String,
    pub tags: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

pub const KNOWLEDGE_KINDS: [&str; 3] = ["note", "source", "quote"];

fn row_to_knowledge(row: &sqlx::sqlite::SqliteRow) -> Result<Knowledge, sqlx::Error> {
    Ok(Knowledge {
        id: row.try_get("id")?,
        document_id: row.try_get("document_id")?,
        global: row.try_get::<i64, _>("global")? != 0,
        kind: row.try_get("kind")?,
        title: row.try_get("title")?,
        body: row.try_get("body")?,
        source: row.try_get("source")?,
        tags: strings(&row.try_get::<String, _>("tags_json")?),
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Which knowledge to list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope<'a> {
    /// What a document can draw on: its own entries and the global pool.
    Document(&'a str),
    /// The global pool only.
    Global,
    /// Everything, for the library-wide view.
    All,
}

/// Knowledge in `scope`, newest first, keeping entries whose title, body, source or tags
/// contain every word of `query`.
pub async fn list_knowledge(
    pool: &SqlitePool,
    scope: Scope<'_>,
    query: &str,
) -> AppResult<Vec<Knowledge>> {
    let rows =
        sqlx::query("SELECT * FROM workspace_knowledge ORDER BY updated_at DESC, rowid DESC")
            .fetch_all(pool)
            .await?;
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    Ok(rows
        .iter()
        .filter_map(|r| row_to_knowledge(r).ok())
        .filter(|k| match scope {
            Scope::Document(d) => k.global || k.document_id.as_deref() == Some(d),
            Scope::Global => k.global,
            Scope::All => true,
        })
        .filter(|k| {
            let hay =
                format!("{} {} {} {}", k.title, k.body, k.source, k.tags.join(" ")).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect())
}

/// Saves an entry: a new one when `entry.id` is empty, else the one with that id. An entry
/// with no document is global, since nothing else could reach it.
pub async fn save_knowledge(pool: &SqlitePool, entry: Knowledge) -> AppResult<Knowledge> {
    if entry.title.trim().is_empty() && entry.body.trim().is_empty() {
        return Err(AppError::Validation(
            "A knowledge entry needs a title or some text".into(),
        ));
    }
    let kind = if KNOWLEDGE_KINDS.contains(&entry.kind.as_str()) {
        entry.kind.clone()
    } else {
        "note".into()
    };
    let document_id = entry.document_id.clone().filter(|d| !d.is_empty());
    let global = entry.global || document_id.is_none();
    let id = if entry.id.is_empty() {
        new_id()
    } else {
        entry.id.clone()
    };
    sqlx::query(
        "INSERT INTO workspace_knowledge (id, document_id, global, kind, title, body, source, tags_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET document_id = excluded.document_id, global = excluded.global,
           kind = excluded.kind, title = excluded.title, body = excluded.body, source = excluded.source,
           tags_json = excluded.tags_json, updated_at = datetime('now')",
    )
    .bind(&id)
    .bind(document_id)
    .bind(global as i64)
    .bind(kind)
    .bind(entry.title.trim())
    .bind(entry.body.trim())
    .bind(entry.source.trim())
    .bind(json_of(&entry.tags))
    .execute(pool)
    .await?;
    let row = sqlx::query("SELECT * FROM workspace_knowledge WHERE id = ?1")
        .bind(&id)
        .fetch_one(pool)
        .await?;
    Ok(row_to_knowledge(&row)?)
}

/// Shares an entry to the global pool, or keeps it to its document again.
pub async fn set_knowledge_global(pool: &SqlitePool, id: &str, global: bool) -> AppResult<()> {
    let has_document: Option<Option<String>> =
        sqlx::query_scalar("SELECT document_id FROM workspace_knowledge WHERE id = ?1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    let Some(document) = has_document else {
        return Err(AppError::NotFound(format!("knowledge {id}")));
    };
    if !global && document.is_none() {
        return Err(AppError::Validation(
            "An entry with no document has to stay in the global pool".into(),
        ));
    }
    sqlx::query(
        "UPDATE workspace_knowledge SET global = ?2, updated_at = datetime('now') WHERE id = ?1",
    )
    .bind(id)
    .bind(global as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_knowledge(pool: &SqlitePool, id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM workspace_knowledge WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The knowledge an assistant turn on `document_id` should see, as one block of text: the
/// document's own entries and the global pool, those matching `query` first, at most
/// `limit` entries and about `budget` characters.
pub async fn context_for(
    pool: &SqlitePool,
    document_id: &str,
    query: &str,
    limit: usize,
    budget: usize,
) -> AppResult<String> {
    let all = list_knowledge(pool, Scope::Document(document_id), "").await?;
    let words: Vec<String> = query
        .split_whitespace()
        .filter(|w| w.len() > 3)
        .map(|w| w.to_lowercase())
        .collect();
    let score = |k: &Knowledge| {
        let hay = format!("{} {} {}", k.title, k.body, k.tags.join(" ")).to_lowercase();
        let hits = words.iter().filter(|w| hay.contains(w.as_str())).count();
        (hits, k.document_id.as_deref() == Some(document_id))
    };
    let mut ranked: Vec<&Knowledge> = all.iter().collect();
    ranked.sort_by(|a, b| score(b).cmp(&score(a)));
    let mut out = String::new();
    for k in ranked.into_iter().take(limit) {
        let mut entry = format!(
            "- [{}] {}",
            k.kind,
            if k.title.is_empty() {
                "Untitled"
            } else {
                &k.title
            }
        );
        if !k.body.is_empty() {
            entry.push_str(&format!(": {}", k.body));
        }
        if !k.source.is_empty() {
            entry.push_str(&format!(" (source: {})", k.source));
        }
        entry.push('\n');
        if out.len() + entry.len() > budget {
            break;
        }
        out.push_str(&entry);
    }
    Ok(out)
}

// Mind maps

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MapNode {
    pub id: String,
    pub text: String,
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// A knowledge entry it stands for, when it does.
    #[serde(default)]
    pub knowledge_id: Option<String>,
    #[serde(default)]
    pub note: String,
    /// A picture shown with the idea, as a `data:image/...` URL.
    #[serde(default)]
    pub image: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MindMap {
    pub id: String,
    pub document_id: Option<String>,
    pub title: String,
    pub nodes: Vec<MapNode>,
    #[serde(default)]
    pub updated_at: String,
}

impl MindMap {
    /// A map holding only its central idea.
    pub fn starter(title: &str, document_id: Option<String>) -> MindMap {
        let title = if title.trim().is_empty() {
            "Untitled map"
        } else {
            title.trim()
        };
        MindMap {
            id: String::new(),
            document_id,
            title: title.into(),
            nodes: vec![MapNode {
                id: new_id(),
                text: title.into(),
                x: 0.0,
                y: 0.0,
                ..Default::default()
            }],
            updated_at: String::new(),
        }
    }

    /// Adds an idea branching from `parent`, placed around it, and returns its id.
    pub fn branch(&mut self, parent: &str, text: &str) -> Option<String> {
        let (px, py) = self
            .nodes
            .iter()
            .find(|n| n.id == parent)
            .map(|n| (n.x, n.y))?;
        let siblings = self
            .nodes
            .iter()
            .filter(|n| n.parent.as_deref() == Some(parent))
            .count();
        let root = self.nodes.first().is_some_and(|n| n.id == parent);
        let (x, y) = if root {
            let angle = siblings as f32 * std::f32::consts::TAU / 6.0 - std::f32::consts::FRAC_PI_2;
            (px + 240.0 * angle.cos(), py + 150.0 * angle.sin())
        } else {
            let away = if px >= 0.0 { 1.0 } else { -1.0 };
            (px + away * 220.0, py + (siblings as f32 - 0.5) * 64.0)
        };
        let id = new_id();
        self.nodes.push(MapNode {
            id: id.clone(),
            text: text.trim().to_string(),
            x,
            y,
            parent: Some(parent.into()),
            ..Default::default()
        });
        Some(id)
    }

    /// Removes an idea and every idea branching from it.
    pub fn prune(&mut self, id: &str) {
        let mut gone = vec![id.to_string()];
        while let Some(next) = self
            .nodes
            .iter()
            .find(|n| n.parent.as_ref().is_some_and(|p| gone.contains(p)) && !gone.contains(&n.id))
        {
            gone.push(next.id.clone());
        }
        self.nodes.retain(|n| !gone.contains(&n.id));
    }

    /// The map as an indented outline, for the assistant and for MCP agents.
    pub fn outline(&self) -> String {
        fn walk(map: &MindMap, parent: Option<&str>, depth: usize, out: &mut String) {
            for n in map.nodes.iter().filter(|n| n.parent.as_deref() == parent) {
                out.push_str(&format!("{}- {}\n", "  ".repeat(depth), n.text));
                walk(map, Some(&n.id), depth + 1, out);
            }
        }
        let mut out = String::new();
        walk(self, None, 0, &mut out);
        out
    }
}

fn row_to_map(row: &sqlx::sqlite::SqliteRow) -> Result<MindMap, sqlx::Error> {
    let data: Value =
        serde_json::from_str(&row.try_get::<String, _>("data_json")?).unwrap_or_default();
    Ok(MindMap {
        id: row.try_get("id")?,
        document_id: row.try_get("document_id")?,
        title: row.try_get("title")?,
        nodes: serde_json::from_value(data["nodes"].clone()).unwrap_or_default(),
        updated_at: row.try_get("updated_at")?,
    })
}

/// Maps, most recently changed first: a document's own when one is given, else all.
pub async fn list_maps(pool: &SqlitePool, document_id: Option<&str>) -> AppResult<Vec<MindMap>> {
    let rows = sqlx::query("SELECT * FROM workspace_maps ORDER BY updated_at DESC, rowid DESC")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| row_to_map(r).ok())
        .filter(|m| document_id.is_none_or(|d| m.document_id.as_deref() == Some(d)))
        .collect())
}

pub async fn get_map(pool: &SqlitePool, id: &str) -> AppResult<MindMap> {
    let row = sqlx::query("SELECT * FROM workspace_maps WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("mind map {id}")))?;
    Ok(row_to_map(&row)?)
}

pub async fn save_map(pool: &SqlitePool, map: MindMap) -> AppResult<MindMap> {
    let id = if map.id.is_empty() {
        new_id()
    } else {
        map.id.clone()
    };
    let title = if map.title.trim().is_empty() {
        "Untitled map".to_string()
    } else {
        map.title.trim().to_string()
    };
    sqlx::query(
        "INSERT INTO workspace_maps (id, document_id, title, data_json) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET document_id = excluded.document_id, title = excluded.title,
           data_json = excluded.data_json, updated_at = datetime('now')",
    )
    .bind(&id)
    .bind(map.document_id.as_deref().filter(|d| !d.is_empty()))
    .bind(title)
    .bind(json_of(&serde_json::json!({ "nodes": map.nodes })))
    .execute(pool)
    .await?;
    get_map(pool, &id).await
}

pub async fn delete_map(pool: &SqlitePool, id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM workspace_maps WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

// Writing styles

/// A named way of writing: what it sounds like, the rules that make it, and the samples
/// it was found from. The active style shapes everything the assistant writes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WritingStyle {
    pub id: String,
    pub name: String,
    pub description: String,
    /// `{"voice": "...", "rules": ["..."], "avoid": ["..."], "traits": {"formality": 0.4, ...}}`.
    pub profile: Value,
    pub samples: Vec<String>,
    pub active: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn row_to_style(row: &sqlx::sqlite::SqliteRow) -> Result<WritingStyle, sqlx::Error> {
    Ok(WritingStyle {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        profile: serde_json::from_str(&row.try_get::<String, _>("profile_json")?)
            .unwrap_or_default(),
        samples: strings(&row.try_get::<String, _>("samples_json")?),
        active: row.try_get::<i64, _>("active")? != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

pub async fn list_styles(pool: &SqlitePool) -> AppResult<Vec<WritingStyle>> {
    let rows = sqlx::query("SELECT * FROM workspace_styles ORDER BY active DESC, name")
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().filter_map(|r| row_to_style(r).ok()).collect())
}

pub async fn get_style(pool: &SqlitePool, id: &str) -> AppResult<WritingStyle> {
    let row = sqlx::query("SELECT * FROM workspace_styles WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("writing style {id}")))?;
    Ok(row_to_style(&row)?)
}

pub async fn save_style(pool: &SqlitePool, style: WritingStyle) -> AppResult<WritingStyle> {
    let name = required(&style.name, "A style name")?;
    let id = if style.id.is_empty() {
        new_id()
    } else {
        style.id.clone()
    };
    sqlx::query(
        "INSERT INTO workspace_styles (id, name, description, profile_json, samples_json) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description,
           profile_json = excluded.profile_json, samples_json = excluded.samples_json, updated_at = datetime('now')",
    )
    .bind(&id)
    .bind(name)
    .bind(style.description.trim())
    .bind(json_of(&style.profile))
    .bind(json_of(&style.samples))
    .execute(pool)
    .await?;
    get_style(pool, &id).await
}

/// A copy of a style under a new name, inactive, to fine-tune without losing the original.
pub async fn copy_style(pool: &SqlitePool, id: &str, name: &str) -> AppResult<WritingStyle> {
    let original = get_style(pool, id).await?;
    let name = if name.trim().is_empty() {
        format!("{} copy", original.name)
    } else {
        name.trim().to_string()
    };
    save_style(
        pool,
        WritingStyle {
            id: String::new(),
            name,
            active: false,
            ..original
        },
    )
    .await
}

/// Makes `id` the one active style, or turns styles off with `None`.
pub async fn set_active_style(pool: &SqlitePool, id: Option<&str>) -> AppResult<()> {
    if let Some(id) = id {
        get_style(pool, id).await?;
    }
    sqlx::query("UPDATE workspace_styles SET active = CASE WHEN id = ?1 THEN 1 ELSE 0 END")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_style(pool: &SqlitePool, id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM workspace_styles WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn active_style(pool: &SqlitePool) -> AppResult<Option<WritingStyle>> {
    Ok(list_styles(pool).await?.into_iter().find(|s| s.active))
}

/// The instructions a style gives the assistant, as plain sentences.
pub fn style_instructions(style: &WritingStyle) -> String {
    let p = &style.profile;
    let mut out = format!("Write in the style \"{}\".", style.name);
    if !style.description.is_empty() {
        out.push_str(&format!(" {}", style.description));
    }
    if let Some(voice) = p["voice"].as_str().filter(|v| !v.is_empty()) {
        out.push_str(&format!("\nVoice: {voice}"));
    }
    let list = |key: &str| -> Vec<String> {
        p[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    let rules = list("rules");
    if !rules.is_empty() {
        out.push_str("\nDo:");
        for r in rules {
            out.push_str(&format!("\n- {r}"));
        }
    }
    let avoid = list("avoid");
    if !avoid.is_empty() {
        out.push_str("\nAvoid:");
        for r in avoid {
            out.push_str(&format!("\n- {r}"));
        }
    }
    if let Some(traits) = p["traits"].as_object().filter(|t| !t.is_empty()) {
        let described: Vec<String> = traits
            .iter()
            .filter_map(|(k, v)| v.as_f64().map(|v| format!("{k} {:.0}%", v * 100.0)))
            .collect();
        if !described.is_empty() {
            out.push_str(&format!("\nTraits: {}", described.join(", ")));
        }
    }
    out
}

/// Everything a writing turn should be guided by, as one block of instructions: the
/// stored writing profile, the active writing style, and the knowledge the document keeps
/// that best matches `query`. Empty parts are left out.
pub async fn guidance(
    pool: &SqlitePool,
    document_id: Option<&str>,
    query: &str,
    profile: &str,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !profile.trim().is_empty() {
        parts.push(profile.trim().to_string());
    }
    if let Ok(Some(style)) = active_style(pool).await {
        parts.push(style_instructions(&style));
    }
    let notes = match document_id {
        Some(document) => context_for(pool, document, query, 8, 4000)
            .await
            .unwrap_or_default(),
        None => String::new(),
    };
    if !notes.is_empty() {
        parts.push(format!(
            "Notes the writer keeps for this work. Draw on them where they help, and name their sources when you use them:\n{notes}"
        ));
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::NewDocument;

    async fn pool() -> SqlitePool {
        let dir = tempfile::tempdir().expect("temp dir");
        let pool = crate::db::init_pool_at(&dir.path().join("quill.db"))
            .await
            .expect("pool");
        ensure_schema(&pool).await.expect("schema");
        ensure_schema(&pool)
            .await
            .expect("a second open is harmless");
        std::mem::forget(dir);
        pool
    }

    async fn doc(pool: &SqlitePool, title: &str, labels: &[&str]) -> String {
        documents::create(
            pool,
            NewDocument {
                title: title.into(),
                collections: Some(labels.iter().map(|s| s.to_string()).collect()),
                ..Default::default()
            },
        )
        .await
        .expect("document")
        .id
    }

    #[tokio::test]
    async fn tags_are_counted_recoloured_renamed_merged_and_removed() {
        let pool = pool().await;
        let a = doc(&pool, "A", &["Essays", "Drafts"]).await;
        let b = doc(&pool, "B", &["Essays"]).await;
        save_tag(&pool, "Essays", Some("#cc5500")).await.unwrap();
        save_tag(&pool, "Ideas", None).await.unwrap();
        let tags = list_tags(&pool).await.unwrap();
        let essays = tags.iter().find(|t| t.name == "Essays").unwrap();
        assert_eq!(
            (essays.documents, essays.color.as_deref()),
            (2, Some("#cc5500"))
        );
        assert_eq!(
            tags.iter().find(|t| t.name == "Ideas").unwrap().documents,
            0,
            "a tag no document carries yet"
        );

        assert_eq!(rename_tag(&pool, "Essays", "Drafts").await.unwrap(), 2);
        let a_now = documents::get(&pool, &a).await.unwrap();
        assert_eq!(
            a_now.collections,
            vec!["Drafts".to_string()],
            "merged, one copy kept"
        );
        assert_eq!(
            documents::get(&pool, &b).await.unwrap().collections,
            vec!["Drafts".to_string()]
        );
        let drafts = list_tags(&pool)
            .await
            .unwrap()
            .into_iter()
            .find(|t| t.name == "Drafts")
            .unwrap();
        assert_eq!(
            drafts.color.as_deref(),
            Some("#cc5500"),
            "the colour follows the rename"
        );

        assert_eq!(delete_tag(&pool, "Drafts").await.unwrap(), 2);
        assert!(documents::get(&pool, &a)
            .await
            .unwrap()
            .collections
            .is_empty());
    }

    #[tokio::test]
    async fn links_are_saved_searched_and_scoped_to_a_document() {
        let pool = pool().await;
        let d = doc(&pool, "Essay", &[]).await;
        let saved = save_link(
            &pool,
            Link {
                url: "https://example.org/tides".into(),
                title: "Tide tables".into(),
                tags: vec!["sources".into()],
                document_id: Some(d.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        save_link(
            &pool,
            Link {
                url: "https://example.org/other".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            save_link(&pool, Link::default()).await.is_err(),
            "a link needs a URL"
        );
        assert_eq!(list_links(&pool, None, "").await.unwrap().len(), 2);
        assert_eq!(
            list_links(&pool, Some(&d), "").await.unwrap(),
            vec![saved.clone()]
        );
        assert_eq!(
            list_links(&pool, None, "SOURCES").await.unwrap().len(),
            1,
            "tags are searched"
        );
        save_link(
            &pool,
            Link {
                title: "Tide tables 2019".into(),
                ..saved.clone()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            list_links(&pool, None, "2019").await.unwrap().len(),
            1,
            "saving an id edits it"
        );
        delete_link(&pool, &saved.id).await.unwrap();
        assert_eq!(list_links(&pool, None, "").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_board_starts_with_columns_and_keeps_moved_cards() {
        let pool = pool().await;
        let d = doc(&pool, "Essay", &[]).await;
        let mut board = get_board(&pool, &d).await.unwrap();
        assert_eq!(
            board
                .columns
                .iter()
                .map(|c| c.title.as_str())
                .collect::<Vec<_>>(),
            ["Ideas", "Research", "Drafting", "Done"]
        );
        let card = board.add_card(0, "Find the 2019 survey", "").unwrap();
        assert!(board.add_card(0, "  ", "").is_none());
        assert!(board.move_card(&card, 1, 0));
        save_board(&pool, &d, &board).await.unwrap();
        let again = get_board(&pool, &d).await.unwrap();
        assert_eq!(again.columns[1].cards[0].title, "Find the 2019 survey");
        assert!(again.columns[0].cards.is_empty());
    }

    #[tokio::test]
    async fn knowledge_is_kept_per_document_and_shared_to_the_pool() {
        let pool = pool().await;
        let d = doc(&pool, "Essay", &[]).await;
        let other = doc(&pool, "Other", &[]).await;
        let own = save_knowledge(
            &pool,
            Knowledge {
                document_id: Some(d.clone()),
                kind: "quote".into(),
                title: "Tidal light".into(),
                body: "The flats hold it like tin.".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(!own.global);
        let loose = save_knowledge(
            &pool,
            Knowledge {
                title: "Lux units".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(loose.global, "an entry with no document is global");
        assert!(save_knowledge(&pool, Knowledge::default()).await.is_err());

        assert_eq!(
            list_knowledge(&pool, Scope::Document(&d), "")
                .await
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            list_knowledge(&pool, Scope::Document(&other), "")
                .await
                .unwrap(),
            vec![loose.clone()]
        );
        set_knowledge_global(&pool, &own.id, true).await.unwrap();
        assert_eq!(
            list_knowledge(&pool, Scope::Document(&other), "")
                .await
                .unwrap()
                .len(),
            2,
            "shared to the pool"
        );
        assert!(set_knowledge_global(&pool, &loose.id, false).await.is_err());

        let context = context_for(&pool, &d, "how does light hold on the flats", 5, 2000)
            .await
            .unwrap();
        assert!(
            context.starts_with("- [quote] Tidal light"),
            "the matching entry comes first: {context}"
        );
        assert!(context.contains("Lux units"));
    }

    #[tokio::test]
    async fn a_mind_map_branches_prunes_and_reads_as_an_outline() {
        let pool = pool().await;
        let mut map = MindMap::starter("Tidal light", None);
        let root = map.nodes[0].id.clone();
        let a = map.branch(&root, "Timing").unwrap();
        map.branch(&a, "Forty minutes after low water").unwrap();
        map.branch(&root, "Birds").unwrap();
        assert_eq!(
            map.outline(),
            "- Tidal light\n  - Timing\n    - Forty minutes after low water\n  - Birds\n"
        );
        let saved = save_map(&pool, map).await.unwrap();
        let mut again = get_map(&pool, &saved.id).await.unwrap();
        assert_eq!(again.nodes.len(), 4);
        again.prune(&a);
        assert_eq!(again.outline(), "- Tidal light\n  - Birds\n");
    }

    #[tokio::test]
    async fn a_document_links_to_one_file_relinks_and_unlinks() {
        let pool = pool().await;
        let d = doc(&pool, "Essay", &[]).await;
        assert_eq!(linked_file(&pool, &d).await.unwrap(), None);
        link_file(&pool, &d, "/tmp/a.md").await.unwrap();
        link_file(&pool, &d, "/tmp/b.md").await.unwrap();
        assert_eq!(
            linked_file(&pool, &d).await.unwrap().as_deref(),
            Some("/tmp/b.md")
        );
        assert!(link_file(&pool, &d, "  ").await.is_err());
        unlink_file(&pool, &d).await.unwrap();
        assert_eq!(linked_file(&pool, &d).await.unwrap(), None);
    }

    #[test]
    fn a_card_is_put_in_place_or_added_and_old_boards_still_read() {
        let mut board = Board::starter();
        let id = board
            .put_card(
                1,
                Card {
                    title: " Tide tables ".into(),
                    note: "March".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(board.columns[1].cards[0].title, "Tide tables");
        let edited = Card {
            id: id.clone(),
            title: "Tide tables for March".into(),
            color: Some("#c2367a".into()),
            ..Default::default()
        };
        assert_eq!(
            board.put_card(0, edited).as_deref(),
            Some(id.as_str()),
            "kept in its own column"
        );
        assert_eq!(
            (board.columns[1].cards.len(), board.columns[0].cards.len()),
            (1, 0)
        );
        assert_eq!(board.columns[1].cards[0].color.as_deref(), Some("#c2367a"));
        assert!(board
            .put_card(
                0,
                Card {
                    title: "  ".into(),
                    ..Default::default()
                }
            )
            .is_none());
        assert!(board
            .put_card(
                9,
                Card {
                    title: "x".into(),
                    ..Default::default()
                }
            )
            .is_none());
        let old: Board = serde_json::from_str(
            r#"{"columns":[{"id":"c","title":"Ideas","cards":[{"id":"k","title":"Old"}]}]}"#,
        )
        .unwrap();
        assert_eq!(
            (
                old.columns[0].cards[0].image.clone(),
                old.columns[0].cards[0].url.clone()
            ),
            (None, String::new())
        );
    }

    #[tokio::test]
    async fn guidance_joins_the_profile_the_active_style_and_the_documents_notes() {
        let pool = pool().await;
        let d = doc(&pool, "Essay", &[]).await;
        assert_eq!(
            guidance(&pool, Some(&d), "tides", "").await,
            "",
            "nothing to add"
        );
        save_knowledge(
            &pool,
            Knowledge {
                document_id: Some(d.clone()),
                title: "Tides".into(),
                body: "Two a day.".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let style = save_style(
            &pool,
            WritingStyle {
                name: "Plain".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        set_active_style(&pool, Some(&style.id)).await.unwrap();
        let text = guidance(&pool, Some(&d), "tides", "Readability: grade 8.").await;
        let order: Vec<usize> = [
            "Readability: grade 8.",
            "Write in the style \"Plain\".",
            "- [note] Tides: Two a day.",
        ]
        .iter()
        .map(|p| text.find(p).expect(p))
        .collect();
        assert!(
            order.windows(2).all(|w| w[0] < w[1]),
            "profile, style, then notes: {text}"
        );
        assert!(
            !guidance(&pool, None, "tides", "").await.contains("Tides"),
            "no document, no notes"
        );
    }

    #[tokio::test]
    async fn styles_are_saved_copied_activated_and_read_as_instructions() {
        let pool = pool().await;
        let plain = save_style(
            &pool,
            WritingStyle {
                name: "Plain".into(),
                profile: serde_json::json!({"voice": "Calm and direct.", "rules": ["Short sentences."], "avoid": ["Em dashes."]}),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let copy = copy_style(&pool, &plain.id, "").await.unwrap();
        assert_eq!(copy.name, "Plain copy");
        assert_eq!(copy.profile, plain.profile);
        set_active_style(&pool, Some(&copy.id)).await.unwrap();
        assert_eq!(
            active_style(&pool).await.unwrap().map(|s| s.id),
            Some(copy.id.clone())
        );
        set_active_style(&pool, None).await.unwrap();
        assert!(active_style(&pool).await.unwrap().is_none());
        let text = style_instructions(&plain);
        assert!(
            text.contains("Voice: Calm and direct.")
                && text.contains("- Short sentences.")
                && text.contains("Avoid:\n- Em dashes.")
        );
    }
}
