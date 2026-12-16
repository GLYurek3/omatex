//! The file outline: the sections of the open `.tex` file, as in Overleaf.
//!
//! It lists `\book`, `\part`, `\chapter`, `\section`, `\subsection`,
//! `\subsubsection`, `\paragraph` and `\subparagraph` (starred or not),
//! nested by level. Clicking a heading moves the cursor to it; the heading
//! the cursor is in is highlighted. Headings in comments and verbatim
//! environments do not count, and neither do files pulled in with `\input`
//! or `\include` (as in Overleaf).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};

use crate::theme::Colors;

/// Sectioning commands from the top level down.
const LEVELS: [&str; 8] = [
    "book",
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
];

/// Environments whose content is not LaTeX.
const VERBATIM: [&str; 6] = [
    "verbatim",
    "Verbatim",
    "lstlisting",
    "minted",
    "comment",
    "verbatim*",
];

/// The longest title read, in characters.
const MAX_TITLE: usize = 2000;

#[derive(Clone, Debug, PartialEq)]
pub struct Heading {
    /// 0 for `\book` ... 7 for `\subparagraph`.
    pub level: usize,
    pub title: String,
    /// Where the command starts (line and column from 0, in characters).
    pub line: usize,
    pub col: usize,
}

/// Every heading in `text`, in order.
pub fn parse(text: &str) -> Vec<Heading> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let (mut line, mut col) = (0usize, 0usize);
    let mut i = 0;
    // Steps over one character, keeping line and column.
    macro_rules! step {
        () => {{
            if chars[i] == '\n' {
                line += 1;
                col = 0;
            } else {
                col += 1;
            }
            i += 1;
        }};
    }
    while i < chars.len() {
        match chars[i] {
            '%' => {
                while i < chars.len() && chars[i] != '\n' {
                    step!();
                }
            }
            '\\' => {
                let (start_line, start_col) = (line, col);
                step!();
                let name_start = i;
                while i < chars.len() && chars[i].is_ascii_alphabetic() {
                    step!();
                }
                if i == name_start {
                    // An escaped character such as \% or \\.
                    if i < chars.len() {
                        step!();
                    }
                    continue;
                }
                let name: String = chars[name_start..i].iter().collect();
                if name == "begin" {
                    if let Some(env) = group_at(&chars, i)
                        && VERBATIM.contains(&env.as_str())
                    {
                        // Skip to the matching \end.
                        let end: Vec<char> = format!("\\end{{{env}}}").chars().collect();
                        while i < chars.len() && !chars[i..].starts_with(&end) {
                            step!();
                        }
                        for _ in 0..end.len().min(chars.len() - i) {
                            step!();
                        }
                    }
                    continue;
                }
                let Some(level) = LEVELS.iter().position(|l| *l == name) else {
                    continue;
                };
                // [*] [whitespace] [[short title]] [whitespace] {title}
                let mut j = i;
                if j < chars.len() && chars[j] == '*' {
                    j += 1;
                }
                j = skip_space(&chars, j);
                if j < chars.len() && chars[j] == '[' {
                    match skip_bracket(&chars, j) {
                        Some(k) => j = skip_space(&chars, k),
                        None => continue,
                    }
                }
                if j >= chars.len() || chars[j] != '{' {
                    continue;
                }
                let Some((title, end)) = read_group(&chars, j) else {
                    continue;
                };
                out.push(Heading {
                    level,
                    title: clean_title(&title),
                    line: start_line,
                    col: start_col,
                });
                while i < end {
                    step!();
                }
            }
            _ => step!(),
        }
    }
    out
}

/// Spaces and at most one line break (a blank line ends the command).
fn skip_space(chars: &[char], mut j: usize) -> usize {
    let mut breaks = 0;
    while j < chars.len() && chars[j].is_whitespace() {
        if chars[j] == '\n' {
            breaks += 1;
            if breaks > 1 {
                break;
            }
        }
        j += 1;
    }
    j
}

