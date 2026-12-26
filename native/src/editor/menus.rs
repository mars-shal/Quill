//! The document's menu bar, as `EditorMenuBar` draws it: File, Edit, Insert, Format,
//! Tools and Help with the web's items in its order, each running what the web's runs,
//! and the mode switch beside them. Rune's `Menubar` gives it the platform's behaviour:
//! hover to switch an open menu, Left and Right between menus, Escape to close.

use rune_kit::{Kit, Menu, MenuItem, Menubar, MenubarMenu};

use super::*;

/// A shortcut hint as the platform writes it: the web's `⌘Z` on macOS, `Ctrl+Z` elsewhere.
fn hint(keys: &str) -> String {
    if cfg!(target_os = "macos") {
        keys.replace("Mod+", "⌘").replace("Shift+", "⇧")
    } else {
        keys.replace("Mod+", "Ctrl+")
    }
}

/// One item: it closes the bar, then runs.
fn item(label: &str, key: &str, run: impl Fn(&mut App, &mut Tx) + 'static) -> MenuItem {
    MenuItem::new(label).key(key).on_select_tx(move |app: &mut App, tx| {
        if let Some(ed) = app.editor.as_mut() {
            ed.menu = None;
        }
        run(app, tx);
    })
}

fn file(id: &str) -> Menu {
    let (export, details, trash) = (id.to_string(), id.to_string(), id.to_string());
    Menu::new("menu-file")
        .item(item("New document", "menu-new", crate::dialogs::create_blank))
        .item(item("Open file…", "menu-open", crate::transfer::choose_import))
        .separator()
        .item(item("Export…", "doc-export", move |app, _| {
            app.dialog = crate::dialogs::Dialog::Export { id: export.clone() }
        }))
        .item(item("Document details…", "doc-details", move |app, _| crate::dialogs::open_details(app, &details)))
        .item(item("Share…", "doc-share", |app, _| app.dialog = crate::dialogs::Dialog::Share { copied: None }))
        .separator()
        .item(item("Move to Trash", "menu-trash", move |app, tx| {
            crate::library::trash(app, trash.clone());
            app.go_library(tx);
        }))
        .item(item("Back to library", "menu-back", |app, tx| app.go_library(tx)))
}

fn edit() -> Menu {
    Menu::new("menu-edit")
        .item(item("Undo", "menu-undo", |app, tx| undo_redo(app, tx, true)).shortcut(hint("Mod+Z")))
        .item(item("Redo", "menu-redo", |app, tx| undo_redo(app, tx, false)).shortcut(hint("Shift+Mod+Z")))
        .separator()
        .item(item("Select all", "menu-select-all", |app, _| select_everything(app)).shortcut(hint("Mod+A")))
        .separator()
        .item(item("Comments…", "doc-comments", |app, _| open_comments(app)))
        .item(item("Version history…", "doc-history", |app, _| {
            app.dialog = crate::dialogs::Dialog::Versions { selected: None }
        }))
}

fn insert() -> Menu {
    Menu::new("menu-insert")
        .item(item("Image…", "menu-image", choose_image))
        .item(item("Formula…", "menu-formula", |app, _| open_formula(app)))
        .item(item("Table", "menu-table", insert_table))
        .item(item("Horizontal rule", "menu-rule", insert_rule))
}

fn format_menu() -> Menu {
    let mut menu = Menu::new("menu-format")
        .item(item("Normal text", "menu-normal", |app, tx| apply_heading(app, tx, None)))
        .item(item("Heading 1", "menu-h1", |app, tx| apply_heading(app, tx, Some(1))))
        .item(item("Heading 2", "menu-h2", |app, tx| apply_heading(app, tx, Some(2))))
        .item(item("Heading 3", "menu-h3", |app, tx| apply_heading(app, tx, Some(3))))
        .separator()
        .item(item("Bold", "menu-bold", |app, tx| apply_mark(app, tx, Mark::Bold)).shortcut(hint("Mod+B")))
        .item(item("Italic", "menu-italic", |app, tx| apply_mark(app, tx, Mark::Italic)).shortcut(hint("Mod+I")))
        .item(
            item("Underline", "menu-underline", |app, tx| apply_mark(app, tx, Mark::Underline)).shortcut(hint("Mod+U")),
        )
        .item(item("Strike", "menu-strike", |app, tx| apply_mark(app, tx, Mark::Strike)).shortcut(hint("Shift+Mod+X")))
        .item(item("Superscript", "menu-superscript", |app, tx| script(app, tx, "superscript")).shortcut(hint("Mod+.")))
        .item(item("Subscript", "menu-subscript", |app, tx| script(app, tx, "subscript")).shortcut(hint("Mod+=")))
        .separator()
        .item(item("Bulleted list", "menu-bullets", |app, tx| apply_block(app, tx, Block::Bullet(0))))
        .item(item("Numbered list", "menu-numbers", |app, tx| apply_block(app, tx, Block::Numbered(0))))
        .item(item("Quote", "menu-quote", |app, tx| apply_block(app, tx, Block::Quote)))
        .item(item("Code block", "menu-codeblock", |app, tx| apply_block(app, tx, Block::Code)))
        .separator()
        .item(item("Align left", "menu-align-left", |app, tx| align_to(app, tx, "left")).shortcut(hint("Shift+Mod+L")))
        .item(
            item("Align centre", "menu-align-center", |app, tx| align_to(app, tx, "center"))
                .shortcut(hint("Shift+Mod+E")),
        )
        .item(
            item("Align right", "menu-align-right", |app, tx| align_to(app, tx, "right")).shortcut(hint("Shift+Mod+R")),
        )
        .item(
            item("Justify", "menu-align-justify", |app, tx| align_to(app, tx, "justify")).shortcut(hint("Shift+Mod+J")),
        )
        .separator()
        .item(item("Line spacing 1.0", "menu-spacing-1.0", |app, tx| set_line_height(app, tx, Some("1"))))
        .item(item("Line spacing 1.15", "menu-spacing-1.15", |app, tx| set_line_height(app, tx, Some("1.15"))))
        .item(item("Line spacing 1.5", "menu-spacing-1.5", |app, tx| set_line_height(app, tx, Some("1.5"))))
        .item(item("Line spacing 2.0", "menu-spacing-2.0", |app, tx| set_line_height(app, tx, Some("2"))))
        .item(item("Default line spacing", "menu-spacing-default", |app, tx| set_line_height(app, tx, None)))
        .separator();
    for case in Case::ALL {
        menu =
            menu.item(item(case.label(), &format!("menu-{}", case.key()), move |app, tx| change_case(app, tx, case)));
    }
    menu = menu.separator();
    for (color, name) in HIGHLIGHTS {
        menu = menu.item(item(
            &format!("Highlight · {name}"),
            &format!("menu-highlight-{}", name.to_lowercase().replace(' ', "-")),
            move |app, tx| toggle_highlight(app, tx, color),
        ));
    }
    menu.separator()
        .item(item("Format painter", "menu-painter", paint_format).shortcut(hint("Shift+Mod+C")))
        .item(item("Clear formatting", "menu-clear", clear_formatting))
}

