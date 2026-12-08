//! LaTeX source formatter.
//!
//! It only ever changes whitespace that TeX ignores:
//! - indentation at the start of lines (TeX skips leading blanks),
//! - trailing whitespace (TeX drops it when it reads a line),
//! - runs of blank lines, collapsed to one (one or many blank lines are the
//!   same paragraph break),
//! - spaces around `&` in alignment environments (cell edges are trimmed in
//!   tables, and spaces mean nothing in math).
//!
//! Verbatim-like environments (`verbatim`, `lstlisting`, `minted`, ...),
//! `\verb`, `\url` and friends are never touched. As a final safety net the
//! result must be identical to the input once all whitespace is removed;
//! otherwise formatting is refused and the text is left alone.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Debug)]
pub struct FormatOptions {
    /// One level of indentation (spaces or a tab).
    pub indent: String,
    /// Collapse runs of blank lines into one. Changes the line count, so it
    /// is only used when formatting a whole document.
    pub collapse_blank_lines: bool,
    /// Line up the `&` columns of tables and aligned equations.
    pub align_tables: bool,
}

impl FormatOptions {
    pub fn new(shiftwidth: usize, expandtab: bool) -> Self {
        Self {
            indent: if expandtab {
                " ".repeat(shiftwidth.clamp(1, 16))
            } else {
                "\t".into()
            },
            collapse_blank_lines: true,
            align_tables: true,
        }
    }
}

#[derive(Debug)]
pub struct Formatted {
    pub lines: Vec<String>,
    /// For every input line, the index of the output line it became (or, for
    /// a removed blank line, the line just before it).
    pub line_map: Vec<usize>,
}

/// Environments whose content is taken literally.
const VERBATIM_ENVS: &[&str] = &[
    "verbatim",
    "verbatim*",
    "Verbatim",
    "Verbatim*",
    "BVerbatim",
    "BVerbatim*",
    "LVerbatim",
    "LVerbatim*",
    "SaveVerbatim",
    "VerbatimOut",
    "alltt",
    "lstlisting",
    "minted",
    "comment",
    "filecontents",
    "filecontents*",
    "luacode",
    "luacode*",
    "pycode",
    "pyblock",
    "sageblock",
    "sagesilent",
    "tcblisting",
    "asy",
];

/// Environments whose body is not indented.
const NO_INDENT_ENVS: &[&str] = &["document"];

/// Environments made of `\item`s: text after an `\item` hangs one level deeper.
const LIST_ENVS: &[&str] = &[
    "itemize",
    "itemize*",
    "enumerate",
    "enumerate*",
    "description",
    "description*",
    "list",
    "compactitem",
    "compactenum",
    "compactdesc",
    "asparaitem",
    "asparaenum",
    "inparaitem",
    "inparaenum",
];

/// Environments whose rows are split into cells by `&`.
const ALIGN_ENVS: &[&str] = &[
    "tabular",
    "tabular*",
    "tabularx",
    "tabulary",
    "longtable",
    "longtable*",
    "array",
    "tblr",
    "longtblr",
    "NiceTabular",
    "NiceArray",
    "align",
    "align*",
    "alignat",
    "alignat*",
    "flalign",
    "flalign*",
    "aligned",
    "alignedat",
    "split",
    "eqnarray",
    "eqnarray*",
    "matrix",
    "pmatrix",
    "bmatrix",
    "Bmatrix",
    "vmatrix",
    "Vmatrix",
    "smallmatrix",
    "cases",
    "dcases",
    "rcases",
];

/// Commands that may follow `\\` at the end of a table row, or make up a
/// line on their own (rules and spacing).
const RULES: &str = r"\\(?:hline|toprule|midrule|bottomrule|morecmidrules|nopagebreak|pagebreak|newpage|addlinespace(?:\s*\[[^\]]*\])?|cline\s*\{[^}]*\}|hhline\s*\{[^}]*\}|cmidrule\s*(?:\([^)]*\))?\s*\{[^}]*\}|specialrule\s*\{[^}]*\}\s*\{[^}]*\}\s*\{[^}]*\}|noalign\s*\{[^}]*\})";

