//! XLSX to Markdown, as MarkItDown does it: one `## SheetName` section per
//! worksheet holding a pipe table. MarkItDown reads each sheet into a pandas
//! DataFrame (first row is the header) and prints it, so cell values appear as
//! pandas shows them: a column with blanks and numbers shows its integers as
//! `40.0`, floats share one decimal count, blanks print `NaN` (`NaT` in a date
//! column), dates print as `2024-01-15`, and `*` and `_` are backslash-escaped.
//! [`table_markdown`] is that rendering, and the ODS reader feeds it too.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{Duration, NaiveDate, NaiveDateTime, Timelike};
use roxmltree::Node;

use super::failed;
use super::package::{self, child, children_named, is, py_float_repr, rel_attr, related, text_of};

/// One worksheet cell as pandas holds it after `read_excel`.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Cell {
    Empty,
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(String),
    DateTime(NaiveDateTime),
}

pub(super) fn to_markdown(path: &Path) -> Result<String, String> {
    let mut package = package::open(path)?;
    let root_rels = package::relationships(
        &package::entry_opt(&mut package, "_rels/.rels").unwrap_or_default(),
    );
    let workbook_part = related(&root_rels, "officeDocument")
        .map(|rel| package::resolve("", &rel.target))
        .unwrap_or_else(|| "xl/workbook.xml".to_string());
    let dir = package::parent_dir(&workbook_part).to_string();
    let workbook_xml = package::entry(&mut package, &workbook_part)
        .map_err(|error| failed(format!("not an Excel workbook: {error}")))?;
    let workbook = package::parse(&workbook_xml).map_err(failed)?;
    let rels = package::relationships(
        &package::entry_opt(&mut package, &package::rels_path(&workbook_part)).unwrap_or_default(),
    );
    let part_of = |suffix: &str, default: &str| {
        related(&rels, suffix).map_or_else(
            || default.to_string(),
            |rel| package::resolve(&dir, &rel.target),
        )
    };

    let shared = package::entry_opt(
        &mut package,
        &part_of("sharedStrings", "xl/sharedStrings.xml"),
    )
    .map(|xml| shared_strings(&xml))
    .unwrap_or_default();
    let dates = package::entry_opt(&mut package, &part_of("styles", "xl/styles.xml"))
        .map(|xml| date_styles(&xml))
        .unwrap_or_default();
    let epoch_1904 = workbook
        .descendants()
        .find(|node| is(*node, "workbookPr"))
        .and_then(|node| node.attribute("date1904"))
        .is_some_and(|value| value == "1" || value == "true");

    let mut sheets = Vec::new();
    for sheet in workbook.descendants().filter(|node| is(*node, "sheet")) {
        let Some(rel) = rel_attr(sheet, "id")
            .and_then(|id| rels.iter().find(|rel| rel.id == id))
            .filter(|rel| rel.kind.ends_with("/worksheet"))
        else {
            continue;
        };
        let xml =
            package::entry(&mut package, &package::resolve(&dir, &rel.target)).map_err(failed)?;
        let rows = read_sheet(&xml, &shared, &dates, epoch_1904).map_err(failed)?;
        sheets.push((
            sheet.attribute("name").unwrap_or_default().to_string(),
            rows,
        ));
    }
    Ok(sheets_markdown(sheets))
}

/// `## Name` and a table per sheet, as MarkItDown joins them.
pub(super) fn sheets_markdown(sheets: Vec<(String, Vec<Vec<Cell>>)>) -> String {
    let mut markdown = String::new();
    for (name, rows) in sheets {
        markdown.push_str(&format!("## {name}\n"));
        markdown.push_str(table_markdown(rows).trim());
        markdown.push_str("\n\n");
    }
    package::normalise(&markdown, false)
}

// ---------------------------------------------------------------------------
// Reading the package

fn shared_strings(xml: &str) -> Vec<String> {
    let Ok(document) = package::parse(xml) else {
        return Vec::new();
    };
    document
        .descendants()
        .filter(|node| is(*node, "si"))
        .map(rich_text)
        .collect()
}

