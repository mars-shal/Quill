//! Tests for the zipped-XML formats. The `.md` files beside each fixture are
//! what the real MarkItDown (0.1.8, with python-pptx 1.0.2, pandas 3.1.1)
//! printed for it; fixtures were made with python-pptx, openpyxl and
//! xlsxwriter, and the EPUB and OpenDocument files by hand.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::xlsx::{table_markdown, Cell};
use super::{to_markdown, Converted};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/convert")
        .join(name)
}

fn markdown(path: &Path) -> String {
    match to_markdown(path) {
        Ok(Converted::Markdown(text)) => text,
        other => panic!("expected Markdown for {}, got {other:?}", path.display()),
    }
}

fn recorded(name: &str) -> String {
    std::fs::read_to_string(fixture(&format!("{name}.md"))).expect("recorded MarkItDown output")
}

#[test]
fn pptx_matches_markitdown_exactly() {
    assert_eq!(markdown(&fixture("deck.pptx")), recorded("deck.pptx"));
}

#[test]
fn xlsx_matches_markitdown_exactly() {
    for name in ["inline.xlsx", "formula.xlsx"] {
        assert_eq!(markdown(&fixture(name)), recorded(name), "{name}");
    }
}

/// MarkItDown leaves a `|` inside a cell bare (which breaks the table) and
/// prints an empty sheet as a stray `|` row; here the pipe is escaped and an
/// empty sheet is just its heading. Everything else is identical.
#[test]
fn xlsx_workbook_matches_markitdown_apart_from_pipes_and_empty_sheets() {
    let expected = recorded("book.xlsx")
        .replace("a|b", "a\\|b")
        .replace("## Empty\n|\n|  |\n", "## Empty\n");
    assert_eq!(markdown(&fixture("book.xlsx")), expected);
}

/// The HTML converter here writes `-` bullets and keeps a Markdown hard break
/// (two trailing spaces); MarkItDown writes `*` and strips them. Same text otherwise.
#[test]
fn epub_matches_markitdown_apart_from_bullets_and_hard_breaks() {
    let text = markdown(&fixture("book.epub"))
        .replace("- First", "* First")
        .replace("- Second", "* Second")
        .replace("  \n", "\n");
    assert_eq!(text, recorded("book.epub"));
}

#[test]
fn epub_reads_the_spine_in_order_and_skips_what_is_not_there() {
    let text = markdown(&fixture("book.epub"));
    let positions: Vec<usize> = ["Chapter One", "Chapter Two", "Chapter Three"]
        .iter()
        .map(|heading| text.find(heading).expect(heading))
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{text}");
    assert!(
        !text.contains("Contents"),
        "navigation is not in the spine: {text}"
    );
}

// MarkItDown has no OpenDocument converter, so these pin the layout chosen
// for ODF: the HTML converter for text, the XLSX table for sheets, the PPTX
// layout for slides.

#[test]
fn odt_keeps_headings_emphasis_links_lists_and_tables() {
    assert_eq!(
        markdown(&fixture("doc.odt")),
        "# Field guide\n\n\
         Some **bold** and *italic* text, see [the docs](https://example.com/docs).  \n\
         Next line end\n\n\
         ## Lists\n\n\
         - First point\n- Second point\n  - Nested\n\n\
         | Feature | Value |\n| --- | --- |\n| Gain | 40 |\n\n\
         Closing paragraph."
    );
}

#[test]
fn ods_prints_each_sheet_as_a_pandas_style_table() {
    assert_eq!(
        markdown(&fixture("sheet.ods")),
        "## Sales\n\
         | Region | Units | Price | Closed |\n| --- | --- | --- | --- |\n\
         | North | 40.0 | 1.5 | 2024-01-15 00:00:00 |\n\
         | South | NaN | NaN | True |\n\n\
         ## Second\n\
         | Only\\ntwo lines |\n| --- |"
    );
}

#[test]
fn odp_prints_slides_like_pptx() {
    assert_eq!(
        markdown(&fixture("deck.odp")),
        "<!-- Slide number: 1 -->\n# Quarterly review\nRevenue grew 12%\nChurn fell\n\n\
         ### Notes:\nMention pricing.\n\n\
         <!-- Slide number: 2 -->\n# Numbers\n\
         | Region | Units |\n| --- | --- |\n| North | 40 |"
    );
}

fn rows(cells: Vec<Vec<Cell>>) -> String {
    table_markdown(cells)
}

fn text(value: &str) -> Cell {
    Cell::Text(value.to_string())
}

