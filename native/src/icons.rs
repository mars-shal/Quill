//! Icons: the web app's own set, generated from its SVG files by `build.rs`, and the few it
//! has no file for, drawn in the style of Icon.jsx's first-party paths (24-point grid, 1.6
//! stroke, round caps).

#[allow(dead_code, reason = "the whole web set is generated; each view uses some")]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/icons.rs"));
}
pub use generated::*;

/// The formatting toolbar's glyphs, drawn on the same grid.
macro_rules! glyph {
    ($name:ident, $id:literal, $paths:literal) => {
        pub static $name: rune::Icon = rune::Icon::svg(
            concat!("kahku:", $id),
            concat!(
                r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">"#,
                $paths,
                "</svg>"
            ),
        );
    };
}

glyph!(ALIGN_LEFT, "align-left", r#"<path d="M4 6h16M4 10h10M4 14h16M4 18h10"/>"#);
glyph!(ALIGN_CENTER, "align-center", r#"<path d="M4 6h16M7 10h10M4 14h16M7 18h10"/>"#);
glyph!(ALIGN_RIGHT, "align-right", r#"<path d="M4 6h16M10 10h10M4 14h16M10 18h10"/>"#);
glyph!(ALIGN_JUSTIFY, "align-justify", r#"<path d="M4 6h16M4 10h16M4 14h16M4 18h16"/>"#);
glyph!(
    SUPERSCRIPT,
    "superscript",
    r#"<path d="M4 9l8 10M12 9l-8 10"/><path d="M15.5 4.8a1.9 1.9 0 1 1 3.3 1.3L15.5 10h4"/>"#
);
glyph!(
    SUBSCRIPT,
    "subscript",
    r#"<path d="M4 5l8 10M12 5l-8 10"/><path d="M15.5 14.8a1.9 1.9 0 1 1 3.3 1.3L15.5 20h4"/>"#
);
glyph!(
    ERASER,
    "eraser",
    r#"<path d="M4.6 15.4 13.4 6.6a2 2 0 0 1 2.8 0l2.2 2.2a2 2 0 0 1 0 2.8L11 19H7.6l-3-3a1 1 0 0 1 0-.6z"/><path d="M9 11l5 5M12 19h8"/>"#
);
glyph!(
    PAINTER,
    "painter",
    r#"<rect x="4.5" y="3.5" width="12" height="5" rx="1.5"/><path d="M16.5 6H19v5H11.5v3"/><rect x="9.5" y="14" width="4" height="6.5" rx="1"/>"#
);
glyph!(HIGHLIGHTER, "highlighter", r#"<path d="m14 4.5 5.5 5.5-8 8H6v-5.5z"/><path d="M4 21h8"/>"#);
glyph!(
    LIST_NUMBERS,
    "list-numbers",
    r#"<path d="M10 6h10M10 12h10M10 18h10"/><path d="M4.5 5.2 6 4v4.2M4 11.2h2.4L4 14.4h2.6M4 16.4h2.5v1.4H4.8M4.8 17.8h1.7v2.2H4"/>"#
);
glyph!(INDENT, "indent", r#"<path d="M4 6h16M11 10h9M11 14h9M4 18h16"/><path d="M4 9.5l3.2 2.5L4 14.5z"/>"#);
glyph!(OUTDENT, "outdent", r#"<path d="M4 6h16M11 10h9M11 14h9M4 18h16"/><path d="M7.2 9.5 4 12l3.2 2.5z"/>"#);
glyph!(
    LINE_SPACING,
    "line-spacing",
    r#"<path d="M10 6h10M10 12h10M10 18h10"/><path d="M5 4.5v15M2.8 7 5 4.5 7.2 7M2.8 17 5 19.5 7.2 17"/>"#
);

pub static GLOBE: rune::Icon = rune::Icon::svg(
    "kahku:globe",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.5 2.7 3.8 5.7 3.8 9s-1.3 6.3-3.8 9M12 3C9.5 5.7 8.2 8.7 8.2 12s1.3 6.3 3.8 9"/></svg>"#,
);

pub static CHART: rune::Icon = rune::Icon::svg(
    "kahku:chart",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4 20h16M7 16v-4M12 16V7M17 16v-7"/></svg>"#,
);

pub static TRASH: rune::Icon = rune::Icon::svg(
    "kahku:trash",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h16"/><path d="M10 11v6M14 11v6"/><path d="M6 7l1 13h10l1-13"/><path d="M9 7V4h6v3"/></svg>"#,
);

pub static SUN: rune::Icon = rune::Icon::svg(
    "kahku:sun",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4"/></svg>"#,
);

pub static MOON: rune::Icon = rune::Icon::svg(
    "kahku:moon",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5Z"/></svg>"#,
);

pub static MONITOR: rune::Icon = rune::Icon::svg(
    "kahku:monitor",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>"#,
);

pub static CLOCK: rune::Icon = rune::Icon::svg(
    "kahku:clock",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/></svg>"#,
);

pub static LINK: rune::Icon = rune::Icon::svg(
    "kahku:link",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M10 14a4 4 0 0 0 5.66 0l3-3a4 4 0 0 0-5.66-5.66l-1 1"/><path d="M14 10a4 4 0 0 0-5.66 0l-3 3a4 4 0 0 0 5.66 5.66l1-1"/></svg>"#,
);

pub static BOOK: rune::Icon = rune::Icon::svg(
    "kahku:book",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4 5.5A2.5 2.5 0 0 1 6.5 3H20v15H6.5A2.5 2.5 0 0 0 4 20.5z"/><path d="M4 20.5A2.5 2.5 0 0 0 6.5 23H20v-5"/><path d="M9 8h7M9 11.5h5"/></svg>"#,
);

pub static MAP: rune::Icon = rune::Icon::svg(
    "kahku:map",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><circle cx="4.5" cy="5.5" r="2"/><circle cx="19.5" cy="5.5" r="2"/><circle cx="19.5" cy="18.5" r="2"/><path d="M9.8 10 6 7M14.2 10 18 7M14.2 14l3.8 3"/></svg>"#,
);

pub static IMAGE: rune::Icon = rune::Icon::svg(
    "kahku:image",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2.5"/><circle cx="9" cy="10" r="1.8"/><path d="m21 16-5-5-9 9"/></svg>"#,
);

pub static SIDEBAR: rune::Icon = rune::Icon::svg(
    "kahku:sidebar",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M9 4v16"/><path d="M5.5 8h1.5M5.5 11h1.5"/></svg>"#,
);

pub static BOARD: rune::Icon = rune::Icon::svg(
    "kahku:board",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="5" height="16" rx="1.5"/><rect x="9.5" y="4" width="5" height="10" rx="1.5"/><rect x="16" y="4" width="5" height="13" rx="1.5"/></svg>"#,
);

pub static DIFF: rune::Icon = rune::Icon::svg(
    "kahku:diff",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3v12"/><circle cx="6" cy="18" r="2.5"/><circle cx="18" cy="6" r="2.5"/><path d="M18 8.5V12a3 3 0 0 1-3 3H8.5"/></svg>"#,
);

pub static QUOTES: rune::Icon = rune::Icon::svg(
    "kahku:quotes",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M10 7H6.5A2.5 2.5 0 0 0 4 9.5V13h6V7zM10 13c0 2.5-1.5 4-4 4.5M20 7h-3.5A2.5 2.5 0 0 0 14 9.5V13h6V7zM20 13c0 2.5-1.5 4-4 4.5"/></svg>"#,
);

pub static SEARCH: rune::Icon = rune::Icon::svg(
    "kahku:search",
    r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="6.5"/><path d="m20 20-4.2-4.2"/></svg>"#,
);

glyph!(
    COPY,
    "copy",
    r#"<rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 8.5V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7.5a2 2 0 0 0 2 2h2.5"/>"#
);
glyph!(UNDO, "undo", r#"<path d="M9 7 5 11l4 4"/><path d="M5 11h8a6 6 0 0 1 6 6v1"/>"#);
glyph!(STOP, "stop", r#"<rect x="6.5" y="6.5" width="11" height="11" rx="1.8" fill="currentColor" stroke="none"/>"#);
glyph!(
    EYE,
    "eye",
    r#"<path d="M2.5 12s3.5-6 9.5-6 9.5 6 9.5 6-3.5 6-9.5 6-9.5-6-9.5-6z"/><circle cx="12" cy="12" r="2.6"/>"#
);
glyph!(
    WAND,
    "wand",
    r#"<path d="m4 20 11-11M14 4l1 2.5L17.5 8 15 9l-1 2.5L13 9l-2.5-1L13 6z"/><path d="M19 14v4M17 16h4"/>"#
);
glyph!(CARET_UP, "caret-up", r#"<path d="m6 15 6-6 6 6"/>"#);
glyph!(ARROW_UP_RIGHT, "arrow-up-right", r#"<path d="M7 17 17 7M8 7h9v9"/>"#);
glyph!(
    MIC,
    "microphone",
    r#"<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21M8.5 21h7"/>"#
);
