//! A small backtracking matcher for the regular expressions the sidecar's chat routing uses.
//!
//! The crate carries no regex dependency, and the routing patterns need what the `regex`
//! crate refuses to offer: lookahead (`(?=...)`, `(?!...)`) and lazy bounded repeats over a
//! group. Rather than rewrite each pattern as hand-written scanning code (and lose the
//! chance to compare it with the Python source line for line), the patterns are written
//! here exactly as they are in `components/orchestrator.py`, `utilis/attachments.py` and
//! `components/documentSearch.py`, and this module reads them.
//!
//! Supported: literals, `.`, `^`, `$`, `\b`, `\B`, `\s \S \w \W \d \D`, character classes,
//! groups (capturing, `(?:` and lookahead), alternation and the quantifiers `* + ? {m,n}`
//! with a lazy `?` suffix. Flags: `i` (ignore case), `s` (dot matches a newline) and `m`
//! (multi-line anchors). Text is matched by `char`, so every offset is a code point index,
//! as it is in Python.
//!
//! Differences from Python's `re`: `\d` is ASCII digits only, and case folding is the
//! single-character lowercase of each side.

#[derive(Debug, Clone)]
enum ClassItem {
    Range(char, char),
    Perl(char),
}

#[derive(Debug, Clone)]
enum Node {
    Lit(char),
    Any,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    Perl(char),
    LineStart,
    LineEnd,
    WordBoundary(bool),
    Group {
        alts: Vec<Vec<Node>>,
        cap: Option<usize>,
    },
    Look {
        alts: Vec<Vec<Node>>,
        negated: bool,
    },
    Repeat {
        node: Box<Node>,
        min: usize,
        max: usize,
        lazy: bool,
    },
}

#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    icase: bool,
    dotall: bool,
    multiline: bool,
}

/// One match: its span and the spans of its capture groups, all as char indices.
#[derive(Debug, Clone)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    caps: Vec<Option<(usize, usize)>>,
}

impl Match {
    /// The span of capture group `index` (1-based), if it took part in the match.
    pub fn group(&self, index: usize) -> Option<(usize, usize)> {
        self.caps.get(index).copied().flatten()
    }
}

/// A compiled pattern.
#[derive(Debug)]
pub struct Pattern {
    root: Vec<Node>,
    groups: usize,
    flags: Flags,
}

impl Pattern {
    /// Compiles `source` with `flags` (any of `i`, `s`, `m`). The patterns are string
    /// literals in this crate, so a malformed one is a programming error and panics; the
    /// fixtures exercise every one.
    pub fn new(source: &str, flags: &str) -> Pattern {
        let mut parser = Parser {
            chars: source.chars().collect(),
            at: 0,
            groups: 0,
        };
        let alts = parser.alternation();
        assert!(
            parser.at == parser.chars.len(),
            "unbalanced pattern: {source}"
        );
        Pattern {
            root: vec![Node::Group { alts, cap: None }],
            groups: parser.groups,
            flags: Flags {
                icase: flags.contains('i'),
                dotall: flags.contains('s'),
                multiline: flags.contains('m'),
            },
        }
    }

    /// The first match at or after char index `from`.
    pub fn find_at(&self, text: &[char], from: usize) -> Option<Match> {
        let mut matcher = Matcher {
            text,
            flags: self.flags,
            caps: vec![None; self.groups + 1],
        };
        for start in from..=text.len() {
            matcher.caps.iter_mut().for_each(|c| *c = None);
            let mut end = None;
            if matcher.seq(&self.root, start, &mut |_, p| {
                end = Some(p);
                true
            }) {
                return Some(Match {
                    start,
                    end: end.unwrap_or(start),
                    caps: matcher.caps.clone(),
                });
            }
        }
        None
    }

