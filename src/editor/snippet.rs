//! Tab macros: a short trigger such as `fra` that Tab turns into a piece of
//! LaTeX such as `\frac{$1}{$2}`, with places (`$1`, `$2`, ..., `$0`) that
//! Tab then moves through.
//!
//! In an expansion, `$1`...`$9` are the places, visited in order, and `$0`
//! is where the cursor ends up (the end, when there is none). `${1:text}`
//! puts `text` in the place, which typing replaces. A `$` not followed by a
//! digit or `{digit` is an ordinary dollar sign, so `$$1$` is inline math
//! with the cursor inside. A new line in the expansion keeps the current
//! indentation, and a tab is one indent step.

use serde::{Deserialize, Serialize};

use super::buffer::{Buffer, Pos};

/// A user's macro, as saved in the settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabMacro {
    pub trigger: String,
    pub expansion: String,
}

impl TabMacro {
    pub fn new(trigger: &str, expansion: &str) -> Self {
        Self {
            trigger: trigger.to_string(),
            expansion: expansion.to_string(),
        }
    }
}

/// The macros a new installation starts with.
pub fn defaults() -> Vec<TabMacro> {
    [
        ("fra", "\\frac{$1}{$2}"),
        ("sq", "\\sqrt{$1}"),
        ("sum", "\\sum_{${1:i=1}}^{${2:n}}"),
        ("int", "\\int_{$1}^{$2}"),
        ("lim", "\\lim_{${1:n} \\to ${2:\\infty}}"),
        ("mk", "$$1$"),
        ("dm", "\\[\n\t$1\n\\]"),
        ("ali", "\\begin{align*}\n\t$1\n\\end{align*}"),
        ("bf", "\\textbf{$1}"),
        ("ita", "\\textit{$1}"),
        ("sec", "\\section{$1}"),
        (
            "fig",
            "\\begin{figure}[htbp]\n\t\\centering\n\t\\includegraphics[width=${1:0.8}\\linewidth]{$2}\n\t\\caption{$3}\n\t\\label{fig:$4}\n\\end{figure}",
        ),
    ]
    .into_iter()
    .map(|(t, e)| TabMacro::new(t, e))
    .collect()
}

/// What is wrong with a trigger, if anything.
pub fn trigger_problem(trigger: &str) -> Option<&'static str> {
    if trigger.is_empty() {
        Some("Give it a trigger")
    } else if trigger.chars().any(char::is_whitespace) {
        Some("A trigger cannot contain spaces")
    } else if trigger.contains('\\') {
        Some("A trigger cannot contain \\ (Tab after a command completes it)")
    } else {
        None
    }
}

/// A place in an expansion: chars `start..end` of its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub start: usize,
    pub end: usize,
}

/// An expansion ready to insert: its text and its places in the order Tab
/// visits them. The last place is where the cursor ends up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expansion {
    pub text: String,
    pub stops: Vec<Stop>,
}

/// Turn an expansion into text, with `indent` after each new line and
/// `unit` for each tab.
pub fn parse(body: &str, indent: &str, unit: &str) -> Expansion {
    let chars: Vec<char> = body.chars().collect();
    let mut text: Vec<char> = Vec::new();
    // (number, order of appearance, stop)
    let mut found: Vec<(u32, usize, Stop)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '$'
            && let Some((n, default, next)) = placeholder(&chars, i)
        {
            let start = text.len();
            for d in default.chars() {
                push(&mut text, d, indent, unit);
            }
            found.push((
                n,
                found.len(),
                Stop {
                    start,
                    end: text.len(),
                },
            ));
            i = next;
            continue;
        }
        push(&mut text, ch, indent, unit);
        i += 1;
    }
    // $1...$9 in order, then $0 (or the end).
    found.sort_by_key(|&(n, k, _)| (if n == 0 { u32::MAX } else { n }, k));
    let mut stops: Vec<Stop> = found.iter().map(|f| f.2).collect();
    if !found.iter().any(|f| f.0 == 0) {
        stops.push(Stop {
            start: text.len(),
            end: text.len(),
        });
    } else {
        // Only one place can be the end.
        let firsts = found.iter().position(|f| f.0 == 0).unwrap();
        stops.truncate(firsts + 1);
    }
    Expansion {
        text: text.into_iter().collect(),
        stops,
    }
}

fn push(text: &mut Vec<char>, ch: char, indent: &str, unit: &str) {
    match ch {
        '\r' => {}
        '\n' => {
            text.push('\n');
            text.extend(indent.chars());
        }
        '\t' => text.extend(unit.chars()),
        _ => text.push(ch),
    }
}

