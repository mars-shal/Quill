use crate::ui::Pressable;
use std::collections::HashSet;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use quill_core::documents::{self, UpdateDocument};
use quill_core::{chat, ydoc};
use rune::{Block, Cx, El, Key, KeyEvent, Mark, Span, TextEdit, Tx, col, el, row, text};
use serde_json::Value;
use yrs::Transact;

use crate::app::{App, Screen};
use crate::assistant;
use crate::doc::flow::{self, Kind, Outcome, Piece, Segment};
use crate::doc::{QuillDoc, html};
use crate::ghost;
use crate::readonly;
use crate::theme::Theme;
use crate::ui;

mod arrows;
mod case;
mod edges;
mod menus;
mod palette;
mod ribbon;
mod rules;
mod selection;

pub use arrows::step as step_caret;
use case::Case;
pub use menus::bar as menu_bar;
use ribbon::toolbar;

#[cfg(test)]
pub use selection::copied as selection_copied;
pub use selection::{DocSelection, Drag};

const COMPACT_THRESHOLD: i64 = 250;
const MAX_RETRY: f64 = 8.0;

pub enum Body {
    Loading,
    Failed(String),
    /// A legacy HTML body the native editor cannot seed without losing
    /// something; shown, never written.
    ReadOnlyHtml(String),
    Editable {
        ydoc: Box<QuillDoc>,
        pieces: Vec<PieceView>,
    },
}

pub enum PieceView {
    Flow {
        seg: Segment,
        edit: Box<TextEdit>,
        spans: Vec<Span>,
    },
    /// A table whose cells each hold paragraphs: every cell is a run of its own,
    /// written back into its cell element. `path` leads to the table from the body.
    Table {
        path: Vec<u32>,
        rows: Vec<Vec<CellView>>,
        frames: Vec<flow::Frame>,
    },
    /// A node native shows but does not edit, with the path to it from the body.
    ReadOnly(Value, Vec<u32>, Vec<flow::Frame>),
}

/// Each cell's editor from the last projection, by table index, row and column.
type OldCells = Vec<((Vec<u32>, usize, usize), Box<TextEdit>)>;

pub struct CellView {
    pub header: bool,
    pub colspan: u32,
    pub seg: Segment,
    pub edit: Box<TextEdit>,
    pub spans: Vec<Span>,
}

/// The editor's mode, as `EditorMenuBar`'s switch sets it (Editing when a document opens).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Editing,
    /// Typed text carries the `suggestion` mark, to be accepted or rejected as a whole.
    Suggesting,
    /// Read-only: nothing typed or pasted reaches the document.
    Viewing,
}

pub struct Editor {
    pub id: String,
    pub title: String,
    pub body: Body,
    dirty: bool,
    dirty_since: Option<f64>,
    saving: bool,
    unsaved: Vec<Vec<u8>>,
    save_error: Option<String>,
    retry: f64,
    /// Update rows this editor has applied, so compaction prunes only those.
    known: HashSet<String>,
    pub words: usize,
    /// The flow field last clicked, typed or selected in, for toolbar actions once focus has moved to them.
    last_flow: Option<usize>,
    /// The table cell (piece, row, column) last clicked or typed in, for the toolbar's table actions.
    last_cell: Option<(usize, usize, usize)>,
    /// The text colour field, as the web's colour input starts.
    pub colour: TextEdit,
    /// The toolbar select that is open: `"family"`, `"size"`, `"rows"` or `"cols"`.
    pub font_menu: Option<&'static str>,
    pub mode: Mode,
    /// The suggestion shown at a caret, until Tab takes it or anything moves.
    pub ghost: Option<Ghost>,
    /// The accepted suggestion, until an edit makes the Undo hint stale.
    pub ghost_undo: Option<GhostUndo>,
    /// This document's version history, newest first.
    pub versions: Vec<crate::versions::Version>,
    /// This document's comment threads, newest first.
    pub comments: Vec<crate::comments::Comment>,
    /// The `@` picker, while the caret ends an `@query`.
    pub mention: Option<MentionPick>,
    completion_wanted: bool,
    completion_due: Option<f64>,
    last_completion: f64,
    completion_seq: u64,
    /// A font or size chosen with nothing selected, TipTap's stored marks: the text
    /// typed next at that caret takes it, and it lapses once the caret moves on.
    pending_style: Option<PendingStyle>,
    /// A mark an input rule just closed, by run, caret and stored key: the text typed
    /// next at that caret is without it, as `markInputRule` removes the stored mark.
    plain_next: Option<(Spot, usize, &'static str)>,
    /// A selection running across runs, or the whole body.
    pub doc_selection: Option<DocSelection>,
    /// The caret the reader last placed in a run (run, byte), where a Shift+click into
    /// another run anchors its selection.
    caret: Option<(usize, usize)>,
    /// A pointer drag that may select across runs.
    pub drag: Drag,
    /// The menu bar's open menu, by its key.
    pub menu: Option<String>,
    /// The toolbar's open picker: font colour, highlight colour, change case or line spacing.
    pub picker: Option<Picker>,
    /// What the format painter picked up (the marks at the caret), until it is applied to
    /// the next selection or pressed again.
    pub painter: Option<flow::AttrMap>,
}

/// A toolbar picker that opens under its button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    Colour,
    Highlight,
    Case,
    Spacing,
}

/// The colours the toolbar remembers across documents: the last of each kind, which one
/// press of its button applies again, and the recent rows of each picker.
#[derive(Clone, Debug)]
pub struct Inks {
    pub text: String,
    pub highlight: String,
    pub recent_text: Vec<String>,
    pub recent_highlight: Vec<String>,
}

impl Default for Inks {
    fn default() -> Inks {
        Inks {
            text: palette::DEFAULT_TEXT.to_string(),
            highlight: palette::DEFAULT_HIGHLIGHT.to_string(),
            recent_text: Vec::new(),
            recent_highlight: Vec::new(),
        }
    }
}

struct PendingStyle {
    spot: Spot,
    caret: usize,
    style: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MentionPick {
    pub index: usize,
    pub line: usize,
    /// The `@query` as characters of the line.
    pub chars: std::ops::Range<usize>,
    /// Where the caret was (a byte of the field) when the query was read.
    caret: usize,
    pub items: Vec<crate::mention::Item>,
    pub active: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ghost {
    pub index: usize,
    pub caret: usize,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GhostUndo {
    pub index: usize,
    pub before: String,
    pub after: String,
}

pub fn client_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        format!(
            "native-{:08x}",
            std::process::id() ^ (std::time::UNIX_EPOCH.elapsed().map(|d| d.subsec_nanos()).unwrap_or(0))
        )
    })
}

pub fn open(app: &mut App, id: String) {
    if app.editor.as_ref().is_some_and(|e| e.id == id) {
        app.screen = Screen::Editor;
        return;
    }
    flush(app);
    app.doc_view = DocView::Write;
    crate::collab::watch(app, &id);
    app.source = None;
    app.linked_file = None;
    app.linked_file_warned = false;
    crate::source::load_link(app, &id);
    app.board = None;
    app.map_editor = None;
    let title = app.document(&id).map(|d| d.title.clone()).unwrap_or_default();
    let versions = app.data_dir.as_deref().map(|dir| crate::versions::load(dir, &id)).unwrap_or_default();
    let comments = app.data_dir.as_deref().map(|dir| crate::comments::load(dir, &id)).unwrap_or_default();
    app.editor = Some(Editor {
        pending_style: None,
        plain_next: None,
        doc_selection: None,
        caret: None,
        drag: Drag::Idle,
        menu: None,
        picker: None,
        painter: None,
        versions,
        comments,
        id: id.clone(),
        title,
        body: Body::Loading,
        dirty: false,
        dirty_since: None,
        saving: false,
        unsaved: Vec::new(),
        save_error: None,
        retry: 0.45,
        known: HashSet::new(),
        words: 0,
        last_flow: None,
        last_cell: None,
        colour: TextEdit::new("#1A1A1A"),
        font_menu: None,
        mode: Mode::Editing,
        ghost: None,
        ghost_undo: None,
        mention: None,
        completion_wanted: false,
        completion_due: None,
        last_completion: f64::NEG_INFINITY,
        completion_seq: 0,
    });
    app.screen = Screen::Editor;
    assistant::open_document(app, &id);
    app.run(move |ctx| {
        let loaded = ctx
            .block(documents::get(&ctx.pool, &id))
            .and_then(|doc| ctx.block(ydoc::load(&ctx.pool, &id)).map(|state| (doc, state)))
            .map_err(|e| e.to_string());
        Box::new(move |app: &mut App| {
            let Some(ed) = app.editor.as_mut().filter(|e| e.id == id) else { return };
            match loaded.and_then(|(doc, state)| build(ed, doc, state)) {
                Ok(()) => {}
                Err(e) => ed.body = Body::Failed(e),
            }
        })
    });
}

fn build(ed: &mut Editor, doc: documents::Document, state: ydoc::YdocState) -> Result<(), String> {
    ed.title = doc.title.clone();
    ed.known = state.updates.iter().map(|u| u.update_id.clone()).collect();
    let qdoc = QuillDoc::from_state(&state)?;
    if qdoc.is_empty() && !doc.content.trim().is_empty() {
        match html::to_prosemirror(&doc.content) {
            Some(body) => {
                qdoc.insert_body(&body);
                ed.dirty = true;
            }
            None => {
                ed.body = Body::ReadOnlyHtml(ui::strip_html(&doc.content));
                return Ok(());
            }
        }
    }
    qdoc.start_history();
    let pieces = project(&qdoc, Vec::new());
    ed.words = count_words(&qdoc);
    ed.body = Body::Editable { ydoc: Box::new(qdoc), pieces };
    Ok(())
}

fn count_words(doc: &QuillDoc) -> usize {
    fn walk(v: &Value, n: &mut usize) {
        if let Some(t) = v.get("text").and_then(Value::as_str) {
            *n += t.split_whitespace().count();
        }
        for c in v.get("content").and_then(Value::as_array).into_iter().flatten() {
            walk(c, n);
        }
    }
    let mut n = 0;
    walk(&doc.to_prosemirror(), &mut n);
    n
}

/// Rebuilds the views from the body, keeping each segment's editor (caret,
/// undo history) wherever it still shows the same lines.
fn project(doc: &QuillDoc, old: Vec<PieceView>) -> Vec<PieceView> {
    let pieces = flow::project(&doc.doc().transact(), doc.fragment());
    let mut old_cells: OldCells = Vec::new();
    let mut old_edits: Vec<Option<Box<TextEdit>>> = old
        .into_iter()
        .filter_map(|p| match p {
            PieceView::Flow { edit, .. } => Some(Some(edit)),
            PieceView::Table { path, rows, .. } => {
                for (r, row) in rows.into_iter().enumerate() {
                    for (c, cell) in row.into_iter().enumerate() {
                        old_cells.push(((path.clone(), r, c), cell.edit));
                    }
                }
                None
            }
            PieceView::ReadOnly(..) => None,
        })
        .collect();
    let mut ordinal = 0;
    pieces
        .into_iter()
        .map(|piece| match piece {
            Piece::Flow(seg) => {
                let wanted: Vec<_> = seg.lines.iter().map(|l| l.visible()).collect();
                let reuse = old_edits.get_mut(ordinal).and_then(Option::take).filter(|e| flow::read_edit(e) == wanted);
                ordinal += 1;
                let edit = reuse.unwrap_or_else(|| Box::new(flow::to_edit(&seg.lines)));
                let spans = spans(&seg);
                PieceView::Flow { seg, edit, spans }
            }
            Piece::ReadOnly { path, node, frames } if node["type"] == "table" => {
                table_view(doc, &path, &frames, &mut old_cells).unwrap_or(PieceView::ReadOnly(node, path, frames))
            }
            Piece::ReadOnly { node, path, frames } => PieceView::ReadOnly(node, path, frames),
        })
        .collect()
}

/// A table whose every cell is one run of paragraphs, each cell's editor kept when it
/// still shows the same lines. `None` keeps the table read-only (a cell holding an
/// image, a list or another table).
fn table_view(doc: &QuillDoc, path: &[u32], frames: &[flow::Frame], old: &mut OldCells) -> Option<PieceView> {
    use yrs::{Xml, XmlFragment};
    let txn = doc.doc().transact();
    let table = doc.element(&txn, path)?;
    let mut rows = Vec::new();
    for (r, row) in table.children(&txn).enumerate() {
        let row = row.into_xml_element()?;
        let mut cells = Vec::new();
        for (c, cell) in row.children(&txn).enumerate() {
            let cell = cell.into_xml_element()?;
            let mut pieces = flow::project(&txn, &cell);
            let (1, Some(Piece::Flow(seg))) = (pieces.len(), pieces.pop()) else { return None };
            let wanted: Vec<_> = seg.lines.iter().map(|l| l.visible()).collect();
            let reuse = old
                .iter()
                .position(|((at, kr, kc), edit)| at == path && (*kr, *kc) == (r, c) && flow::read_edit(edit) == wanted)
                .map(|at| old.swap_remove(at).1);
            let colspan = cell.get_attribute(&txn, "colspan").and_then(|v| v.to_string(&txn).parse().ok()).unwrap_or(1);
            cells.push(CellView {
                header: cell.tag().as_ref() == "tableHeader",
                colspan,
                edit: reuse.unwrap_or_else(|| Box::new(flow::to_edit(&seg.lines))),
                spans: spans(&seg),
                seg,
            });
        }
        rows.push(cells);
    }
    Some(PieceView::Table { path: path.to_vec(), rows, frames: frames.to_vec() })
}

fn cell_element(
    doc: &QuillDoc,
    txn: &impl yrs::ReadTxn,
    path: &[u32],
    r: usize,
    c: usize,
) -> Option<yrs::XmlElementRef> {
    use yrs::XmlFragment;
    let table = doc.element(txn, path)?;
    let row = table.get(txn, r as u32)?.into_xml_element()?;
    row.get(txn, c as u32)?.into_xml_element()
}

fn cell_mut(app: &mut App, i: usize, r: usize, c: usize) -> Option<&mut CellView> {
    match app.editor.as_mut().map(|e| &mut e.body) {
        Some(Body::Editable { pieces, .. }) => match pieces.get_mut(i) {
            Some(PieceView::Table { rows, .. }) => rows.get_mut(r).and_then(|row| row.get_mut(c)),
            _ => None,
        },
        _ => None,
    }
}

fn cell_edit(app: &mut App, i: usize, r: usize, c: usize) -> &mut TextEdit {
    if cell_mut(app, i, r, c).is_none() {
        return &mut app.scratch;
    }
    // Rune asks every field for its state in turn, so only the one with the caret counts as used.
    if cell_mut(app, i, r, c).is_some_and(|cell| cell.edit.focused)
        && let Some(ed) = app.editor.as_mut()
    {
        ed.last_cell = Some((i, r, c));
    }
    match cell_mut(app, i, r, c) {
        Some(cell) => &mut cell.edit,
        None => unreachable!("checked above"),
    }
}

