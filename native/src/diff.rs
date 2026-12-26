//! Word-level rewrite review, ported from React Bits' `RewriteDiff` component to
//! plain Rust so the native assistant can review a draft rewrite without React.
//!
//! `compare` is the component's token/LCS comparison; `Review` keeps the decisions
//! and active edit, and produces the document text with pending edits left as the
//! original wording (as the component's `onChange` does).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

static TOKENS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+|[\p{L}\p{N}\p{M}]+(?:['’][\p{L}\p{N}\p{M}]+)*|[^\s]").expect("token pattern"));

/// One unchanged run (`id == -1`) or one changed run (`id` is its edit number).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub before: String,
    pub after: String,
    pub id: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub parts: Vec<Part>,
    pub count: usize,
}

fn tokens(text: &str) -> Vec<&str> {
    TOKENS.find_iter(text).map(|m| m.as_str()).collect()
}

fn push(parts: &mut Vec<Part>, count: &mut usize, before: &str, after: &str) {
    let changed = before != after;
    if !parts.is_empty() {
        let last_at = parts.len() - 1;
        let last_id = parts[last_at].id;
        let same_kind = if changed { last_id >= 0 } else { last_id < 0 };
        if same_kind {
            let last = &mut parts[last_at];
            last.before.push_str(before);
            last.after.push_str(after);
            return;
        }
        // A separator that only moved next to a change belongs to that change, so
        // the diff does not show a bare space as an edit.
        if changed && parts.len() > 1 && parts[last_at].before.trim().is_empty() {
            let moved = parts[last_at].before.clone();
            parts.pop();
            let prev = &mut parts[last_at - 1];
            prev.before.push_str(&moved);
            prev.before.push_str(before);
            prev.after.push_str(&moved);
            prev.after.push_str(after);
            return;
        }
    }
    let id = if changed {
        let id = *count;
        *count += 1;
        id as i32
    } else {
        -1
    };
    parts.push(Part { before: before.to_string(), after: after.to_string(), id });
}

/// `compare` from RewriteDiff: common prefix and suffix, then LCS over the middle
/// (or one whole replaced run when the middle is too large, or one side is empty).
pub fn compare(original: &str, suggestion: &str) -> Comparison {
    let a = tokens(original);
    let b = tokens(suggestion);
    let mut parts = Vec::new();
    let mut count = 0usize;
    let (mut i, mut j) = (0usize, 0usize);
    let (mut m, mut n) = (a.len(), b.len());
    while i < m && j < n && a[i] == b[j] {
        i += 1;
        j += 1;
    }
    if i > 0 {
        push(&mut parts, &mut count, &a[..i].concat(), &b[..j].concat());
    }
    while m > i && n > j && a[m - 1] == b[n - 1] {
        m -= 1;
        n -= 1;
    }
    let cols = n - j + 1;
    let rows = m - i + 1;
    if rows.saturating_mul(cols) > 1_000_000 || i == m || j == n {
        if i < m || j < n {
            push(&mut parts, &mut count, &a[i..m].concat(), &b[j..n].concat());
        }
    } else {
        let at = |x: usize, y: usize| (m - x) * cols + (n - y);
        let mut lengths = vec![0u32; rows * cols];
        for x in (i..m).rev() {
            for y in (j..n).rev() {
                lengths[at(x, y)] = if a[x] == b[y] {
                    1 + lengths[at(x + 1, y + 1)]
                } else {
                    lengths[at(x + 1, y)].max(lengths[at(x, y + 1)])
                };
            }
        }
        while i < m || j < n {
            if i < m && j < n && a[i] == b[j] {
                push(&mut parts, &mut count, a[i], b[j]);
                i += 1;
                j += 1;
            } else if j == n || (i < m && lengths[at(i + 1, j)] >= lengths[at(i, j + 1)]) {
                push(&mut parts, &mut count, a[i], "");
                i += 1;
            } else {
                push(&mut parts, &mut count, "", b[j]);
                j += 1;
            }
        }
    }
    if m < a.len() {
        push(&mut parts, &mut count, &a[m..].concat(), &b[n..].concat());
    }
    Comparison { parts, count }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub id: usize,
    pub accept: bool,
}

/// The review's progress, kept on the message so switching chats or reopening the
/// app does not lose decisions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    /// The edit the keyboard arrows and Accept/Reject act on.
    pub active: usize,
    pub history: Vec<Decision>,
    /// Set once this review's text has been applied to the document.
    #[serde(default)]
    pub applied: bool,
}

impl Default for Review {
    fn default() -> Self {
        Review { active: 0, history: Vec::new(), applied: false }
    }
}

impl Review {
    pub fn new() -> Review {
        Review::default()
    }

    pub fn decisions(&self) -> HashMap<usize, bool> {
        self.history.iter().map(|d| (d.id, d.accept)).collect()
    }

    pub fn pending(&self, count: usize) -> Vec<usize> {
        let decided = self.decisions();
        (0..count).filter(|i| !decided.contains_key(i)).collect()
    }