/// `$N` or `${N}` / `${N:default}` at `i`: (N, default, index after it).
fn placeholder(chars: &[char], i: usize) -> Option<(u32, String, usize)> {
    let d = chars.get(i + 1)?;
    if let Some(n) = d.to_digit(10) {
        return Some((n, String::new(), i + 2));
    }
    if *d != '{' {
        return None;
    }
    let n = chars.get(i + 2)?.to_digit(10)?;
    match chars.get(i + 3)? {
        '}' => Some((n, String::new(), i + 4)),
        ':' => {
            // The default runs to the matching brace.
            let mut depth = 0usize;
            let mut j = i + 4;
            let mut out = String::new();
            while j < chars.len() {
                match chars[j] {
                    '{' => depth += 1,
                    '}' if depth == 0 => return Some((n, out, j + 1)),
                    '}' => depth -= 1,
                    _ => {}
                }
                out.push(chars[j]);
                j += 1;
            }
            None
        }
        _ => None,
    }
}

/// The macro whose trigger ends at `col` of `line`: (where the trigger
/// starts, the macro). A trigger that starts with a letter or digit must
/// start a word, so `\sum` and `summary` do not set off `sum`. The longest
/// trigger wins; between equal ones, the first in the list. Nor does a
/// trigger ending in a letter expand in the middle of a word.
pub fn find<'a>(
    line: &[char],
    col: usize,
    macros: &'a [TabMacro],
) -> Option<(usize, &'a TabMacro)> {
    let col = col.min(line.len());
    let mut best: Option<(usize, &TabMacro)> = None;
    for m in macros {
        if trigger_problem(&m.trigger).is_some() {
            continue;
        }
        let t: Vec<char> = m.trigger.chars().collect();
        if t.len() > col || line[col - t.len()..col] != t[..] {
            continue;
        }
        let start = col - t.len();
        if t[0].is_alphanumeric()
            && start > 0
            && (line[start - 1].is_alphanumeric() || matches!(line[start - 1], '\\' | '@'))
        {
            continue;
        }
        // Nor in the middle of a word.
        if t[t.len() - 1].is_alphanumeric() && line.get(col).is_some_and(|c| c.is_alphanumeric()) {
            continue;
        }
        if best.is_none_or(|(s, _)| start < s) {
            best = Some((start, m));
        }
    }
    best
}

/// A position that stays right while the text before it is edited: either
/// fixed (for places before the edits), or counted from the end of the
/// buffer and of its line (for places after them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    At(Pos),
    FromEnd { lines: usize, cols: usize },
}

impl Anchor {
    pub fn fixed(p: Pos) -> Self {
        Anchor::At(p)
    }

    pub fn from_end(buf: &Buffer, p: Pos) -> Self {
        Anchor::FromEnd {
            lines: buf.line_count() - p.line.min(buf.last_line()),
            cols: buf.line_len(p.line).saturating_sub(p.col),
        }
    }

    pub fn resolve(&self, buf: &Buffer) -> Option<Pos> {
        let p = match *self {
            Anchor::At(p) => p,
            Anchor::FromEnd { lines, cols } => {
                let line = buf.line_count().checked_sub(lines)?;
                Pos::new(line, buf.line_len(line).checked_sub(cols)?)
            }
        };
        (p.line < buf.line_count() && p.col <= buf.line_len(p.line)).then_some(p)
    }
}

/// An expanded macro whose places Tab is moving through.
#[derive(Clone, Debug)]
pub struct Active {
    /// Where the expansion starts and ends.
    pub start: Anchor,
    pub end: Anchor,
    pub stops: Vec<(Anchor, Anchor)>,
    /// The place the cursor is in.
    pub at: usize,
}

impl Active {
    /// Anchor everything for editing in place `at`: what comes after it
    /// moves with the typing, what comes before stays.
    pub fn anchor(buf: &Buffer, start: Pos, end: Pos, stops: &[(Pos, Pos)], at: usize) -> Self {
        let (cs, ce) = stops[at];
        let put = |p: Pos| {
            if p >= ce && !(p == cs && p < ce) {
                Anchor::from_end(buf, p)
            } else {
                Anchor::fixed(p)
            }
        };
        Active {
            start: Anchor::fixed(start),
            end: Anchor::from_end(buf, end),
            stops: stops
                .iter()
                .enumerate()
                .map(|(i, &(s, e))| {
                    if i == at {
                        (Anchor::fixed(s), Anchor::from_end(buf, e))
                    } else {
                        (put(s), put(e))
                    }
                })
                .collect(),
            at,
        }
    }