#[test]
fn spreadsheet_cells_print_as_pandas_prints_them() {
    // Probed against pandas 3.1.1: numeric strings become numbers, "true" and
    // "false" strings become booleans, NA strings are NaN, bool+int is int.
    let table = rows(vec![
        vec![text("a"), text("b"), text("c"), text("d"), text("e")],
        vec![
            text("01234"),
            text("true"),
            text("1"),
            text("NA"),
            text(" pad "),
        ],
        vec![text("5"), text("false"), text("x"), text("n/a"), text("x ")],
    ]);
    assert_eq!(
        table,
        "| a | b | c | d | e |\n| --- | --- | --- | --- | --- |\n\
         | 1234 | True | 1 | NaN | pad |\n| 5 | False | x | NaN | x |"
    );
    let table = rows(vec![
        vec![text("a"), text("b"), text("c")],
        vec![Cell::Int(1), Cell::Bool(true), Cell::Int(1)],
        vec![Cell::Bool(true), Cell::Int(2), text("x")],
    ]);
    assert_eq!(
        table,
        "| a | b | c |\n| --- | --- | --- |\n| 1 | 1 | 1 |\n| 1 | 2 | x |"
    );
}

#[test]
fn spreadsheet_floats_share_decimals_and_switch_to_scientific_like_pandas() {
    let table = rows(vec![
        vec![
            text("big"),
            text("small"),
            text("huge"),
            text("tiny"),
            text("neg"),
            text("mix"),
        ],
        vec![
            Cell::Float(1234567.891),
            Cell::Float(0.00001),
            Cell::Float(123456789012.5),
            Cell::Float(1e-7),
            Cell::Float(-2.5),
            Cell::Int(1),
        ],
        vec![
            Cell::Float(2.5),
            Cell::Float(0.5),
            Cell::Float(1.5),
            Cell::Float(2.5),
            Cell::Int(-3),
            Cell::Float(1234567.5),
        ],
    ]);
    assert_eq!(
        table,
        "| big | small | huge | tiny | neg | mix |\n| --- | --- | --- | --- | --- | --- |\n\
         | 1234567.891 | 0.00001 | 1.234568e+11 | 1.000000e-07 | -2.5 | 1.0 |\n\
         | 2.500 | 0.50000 | 1.500000e+00 | 2.500000e+00 | -3.0 | 1234567.5 |"
    );
}

#[test]
fn spreadsheet_blank_header_and_repeated_names_follow_pandas() {
    let table = rows(vec![
        vec![text("id"), text("id"), Cell::Empty, Cell::Float(2.5)],
        vec![Cell::Int(1), Cell::Int(2), Cell::Int(3), Cell::Int(4)],
    ]);
    assert_eq!(
        table,
        "| id | id.1 | Unnamed: 2 | 2.5 |\n| --- | --- | --- | --- |\n| 1 | 2 | 3 | 4 |"
    );
    assert_eq!(rows(vec![vec![Cell::Empty; 3]]), "");
}

fn zip_of(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(&mut buffer);
    for (name, body) in parts {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("start part");
        writer.write_all(body.as_bytes()).expect("write part");
    }
    writer.finish().expect("finish zip");
    buffer.into_inner()
}

#[test]
fn corrupt_or_wrong_packages_are_errors() {
    let dir = tempfile::tempdir().expect("temp dir");
    let empty_zip = zip_of(&[("readme.txt", "not a document")]);
    for extension in ["pptx", "xlsx", "epub", "odt", "ods", "odp"] {
        let garbage = dir.path().join(format!("garbage.{extension}"));
        std::fs::write(&garbage, b"this is not a zip").expect("write");
        let error = to_markdown(&garbage).expect_err(extension);
        assert!(
            error.starts_with("conversion failed: "),
            "{extension}: {error}"
        );

        let hollow = dir.path().join(format!("hollow.{extension}"));
        std::fs::write(&hollow, &empty_zip).expect("write");
        let error = to_markdown(&hollow).expect_err(extension);
        assert!(
            error.starts_with("conversion failed: "),
            "{extension}: {error}"
        );
    }
}

#[test]
fn packages_with_no_text_are_an_error() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sheet = zip_of(&[
        (
            "xl/workbook.xml",
            "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheets/></workbook>",
        ),
    ]);
    let path = dir.path().join("blank.xlsx");
    std::fs::write(&path, sheet).expect("write");
    assert_eq!(
        to_markdown(&path),
        Err("conversion produced no text".to_string())
    );
}

#[test]
fn legacy_binary_formats_stay_with_the_sidecar() {
    for name in ["old.xls", "old.ppt", "old.doc", "old.rtf", "old.pages"] {
        assert_eq!(
            to_markdown(Path::new(name)),
            Ok(Converted::Unsupported),
            "{name}"
        );
    }
}
