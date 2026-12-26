//! The formatting toolbar, grouped as Word's Home tab is: Styles, Font, Paragraph and
//! Insert. Icon buttons stand where an icon reads better than letters, every button has a
//! tooltip with its shortcut and a focus ring, and the whole row scrolls sideways when the
//! window is narrower than it. The font colour and highlight buttons are split buttons: the
//! face applies the last colour again, the caret opens the palette.

use rune_kit::{Kit, Placement, Popover};

use super::*;
use crate::icons;

/// Word's line spacings: the label, and the `lineHeight` TipTap's LineHeight stores.
const SPACINGS: [(&str, &str); 4] = [("1.0", "1"), ("1.15", "1.15"), ("1.5", "1.5"), ("2.0", "2")];

/// A shortcut as keycaps for the platform: `["Mod", "Shift", "X"]` is `Ctrl Shift X`, or
/// `⌘ ⇧ X` on macOS.
fn keycaps(keys: &[&str]) -> Vec<String> {
    keys.iter()
        .map(|k| match (*k, cfg!(target_os = "macos")) {
            ("Mod", true) => "⌘".to_string(),
            ("Mod", false) => "Ctrl".to_string(),
            ("Shift", true) => "⇧".to_string(),
            ("Alt", true) => "⌥".to_string(),
            (k, _) => k.to_string(),
        })
        .collect()
}

/// `el` with its shortcut drawn after its tooltip.
fn keyed(el: El, keys: &[&str]) -> El {
    if keys.is_empty() { el } else { el.help_keys(keycaps(keys)) }
}

/// A square icon button, `on` while what it sets is in force.
fn icon_tool(
    t: &Theme,
    key: &str,
    icon: &'static rune::Icon,
    help: &str,
    keys: &[&str],
    on: bool,
    press: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    keyed(ui::icon_toggle(t, key, icon, help, on, press).help_above().help_delay(0.0), keys)
}

/// A button of letters, as the toolbar has always had.
fn text_tool(
    t: &Theme,
    (key, label, help): (&str, &str, &str),
    keys: &[&str],
    on: bool,
    press: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    keyed(ui::tool(t, key, label, help, on, press), keys)
}

/// A hairline between the toolbar's groups.
fn divider(t: &Theme) -> El {
    row().px(6.0).center_y().a11y_hidden().child(el().w(1.0).h(20.0).fill(t.border))
}

fn group(label: &str) -> El {
    row().role("group").label(label).gap(2.0).center_y()
}