    /// Whether the pattern matches anywhere in `text`.
    pub fn is_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        self.find_at(&chars, 0).is_some()
    }

    /// Every non-overlapping match, left to right (`re.finditer`).
    pub fn find_all(&self, text: &[char]) -> Vec<Match> {
        let mut found = Vec::new();
        let mut from = 0;
        while from <= text.len() {
            let Some(m) = self.find_at(text, from) else {
                break;
            };
            from = if m.end == m.start { m.end + 1 } else { m.end };
            found.push(m);
        }
        found
    }

    /// `re.sub(pattern, replacement, text)` with a literal replacement.
    pub fn replace_all(&self, text: &str, replacement: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for m in self.find_all(&chars) {
            out.extend(&chars[last..m.start]);
            out.push_str(replacement);
            last = m.end;
        }
        out.extend(&chars[last..]);
        out
    }

    /// `re.split(pattern, text)` for a pattern without capture groups.
    pub fn split(&self, text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let mut parts = Vec::new();
        let mut last = 0;
        for m in self.find_all(&chars) {
            parts.push(chars[last..m.start].iter().collect());
            last = m.end;
        }
        parts.push(chars[last..].iter().collect());
        parts
    }
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn alternation(&mut self) -> Vec<Vec<Node>> {
        let mut alts = vec![self.sequence()];
        while self.eat('|') {
            alts.push(self.sequence());
        }
        alts
    }

    fn sequence(&mut self) -> Vec<Node> {
        let mut nodes = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom();
            nodes.push(self.quantified(atom));
        }
        nodes
    }

    fn quantified(&mut self, atom: Node) -> Node {
        let Some((min, max)) = self.quantifier() else {
            return atom;
        };
        let lazy = self.eat('?');
        Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            lazy,
        }
    }

    /// The `* + ? {m} {m,} {m,n}` at the cursor, consumed. A `{` that is not a well-formed
    /// bound is left for the next atom to read as a literal.
    fn quantifier(&mut self) -> Option<(usize, usize)> {
        let bounds = match self.peek()? {
            '*' => (0, usize::MAX),
            '+' => (1, usize::MAX),
            '?' => (0, 1),
            '{' => {
                let close = self.chars[self.at..].iter().position(|&c| c == '}')? + self.at;
                let body: String = self.chars[self.at + 1..close].iter().collect();
                let (low, high) = match body.split_once(',') {
                    Some((low, high)) => (low, Some(high)),
                    None => (body.as_str(), None),
                };
                let min: usize = low.trim().parse().ok()?;
                let max = match high {
                    None => min,
                    Some(h) if h.trim().is_empty() => usize::MAX,
                    Some(h) => h.trim().parse().ok()?,
                };
                self.at = close;
                (min, max)
            }
            _ => return None,
        };
        self.at += 1;
        Some(bounds)
    }

    fn atom(&mut self) -> Node {
        let c = self.chars[self.at];
        self.at += 1;
        match c {
            '(' => self.group(),
            '[' => self.class(),
            '.' => Node::Any,
            '^' => Node::LineStart,
            '$' => Node::LineEnd,
            '\\' => self.escape(),
            other => Node::Lit(other),
        }
    }

    fn group(&mut self) -> Node {
        let mut cap = None;
        let mut look = None;
        if self.eat('?') {
            if self.eat('=') {
                look = Some(false);
            } else if self.eat('!') {
                look = Some(true);
            } else {
                assert!(self.eat(':'), "unsupported group syntax");
            }
        } else {
            self.groups += 1;
            cap = Some(self.groups);
        }
        let alts = self.alternation();
        assert!(self.eat(')'), "unclosed group");
        match look {
            Some(negated) => Node::Look { alts, negated },
            None => Node::Group { alts, cap },
        }
    }

    fn escape(&mut self) -> Node {
        let c = self.chars[self.at];
        self.at += 1;
        match c {
            'b' => Node::WordBoundary(true),
            'B' => Node::WordBoundary(false),
            's' | 'S' | 'w' | 'W' | 'd' | 'D' => Node::Perl(c),
            'n' => Node::Lit('\n'),
            't' => Node::Lit('\t'),
            'r' => Node::Lit('\r'),
            other => Node::Lit(other),
        }
    }

    fn class(&mut self) -> Node {
        let negated = self.eat('^');
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self.chars[self.at];
            self.at += 1;
            if c == ']' && !first {
                break;
            }
            first = false;
            let low = if c == '\\' {
                let e = self.chars[self.at];
                self.at += 1;
                match e {
                    's' | 'S' | 'w' | 'W' | 'd' | 'D' => {
                        items.push(ClassItem::Perl(e));
                        continue;
                    }
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    other => other,
                }
            } else {
                c
            };
            let is_range =
                self.peek() == Some('-') && self.chars.get(self.at + 1).is_some_and(|&n| n != ']');
            if is_range {
                self.at += 1;
                let mut high = self.chars[self.at];
                self.at += 1;
                if high == '\\' {
                    high = self.chars[self.at];
                    self.at += 1;
                }
                items.push(ClassItem::Range(low, high));
            } else {
                items.push(ClassItem::Range(low, low));
            }
        }
        Node::Class { negated, items }
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn perl_matches(kind: char, c: char) -> bool {
    match kind {
        's' => c.is_whitespace(),
        'S' => !c.is_whitespace(),
        'w' => is_word(c),
        'W' => !is_word(c),
        'd' => c.is_ascii_digit(),
        _ => !c.is_ascii_digit(),
    }
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

struct Matcher<'t> {
    text: &'t [char],
    flags: Flags,
    caps: Vec<Option<(usize, usize)>>,
}

