//! Shared GhostComplete helpers: a dimmed inline continuation and its controls.
//!
//! Both the document editor and the chat composer place the dimmed suggestion
//! next to the caret (from `Cx::caret`) with a compact Accept / Word / dismiss
//! hint pill on the line. Tab accepts the whole suggestion, Right Arrow accepts
//! the next word, Escape dismisses it and Undo puts the draft back.

use rune::{El, Icon, Tx, row, text};

use crate::icons;
use crate::theme::Theme;
use crate::ui::{self, Pressable};

pub const SPACE: &str = "␣";

/// What a `Tab` / `Right Arrow` does to a suggestion suffix.
pub fn word(suffix: &str) -> &str {
    let start = suffix.len() - suffix.trim_start().len();
    let rest = &suffix[start..];
    if rest.is_empty() {
        return suffix;
    }
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    &suffix[..start + end]
}

/// The suffix a candidate adds to `text`, or empty when the candidate is not a
/// continuation of what is already typed. A candidate that starts over is usually
/// a fresh completion for the same prefix, so it is appended as a continuation.
pub fn suffix(text: &str, candidate: &str) -> String {
    let text = text.trim_end_matches(['\r', '\n']);
    let candidate = candidate.trim_end_matches(['\r', '\n']);
    if candidate.is_empty() || candidate == text {
        return String::new();
    }
    if candidate.len() > text.len() && candidate[..text.len()].eq_ignore_ascii_case(text) {
        return candidate[text.len()..].to_string();
    }
    if candidate.ends_with(text) && candidate.len() > text.len() {
        return candidate[text.len()..].to_string();
    }
    let mut rest = candidate.to_string();
    if text.ends_with(char::is_whitespace) {
        rest = rest.trim_start().to_string();
    } else if candidate.starts_with(char::is_whitespace) {
        // Keep the separating space exactly as the provider wrote it.
    } else if text.ends_with(|c: char| c.is_ascii_alphanumeric() || ".,;:!?".contains(c)) {
        rest.insert(0, ' ');
    }
    rest
}

/// A small keycap label (`Tab`, `→`, `Esc`) for the completion strip.
pub fn keycap(t: &Theme, label: &str) -> El {
    text(label.to_string())
        .font(ui::SMALL)
        .color(t.text2)
        .px(5.0)
        .py(1.0)
        .radius(4.0)
        .fill(t.active)
}

fn hint(
    t: &Theme,
    key: &str,
    cap: &str,
    label: &str,
    on: impl Fn(&mut crate::app::App, &mut Tx) + 'static,
) -> El {
    row()
        .key(key.to_string())
        .role("button")
        .label(label.to_string())
        .focusable(true)
        .h(24.0)
        .px(5.0)
        .gap(4.0)
        .center_y()
        .radius(6.0)
        .hover(t.hover)
        .focus_ring(2.0, 1.0, t.focus)
        .pressable(on)
        .child(keycap(t, cap).a11y_hidden())
        .child(text(label.to_string()).font(ui::SMALL).color(t.text3).a11y_hidden())
}

/// The compact GhostComplete key hints: Tab Accept, → Word and dismiss.
pub fn hints(
    t: &Theme,
    key: &str,
    on_accept: impl Fn(&mut crate::app::App, &mut Tx) + 'static,
    on_word: impl Fn(&mut crate::app::App, &mut Tx) + 'static,
    on_dismiss: impl Fn(&mut crate::app::App, &mut Tx) + 'static,
) -> El {
    row()
        .key(format!("{key}-controls"))
        .role("group")
        .label("Completion controls")
        .gap(1.0)
        .center_y()
        .child(hint(t, &format!("{key}-tab"), "Tab", "Accept", on_accept))
        .child(hint(t, &format!("{key}-word"), "→", "Word", on_word))
        .child(icon_hint(t, &format!("{key}-dismiss"), &icons::X, "Dismiss suggestion", on_dismiss))
}

/// The floating pill behind [`hints`], drawn over the text line at the caret.
pub fn hints_pill(t: &Theme, content: El) -> El {
    row()
        .padding(3.0)
        .radius(9.0)
        .fill(t.sidebar.alpha(0.96))
        .border(1.0, t.border)
        .shadow(2.0, 8.0, rune::Color::BLACK.alpha(if t.dark { 0.35 } else { 0.12 }))
        .child(content)
}

/// An icon-only button in the completion strip.
pub fn icon_hint(
    t: &Theme,
    key: &str,
    icon: &'static Icon,
    label: &str,
    on: impl Fn(&mut crate::app::App, &mut Tx) + 'static,
) -> El {
    row()
        .key(key.to_string())
        .role("button")
        .label(label.to_string())
        .focusable(true)
        .size(24.0, 24.0)
        .center()
        .radius(6.0)
        .hover(t.hover)
        .press(t.active)
        .focus_ring(2.0, 1.0, t.focus)
        .help(label.to_string())
        .pressable(on)
        .child(rune::icon(icon, 12.0).color(t.text3).a11y_hidden())
}

/// The "suggestion accepted" strip with an Undo action.
pub fn accepted(
    t: &Theme,
    key: &str,
    on_undo: impl Fn(&mut crate::app::App, &mut Tx) + 'static,
) -> El {
    row()
        .key(key.to_string())
        .role("status")
        .w_full()
        .gap(6.0)
        .px(7.0)
        .py(5.0)
        .center_y()
        .radius(8.0)
        .fill(t.hover)
        .child(rune::icon(&icons::CHECK, 12.0).color(t.publish).a11y_hidden())
        .child(text("Suggestion accepted").font(ui::SMALL).color(t.text3).grow(1.0))
        .child(
            row()
                .key(format!("{key}-undo"))
                .role("button")
                .label("Undo completion")
                .focusable(true)
                .h(24.0)
                .px(6.0)
                .gap(4.0)
                .center_y()
                .radius(6.0)
                .hover(t.hover)
                .focus_ring(2.0, 1.0, t.focus)
                .pressable(on_undo)
                .child(rune::icon(&icons::UNDO, 12.0).color(t.text3).a11y_hidden())
                .child(text("Undo").font(ui::SMALL).color(t.text3).a11y_hidden()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_keeps_the_providers_continuation_and_spaces_account() {
        assert_eq!(suffix("Hello", "Hello world"), " world");
        assert_eq!(suffix("Hello", "Hello"), "");
        assert_eq!(suffix("Hello", "world"), " world");
        assert_eq!(suffix("Hello ", "world"), "world");
        assert_eq!(suffix("Hello", " world"), " world");
        assert_eq!(suffix("", "Hello"), "Hello");
        assert_eq!(suffix("Hello", ""), "");
        assert_eq!(suffix("Hi", "Hi\n"), "");
    }

    #[test]
    fn word_takes_leading_space_and_one_word() {
        assert_eq!(word(" next word"), " next");
        assert_eq!(word("word two"), "word");
        assert_eq!(word("   "), "   ");
        assert_eq!(word(""), "");
        assert_eq!(word(" café"), " café");
    }
}