/// The text of an `si` or `is` element: its `t` runs, not the phonetic ones.
fn rich_text(node: Node) -> String {
    node.descendants()
        .filter(|run| is(*run, "t") && !run.ancestors().any(|up| is(up, "rPh")))
        .map(text_of)
        .collect()
}

/// For each `cellXfs` entry, whether its number format shows dates.
fn date_styles(xml: &str) -> Vec<bool> {
    let Ok(document) = package::parse(xml) else {
        return Vec::new();
    };
    let custom: HashMap<u32, &str> = document
        .descendants()
        .filter(|node| is(*node, "numFmt"))
        .filter_map(|node| {
            Some((
                node.attribute("numFmtId")?.parse().ok()?,
                node.attribute("formatCode")?,
            ))
        })
        .collect();
    let Some(formats) = document.descendants().find(|node| is(*node, "cellXfs")) else {
        return Vec::new();
    };
    children_named(formats, "xf")
        .into_iter()
        .map(|xf| {
            let id: u32 = xf
                .attribute("numFmtId")
                .and_then(|id| id.parse().ok())
                .unwrap_or(0);
            matches!(id, 14..=22 | 45..=47) || custom.get(&id).is_some_and(|code| date_code(code))
        })
        .collect()
}

/// Whether a custom number format shows a date or time (openpyxl's test: a
/// `d`, `m`, `y`, `h` or `s` outside quotes, brackets and escapes).
fn date_code(code: &str) -> bool {
    let first = code.split(';').next().unwrap_or_default();
    let mut chars = first.chars();
    while let Some(c) = chars.next() {
        match c {
            '[' => {
                for inner in chars.by_ref() {
                    if inner == ']' {
                        break;
                    }
                }
            }
            '"' => {
                for inner in chars.by_ref() {
                    if inner == '"' {
                        break;
                    }
                }
            }
            '\\' | '_' | '*' => {
                chars.next();
            }
            other if "dmhysDMHYS".contains(other) => return true,
            _ => {}
        }
    }
    false
}

fn read_sheet(
    xml: &str,
    shared: &[String],
    dates: &[bool],
    epoch_1904: bool,
) -> Result<Vec<Vec<Cell>>, String> {
    let document = package::parse(xml)?;
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    let mut next_row = 1;
    for row in document.descendants().filter(|node| is(*node, "row")) {
        let number = row
            .attribute("r")
            .and_then(|r| r.parse::<usize>().ok())
            .unwrap_or(next_row);
        next_row = number + 1;
        let mut next_column = 0;
        for cell in children_named(row, "c") {
            let column = cell
                .attribute("r")
                .and_then(column_index)
                .unwrap_or(next_column);
            next_column = column + 1;
            let value = cell_value(cell, shared, dates, epoch_1904);
            if value == Cell::Empty || number == 0 || number > 1_048_576 || column >= 16_384 {
                continue;
            }
            if rows.len() < number {
                rows.resize_with(number, Vec::new);
            }
            let target = &mut rows[number - 1];
            if target.len() <= column {
                target.resize(column + 1, Cell::Empty);
            }
            target[column] = value;
        }
    }
    Ok(rows)
}

/// The zero-based column of a reference such as `AB12`.
fn column_index(reference: &str) -> Option<usize> {
    let letters: Vec<u8> = reference
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .collect();
    if letters.is_empty() {
        return None;
    }
    let index = letters.iter().fold(0usize, |acc, letter| {
        acc * 26 + (letter.to_ascii_uppercase() - b'A' + 1) as usize
    });
    Some(index - 1)
}