static RULE_ONLY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\s*(?:{RULES}\s*)+$")).unwrap());
static ROW_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"\\\\\*?\s*(?:\[[^\]]*\])?\s*(?:{RULES}\s*)*$")).unwrap()
});
/// Environments that packages turn into verbatim ones.
static VERBATIM_DEFS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\\(?:DefineVerbatimEnvironment|lstnewenvironment|newtcblisting|DeclareTCBListing|NewTCBListing)\s*\{([^}]+)\}|\\newminted\s*\[([^\]]+)\]|\\newminted\s*\{([^}]+)\}",
    )
    .unwrap()
});

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Open,
    Close,
    Begin,
    End,
    MathOpen(char),
    MathClose(char),
    Item,
    Amp,
    RowBreak,
    Opaque,
}

#[derive(Clone, Debug)]
struct Tok {
    kind: Kind,
    start: usize,
    end: usize,
    name: String,
}

struct Scan {
    toks: Vec<Tok>,
    /// Where a `%` comment starts (or the line length).
    code_end: usize,
    /// A verbatim environment starts on this line; scanning stopped there.
    verbatim: Option<String>,
}

fn is_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '@'
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// The index just past the `}` matching the `{` at `open`, or the line end.
fn skip_group(chars: &[char], open: usize) -> usize {
    let mut depth = 0usize;
    let mut i = open;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    chars.len()
}