    pub fn complete(&self, count: usize) -> bool {
        self.history.len() >= count
    }

    /// The pending edit at `active`, or the first pending edit if active is done.
    pub fn active_edit(&self, count: usize) -> Option<usize> {
        let pending = self.pending(count);
        pending.contains(&self.active).then_some(self.active).or_else(|| pending.first().copied())
    }

    pub fn position(&self, count: usize) -> (usize, usize) {
        let pending = self.pending(count);
        let index = pending.iter().position(|id| *id == self.active).unwrap_or(0);
        (index, pending.len())
    }

    pub fn step(&mut self, count: usize, delta: isize) {
        let pending = self.pending(count);
        if pending.len() < 2 {
            return;
        }
        let index = pending.iter().position(|id| *id == self.active).unwrap_or(0) as isize;
        let next = (index + delta).rem_euclid(pending.len() as isize) as usize;
        self.active = pending[next];
    }

    /// Records an accept or reject on the active edit and moves to the next pending
    /// edit. Returns true when that was the last decision.
    pub fn decide(&mut self, count: usize, accept: bool) -> bool {
        let pending = self.pending(count);
        if pending.is_empty() {
            return false;
        }
        let Some(active) = self.active_edit(count) else { return false };
        self.active = active;
        self.history.push(Decision { id: active, accept });
        let pending = self.pending(count);
        if let Some(next) = pending.first() {
            self.active = *next;
        }
        pending.is_empty()
    }

    /// Reverts the last decision, reopening that edit. Returns its id if any.
    pub fn undo(&mut self) -> Option<usize> {
        let last = self.history.pop()?;
        self.active = last.id;
        Some(last.id)
    }

    /// The text after the decisions so far: accepted edits take the suggestion,
    /// rejected and pending edits keep the original wording.
    pub fn text(&self, comp: &Comparison) -> String {
        let decisions = self.decisions();
        let mut out = String::new();
        for part in &comp.parts {
            if part.id < 0 {
                out.push_str(&part.before);
            } else if decisions.get(&(part.id as usize)) == Some(&true) {
                out.push_str(&part.after);
            } else {
                out.push_str(&part.before);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_matches_the_rewrite_diff_example() {
        let comp = compare("We can meet on Friday to review the design.", "We can meet on Thursday to finalize the design.");
        assert_eq!(comp.count, 2, "{:?}", comp.parts);
        let rebuilt: String = comp.parts.iter().map(|p| p.before.as_str()).collect();
        assert_eq!(rebuilt, "We can meet on Friday to review the design.");
        let after: String = comp.parts.iter().map(|p| p.after.as_str()).collect();
        assert_eq!(after, "We can meet on Thursday to finalize the design.");
        let review = Review::new();
        assert_eq!(review.text(&comp), "We can meet on Friday to review the design.");
    }

    #[test]
    fn review_accept_reject_undo_and_pending_text() {
        let comp = compare("one two three", "one 2 three 4");
        assert!(comp.count >= 2, "{:?}", comp.parts);
        let mut review = Review::new();
        let first = review.active_edit(comp.count).expect("first edit");
        assert!(!review.decide(comp.count, true), "more edits remain");
        assert_eq!(review.undo(), Some(first), "undo reopens the same edit");
        assert_eq!(review.text(&comp), "one two three", "pending edits keep the original");
        // Accept every edit.
        for _ in 0..comp.count {
            assert!(!review.decide(comp.count, true) || review.complete(comp.count));
        }
        assert_eq!(review.text(&comp), "one 2 three 4");
        // Rejecting a fresh review keeps the original wording.
        let mut review = Review::new();
        for _ in 0..comp.count {
            review.decide(comp.count, false);
        }
        assert_eq!(review.text(&comp), "one two three");
    }

    #[test]
    fn identical_and_empty_texts_have_no_edits() {
        assert_eq!(compare("same", "same").count, 0);
        assert_eq!(compare("", "").count, 0);
        let added = compare("", "new words");
        assert_eq!(added.count, 1);
        let mut review = Review::new();
        review.decide(added.count, true);
        assert_eq!(review.text(&added), "new words");
    }

    #[test]
    fn pure_insertions_and_deletions_keep_spacing_intact() {
        let deleted = compare("keep this gone", "keep this");
        assert_eq!(deleted.count, 1);
        assert_eq!(deleted.parts.iter().map(|p| p.before.as_str()).collect::<String>(), "keep this gone");
        let inserted = compare("one three", "one two three");
        assert_eq!(inserted.count, 1);
        assert_eq!(inserted.parts.iter().map(|p| p.before.as_str()).collect::<String>(), "one three");
        assert_eq!(inserted.parts.iter().map(|p| p.after.as_str()).collect::<String>(), "one two three");
    }

    #[test]
    fn large_inputs_fall_back_to_one_replacement() {
        let original = "alpha ".repeat(1600);
        let suggestion = "beta ".repeat(1600);
        let comp = compare(&original, &suggestion);
        assert_eq!(comp.count, 1, "the DP table is capped at 1,000,000 cells");
    }
}