/// The index after a `[...]` group starting at `j`.
fn skip_bracket(chars: &[char], j: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut k = j;
    while k < chars.len() && k - j <= MAX_TITLE {
        match chars[k] {
            '\\' => k += 1,
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ']' if depth == 0 => return Some(k + 1),
            _ => {}
        }
        k += 1;
    }
    None
}

/// The text of a `{...}` group starting at `j` (braces inside are kept),
/// and the index after it.
fn read_group(chars: &[char], j: usize) -> Option<(String, usize)> {
    let mut depth = 0usize;
    let mut k = j;
    let mut out = String::new();
    while k < chars.len() && k - j <= MAX_TITLE {
        let ch = chars[k];
        match ch {
            '\\' => {
                out.push(ch);
                if let Some(&next) = chars.get(k + 1) {
                    out.push(next);
                }
                k += 2;
                continue;
            }
            '%' => {
                // A comment inside the title: skip to the line's end.
                while k < chars.len() && chars[k] != '\n' {
                    k += 1;
                }
                continue;
            }
            '{' => {
                depth += 1;
                if depth > 1 {
                    out.push(ch);
                }
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((out, k + 1));
                }
                out.push(ch);
            }
            _ => out.push(ch),
        }
        k += 1;
    }
    None
}

/// The name in `{...}` right after `\begin` (spaces allowed before it).
fn group_at(chars: &[char], j: usize) -> Option<String> {
    let j = skip_space(chars, j);
    if chars.get(j) != Some(&'{') {
        return None;
    }
    let end = chars[j..].iter().take(40).position(|c| *c == '}')?;
    Some(chars[j + 1..j + end].iter().collect())
}

/// A title as shown: `\label{...}` dropped, `~` and line breaks as spaces.
fn clean_title(raw: &str) -> String {
    let mut s = raw.to_string();
    while let Some(at) = s.find("\\label{") {
        let rest = &s[at + 7..];
        let Some(end) = rest.find('}') else { break };
        s.replace_range(at..at + 7 + end + 1, "");
    }
    let s = s.replace('~', " ");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() { "…".to_string() } else { s }
}

/// For each heading, whether later headings sit under it.
fn has_children(hs: &[Heading]) -> Vec<bool> {
    (0..hs.len())
        .map(|i| hs.get(i + 1).is_some_and(|n| n.level > hs[i].level))
        .collect()
}

/// How deep each heading is shown: one step under the nearest heading of
/// a higher level before it.
fn depths(hs: &[Heading]) -> Vec<usize> {
    let mut stack: Vec<usize> = Vec::new();
    hs.iter()
        .map(|h| {
            while stack.last().is_some_and(|l| *l >= h.level) {
                stack.pop();
            }
            stack.push(h.level);
            stack.len() - 1
        })
        .collect()
}

/// The heading the cursor is in: the last one starting at or before it.
pub fn current(hs: &[Heading], line: usize, col: usize) -> Option<usize> {
    hs.iter().rposition(|h| (h.line, h.col) <= (line, col))
}

/// A heading's key for remembering whether it is folded: its level, title
/// and how many headings with both came before it.
fn keys(hs: &[Heading]) -> Vec<String> {
    let mut seen = std::collections::HashMap::<(usize, &str), usize>::new();
    hs.iter()
        .map(|h| {
            let n = seen.entry((h.level, h.title.as_str())).or_default();
            *n += 1;
            format!("{}|{}|{}", h.level, h.title, n)
        })
        .collect()
}

/// The outline pane's state.
#[derive(Default)]
pub struct Outline {
    /// Folded headings, per file.
    folded: HashSet<(PathBuf, String)>,
    /// Headings of the file at a buffer version.
    cache: Option<(PathBuf, u64, Vec<Heading>)>,
}