    /// Where everything is now: (start, end, places).
    pub fn resolve(&self, buf: &Buffer) -> Option<(Pos, Pos, Vec<(Pos, Pos)>)> {
        let start = self.start.resolve(buf)?;
        let end = self.end.resolve(buf)?;
        if end < start {
            return None;
        }
        let mut stops = Vec::with_capacity(self.stops.len());
        for (s, e) in &self.stops {
            let (s, e) = (s.resolve(buf)?, e.resolve(buf)?);
            if s < start || e > end || e < s {
                return None;
            }
            stops.push((s, e));
        }
        Some((start, end, stops))
    }
}

/// The position `k` chars into `text` inserted at `at`.
pub fn offset_pos(at: Pos, text: &str, k: usize) -> Pos {
    let mut p = at;
    for ch in text.chars().take(k) {
        if ch == '\n' {
            p = Pos::new(p.line + 1, 0);
        } else {
            p.col += 1;
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(e: &Expansion) -> Vec<String> {
        let chars: Vec<char> = e.text.chars().collect();
        e.stops
            .iter()
            .map(|s| chars[s.start..s.end].iter().collect())
            .collect()
    }

    #[test]
    fn parses_places() {
        let e = parse("\\frac{$1}{$2}", "", "  ");
        assert_eq!(e.text, "\\frac{}{}");
        assert_eq!(
            e.stops,
            [
                Stop { start: 6, end: 6 },
                Stop { start: 8, end: 8 },
                Stop { start: 9, end: 9 }
            ]
        );

        let e = parse("\\lim_{${1:n} \\to ${2:\\infty}}", "", "  ");
        assert_eq!(e.text, "\\lim_{n \\to \\infty}");
        assert_eq!(stops(&e), ["n", "\\infty", ""]);
        // Braces in a default.
        let e = parse("${1:\\mathbb{R}}x", "", "  ");
        assert_eq!(e.text, "\\mathbb{R}x");
        assert_eq!(stops(&e), ["\\mathbb{R}", ""]);

        // Order by number, $0 last wherever it is.
        let e = parse("a$0b$2c$1d", "", "  ");
        assert_eq!(e.text, "abcd");
        assert_eq!(
            e.stops,
            [
                Stop { start: 3, end: 3 },
                Stop { start: 2, end: 2 },
                Stop { start: 1, end: 1 }
            ]
        );

        // Dollars that are not places stay.
        let e = parse("$$1$ costs $5 or $x ${y} $", "", "  ");
        assert_eq!(e.text, "$$ costs  or $x ${y} $");
        assert_eq!(e.stops[0], Stop { start: 1, end: 1 });
        let e = parse("${1:open", "", "  ");
        assert_eq!(e.text, "${1:open");
        assert_eq!(e.stops, [Stop { start: 8, end: 8 }]);

        // New lines keep the indentation; tabs are indent steps.
        let e = parse("\\[\n\t$1\n\\]", "    ", "  ");
        assert_eq!(e.text, "\\[\n      \n    \\]");
        assert_eq!(
            offset_pos(Pos::new(3, 4), &e.text, e.stops[0].start),
            Pos::new(4, 6)
        );

        // No places: the cursor goes to the end.
        let e = parse("\\LaTeX{}", "", "  ");
        assert_eq!(e.stops, [Stop { start: 8, end: 8 }]);
    }

    #[test]
    fn finds_triggers_at_word_starts() {
        let ms = vec![
            TabMacro::new("sum", "S"),
            TabMacro::new("um", "U"),
            TabMacro::new("//", "F"),
            TabMacro::new("bad one", "X"),
        ];
        let line: Vec<char> = "a sum \\sum summ x// bad one".chars().collect();
        let at = |col: usize| find(&line, col, &ms).map(|(s, m)| (s, m.expansion.as_str()));
        assert_eq!(at(5), Some((2, "S")));
        assert_eq!(at(10), None, "\\sum is a command");
        assert_eq!(at(14), None, "not at the end of a word");
        assert_eq!(at(19), Some((17, "F")), "symbols need no word start");
        assert_eq!(at(27), None, "triggers with spaces are ignored");
        assert_eq!(at(0), None);
        // Longest wins.
        let ms = vec![TabMacro::new("ra", "A"), TabMacro::new("fra", "B")];
        let line: Vec<char> = "fra".chars().collect();
        assert_eq!(find(&line, 3, &ms).unwrap().1.expansion, "B");
    }

    #[test]
    fn default_macros_are_valid() {
        let ds = defaults();
        for m in &ds {
            assert_eq!(trigger_problem(&m.trigger), None, "{}", m.trigger);
            assert!(
                parse(&m.expansion, "", "  ").stops.len() >= 2,
                "{}",
                m.trigger
            );
        }
        let mut t: Vec<_> = ds.iter().map(|m| &m.trigger).collect();
        t.sort();
        t.dedup();
        assert_eq!(t.len(), ds.len(), "triggers are unique");
    }
}