fn tools() -> Menu {
    Menu::new("menu-tools")
        .item(
            item("Suggest a completion", "menu-complete", |app, _| suggest_completion(app)).shortcut(hint("Mod+Space")),
        )
        .item(item("Comments…", "menu-comments", |app, _| open_comments(app)))
        .item(item("Version history…", "menu-history", |app, _| {
            app.dialog = crate::dialogs::Dialog::Versions { selected: None }
        }))
        .separator()
        .item(item("Verify citations & plagiarism…", "doc-verify", |app, _| crate::verify::open(app)))
        .item(item("Format with the assistant", "menu-ai-format", crate::assistant::format_document))
        .item(item("Accept all suggestions", "menu-accept", |app, tx| settle_suggestions(app, tx, true)))
        .item(item("Reject all suggestions", "menu-reject", |app, tx| settle_suggestions(app, tx, false)))
        .separator()
        .item(item("Settings…", "menu-settings", crate::settings::open))
}

fn help() -> Menu {
    Menu::new("menu-help")
        .item(item("Editing mode", "menu-mode-editing", |app, _| set_mode(app, Mode::Editing)))
        .item(item("Suggesting mode", "menu-mode-suggesting", |app, _| set_mode(app, Mode::Suggesting)))
        .item(item("Viewing mode", "menu-mode-viewing", |app, _| set_mode(app, Mode::Viewing)))
}

/// The menu bar row: the menus, and the mode switch (with Accept and Reject while Suggesting).
pub fn bar(app: &App, ed: &Editor, layer: &mut Vec<El>) -> El {
    let t = &app.theme;
    let menus = Menubar::new("editor-menubar")
        .label("Document menus")
        .open(ed.menu.as_deref())
        .on_open_change(|app: &mut App, open| {
            if let Some(ed) = app.editor.as_mut() {
                ed.menu = open.map(str::to_owned);
            }
        })
        .menu(MenubarMenu::new("File", file(&ed.id)))
        .menu(MenubarMenu::new("Edit", edit()))
        .menu(MenubarMenu::new("Insert", insert()))
        .menu(MenubarMenu::new("Format", format_menu()))
        .menu(MenubarMenu::new("Tools", tools()))
        .menu(MenubarMenu::new("Help", help()))
        .build(&Kit::neutral(app.theme.dark), layer);
    let modes = ui::segmented(
        t,
        "editor-mode-switch",
        "Editing mode",
        [
            ("mode-editing", "Editing mode", &crate::icons::PEN, Mode::Editing),
            ("mode-suggesting", "Suggesting mode", &crate::icons::WAND, Mode::Suggesting),
            ("mode-viewing", "Viewing mode", &crate::icons::EYE, Mode::Viewing),
        ]
        .map(|(key, help, icon, mode)| {
            ui::icon_segment(t, "editor-mode", key, icon, help, ed.mode == mode, move |app, _| set_mode(app, mode))
        }),
    );
    let mut bar = row()
        .key("editor-menubar-row")
        .w_full()
        .h(36.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .child(menus)
        .child(el().grow(1.0))
        .child(modes);
    if ed.mode == Mode::Suggesting {
        bar = bar
            .child(ui::button(t, "accept-suggestions", "Accept all", |app, tx| settle_suggestions(app, tx, true)))
            .child(ui::button(t, "reject-suggestions", "Reject all", |app, tx| settle_suggestions(app, tx, false)));
    }
    bar
}