fn scan(chars: &[char], verbatim_envs: &HashSet<String>) -> Scan {
    let n = chars.len();
    let mut toks = Vec::new();
    let mut i = 0;
    let tok = |kind, start, end| Tok {
        kind,
        start,
        end,
        name: String::new(),
    };
    while i < n {
        match chars[i] {
            '%' => {
                return Scan {
                    toks,
                    code_end: i,
                    verbatim: None,
                };
            }
            '{' => {
                toks.push(tok(Kind::Open, i, i + 1));
                i += 1;
            }
            '}' => {
                toks.push(tok(Kind::Close, i, i + 1));
                i += 1;
            }
            '&' => {
                toks.push(tok(Kind::Amp, i, i + 1));
                i += 1;
            }
            '\\' if i + 1 < n && is_letter(chars[i + 1]) => {
                let mut j = i + 1;
                while j < n && is_letter(chars[j]) {
                    j += 1;
                }
                let word: String = chars[i + 1..j].iter().collect();
                match word.as_str() {
                    "begin" | "end" => {
                        let mut k = j;
                        while k < n && is_blank(chars[k]) {
                            k += 1;
                        }
                        let close = if k < n && chars[k] == '{' {
                            (k + 1..n).find(|&m| chars[m] == '}')
                        } else {
                            None
                        };
                        let Some(close) = close else {
                            i = j;
                            continue;
                        };
                        let name: String = chars[k + 1..close].iter().collect();
                        let begin = word == "begin";
                        toks.push(Tok {
                            kind: if begin { Kind::Begin } else { Kind::End },
                            start: i,
                            end: close + 1,
                            name: name.clone(),
                        });
                        i = close + 1;
                        if begin && verbatim_envs.contains(&name) {
                            return Scan {
                                toks,
                                code_end: n,
                                verbatim: Some(name),
                            };
                        }
                    }
                    "verb" => {
                        let mut k = j;
                        if k < n && chars[k] == '*' {
                            k += 1;
                        }
                        let end = if k < n {
                            let delim = chars[k];
                            (k + 1..n).find(|&m| chars[m] == delim).map_or(n, |m| m + 1)
                        } else {
                            n
                        };
                        toks.push(tok(Kind::Opaque, i, end));
                        i = end;
                    }
                    "lstinline" | "mintinline" => {
                        let mut k = j;
                        // Optional [options].
                        while k < n && is_blank(chars[k]) {
                            k += 1;
                        }
                        if k < n && chars[k] == '[' {
                            k = (k + 1..n).find(|&m| chars[m] == ']').map_or(n, |m| m + 1);
                        }
                        // \mintinline{language}
                        if word == "mintinline" && k < n && chars[k] == '{' {
                            k = skip_group(chars, k);
                        }
                        let end = if k >= n {
                            n
                        } else if chars[k] == '{' {
                            skip_group(chars, k)
                        } else {
                            let delim = chars[k];
                            (k + 1..n).find(|&m| chars[m] == delim).map_or(n, |m| m + 1)
                        };
                        toks.push(tok(Kind::Opaque, i, end));
                        i = end;
                    }
                    "url" | "path" | "href" | "nolinkurl" => {
                        let mut k = j;
                        while k < n && is_blank(chars[k]) {
                            k += 1;
                        }
                        if k < n && chars[k] == '{' {
                            let end = skip_group(chars, k);
                            toks.push(tok(Kind::Opaque, i, end));
                            i = end;
                        } else {
                            i = j;
                        }
                    }
                    "item" => {
                        toks.push(tok(Kind::Item, i, j));
                        i = j;
                    }
                    _ => i = j,
                }
            }
            '\\' if i + 1 < n => {
                let kind = match chars[i + 1] {
                    '\\' => Some(Kind::RowBreak),
                    '[' => Some(Kind::MathOpen('[')),
                    ']' => Some(Kind::MathClose('[')),
                    '(' => Some(Kind::MathOpen('(')),
                    ')' => Some(Kind::MathClose('(')),
                    _ => None,
                };
                if let Some(kind) = kind {
                    toks.push(tok(kind, i, i + 2));
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    Scan {
        toks,
        code_end: n,
        verbatim: None,
    }
}

#[derive(Clone, Debug, PartialEq)]
enum FrameKind {
    Env(String),
    Brace,
    Math(char),
}

#[derive(Debug)]
struct Frame {
    kind: FrameKind,
    id: usize,
    /// Indent level of the lines inside.
    inside: usize,
    opened_line: usize,
    list: bool,
    item_seen: bool,
    /// Index into the table groups, for alignment environments.
    group: Option<usize>,
    /// The previous row of this table ended (with `\\` or a rule).
    row_done: bool,
}

#[derive(Debug)]
struct Row {
    out: usize,
    candidate: bool,
    ends: bool,
    rule_only: bool,
}

fn is_closer(t: &Tok) -> bool {
    matches!(t.kind, Kind::Close | Kind::End | Kind::MathClose(_))
}

fn close(stack: &mut Vec<Frame>, t: &Tok) {
    match t.kind {
        // `}` closes the nearest brace group, and any environments left
        // open inside it (as in `\newenvironment{x}{\begin{center}}{...}`).
        Kind::Close => {
            if let Some(i) = stack.iter().rposition(|f| f.kind == FrameKind::Brace) {
                stack.truncate(i);
            }
        }
        Kind::End => {
            if let Some(i) = stack
                .iter()
                .rposition(|f| f.kind == FrameKind::Env(t.name.clone()))
            {
                stack.truncate(i);
            }
        }
        Kind::MathClose(c) => {
            if stack.last().is_some_and(|f| f.kind == FrameKind::Math(c)) {
                stack.pop();
            }
        }
        _ => {}
    }
}

/// Positions of `&` and of `\\` that are not inside braces, or None when the
/// braces of the line do not balance.
fn top_level(toks: &[Tok]) -> Option<(Vec<usize>, Vec<usize>)> {
    let (mut amps, mut breaks) = (Vec::new(), Vec::new());
    let mut depth = 0i32;
    for t in toks {
        match t.kind {
            Kind::Open => depth += 1,
            Kind::Close => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            Kind::Amp if depth == 0 => amps.push(t.start),
            Kind::RowBreak if depth == 0 => breaks.push(t.start),
            _ => {}
        }
    }
    (depth == 0).then_some((amps, breaks))
}

fn user_verbatim_envs(lines: &[String]) -> HashSet<String> {
    let mut set: HashSet<String> = VERBATIM_ENVS.iter().map(|s| s.to_string()).collect();
    for l in lines {
        for c in VERBATIM_DEFS.captures_iter(l) {
            if let Some(m) = c.get(1).or(c.get(2)) {
                set.insert(m.as_str().trim().to_string());
            } else if let Some(m) = c.get(3) {
                set.insert(format!("{}code", m.as_str().trim()));
            }
        }
    }
    set
}

/// Format a document given as lines (without line breaks).
pub fn format_lines(lines: &[String], opts: &FormatOptions) -> Result<Formatted, String> {
    let verbatim_envs = user_verbatim_envs(lines);
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut line_map = Vec::with_capacity(lines.len());
    let mut stack: Vec<Frame> = Vec::new();
    let mut groups: Vec<Vec<Row>> = Vec::new();
    let mut next_id = 0usize;
    let mut in_verbatim: Option<String> = None;
    let mut prev_blank = false;

    for (idx, line) in lines.iter().enumerate() {
        // Inside a verbatim environment: copy as is, up to its \end line.
        if let Some(name) = &in_verbatim {
            if line.contains(&format!("\\end{{{name}}}")) {
                in_verbatim = None;
            }
            out.push(line.clone());
            line_map.push(out.len() - 1);
            prev_blank = false;
            continue;
        }

        let chars: Vec<char> = line.chars().collect();
        let Some(first) = chars.iter().position(|&c| !is_blank(c)) else {
            // Blank line.
            if opts.collapse_blank_lines && prev_blank {
                line_map.push(out.len().saturating_sub(1));
            } else {
                out.push(String::new());
                line_map.push(out.len() - 1);
            }
            prev_blank = true;
            continue;
        };
        prev_blank = false;

        let sc = scan(&chars, &verbatim_envs);

        // Closers at the start of the line dedent the line itself.
        let mut ti = 0;
        let mut pos = first;
        while let Some(t) = sc.toks.get(ti) {
            if is_closer(t) && chars[pos..t.start].iter().all(|&c| is_blank(c)) {
                close(&mut stack, t);
                pos = t.end;
                ti += 1;
            } else {
                break;
            }
        }
        let leading_closers = ti;
        let starts_with_item = sc
            .toks
            .first()
            .is_some_and(|t| t.kind == Kind::Item && t.start == first);
        let level = stack.last().map_or(0, |f| {
            f.inside + usize::from(f.list && f.item_seen && !starts_with_item)
        });
        // On an `\item` line, things opened after the item belong to the
        // item's hanging text, one level deeper than the `\item`.
        let body_level =
            level + usize::from(starts_with_item && stack.last().is_some_and(|f| f.list));
        let top_before = stack.last().map(|f| f.id);
        let depth_before = stack.len();

        for t in &sc.toks[ti..] {
            let push =
                |stack: &mut Vec<Frame>, next_id: &mut usize, kind: FrameKind, indent: bool| {
                    let same_line = stack.last().filter(|f| f.opened_line == idx);
                    let inside = match (indent, same_line) {
                        (true, Some(f)) => f.inside,
                        (true, None) => body_level + 1,
                        (false, _) => level,
                    };
                    *next_id += 1;
                    stack.push(Frame {
                        kind,
                        id: *next_id,
                        inside,
                        opened_line: idx,
                        list: false,
                        item_seen: false,
                        group: None,
                        row_done: true,
                    });
                };
            match t.kind {
                Kind::Open => push(&mut stack, &mut next_id, FrameKind::Brace, true),
                Kind::MathOpen(c) => push(&mut stack, &mut next_id, FrameKind::Math(c), true),
                Kind::Begin => {
                    // A verbatim environment is never pushed: its body is copied.
                    if sc.verbatim.as_deref() == Some(t.name.as_str()) {
                        continue;
                    }
                    let indent = !NO_INDENT_ENVS.contains(&t.name.as_str());
                    push(
                        &mut stack,
                        &mut next_id,
                        FrameKind::Env(t.name.clone()),
                        indent,
                    );
                    let f = stack.last_mut().unwrap();
                    f.list = LIST_ENVS.contains(&t.name.as_str());
                    if ALIGN_ENVS.contains(&t.name.as_str()) {
                        f.group = Some(groups.len());
                        groups.push(Vec::new());
                    }
                }
                Kind::Close | Kind::End | Kind::MathClose(_) => close(&mut stack, t),
                Kind::Item => {
                    if let Some(f) = stack.last_mut().filter(|f| f.list) {
                        f.item_seen = true;
                    }
                }
                Kind::Amp | Kind::RowBreak | Kind::Opaque => {}
            }
        }

        // The formatted line.
        let indent = opts.indent.repeat(level);
        let body: String = if let Some(name) = &sc.verbatim {
            // The rest of a verbatim \begin line belongs to the environment.
            let rest: String = chars[first..].iter().collect();
            if !rest.contains(&format!("\\end{{{name}}}")) {
                in_verbatim = Some(name.clone());
            }
            rest
        } else {
            chars[first..]
                .iter()
                .collect::<String>()
                .trim_end()
                .to_string()
        };
        out.push(format!("{indent}{body}"));
        line_map.push(out.len() - 1);

        // Table rows: remember them for alignment.
        if opts.align_tables && sc.verbatim.is_none() {
            let code: String = chars[first..sc.code_end.max(first)].iter().collect();
            let code = code.trim_end();
            let flat = leading_closers == 0
                && stack.len() == depth_before
                && stack.last().map(|f| f.id) == top_before;
            if let Some(f) = top_before.and_then(|id| stack.iter_mut().find(|f| f.id == id))
                && let Some(g) = f.group
                && !code.is_empty()
            {
                let rule_only = RULE_ONLY.is_match(code);
                let ends = rule_only || ROW_END.is_match(code);
                if flat {
                    let candidate = f.row_done
                        && !sc.toks.iter().any(|t| t.kind == Kind::Opaque)
                        && top_level(&sc.toks).is_some_and(|(amps, breaks)| {
                            !amps.is_empty() && breaks.iter().all(|b| b > amps.last().unwrap())
                        });
                    groups[g].push(Row {
                        out: out.len() - 1,
                        candidate,
                        ends,
                        rule_only,
                    });
                }
                f.row_done = ends;
            }
        }
    }

    if opts.align_tables {
        for g in &groups {
            align_group(&mut out, g, &verbatim_envs);
        }
    }

    // The safety net: nothing but whitespace may have changed.
    let squash = |it: &mut dyn Iterator<Item = &String>| -> String {
        it.flat_map(|l| l.chars())
            .filter(|c| !c.is_whitespace())
            .collect()
    };
    if squash(&mut lines.iter()) != squash(&mut out.iter()) {
        return Err(
            "The formatter would have changed more than whitespace, so nothing was changed".into(),
        );
    }
    if !opts.collapse_blank_lines && out.len() != lines.len() {
        return Err("The formatter changed the number of lines, so nothing was changed".into());
    }
    Ok(Formatted {
        lines: out,
        line_map,
    })
}

/// Does an alignment cell start with a relation, as in `x &= 1`? Those keep
/// the `&` against the relation, the usual way to write equations.
fn is_relation(cell: &str) -> bool {
    const RELATIONS: &[&str] = &[
        "\\leq",
        "\\geq",
        "\\le",
        "\\ge",
        "\\neq",
        "\\ne",
        "\\approx",
        "\\equiv",
        "\\sim",
        "\\simeq",
        "\\cong",
        "\\propto",
        "\\to",
        "\\in",
        "\\subset",
        "\\subseteq",
        "\\iff",
        "\\implies",
        "\\Rightarrow",
        "\\Leftrightarrow",
        "\\coloneqq",
        "\\defeq",
    ];
    if cell.starts_with(['=', '<', '>', ':']) {
        return true;
    }
    RELATIONS.iter().any(|r| {
        cell.strip_prefix(r)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic()))
    })
}

/// Line up the `&` of the complete one-line rows of one table.
fn align_group(out: &mut [String], rows: &[Row], verbatim_envs: &HashSet<String>) {
    // A row without `\\` only counts when it is the last one of the table;
    // otherwise it continues on the next line.
    let eligible: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(i, r)| {
            r.candidate && (r.ends || !rows[i + 1..].iter().any(|later| !later.rule_only))
        })
        .map(|(_, r)| r.out)
        .collect();
    struct Cells {
        out: usize,
        indent: String,
        cells: Vec<String>,
        /// The cell was written right after its `&` (as in `&=`).
        tight: Vec<bool>,
        tail: String,
    }
    let mut parsed = Vec::new();
    for o in eligible {
        let chars: Vec<char> = out[o].chars().collect();
        let sc = scan(&chars, verbatim_envs);
        let Some((amps, _)) = top_level(&sc.toks) else {
            continue;
        };
        let first = chars.iter().position(|&c| !is_blank(c)).unwrap_or(0);
        let code_end = sc.code_end;
        // Whitespace before a comment is kept as it was.
        let code_last = chars[..code_end]
            .iter()
            .rposition(|&c| !is_blank(c))
            .map_or(first, |p| p + 1)
            .max(first);
        let mut cells = Vec::new();
        let mut tight = Vec::new();
        let mut start = first;
        for &a in amps.iter().chain(std::iter::once(&code_last)) {
            let a = a.min(code_last);
            let cell: String = chars[start..a.max(start)].iter().collect();
            tight.push(start > first && !cell.starts_with([' ', '\t']) && is_relation(&cell));
            cells.push(cell.trim_matches(|c| c == ' ' || c == '\t').to_string());
            start = a + 1;
        }
        parsed.push(Cells {
            out: o,
            indent: chars[..first].iter().collect(),
            cells,
            tight,
            tail: chars[code_last..].iter().collect(),
        });
    }
    let cols = parsed.iter().map(|p| p.cells.len()).max().unwrap_or(0);
    let mut width = vec![0usize; cols];
    // A `\multicolumn` shifts the columns after it, so such rows are
    // spaced but do not take part in the column widths.
    let spans = |p: &Cells| p.cells.iter().any(|c| c.contains("\\multicolumn"));
    for p in parsed.iter().filter(|p| !spans(p)) {
        for (i, c) in p
            .cells
            .iter()
            .enumerate()
            .take(p.cells.len().saturating_sub(1))
        {
            width[i] = width[i].max(c.chars().count());
        }
    }
    for p in parsed {
        let last = p.cells.len() - 1;
        let pad = !spans(&p);
        let mut code = String::new();
        for (i, c) in p.cells.iter().enumerate() {
            code.push_str(c);
            if i < last {
                if pad {
                    code.extend(std::iter::repeat_n(' ', width[i] - c.chars().count()));
                }
                code.push_str(if p.tight[i + 1] { " &" } else { " & " });
            }
        }
        let code = if width.first() == Some(&0) {
            code.trim_start()
        } else {
            &code
        };
        let code = code.trim_end();
        out[p.out] = format!("{}{}{}", p.indent, code, p.tail.trim_end());
    }
}

/// Format a whole text (lines joined with `\n`).
#[cfg(test)]
pub fn format_text(text: &str, opts: &FormatOptions) -> Result<String, String> {
    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    format_lines(&lines, opts).map(|f| f.lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(s: &str) -> String {
        format_text(s, &FormatOptions::new(2, true)).unwrap()
    }

    #[test]
    fn indents_environments_but_not_document() {
        let src = "\\begin{document}\n\\begin{figure}[h]\n\\centering\n\\includegraphics{x}\n\\end{figure}\n\\end{document}";
        assert_eq!(
            fmt(src),
            "\\begin{document}\n\\begin{figure}[h]\n  \\centering\n  \\includegraphics{x}\n\\end{figure}\n\\end{document}"
        );
    }

    #[test]
    fn list_items_and_continuations() {
        let src = "\\begin{itemize}\n\\item First\ncontinues here\n\\item Second\n\\begin{enumerate}\n\\item Inner\n\\end{enumerate}\n\\end{itemize}";
        assert_eq!(
            fmt(src),
            "\\begin{itemize}\n  \\item First\n    continues here\n  \\item Second\n    \\begin{enumerate}\n      \\item Inner\n    \\end{enumerate}\n\\end{itemize}"
        );
    }

    #[test]
    fn multiline_braces_and_definitions() {
        let src = "\\newcommand{\\foo}[1]{%\n\\textbf{#1}%\n}\n\\newenvironment{box}{%\n\\begin{center}%\n}{%\n\\end{center}%\n}";
        assert_eq!(
            fmt(src),
            "\\newcommand{\\foo}[1]{%\n  \\textbf{#1}%\n}\n\\newenvironment{box}{%\n  \\begin{center}%\n}{%\n  \\end{center}%\n}"
        );
    }

    #[test]
    fn two_openers_on_one_line_indent_once() {
        let src = "\\foo{\\bar{\nx\n}}\ny";
        assert_eq!(fmt(src), "\\foo{\\bar{\n  x\n}}\ny");
    }

    #[test]
    fn display_math() {
        assert_eq!(fmt("\\[\na + b\n\\]"), "\\[\n  a + b\n\\]");
    }

    #[test]
    fn trailing_whitespace_and_blank_lines() {
        assert_eq!(fmt("a  \n\n\n\n  b\t\n"), "a\n\nb\n");
        // Without collapsing, the line count is kept.
        let mut o = FormatOptions::new(2, true);
        o.collapse_blank_lines = false;
        assert_eq!(format_text("a\n\n\n b", &o).unwrap(), "a\n\n\nb");
    }

    #[test]
    fn verbatim_is_untouched() {
        let src = "\\begin{itemize}\n\\item x\n\\begin{verbatim}  \n   keep   \n\t{ tabs\n  \\end{verbatim}\n\\end{itemize}";
        assert_eq!(
            fmt(src),
            "\\begin{itemize}\n  \\item x\n    \\begin{verbatim}  \n   keep   \n\t{ tabs\n  \\end{verbatim}\n\\end{itemize}"
        );
        // minted with a language argument, and a user-defined verbatim env.
        let src = "\\DefineVerbatimEnvironment{code}{Verbatim}{}\n\\begin{center}\n\\begin{code}\n  {\n\\end{code}\n\\begin{minted}{python}\nif x:\n    y()\n\\end{minted}\n\\end{center}";
        assert_eq!(
            fmt(src),
            "\\DefineVerbatimEnvironment{code}{Verbatim}{}\n\\begin{center}\n  \\begin{code}\n  {\n\\end{code}\n  \\begin{minted}{python}\nif x:\n    y()\n\\end{minted}\n\\end{center}"
        );
    }

    #[test]
    fn verb_url_and_comments_do_not_confuse_braces() {
        let src = "\\begin{center}\n\\verb|{|  and \\url{a%20{b}} % {\n\\% not a comment {\n}\nx\n\\end{center}";
        assert_eq!(
            fmt(src),
            "\\begin{center}\n  \\verb|{|  and \\url{a%20{b}} % {\n  \\% not a comment {\n  }\n  x\n\\end{center}"
        );
    }

    #[test]
    fn aligns_tables() {
        let src = "\\begin{tabular}{lrr}\n\\toprule\nItem&Value & Error\\\\\n\\midrule\nA & 1.0&0.1 \\\\ % first\nLonger name & 2.5 & 0.25\\\\\n\\bottomrule\n\\end{tabular}";
        assert_eq!(
            fmt(src),
            "\\begin{tabular}{lrr}\n  \\toprule\n  Item        & Value & Error\\\\\n  \\midrule\n  A           & 1.0   & 0.1 \\\\ % first\n  Longer name & 2.5   & 0.25\\\\\n  \\bottomrule\n\\end{tabular}"
        );
    }

    #[test]
    fn aligns_equations_and_skips_multiline_rows() {
        let src = "\\begin{align}\nx &= 1 \\\\\nlong + y &= 2\n\\end{align}";
        assert_eq!(
            fmt(src),
            "\\begin{align}\n  x        &= 1 \\\\\n  long + y &= 2\n\\end{align}"
        );
        // A row split over two lines is left as it is.
        let src = "\\begin{tabular}{ll}\na & b\nc \\\\\nd&e\\\\\n\\end{tabular}";
        assert_eq!(
            fmt(src),
            "\\begin{tabular}{ll}\n  a & b\n  c \\\\\n  d & e\\\\\n\\end{tabular}"
        );
    }

    #[test]
    fn braces_inside_cells_and_escaped_ampersands() {
        let src = "\\begin{tabular}{ll}\n\\textbf{a & b}&c \\& d\\\\\nx&y\\\\\n\\end{tabular}";
        assert_eq!(
            fmt(src),
            "\\begin{tabular}{ll}\n  \\textbf{a & b} & c \\& d\\\\\n  x              & y\\\\\n\\end{tabular}"
        );
    }

    #[test]
    fn unbalanced_input_is_still_safe() {
        for src in [
            "}}}\n\\end{x}\n\\]\na",
            "\\begin{itemize}\n{\n\\item a\n",
            "\\begin{verbatim}\nnever closed {\n",
            "& & \\\\\n\\begin{tabular}\n&\n",
        ] {
            let out = format_text(src, &FormatOptions::new(4, false)).unwrap();
            let strip = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
            assert_eq!(strip(src), strip(&out));
        }
    }

    #[test]
    fn line_map_follows_collapsed_blank_lines() {
        let lines: Vec<String> = "a\n\n\n\nb".split('\n').map(str::to_string).collect();
        let f = format_lines(&lines, &FormatOptions::new(2, true)).unwrap();
        assert_eq!(f.lines, vec!["a", "", "b"]);
        assert_eq!(f.line_map, vec![0, 1, 1, 1, 2]);
    }

    #[test]
    fn idempotent_on_templates() {
        for t in crate::templates::BUILTINS {
            for (_, content) in t.files {
                let once = fmt(content);
                assert_eq!(fmt(&once), once, "not idempotent for {}", t.id);
            }
        }
    }

    #[test]
    fn environment_opened_on_an_item_line() {
        let src = "\\begin{itemize}\n\\item Two \\begin{enumerate}\n\\item nested\n\\end{enumerate}\n\\end{itemize}";
        assert_eq!(
            fmt(src),
            "\\begin{itemize}\n  \\item Two \\begin{enumerate}\n      \\item nested\n    \\end{enumerate}\n\\end{itemize}"
        );
    }

    #[test]
    fn multicolumn_rows_do_not_widen_columns() {
        let src = "\\begin{tabular}{lr}\nName&Age\\\\\nBob & 4\\\\\n\\multicolumn{1}{c}{Total}&2\\\\\n\\end{tabular}";
        assert_eq!(
            fmt(src),
            "\\begin{tabular}{lr}\n  Name & Age\\\\\n  Bob  & 4\\\\\n  \\multicolumn{1}{c}{Total} & 2\\\\\n\\end{tabular}"
        );
    }
}