type Cont<'a, 't> = &'a mut dyn FnMut(&mut Matcher<'t>, usize) -> bool;

impl<'t> Matcher<'t> {
    fn class_has(&self, negated: bool, items: &[ClassItem], c: char) -> bool {
        let test = |c: char| {
            items.iter().any(|item| match item {
                ClassItem::Range(low, high) => *low <= c && c <= *high,
                ClassItem::Perl(kind) => perl_matches(*kind, c),
            })
        };
        let hit = test(c)
            || (self.flags.icase && (test(fold(c)) || c.to_uppercase().next().is_some_and(&test)));
        hit != negated
    }

    /// Whether a single-character node matches the char at `pos`.
    fn one(&self, node: &Node, pos: usize) -> bool {
        let Some(&c) = self.text.get(pos) else {
            return false;
        };
        match node {
            Node::Lit(l) => *l == c || (self.flags.icase && fold(*l) == fold(c)),
            Node::Any => self.flags.dotall || c != '\n',
            Node::Perl(kind) => perl_matches(*kind, c),
            Node::Class { negated, items } => self.class_has(*negated, items, c),
            _ => false,
        }
    }

    fn seq(&mut self, nodes: &[Node], pos: usize, k: Cont<'_, 't>) -> bool {
        match nodes.split_first() {
            None => k(self, pos),
            Some((first, rest)) => self.node(first, pos, &mut |m, p| m.seq(rest, p, &mut *k)),
        }
    }

    fn word_at(&self, pos: usize) -> bool {
        self.text.get(pos).copied().is_some_and(is_word)
    }

    fn node(&mut self, node: &Node, pos: usize, k: Cont<'_, 't>) -> bool {
        match node {
            Node::Lit(_) | Node::Any | Node::Perl(_) | Node::Class { .. } => {
                self.one(node, pos) && k(self, pos + 1)
            }
            Node::LineStart => {
                let at_start =
                    pos == 0 || (self.flags.multiline && self.text.get(pos - 1) == Some(&'\n'));
                at_start && k(self, pos)
            }
            Node::LineEnd => {
                let at_end = pos == self.text.len()
                    || (self.text.get(pos) == Some(&'\n')
                        && (self.flags.multiline || pos + 1 == self.text.len()));
                at_end && k(self, pos)
            }
            Node::WordBoundary(want) => {
                let before = pos > 0 && self.word_at(pos - 1);
                (before != self.word_at(pos)) == *want && k(self, pos)
            }
            Node::Group { alts, cap } => {
                for alt in alts {
                    let hit = self.seq(alt, pos, &mut |m, p| match cap {
                        Some(index) => {
                            let old = m.caps[*index];
                            m.caps[*index] = Some((pos, p));
                            if k(m, p) {
                                return true;
                            }
                            m.caps[*index] = old;
                            false
                        }
                        None => k(m, p),
                    });
                    if hit {
                        return true;
                    }
                }
                false
            }
            Node::Look { alts, negated } => {
                let saved = self.caps.clone();
                let found = alts.iter().any(|alt| self.seq(alt, pos, &mut |_, _| true));
                if found == *negated {
                    self.caps = saved;
                    return false;
                }
                if *negated {
                    self.caps = saved;
                }
                k(self, pos)
            }
            Node::Repeat {
                node,
                min,
                max,
                lazy,
            } => {
                if matches!(
                    **node,
                    Node::Lit(_) | Node::Any | Node::Perl(_) | Node::Class { .. }
                ) {
                    self.repeat_one(node, *min, *max, *lazy, pos, k)
                } else {
                    self.repeat(node, (*min, *max, *lazy), 0, pos, k)
                }
            }
        }
    }