impl Outline {
    /// The headings of `rel` at `version` (parsed when either changed).
    pub fn headings(
        &mut self,
        rel: &Path,
        version: u64,
        text: impl FnOnce() -> String,
    ) -> &[Heading] {
        let fresh = self
            .cache
            .as_ref()
            .is_some_and(|(r, v, _)| r == rel && *v == version);
        if !fresh {
            self.cache = Some((rel.to_path_buf(), version, parse(&text())));
        }
        &self.cache.as_ref().expect("just set").2
    }

    /// Draws the headings; returns the one clicked (line, column).
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        c: &Colors,
        rel: &Path,
        version: u64,
        text: impl FnOnce() -> String,
        cursor: (usize, usize),
    ) -> Option<(usize, usize)> {
        let hs = self.headings(rel, version, text).to_vec();
        if hs.is_empty() {
            ui.label(
                RichText::new("No sections in this file")
                    .small()
                    .color(c.faint),
            );
            return None;
        }
        let kids = has_children(&hs);
        let depth = depths(&hs);
        let keys = keys(&hs);
        let cur = current(&hs, cursor.0, cursor.1);
        let mut clicked = None;
        let mut toggle = None;
        // Headings under a folded one are hidden until a heading of its
        // level or higher.
        let mut hidden_below: Option<usize> = None;
        let font = egui::TextStyle::Button.resolve(ui.style());
        // Guide lines, as in Overleaf's outline: one down from each open
        // heading's caret, beside everything nested in it.
        let caret_w = ui.fonts_mut(|f| {
            f.layout_no_wrap("▾".to_string(), font.clone(), c.dim)
                .size()
                .x
        });
        let gap = ui.spacing().item_spacing.y;
        let guide = egui::Stroke::new(1.0, c.faint);
        for (i, h) in hs.iter().enumerate() {
            if let Some(l) = hidden_below {
                if h.level > l {
                    continue;
                }
                hidden_below = None;
            }
            let folded = self.folded.contains(&(rel.to_path_buf(), keys[i].clone()));
            if folded && kids[i] {
                hidden_below = Some(h.level);
            }
            let here = cur == Some(i);
            let row_h = ui.text_style_height(&egui::TextStyle::Button) + 6.0;
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), row_h),
                egui::Sense::click(),
            );
            let x0 = rect.left() + 4.0 + depth[i] as f32 * 14.0;
            let caret_rect = egui::Rect::from_min_max(
                egui::pos2(x0 - 2.0, rect.top()),
                egui::pos2(x0 + 14.0, rect.bottom()),
            );
            let p = ui.painter_at(rect);
            if here {
                p.rect_filled(rect, 3.0, c.raised);
            } else if resp.hovered() {
                p.rect_filled(rect, 3.0, c.raised.gamma_multiply(0.5));
            }
            // A heading shown at depth k sits in an open heading at every
            // depth above it (folded ones hide what is in them), so its row
            // carries a piece of each of their lines. Each piece also spans
            // the gap above the row, so the pieces join up.
            for j in 0..depth[i] {
                let x = ui
                    .painter()
                    .round_to_pixel_center(rect.left() + 4.0 + j as f32 * 14.0 + caret_w / 2.0);
                ui.painter()
                    .vline(x, egui::Rangef::new(rect.top() - gap, rect.bottom()), guide);
            }
            if kids[i] {
                p.text(
                    caret_rect.left_center() + egui::vec2(2.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    if folded { "▸" } else { "▾" },
                    font.clone(),
                    c.dim,
                );
            }
            let text_x = x0 + 16.0;
            let mut job = egui::text::LayoutJob::simple_singleline(
                h.title.clone(),
                font.clone(),
                if here { c.accent } else { c.fg },
            );
            job.wrap = egui::text::TextWrapping {
                max_width: (rect.right() - text_x - 4.0).max(10.0),
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let g = ui.painter().layout_job(job);
            p.galley(
                egui::pos2(text_x, rect.center().y - g.size().y / 2.0),
                g,
                c.fg,
            );
            let resp = resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!(
                    "{}\n\\{}  ·  line {}",
                    h.title,
                    LEVELS[h.level],
                    h.line + 1
                ));
            if resp.clicked() {
                let on_caret = resp
                    .interact_pointer_pos()
                    .is_some_and(|q| caret_rect.contains(q));
                if kids[i] && on_caret {
                    toggle = Some(keys[i].clone());
                } else {
                    clicked = Some((h.line, h.col));
                }
            }
        }
        if let Some(k) = toggle {
            let key = (rel.to_path_buf(), k);
            if !self.folded.remove(&key) {
                self.folded.insert(key);
            }
        }
        clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(text: &str) -> Vec<(usize, String)> {
        parse(text)
            .into_iter()
            .map(|h| (h.level, h.title))
            .collect()
    }

    #[test]
    fn finds_every_level_with_stars_and_short_titles() {
        let t = "\\book{B}\n\\part{P}\n\\chapter{C}\n\\section*{S}\n\\subsection[short]{Long one}\n\
                 \\subsubsection {Spaced}\n\\paragraph{Pa}\n\\subparagraph{Sp}\n";
        assert_eq!(
            titles(t),
            vec![
                (0, "B".into()),
                (1, "P".into()),
                (2, "C".into()),
                (3, "S".into()),
                (4, "Long one".into()),
                (5, "Spaced".into()),
                (6, "Pa".into()),
                (7, "Sp".into()),
            ]
        );
        let h = &parse("ab\n  \\section{X}")[0];
        assert_eq!((h.line, h.col), (1, 2));
    }

    #[test]
    fn comments_verbatim_and_lookalikes_do_not_count() {
        let t = "% \\section{Commented}\n\
                 text \\% \\section{Real}\n\
                 \\begin{verbatim}\n\\section{In verbatim}\n\\end{verbatim}\n\
                 \\begin{lstlisting}\\chapter{Code}\\end{lstlisting}\n\
                 \\sectionmark{Not a heading}\n\
                 \\section\n\nNo title\n\
                 \\\\section{After a line break command}\n";
        // `\\section` is a line break and the word "section".
        assert_eq!(titles(t), vec![(3, "Real".into())]);
    }

    #[test]
    fn titles_keep_their_math_and_lose_labels_and_line_breaks() {
        let t = "\\section{The $\\{x\\}$ case\n  and {nested} more\\label{sec:x}}\n\\section{A~B}\n\\section{}";
        assert_eq!(
            titles(t),
            vec![
                (3, "The $\\{x\\}$ case and {nested} more".into()),
                (3, "A B".into()),
                (3, "…".into())
            ]
        );
    }

    #[test]
    fn nesting_and_the_current_heading() {
        let hs = parse(
            "\\chapter{One}\n\\section{A}\n\\subsection{A1}\n\\section{B}\n\\chapter{Two}\n\\subsection{Deep}\n",
        );
        assert_eq!(depths(&hs), vec![0, 1, 2, 1, 0, 1]);
        assert_eq!(
            has_children(&hs),
            vec![true, true, false, false, true, false]
        );
        assert_eq!(current(&hs, 0, 0), Some(0));
        assert_eq!(current(&hs, 2, 5), Some(2));
        assert_eq!(current(&hs, 3, 0), Some(3));
        assert_eq!(current(&parse("x\n\\section{S}"), 0, 1), None);
    }

    #[test]
    fn unfinished_headings_are_left_out() {
        assert_eq!(titles("\\section{Never closed"), vec![]);
        assert_eq!(titles("\\section[open{x}"), vec![]);
        // Repeated titles get different keys.
        let hs = parse("\\section{X}\\section{X}");
        let k = keys(&hs);
        assert_ne!(k[0], k[1]);
    }
}