/// A split button: its face applies again what it last applied, and its caret opens the
/// picker. `id` names the face; the caret is `{id}-menu` and the whole `{id}-split`.
fn split_button(
    t: &Theme,
    id: &str,
    face: El,
    (help, menu_help): (&str, &str),
    keys: &[&str],
    open: bool,
    (again, which): (impl Fn(&mut App, &mut Tx) + 'static, Picker),
) -> El {
    let main = row()
        .key(id)
        .role("button")
        .label(help)
        .focusable(true)
        .size(28.0, 28.0)
        .center()
        .radius(3.0)
        .hover(t.hover)
        .press(t.active)
        .focus_ring(2.0, 1.0, t.focus)
        .help(help)
        .help_above()
        .help_delay(0.0)
        .pressable(again)
        .child(face);
    let caret = row()
        .key(format!("{id}-menu"))
        .role("button")
        .label(menu_help)
        .checked(open)
        .focusable(true)
        .size(16.0, 28.0)
        .center()
        .radius(3.0)
        .fill(if open { t.active } else { rune::Color::TRANSPARENT })
        .hover(t.hover)
        .press(t.active)
        .focus_ring(2.0, 1.0, t.focus)
        .help(menu_help)
        .help_above()
        .help_delay(0.0)
        .pressable(move |app: &mut App, _| toggle_picker(app, which))
        .child(rune::icon(&icons::CARET_DOWN, 10.0).color(t.text2).a11y_hidden());
    row().key(format!("{id}-split")).role("group").label(help).center_y().child(keyed(main, keys)).child(caret)
}

/// Mounts `body` as the popover of `which` under the element keyed `anchor`.
fn picker(app: &App, ed: &Editor, (which, anchor): (Picker, &str), width: f32, body: El, layer: &mut Vec<El>) {
    Popover::new(format!("{anchor}-popover"))
        .anchor_key(anchor)
        .placement(Placement::BottomStart)
        .padding(10.0)
        .width(width)
        .child(body)
        .open(ed.picker == Some(which))
        .close_on_escape(true)
        .focus_return(false)
        .on_close(move |app: &mut App| {
            if let Some(ed) = app.editor.as_mut().filter(|e| e.picker == Some(which)) {
                ed.picker = None;
            }
        })
        .build_overlay(&Kit::neutral(app.theme.dark), layer);
}

fn caption(t: &Theme, label: &str) -> El {
    text(label.to_string()).font(ui::SMALL).color(t.text2)
}

/// One colour of a palette.
fn swatch(
    t: &Theme,
    key: String,
    (hex, name): (&str, &str),
    chosen: bool,
    press: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(name.to_string())
        .checked(chosen)
        .focusable(true)
        .size(20.0, 20.0)
        .radius(3.0)
        .fill(crate::theme::css(hex).unwrap_or(t.prose))
        .border(if chosen { 2.0 } else { 1.0 }, if chosen { t.focus } else { t.border_strong })
        .hover(crate::theme::css(hex).unwrap_or(t.prose))
        .focus_ring(2.0, 1.0, t.focus)
        .help(name.to_string())
        .pressable(press)
}

/// A row of palette swatches, `at` giving each one's key.
fn swatch_row(
    t: &Theme,
    colours: &[(String, String)],
    chosen: Option<&str>,
    at: impl Fn(usize) -> String,
    press: impl Fn(&mut App, &mut Tx, &str) + Clone + 'static,
) -> El {
    let mut line = row().gap(2.0);
    for (i, (hex, name)) in colours.iter().enumerate() {
        let (value, go) = (hex.clone(), press.clone());
        line =
            line.child(swatch(t, at(i), (hex, name), chosen == Some(hex.as_str()), move |app, tx| go(app, tx, &value)));
    }
    line
}

fn pairs(colours: &[(&str, &str)]) -> Vec<(String, String)> {
    colours.iter().map(|(h, n)| (h.to_string(), n.to_string())).collect()
}

fn recents(colours: &[String]) -> Vec<(String, String)> {
    colours.iter().map(|c| (c.clone(), c.clone())).collect()
}

/// A full-width row of a popover with `glyph` before its `label`.
fn choice(t: &Theme, key: &str, glyph: El, label: &str, on: bool, press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .checked(on)
        .focusable(true)
        .w_full()
        .h(28.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(3.0)
        .fill(if on { t.active } else { rune::Color::TRANSPARENT })
        .hover(t.hover)
        .focus_ring(2.0, 1.0, t.focus)
        .pressable(press)
        .child(glyph)
        .child(text(label.to_string()).font(ui::SMALL).color(t.text1).a11y_hidden())
}

/// Font Color's palette: Automatic, the theme colours with their tints and shades, the
/// standard colours, the colours used last, and a hex field.
fn colour_body(app: &App, ed: &Editor, current: Option<&str>) -> El {
    let t = &app.theme;
    let auto = row()
        .size(16.0, 16.0)
        .center()
        .radius(3.0)
        .border(1.0, t.border_strong)
        .a11y_hidden()
        .child(text("A").font(ui::SMALL).color(t.prose));
    let mut body = col()
        .gap(6.0)
        .child(choice(t, "colour-auto", auto, "Automatic", current.is_none(), |app, tx| set_colour(app, tx, None)));
    body = body.child(caption(t, "Theme colours"));
    let mut grid = col().gap(2.0);
    for (r, line) in palette::theme_grid().iter().enumerate() {
        grid = grid.child(swatch_row(
            t,
            line,
            current,
            move |c| format!("colour-theme-{r}-{c}"),
            |app, tx, hex| set_colour(app, tx, Some(hex)),
        ));
    }
    body = body.child(grid).child(caption(t, "Standard colours")).child(swatch_row(
        t,
        &pairs(&palette::STANDARD),
        current,
        |i| format!("colour-standard-{i}"),
        |app, tx, hex| set_colour(app, tx, Some(hex)),
    ));
    if !app.inks.recent_text.is_empty() {
        body = body.child(caption(t, "Recent colours")).child(swatch_row(
            t,
            &recents(&app.inks.recent_text),
            current,
            |i| format!("colour-recent-{i}"),
            |app, tx, hex| set_colour(app, tx, Some(hex)),
        ));
    }
    let preview = palette::parse_hex(&ed.colour.text).and_then(|c| crate::theme::css(&c)).unwrap_or(t.prose);
    body.child(caption(t, "More colours")).child(
        row()
            .gap(8.0)
            .center_y()
            .child(el().size(20.0, 20.0).radius(3.0).border(1.0, t.border_strong).fill(preview).a11y_hidden())
            .child(
                rune_kit::TextInput::new(&ed.colour)
                    .label("Text colour (hex), press Enter to apply")
                    .placeholder("#1A1A1A")
                    .width(Some(120.0))
                    .on_edit(|app: &mut App| match app.editor.as_mut() {
                        Some(ed) => &mut ed.colour,
                        None => &mut app.scratch,
                    })
                    .on_submit(apply_colour)
                    .build(&rune_kit::Kit::neutral(app.theme.dark))
                    .key("fmt-colour-hex"),
            ),
    )
}

/// Text Highlight Color's palette: No Colour, Word's highlight colours, the tags' colours
/// and the colours used last.
fn highlight_body(app: &App, current: Option<&str>) -> El {
    let t = &app.theme;
    let none = el().size(16.0, 16.0).radius(3.0).border(1.0, t.border_strong).a11y_hidden();
    let mut body =
        col().gap(6.0).child(choice(t, "highlight-none", none, "No colour", current.is_none(), |app, tx| {
            set_highlight(app, tx, None)
        }));
    let all = pairs(&palette::HIGHLIGHT);
    body = body.child(caption(t, "Highlight colours"));
    let mut grid = col().gap(2.0);
    for (r, chunk) in all.chunks(8).enumerate() {
        grid = grid.child(swatch_row(
            t,
            chunk,
            current,
            move |c| format!("highlight-swatch-{}", r * 8 + c),
            |app, tx, hex| set_highlight(app, tx, Some(hex)),
        ));
    }
    let tags = pairs(&HIGHLIGHTS);
    body = body.child(grid).child(caption(t, "Writing tags")).child(swatch_row(
        t,
        &tags,
        current,
        |i| format!("highlight-tag-{i}"),
        |app, tx, hex| set_highlight(app, tx, Some(hex)),
    ));
    if !app.inks.recent_highlight.is_empty() {
        body = body.child(caption(t, "Recent colours")).child(swatch_row(
            t,
            &recents(&app.inks.recent_highlight),
            current,
            |i| format!("highlight-recent-{i}"),
            |app, tx, hex| set_highlight(app, tx, Some(hex)),
        ));
    }
    body
}

fn case_body(t: &Theme) -> El {
    let mut body = col().gap(2.0);
    for case in Case::ALL {
        body = body
            .child(choice(t, case.key(), el().w(0.0), case.label(), false, move |app, tx| change_case(app, tx, case)));
    }
    body
}

fn spacing_body(t: &Theme, current: Option<&str>) -> El {
    let same = |value: &str| current.and_then(|c| c.parse::<f32>().ok()) == value.parse::<f32>().ok();
    let mut body = col().gap(2.0);
    for (label, value) in SPACINGS {
        let glyph = rune::icon(&icons::CHECK, 12.0).color(if same(value) { t.text1 } else { rune::Color::TRANSPARENT });
        body = body.child(choice(
            t,
            &format!("spacing-{label}"),
            glyph.a11y_hidden(),
            label,
            same(value),
            move |app, tx| set_line_height(app, tx, Some(value)),
        ));
    }
    let glyph =
        rune::icon(&icons::CHECK, 12.0).color(if current.is_none() { t.text1 } else { rune::Color::TRANSPARENT });
    body.child(choice(t, "spacing-default", glyph.a11y_hidden(), "Default", current.is_none(), |app, tx| {
        set_line_height(app, tx, None)
    }))
}

pub(super) fn toolbar(app: &App, ed: &Editor, layer: &mut Vec<El>) -> El {
    let t = &app.theme;
    let focused = ed.focused_run();
    let has = |m: Mark| focused.is_some_and(|(e, _)| e.has_mark(&m));
    let block = focused.map(|(e, _)| e.current_block());
    let heading = focused.and_then(|(e, seg)| {
        let caret = e.range().0;
        let (line, _) = flow::line_at(&seg.lines, caret)?;
        match seg.lines.get(line)?.kind {
            Kind::Heading(l) => Some(l),
            _ => None,
        }
    });
    let (font, size) = focused
        .map(|(e, seg)| {
            let stored = ed.pending_style.as_ref().filter(|p| e.range() == (p.caret, p.caret)).map(|p| p.style.clone());
            current_font(&stored.unwrap_or_else(|| caret_style(seg, e)))
        })
        .unwrap_or_else(|| ("Arial".into(), "12".into()));
    let touched = focused.and_then(|(e, seg)| touched_lines(seg, e).first().map(|&l| (seg, l)));
    let align = touched.map(|(seg, l)| alignment_of(seg, l).to_string()).unwrap_or_else(|| "left".into());
    let line_height = touched.and_then(|(seg, l)| {
        seg.lines.get(l)?.node_attrs.get("lineHeight").and_then(Value::as_str).map(str::to_string)
    });
    let marks = focused.map(|(e, seg)| painted_marks(seg, e)).unwrap_or_default();
    let text_colour = marks.get("textStyle").and_then(|s| s.get("color")).and_then(Value::as_str);
    let highlight_colour = marks.get("highlight").and_then(|h| h.get("color")).and_then(Value::as_str);

    let mark_btn = |key: &str, label: &str, help: &str, keys: &[&str], mark: Mark| {
        let m = mark.clone();
        text_tool(t, (key, label, help), keys, has(mark), move |app, tx| {
            with_focused(app, tx, |e| e.toggle_mark(m.clone()))
        })
    };
    let block_icon = |key: &str, icon: &'static rune::Icon, help: &str, b: Block| {
        icon_tool(t, key, icon, help, &[], block.is_some_and(|x| x.same_kind(b)), move |app, tx| {
            apply_block(app, tx, b)
        })
    };
    let block_text = |key: &str, label: &str, help: &str, b: Block| {
        text_tool(t, (key, label, help), &[], block.is_some_and(|x| x.same_kind(b)), move |app, tx| {
            apply_block(app, tx, b)
        })
    };
    let head_btn = |key: &str, label: &str, help: &str, level: Option<u8>| {
        let on = focused.is_some() && heading == level && block == Some(Block::Paragraph);
        text_tool(t, (key, label, help), &[], on, move |app, tx| set_heading(app, tx, level))
    };
    let align_btn = |key: &str, icon: &'static rune::Icon, help: &str, value: &'static str, letter: &'static str| {
        icon_tool(t, key, icon, help, &["Mod", "Shift", letter], align == value, move |app, tx| {
            align_to(app, tx, value)
        })
    };

    let colour_face = col()
        .center()
        .gap(1.0)
        .a11y_hidden()
        .child(text("A").font(rune::TextStyle { size: 14.0, ..ui::LABEL }).color(t.text1))
        .child(el().w(14.0).h(3.0).radius(1.0).fill(crate::theme::css(&app.inks.text).unwrap_or(t.prose)));
    let highlight_face =
        col().center().gap(1.0).a11y_hidden().child(rune::icon(&icons::HIGHLIGHTER, 14.0).color(t.text1)).child(
            el().w(14.0).h(3.0).radius(1.0).fill(crate::theme::css(&app.inks.highlight).unwrap_or(t.highlight_bg)),
        );

    let styles = group("Styles")
        .child(head_btn("fmt-normal", "Text", "Normal text", None))
        .child(head_btn("fmt-h1", "H1", "Heading 1", Some(1)))
        .child(head_btn("fmt-h2", "H2", "Heading 2", Some(2)))
        .child(head_btn("fmt-h3", "H3", "Heading 3", Some(3)));
    let font_group = group("Font")
        .gap(4.0)
        .child(font_select(ed, app.theme.dark, "family", &READING_FONTS, &font, 150.0, layer))
        .child(font_select(ed, app.theme.dark, "size", &READING_SIZES, &size, 64.0, layer))
        .child(
            group("Character style")
                .child(mark_btn("fmt-bold", "B", "Bold", &["Mod", "B"], Mark::Bold))
                .child(mark_btn("fmt-italic", "I", "Italic", &["Mod", "I"], Mark::Italic))
                .child(mark_btn("fmt-underline", "U", "Underline", &["Mod", "U"], Mark::Underline))
                .child(mark_btn("fmt-strike", "S", "Strikethrough", &["Mod", "Shift", "X"], Mark::Strike))
                .child(mark_btn("fmt-code", "</>", "Inline code", &[], Mark::Code)),
        )
        .child(
            group("Script")
                .child(icon_tool(
                    t,
                    "fmt-superscript",
                    &icons::SUPERSCRIPT,
                    "Superscript",
                    &["Mod", "."],
                    marks.contains_key("superscript"),
                    |app, tx| script(app, tx, "superscript"),
                ))
                .child(icon_tool(
                    t,
                    "fmt-subscript",
                    &icons::SUBSCRIPT,
                    "Subscript",
                    &["Mod", "="],
                    marks.contains_key("subscript"),
                    |app, tx| script(app, tx, "subscript"),
                )),
        )
        .child(
            group("Colour")
                .child(split_button(
                    t,
                    "fmt-colour",
                    colour_face,
                    ("Font colour", "More font colours"),
                    &[],
                    ed.picker == Some(Picker::Colour),
                    (
                        |app: &mut App, tx: &mut Tx| {
                            let colour = app.inks.text.clone();
                            set_colour(app, tx, Some(&colour))
                        },
                        Picker::Colour,
                    ),
                ))
                .child(split_button(
                    t,
                    "fmt-highlight",
                    highlight_face,
                    ("Text highlight colour", "More highlight colours"),
                    &[],
                    ed.picker == Some(Picker::Highlight),
                    (
                        |app: &mut App, tx: &mut Tx| {
                            let colour = app.inks.highlight.clone();
                            set_highlight(app, tx, Some(&colour))
                        },
                        Picker::Highlight,
                    ),
                )),
        )
        .child(
            group("Clear")
                .child(icon_tool(t, "fmt-clear", &icons::ERASER, "Clear formatting", &[], false, clear_formatting))
                .child(text_tool(
                    t,
                    ("fmt-case", "Aa", "Change case"),
                    &[],
                    ed.picker == Some(Picker::Case),
                    |app, _| toggle_picker(app, Picker::Case),
                ))
                .child(icon_tool(
                    t,
                    "fmt-painter",
                    &icons::PAINTER,
                    "Format painter",
                    &["Mod", "Shift", "C"],
                    ed.painter.is_some(),
                    paint_format,
                )),
        );
    let paragraph = group("Paragraph")
        .gap(4.0)
        .child(
            group("Alignment")
                .child(align_btn("fmt-align-left", &icons::ALIGN_LEFT, "Align left", "left", "L"))
                .child(align_btn("fmt-align-center", &icons::ALIGN_CENTER, "Centre", "center", "E"))
                .child(align_btn("fmt-align-right", &icons::ALIGN_RIGHT, "Align right", "right", "R"))
                .child(align_btn("fmt-align-justify", &icons::ALIGN_JUSTIFY, "Justify", "justify", "J")),
        )
        .child(icon_tool(
            t,
            "fmt-spacing",
            &icons::LINE_SPACING,
            "Line spacing",
            &[],
            ed.picker == Some(Picker::Spacing) || line_height.is_some(),
            |app, _| toggle_picker(app, Picker::Spacing),
        ))
        .child(
            group("Indent")
                .child(icon_tool(
                    t,
                    "fmt-outdent",
                    &icons::OUTDENT,
                    "Decrease indent (list items)",
                    &[],
                    false,
                    |app, tx| indent(app, tx, true),
                ))
                .child(icon_tool(
                    t,
                    "fmt-indent",
                    &icons::INDENT,
                    "Increase indent (list items)",
                    &[],
                    false,
                    |app, tx| indent(app, tx, false),
                )),
        )
        .child(
            group("Blocks")
                .child(block_icon("fmt-bullets", &icons::LIST_BULLETS, "Bulleted list", Block::Bullet(0)))
                .child(block_icon("fmt-numbers", &icons::LIST_NUMBERS, "Numbered list", Block::Numbered(0)))
                .child(block_text("fmt-quote", "Quote", "Blockquote", Block::Quote))
                .child(block_text("fmt-codeblock", "Code", "Code block", Block::Code)),
        );
    let insert = group("Insert")
        .child(text_tool(t, ("fmt-rule", "Rule", "Horizontal rule"), &[], false, insert_rule))
        .child(text_tool(t, ("fmt-table", "Table", "Insert a 3 × 3 table"), &[], false, insert_table))
        .child(icon_tool(t, "fmt-image", &icons::IMAGE, "Insert an image", &[], false, choose_image))
        .child(text_tool(t, ("fmt-formula", "Formula…", "Insert a formula"), &[], false, |app, _| open_formula(app)));

    picker(app, ed, (Picker::Colour, "fmt-colour-split"), 238.0, colour_body(app, ed, text_colour), layer);
    picker(app, ed, (Picker::Highlight, "fmt-highlight-split"), 238.0, highlight_body(app, highlight_colour), layer);
    picker(app, ed, (Picker::Case, "fmt-case"), 190.0, case_body(t), layer);
    picker(app, ed, (Picker::Spacing, "fmt-spacing"), 150.0, spacing_body(t, line_height.as_deref()), layer);

    let bar = row()
        .key("format-toolbar")
        .role("toolbar")
        .label("Formatting")
        .w_fit()
        .min_w_frac(1.0)
        .h(40.0)
        .px(16.0)
        .center_y()
        .justify_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(styles)
        .child(divider(t))
        .child(font_group)
        .child(divider(t))
        .child(paragraph)
        .child(divider(t))
        .child(insert);
    let toolbar = row().key("format-toolbar-scroll").w_full().scroll_x().scroll_edge_fade(16.0).child(bar);
    if ed.focused_cell().is_none() {
        return toolbar;
    }
    let cmd = |key: &str, label: &str, command: TableCommand| {
        ui::tool(t, key, label, label, false, move |app, tx| table_command(app, command, tx))
    };
    let tools = row()
        .key("table-tools")
        .role("toolbar")
        .label("Table")
        .w_fit()
        .min_w_frac(1.0)
        .h(36.0)
        .px(16.0)
        .gap(2.0)
        .center_y()
        .justify_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(text("Table").font(ui::SMALL).color(t.text2))
        .child(el().w(8.0))
        .child(cmd("table-row-after", "Add row below", TableCommand::RowAfter))
        .child(cmd("table-col-after", "Add column right", TableCommand::ColumnAfter))
        .child(cmd("table-row-del", "Delete row", TableCommand::DeleteRow))
        .child(cmd("table-col-del", "Delete column", TableCommand::DeleteColumn))
        .child(cmd("table-del", "Delete table", TableCommand::DeleteTable));
    let tools = match ed.table_size() {
        Some((rows, cols)) => tools.child(el().w(12.0)).child(
            row()
                .key("table-size")
                .role("group")
                .label("Table size")
                .gap(6.0)
                .center_y()
                .child(text("Rows").font(ui::SMALL).color(t.text2))
                .child(size_select(ed, app.theme.dark, "rows", rows, cols, layer))
                .child(text("Columns").font(ui::SMALL).color(t.text2))
                .child(size_select(ed, app.theme.dark, "cols", cols, rows, layer)),
        ),
        None => tools,
    };
    let tools = row().key("table-tools-scroll").w_full().scroll_x().scroll_edge_fade(16.0).child(tools);
    col().w_full().child(toolbar).child(tools)
}
