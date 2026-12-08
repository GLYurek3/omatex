//! Closing brackets automatically while typing in insert mode.
//!
//! - `(`, `[` and `{` also insert `)`, `]` and `}`, with the cursor between.
//!   After a backslash the LaTeX pairs are used: `\(` gives `\)`, `\[`
//!   gives `\]` and `\{` gives `\}`.
//! - The pair is only added where it is likely wanted: before the end of
//!   the line, a space, or punctuation, and not when the line already has
//!   more closing brackets than opening ones.
//! - Typing a closer right before the same closer steps over it when the
//!   line is balanced, so typing out `(x)` gives `(x)`, not `(x))`.
//! - Backspace in an empty pair deletes both halves.

use super::buffer::{Buffer, Pos};

fn closer_of(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn opener_of(close: char) -> Option<char> {
    match close {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

/// Is position `i` preceded by an odd number of backslashes? A bracket
/// there is part of a control symbol such as `\{`.
pub fn escaped(line: &[char], i: usize) -> bool {
    line[..i.min(line.len())]
        .iter()
        .rev()
        .take_while(|&&c| c == '\\')
        .count()
        % 2
        == 1
}

/// Opening minus closing brackets of one kind in a line. With `command`
/// the LaTeX forms (`\{ \}`) are counted, otherwise the plain ones.
fn balance(line: &[char], open: char, close: char, command: bool) -> i64 {
    let mut n = 0;
    for (i, &c) in line.iter().enumerate() {
        if (c == open || c == close) && escaped(line, i) == command {
            n += if c == open { 1 } else { -1 };
        }
    }
    n
}

/// Characters before which a new pair is welcome.
fn pair_ok_before(next: Option<char>) -> bool {
    next.is_none_or(|n| {
        n.is_whitespace() || matches!(n, ')' | ']' | '}' | '$' | ',' | '.' | ';' | ':' | '&')
    })
}

/// Type `ch` at `c`, pairing brackets. Returns the new cursor.
pub fn type_char(buf: &mut Buffer, c: Pos, ch: char) -> Pos {
    let line = buf.line(c.line);
    let next = line.get(c.col).copied();
    // Would the typed character follow an unescaped backslash?
    let command = escaped(line, c.col);

    if let Some(close) = closer_of(ch) {
        let wanted = pair_ok_before(next) && balance(line, ch, close, command) >= 0;
        if wanted {
            let text = if command {
                format!("{ch}\\{close}")
            } else {
                format!("{ch}{close}")
            };
            buf.insert(c, &text);
            return Pos::new(c.line, c.col + 1);
        }
    } else if let Some(open) = opener_of(ch) {
        if !command && next == Some(ch) && balance(line, open, ch, false) == 0 {
            // Step over the closer that is already there.
            return Pos::new(c.line, c.col + 1);
        }
        if command && next == Some('\\') && line.get(c.col + 1) == Some(&ch) {
            // `\(x\|\)`: typing `)` after the backslash steps over `\)`.
            // Count without the backslash just typed.
            let mut rest = line.to_vec();
            rest.remove(c.col - 1);
            if balance(&rest, open, ch, true) == 0 {
                buf.delete(Pos::new(c.line, c.col - 1), c);
                return Pos::new(c.line, c.col + 1);
            }
        }
    }
    buf.insert_char(c, ch)
}

/// The length of the closer right after the cursor when the cursor sits in
/// an empty pair: 1 for `(|)`, 2 for `\(|\)`.
pub fn empty_pair_len(line: &[char], col: usize) -> Option<usize> {
    if col == 0 || col >= line.len() {
        return None;
    }
    let close = closer_of(line[col - 1])?;
    if escaped(line, col - 1) {
        (line[col] == '\\' && line.get(col + 1) == Some(&close)).then_some(2)
    } else {
        (line[col] == close).then_some(1)
    }
}

/// Is the cursor between an opener and its closer, as in `{|}`?
pub fn between_pair(line: &[char], col: usize) -> bool {
    empty_pair_len(line, col).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Type `keys` into a buffer holding `text` with the cursor at `|`;
    /// returns the text with `|` at the new cursor.
    fn typed(text: &str, keys: &str) -> String {
        let at = text.find('|').unwrap();
        let mut buf = Buffer::from_str(&text.replace('|', ""));
        let mut c = Pos::new(0, text[..at].chars().count());
        for k in keys.chars() {
            c = type_char(&mut buf, c, k);
        }
        let mut s: Vec<char> = buf.line(0).to_vec();
        s.insert(c.col, '|');
        s.into_iter().collect()
    }

    #[test]
    fn pairs_brackets() {
        assert_eq!(typed("|", "("), "(|)");
        assert_eq!(typed("|", "["), "[|]");
        assert_eq!(typed("|", "{"), "{|}");
        assert_eq!(typed("\\textbf|", "{"), "\\textbf{|}");
        assert_eq!(typed("|", "{{"), "{{|}}");
    }

    #[test]
    fn latex_pairs_after_backslash() {
        assert_eq!(typed("|", "\\("), "\\(|\\)");
        assert_eq!(typed("|", "\\["), "\\[|\\]");
        assert_eq!(typed("|", "\\{"), "\\{|\\}");
        // `\\` is a line break, so `[` after it is a plain bracket.
        assert_eq!(typed("a \\\\|", "["), "a \\\\[|]");
    }

    #[test]
    fn typing_the_closer_steps_over_it() {
        assert_eq!(typed("|", "(x)"), "(x)|");
        assert_eq!(typed("|", "\\frac{a}{b}"), "\\frac{a}{b}|");
        assert_eq!(typed("|", "\\(x\\)"), "\\(x\\)|");
        assert_eq!(typed("|", "\\{1\\}"), "\\{1\\}|");
        // An extra opener on the line: the closer is really needed.
        assert_eq!(typed("((x|)", ")"), "((x)|)");
    }

    #[test]
    fn no_pair_before_words_or_extra_closers() {
        assert_eq!(typed("|word", "("), "(|word");
        assert_eq!(typed("|\\foo", "{"), "{|\\foo");
        // The line has a lone `)`: the user is closing that one.
        assert_eq!(typed("f|x)", "("), "f(|x)");
        assert_eq!(typed("a | )", "("), "a (| )");
    }

    #[test]
    fn empty_pairs() {
        let l: Vec<char> = "x()".chars().collect();
        assert_eq!(empty_pair_len(&l, 2), Some(1));
        let l: Vec<char> = "\\(\\)".chars().collect();
        assert_eq!(empty_pair_len(&l, 2), Some(2));
        let l: Vec<char> = "\\{}".chars().collect();
        assert_eq!(empty_pair_len(&l, 2), None);
        let l: Vec<char> = "(x)".chars().collect();
        assert_eq!(empty_pair_len(&l, 2), None);
        assert!(between_pair(&"{}".chars().collect::<Vec<_>>(), 1));
    }
}