fn cell_value(cell: Node, shared: &[String], dates: &[bool], epoch_1904: bool) -> Cell {
    let value = child(cell, "v").map(text_of);
    let text = |text: String| Cell::Text(text);
    match cell.attribute("t").unwrap_or("n") {
        "s" => value
            .and_then(|index| index.trim().parse::<usize>().ok())
            .and_then(|index| shared.get(index))
            .map_or(Cell::Empty, |text| Cell::Text(text.clone())),
        "inlineStr" => child(cell, "is").map_or(Cell::Empty, |node| text(rich_text(node))),
        "str" => value.map_or(Cell::Empty, text),
        "b" => value.map_or(Cell::Empty, |value| Cell::Bool(value.trim() == "1")),
        "e" => Cell::Empty,
        "d" => value.map_or(Cell::Empty, |value| {
            parse_iso(value.trim()).map_or(Cell::Text(value), Cell::DateTime)
        }),
        _ => {
            let Some(number) = value.as_deref().and_then(number_cell) else {
                return Cell::Empty;
            };
            let is_date = cell
                .attribute("s")
                .and_then(|style| style.parse::<usize>().ok())
                .and_then(|style| dates.get(style))
                .copied()
                .unwrap_or(false);
            match (is_date, &number) {
                (true, Cell::Int(serial)) => serial_cell(*serial as f64, epoch_1904),
                (true, Cell::Float(serial)) => serial_cell(*serial, epoch_1904),
                _ => number,
            }
        }
    }
}

/// A number as pandas shows it: integral values are ints.
pub(super) fn number_cell(text: &str) -> Option<Cell> {
    let text = text.trim();
    if let Ok(int) = text.parse::<i64>() {
        return Some(Cell::Int(int));
    }
    let float: f64 = text.parse().ok()?;
    if !float.is_finite() {
        return None;
    }
    Some(if float.fract() == 0.0 && float.abs() < 9.0e18 {
        Cell::Int(float as i64)
    } else {
        Cell::Float(float)
    })
}

/// An Excel serial date as openpyxl converts it: below one it is a time of day
/// (shown as text), otherwise a datetime; the 1900 system counts a phantom leap day.
fn serial_cell(serial: f64, epoch_1904: bool) -> Cell {
    if !(0.0..2_958_466.0).contains(&serial) {
        return number_cell(&serial.to_string()).unwrap_or(Cell::Empty);
    }
    if serial < 1.0 {
        let seconds = (serial * 86_400.0).round() as u32;
        return Cell::Text(format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        ));
    }
    let serial = if !epoch_1904 && serial < 60.0 {
        serial + 1.0
    } else {
        serial
    };
    let base = if epoch_1904 {
        NaiveDate::from_ymd_opt(1904, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(1899, 12, 30)
    };
    let days = serial.floor();
    let millis = ((serial - days) * 86_400_000.0).round() as i64;
    base.and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|start| start + Duration::days(days as i64) + Duration::milliseconds(millis))
        .map_or(Cell::Empty, Cell::DateTime)
}

/// `2024-01-15` or `2024-01-15T09:30:00` (an ISO cell, `t="d"`).
pub(super) fn parse_iso(text: &str) -> Option<NaiveDateTime> {
    let text = text.trim_end_matches('Z');
    NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f"))
        .ok()
        .or_else(|| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
        })
}

// ---------------------------------------------------------------------------
// Rendering as pandas does

/// The pipe table of a sheet: row one is the header, the rest are data.
pub(super) fn table_markdown(rows: Vec<Vec<Cell>>) -> String {
    let rows = trim_grid(rows);
    let width = rows.first().map_or(0, Vec::len);
    if width == 0 {
        return String::new();
    }
    let header = header_names(&rows[0]);
    let columns: Vec<Vec<String>> = (0..width)
        .map(|column| {
            let cells: Vec<Cell> = rows[1..].iter().map(|row| row[column].clone()).collect();
            render_column(&cells)
        })
        .collect();
    let line = |cells: Vec<&str>| {
        let cells: Vec<String> = cells.into_iter().map(markdown_cell).collect();
        format!("| {} |", cells.join(" | "))
    };
    let mut lines = vec![
        line(header.iter().map(String::as_str).collect()),
        line(vec!["---"; width]),
    ];
    for index in 0..rows.len() - 1 {
        lines.push(line(
            columns
                .iter()
                .map(|column| column[index].as_str())
                .collect(),
        ));
    }
    lines.join("\n")
}

