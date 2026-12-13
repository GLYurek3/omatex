//! Word count of a LaTeX document, in the spirit of Overleaf's (TeXcount):
//! words, headers, inline and display math.
//!
//! Counting starts at the main file and follows `\input`, `\include`,
//! `\subfile` and `\import`. Only the document body counts (from
//! `\begin{document}` to `\end{document}`, or everything when the main file
//! has no `\begin{document}`). Command names, comments, math, code and
//! arguments that are not prose (labels, citations, file names...) are not
//! words; section titles and captions are, and are also counted apart.

use std::collections::HashSet;

use crate::spell::{SKIP_ARGS, find, skip_group, starts_with};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Words in running text (footnotes included).
    pub text_words: usize,
    /// Words in section, chapter... titles.
    pub header_words: usize,
    /// Words in figure and table captions.
    pub caption_words: usize,
    /// `\section`, `\chapter`, `\paragraph`... commands.
    pub headers: usize,
    /// `$...$` and `\(...\)`.
    pub math_inline: usize,
    /// `\[...\]`, `$$...$$`, `equation`, `align`...
    pub math_display: usize,
    /// Files counted (the main file and those it includes).
    pub files: usize,
}

impl Counts {
    /// All words: text, headers and captions.
    pub fn words(&self) -> usize {
        self.text_words + self.header_words + self.caption_words
    }
}

/// Count the document whose main file is `main` (a project-relative path).
/// `read` gives the text of a project-relative path, or None.
pub fn count(main: &str, read: &dyn Fn(&str) -> Option<String>) -> Option<Counts> {
    let text = read(main)?;
    let has_body = text.lines().any(|l| {
        let code = l.split('%').next().unwrap_or("");
        code.contains("\\begin{document}")
    });
    let mut c = Counter {
        c: Counts::default(),
        body: !has_body,
        ended: false,
        math: None,
        skip_env: None,
        skip_depth: 0,
        depth: 0,
        groups: Vec::new(),
        read,
        seen: HashSet::new(),
    };
    c.seen.insert(normalize(main));
    c.file(&text, dir_of(main), 0);
    Some(c.c)
}

/// Count a piece of text on its own (all of it is body).
#[cfg(test)]
pub fn count_text(text: &str) -> Counts {
    let none = |_: &str| None;
    let mut c = Counter {
        c: Counts::default(),
        body: !text.contains("\\begin{document}"),
        ended: false,
        math: None,
        skip_env: None,
        skip_depth: 0,
        depth: 0,
        groups: Vec::new(),
        read: &none,
        seen: HashSet::new(),
    };
    c.file(text, String::new(), 0);
    c.c
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bucket {
    Header,
    Caption,
}

#[derive(Clone, PartialEq, Eq)]
enum Math {
    Dollar,
    DoubleDollar,
    Paren,
    Bracket,
    Env(String),
}

/// Environments counted as one display formula, whose contents are math.
const DISPLAY_ENVS: &[&str] = &[
    "equation",
    "align",
    "alignat",
    "flalign",
    "gather",
    "multline",
    "eqnarray",
    "displaymath",
    "dmath",
    "dgroup",
    "IEEEeqnarray",
    "empheq",
    "xalignat",
    "xxalignat",
];

/// Environments whose contents are not words.
const SKIP_ENVS: &[&str] = &[
    "verbatim",
    "Verbatim",
    "BVerbatim",
    "LVerbatim",
    "alltt",
    "lstlisting",
    "minted",
    "comment",
    "filecontents",
    "tikzpicture",
    "pgfpicture",
    "tikzcd",
    "circuitikz",
    "forest",
    "picture",
    "pspicture",
    "thebibliography",
    "algorithmic",
    "CD",
];

const HEADERS: &[&str] = &[
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
    "addpart",
    "addchap",
    "addsec",
    "minisec",
];

/// How deep `\input` may nest (guards against loops the name check misses).
const MAX_NESTING: usize = 16;

struct Counter<'a> {
    c: Counts,
    /// Inside the document body.
    body: bool,
    /// Past `\end{document}`.
    ended: bool,
    math: Option<Math>,
    skip_env: Option<String>,
    /// Inside a skipped `{...}` argument continuing over lines.
    skip_depth: u32,
    /// Brace depth, for header and caption arguments.
    depth: u32,
    /// Open header or caption arguments: (depth before the `{`, bucket).
    groups: Vec<(u32, Bucket)>,
    read: &'a dyn Fn(&str) -> Option<String>,
    seen: HashSet<String>,
}

