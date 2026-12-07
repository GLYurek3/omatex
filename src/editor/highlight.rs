//! A small, fast LaTeX highlighter working line by line.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Text,
    Command,
    Section,
    Env,
    Math,
    Comment,
    Brace,
    Special,
}

/// State carried from one line to the next: only display math (`\[`, `$$`)
/// spans lines; inline `$` is reset at the end of each line so an unclosed
/// dollar never colors the rest of the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineState {
    #[default]
    Normal,
    DisplayMath,
}

const SECTIONS: &[&str] = &[
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
    "title",
    "frametitle",
    "caption",
];

pub fn line_spans(line: &[char], state: LineState) -> (Vec<(usize, usize, Tok)>, LineState) {
    let mut spans: Vec<(usize, usize, Tok)> = Vec::new();
    let push = |s: usize, e: usize, t: Tok, spans: &mut Vec<(usize, usize, Tok)>| {
        if e <= s {
            return;
        }
        if let Some(last) = spans.last_mut()
            && last.2 == t
            && last.1 == s
        {
            last.1 = e;
            return;
        }
        spans.push((s, e, t));
    };
    let mut display = state == LineState::DisplayMath;
    let mut inline = false;
    // After \begin / \end, the next {...} is an environment name; after a
    // sectioning command, its argument is highlighted as a heading.
    let mut arg_kind: Option<Tok> = None;
    let mut arg_depth = 0usize;
    let mut i = 0;
    let n = line.len();
    while i < n {
        let c = line[i];
        let in_math = display || inline;
        let base = if in_math {
            Tok::Math
        } else if arg_depth > 0 {
            arg_kind.unwrap_or(Tok::Text)
        } else {
            Tok::Text
        };
        match c {
            '%' => {
                push(i, n, Tok::Comment, &mut spans);
                break;
            }
            '\\' => {
                if i + 1 < n && line[i + 1].is_ascii_alphabetic() {
                    let mut j = i + 1;
                    while j < n && line[j].is_ascii_alphabetic() {
                        j += 1;
                    }
                    if j < n && line[j] == '*' {
                        j += 1;
                    }
                    let name: String = line[i + 1..j].iter().collect();
                    let name = name.trim_end_matches('*');
                    let tok = if in_math {
                        Tok::Math
                    } else if SECTIONS.contains(&name) {
                        arg_kind = Some(Tok::Section);
                        Tok::Section
                    } else if name == "begin" || name == "end" {
                        arg_kind = Some(Tok::Env);
                        Tok::Command
                    } else {
                        Tok::Command
                    };
                    push(i, j, tok, &mut spans);
                    i = j;
                    continue;
                } else if i + 1 < n {
                    let d = line[i + 1];
                    match d {
                        '[' if !in_math => {
                            display = true;
                            push(i, i + 2, Tok::Math, &mut spans);
                        }
                        ']' if display => {
                            push(i, i + 2, Tok::Math, &mut spans);
                            display = false;
                        }
                        '(' if !in_math => {
                            inline = true;
                            push(i, i + 2, Tok::Math, &mut spans);
                        }
                        ')' if inline => {
                            push(i, i + 2, Tok::Math, &mut spans);
                            inline = false;
                        }
                        _ => push(
                            i,
                            i + 2,
                            if in_math { Tok::Math } else { Tok::Special },
                            &mut spans,
                        ),
                    }
                    i += 2;
                    continue;
                } else {
                    push(i, i + 1, Tok::Special, &mut spans);
                }
            }
            '$' => {
                if i + 1 < n && line[i + 1] == '$' {
                    if !inline {
                        display = !display;
                    }
                    push(i, i + 2, Tok::Math, &mut spans);
                    i += 2;
                    continue;
                }
                if !display {
                    inline = !inline;
                }
                push(i, i + 1, Tok::Math, &mut spans);
            }
            '{' if !in_math => {
                if arg_kind.is_some() {
                    arg_depth += 1;
                }
                push(i, i + 1, Tok::Brace, &mut spans);
            }
            '}' if !in_math => {
                if arg_depth > 0 {
                    arg_depth -= 1;
                    if arg_depth == 0 {
                        arg_kind = None;
                    }
                }
                push(i, i + 1, Tok::Brace, &mut spans);
            }
            '[' | ']' if !in_math && arg_depth == 0 => push(i, i + 1, Tok::Brace, &mut spans),
            '&' | '~' if !in_math => push(i, i + 1, Tok::Special, &mut spans),
            _ => {
                if arg_depth == 0 && arg_kind.is_some() && !c.is_whitespace() && c != '*' {
                    // The command had no braced argument.
                    arg_kind = None;
                    push(i, i + 1, Tok::Text, &mut spans);
                } else {
                    push(i, i + 1, base, &mut spans);
                }
            }
        }
        i += 1;
    }
    (
        spans,
        if display {
            LineState::DisplayMath
        } else {
            LineState::Normal
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<(String, Tok)> {
        let chars: Vec<char> = s.chars().collect();
        line_spans(&chars, LineState::Normal)
            .0
            .into_iter()
            .map(|(a, b, t)| (chars[a..b].iter().collect(), t))
            .collect()
    }

    #[test]
    fn basics() {
        let t = toks("\\section{Intro} text % note");
        assert_eq!(t[0], ("\\section".into(), Tok::Section));
        assert_eq!(t[1], ("{".into(), Tok::Brace));
        assert_eq!(t[2], ("Intro".into(), Tok::Section));
        assert_eq!(t.last().unwrap(), &("% note".into(), Tok::Comment));
        let t = toks("\\begin{equation} a $x^2$ \\% b");
        assert_eq!(t[0], ("\\begin".into(), Tok::Command));
        assert_eq!(t[2], ("equation".into(), Tok::Env));
        assert!(t.contains(&("$x^2$".into(), Tok::Math)));
        assert!(t.contains(&("\\%".into(), Tok::Special)));
    }

    #[test]
    fn display_math_spans_lines() {
        let a: Vec<char> = "\\[ x".chars().collect();
        let (_, st) = line_spans(&a, LineState::Normal);
        assert_eq!(st, LineState::DisplayMath);
        let b: Vec<char> = "y \\] z".chars().collect();
        let (sp, st2) = line_spans(&b, st);
        assert_eq!(st2, LineState::Normal);
        assert_eq!(sp[0].2, Tok::Math);
        assert_eq!(sp.last().unwrap().2, Tok::Text);
        // Unclosed inline math does not leak.
        let c: Vec<char> = "cost $5".chars().collect();
        assert_eq!(line_spans(&c, LineState::Normal).1, LineState::Normal);
    }
}