    /// A repeat of a single-character node, without a stack frame per character.
    fn repeat_one(
        &mut self,
        node: &Node,
        min: usize,
        max: usize,
        lazy: bool,
        pos: usize,
        k: Cont<'_, 't>,
    ) -> bool {
        if lazy {
            let mut count = 0;
            while count < min {
                if !self.one(node, pos + count) {
                    return false;
                }
                count += 1;
            }
            loop {
                if k(self, pos + count) {
                    return true;
                }
                if count < max && self.one(node, pos + count) {
                    count += 1;
                } else {
                    return false;
                }
            }
        }
        let mut count = 0;
        while count < max && self.one(node, pos + count) {
            count += 1;
        }
        if count < min {
            return false;
        }
        loop {
            if k(self, pos + count) {
                return true;
            }
            if count == min {
                return false;
            }
            count -= 1;
        }
    }

    fn repeat(
        &mut self,
        node: &Node,
        (min, max, lazy): (usize, usize, bool),
        count: usize,
        pos: usize,
        k: Cont<'_, 't>,
    ) -> bool {
        let more = |m: &mut Matcher<'t>, k: Cont<'_, 't>| {
            m.node(node, pos, &mut |m, p| {
                if p == pos && count >= min {
                    return false;
                }
                m.repeat(node, (min, max, lazy), count + 1, p, &mut *k)
            })
        };
        if lazy {
            if count >= min && k(self, pos) {
                return true;
            }
            return count < max && more(self, k);
        }
        if count < max && more(self, &mut *k) {
            return true;
        }
        count >= min && k(self, pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(pattern: &str, flags: &str, text: &str) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        Pattern::new(pattern, flags)
            .find_at(&chars, 0)
            .map(|m| chars[m.start..m.end].iter().collect())
    }

    #[test]
    fn literals_classes_and_word_boundaries_match_as_in_python() {
        assert_eq!(find(r"\bcat\b", "i", "a Cat sat"), Some("Cat".into()));
        assert_eq!(find(r"\bcat\b", "", "concatenate"), None);
        assert_eq!(find(r"[^A-Z0-9]+", "", "AB-_c1"), Some("-_c".into()));
        assert_eq!(
            find(r"[a-z0-9'_-]+", "", "it's-ok!"),
            Some("it's-ok".into())
        );
        assert_eq!(find(r"[\W_]+", "", "ab_ !c"), Some("_ !".into()));
    }

    #[test]
    fn lookahead_and_lazy_group_repeats_work_together() {
        let tempered = r"\bmake\b(?:(?!\b(?:a|an|the)\s+(?:new|different)\b).){0,40}?\bit\b";
        assert!(find(tempered, "is", "Make it shorter").is_some());
        assert!(find(tempered, "is", "make a new draft of it").is_none());
        assert_eq!(
            find(r"this\b(?=\s*(?:[?.!,;:]|$))", "i", "this."),
            Some("this".into())
        );
        assert_eq!(find(r"this\b(?=\s*(?:[?.!,;:]|$))", "i", "this one"), None);
    }

    #[test]
    fn anchors_follow_the_multiline_flag() {
        assert_eq!(find(r"^b$", "m", "a\nb\nc"), Some("b".into()));
        assert_eq!(find(r"^b$", "", "a\nb\nc"), None);
        assert_eq!(find(r"a$", "", "a\n"), Some("a".into()));
    }

    #[test]
    fn captures_and_replacement_follow_the_match() {
        let chars: Vec<char> = "key=value".chars().collect();
        let m = Pattern::new(r"(\w+)=(\w+)", "")
            .find_at(&chars, 0)
            .expect("match");
        assert_eq!(m.group(2), Some((4, 9)));
        assert_eq!(
            Pattern::new(r"\n{3,}", "").replace_all("a\n\n\n\nb", "\n\n"),
            "a\n\nb"
        );
        assert_eq!(
            Pattern::new(r"\n{2,}", "").split("a\n\nb\n\n\nc"),
            vec!["a", "b", "c"]
        );
    }

    #[test]
    fn braces_that_are_not_quantifiers_are_literal() {
        assert_eq!(find(r"a{x}", "", "a{x}"), Some("a{x}".into()));
        assert_eq!(find(r"a{2,3}", "", "aaaa"), Some("aaa".into()));
        assert_eq!(find(r"a{2,}?", "", "aaaa"), Some("aa".into()));
    }
}