/// `a/./b/../c.tex` → `a/c.tex`; None when it leaves the project.
fn clean(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

fn normalize(path: &str) -> String {
    clean(path).unwrap_or_else(|| path.to_string())
}

fn dir_of(path: &str) -> String {
    match normalize(path).rsplit_once('/') {
        Some((d, _)) => format!("{d}/"),
        None => String::new(),
    }
}

impl Counter<'_> {
    fn file(&mut self, text: &str, dir: String, nesting: usize) {
        self.c.files += 1;
        for line in text.lines() {
            if self.ended {
                return;
            }
            let chars: Vec<char> = line.chars().collect();
            self.line(&chars, &dir, nesting);
        }
    }

    /// Count an included file. `name` is as written; `.tex` is optional.
    fn include(&mut self, name: &str, base: &str, nesting: usize) {
        let name = name.trim();
        if name.is_empty() || nesting >= MAX_NESTING {
            return;
        }
        let mut tries = vec![format!("{base}{name}")];
        if !name.ends_with(".tex") {
            tries.insert(0, format!("{base}{name}.tex"));
        }
        for t in tries {
            let Some(path) = clean(&t) else { continue };
            if self.seen.contains(&path) {
                return;
            }
            if let Some(text) = (self.read)(&path) {
                self.seen.insert(path.clone());
                self.file(&text, dir_of(&path), nesting + 1);
                return;
            }
        }
    }

    fn word(&mut self) {
        if !self.body {
            return;
        }
        match self.groups.last().map(|g| g.1) {
            Some(Bucket::Header) => self.c.header_words += 1,
            Some(Bucket::Caption) => self.c.caption_words += 1,
            None => self.c.text_words += 1,
        }
    }

    /// Skip optional `[...]` groups and up to `braces` `{...}` groups.
    fn skip_args(&mut self, line: &[char], mut i: usize, mut braces: u8) -> usize {
        while i < line.len() {
            match line[i] {
                '[' => match skip_group(line, i) {
                    Ok(j) => i = j,
                    Err(_) => return line.len(),
                },
                '{' if braces > 0 => match skip_group(line, i) {
                    Ok(j) => {
                        i = j;
                        braces -= 1;
                    }
                    Err(d) => {
                        self.skip_depth = d;
                        return line.len();
                    }
                },
                ' ' if braces > 0 && line[i..].iter().find(|c| **c != ' ') == Some(&'{') => i += 1,
                _ => break,
            }
        }
        i
    }

    /// The text of a `{...}` argument at `i`, and the index after it.
    fn arg(line: &[char], mut i: usize) -> Option<(String, usize)> {
        while i < line.len() && line[i] == ' ' {
            i += 1;
        }
        if line.get(i) != Some(&'{') {
            return None;
        }
        let close = (i + 1..line.len()).find(|&k| line[k] == '}')?;
        Some((line[i + 1..close].iter().collect(), close + 1))
    }

    fn line(&mut self, line: &[char], dir: &str, nesting: usize) {
        let n = line.len();
        let mut i = 0;
        while i < n {
            if self.ended {
                return;
            }
            if let Some(env) = self.skip_env.clone() {
                match find(line, i, &format!("\\end{{{env}}}")) {
                    Some(j) => {
                        self.skip_env = None;
                        i = j + env.chars().count() + 6;
                        continue;
                    }
                    None => return,
                }
            }
            if self.skip_depth > 0 {
                while i < n && self.skip_depth > 0 {
                    match line[i] {
                        '\\' => i += 1,
                        '{' => self.skip_depth += 1,
                        '}' => self.skip_depth -= 1,
                        '%' => return,
                        _ => {}
                    }
                    i += 1;
                }
                continue;
            }
            if let Some(m) = self.math.clone() {
                let end: String = match &m {
                    Math::Dollar => "$".into(),
                    Math::DoubleDollar => "$$".into(),
                    Math::Paren => "\\)".into(),
                    Math::Bracket => "\\]".into(),
                    Math::Env(e) => format!("\\end{{{e}}}"),
                };
                let mut j = i;
                let mut found = None;
                while j < n {
                    if line[j] == '%' && (j == 0 || line[j - 1] != '\\') {
                        break;
                    }
                    if starts_with(line, j, &end) {
                        found = Some(j + end.chars().count());
                        break;
                    }
                    j += if line[j] == '\\' { 2 } else { 1 };
                }
                match found {
                    Some(k) => {
                        self.math = None;
                        i = k;
                        continue;
                    }
                    None => return,
                }
            }
            let c = line[i];
            match c {
                '%' => return,
                '\\' => {
                    if i + 1 >= n {
                        return;
                    }
                    let d = line[i + 1];
                    if !d.is_ascii_alphabetic() {
                        match d {
                            '[' => self.open_math(Math::Bracket, false),
                            '(' => self.open_math(Math::Paren, true),
                            _ => {}
                        }
                        i += 2;
                        continue;
                    }
                    let mut j = i + 1;
                    while j < n && line[j].is_ascii_alphabetic() {
                        j += 1;
                    }
                    let name: String = line[i + 1..j].iter().collect();
                    if j < n && line[j] == '*' {
                        j += 1;
                    }
                    i = self.command(line, &name, j, dir, nesting);
                    continue;
                }
                '$' => {
                    if line.get(i + 1) == Some(&'$') {
                        self.open_math(Math::DoubleDollar, false);
                        i += 2;
                    } else {
                        self.open_math(Math::Dollar, true);
                        i += 1;
                    }
                    continue;
                }
                '{' => self.depth += 1,
                '}' => {
                    self.depth = self.depth.saturating_sub(1);
                    while self.groups.last().is_some_and(|g| g.0 >= self.depth) {
                        self.groups.pop();
                    }
                }
                _ if c.is_alphanumeric() => {
                    // URLs and e-mail addresses are not words.
                    let edge = |c: char| c.is_whitespace() || "{}()~".contains(c);
                    let cs = (0..i).rev().find(|&k| edge(line[k])).map_or(0, |k| k + 1);
                    let ce = (i..n).find(|&k| edge(line[k])).unwrap_or(n);
                    let chunk: String = line[cs..ce].iter().collect();
                    if chunk.contains("://") || chunk.contains("www.") || chunk.contains('@') {
                        i = ce;
                        continue;
                    }
                    // Letters and digits, joined by apostrophes and hyphens.
                    let mut j = i;
                    while j < n {
                        if line[j].is_alphanumeric() {
                            j += 1;
                        } else if matches!(line[j], '\'' | '’' | '-')
                            && line.get(j + 1).is_some_and(|c| c.is_alphanumeric())
                        {
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    self.word();
                    i = j;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn open_math(&mut self, m: Math, inline: bool) {
        if self.body {
            if inline {
                self.c.math_inline += 1;
            } else {
                self.c.math_display += 1;
            }
        }
        self.math = Some(m);
    }

    /// Handle `\name` whose name ends before `j`; returns where to go on.
    fn command(&mut self, line: &[char], name: &str, j: usize, dir: &str, nesting: usize) -> usize {
        let n = line.len();
        match name {
            "begin" => {
                let Some((env, k)) = Self::arg(line, j) else {
                    return j;
                };
                let env = env.trim().to_string();
                let base = env.trim_end_matches('*');
                if env == "document" {
                    self.body = true;
                    return k;
                }
                if DISPLAY_ENVS.contains(&base) {
                    self.open_math(Math::Env(env), false);
                    return k;
                }
                if base == "math" {
                    self.open_math(Math::Env(env), true);
                    return k;
                }
                if SKIP_ENVS.contains(&base) {
                    self.skip_env = Some(env);
                    return k;
                }
                // \begin{tabular}{lll}, \begin{figure}[h], \begin{minipage}{5cm}...
                self.skip_args(line, k, u8::MAX)
            }
            "end" => {
                let Some((env, k)) = Self::arg(line, j) else {
                    return j;
                };
                if env.trim() == "document" {
                    self.ended = true;
                    return n;
                }
                k
            }
            "input" | "include" | "subfile" => {
                let Some((file, k)) = Self::arg(line, j) else {
                    return j;
                };
                // \input and \include are relative to the main file's folder,
                // \subfile to the current one.
                let base = if name == "subfile" { dir } else { "" };
                self.include(&file, base, nesting);
                k
            }
            "import" | "subimport" | "inputfrom" | "subinputfrom" | "includefrom"
            | "subincludefrom" => {
                let Some((folder, k)) = Self::arg(line, j) else {
                    return j;
                };
                let Some((file, k2)) = Self::arg(line, k) else {
                    return k;
                };
                let folder = folder.trim().trim_end_matches('/');
                let base = if name.starts_with("sub") {
                    format!("{dir}{folder}/")
                } else {
                    format!("{folder}/")
                };
                self.include(&file, &base, nesting);
                k2
            }
            "verb" | "lstinline" => {
                if j < n {
                    let delim = if line[j] == '{' { '}' } else { line[j] };
                    (j + 1..n).find(|&k| line[k] == delim).map_or(n, |k| k + 1)
                } else {
                    j
                }
            }
            "mintinline" => {
                let k = self.skip_args(line, j, 1);
                Self::arg(line, k).map_or(k, |(_, k2)| k2)
            }
            _ if HEADERS.contains(&name) => {
                if self.body {
                    self.c.headers += 1;
                }
                // The short title in [...] is not counted twice.
                let k = self.skip_args(line, j, 0);
                if line.get(k) == Some(&'{') {
                    self.groups.push((self.depth, Bucket::Header));
                }
                k
            }
            "caption" | "subcaption" | "captionof" => {
                let k = if name == "captionof" {
                    self.skip_args(line, j, 1)
                } else {
                    self.skip_args(line, j, 0)
                };
                if line.get(k) == Some(&'{') {
                    self.groups.push((self.depth, Bucket::Caption));
                }
                k
            }
            _ => {
                let braces = SKIP_ARGS
                    .iter()
                    .find(|(c, _)| *c == name)
                    .map_or(0, |(_, b)| *b);
                self.skip_args(line, j, braces)
            }
        }
    }
}

/// `12345` → `12,345`.
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn words_and_what_is_not_a_word() {
        let c = count_text("Hello world, it's a well-known test.");
        assert_eq!(c.words(), 6);
        let c = count_text(
            "See \\ref{fig:a} and \\cite[p.~4]{knuth}. % a comment with words\n\
             \\textbf{Bold text} and \\emph{this}. \\url{https://x.org} www.a.com me@x.org\n\
             \\verb|not words| \\label{sec:x} \\includegraphics[width=3cm]{figs/plot}\n\
             There are 3 apples in 2024.",
        );
        // See and Bold text and this There are 3 apples in 2024
        assert_eq!(c.words(), 12, "{c:?}");
    }

    #[test]
    fn math_inline_and_display() {
        let c = count_text(
            "Let $x$ and \\(y\\) be real, so $$z$$ and \\[ w = 1 \\] hold.\n\
             \\begin{equation} a + b \\end{equation}\n\
             \\begin{align*}\n  c &= d \\\\\n  \\text{words} &= e\n\\end{align*}\n\
             An inline \\begin{math} q \\end{math} too.",
        );
        assert_eq!((c.math_inline, c.math_display), (3, 4), "{c:?}");
        // Let and be real so and hold An inline too
        assert_eq!(c.words(), 10, "{c:?}");
    }

    #[test]
    fn headers_and_captions_count_apart() {
        let c = count_text(
            "\\section{Introduction to Things}\nSome text.\n\
             \\subsection*[Short]{A Longer Title}\n\
             \\begin{figure}[h]\n\\centering\n\\caption{A nice plot}\\label{f}\n\\end{figure}\n\
             \\paragraph{Note} More.",
        );
        assert_eq!(c.headers, 3);
        assert_eq!(c.header_words, 3 + 3 + 1);
        assert_eq!(c.caption_words, 3);
        assert_eq!(c.text_words, 3);
        assert_eq!(c.words(), 13);
    }

    #[test]
    fn only_the_body_counts() {
        let c = count_text(
            "\\documentclass{article}\n\\usepackage{amsmath}\n\\title{My Title}\n\
             \\newcommand{\\R}{\\mathbb{R}}\n\
             \\begin{document}\n\\maketitle\nOne two three.\n\\end{document}\nAfter the end.",
        );
        assert_eq!(c.words(), 3);
        assert_eq!(c.files, 1);
    }

    #[test]
    fn code_and_drawings_are_skipped() {
        let c = count_text(
            "Before.\n\\begin{verbatim}\nlots of words here\n\\end{verbatim}\n\
             \\begin{lstlisting}[language=Python]\nprint('hi')\n\\end{lstlisting}\n\
             \\begin{tikzpicture}\n\\node {label text};\n\\end{tikzpicture}\n\
             \\begin{tabular}{ll}\nCell one & cell two \\\\\n\\end{tabular}\nAfter.",
        );
        // Before Cell one cell two After
        assert_eq!(c.words(), 6, "{c:?}");
    }

    #[test]
    fn included_files_are_followed() {
        let files: HashMap<&str, &str> = HashMap::from([
            (
                "main.tex",
                "\\documentclass{book}\n\\begin{document}\nIntro words.\n\
                 \\input{chapters/one}\n\\include{chapters/two.tex}\n\
                 \\input{chapters/one}\n\\input{missing}\n\\end{document}",
            ),
            (
                "chapters/one.tex",
                "\\chapter{First}\nAlpha beta $x$.\n\\subfile{part}\n\\input{main}",
            ),
            ("chapters/part.tex", "Gamma delta."),
            ("chapters/two.tex", "\\chapter{Second}\nEpsilon \\[y\\]"),
        ]);
        let read = |p: &str| files.get(p).map(|s| s.to_string());
        let c = count("main.tex", &read).unwrap();
        // Intro words, First, Alpha beta, Gamma delta, Second, Epsilon
        assert_eq!(c.words(), 9, "{c:?}");
        assert_eq!((c.headers, c.math_inline, c.math_display), (2, 1, 1));
        // main, one, part, two; one is not counted twice, main not again.
        assert_eq!(c.files, 4);
        assert!(count("nope.tex", &read).is_none());
        // Paths cannot leave the project.
        assert_eq!(clean("a/../../b"), None);
        assert_eq!(clean("./a/./b/../c.tex").as_deref(), Some("a/c.tex"));
    }

    #[test]
    fn thousands_separators() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1234567), "1,234,567");
    }
}