/// pandas drops trailing blank cells and rows, then pads the rest to one width.
fn trim_grid(mut rows: Vec<Vec<Cell>>) -> Vec<Vec<Cell>> {
    let blank = |cell: &Cell| match cell {
        Cell::Empty => true,
        Cell::Text(text) => text.is_empty(),
        _ => false,
    };
    for row in &mut rows {
        while row.last().is_some_and(blank) {
            row.pop();
        }
    }
    while rows.last().is_some_and(Vec::is_empty) {
        rows.pop();
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    for row in &mut rows {
        row.resize(width, Cell::Empty);
    }
    rows
}

/// Column names as pandas makes them: blanks are `Unnamed: N`, repeats `name.1`.
fn header_names(row: &[Cell]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut names = Vec::new();
    for (index, cell) in row.iter().enumerate() {
        let base = match cell {
            Cell::Empty => format!("Unnamed: {index}"),
            Cell::Text(text) if text.is_empty() => format!("Unnamed: {index}"),
            other => python_str(other),
        };
        let mut name = base.clone();
        while used.contains(&name) {
            let count = seen.entry(base.clone()).or_insert(0);
            *count += 1;
            name = format!("{base}.{count}");
        }
        used.insert(name.clone());
        names.push(name);
    }
    names
}

/// A cell the way HTML-to-Markdown leaves it: one line, `\n` written out, and
/// `*`, `_` and `|` escaped.
fn markdown_cell(text: &str) -> String {
    text.replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('*', "\\*")
        .replace('_', "\\_")
        .replace('|', "\\|")
}

/// `str(value)` for a value held in an object column.
fn python_str(cell: &Cell) -> String {
    match cell {
        Cell::Empty => "NaN".to_string(),
        Cell::Int(value) => value.to_string(),
        Cell::Float(value) => py_float_repr(*value),
        Cell::Bool(true) => "True".to_string(),
        Cell::Bool(false) => "False".to_string(),
        Cell::Text(text) => text.clone(),
        Cell::DateTime(value) => value.format("%Y-%m-%d %H:%M:%S").to_string(),
    }
}

/// Strings pandas reads as missing values.
fn is_missing(text: &str) -> bool {
    matches!(
        text,
        "" | "#N/A"
            | "#N/A N/A"
            | "#NA"
            | "-1.#IND"
            | "-1.#QNAN"
            | "-NaN"
            | "-nan"
            | "1.#IND"
            | "1.#QNAN"
            | "<NA>"
            | "N/A"
            | "NA"
            | "NULL"
            | "NaN"
            | "None"
            | "n/a"
            | "nan"
            | "null"
    )
}

/// A text cell pandas converts to a number when the whole column allows it.
fn numeric_text(text: &str) -> Option<Cell> {
    let trimmed = text.trim();
    let plausible = !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
        && trimmed.chars().any(|c| c.is_ascii_digit());
    if plausible {
        number_cell(trimmed)
    } else {
        None
    }
}

/// The display strings of one data column, typed the way pandas infers it.
fn render_column(cells: &[Cell]) -> Vec<String> {
    let mut cells: Vec<Cell> = cells
        .iter()
        .map(|cell| match cell {
            Cell::Text(text) if is_missing(text) => Cell::Empty,
            other => other.clone(),
        })
        .collect();
    let texts: Vec<&String> = cells
        .iter()
        .filter_map(|cell| match cell {
            Cell::Text(text) => Some(text),
            _ => None,
        })
        .collect();
    let numbers_only = !texts.is_empty()
        && cells.iter().all(|cell| match cell {
            Cell::Text(text) => numeric_text(text).is_some(),
            Cell::DateTime(_) => false,
            _ => true,
        });
    let booleans_only = !texts.is_empty()
        && cells.iter().all(|cell| match cell {
            Cell::Text(text) => matches!(
                text.as_str(),
                "True" | "TRUE" | "true" | "False" | "FALSE" | "false"
            ),
            Cell::Empty => true,
            _ => false,
        });
    if numbers_only {
        for cell in &mut cells {
            if let Cell::Text(text) = cell {
                *cell = numeric_text(text).unwrap_or(Cell::Empty);
            }
        }
    } else if booleans_only {
        for cell in &mut cells {
            if let Cell::Text(text) = cell {
                *cell = Cell::Bool(text.starts_with(['T', 't']));
            }
        }
    }

    let present = |cell: &&Cell| **cell != Cell::Empty;
    let any_missing = cells.iter().any(|cell| *cell == Cell::Empty);
    if !cells.iter().any(|cell| *cell != Cell::Empty) {
        return vec!["NaN".to_string(); cells.len()];
    }
    let all_bool = cells
        .iter()
        .filter(present)
        .all(|c| matches!(c, Cell::Bool(_)));
    let all_number = cells
        .iter()
        .filter(present)
        .all(|c| matches!(c, Cell::Int(_) | Cell::Float(_) | Cell::Bool(_)));
    let all_date = cells
        .iter()
        .filter(present)
        .all(|c| matches!(c, Cell::DateTime(_)));

    if all_bool && !any_missing {
        return cells.iter().map(python_str).collect();
    }
    if all_number {
        let as_float = |cell: &Cell| match cell {
            Cell::Int(value) => Some(*value as f64),
            Cell::Float(value) => Some(*value),
            Cell::Bool(value) => Some(f64::from(u8::from(*value))),
            _ => None,
        };
        let floats =
            any_missing || all_bool || cells.iter().any(|cell| matches!(cell, Cell::Float(_)));
        if !floats {
            return cells
                .iter()
                .map(|cell| as_float(cell).map_or(String::new(), |v| (v as i64).to_string()))
                .collect();
        }
        return float_column(&cells.iter().map(as_float).collect::<Vec<_>>());
    }
    if all_date {
        let dates: Vec<&NaiveDateTime> = cells
            .iter()
            .filter_map(|cell| match cell {
                Cell::DateTime(value) => Some(value),
                _ => None,
            })
            .collect();
        let midnight = dates
            .iter()
            .all(|value| value.num_seconds_from_midnight() == 0);
        return cells
            .iter()
            .map(|cell| match cell {
                Cell::DateTime(value) if midnight => value.format("%Y-%m-%d").to_string(),
                Cell::DateTime(value) => value.format("%Y-%m-%d %H:%M:%S").to_string(),
                _ => "NaT".to_string(),
            })
            .collect();
    }
    cells.iter().map(python_str).collect()
}

/// A float column the way pandas prints it: one shared decimal count (at most
/// six), or scientific notation when a value is tiny or the numbers are long.
fn float_column(values: &[Option<f64>]) -> Vec<String> {
    let present: Vec<f64> = values.iter().flatten().copied().collect();
    let decimals = present
        .iter()
        .map(|value| {
            let fixed = format!("{value:.6}");
            let fraction = fixed.split_once('.').map_or("", |(_, fraction)| fraction);
            fraction.trim_end_matches('0').len()
        })
        .max()
        .unwrap_or(1)
        .max(1);
    let small = present
        .iter()
        .any(|value| *value != 0.0 && value.abs() < 1e-6);
    let large = present.iter().any(|value| value.abs() > 1e6);
    let too_long = present
        .iter()
        .any(|value| format!("{:.*}", decimals, value.abs()).len() > 12);
    let scientific = small || (large && too_long);
    values
        .iter()
        .map(|value| match value {
            None => "NaN".to_string(),
            Some(value) if scientific => package::exponent_form(&format!("{value:.6e}")),
            Some(value) => format!("{value:.decimals$}"),
        })
        .collect()
}