/// `after_edit` for a cell: the cell's run written back into its cell element.
fn cell_after(app: &mut App, i: usize, r: usize, c: usize, tx: &mut Tx) {
    let Some(ed) = app.editor.as_mut() else { return };
    let mode = ed.mode;
    let stored = if mode == Mode::Viewing { None } else { style_for_typing(ed, Spot::Cell(i, r, c)) };
    let plain = ed.plain_next.take();
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let Some(PieceView::Table { path, rows, .. }) = pieces.get_mut(i) else { return };
    let path = path.clone();
    let Some(cell) = rows.get_mut(r).and_then(|row| row.get_mut(c)) else { return };
    if mode == Mode::Viewing {
        let focused = cell.edit.focused;
        *cell.edit = flow::to_edit(&cell.seg.lines);
        cell.edit.focused = focused;
        return;
    }
    let mut inserted = match mode {
        Mode::Suggesting => flow::AttrMap::from([("suggestion".to_string(), serde_json::json!({}))]),
        _ => flow::AttrMap::new(),
    };
    if let Some(style) = stored {
        inserted.insert("textStyle".to_string(), style_value(style));
    }
    if let Some((spot, caret, key)) = plain
        && spot == Spot::Cell(i, r, c)
        && cell.edit.range().0 > caret
    {
        inserted.insert(key.to_string(), Value::Null);
    }
    let outcome = {
        let mut txn = ydoc.doc().transact_mut();
        let Some(target) = cell_element(ydoc, &txn, &path, r, c) else { return };
        flow::write_back(&mut txn, &target, &cell.seg, &cell.edit, &inserted)
    };
    if outcome == Outcome::Unchanged {
        return;
    }
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

fn cell_return(app: &mut App, i: usize, r: usize, c: usize, tx: &mut Tx) {
    if let Some(cell) = cell_mut(app, i, r, c) {
        cell.edit.insert("\n");
    }
    cell_after(app, i, r, c, tx);
}

fn cell_key(app: &mut App, i: usize, r: usize, c: usize, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if arrows::in_cell(app, (i, r, c), ev, tx) || format_key(app, ev, tx) {
        return true;
    }
    match &ev.key {
        Key::Command('a') if ev.mods.cmd && !ev.mods.shift => return selection::select_all(app, None),
        Key::Command('z') if ev.mods.cmd && !ev.mods.alt => document_history(app, i, !ev.mods.shift, tx),
        Key::Command('y') if ev.mods.cmd && !ev.mods.shift && !cfg!(target_os = "macos") => {
            document_history(app, i, false, tx)
        }
        Key::Command(k @ ('b' | 'i' | 'u')) if ev.mods.cmd => {
            let mark = match k {
                'b' => Mark::Bold,
                'i' => Mark::Italic,
                _ => Mark::Underline,
            };
            if let Some(cell) = cell_mut(app, i, r, c) {
                cell.edit.toggle_mark(mark);
            }
            cell_after(app, i, r, c, tx);
        }
        _ => return false,
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableCommand {
    RowAfter,
    ColumnAfter,
    DeleteRow,
    DeleteColumn,
    DeleteTable,
}

/// The toolbar's Table group on the cell last used, one undo step. The caret stays
/// in that cell, or the nearest one left when its row or column went away.
pub fn table_command(app: &mut App, command: TableCommand, tx: &mut Tx) {
    use crate::doc::table;
    let Some(ed) = app.editor.as_mut() else { return };
    let Some((i, r, c)) = ed.focused_cell() else { return };
    if ed.mode == Mode::Viewing {
        return;
    }
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let Some(PieceView::Table { path, .. }) = pieces.get(i) else { return };
    let path = path.clone();
    ydoc.new_undo_step();
    let caret = {
        use yrs::XmlFragment;
        let mut txn = ydoc.doc().transact_mut();
        let Some(element) = ydoc.element(&txn, &path) else { return };
        let (rows, cols) = table::grid(&txn, &element).map_or((0, 0), |g| (g.len(), g[0].len()));
        let caret = match command {
            TableCommand::RowAfter => table::add_row(&mut txn, &element, r + 1).then_some(Some((r, c))),
            TableCommand::ColumnAfter => table::add_column(&mut txn, &element, c + 1).then_some(Some((r, c))),
            TableCommand::DeleteRow => {
                table::delete_row(&mut txn, &element, r).then_some(Some((r.min(rows.saturating_sub(2)), c)))
            }
            TableCommand::DeleteColumn => {
                table::delete_column(&mut txn, &element, c).then_some(Some((r, c.min(cols.saturating_sub(2)))))
            }
            TableCommand::DeleteTable => {
                let (at, parent) = path.split_last().unwrap_or_else(|| unreachable!());
                let Some(holder) = ydoc.container(&txn, parent) else { return };
                holder.remove_range(&mut txn, *at, 1);
                Some(None)
            }
        };
        if caret.is_some() {
            table::ensure_trailing_paragraph(&mut txn, ydoc.fragment());
        }
        caret
    };
    ydoc.new_undo_step();
    let Some(caret) = caret else { return };
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    ed.last_cell = None;
    if let Some((r, c)) = caret
        && focus_cell(pieces, i, r, c)
    {
        ed.last_cell = Some((i, r, c));
    }
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

/// The Rows and Cols pickers: `resizeTable`, one undo step, the caret kept in its
/// cell or the nearest one left.
fn resize_table(app: &mut App, tx: &mut Tx, rows: usize, cols: usize) {
    let Some(ed) = app.editor.as_mut() else { return };
    ed.font_menu = None;
    let Some((i, r, c)) = ed.focused_cell() else { return };
    if ed.mode == Mode::Viewing {
        return;
    }
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let Some(PieceView::Table { path, .. }) = pieces.get(i) else { return };
    let path = path.clone();
    ydoc.new_undo_step();
    let reached = {
        let mut txn = ydoc.doc().transact_mut();
        let Some(element) = ydoc.element(&txn, &path) else { return };
        crate::doc::table::resize(&mut txn, &element, rows, cols)
    };
    ydoc.new_undo_step();
    let Some((rows, cols)) = reached else { return };
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    let (r, c) = (r.min(rows - 1), c.min(cols - 1));
    if focus_cell(pieces, i, r, c) {
        ed.last_cell = Some((i, r, c));
    }
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

fn size_select(ed: &Editor, dark: bool, which: &'static str, current: usize, other: usize, layer: &mut Vec<El>) -> El {
    let list: Vec<String> = (1..=crate::doc::table::SIZE_MAX.max(current)).map(|n| n.to_string()).collect();
    let now = current.to_string();
    rune_kit::Select::new(format!("table-{which}"), &list)
        .current(Some(now.as_str()))
        .label(if which == "rows" { "Table rows" } else { "Table columns" })
        .width(56.0)
        .open(ed.font_menu == Some(which))
        .on_toggle(move |app: &mut App| {
            if let Some(ed) = app.editor.as_mut() {
                ed.font_menu = if ed.font_menu == Some(which) { None } else { Some(which) };
            }
        })
        .on_close(|app: &mut App| {
            if let Some(ed) = app.editor.as_mut() {
                ed.font_menu = None;
            }
        })
        .on_choose(move |app: &mut App, v: &str, tx: &mut Tx| {
            let n: usize = v.parse().unwrap_or(1);
            if which == "rows" { resize_table(app, tx, n, other) } else { resize_table(app, tx, other, n) }
        })
        .build(&rune_kit::Kit::neutral(dark), layer)
}

/// Moves the caret to one cell; `false` when there is no such cell.
fn focus_cell(pieces: &mut [PieceView], i: usize, r: usize, c: usize) -> bool {
    for piece in pieces.iter_mut() {
        match piece {
            PieceView::Flow { edit, .. } => edit.focused = false,
            PieceView::Table { rows, .. } => rows.iter_mut().flatten().for_each(|cell| cell.edit.focused = false),
            PieceView::ReadOnly(..) => {}
        }
    }
    if let Some(PieceView::Table { rows, .. }) = pieces.get_mut(i)
        && let Some(cell) = rows.get_mut(r).and_then(|row| row.get_mut(c))
    {
        cell.edit.focused = true;
        return true;
    }
    false
}

/// Where an Insert action lands, taken when its button is pressed, before a file
/// dialog or the formula sheet moves focus away from the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Flow(usize),
    Cell(usize, usize, usize),
}

impl Editor {
    pub fn target(&mut self) -> Option<Target> {
        match self.focused_cell() {
            Some((i, r, c)) => Some(Target::Cell(i, r, c)),
            None => self.focused_flow().map(Target::Flow),
        }
    }
}

/// Insert > Table: TipTap's `insertTable({ rows: 3, cols: 3, withHeaderRow: true })`.
/// Insert > Formula…: the web's `window.prompt('LaTeX formula', 'E = mc^2')`, for where the caret is.
pub fn open_formula(app: &mut App) {
    let target = app.editor.as_mut().and_then(Editor::target);
    app.dialog = crate::dialogs::Dialog::Formula { latex: Box::new(TextEdit::new("E = mc^2")), target }
}

/// Format > Align …: `setTextAlign` to `value` on the lines the caret or selection touches.
pub fn align_to(app: &mut App, tx: &mut Tx, value: &'static str) {
    format(app, tx, Op::AlignTo(value));
}

/// Format > Clear formatting, Word's Clear All Formatting: every mark off the selection,
/// those the field shows (bar links, which stay with their text) and those it keeps aside
/// (highlight, text style, superscript and subscript; comments and suggestions are not
/// formatting and stay).
pub fn clear_formatting(app: &mut App, tx: &mut Tx) {
    with_focused(app, tx, |e| {
        for mark in flow::allowed_marks().iter().filter(|m| !matches!(m, Mark::Link(_))) {
            e.remove_mark(mark);
        }
    });
    format(app, tx, Op::ClearHidden);
}

/// Format > a block kind, as the toolbar's block buttons set it. Quote on a line of a
/// quote that holds a table or picture lifts the line out of it, as TipTap's
/// `toggleBlockquote` does there.
pub fn apply_block(app: &mut App, tx: &mut Tx, block: Block) {
    if block == Block::Quote
        && in_opened_quote(app)
        && let Some(index) = app.editor.as_mut().and_then(Editor::focused_flow)
    {
        tx.focus(format!("seg-{index}"), false);
        edges::lift_from_quote(app, index, tx);
        return;
    }
    with_focused(app, tx, |e| e.toggle_block(block));
}

fn in_opened_quote(app: &mut App) -> bool {
    let Some(ed) = app.editor.as_mut() else { return false };
    let Some(i) = ed.focused_flow() else { return false };
    matches!(&ed.body, Body::Editable { pieces, .. }
        if matches!(pieces.get(i), Some(PieceView::Flow { seg, .. }) if seg.frames.last() == Some(&flow::Frame::Quote)))
}

/// Format > a mark, as the toolbar's mark buttons and their keys toggle it.
pub fn apply_mark(app: &mut App, tx: &mut Tx, mark: Mark) {
    with_focused(app, tx, |e| e.toggle_mark(mark));
}

/// Format > Normal text and the headings.
pub fn apply_heading(app: &mut App, tx: &mut Tx, level: Option<u8>) {
    set_heading(app, tx, level);
}

/// Edit > Undo and Redo, through the document's history as Ctrl/Cmd+Z takes them.
pub fn undo_redo(app: &mut App, tx: &mut Tx, back: bool) {
    let index = app.editor.as_mut().and_then(Editor::focused_flow).unwrap_or(0);
    document_history(app, index, back, tx);
}

/// Edit > Select all: TipTap's `selectAll`.
pub fn select_everything(app: &mut App) {
    selection::select_all(app, None);
}

/// Help > a mode, as the mode switch sets it.
pub fn set_mode(app: &mut App, mode: Mode) {
    if let Some(ed) = app.editor.as_mut() {
        ed.mode = mode;
    }
}

/// The document as `tiptap.getText()` gives it, for Share > Copy plain text: blocks a
/// blank line apart, a mention its `@Label`, a hard break a newline.
pub fn plain_text(app: &App) -> String {
    match app.editor.as_ref().map(|e| &e.body) {
        Some(Body::Editable { ydoc, .. }) => {
            let body = ydoc.to_prosemirror();
            selection::clip_text(body["content"].as_array().map(Vec::as_slice).unwrap_or_default(), 1)
        }
        _ => String::new(),
    }
}

pub fn insert_table(app: &mut App, tx: &mut Tx) {
    let target = app.editor.as_mut().and_then(Editor::target);
    insert_blocks(app, tx, target, vec![crate::doc::table::new_table(3, 3)]);
}

/// Insert > Horizontal rule: `setHorizontalRule`.
pub fn insert_rule(app: &mut App, tx: &mut Tx) {
    let target = app.editor.as_mut().and_then(Editor::target);
    insert_blocks(app, tx, target, vec![serde_json::json!({"type": "horizontalRule"})]);
}

/// Insert > Image…: the web's `insertImage`, a picture file read into a data URL so
/// it travels inside the document, then `setImage({ src, alt: file name })`.
pub fn choose_image(app: &mut App, tx: &mut Tx) {
    let target = app.editor.as_mut().and_then(Editor::target);
    const PICTURES: [&str; 9] = ["png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp", "svg", "avif"];
    let options =
        rune::FileDialogOptions { title: "Insert an image".into(), ..Default::default() }.filter("Images", &PICTURES);
    tx.open_file(options, move |app: &mut App, answer: rune::FileDialogResult, tx| match answer {
        Ok(Some(path)) => insert_image_file(app, target, &path, tx),
        Ok(None) => {}
        Err(e) => app.toast(format!("No file chooser is available: {e}"), true),
    });
}

pub fn insert_image_file(app: &mut App, target: Option<Target>, path: &std::path::Path, tx: &mut Tx) {
    let Some(mime) = crate::images::mime_for(path) else {
        return app.toast("Choose a picture file (PNG, JPEG, GIF, WebP, BMP, SVG or AVIF)", true);
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => return app.toast(format!("{} could not be read: {e}", path.display()), true),
    };
    let alt = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let src = crate::images::data_url(mime, &bytes);
    insert_blocks(app, tx, target, vec![serde_json::json!({"type": "image", "attrs": {"src": src, "alt": alt}})]);
}

/// Insert > Formula…: `insertInlineMath({ latex })` at the start of the selection in a
/// body run or a table cell, with no space after; selected text is kept, still
/// selected, after the formula, as TipTap leaves it. One undo step.
pub fn insert_formula(app: &mut App, latex: &str, target: Option<Target>, tx: &mut Tx) {
    let latex = latex.trim();
    if latex.is_empty() {
        return;
    }
    let node = serde_json::json!({"type": "inlineMath", "attrs": {"latex": latex}});
    let (cell, flow_index) = match target {
        Some(Target::Cell(i, r, c)) => (Some((i, r, c)), None),
        Some(Target::Flow(i)) => (None, Some(i)),
        None => (None, None),
    };
    let Some(ed) = app.editor.as_mut() else { return };
    if ed.mode == Mode::Viewing || (cell.is_none() && flow_index.is_none()) {
        return;
    }
    if let Body::Editable { ydoc, .. } = &ed.body {
        ydoc.new_undo_step();
    }
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let selected_chars = target_edit(pieces, cell, flow_index).map_or(0, |edit| {
        let (a, b) = edit.range();
        edit.text[a.min(b)..a.max(b)].chars().count()
    });
    let (outcome, at) = {
        let mut txn = ydoc.doc().transact_mut();
        let place = |seg: &Segment, edit: &TextEdit| {
            let caret = edit.range().0.min(edit.range().1);
            let (line, bytes) = flow::line_at(&seg.lines, caret)?;
            let at = edit.text[bytes.start..caret].chars().count();
            let before: usize = seg.lines[..line].iter().map(|l| l.text().chars().count() + 1).sum();
            Some((line, at, before))
        };
        match (cell, flow_index) {
            (Some((i, r, c)), _) => {
                let Some(PieceView::Table { path, rows, .. }) = pieces.get(i) else { return };
                let Some(view) = rows.get(r).and_then(|row| row.get(c)) else { return };
                let Some(element) = cell_element(ydoc, &txn, path, r, c) else { return };
                let Some((line, at, before)) = place(&view.seg, &view.edit) else { return };
                (flow::insert_atom(&mut txn, &element, &view.seg, line, at..at, &node, false), before + at)
            }
            (None, Some(i)) => {
                let Some(PieceView::Flow { seg, edit, .. }) = pieces.get(i) else { return };
                let Some((line, at, before)) = place(seg, edit) else { return };
                let Some(holder) = ydoc.container(&txn, &seg.parent) else { return };
                (flow::insert_atom(&mut txn, &holder, seg, line, at..at, &node, false), before + at)
            }
            (None, None) => return,
        }
    };
    ydoc.new_undo_step();
    if outcome == Outcome::Unchanged {
        return app.toast("A formula cannot go inside a code block", true);
    }
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    let after = at + flow::atom_text(&node).map_or(0, |t| t.chars().count());
    let edit = match (cell, flow_index) {
        (Some((i, r, c)), _) => match pieces.get_mut(i) {
            Some(PieceView::Table { rows, .. }) => rows.get_mut(r).and_then(|row| row.get_mut(c)).map(|v| &mut v.edit),
            _ => None,
        },
        (None, Some(i)) => match pieces.get_mut(i) {
            Some(PieceView::Flow { edit, .. }) => Some(edit),
            _ => None,
        },
        (None, None) => None,
    };
    if let Some(edit) = edit {
        let byte = |n: usize| edit.text.char_indices().nth(n).map_or(edit.text.len(), |(b, _)| b);
        let (from, to) = (byte(after), byte(after + selected_chars));
        edit.set_selection(from, to);
        edit.focused = true;
    }
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

fn target_edit(pieces: &[PieceView], cell: Option<(usize, usize, usize)>, flow: Option<usize>) -> Option<&TextEdit> {
    match (cell, flow) {
        (Some((i, r, c)), _) => match pieces.get(i) {
            Some(PieceView::Table { rows, .. }) => rows.get(r).and_then(|row| row.get(c)).map(|v| &*v.edit),
            _ => None,
        },
        (None, Some(i)) => match pieces.get(i) {
            Some(PieceView::Flow { edit, .. }) => Some(&**edit),
            _ => None,
        },
        (None, None) => None,
    }
}

/// A block node at the caret on a list line, as TipTap's `insertTable` places one
/// there: the item's paragraph split at the caret, the node after its first half and its
/// second half after the node (an empty first half kept, as an item starts with a
/// paragraph), the item's nested list after them. One undo step; the caret goes into a
/// table's first cell.
fn insert_in_item(app: &mut App, tx: &mut Tx, index: usize, line: usize, chars: usize, nodes: Vec<Value>) {
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let Some(PieceView::Flow { seg, .. }) = pieces.get(index) else { return };
    let Some((node, lines)) = seg.top_of(line) else { return };
    let body = ydoc.to_prosemirror();
    let base: Vec<u32> = seg.parent.iter().copied().chain([node]).collect();
    let mut blocks = Vec::new();
    textblock_lines(base.iter().fold(&body, |n, &k| &n["content"][k as usize]), &mut Vec::new(), &mut blocks);
    let mut first = 0;
    let mut sub = None;
    for (path, count) in blocks {
        if line - lines.start < first + count {
            sub = Some(path);
            break;
        }
        first += count;
    }
    let Some(sub) = sub else { return };
    let paragraph: Vec<u32> = base.iter().copied().chain(sub).collect();
    let Some((&0, item_path)) = paragraph.split_last() else { return };
    let item = item_path.iter().fold(&body, |n, &k| &n["content"][k as usize]).clone();
    let kids = item["content"].as_array().cloned().unwrap_or_default();
    let Some(text) = kids.first() else { return };
    let (left, right) = split_inline(text["content"].as_array().map(Vec::as_slice).unwrap_or_default(), chars);
    let mut content = vec![with_content(text.clone(), left)];
    content.extend(nodes.iter().cloned());
    if !right.is_empty() {
        content.push(with_content(text.clone(), right));
    }
    content.extend(kids.into_iter().skip(1));
    let item = with_content(item, content);
    let Some((&at, holder_path)) = item_path.split_last() else { return };
    ydoc.new_undo_step();
    {
        use yrs::XmlFragment;
        let mut txn = ydoc.doc().transact_mut();
        let Some(holder) = ydoc.container(&txn, holder_path) else { return };
        holder.remove_range(&mut txn, at, 1);
        crate::doc::table::insert_node(&mut txn, &holder, at, &item);
        crate::doc::table::ensure_trailing_paragraph(&mut txn, ydoc.fragment());
    }
    ydoc.new_undo_step();
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    let table: Vec<u32> = item_path.iter().copied().chain([1]).collect();
    if let Some(i) = pieces.iter().position(|p| matches!(p, PieceView::Table { path, .. } if *path == table))
        && focus_cell(pieces, i, 0, 0)
    {
        ed.last_cell = Some((i, 0, 0));
    }
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

/// The textblocks of `node`, in order, each with its path from `node` and how many run
/// lines it shows (a code block one per line).
fn textblock_lines(node: &Value, path: &mut Vec<u32>, out: &mut Vec<(Vec<u32>, usize)>) {
    match node["type"].as_str() {
        Some("paragraph" | "heading") => out.push((path.clone(), 1)),
        Some("codeBlock") => {
            let text: String =
                node["content"].as_array().into_iter().flatten().filter_map(|t| t["text"].as_str()).collect();
            out.push((path.clone(), text.split('\n').count()));
        }
        _ => {
            for (k, child) in node["content"].as_array().into_iter().flatten().enumerate() {
                path.push(k as u32);
                textblock_lines(child, path, out);
                path.pop();
            }
        }
    }
}

/// The run and byte `chars` characters into the textblock at `path` from the body: the
/// run whose parent is the path's leading part and which holds the next node, then that
/// node's textblocks counted down to the one the path ends in.
pub(crate) fn run_point(pieces: &[PieceView], body: &Value, path: &[u32], chars: usize) -> Option<(usize, usize)> {
    (0..path.len()).find_map(|k| {
        let (i, seg, edit) = pieces.iter().enumerate().find_map(|(i, p)| match p {
            PieceView::Flow { seg, edit, .. } if seg.parent == path[..k] && seg.first_line_of(path[k]).is_some() => {
                Some((i, seg, edit))
            }
            _ => None,
        })?;
        let node = path[..=k].iter().fold(body, |n, &c| &n["content"][c as usize]);
        let mut blocks = Vec::new();
        textblock_lines(node, &mut Vec::new(), &mut blocks);
        let at = blocks.iter().position(|(p, _)| p.as_slice() == &path[k + 1..])?;
        let line = seg.first_line_of(path[k])? + blocks[..at].iter().map(|b| b.1).sum::<usize>();
        let start = flow::line_spans(&seg.lines)[line].start;
        Some((i, edit.text[start..].char_indices().nth(chars).map_or(edit.text.len(), |(b, _)| start + b)))
    })
}

/// The bar and gap drawn beside a run or block inside a quote, as Rune draws the bar
/// beside a quote's own lines.
const QUOTE_BAR: f32 = 3.0;
const QUOTE_GAP: f32 = 12.0;

/// The quotes and list items around a piece, outermost first.
fn frames(piece: &PieceView) -> &[flow::Frame] {
    match piece {
        PieceView::Flow { seg, .. } => &seg.frames,
        PieceView::Table { frames, .. } | PieceView::ReadOnly(_, _, frames) => frames,
    }
}

/// A piece's view with the quotes and list items it sits in, outermost first.
struct Framed {
    index: usize,
    part: Part,
    frames: Vec<flow::Frame>,
    container: Vec<u32>,
}

/// A piece or a group of them, the space above it as a block, and whether its first and
/// last lines are list lines.
struct Part {
    view: El,
    space_before: f32,
    starts_list: bool,
    ends_list: bool,
}

/// Stacks `parts` in `column` with the space between each two: on the page, the block's
/// own (a list item's where a list line meets a list item shown as blocks); in a quote,
/// a quote's paragraphs'; in a list item, none, as `li > p` has no margin.
fn stack(column: El, parts: Vec<Part>, inside: Option<&flow::Frame>) -> El {
    let mut column = column;
    let mut list_before = None;
    for part in parts {
        if let Some(before) = list_before {
            let space = match inside {
                None if before && part.starts_list => LIST_ITEM_SPACE,
                None => part.space_before,
                Some(flow::Frame::Quote) => QUOTE_PARAGRAPH_SPACE,
                Some(flow::Frame::Item { .. }) => 0.0,
            };
            if space > 0.0 {
                column = column.child(el().h(space).a11y_hidden());
            }
        }
        list_before = Some(part.ends_list);
        column = column.child(part.view);
    }
    column
}

/// The path from the body to the element holding a piece's nodes.
fn container(piece: &PieceView) -> Vec<u32> {
    match piece {
        PieceView::Flow { seg, .. } => seg.parent.clone(),
        PieceView::Table { path, .. } | PieceView::ReadOnly(_, path, _) => {
            path[..path.len().saturating_sub(1)].to_vec()
        }
    }
}

/// The path of the quote or list item a piece's frame at `depth` stands for: a quote
/// holds its blocks directly, an item sits in its list.
fn frame_path(f: &Framed, depth: usize) -> &[u32] {
    let len = f.frames[..=depth].iter().map(|fr| if *fr == flow::Frame::Quote { 1 } else { 2 }).sum::<usize>();
    &f.container[..len.min(f.container.len())]
}

/// Wraps neighbouring pieces in the same quote or list item in one frame, so a quote's
/// bar runs unbroken beside all its blocks and an item's marker is drawn once.
fn nest(t: &Theme, prose: rune::tok::TextStyle, items: Vec<Framed>, depth: usize) -> Vec<Part> {
    let mut out = Vec::new();
    let mut items = items.into_iter().peekable();
    while let Some(first) = items.next() {
        if first.frames.len() <= depth {
            out.push(first.part);
            continue;
        }
        let (frame, at, i) = (first.frames[depth].clone(), frame_path(&first, depth).to_vec(), first.index);
        let mut group = vec![first];
        while let Some(next) =
            items.next_if(|n| n.frames.len() > depth && n.frames[depth] == frame && frame_path(n, depth) == at)
        {
            group.push(next);
        }
        let inner = stack(col().grow(1.0).min_w(0.0), nest(t, prose, group, depth + 1), Some(&frame));
        let item = matches!(frame, flow::Frame::Item { .. });
        let view = match frame {
            flow::Frame::Quote => row()
                .key(format!("quoted-{i}-{depth}"))
                .w_full()
                .gap(QUOTE_GAP)
                .child(el().w(QUOTE_BAR).self_stretch().radius(QUOTE_BAR / 2.0).fill(t.border_strong).a11y_hidden())
                .child(inner),
            flow::Frame::Item { ordered, number } => row()
                .key(format!("item-{i}-{depth}"))
                .w_full()
                .child(
                    row()
                        .w(ITEM_INDENT)
                        .justify_end()
                        .pr(ITEM_GAP)
                        .child(
                            text(if ordered { format!("{number}.") } else { "•".to_string() })
                                .font(prose)
                                .color(t.text3),
                        )
                        .a11y_hidden(),
                )
                .child(inner),
        };
        out.push(Part { view, space_before: block_space(Kind::Paragraph), starts_list: item, ends_list: item });
    }
    out
}

/// The room a list item's marker takes beside the blocks of an item shown as more than a
/// line, as Rune leaves beside a list line's text.
const ITEM_INDENT: f32 = 24.0;
const ITEM_GAP: f32 = 7.0;

/// A block node at the caret, as TipTap's `insertContent` and `insertTable` place one:
/// a selection is deleted first; the node takes the place of an empty paragraph, goes
/// before or after a paragraph or heading the caret starts or ends, and splits one the
/// caret is inside; a body ending in it gets a trailing paragraph. One undo step. The
/// caret moves into a table's first cell, else to the line after the node. In a quote
/// the node goes among the quote's own paragraphs, as there; in a list or code block
/// native says it cannot place one.
fn insert_blocks(app: &mut App, tx: &mut Tx, target: Option<Target>, nodes: Vec<Value>) {
    use crate::doc::table;
    let index = match target {
        Some(Target::Flow(i)) => i,
        Some(Target::Cell(..)) => return app.toast("This block cannot go inside a table yet", true),
        None => return,
    };
    let Some(ed) = app.editor.as_mut() else { return };
    if ed.mode == Mode::Viewing {
        return;
    }
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    ydoc.new_undo_step();
    if let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(index)
        && edit.range().0 != edit.range().1
    {
        edit.insert("");
        after_edit(app, index, tx);
    }
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { pieces, .. } = &mut ed.body else { return };
    let Some(PieceView::Flow { seg, edit, .. }) = pieces.get(index) else { return };
    let caret = edit.range().1;
    let Some((line, bytes)) = flow::line_at(&seg.lines, caret) else { return };
    let (offset, len) = (caret - bytes.start, bytes.len());
    let kind = seg.lines.get(line).map(|l| l.kind);
    let (parent, top) = match (kind, seg.top_of(line)) {
        (Some(Kind::Quote), Some((quote, lines))) => {
            let mut parent = seg.parent.clone();
            parent.push(quote);
            (parent, Some(((line - lines.start) as u32, line..line + 1)))
        }
        (_, top) => (seg.parent.clone(), top),
    };
    if matches!(kind, Some(Kind::Bullet(_) | Kind::Numbered(_))) {
        let chars = edit.text[bytes.start..caret].chars().count();
        return insert_in_item(app, tx, index, line, chars, nodes);
    }
    let lone_block = matches!(kind, Some(Kind::Paragraph | Kind::Heading(_) | Kind::Quote))
        && top.as_ref().is_none_or(|(_, lines)| lines.len() == 1);
    if !lone_block {
        app.toast("Put the cursor in a paragraph or heading to insert this", true);
        return;
    }
    let (at, replace) = match top {
        None => (seg.start, false),
        Some((at, _)) if len == 0 => (at, true),
        Some((at, _)) if offset == 0 => (at, false),
        Some((at, _)) if offset == len => (at + 1, false),
        Some((at, _)) => {
            if let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(index) {
                edit.insert("\n");
                if kind == Some(Kind::Quote) {
                    edit.set_block(Block::Quote);
                }
            }
            after_edit(app, index, tx);
            (at + 1, false)
        }
    };
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    {
        use yrs::XmlFragment;
        let mut txn = ydoc.doc().transact_mut();
        let Some(holder) = ydoc.container(&txn, &parent) else { return };
        if replace {
            holder.remove_range(&mut txn, at, 1);
        }
        for (k, node) in nodes.iter().enumerate() {
            table::insert_node(&mut txn, &holder, at + k as u32, node);
        }
        table::ensure_trailing_paragraph(&mut txn, ydoc.fragment());
    }
    ydoc.new_undo_step();
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    let placed = pieces.iter().position(
        |p| matches!(p, PieceView::Table { path, .. } if path.split_last() == Some((&at, parent.as_slice()))),
    );
    if let Some(i) = placed
        && focus_cell(pieces, i, 0, 0)
    {
        ed.last_cell = Some((i, 0, 0));
    } else if let Some(PieceView::Flow { edit, .. }) = pieces.iter_mut().find(
        |p| matches!(p, PieceView::Flow { seg, .. } if seg.parent == parent && seg.start == at + nodes.len() as u32),
    ) {
        edit.set_caret(0);
        edit.focused = true;
    }
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

fn table_grid(t: &Theme, prose: rune::tok::TextStyle, i: usize, rows: &[Vec<CellView>], spell: bool) -> El {
    let style = rune::edit::RichStyle { link: t.link(), ..Default::default() };
    let mut grid = col().key(format!("piece-{i}")).role("table").label("Table").w_full().border(1.0, t.border_strong);
    for (r, cells) in rows.iter().enumerate() {
        let mut line = row().key(format!("table-{i}-row-{r}")).role("row").w_full();
        for (c, cell) in cells.iter().enumerate() {
            let field = rune::text_input(&cell.edit, prose)
                .line_layouts(line_layouts(&cell.seg))
                .key(format!("cell-{i}-{r}-{c}"))
                .label(if cell.header { "Table header cell" } else { "Table cell" })
                .spellcheck(spell)
                .w_full()
                .color(t.prose)
                .rich_style(style)
                .decorations(cell.spans.clone())
                .caret(t.text1, t.selection)
                .on_edit(move |app: &mut App| cell_edit(app, i, r, c))
                .on_input_change(move |app: &mut App, tx| {
                    if !rules::typed(app, Spot::Cell(i, r, c), tx) {
                        cell_after(app, i, r, c, tx);
                    }
                })
                .on_input_key(move |app: &mut App, ev, tx| cell_key(app, i, r, c, ev, tx))
                .on_submit(move |app: &mut App, tx| cell_return(app, i, r, c, tx));
            let mut slot = col()
                .role(if cell.header { "columnheader" } else { "cell" })
                .grow(cell.colspan.max(1) as f32)
                .min_w(0.0)
                .padding(6.0)
                .border(1.0, t.border)
                .child(rune::auto_grow(field, 1, 10_000));
            if cell.header {
                slot = slot.fill(t.hover);
            }
            line = line.child(slot);
        }
        grid = grid.child(line);
    }
    grid
}

/// `.document-prose h1`-`h4`'s letter-spacing, in points at the heading's size.
pub(crate) fn heading_tracking(level: u8) -> f32 {
    heading_size(level)
        * match level {
            1 => -0.02,
            2 => -0.014,
            3 => -0.008,
            _ => 0.0,
        }
}

/// `.document-prose > h1…h4`'s font sizes (1.5, 1.235, 1.06 and 1 em) of the 16-point prose.
pub(crate) fn heading_size(level: u8) -> f32 {
    ui::PROSE.size
        * match level {
            1 => 1.5,
            2 => 1.235,
            3 => 1.06,
            _ => 1.0,
        }
}

/// `.document-prose`'s vertical rhythm: `--prose-gap` (0.95 em) above a block that follows
/// another, a heading's own margin (1.1, 1.9, 1.55 and 1.35 em of its size), 0.3 em
/// between list items and 0.6 em between a quote's paragraphs.
const PROSE_GAP: f32 = 0.95;
const LIST_ITEM_SPACE: f32 = 0.3 * ui::PROSE.size;
const QUOTE_PARAGRAPH_SPACE: f32 = 0.6 * ui::PROSE.size;

/// The space above a block of `kind` that follows another block, in points.
fn block_space(kind: Kind) -> f32 {
    match kind {
        Kind::Heading(level) => {
            heading_size(level)
                * match level {
                    1 => 1.1,
                    2 => 1.9,
                    3 => 1.55,
                    _ => 1.35,
                }
        }
        // `pre` is set at 0.85 em, and its margin is in its own em.
        Kind::Code => PROSE_GAP * 0.85 * ui::PROSE.size,
        _ => PROSE_GAP * ui::PROSE.size,
    }
}

/// The space above each newline-delimited line of a run (a hard break's lines have none):
/// a block's own space where a node starts, a list item's within a list (none above a
/// nested list's first item), and a paragraph's within a quote. The run's first line has
/// none; the space above the run is the page's.
pub(crate) fn line_spaces(seg: &Segment) -> Vec<f32> {
    let mut out = Vec::new();
    for (k, line) in seg.lines.iter().enumerate() {
        let starts_node = seg.top_of(k).is_some_and(|(_, lines)| lines.start == k);
        let level = |kind: Kind| match kind {
            Kind::Bullet(l) | Kind::Numbered(l) => Some(l),
            _ => None,
        };
        let space = match (k.checked_sub(1).map(|p| seg.lines[p].kind), line.kind) {
            (None, _) => 0.0,
            (Some(_), kind) if starts_node => block_space(kind),
            (Some(before), Kind::Bullet(l) | Kind::Numbered(l)) if level(before).is_some_and(|b| b < l) => 0.0,
            (Some(_), Kind::Bullet(_) | Kind::Numbered(_)) => LIST_ITEM_SPACE,
            (Some(_), Kind::Quote) => QUOTE_PARAGRAPH_SPACE,
            _ => 0.0,
        };
        out.push(space);
        out.extend(std::iter::repeat_n(0.0, line.text().matches('\n').count()));
    }
    out
}

/// A CSS font size as the page draws it: `12pt` is 16 points on screen, `16px` is 16.
fn points_to_px(size: &str) -> Option<f32> {
    let size = size.trim();
    if let Some(pt) = size.strip_suffix("pt") {
        return pt.trim().parse::<f32>().ok().map(|n| n * 4.0 / 3.0);
    }
    size.strip_suffix("px").unwrap_or(size).trim().parse().ok()
}

/// How much smaller than its line a superscript or subscript is drawn, and how far it is
/// raised or lowered (as fractions of the size the run would have): Word's.
const SCRIPT_SCALE: f32 = 0.7;
const SUPERSCRIPT_RISE: f32 = 0.34;
const SUBSCRIPT_DROP: f32 = 0.14;

/// `Some(true)` for a superscript run, `Some(false)` for a subscript, `None` for neither.
fn script_of(run: &flow::Run) -> Option<bool> {
    if run.attrs.contains_key("superscript") {
        Some(true)
    } else {
        run.attrs.contains_key("subscript").then_some(false)
    }
}

/// The size a run is drawn at before a script shrinks it: its own `fontSize`, a heading's,
/// or the page's.
fn run_size(line: &flow::Line, run: &flow::Run) -> f32 {
    run.attrs.get("textStyle").and_then(|s| s.get("fontSize")).and_then(Value::as_str).and_then(points_to_px).unwrap_or(
        match line.kind {
            Kind::Heading(level) => heading_size(level),
            _ => ui::PROSE.size,
        },
    )
}

fn spans(seg: &Segment) -> Vec<Span> {
    let theme = Theme::night();
    let mut out = Vec::new();
    // Drawn after the headings' own sizes, which would otherwise win over a script's.
    let mut scripts = Vec::new();
    let mut at = 0usize;
    for (i, line) in seg.lines.iter().enumerate() {
        if i > 0 {
            at += 1;
        }
        let start = at;
        for run in &line.runs {
            let end = at + run.text.len();
            if let Some(h) = run.attrs.get("highlight") {
                let color = h.get("color").and_then(Value::as_str);
                let mut s = Span::new(at, end);
                s.bg = Some(color.and_then(crate::theme::css).unwrap_or(theme.highlight_bg));
                // A dark highlight takes white text, as Word's does.
                s.color = Some(match color {
                    Some(c) if palette::wants_light_ink(c) => rune::Color::WHITE,
                    _ => theme.highlight_ink,
                });
                s.bg_pad = crate::ui::MARK_PAD;
                out.push(s);
            }
            if script_of(run).is_some() {
                let mut s = Span::new(at, end);
                s.size = Some(run_size(line, run) * SCRIPT_SCALE);
                scripts.push(s);
            }
            if let Some(color) = run
                .attrs
                .get("textStyle")
                .and_then(|s| s.get("color"))
                .and_then(Value::as_str)
                .and_then(crate::theme::css)
            {
                let mut s = Span::new(at, end);
                s.color = Some(color);
                out.push(s);
            }
            if run.attrs.contains_key(flow::ATOM) {
                let mut s = Span::new(at, end);
                s.weight = Some(500.0);
                out.push(s);
            }
            if run.attrs.contains_key("suggestion") {
                let mut s = Span::new(at, end);
                s.bg = Some(rune::Color { a: 0.16, ..theme.publish });
                s.bg_pad = crate::ui::MARK_PAD;
                s.underline = Some(theme.publish);
                out.push(s);
            }
            if let Some(size) = run
                .attrs
                .get("textStyle")
                .and_then(|s| s.get("fontSize"))
                .and_then(Value::as_str)
                .and_then(points_to_px)
            {
                let mut s = Span::new(at, end);
                s.size = Some(size);
                out.push(s);
            }
            at = end;
        }
        if let Kind::Heading(level) = line.kind {
            let mut s = Span::new(start, at);
            s.size = Some(heading_size(level));
            s.weight = Some(700.0);
            out.push(s);
        }
    }
    out.extend(scripts);
    out
}

/// What the run spans cannot carry: each run's `fontFamily` in the face Rune draws
/// it with, and each heading's letter-spacing.
fn span_styles(seg: &Segment) -> Vec<rune::SpanStyle> {
    let mut out = Vec::new();
    let mut at = 0usize;
    for (i, line) in seg.lines.iter().enumerate() {
        if i > 0 {
            at += 1;
        }
        let start = at;
        for run in &line.runs {
            let end = at + run.text.len();
            let mut style = rune::SpanStyle::new(at, end);
            let mut set = false;
            if let Some(family) = run.attrs.get("textStyle").and_then(|s| s.get("fontFamily")).and_then(Value::as_str) {
                let family = crate::fonts::span_family(family);
                if !family.is_empty() {
                    style = style.family(family);
                    set = true;
                }
            }
            if let Some(up) = script_of(run) {
                let size = run_size(line, run);
                style = style.baseline_offset(if up { size * SUPERSCRIPT_RISE } else { -size * SUBSCRIPT_DROP });
                set = true;
            }
            if set && end > at {
                out.push(style);
            }
            at = end;
        }
        if let Kind::Heading(level) = line.kind
            && at > start
            && heading_tracking(level) != 0.0
        {
            out.push(rune::SpanStyle::new(start, at).letter_spacing(heading_tracking(level)));
        }
    }
    out
}

fn after_edit(app: &mut App, index: usize, tx: &mut Tx) {
    if selection::replaced(app, index, tx) {
        return;
    }
    let Some(ed) = app.editor.as_mut() else { return };
    ed.doc_selection = None;
    let Body::Editable { pieces, .. } = &mut ed.body else { return };
    if ed.mode == Mode::Viewing {
        if let Some(PieceView::Flow { seg, edit, .. }) = pieces.get_mut(index) {
            let focused = edit.focused;
            **edit = flow::to_edit(&seg.lines);
            edit.focused = focused;
        }
        return;
    }
    let mut inserted = match ed.mode {
        Mode::Suggesting => flow::AttrMap::from([("suggestion".to_string(), serde_json::json!({}))]),
        _ => flow::AttrMap::new(),
    };
    if let Some(style) = style_for_typing(ed, Spot::Flow(index)) {
        inserted.insert("textStyle".to_string(), style_value(style));
    }
    let plain = ed.plain_next.take();
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let Some(PieceView::Flow { seg, edit, .. }) = pieces.get(index) else { return };
    if let Some((spot, caret, key)) = plain
        && spot == Spot::Flow(index)
        && edit.range().0 > caret
    {
        inserted.insert(key.to_string(), Value::Null);
    }
    let outcome = {
        let mut txn = ydoc.doc().transact_mut();
        let Some(holder) = ydoc.container(&txn, &seg.parent) else { return };
        let outcome = flow::write_back(&mut txn, &holder, seg, edit, &inserted);
        if outcome != Outcome::Unchanged {
            // TipTap's trailing node: a body that ends in a list, quote or other block
            // gets an empty paragraph after it on every change.
            crate::doc::table::ensure_trailing_paragraph(&mut txn, ydoc.fragment());
        }
        outcome
    };
    if outcome == Outcome::Unchanged {
        return;
    }
    ed.ghost = None;
    ed.ghost_undo = None;
    ed.completion_wanted = true;
    let kept = pieces.get(index).and_then(|p| match p {
        PieceView::Flow { edit, .. } if edit.focused => Some(edit.range()),
        _ => None,
    });
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    if let (Some((a, b)), Some(PieceView::Flow { edit, .. })) = (kept, pieces.get_mut(index))
        && !edit.focused
    {
        let len = edit.text.len();
        edit.set_selection(a.min(len), b.min(len));
        edit.focused = true;
    }
    if let Some(PieceView::Flow { edit, seg, .. }) = pieces.get_mut(index) {
        let wanted: Vec<_> = seg.lines.iter().map(|l| l.visible()).collect();
        if flow::read_edit(edit) != wanted {
            eprintln!("quill-native: segment {index} re-read from the document after an edit it could not express");
            **edit = flow::to_edit(&seg.lines);
            edit.focused = true;
        }
    }
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
    sync_mention(app, index);
}

/// What `@` can point at from the open document.
pub fn mention_sources(app: &App) -> Vec<crate::mention::Item> {
    let Some(ed) = &app.editor else { return Vec::new() };
    let mut headings = Vec::new();
    if let Body::Editable { pieces, .. } = &ed.body {
        for piece in pieces {
            let PieceView::Flow { seg, .. } = piece else { continue };
            for line in &seg.lines {
                if let Kind::Heading(level) = line.kind {
                    headings.push((level, line.text()));
                }
            }
        }
    }
    crate::mention::sources(headings.into_iter(), &app.library.docs, &ed.id)
}

/// Opens, narrows or closes the picker from the text before the caret, as the
/// Suggestion plugin does on each change. An atom already in the line is not text.
fn sync_mention(app: &mut App, index: usize) {
    let sources = mention_sources(app);
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { pieces, .. } = &ed.body else { return };
    ed.mention = (|| {
        let Some(PieceView::Flow { seg, edit, .. }) = pieces.get(index) else { return None };
        let (caret, end) = edit.range();
        if ed.mode == Mode::Viewing || caret != end {
            return None;
        }
        let mut left = edit.text[..caret].chars().count();
        let line = seg.lines.iter().position(|l| {
            let n = l.text().chars().count();
            if left <= n {
                return true;
            }
            left -= n + 1;
            false
        })?;
        let shown: String = seg.lines[line]
            .runs
            .iter()
            .flat_map(|r| {
                let atom = r.attrs.contains_key(flow::ATOM);
                r.text.chars().map(move |c| if atom { '\u{fffc}' } else { c })
            })
            .take(left)
            .collect();
        if seg.lines[line].kind == Kind::Code {
            return None;
        }
        let (chars, query) = crate::mention::query(&shown, false)?;
        let items = crate::mention::filter(&sources, &query);
        (!items.is_empty()).then_some(MentionPick { index, line, chars, caret, items, active: 0 })
    })();
}

/// The picker for field `index`, while its caret has not moved.
fn live_mention(ed: &mut Editor, index: usize) -> Option<&mut MentionPick> {
    let Body::Editable { pieces, .. } = &ed.body else { return None };
    let Some(PieceView::Flow { edit, .. }) = pieces.get(index) else { return None };
    let range = edit.range();
    ed.mention.as_mut().filter(|m| m.index == index && range == (m.caret, m.caret))
}

/// The mention picker's `command`: the `@query` becomes a `mention` node and a space.
pub fn pick_mention(app: &mut App, choice: usize, tx: &mut Tx) {
    let Some(ed) = app.editor.as_mut() else { return };
    let Some(m) = ed.mention.take() else { return };
    let Some(item) = m.items.get(choice) else { return };
    let node = item.node();
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let Some(PieceView::Flow { seg, .. }) = pieces.get(m.index) else { return };
    let line_start: usize = seg.lines[..m.line].iter().map(|l| l.text().chars().count() + 1).sum();
    let after = line_start + m.chars.start + flow::atom_text(&node).map_or(0, |t| t.chars().count()) + 1;
    let outcome = {
        let mut txn = ydoc.doc().transact_mut();
        let Some(holder) = ydoc.container(&txn, &seg.parent) else { return };
        flow::insert_atom(&mut txn, &holder, seg, m.line, m.chars.clone(), &node, true)
    };
    if outcome == Outcome::Unchanged {
        return;
    }
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    if let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(m.index) {
        let byte = edit.text.char_indices().nth(after).map_or(edit.text.len(), |(b, _)| b);
        edit.set_caret(byte);
        edit.focused = true;
    }
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

impl Editor {
    #[cfg(test)]
    pub fn is_busy(&self) -> bool {
        self.dirty || self.saving || !self.unsaved.is_empty()
    }

    fn mark_dirty(&mut self, tx: &mut Tx) {
        self.dirty = true;
        self.dirty_since = None;
        tx.wake_after(crate::app::debounce());
    }

    /// The run the toolbar's formatting is for: the table cell with the caret, else the body run
    /// with it, else the one last used when focus is on the toolbar.
    pub fn focused_run(&self) -> Option<(&TextEdit, &Segment)> {
        let Body::Editable { pieces, .. } = &self.body else { return None };
        match self.focused_cell() {
            Some((i, r, c)) => match pieces.get(i) {
                Some(PieceView::Table { rows, .. }) => rows.get(r)?.get(c).map(|v| (&*v.edit, &v.seg)),
                _ => None,
            },
            None => pieces
                .iter()
                .find_map(|p| match p {
                    PieceView::Flow { edit, seg, .. } if edit.focused => Some((&**edit, seg)),
                    _ => None,
                })
                .or_else(|| match self.last_flow.and_then(|i| pieces.get(i)) {
                    Some(PieceView::Flow { edit, seg, .. }) => Some((&**edit, seg)),
                    _ => None,
                }),
        }
    }

    /// The table cell the toolbar's table actions apply to: the one with the caret,
    /// else the one last used when no text field has the caret (focus on the toolbar).
    pub fn focused_cell(&self) -> Option<(usize, usize, usize)> {
        let Body::Editable { pieces, .. } = &self.body else { return None };
        let mut flow_focused = false;
        for (i, piece) in pieces.iter().enumerate() {
            match piece {
                PieceView::Flow { edit, .. } => flow_focused |= edit.focused,
                PieceView::Table { rows, .. } => {
                    for (r, row) in rows.iter().enumerate() {
                        if let Some(c) = row.iter().position(|cell| cell.edit.focused) {
                            return Some((i, r, c));
                        }
                    }
                }
                PieceView::ReadOnly(..) => {}
            }
        }
        if flow_focused {
            return None;
        }
        self.last_cell.filter(|&(i, _, _)| matches!(pieces.get(i), Some(PieceView::Table { .. })))
    }

    /// `readTableSize`: rows and columns of the table with the caret, `None` outside
    /// one or for a table with merged cells (its size is not offered for change).
    pub fn table_size(&self) -> Option<(usize, usize)> {
        let (i, _, _) = self.focused_cell()?;
        let Body::Editable { ydoc, pieces } = &self.body else { return None };
        let Some(PieceView::Table { path, .. }) = pieces.get(i) else { return None };
        let txn = ydoc.doc().transact();
        let table = ydoc.element(&txn, path)?;
        crate::doc::table::grid(&txn, &table).map(|g| (g.len(), g[0].len()))
    }

    fn focused_flow(&mut self) -> Option<usize> {
        if self.mode == Mode::Viewing {
            return None;
        }
        let Body::Editable { pieces, .. } = &self.body else { return None };
        pieces
            .iter()
            .position(|p| matches!(p, PieceView::Flow { edit, .. } if edit.focused))
            .or(self.last_flow.filter(|&i| matches!(pieces.get(i), Some(PieceView::Flow { .. }))))
    }
}

fn with_focused(app: &mut App, tx: &mut Tx, f: impl FnOnce(&mut TextEdit)) {
    if let Some((i, r, c)) = app.editor.as_ref().and_then(Editor::focused_cell) {
        if let Some(cell) = cell_mut(app, i, r, c) {
            f(&mut cell.edit);
        }
        // The web's toolbar keeps the editor focused; a press here hands focus back.
        tx.focus(format!("cell-{i}-{r}-{c}"), false);
        return cell_after(app, i, r, c, tx);
    }
    let Some(index) = app.editor.as_mut().and_then(Editor::focused_flow) else { return };
    if let Some(Editor { body: Body::Editable { pieces, .. }, .. }) = app.editor.as_mut()
        && let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(index)
    {
        f(edit);
    }
    tx.focus(format!("seg-{index}"), false);
    after_edit(app, index, tx);
}

/// `HIGHLIGHT_TAGS` in ChatPanel.jsx.
pub const HIGHLIGHTS: [(&str, &str); 4] =
    [("#fde68a", "Idea"), ("#bfdbfe", "To research"), ("#e9d5ff", "Quote"), ("#fecaca", "Cut later")];

/// The selection as character ranges of each line it touches.
fn selection_ranges(seg: &Segment, edit: &TextEdit) -> Vec<(usize, std::ops::Range<usize>)> {
    let (a, b) = edit.range();
    let (s, e) = (a.min(b), a.max(b));
    flow::line_spans(&seg.lines)
        .into_iter()
        .enumerate()
        .filter_map(|(i, span)| {
            let (from, to) = (s.max(span.start), e.min(span.end));
            (from < to).then(|| {
                let start = edit.text[span.start..from].chars().count();
                (i, start..start + edit.text[from..to].chars().count())
            })
        })
        .collect()
}

/// `toggleHighlight({ color })`: removes it where the whole selection has that colour,
/// sets it otherwise.
pub fn toggle_highlight(app: &mut App, tx: &mut Tx, color: &str) {
    format(app, tx, Op::Highlight(color.to_string()));
}

/// A toolbar change to the run with the caret: a body run or a table cell's.
enum Op {
    Highlight(String),
    /// `setHighlight({ color })`, or `unsetHighlight` for `None`: the selection takes the
    /// colour whatever it had.
    SetHighlight(Option<String>),
    /// The highlight `==text==` makes: TipTap's Highlight with no colour.
    PlainHighlight,
    /// `setTextAlign` to one value, as the Format menu's items set it.
    AlignTo(&'static str),
    /// `toggleSuperscript` or `toggleSubscript`, which exclude each other.
    Script(&'static str),
    /// Change Case on the selection, or the word at the caret.
    Case(Case),
    /// LineHeight's `lineHeight` on the touched paragraphs, or off for `None`.
    LineHeight(Option<&'static str>),
    /// The format painter's marks, in place of the selection's own.
    Paint(flow::AttrMap),
    /// `unsetAllMarks`' half the field does not hold: the marks it does not show, bar the
    /// comment and suggestion marks, which are not formatting.
    ClearHidden,
    TextStyle(&'static str, Value),
    Heading(Option<u8>),
}

fn apply_op(
    txn: &mut yrs::TransactionMut,
    container: &impl yrs::XmlFragment,
    seg: &Segment,
    edit: &TextEdit,
    op: &Op,
) -> Outcome {
    match op {
        Op::Highlight(color) => {
            let ranges = selection_ranges(seg, edit);
            let value = serde_json::json!({ "color": color });
            let on = flow::has_hidden(seg, &ranges, "highlight", &value);
            flow::format_hidden(txn, container, seg, &ranges, "highlight", (!on).then_some(&value))
        }
        Op::PlainHighlight => flow::format_hidden(
            txn,
            container,
            seg,
            &selection_ranges(seg, edit),
            "highlight",
            Some(&serde_json::json!({})),
        ),
        Op::SetHighlight(color) => {
            let value = color.as_ref().map(|c| serde_json::json!({ "color": c }));
            flow::format_hidden(txn, container, seg, &selection_ranges(seg, edit), "highlight", value.as_ref())
        }
        Op::Script(key) => {
            let ranges = selection_ranges(seg, edit);
            let value = serde_json::json!({});
            let on = flow::has_hidden(seg, &ranges, key, &value);
            let other = if *key == "superscript" { "subscript" } else { "superscript" };
            let mut outcome = Outcome::Unchanged;
            let has_other = ranges.iter().any(|(line, _)| {
                seg.lines.get(*line).is_some_and(|l| l.runs.iter().any(|run| run.attrs.contains_key(other)))
            });
            if !on && has_other {
                outcome = flow::format_hidden(txn, container, seg, &ranges, other, None);
            }
            match flow::format_hidden(txn, container, seg, &ranges, key, (!on).then_some(&value)) {
                Outcome::Unchanged => outcome,
                changed => changed,
            }
        }
        Op::Case(case) => {
            flow::map_chars(txn, container, seg, &case_ranges(seg, edit), |text| case::convert(text, *case))
        }
        Op::LineHeight(value) => {
            let lines = touched_lines(seg, edit);
            flow::set_node_attr(txn, container, seg, &lines, "lineHeight", &value.map_or(Value::Null, Value::from))
        }
        Op::Paint(marks) => {
            let ranges = selection_ranges(seg, edit);
            let mut outcome = Outcome::Unchanged;
            for key in HIDDEN_PAINTED {
                if flow::format_hidden(txn, container, seg, &ranges, key, marks.get(key)) != Outcome::Unchanged {
                    outcome = Outcome::Patched;
                }
            }
            outcome
        }
        Op::AlignTo(value) => {
            let lines = touched_lines(seg, edit);
            flow::set_node_attr(txn, container, seg, &lines, "textAlign", &Value::from(*value))
        }
        Op::ClearHidden => {
            let ranges = selection_ranges(seg, edit);
            let mut outcome = Outcome::Unchanged;
            for key in HIDDEN_PAINTED {
                if flow::format_hidden(txn, container, seg, &ranges, key, None) != Outcome::Unchanged {
                    outcome = Outcome::Patched;
                }
            }
            outcome
        }
        Op::TextStyle(field, value) => {
            flow::set_text_style(txn, container, seg, &selection_ranges(seg, edit), field, value)
        }
        Op::Heading(level) => {
            let caret = edit.range().0;
            let Some((line, _)) = flow::line_at(&seg.lines, caret) else {
                return Outcome::Unchanged;
            };
            if !matches!(seg.lines[line].kind, Kind::Paragraph | Kind::Heading(_)) {
                return Outcome::Unchanged;
            }
            flow::set_kind(txn, container, seg, line, level.map_or(Kind::Paragraph, Kind::Heading))
        }
    }
}

/// The marks the editor keeps aside from the field, which Clear Formatting and the format
/// painter write: TipTap's text style, highlight, superscript and subscript.
const HIDDEN_PAINTED: [&str; 4] = ["textStyle", "highlight", "superscript", "subscript"];

/// Runs `op` on the table cell with the caret, else the body run, as one Yjs change.
fn format(app: &mut App, tx: &mut Tx, op: Op) {
    let cell = app.editor.as_ref().and_then(Editor::focused_cell);
    let flow_index = if cell.is_none() { app.editor.as_mut().and_then(Editor::focused_flow) } else { None };
    let spot = match (cell, flow_index) {
        (Some((i, r, c)), _) => Some(Spot::Cell(i, r, c)),
        (None, Some(i)) => Some(Spot::Flow(i)),
        _ => None,
    };
    if let Op::TextStyle(field, value) = &op
        && spot.is_some_and(|spot| stash_style(app, spot, field, value))
    {
        return;
    }
    // A change of case rewrites the run's text, so its editor is made anew: the selection
    // is put back on it.
    let kept = match (&op, spot, app.editor.as_ref().map(|e| &e.body)) {
        (Op::Case(_), Some(spot), Some(Body::Editable { pieces, .. })) => {
            spot_run(pieces, spot).map(|(_, edit)| (spot, edit.range(), edit.text.len()))
        }
        _ => None,
    };
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let outcome = {
        let mut txn = ydoc.doc().transact_mut();
        match (cell, flow_index) {
            (Some((i, r, c)), _) => {
                let Some(PieceView::Table { path, rows, .. }) = pieces.get(i) else { return };
                let Some(view) = rows.get(r).and_then(|row| row.get(c)) else { return };
                let Some(element) = cell_element(ydoc, &txn, path, r, c) else { return };
                apply_op(&mut txn, &element, &view.seg, &view.edit, &op)
            }
            (None, Some(i)) => {
                let Some(PieceView::Flow { seg, edit, .. }) = pieces.get(i) else { return };
                let Some(holder) = ydoc.container(&txn, &seg.parent) else { return };
                apply_op(&mut txn, &holder, seg, edit, &op)
            }
            (None, None) => return,
        }
    };
    if outcome != Outcome::Unchanged {
        let old = std::mem::take(pieces);
        *pieces = project(ydoc, old);
        if let Some((spot, (a, b), len)) = kept
            && let Some((_, edit, _)) = spot_run_mut(pieces, spot)
            && edit.text.len() == len
        {
            edit.set_selection(a, b);
        }
        ed.mark_dirty(tx);
    }
}

/// `setFontFamily` / `setFontSize` with an empty selection: TipTap stores the mark
/// for what is typed next rather than changing the document. Merged into the
/// caret's own `textStyle`, and into a style already stored at the same caret.
fn stash_style(app: &mut App, spot: Spot, field: &str, value: &Value) -> bool {
    let Some(ed) = app.editor.as_mut() else { return false };
    let Body::Editable { pieces, .. } = &ed.body else { return false };
    let Some((seg, edit)) = spot_run(pieces, spot) else { return false };
    let (caret, end) = edit.range();
    if caret != end {
        return false;
    }
    let mut style = match ed.pending_style.take() {
        Some(p) if p.spot == spot && p.caret == caret => p.style,
        _ => caret_style(seg, edit),
    };
    if value.is_null() {
        style.remove(field);
    } else {
        style.insert(field.to_string(), value.clone());
    }
    ed.pending_style = Some(PendingStyle { spot, caret, style });
    true
}

/// Where a stored style waits: a body run or a table cell's run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Spot {
    Flow(usize),
    Cell(usize, usize, usize),
}

/// The run at `spot`, its field, and the path from the body to the element holding the
/// run's nodes (the run's parent, or the cell).
fn spot_run_mut(pieces: &mut [PieceView], spot: Spot) -> Option<(&Segment, &mut TextEdit, Vec<u32>)> {
    match spot {
        Spot::Flow(i) => match pieces.get_mut(i)? {
            PieceView::Flow { seg, edit, .. } => Some((&*seg, &mut **edit, seg.parent.clone())),
            _ => None,
        },
        Spot::Cell(i, r, c) => match pieces.get_mut(i)? {
            PieceView::Table { path, rows, .. } => {
                let container = path.iter().copied().chain([r as u32, c as u32]).collect();
                let cell = rows.get_mut(r)?.get_mut(c)?;
                Some((&cell.seg, &mut *cell.edit, container))
            }
            _ => None,
        },
    }
}

fn spot_run(pieces: &[PieceView], spot: Spot) -> Option<(&Segment, &TextEdit)> {
    match spot {
        Spot::Flow(i) => match pieces.get(i)? {
            PieceView::Flow { seg, edit, .. } => Some((seg, edit)),
            _ => None,
        },
        Spot::Cell(i, r, c) => match pieces.get(i)? {
            PieceView::Table { rows, .. } => rows.get(r)?.get(c).map(|v| (&v.seg, &*v.edit)),
            _ => None,
        },
    }
}

/// A stored style as the `textStyle` mark the typed text takes: none when it has no field left
/// (a colour set to Automatic with nothing else stored).
fn style_value(style: serde_json::Map<String, Value>) -> Value {
    if style.is_empty() { Value::Null } else { Value::Object(style) }
}

/// The stored style for the text an edit typed at `spot`, read before the run is
/// written back; `None` when nothing is stored there or the typing was elsewhere.
fn style_for_typing(ed: &mut Editor, spot: Spot) -> Option<serde_json::Map<String, Value>> {
    ed.pending_style.as_ref()?;
    let Body::Editable { pieces, .. } = &ed.body else { return None };
    let (seg, edit) = spot_run(pieces, spot)?;
    let (before, after) = (flow::to_edit(&seg.lines).text.clone(), edit.text.clone());
    typed_style(ed, spot, &before, &after)
}

/// The stored style, when this edit typed at its caret: the bytes before the
/// change are the caret's.
fn typed_style(ed: &mut Editor, spot: Spot, before: &str, after: &str) -> Option<serde_json::Map<String, Value>> {
    let pending = ed.pending_style.take()?;
    let same: usize = before.chars().zip(after.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    (pending.spot == spot && same == pending.caret && after.len() > before.len()).then_some(pending.style)
}

/// The lines the selection touches, or the caret's line.
fn touched_lines(seg: &Segment, edit: &TextEdit) -> Vec<usize> {
    let (a, b) = edit.range();
    let (s, e) = (a.min(b), a.max(b));
    flow::line_spans(&seg.lines)
        .into_iter()
        .enumerate()
        .filter(|(_, span)| span.start <= e && s <= span.end)
        .map(|(i, _)| i)
        .collect()
}

fn alignment_of(seg: &flow::Segment, line: usize) -> &str {
    seg.lines.get(line).and_then(|l| l.node_attrs.get("textAlign")).and_then(Value::as_str).unwrap_or("left")
}

/// `READING_FONTS` in ChatPanel.jsx.
const READING_FONTS: [&str; 22] = [
    "Funnel Display",
    "Arial",
    "Arial Black",
    "Calibri",
    "Calibri Light",
    "Cambria",
    "Comic Sans MS",
    "Consolas",
    "Courier New",
    "Franklin Gothic",
    "Garamond",
    "Georgia",
    "Impact",
    "Lucida Sans",
    "Palatino Linotype",
    "Segoe UI",
    "Tahoma",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
    "Inter",
    "DM Mono",
];
/// `READING_SIZES`, in points.
const READING_SIZES: [&str; 16] =
    ["8", "9", "10", "11", "12", "14", "16", "18", "20", "22", "24", "28", "32", "36", "48", "72"];

/// The `textStyle` of the character before the caret (the one typing continues).
fn caret_style(seg: &flow::Segment, edit: &TextEdit) -> serde_json::Map<String, Value> {
    let caret = edit.range().0;
    let Some((line, bytes)) = flow::line_at(&seg.lines, caret) else {
        return Default::default();
    };
    let at = edit.text[bytes.start..caret].chars().count().saturating_sub(1);
    let mut seen = 0;
    for run in seg.lines.get(line).map(|l| l.runs.as_slice()).unwrap_or_default() {
        let n = run.text.chars().count();
        if at < seen + n {
            return run.attrs.get("textStyle").and_then(Value::as_object).cloned().unwrap_or_default();
        }
        seen += n;
    }
    Default::default()
}

/// `currentFont` and `currentSize` in ChatPanel.jsx: the caret's, else Arial at 12pt.
fn current_font(style: &serde_json::Map<String, Value>) -> (String, String) {
    let family = style.get("fontFamily").and_then(Value::as_str).unwrap_or("Arial");
    let family = family.replace(['"', '\''], "").split(',').next().unwrap_or_default().trim().to_string();
    let size = style.get("fontSize").and_then(Value::as_str).unwrap_or("12pt");
    let size = size.trim().trim_end_matches("px").trim_end_matches("pt").trim().to_string();
    (family, size)
}

/// `setFontFamily` / `setFontSize` on the selection of the last focused flow.
fn apply_font(app: &mut App, tx: &mut Tx, field: &'static str, value: String) {
    if let Some(ed) = app.editor.as_mut() {
        ed.font_menu = None;
    }
    format(app, tx, Op::TextStyle(field, Value::from(value)));
}

fn font_select(
    ed: &Editor,
    dark: bool,
    which: &'static str,
    options: &[&str],
    current: &str,
    width: f32,
    layer: &mut Vec<El>,
) -> El {
    let mut list: Vec<String> = options.iter().map(|o| o.to_string()).collect();
    if !current.is_empty() && !list.iter().any(|o| o == current) {
        list.insert(0, current.to_string());
    }
    let field = if which == "family" { "fontFamily" } else { "fontSize" };
    rune_kit::Select::new(format!("fmt-font-{which}"), &list)
        .current(Some(current))
        .label(if which == "family" { "Font" } else { "Font size" })
        .width(width)
        .open(ed.font_menu == Some(which))
        .on_toggle(move |app: &mut App| {
            if let Some(ed) = app.editor.as_mut() {
                ed.font_menu = if ed.font_menu == Some(which) { None } else { Some(which) };
            }
        })
        .on_close(|app: &mut App| {
            if let Some(ed) = app.editor.as_mut() {
                ed.font_menu = None;
            }
        })
        .on_choose(move |app: &mut App, v: &str, tx: &mut Tx| {
            let value = if field == "fontSize" { format!("{v}pt") } else { v.to_string() };
            apply_font(app, tx, field, value)
        })
        .build(&rune_kit::Kit::neutral(dark), layer)
}

/// `setColor(value)` from the colour field, on the selection of the last focused flow.
pub fn apply_colour(app: &mut App, tx: &mut Tx) {
    let Some(colour) = app.editor.as_ref().and_then(|e| palette::parse_hex(&e.colour.text)) else {
        return app.toast("Write the colour as a hex value, such as #1a1a1a", true);
    };
    set_colour(app, tx, Some(&colour));
}

/// Hands the keyboard back to the run a toolbar press was for, as the web's toolbar keeps
/// the editor focused.
fn refocus(app: &mut App, tx: &mut Tx) {
    let Some(ed) = app.editor.as_mut() else { return };
    if let Some((i, r, c)) = ed.focused_cell() {
        tx.focus(format!("cell-{i}-{r}-{c}"), false);
    } else if let Some(i) = ed.focused_flow() {
        tx.focus(format!("seg-{i}"), false);
    }
}

/// Opens a toolbar picker under its button, or closes it when it is the open one.
pub fn toggle_picker(app: &mut App, which: Picker) {
    if let Some(ed) = app.editor.as_mut() {
        ed.picker = if ed.picker == Some(which) { None } else { Some(which) };
        ed.font_menu = None;
    }
}

pub fn close_picker(app: &mut App) {
    if let Some(ed) = app.editor.as_mut() {
        ed.picker = None;
    }
}

/// Font Color: the selection's text colour, remembered as the button's next one and in the
/// recent row. `None` is Automatic, the colour the page's own text has.
pub fn set_colour(app: &mut App, tx: &mut Tx, colour: Option<&str>) {
    if let Some(colour) = colour {
        palette::remember(&mut app.inks.recent_text, colour);
        app.inks.text = colour.to_string();
    }
    close_picker(app);
    format(app, tx, Op::TextStyle("color", colour.map_or(Value::Null, Value::from)));
    refocus(app, tx);
}

/// Text Highlight Color: the selection takes `colour`, or loses its highlight for `None`.
pub fn set_highlight(app: &mut App, tx: &mut Tx, colour: Option<&str>) {
    if let Some(colour) = colour {
        palette::remember(&mut app.inks.recent_highlight, colour);
        app.inks.highlight = colour.to_string();
    }
    close_picker(app);
    format(app, tx, Op::SetHighlight(colour.map(str::to_string)));
    refocus(app, tx);
}

/// Superscript or Subscript (`"superscript"` or `"subscript"`) on the selection, as its button
/// and Ctrl/Cmd+. and Ctrl/Cmd+= toggle it.
pub fn script(app: &mut App, tx: &mut Tx, key: &'static str) {
    format(app, tx, Op::Script(key));
    refocus(app, tx);
}

/// Change Case on the selection, or the word at the caret.
pub fn change_case(app: &mut App, tx: &mut Tx, case: Case) {
    close_picker(app);
    format(app, tx, Op::Case(case));
    refocus(app, tx);
}

/// LineHeight's `lineHeight` on the touched paragraphs and headings, `None` for the default.
pub fn set_line_height(app: &mut App, tx: &mut Tx, value: Option<&'static str>) {
    close_picker(app);
    format(app, tx, Op::LineHeight(value));
    refocus(app, tx);
}

/// Increase or decrease indent: a list item moves a level in or out, as Tab and Shift+Tab
/// move it. Paragraphs have no indent in the web's schema, so they stay as they are.
pub fn indent(app: &mut App, tx: &mut Tx, out: bool) {
    let Some(index) = app.editor.as_mut().and_then(Editor::focused_flow) else { return };
    let ev = KeyEvent { key: Key::Tab, mods: rune::Mods { shift: out, ..Default::default() } };
    // The item may now be in another run, which the change leaves with the caret.
    if edges::key(app, index, &ev, tx)
        && let Some(ed) = app.editor.as_mut()
        && let Some(now) = ed.focused_flow()
    {
        ed.last_flow = Some(now);
        tx.focus(format!("seg-{now}"), false);
    }
}

/// The characters Change Case works on: the selection, or the word at the caret.
fn case_ranges(seg: &Segment, edit: &TextEdit) -> Vec<(usize, std::ops::Range<usize>)> {
    let ranges = selection_ranges(seg, edit);
    if !ranges.is_empty() {
        return ranges;
    }
    let caret = edit.range().0;
    let Some((line, bytes)) = flow::line_at(&seg.lines, caret) else { return Vec::new() };
    let chars: Vec<char> = edit.text[bytes.clone()].chars().collect();
    let at = edit.text[bytes.start..caret].chars().count();
    let in_word = |c: char| c.is_alphanumeric() || c == '\'' || c == '\u{2019}';
    let start = (0..at).rev().take_while(|&i| in_word(chars[i])).last().unwrap_or(at);
    let end = (at..chars.len()).take_while(|&i| in_word(chars[i])).last().map_or(at, |i| i + 1);
    if start < end { vec![(line, start..end)] } else { Vec::new() }
}

/// The marks the format painter picks up from the selection's first character, or the one
/// before the caret.
fn painted_marks(seg: &Segment, edit: &TextEdit) -> flow::AttrMap {
    let (a, b) = edit.range();
    let at = a.min(b);
    let Some((line, bytes)) = flow::line_at(&seg.lines, at) else { return flow::AttrMap::new() };
    let chars = edit.text[bytes.start..at].chars().count() + usize::from(a != b);
    let mut marks = flow::attrs_before(seg, line, chars);
    marks.retain(|key, _| PAINTED_VISIBLE.contains(&key.as_str()) || HIDDEN_PAINTED.contains(&key.as_str()));
    marks
}

/// The marks the field shows that the format painter copies (a link stays with its text).
const PAINTED_VISIBLE: [&str; 5] = ["bold", "italic", "underline", "strike", "code"];

/// Format painter: the first press picks up the marks at the caret, and the next selection
/// takes them (on release of the mouse, or on a second press with a selection). A second
/// press with nothing selected puts the painter down.
pub fn paint_format(app: &mut App, tx: &mut Tx) {
    let Some(ed) = app.editor.as_mut() else { return };
    let selecting = ed.focused_run().is_some_and(|(edit, _)| edit.range().0 != edit.range().1);
    if ed.painter.is_none() {
        ed.painter = ed.focused_run().map(|(edit, seg)| painted_marks(seg, edit));
    } else if selecting {
        apply_painter(app, tx);
    } else {
        ed.painter = None;
    }
}

/// The mouse came up in a body run: a selection made with the painter armed takes its marks.
fn painter_release(app: &mut App, tx: &mut Tx) {
    let ready = app.editor.as_ref().is_some_and(|ed| {
        ed.painter.is_some() && ed.focused_run().is_some_and(|(edit, _)| edit.range().0 != edit.range().1)
    });
    if ready {
        apply_painter(app, tx);
    }
}

fn apply_painter(app: &mut App, tx: &mut Tx) {
    let Some(marks) = app.editor.as_mut().and_then(|ed| ed.painter.take()) else { return };
    with_focused(app, tx, |e| {
        for (key, mark) in [
            ("bold", Mark::Bold),
            ("italic", Mark::Italic),
            ("underline", Mark::Underline),
            ("strike", Mark::Strike),
            ("code", Mark::Code),
        ] {
            if marks.contains_key(key) {
                e.set_mark(mark);
            } else {
                e.remove_mark(&mark);
            }
        }
    });
    format(app, tx, Op::Paint(marks));
}

/// Word's and Google Docs' formatting keys, in a body run or a table cell. Ctrl/Cmd+B, I and U
/// are the field's own, and Ctrl/Cmd+, stays Settings, so subscript is Ctrl/Cmd+= (Word's).
fn format_key(app: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Key::Command(c) = &ev.key else { return false };
    if !ev.mods.cmd || ev.mods.alt {
        return false;
    }
    match (*c, ev.mods.shift) {
        ('x', true) => apply_mark(app, tx, Mark::Strike),
        ('.', false) | ('+' | '=', true) => script(app, tx, "superscript"),
        ('=', false) => script(app, tx, "subscript"),
        ('l', true) => align_to(app, tx, "left"),
        ('e', true) => align_to(app, tx, "center"),
        ('r', true) => align_to(app, tx, "right"),
        ('j', true) => align_to(app, tx, "justify"),
        ('c', true) => paint_format(app, tx),
        _ => return false,
    }
    true
}

/// `acceptSuggestions` (the marks go, the text stays) or `rejectSuggestions` (the
/// suggested text goes), across the whole body.
pub fn settle_suggestions(app: &mut App, tx: &mut Tx, accept: bool) {
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let mut changed = false;
    {
        let mut txn = ydoc.doc().transact_mut();
        for piece in pieces.iter() {
            let PieceView::Flow { seg, .. } = piece else { continue };
            let Some(holder) = ydoc.container(&txn, &seg.parent) else { continue };
            let outcome = if accept {
                flow::format_hidden(&mut txn, &holder, seg, &flow::whole(seg), "suggestion", None)
            } else {
                flow::delete_marked(&mut txn, &holder, seg, "suggestion")
            };
            changed |= outcome != Outcome::Unchanged;
        }
    }
    if changed {
        let old = std::mem::take(pieces);
        *pieces = project(ydoc, old);
        ed.words = count_words(ydoc);
        ed.mark_dirty(tx);
    }
}

fn set_heading(app: &mut App, tx: &mut Tx, level: Option<u8>) {
    format(app, tx, Op::Heading(level));
}

fn seg_edit(app: &mut App, index: usize) -> &mut TextEdit {
    let live = matches!(&app.editor, Some(Editor { body: Body::Editable { pieces, .. }, .. }) if matches!(pieces.get(index), Some(PieceView::Flow { .. })));
    if !live {
        return &mut app.scratch;
    }
    if let Some(ed) = app.editor.as_mut()
        && let Body::Editable { pieces, .. } = &ed.body
        && matches!(pieces.get(index), Some(PieceView::Flow { edit, .. }) if edit.focused)
    {
        ed.last_flow = Some(index);
        ed.last_cell = None;
    }
    match app.editor.as_mut().map(|e| &mut e.body) {
        Some(Body::Editable { pieces, .. }) => match &mut pieces[index] {
            PieceView::Flow { edit, .. } => edit,
            _ => unreachable!("checked above"),
        },
        _ => unreachable!("checked above"),
    }
}

fn seg_return(app: &mut App, index: usize, tx: &mut Tx) {
    if let Some(Editor { body: Body::Editable { pieces, .. }, .. }) = app.editor.as_mut()
        && let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(index)
    {
        let caret = edit.range().0;
        let line = edit.paragraphs().into_iter().find(|p| p.range.start <= caret && caret <= p.range.end);
        match line {
            Some(p) if p.range.is_empty() && p.block != Block::Paragraph => edit.set_block(Block::Paragraph),
            _ => edit.insert("\n"),
        }
    }
    after_edit(app, index, tx);
}

/// The blocks ProseMirror deletes with one Backspace at the start of the paragraph
/// after them, or one Delete at the end of the paragraph before them (tables it
/// leaves alone).
pub const DELETABLE_BLOCKS: [&str; 3] = ["image", "horizontalRule", "blockMath"];

/// Deletes the picture, rule or formula block at index `at` of the element at
/// `parent` (the body when empty), one undo step, as TipTap's Backspace and Delete do
/// beside one and on one that is selected. The caret goes to the start of the node
/// that followed it (`caret_node`, its index before the deletion) or stays at
/// `caret_byte` of the run starting at `keep`, both in the same parent.
pub fn delete_block(app: &mut App, parent: &[u32], at: u32, caret: BlockCaret, tx: &mut Tx) -> bool {
    use yrs::XmlFragment;
    let Some(ed) = app.editor.as_mut() else { return false };
    if ed.mode == Mode::Viewing {
        return false;
    }
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return false };
    let deletable = {
        let txn = ydoc.doc().transact();
        ydoc.container(&txn, parent)
            .and_then(|holder| holder.get(&txn, at))
            .and_then(|n| n.into_xml_element())
            .is_some_and(|e| DELETABLE_BLOCKS.contains(&e.tag().as_ref()))
    };
    if !deletable {
        return false;
    }
    ydoc.new_undo_step();
    {
        let mut txn = ydoc.doc().transact_mut();
        if let Some(holder) = ydoc.container(&txn, parent) {
            holder.remove_range(&mut txn, at, 1);
        }
        crate::doc::table::ensure_trailing_paragraph(&mut txn, ydoc.fragment());
    }
    ydoc.new_undo_step();
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    for piece in pieces.iter_mut() {
        if let PieceView::Flow { edit, .. } = piece {
            edit.focused = false;
        }
    }
    let target = match caret {
        BlockCaret::StartOf(node) => {
            let node = node - 1;
            pieces.iter_mut().find_map(|p| match p {
                PieceView::Flow { seg, edit, .. } if seg.parent == parent => {
                    seg.first_line_of(node).map(|line| (edit, Some(flow::line_spans(&seg.lines)[line].start), 0))
                }
                _ => None,
            })
        }
        BlockCaret::Keep { start, byte } => pieces.iter_mut().find_map(|p| match p {
            PieceView::Flow { seg, edit, .. } if seg.parent == parent && seg.start == start => Some((edit, None, byte)),
            _ => None,
        }),
    };
    if let Some((edit, line, byte)) = target {
        let byte = match line {
            Some(start) => start,
            None => byte.min(edit.text.len()),
        };
        edit.set_caret(byte);
        edit.focused = true;
    }
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
    true
}

#[derive(Clone, Copy, Debug)]
pub enum BlockCaret {
    /// At the start of the node that was at this body index before the deletion.
    StartOf(u32),
    /// At this byte of the run that starts at body index `start`.
    Keep { start: u32, byte: usize },
}

/// A paste into a run. HTML lands as ProseMirror's paste puts it: cleaned as the web's
/// `sanitizeHtml` cleans it, read by `doc::html` (which keeps what TipTap's parser keeps,
/// font sizes and colours included, and drops a `data:` picture as TipTap does), then
/// joined to the text around the caret or placed as blocks. Only paragraphs pasted where
/// that join cannot go (a list item, a quote, an empty line) use the field's own rich
/// paste; plain text is left to the field.
fn seg_paste(app: &mut App, index: usize, content: &rune::ClipboardContent, tx: &mut Tx) -> bool {
    if let Some(done) = selection::paste(app, content, tx) {
        return done;
    }
    let Some(raw) = content.html() else { return false };
    let nodes = html::for_paste(&crate::import::sanitize_html(raw))
        .and_then(|clean| html::to_prosemirror(&clean))
        .and_then(|b| b["content"].as_array().cloned())
        .filter(|nodes| !nodes.is_empty());
    let blocks = nodes.as_ref().is_some_and(|nodes| nodes.iter().any(|n| n["type"] != "paragraph"));
    match nodes {
        Some(nodes) if joins(&nodes) && paste_joined(app, tx, index, &nodes) => {}
        Some(nodes) if blocks => insert_blocks(app, tx, Some(Target::Flow(index)), nodes),
        _ => {
            if let Some(Editor { body: Body::Editable { pieces, .. }, .. }) = app.editor.as_mut()
                && let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(index)
            {
                edit.paste_html(raw, content.text());
            }
            after_edit(app, index, tx);
        }
    }
    true
}

/// Whether a paste opens into the text around the caret: its first or last block leads
/// down to a paragraph, heading or code block (through lists and quotes, never a table).
fn joins(nodes: &[Value]) -> bool {
    nodes.first().is_some_and(|n| open_path(n, false).is_some())
        || (nodes.len() > 1 && nodes.last().is_some_and(|n| open_path(n, true).is_some()))
}

/// The child indices from `node` down its first (or `last`) children to a paragraph,
/// heading or code block, as deep as ProseMirror opens a pasted slice: through lists,
/// list items and quotes, not into a table or any other block.
fn open_path(node: &Value, last: bool) -> Option<Vec<usize>> {
    match node["type"].as_str()? {
        "paragraph" | "heading" | "codeBlock" => Some(Vec::new()),
        "bulletList" | "orderedList" | "listItem" | "blockquote" => {
            let kids = node["content"].as_array().filter(|k| !k.is_empty())?;
            let k = if last { kids.len() - 1 } else { 0 };
            let mut path = open_path(&kids[k], last)?;
            path.insert(0, k);
            Some(path)
        }
        _ => None,
    }
}

fn at_path<'a>(node: &'a Value, path: &[usize]) -> &'a Value {
    path.iter().fold(node, |n, &k| &n["content"][k])
}

fn with_content(mut node: Value, content: Vec<Value>) -> Value {
    if content.is_empty() {
        if let Some(o) = node.as_object_mut() {
            o.remove("content");
        }
    } else {
        node["content"] = Value::from(content);
    }
    node
}

/// `node` without the textblock at `path` (its first), each container left with its other
/// children and dropped once it has none.
fn without_first(node: &Value, path: &[usize]) -> Option<Value> {
    let (&k, rest) = path.split_first()?;
    let mut kids = node["content"].as_array().cloned().unwrap_or_default();
    match without_first(&kids[k], rest) {
        Some(child) => kids[k] = child,
        None => {
            kids.remove(k);
        }
    }
    (!kids.is_empty()).then(|| with_content(node.clone(), kids))
}

/// `node` with `inline` added to the end of the textblock at `path`.
fn append_at(node: &Value, path: &[usize], inline: Vec<Value>) -> Value {
    let mut kids = node["content"].as_array().cloned().unwrap_or_default();
    match path.split_first() {
        None => kids.extend(inline),
        Some((&k, rest)) => kids[k] = append_at(&kids[k], rest, inline),
    }
    with_content(node.clone(), kids)
}

/// How many characters an inline node takes in a run: its text, an atom's shown text.
fn inline_width(node: &Value) -> usize {
    match node["type"].as_str() {
        Some("text") => node["text"].as_str().unwrap_or_default().chars().count(),
        _ => flow::atom_text(node).map_or(1, |t| t.chars().count()),
    }
}

/// Inline content cut at character `at`, a text node split with its marks.
fn split_inline(content: &[Value], at: usize) -> (Vec<Value>, Vec<Value>) {
    let (mut left, mut right, mut seen) = (Vec::new(), Vec::new(), 0);
    for node in content {
        let width = inline_width(node);
        if seen + width <= at {
            left.push(node.clone());
        } else if seen >= at {
            right.push(node.clone());
        } else {
            let text: Vec<char> = node["text"].as_str().unwrap_or_default().chars().collect();
            let (a, b) = text.split_at(at - seen);
            let (mut l, mut r) = (node.clone(), node.clone());
            l["text"] = Value::from(a.iter().collect::<String>());
            r["text"] = Value::from(b.iter().collect::<String>());
            left.push(l);
            right.push(r);
        }
        seen += width;
    }
    (left, right)
}

/// ProseMirror's paste of an open slice into a line with text, the line split at the
/// caret: the slice's first paragraph, heading or code block (found through lists and
/// quotes, `open_path`) gives its text to the line before the caret, which keeps its own
/// type, and leaves its containers with their other children; the line after the caret
/// joins the slice's last such block, inside its list or quote; the blocks between stand
/// on their own, and a slice that was one such block becomes inline text in the line. An
/// empty half makes no paragraph. A hard break is the one character it is in both the
/// run and the node. One undo step. False when the caret is not in a top-level paragraph
/// or heading with text, so the paste falls back to `insert_blocks`.
fn paste_joined(app: &mut App, tx: &mut Tx, index: usize, nodes: &[Value]) -> bool {
    let Some(ed) = app.editor.as_mut() else { return false };
    if ed.mode == Mode::Viewing {
        return true;
    }
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return false };
    let Some(PieceView::Flow { seg, edit, .. }) = pieces.get(index) else { return false };
    let (a, b) = edit.range();
    let caret = a.min(b);
    let Some((line, bytes)) = flow::line_at(&seg.lines, caret) else { return false };
    let Some((at, lines)) = seg.top_of(line) else { return false };
    if lines.len() != 1 || bytes.is_empty() || !matches!(seg.lines[line].kind, Kind::Paragraph | Kind::Heading(_)) {
        return false;
    }
    let offset = edit.text[bytes.start..caret].chars().count();
    let selected = edit.text[caret..a.max(b)].chars().count();
    let parent = seg.parent.clone();
    let body = ydoc.to_prosemirror();
    let target = parent.iter().chain([&at]).fold(&body, |node, &k| &node["content"][k as usize]).clone();
    let content = target["content"].as_array().cloned().unwrap_or_default();
    let (left, rest) = split_inline(&content, offset);
    let (_, right) = split_inline(&rest, selected);
    let mut rest_nodes = nodes.to_vec();
    let mut head = left;
    let first = open_path(&nodes[0], false);
    if let Some(path) = &first {
        head.extend(at_path(&nodes[0], path)["content"].as_array().cloned().unwrap_or_default());
        match without_first(&nodes[0], path) {
            Some(node) => rest_nodes[0] = node,
            None => {
                rest_nodes.remove(0);
            }
        }
    }
    let mut out = Vec::new();
    // Where the caret lands: the line of the output's last node counted from its end
    // (0 its last line) or its start, and characters into that line.
    let (mut from_end, mut caret_chars) = (false, 0usize);
    if rest_nodes.is_empty() {
        caret_chars = head.iter().map(inline_width).sum();
        out.push(with_content(target.clone(), head.into_iter().chain(right).collect()));
    } else {
        if first.is_some() || !head.is_empty() {
            out.push(with_content(target.clone(), head));
        }
        let last = rest_nodes.len() - 1;
        match open_path(&rest_nodes[last], true) {
            Some(path) => {
                let block = at_path(&rest_nodes[last], &path);
                let text: String =
                    block["content"].as_array().into_iter().flatten().filter_map(|t| t["text"].as_str()).collect();
                caret_chars = if block["type"] == "codeBlock" {
                    text.rsplit('\n').next().unwrap_or_default().chars().count()
                } else {
                    block["content"].as_array().into_iter().flatten().map(inline_width).sum()
                };
                from_end = true;
                rest_nodes[last] = append_at(&rest_nodes[last], &path, right);
                out.extend(rest_nodes);
            }
            None => {
                out.extend(rest_nodes);
                if !right.is_empty() {
                    out.push(with_content(target.clone(), right));
                }
            }
        }
    }
    ydoc.new_undo_step();
    {
        use yrs::XmlFragment;
        let mut txn = ydoc.doc().transact_mut();
        let Some(holder) = ydoc.container(&txn, &parent) else { return false };
        holder.remove_range(&mut txn, at, 1);
        for (k, node) in out.iter().enumerate() {
            crate::doc::table::insert_node(&mut txn, &holder, at + k as u32, node);
        }
        crate::doc::table::ensure_trailing_paragraph(&mut txn, ydoc.fragment());
    }
    ydoc.new_undo_step();
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    let last_node = at + out.len().saturating_sub(1) as u32;
    for piece in pieces.iter_mut() {
        if let PieceView::Flow { seg, edit, .. } = piece {
            edit.focused = false;
            if let Some(first) = seg.first_line_of(last_node).filter(|_| seg.parent == parent) {
                let line = if from_end { seg.top_of(first).map_or(first, |(_, lines)| lines.end - 1) } else { first };
                let start = flow::line_spans(&seg.lines)[line].start;
                let byte =
                    edit.text[start..].char_indices().nth(caret_chars).map_or(edit.text.len(), |(b, _)| start + b);
                edit.set_caret(byte);
                edit.focused = true;
            }
        }
    }
    ed.ghost = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
    true
}

fn seg_key(app: &mut App, index: usize, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(done) = selection::key(app, index, ev, tx) {
        return done;
    }
    if edges::key(app, index, ev, tx) {
        return true;
    }
    let bare = !ev.mods.shift && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt;
    if bare
        && matches!(ev.key, Key::Backspace | Key::Delete)
        && let Some(Editor { body: Body::Editable { pieces, .. }, .. }) = app.editor.as_ref()
        && let Some(PieceView::Flow { seg, edit, .. }) = pieces.get(index)
    {
        let (a, b) = edit.range();
        let (parent, start, end, len) = (seg.parent.clone(), seg.start, seg.end(), edit.text.len());
        let block = match ev.key {
            Key::Backspace if a == 0 && b == 0 => start.checked_sub(1).map(|at| (at, BlockCaret::StartOf(start))),
            Key::Delete if a == len && b == len => Some((end, BlockCaret::Keep { start, byte: len })),
            _ => None,
        };
        let atom = if a == b { flow::atom_beside(&seg.lines, a, ev.key == Key::Backspace) } else { None };
        if let Some((at, caret)) = block
            && delete_block(app, &parent, at, caret, tx)
        {
            return true;
        }
        if let Some(atom) = atom {
            if let Some(Editor { body: Body::Editable { pieces, .. }, .. }) = app.editor.as_mut()
                && let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(index)
            {
                edit.set_selection(atom.start, atom.end);
                edit.insert("");
            }
            after_edit(app, index, tx);
            return true;
        }
    }
    let history = match &ev.key {
        Key::Command('z') if ev.mods.cmd && !ev.mods.alt => Some(!ev.mods.shift),
        Key::Command('y') if ev.mods.cmd && !ev.mods.shift && !cfg!(target_os = "macos") => Some(false),
        _ => None,
    };
    if let Some(back) = history {
        document_history(app, index, back, tx);
        return true;
    }
    let plain = !ev.mods.shift && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt;
    if plain && let Some(m) = app.editor.as_mut().and_then(|ed| live_mention(ed, index)) {
        let n = m.items.len();
        match ev.key {
            Key::Down => m.active = (m.active + 1) % n,
            Key::Up => m.active = (m.active + n - 1) % n,
            Key::Enter | Key::Tab => {
                let choice = m.active;
                pick_mention(app, choice, tx);
            }
            Key::Escape => {
                if let Some(ed) = app.editor.as_mut() {
                    ed.mention = None;
                }
            }
            _ => return false,
        }
        return true;
    }
    let ghost_at_caret = app.editor.as_ref().is_some_and(|ed| {
        ed.ghost.as_ref().filter(|g| g.index == index).is_some_and(|g| match &ed.body {
            Body::Editable { pieces, .. } => matches!(
                pieces.get(index),
                Some(PieceView::Flow { edit, .. }) if edit.range() == (g.caret, g.caret)
            ),
            _ => false,
        })
    });
    if plain {
        if ev.key == Key::Escape {
            let dismissed = app.editor.as_mut().is_some_and(|ed| {
                let here = ed.ghost.as_ref().is_some_and(|g| g.index == index);
                if here {
                    ed.ghost = None;
                }
                here
            });
            if dismissed {
                return true;
            }
        }
        if ghost_at_caret {
            match ev.key {
                Key::Tab => {
                    accept_editor_ghost(app, index, tx, false);
                    return true;
                }
                Key::Right => {
                    accept_editor_ghost(app, index, tx, true);
                    return true;
                }
                _ => {}
            }
        }
    }
    if arrows::in_run(app, index, ev, tx) {
        return true;
    }
    if ev.key == Key::Escape && app.zen.is_some() {
        app.toggle_zen();
        return true;
    }
    if format_key(app, ev, tx) {
        return true;
    }
    let mark = match &ev.key {
        Key::Command('b') => Some(Mark::Bold),
        Key::Command('i') => Some(Mark::Italic),
        Key::Command('u') => Some(Mark::Underline),
        _ => None,
    };
    if let Some(mark) = mark {
        if let Some(Editor { body: Body::Editable { pieces, .. }, .. }) = app.editor.as_mut()
            && let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(index)
        {
            edit.toggle_mark(mark);
        }
        after_edit(app, index, tx);
        return true;
    }
    false
}

/// `requestCompletion` in Editor.jsx: after a quiet pause in Editing mode, the
/// text around an empty selection goes to `/complete`, at most every 2.5 s, when
/// it ends in a space or punctuation. A reply for a caret that has moved is dropped.
fn completion_tick(app: &mut App, now: f64, tx: &mut Tx) {
    let (enabled, delay) = (app.writing.completions, app.writing.completion_delay);
    let Some(ed) = app.editor.as_mut() else { return };
    if ed.mode != Mode::Editing || !enabled {
        (ed.completion_wanted, ed.completion_due) = (false, None);
        return;
    }
    if ed.ghost.is_some() {
        (ed.completion_wanted, ed.completion_due) = (false, None);
        return;
    }
    if std::mem::take(&mut ed.completion_wanted) {
        ed.completion_due = Some(now + delay);
    }
    let Some(due) = ed.completion_due else { return };
    if now < due {
        tx.wake_at(due);
        return;
    }
    ed.completion_due = None;
    if now - ed.last_completion < 2.5 {
        return;
    }
    request_completion(app, now, false);
}

/// Tools > Suggest a completion: `requestCompletion(true)`, asked for now whatever the
/// Completions setting, the pause or the text before the caret, in Editing mode.
pub fn suggest_completion(app: &mut App) {
    let now = app.now;
    if app.editor.as_ref().is_some_and(|ed| ed.mode == Mode::Editing) {
        request_completion(app, now, true);
    }
}

/// Takes the whole GhostComplete suggestion, or just its next word, into the run.
/// A word acceptance keeps the remaining suffix as a new ghost at the new caret.
fn accept_editor_ghost(app: &mut App, index: usize, tx: &mut Tx, one: bool) {
    let Some(ghost) = app.editor.as_mut().and_then(|ed| {
        let here = ed.ghost.as_ref().is_some_and(|g| g.index == index);
        if here { ed.ghost.take() } else { None }
    }) else {
        return;
    };
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { pieces, .. } = &mut ed.body else { return };
    let Some(PieceView::Flow { edit, .. }) = pieces.get_mut(index) else {
        ed.ghost = Some(ghost);
        return;
    };
    if edit.range() != (ghost.caret, ghost.caret) {
        return;
    }
    let part = if one { ghost::word(&ghost.text).to_string() } else { ghost.text.clone() };
    if part.is_empty() {
        return;
    }
    let before = edit.text.clone();
    let prior_before = ed
        .ghost_undo
        .take()
        .filter(|u| u.index == index && u.after == before)
        .map_or(before, |u| u.before);
    edit.insert(&part);
    let expected = edit.text.clone();
    let caret = edit.range().0;
    let rest = ghost.text.get(part.len()..).unwrap_or_default().to_string();
    after_edit(app, index, tx);
    let Some(ed) = app.editor.as_mut() else { return };
    let text_ok = match &ed.body {
        Body::Editable { pieces, .. } => {
            matches!(pieces.get(index), Some(PieceView::Flow { edit, .. }) if edit.text == expected)
        }
        _ => false,
    };
    if !text_ok {
        return;
    }
    ed.completion_wanted = false;
    ed.completion_due = None;
    ed.ghost = if one && !rest.is_empty() { Some(Ghost { index, caret, text: rest }) } else { None };
    ed.ghost_undo = Some(GhostUndo { index, before: prior_before, after: expected });
}

fn request_completion(app: &mut App, now: f64, manual: bool) {
    let Some(ed) = app.editor.as_mut() else { return };
    if ed.ghost.is_some() && !manual {
        ed.completion_wanted = false;
        ed.completion_due = None;
        return;
    }
    ed.last_completion = now;
    let Some(index) = ed.focused_flow() else { return };
    let Body::Editable { pieces, .. } = &ed.body else { return };
    let Some(PieceView::Flow { edit, .. }) = pieces.get(index) else { return };
    let (caret, end) = edit.range();
    if caret != end {
        return;
    }
    let flat = |s: &str| s.replace('\n', " ");
    let head: Vec<char> = edit.text[..caret].chars().collect();
    let before = flat(&head[head.len().saturating_sub(1200)..].iter().collect::<String>());
    let after = flat(&edit.text[caret..].chars().take(400).collect::<String>());
    if !manual && (before.trim().is_empty() || !before.ends_with(|c: char| c.is_whitespace() || ".,;:!?".contains(c))) {
        return;
    }
    ed.completion_seq += 1;
    let seq = ed.completion_seq;
    app.run(move |ctx| {
        let _ = ctx.ensure_sidecar();
        let got = ctx.block(chat::complete_text(&ctx.pool, &before, &after)).unwrap_or_default();
        Box::new(move |app: &mut App| {
            let Some(ed) = app.editor.as_mut().filter(|ed| ed.completion_seq == seq) else { return };
            let Body::Editable { pieces, .. } = &ed.body else { return };
            let still =
                matches!(pieces.get(index), Some(PieceView::Flow { edit, .. }) if edit.range() == (caret, caret));
            let mut text = got.trim().to_string();
            if !still || text.is_empty() {
                return;
            }
            if before.ends_with(|c: char| c.is_ascii_alphanumeric()) && !got.starts_with(char::is_whitespace) {
                text = format!(" {text}");
            }
            ed.ghost = Some(Ghost { index, caret, text });
        })
    });
}

pub fn tick(app: &mut App, now: f64, tx: &mut Tx) -> bool {
    completion_tick(app, now, tx);
    let autosave = app.writing.autosave;
    let Some(ed) = app.editor.as_mut() else { return false };
    if !ed.dirty || ed.saving || (!autosave && ed.save_error.is_none()) {
        return false;
    }
    let since = *ed.dirty_since.get_or_insert(now);
    let wait = if ed.save_error.is_some() { ed.retry } else { 0.45 };
    if now >= since + wait {
        flush(app);
        true
    } else {
        tx.wake_at(since + wait);
        false
    }
}

pub fn flush(app: &mut App) {
    let Some(ed) = app.editor.as_mut() else { return };
    if ed.saving || !ed.dirty {
        return;
    }
    let Body::Editable { ydoc, .. } = &ed.body else { return };
    if let Some(update) = ydoc.take_update() {
        ed.unsaved.push(update);
    }
    let batch = std::mem::take(&mut ed.unsaved);
    let merged = match batch.len() {
        0 => None,
        1 => batch.into_iter().next(),
        _ => yrs::merge_updates_v1(&batch).ok(),
    };
    let body = ydoc.to_prosemirror();
    let html = crate::doc::mirror::to_html(&body);
    ed.saving = true;
    ed.dirty = false;
    ed.dirty_since = None;
    let id = ed.id.clone();
    if crate::versions::record(&mut ed.versions, &html, Some(&body), crate::local::now_ms(), false) {
        let list = ed.versions.clone();
        crate::versions::persist(app, id.clone(), list);
    }
    app.run(move |ctx| {
        let result = (|| -> Result<(Option<String>, i64), String> {
            let stored = match &merged {
                Some(bytes) => Some(
                    ctx.block(ydoc::append_update(&ctx.pool, &id, &BASE64.encode(bytes), client_id()))
                        .map_err(|e| e.to_string())?,
                ),
                None => None,
            };
            let mirror = UpdateDocument {
                id: id.clone(),
                content: Some(html),
                content_format: Some("html".into()),
                ..Default::default()
            };
            ctx.block(documents::update(&ctx.pool, mirror)).map_err(|e| e.to_string())?;
            let pending = ctx.block(ydoc::pending_count(&ctx.pool, &id)).map_err(|e| e.to_string())?;
            Ok((stored, pending))
        })();
        Box::new(move |app: &mut App| saved(app, id, merged, result))
    });
}

fn saved(app: &mut App, id: String, merged: Option<Vec<u8>>, result: Result<(Option<String>, i64), String>) {
    let Some(ed) = app.editor.as_mut().filter(|e| e.id == id) else {
        if let Err(e) = result {
            app.toast(format!("Changes to a closed document were not saved: {e}"), true);
        }
        return;
    };
    ed.saving = false;
    match result {
        Ok((stored, pending)) => {
            ed.known.extend(stored);
            ed.save_error = None;
            ed.retry = 0.45;
            if pending >= COMPACT_THRESHOLD {
                compact(app);
            }
            crate::library::refresh(app);
            crate::source::write_back(app);
        }
        Err(e) => {
            ed.unsaved.insert(0, merged.unwrap_or_default());
            ed.unsaved.retain(|u| !u.is_empty());
            ed.save_error = Some(e);
            ed.retry = (ed.retry * 2.0).min(MAX_RETRY);
            ed.dirty = true;
        }
    }
}

fn compact(app: &mut App) {
    let Some(ed) = app.editor.as_ref() else { return };
    let Body::Editable { ydoc, .. } = &ed.body else { return };
    let (snapshot, vector) = ydoc.snapshot();
    let (id, known) = (ed.id.clone(), ed.known.clone());
    app.run(move |ctx| {
        let done = (|| -> Result<usize, String> {
            let stored = ctx.block(ydoc::load(&ctx.pool, &id)).map_err(|e| e.to_string())?;
            let covered: Vec<String> =
                stored.updates.into_iter().map(|u| u.update_id).filter(|u| known.contains(u)).collect();
            ctx.block(ydoc::compact(&ctx.pool, &id, &BASE64.encode(&snapshot), &BASE64.encode(&vector), &covered))
                .map_err(|e| e.to_string())
        })();
        Box::new(move |app: &mut App| {
            if let Err(e) = done {
                eprintln!("quill-native: compaction skipped: {e}");
            } else if let Some(ed) = app.editor.as_mut().filter(|e| e.id == id) {
                ed.known.clear();
            }
        })
    });
}

pub fn markdown(app: &App) -> String {
    match app.editor.as_ref().map(|e| &e.body) {
        Some(Body::Editable { ydoc, .. }) => crate::doc::markdown::to_markdown(&ydoc.to_prosemirror()),
        _ => String::new(),
    }
}

/// Appends an assistant reply to the open document, converted as an imported
/// Markdown file is (the same HTML the web panel would insert).
pub fn insert_markdown(app: &mut App, markdown: &str, tx: &mut Tx) {
    let html = crate::import::markdown_to_html(markdown);
    let Some(body) = html::to_prosemirror(&html) else {
        app.toast("This reply has formulas or formatting that cannot be inserted yet. Copy it instead.", true);
        return;
    };
    // The draft before the assistant writes into it is always a version.
    record_now(app, true);
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    ydoc.insert_body(&body);
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

/// Smart insert: compares the reply with the open document and inserts only the
/// blocks that are not already there, so a rewritten draft is not duplicated.
/// Returns whether the document changed.
pub fn smart_insert_markdown(app: &mut App, source: &str, tx: &mut Tx) -> bool {
    let current = markdown(app);
    let current_trim = current.trim();
    let source_trim = source.trim();
    if current_trim.is_empty() {
        insert_markdown(app, source, tx);
        return true;
    }
    let normalized = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized(current_trim) == normalized(source_trim) {
        app.toast("Already in the document.", false);
        return false;
    }
    // A reply that continues the document verbatim only needs its new tail.
    if let Some(rest) = source_trim.strip_prefix(current_trim) {
        let rest = rest.trim_start_matches(['\n', '\r', ' ', '\t']);
        if !rest.trim().is_empty() {
            insert_markdown(app, rest, tx);
            return true;
        }
    }
    let cur_norm = current.replace("\r\n", "\n").replace('\r', "\n");
    let src_norm = source.replace("\r\n", "\n").replace('\r', "\n");
    let cur_flat = normalized(&cur_norm);
    let mut seen: HashSet<String> = cur_norm
        .split("\n\n")
        .map(normalized)
        .filter(|block| !block.is_empty())
        .collect();
    let mut missing: Vec<String> = Vec::new();
    for block in src_norm.split("\n\n") {
        let clean = block.trim();
        if clean.is_empty() {
            continue;
        }
        let flat = normalized(clean);
        if flat.is_empty() || seen.contains(&flat) || cur_flat.contains(&flat) {
            continue;
        }
        seen.insert(flat);
        missing.push(clean.to_string());
    }
    if missing.is_empty() {
        app.toast("Nothing new to insert — the document already has this text.", false);
        return false;
    }
    insert_markdown(app, &missing.join("\n\n"), tx);
    true
}

pub fn replace_body(app: &mut App, body: &serde_json::Value, tx: &mut Tx) {
    record_now(app, true);
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    ydoc.replace_body(body);
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

/// The open body's text fields joined into one text, one paragraph separator between
/// pieces (an object marker stands for a table or read-only piece), with where each text
/// field starts in it: `(piece index, start)`.
pub fn joined_text(app: &App) -> Option<(String, Vec<(usize, usize)>)> {
    let Some(Body::Editable { pieces, .. }) = app.editor.as_ref().map(|e| &e.body) else { return None };
    let (mut text, mut starts) = (String::new(), Vec::new());
    for (i, piece) in pieces.iter().enumerate() {
        if i > 0 {
            text.push('\u{2029}');
        }
        match piece {
            PieceView::Flow { edit, .. } => {
                starts.push((i, text.len()));
                text.push_str(&edit.text);
            }
            _ => text.push('\u{FFFC}'),
        }
    }
    Some((text, starts))
}

/// Applies stored updates from other writers to the open document: the ones it has not
/// applied yet and did not write itself. Returns the body before, and who wrote them,
/// when anything changed.
pub fn merge_remote(
    app: &mut App,
    rows: &[quill_core::collab::StoredUpdate],
) -> Option<(serde_json::Value, Vec<String>)> {
    let ed = app.editor.as_mut()?;
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return None };
    let fresh: Vec<_> =
        rows.iter().filter(|r| r.client_id != client_id() && !ed.known.contains(&r.update_id)).collect();
    if fresh.is_empty() {
        return None;
    }
    let before = ydoc.to_prosemirror();
    let mut writers = Vec::new();
    for row in fresh {
        ed.known.insert(row.update_id.clone());
        if let Err(e) = ydoc.apply_remote(&row.bytes) {
            eprintln!("quill-native: skipped an update from {}: {e}", row.client_id);
            continue;
        }
        let who =
            quill_core::collab::agent_of(&row.client_id).map_or_else(|| "Another window".to_string(), str::to_string);
        if !writers.contains(&who) {
            writers.push(who);
        }
    }
    ydoc.end_their_step();
    if ydoc.to_prosemirror() == before {
        return None;
    }
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    ed.words = count_words(ydoc);
    Some((before, writers))
}

/// Undoes other writers' changes, the latest batch or all of them, keeping this writer's
/// own edits. The draft before is kept as a version. Returns how many batches were undone.
pub fn undo_theirs(app: &mut App, all: bool, tx: &mut Tx) -> usize {
    record_now(app, true);
    let Some(ed) = app.editor.as_mut() else { return 0 };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return 0 };
    let mut undone = 0;
    while ydoc.undo_theirs() {
        undone += 1;
        if !all {
            break;
        }
    }
    if undone > 0 {
        let old = std::mem::take(pieces);
        *pieces = project(ydoc, old);
        ed.words = count_words(ydoc);
        ed.mark_dirty(tx);
    }
    undone
}

/// Records the body as it stands; `force` skips the identical and one-minute rules.
fn record_now(app: &mut App, force: bool) -> bool {
    let Some(ed) = app.editor.as_mut() else { return false };
    let Body::Editable { ydoc, .. } = &ed.body else { return false };
    let body = ydoc.to_prosemirror();
    let html = crate::doc::mirror::to_html(&body);
    if !crate::versions::record(&mut ed.versions, &html, Some(&body), crate::local::now_ms(), force) {
        return false;
    }
    let (id, list) = (ed.id.clone(), ed.versions.clone());
    crate::versions::persist(app, id, list);
    true
}

/// Ctrl+Z and Ctrl+Shift+Z (Ctrl+Y off macOS) undo and redo across the whole body,
/// as the web editor's Yjs undo does, whichever field has the caret. The caret
/// stays in that field, or the nearest one before it when the field went away.
fn document_history(app: &mut App, index: usize, back: bool, tx: &mut Tx) {
    let Some(ed) = app.editor.as_mut() else { return };
    ed.doc_selection = None;
    if ed.mode == Mode::Viewing {
        return;
    }
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let caret = match pieces.get(index) {
        Some(PieceView::Flow { edit, .. }) => edit.range().1,
        _ => 0,
    };
    if !(if back { ydoc.undo() } else { ydoc.redo() }) {
        return;
    }
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    let last = pieces.len().saturating_sub(1);
    let home = (0..=index.min(last)).rev().find(|&i| matches!(pieces.get(i), Some(PieceView::Flow { .. })));
    if let Some(PieceView::Flow { edit, .. }) = home.and_then(|i| pieces.get_mut(i)) {
        let mut at = caret.min(edit.text.len());
        while !edit.text.is_char_boundary(at) {
            at -= 1;
        }
        edit.set_caret(at);
        edit.focused = true;
    }
    ed.ghost = None;
    ed.ghost_undo = None;
    ed.mention = None;
    ed.words = count_words(ydoc);
    ed.mark_dirty(tx);
}

/// `openComments`: the selection when the dialog opens is the new comment's anchor,
/// and its text (blocks joined by spaces, 280 characters at most) the quote.
pub fn open_comments(app: &mut App) {
    let anchor = app.editor.as_mut().and_then(|ed| {
        let piece = ed.focused_flow()?;
        let Body::Editable { pieces, .. } = &ed.body else { return None };
        let Some(PieceView::Flow { seg, edit, .. }) = pieces.get(piece) else { return None };
        let (a, b) = edit.range();
        let quote: String = edit.text[a.min(b)..a.max(b)].replace('\n', " ").chars().take(280).collect();
        let ranges = selection_ranges(seg, edit);
        (!ranges.is_empty()).then_some((crate::comments::Anchor { piece, ranges }, quote))
    });
    let (anchor, quote) = anchor.map_or((None, String::new()), |(a, q)| (Some(a), q));
    app.comment_draft.clear();
    app.dialog = crate::dialogs::Dialog::Comments { quote, anchor };
}

/// `submitComment`: the anchor gets a `comment` mark carrying the thread's id, and the
/// thread is kept with its quote. The dialog stays open on the updated list.
pub fn add_comment(app: &mut App, tx: &mut Tx) {
    let words = app.comment_draft.text.trim().to_string();
    let crate::dialogs::Dialog::Comments { quote, anchor: Some(anchor) } = &app.dialog else { return };
    if words.is_empty() {
        return;
    }
    let (quote, anchor) = (quote.clone(), anchor.clone());
    let Some(ed) = app.editor.as_mut() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let Some(PieceView::Flow { seg, .. }) = pieces.get(anchor.piece) else { return };
    let now = crate::local::now_ms();
    let id = format!("c{now}-{}", crate::local::salt(now, 4));
    let outcome = {
        let mut txn = ydoc.doc().transact_mut();
        let Some(holder) = ydoc.container(&txn, &seg.parent) else { return };
        flow::format_hidden(&mut txn, &holder, seg, &anchor.ranges, "comment", Some(&serde_json::json!({ "id": id })))
    };
    if outcome == Outcome::Unchanged {
        app.toast("Comments cannot be added to this selection yet", true);
        return;
    }
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    crate::comments::add(&mut ed.comments, id, &quote, &words, now);
    let (doc, list) = (ed.id.clone(), ed.comments.clone());
    ed.mark_dirty(tx);
    crate::comments::persist(app, doc, list);
    app.comment_draft.clear();
}

/// `removeComment`: the thread goes; its mark stays in the text, as on the web.
pub fn remove_comment(app: &mut App, id: &str) {
    let Some(ed) = app.editor.as_mut() else { return };
    ed.comments.retain(|c| c.id != id);
    let (doc, list) = (ed.id.clone(), ed.comments.clone());
    crate::comments::persist(app, doc, list);
}

/// "Save a version now": the current body, selected in the list.
pub fn save_version_now(app: &mut App) {
    if record_now(app, true)
        && let Some(first) = app.editor.as_ref().and_then(|ed| ed.versions.first())
    {
        app.dialog = crate::dialogs::Dialog::Versions { selected: Some(first.id.clone()) };
    }
}

/// `restoreVersion`: the version's body replaces the document's, saved as any edit is.
pub fn restore_version(app: &mut App, index: usize, tx: &mut Tx) {
    let Some(ed) = app.editor.as_mut() else { return };
    let Some(version) = ed.versions.get(index).cloned() else { return };
    let Body::Editable { ydoc, pieces } = &mut ed.body else { return };
    let body = match version.doc.or_else(|| html::to_prosemirror(&version.html)) {
        Some(body) => body,
        None => {
            app.toast(
                "This version has content that cannot be restored exactly, so the document was not changed",
                true,
            );
            return;
        }
    };
    ydoc.replace_body(&body);
    let old = std::mem::take(pieces);
    *pieces = project(ydoc, old);
    ed.words = count_words(ydoc);
    ed.ghost = None;
    ed.mention = None;
    ed.mark_dirty(tx);
    app.dialog = crate::dialogs::Dialog::None;
}

fn save_label(ed: &Editor) -> (&'static str, bool) {
    if ed.save_error.is_some() {
        ("Could not save, retrying…", true)
    } else if ed.saving {
        ("Saving…", false)
    } else if ed.dirty {
        ("Unsaved changes", false)
    } else {
        ("Saved", false)
    }
}

fn topbar(app: &App, ed: &Editor) -> El {
    let t = &app.theme;
    let (status, failing) = save_label(ed);
    let (compact, tight) = (app.width < 1100.0, app.width < 820.0);
    let back = if tight {
        ui::icon_button(t, "back-to-library", &crate::icons::CARET_LEFT, "Back to the library", |app, tx| {
            app.go_library(tx)
        })
    } else {
        ui::button(t, "back-to-library", "← Library", |app, tx| app.go_library(tx))
    };
    let zen = |app: &mut App, tx: &mut Tx| {
        app.toggle_zen();
        tx.blur();
    };
    let sections = |app: &mut App, _: &mut Tx| app.set_panel(true, !app.show_sections);
    let assistant = |app: &mut App, _: &mut Tx| app.set_panel(false, !app.show_assistant);
    let mut bar = row()
        .key("editor-topbar")
        .w_full()
        .h(48.0)
        .px(12.0)
        .gap(if tight { 4.0 } else { 8.0 })
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(back)
        .child(text(ed.title.clone()).key("doc-title").font(ui::LABEL).color(t.text1).truncate().grow(1.0).min_w(0.0))
        .children(crate::collab::chip(app))
        .child(view_switch(app));
    if !tight || failing {
        bar = bar.child(text(status).key("save-status").role("status").font(ui::SMALL).color(if failing {
            t.danger
        } else {
            t.text3
        }));
    }
    if app.writing.word_count && !compact {
        bar = bar.child(text(format!("{} words", ed.words)).key("word-count").font(ui::SMALL).color(t.text3).pl(8.0));
    }
    bar.child(ui::icon_toggle(
        t,
        "toggle-zen",
        &crate::icons::ARROWS_OUT,
        "Zen mode (press Escape to leave)",
        app.zen.is_some(),
        zen,
    ))
    .child(ui::icon_toggle(
        t,
        "toggle-sections",
        &crate::icons::SIDEBAR,
        "Show sections (Ctrl+\\)",
        app.show_sections,
        sections,
    ))
    .child(ui::icon_toggle(
        t,
        "toggle-assistant",
        &crate::icons::SPARKLE,
        "Show the assistant (Ctrl+J)",
        app.show_assistant,
        assistant,
    ))
}

fn sections(app: &App, ed: &Editor) -> El {
    let t = &app.theme;
    let mut list = col().key("sections-list").role("list").gap(2.0);
    let mut count = 0;
    if let Body::Editable { pieces, .. } = &ed.body {
        for (i, piece) in pieces.iter().enumerate() {
            let PieceView::Flow { seg, .. } = piece else { continue };
            for line in &seg.lines {
                let Kind::Heading(level) = line.kind else { continue };
                count += 1;
                let key = format!("seg-{i}");
                list = list.child(
                    row()
                        .key(format!("section-{count}"))
                        .role("listitem")
                        .label(line.text())
                        .focusable(true)
                        .h(28.0)
                        .pl(8.0 + 12.0 * (level.saturating_sub(1)) as f32)
                        .pr(8.0)
                        .center_y()
                        .radius(3.0)
                        .hover(t.hover)
                        .press(t.active)
                        .focus_ring(2.0, 1.0, t.focus)
                        .pressable(move |_: &mut App, tx| {
                            tx.scroll_into_view(key.clone());
                            tx.focus(key.clone(), false);
                        })
                        .child(
                            text(line.text())
                                .font(ui::SMALL)
                                .color(if level == 1 { t.text1 } else { t.text2 })
                                .truncate()
                                .a11y_hidden(),
                        ),
                );
            }
        }
    }
    if count == 0 {
        list = list.child(text("Headings you write appear here.").font(ui::SMALL).color(t.text3).px(8.0).wrap());
    }
    col()
        .key("sections")
        .w(app.panel_widths().0)
        .h_full()
        .fill(crate::backgrounds::surface(app, t.sidebar))
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border)
        .padding(12.0)
        .gap(8.0)
        .child(text("Sections").font(ui::SMALL).color(t.text3).px(8.0))
        .child(col().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(list))
}

fn page(app: &App, ed: &Editor) -> El {
    let t = &app.theme;
    let prose = ui::prose(app.writing.reading);
    let mut column = col()
        .key("page")
        .w_full()
        .max_w(720.0)
        .gap(10.0)
        .pt(48.0)
        .pb(160.0)
        .px(24.0)
        .on_any_press(|app: &mut App, button, p, _| selection::pressed(app, button, p));
    match &ed.body {
        Body::Loading => column = column.child(text("Opening…").font(ui::BODY).color(t.text3)),
        Body::Failed(e) => {
            column = column
                .role("alert")
                .child(text("This document could not be opened").font(ui::HEADING).color(t.text1))
                .child(text(e.clone()).font(ui::BODY).color(t.danger).wrap());
        }
        Body::ReadOnlyHtml(plain) => {
            column = column
                .child(readonly::notice(t, "This document was saved by an older version of kahku and has formatting that cannot be edited here yet, so it is read-only. Open it once in the original kahku app to convert it."))
                .child(text(plain.clone()).font(prose).color(t.prose).wrap().selectable(true));
        }
        Body::Editable { pieces, .. } => {
            let only_empty =
                pieces.len() == 1 && matches!(&pieces[0], PieceView::Flow { edit, .. } if edit.text.is_empty());
            let selected = ed.doc_selection;
            let spell = app.writing.spellcheck && ed.mode != Mode::Viewing;
            let mut framed = Vec::with_capacity(pieces.len());
            for (i, piece) in pieces.iter().enumerate() {
                let covered = selected.is_some_and(|s| s.covers(i));
                let shown = match piece {
                    PieceView::Flow { seg, edit, spans } => segment_view(
                        t,
                        prose,
                        i,
                        (seg, edit),
                        (
                            &[
                                selection_spans(t, spans, selected, i, edit),
                                crate::collab::spans(app, i, edit.text.len()),
                            ]
                            .concat(),
                            crate::collab::marks(app, i, edit.text.len()),
                        ),
                        only_empty,
                        (
                            ed.ghost
                                .as_ref()
                                .filter(|g| g.index == i && edit.range() == (g.caret, g.caret))
                                .map(|g| g.text.as_str()),
                            ed.mention.as_ref().filter(|m| m.index == i && edit.range() == (m.caret, m.caret)),
                            inline_formulas(t, prose, edit, &app.images),
                            span_styles(seg),
                            spell,
                            ed.ghost_undo.as_ref().is_some_and(|u| u.index == i && edit.text == u.after),
                        ),
                    ),
                    PieceView::Table { rows, .. } => table_grid(t, prose, i, rows, spell),
                    PieceView::ReadOnly(node, at, _) => readonly::node(t, prose, i, node, at, &app.images),
                };
                let view = shown.on_pointer_move_local(move |app: &mut App, p, tx| selection::dragged(app, i, p, tx));
                let view = if covered && !matches!(piece, PieceView::Flow { .. }) {
                    col().key(format!("selected-{i}")).w_full().radius(3.0).fill(t.selection).child(view)
                } else {
                    view
                };
                let list = |line: Option<&flow::Line>| {
                    line.is_some_and(|l| matches!(l.kind, Kind::Bullet(_) | Kind::Numbered(_)))
                };
                let (starts_list, ends_list) = match piece {
                    PieceView::Flow { seg, .. } => (list(seg.lines.first()), list(seg.lines.last())),
                    _ => (false, false),
                };
                let space_before = match piece {
                    PieceView::Flow { seg, .. } => block_space(seg.lines.first().map_or(Kind::Paragraph, |l| l.kind)),
                    _ => block_space(Kind::Paragraph),
                };
                framed.push(Framed {
                    index: i,
                    part: Part { view, space_before, starts_list, ends_list },
                    frames: frames(piece).to_vec(),
                    container: container(piece),
                });
            }
            column = column.child(stack(col().w_full(), nest(t, prose, framed, 0), None));
        }
    }
    col()
        .key("page-scroll")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(crate::backgrounds::surface(app, t.main))
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(row().w_full().justify_center().child(crate::backgrounds::behind_page(app, column)))
}

/// The run's spans, with the part of a cross-run selection it holds painted as selected
/// text is, unless it is the focused run, which paints its own.
fn selection_spans(t: &Theme, spans: &[Span], selected: Option<DocSelection>, i: usize, edit: &TextEdit) -> Vec<Span> {
    let mut out = spans.to_vec();
    if let Some(range) =
        selected.filter(|s| !(edit.focused && s.head.0 == i)).and_then(|s| s.in_run(i, edit.text.len()))
        && !range.is_empty()
    {
        let mut s = Span::new(range.start, range.end);
        s.bg = Some(t.selection);
        out.push(s);
    }
    out
}

/// The run's inline formulas typeset as KaTeX sets one in a line (text style, at 1.21
/// em of the prose, on the baseline), by pill id; a formula RaTeX cannot read keeps its
/// LaTeX, drawn as a chip.
fn inline_formulas(
    t: &Theme,
    prose: rune::tok::TextStyle,
    edit: &TextEdit,
    images: &crate::images::Images,
) -> std::collections::HashMap<String, rune::InlineImage> {
    let (em, ink) = (prose.size * crate::math::KATEX_SCALE, crate::math::hex(t.prose));
    edit.pills()
        .filter_map(|(_, id)| {
            let latex = id.strip_prefix(flow::MATH_PILL)?;
            let (pixels, width, height, depth) = images.formula(latex, false, em, &ink).ok()?;
            Some((
                id.to_string(),
                rune::InlineImage::new(pixels, width, height - depth, depth).label(latex.to_string()),
            ))
        })
        .collect()
}

/// What a run draws beside its text: the ghost completion, the mention menu, its
/// typeset formulas by pill id and its span styles (font families, heading tracking).
type Inline<'a> = (
    Option<&'a str>,
    Option<&'a MentionPick>,
    std::collections::HashMap<String, rune::InlineImage>,
    Vec<rune::SpanStyle>,
    bool,
    bool,
);

/// Each line's alignment from its paragraph's `textAlign` and the space above it, as the
/// field's per-line layouts.
fn line_layouts(seg: &Segment) -> Vec<rune::LineLayout> {
    seg.aligns()
        .into_iter()
        .zip(line_spaces(seg))
        .map(|(align, space_before)| rune::LineLayout {
            align: match align {
                Some("center") => Some(rune::text::Alignment::Center),
                Some("right") => Some(rune::text::Alignment::Right),
                Some("justify") => Some(rune::text::Alignment::Justify),
                _ => None,
            },
            space_before,
            ..Default::default()
        })
        .collect()
}

fn segment_view(
    t: &Theme,
    prose: rune::tok::TextStyle,
    index: usize,
    (seg, edit): (&Segment, &TextEdit),
    (spans, marks): (&[Span], Vec<rune::TextHighlight>),
    only_empty: bool,
    (_ghost, mention, formulas, styles, spell, show_undo): Inline<'_>,
) -> El {
    let style = rune::edit::RichStyle {
        link: t.link(),
        quote_bar: t.border_strong,
        code_bg: t.active,
        code_block_bg: t.hover,
        ..Default::default()
    };
    let mut field = rune::text_input(edit, prose)
        .list_starts(seg.list_starts())
        .line_layouts(line_layouts(seg))
        .key(format!("seg-{index}"))
        .label("Document body")
        .spellcheck(spell)
        .w_full()
        .color(t.prose)
        .rich_style(style)
        .decorations(spans.to_vec())
        .text_highlights(marks)
        .span_styles(styles)
        .caret(t.text1, t.selection)
        .on_edit(move |app: &mut App| seg_edit(app, index))
        .on_input_change(move |app: &mut App, tx| {
            if !rules::typed(app, Spot::Flow(index), tx) {
                after_edit(app, index, tx);
            }
        })
        .on_input_key(move |app: &mut App, ev, tx| seg_key(app, index, ev, tx))
        .on_pressing_change(move |app: &mut App, pressing, tx| {
            if !pressing {
                painter_release(app, tx);
            }
        })
        .on_input_paste(move |app: &mut App, content, tx| seg_paste(app, index, content, tx))
        .on_input_selection(move |app: &mut App, tx| selection::moved(app, index, tx.mods().shift))
        .on_focus_change(move |app: &mut App, gained, tx| {
            // A Shift+click that lands where the run's caret already was moves nothing,
            // so no selection change follows it: the focus it brings starts the selection.
            if gained && tx.mods().shift && !tx.focus_visible() {
                selection::moved(app, index, true);
            }
        })
        .on_submit(move |app: &mut App, tx| seg_return(app, index, tx));
    if !formulas.is_empty() {
        field = field.pill_inline_image(move |id| formulas.get(id).cloned());
    }
    let (file, other, formula, ink) = (rune::Color { a: 0.2, ..t.publish }, t.hover, t.active, t.prose);
    field = field.pill_style(move |id| {
        let bg = match id.strip_prefix(flow::MENTION_PILL) {
            Some("file") => file,
            Some(_) => other,
            None => formula,
        };
        rune::PillStyle::new().bg(bg).fg(ink)
    });
    if only_empty {
        field = field.placeholder("Start writing", t.text3);
    }
    let mut piece = col().key(format!("piece-{index}")).w_full().child(rune::auto_grow(field, 1, 100_000));
    if let Some(m) = mention {
        piece = piece.child(crate::mention::menu(
            t,
            "mention-menu",
            Some("Sections and files"),
            "↑↓ to choose · ↵ to insert",
            &m.items,
            m.active,
            pick_mention,
        ));
    }
    if show_undo && !_ghost.is_some() {
        piece = piece.child(crate::ghost::accepted(t, "ghost-undo", move |app, tx| {
            document_history(app, index, true, tx);
        }));
    }
    piece
}

/// Draws the document's GhostComplete suggestion inline at the caret, in the
/// document's own reading face but dimmed, with a compact floating Tab/Word pill.
fn push_editor_ghost(app: &App, cx: &mut Cx<App>, layer: &mut Vec<El>) {
    let Some(ghost) = app.editor.as_ref().and_then(|ed| ed.ghost.as_ref()) else { return };
    if ghost.text.trim().is_empty() {
        return;
    }
    let key = format!("seg-{}", ghost.index);
    let Some(caret) = cx.caret(&key) else { return };
    let field = cx.window_layout(&key);
    let t = &app.theme;
    let prose = ui::prose(app.writing.reading);
    let [x, y, w, h] = caret;
    let left = x + w.max(1.0);
    let field_right = field.map_or(left + 360.0, |f| f[0] + f[2] - 6.0);
    let available = (field_right - left).max(80.0);
    let pill_width = 178.0_f32;
    let inline = available >= pill_width + 90.0;
    let ghost_width = if inline { (available - pill_width - 8.0).max(80.0) } else { available };
    let suggestion = ghost.text.clone();
    let index = ghost.index;
    layer.push(
        text(suggestion.clone())
            .key("ghost-text")
            .font(prose)
            .color(t.text3.alpha(0.78))
            .w(ghost_width)
            .wrap()
            .inert()
            .absolute(left, y),
    );
    let px = (field_right - pill_width).max(left);
    let py = if inline { y - 1.0 } else { y + h + 2.0 };
    let hints = crate::ghost::hints(
        t,
        "ghost-text",
        move |app, tx| accept_editor_ghost(app, index, tx, false),
        move |app, tx| accept_editor_ghost(app, index, tx, true),
        move |app, _| {
            if let Some(ed) = app.editor.as_mut()
                && ed.ghost.as_ref().is_some_and(|g| g.index == index)
            {
                ed.ghost = None;
            }
        },
    );
    layer.push(crate::ghost::hints_pill(t, hints).key("ghost-hints").absolute(px, py));
}

/// What the open document shows beside the assistant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DocView {
    #[default]
    Write,
    Markdown,
    Board,
    Map,
    Notes,
    Review,
}

fn show(app: &mut App, view: DocView) {
    app.doc_view = view;
    let Some(id) = app.editor.as_ref().map(|e| e.id.clone()) else { return };
    match view {
        DocView::Board if app.board.as_ref().is_none_or(|b| b.document != id) => crate::board::load(app, &id),
        DocView::Notes | DocView::Map => crate::collect::reload(app),
        DocView::Markdown => crate::source::open(app),
        DocView::Review => crate::collab::review::refresh(app),
        _ => {}
    }
}

fn view_switch(app: &App) -> El {
    let t = &app.theme;
    let options = [
        (DocView::Write, "write", "Write", &crate::icons::PEN),
        (DocView::Markdown, "markdown", "Markdown", &crate::icons::FILE_TEXT),
        (DocView::Board, "board", "Board", &crate::icons::BOARD),
        (DocView::Map, "map", "Map", &crate::icons::MAP),
        (DocView::Notes, "notes", "Notes", &crate::icons::BOOK),
    ];
    let reviewing = app.collab.session.is_some() || app.doc_view == DocView::Review;
    let segments: Vec<El> = options
        .into_iter()
        .chain(reviewing.then_some((DocView::Review, "review", "Review", &crate::icons::DIFF)))
        .map(|(v, id, name, icon)| {
            let key = format!("doc-view-{id}");
            let on = app.doc_view == v;
            ui::icon_segment(t, "doc-view", &key, icon, name, on, move |app, _| show(app, v))
        })
        .collect();
    ui::segmented(t, "doc-view", "Document view", segments)
}

fn other_view(app: &App, ed: &Editor) -> El {
    let body = match app.doc_view {
        DocView::Write => return el(),
        DocView::Markdown => col().w_full().h_full().items_center().child(crate::source::view(app)),
        DocView::Review => col().w_full().items_center().child(crate::collab::review_view(app)),
        DocView::Board => crate::board::view(app),
        DocView::Map => col().w_full().h_full().padding(24.0).child(crate::maps::for_document(app, &ed.id)),
        DocView::Notes => row()
            .w_full()
            .padding(24.0)
            .gap(24.0)
            .items_start()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(12.0)
                    .child(text("Knowledge").font(ui::HEADING).color(app.theme.text1))
                    .child(crate::collect::knowledge_panel(app, Some(&ed.id))),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(12.0)
                    .child(text("Links").font(ui::HEADING).color(app.theme.text1))
                    .child(crate::collect::links_panel(app, Some(&ed.id))),
            ),
    };
    let scrolls = matches!(app.doc_view, DocView::Notes | DocView::Markdown | DocView::Review);
    let holder = col().key("doc-view-body").instant_changes().grow(1.0).min_w(0.0).h_full();
    if scrolls { holder.scroll(rune::ScrollSpec { stick_bottom: false }).child(body) } else { holder.child(body) }
}

pub fn view(app: &App, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let t = &app.theme;
    let Some(ed) = &app.editor else {
        return col().w_full().h_full().fill(t.main);
    };
    if app.doc_view != DocView::Write {
        let mut middle = row().key("editor-middle").w_full().grow(1.0).min_h(0.0).child(other_view(app, ed));
        if app.show_assistant && app.width > 1040.0 {
            middle = middle.child(assistant::view(app, cx));
        }
        let editor = col().key("editor").w_full().h_full().fill(crate::backgrounds::surface(app, t.main));
        return editor.child(topbar(app, ed)).child(middle);
    }
    let mut middle = row().key("editor-middle").w_full().grow(1.0).min_h(0.0);
    // At 1,040 points and below the panels cover the page edge instead of narrowing it.
    let overlay = app.width <= 1040.0;
    if app.show_sections && !overlay {
        middle = middle.child(sections(app, ed));
    }
    middle = middle.child(page(app, ed));
    if app.show_assistant && !overlay {
        middle = middle.child(assistant::view(app, cx));
    }
    if overlay && app.show_sections {
        middle = middle.child(sections(app, ed).absolute(0.0, 0.0));
    }
    if overlay && app.show_assistant {
        middle = middle.child(assistant::view(app, cx).absolute(app.width - app.panel_widths().1, 0.0));
    }
    let mut editor = col().key("editor").w_full().h_full().fill(crate::backgrounds::surface(app, t.main));
    if app.zen.is_none() {
        editor = editor.child(topbar(app, ed)).child(menu_bar(app, ed, layer)).child(toolbar(app, ed, layer));
    }
    layer.extend(crate::collab::caret_tag(app));
    push_editor_ghost(app, cx, layer);
    editor.child(middle)
}
