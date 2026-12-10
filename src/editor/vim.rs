//! A Vim emulation engine operating on [`Buffer`].
//!
//! The engine is UI-agnostic: it receives [`Key`]s and returns [`Effect`]s
//! that the host (the egui editor widget) carries out, such as saving or
//! copying to the system clipboard.

use std::collections::HashMap;

use regex::Regex;

use super::buffer::{Buffer, Pos, wrap_starts};
use super::complete::{self, Item, Kind as CompKind, ProjectIndex};
use super::format::{FormatOptions, format_lines};
use super::pairs;

/// The completion menu shown in insert mode.
#[derive(Clone, Debug)]
pub struct Completion {
    pub items: Vec<Item>,
    pub selected: usize,
    /// Where the completed text starts.
    pub start: Pos,
    kind: CompKind,
}

const NOT_TEX: &str = "Only TeX files (.tex, .sty, .cls, ...) can be formatted";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Esc,
    Enter,
    Backspace,
    Tab,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Paste(String),
    /// Shift+Tab.
    BackTab,
    /// An accepted completion, recorded so that `.` and counts repeat it:
    /// delete `remove_before` characters before the cursor and
    /// `remove_after` after it, then insert `before` + `after` with the
    /// cursor between them.
    Complete {
        remove_before: usize,
        remove_after: usize,
        before: String,
        after: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Replace,
    Visual,
    VisualLine,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmdKind {
    Ex,
    SearchFwd,
    SearchBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollTo {
    Center,
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Save,
    Quit {
        force: bool,
    },
    SaveQuit,
    Compile,
    OpenFile(String),
    /// `:layout [split|editor|pdf|window]`
    Layout(String),
    Clipboard(String),
    ScrollCursor(ScrollTo),
    ScrollLines(i64),
}

#[derive(Clone, Debug)]
pub struct Opts {
    pub shiftwidth: usize,
    pub expandtab: bool,
    pub relative_number: bool,
    pub number: bool,
    pub wrap: bool,
    /// Unnamed register is the system clipboard (like `clipboard=unnamedplus`).
    pub unnamedplus: bool,
    /// Typing `(`, `[` or `{` also inserts the closing bracket.
    pub autopairs: bool,
    /// Tab completes commands, environments, labels, citations and files.
    pub complete: bool,
    /// Underline misspelled words (`:set spell`).
    pub spell: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            shiftwidth: 2,
            expandtab: true,
            relative_number: true,
            number: true,
            wrap: true,
            unnamedplus: true,
            autopairs: true,
            complete: true,
            spell: true,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Register {
    text: String,
    linewise: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    DisplayUp,
    DisplayDown,
    WordFwd(bool),
    WordBack(bool),
    WordEnd(bool),
    WordEndBack(bool),
    LineStart,
    FirstNonBlank,
    LineEnd,
    LastLine,
    FirstLine,
    Find(char, char),
    RepeatFind(bool),
    MatchPair,
    ParaFwd,
    ParaBack,
    ScreenTop,
    ScreenMid,
    ScreenBot,
    SearchNext(bool),
    SearchWord(bool),
    NextLineStart,
    PrevLineStart,
    CurrentLine,
    Mark(char, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TextObj {
    Word(bool, bool),
    Quote(char, bool),
    Pair(char, char, bool),
    Math(bool),
    Env(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Dedent,
    /// `=`: re-indent lines with the LaTeX formatter.
    Reindent,
    Lower,
    Upper,
    Toggle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Motion(Motion),
    Obj(TextObj),
    Line,
    Selection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InsKind {
    Before,
    LineStart,
    After,
    LineEnd,
    Below,
    Above,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Simple {
    Replace(char),
    ToggleCase,
    Join(bool),
    Put(bool),
    Undo,
    Redo,
    Dot,
    Insert(InsKind),
    ReplaceMode,
    Visual,
    VisualLine,
    Reselect,
    Ex,
    Search(bool),
    ScrollHalf(bool),
    ScrollPage(bool),
    ScrollLine(bool),
    Z(ScrollTo),
    /// `]s` / `[s`
    SpellJump(bool),
    /// `z=`
    SpellSuggest,
    /// `zg`
    SpellGood,
    SaveQuit,
    QuitForce,
    SetMark(char),
    SwapEnds,
    VisualObj(TextObj),
    Escape,
    PasteText,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Move(Motion),
    Operate(Op, Target),
    Simple(Simple),
}

#[derive(Clone, Copy, Debug)]
struct Cmd {
    reg: Option<char>,
    count: Option<usize>,
    action: Action,
}

enum Parse {
    Incomplete,
    Invalid,
    Done(Cmd),
}

#[derive(Clone, Debug, Default)]
struct InsertSession {
    count: usize,
    kind: Option<InsKind>,
    keys: Vec<Key>,
}

/// Suggestions for one word (`z=` or a right-click).
#[derive(Clone, Debug)]
pub struct SpellMenu {
    pub word: String,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    /// Replacements; the row after them adds the word to the dictionary.
    pub items: Vec<String>,
    pub selected: usize,
    /// The word is misspelled (otherwise only "add" makes little sense).
    pub misspelled: bool,
}

impl SpellMenu {
    /// Rows: the suggestions, then "Add to dictionary".
    pub fn rows(&self) -> usize {
        self.items.len() + 1
    }
}

pub struct Vim {
    mode: Mode,
    pub cursor: Pos,
    want_col: usize,
    anchor: Pos,
    last_visual: Option<(Pos, Pos, Mode)>,
    pending: Vec<Key>,
    registers: HashMap<char, Register>,
    last_clip: Option<(String, bool)>,
    last_find: Option<(char, char)>,
    search: Option<String>,
    search_fwd: bool,
    search_re: Option<(String, Option<Regex>)>,
    pub hlsearch: bool,
    /// The open file is TeX source, so `=` and `:Format` may format it.
    pub can_format: bool,
    pub cmdline: String,
    cmd_kind: CmdKind,
    cmd_from_visual: bool,
    cmd_history: Vec<String>,
    history_idx: Option<usize>,
    message: Option<(String, bool)>,
    dot: Option<Vec<Key>>,
    recording: Option<Vec<Key>>,
    replaying: bool,
    insert: InsertSession,
    completion: Option<Completion>,
    /// Labels, citations, files and definitions of the project, for Tab.
    pub index: std::rc::Rc<ProjectIndex>,
    /// The spell checker, once loaded (`None` while loading or turned off).
    pub spell: Option<std::rc::Rc<crate::spell::Spell>>,
    /// The open file is prose worth checking (TeX source).
    pub spell_file: bool,
    spell_states: crate::spell::StateCache,
    spell_menu: Option<SpellMenu>,
    marks: HashMap<char, Pos>,
    top_line: usize,
    view_rows: usize,
    wrap_cols: usize,
    pub opts: Opts,
    effects: Vec<Effect>,
}

impl Default for Vim {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------- char classes

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cls {
    Blank,
    Word,
    Punct,
}

fn cls(c: Option<char>, big: bool) -> Cls {
    match c {
        None => Cls::Blank,
        Some(c) if c.is_whitespace() => Cls::Blank,
        Some(_) if big => Cls::Word,
        Some(c) if c.is_alphanumeric() || c == '_' => Cls::Word,
        Some(_) => Cls::Punct,
    }
}

fn cls_at(b: &Buffer, p: Pos, big: bool) -> Cls {
    cls(b.char_at(p), big)
}

fn is_escaped(line: &[char], col: usize) -> bool {
    let mut n = 0;
    let mut i = col;
    while i > 0 && line[i - 1] == '\\' {
        n += 1;
        i -= 1;
    }
    n % 2 == 1
}

// ------------------------------------------------------------------ motions

fn word_forward(b: &Buffer, p: Pos, big: bool) -> Pos {
    let c0 = cls_at(b, p, big);
    let mut q = p;
    if c0 != Cls::Blank {
        loop {
            match b.next_pos(q) {
                None => return Pos::new(q.line, b.line_len(q.line)),
                Some(n) => {
                    let crossed = n.line != q.line;
                    q = n;
                    if crossed || cls_at(b, q, big) != c0 {
                        break;
                    }
                }
            }
        }
    }
    loop {
        if q != p && (b.line_len(q.line) == 0 || cls_at(b, q, big) != Cls::Blank) {
            return q;
        }
        match b.next_pos(q) {
            None => return Pos::new(q.line, b.line_len(q.line)),
            Some(n) => q = n,
        }
    }
}

fn word_end(b: &Buffer, p: Pos, big: bool) -> Pos {
    let mut q = match b.next_pos(p) {
        None => return p,
        Some(n) => n,
    };
    while cls_at(b, q, big) == Cls::Blank {
        q = match b.next_pos(q) {
            None => return q,
            Some(n) => n,
        };
    }
    let c = cls_at(b, q, big);
    while let Some(n) = b.next_pos(q) {
        if n.line != q.line || cls_at(b, n, big) != c {
            break;
        }
        q = n;
    }
    q
}

fn word_back(b: &Buffer, p: Pos, big: bool) -> Pos {
    let mut q = match b.prev_pos(p) {
        None => return p,
        Some(n) => n,
    };
    loop {
        if b.line_len(q.line) == 0 {
            return q;
        }
        if cls_at(b, q, big) != Cls::Blank {
            break;
        }
        q = match b.prev_pos(q) {
            None => return q,
            Some(n) => n,
        };
    }
    let c = cls_at(b, q, big);
    while let Some(n) = b.prev_pos(q) {
        if n.line != q.line || cls_at(b, n, big) != c {
            break;
        }
        q = n;
    }
    q
}

fn word_end_back(b: &Buffer, p: Pos, big: bool) -> Pos {
    let c0 = cls_at(b, p, big);
    let mut q = p;
    if c0 != Cls::Blank {
        loop {
            let Some(n) = b.prev_pos(q) else {
                return Pos::new(0, 0);
            };
            let crossed = n.line != q.line;
            q = n;
            if crossed || cls_at(b, q, big) != c0 {
                break;
            }
        }
    } else {
        let Some(n) = b.prev_pos(q) else {
            return Pos::new(0, 0);
        };
        q = n;
    }
    loop {
        if b.line_len(q.line) == 0 || cls_at(b, q, big) != Cls::Blank {
            return q;
        }
        let Some(n) = b.prev_pos(q) else {
            return Pos::new(0, 0);
        };
        q = n;
    }
}

fn para_fwd(b: &Buffer, p: Pos) -> Pos {
    let last = b.last_line();
    let mut l = p.line;
    while l < last && b.line_len(l) == 0 {
        l += 1;
    }
    while l < last && b.line_len(l) != 0 {
        l += 1;
    }
    if b.line_len(l) == 0 {
        Pos::new(l, 0)
    } else {
        Pos::new(last, b.line_len(last))
    }
}

fn para_back(b: &Buffer, p: Pos) -> Pos {
    let mut l = p.line;
    while l > 0 && b.line_len(l) == 0 {
        l -= 1;
    }
    while l > 0 && b.line_len(l) != 0 {
        l -= 1;
    }
    Pos::new(l, 0)
}

fn match_pair(b: &Buffer, p: Pos) -> Option<Pos> {
    let line = b.line(p.line);
    let start =
        (p.col..line.len()).find(|&i| "()[]{}".contains(line[i]) && !is_escaped(line, i))?;
    let c = line[start];
    let (open, close, fwd) = match c {
        '(' => ('(', ')', true),
        '[' => ('[', ']', true),
        '{' => ('{', '}', true),
        ')' => ('(', ')', false),
        ']' => ('[', ']', false),
        _ => ('{', '}', false),
    };
    let mut depth = 0i64;
    let mut q = Pos::new(p.line, start);
    loop {
        if let Some(ch) = b.char_at(q)
            && !is_escaped(b.line(q.line), q.col)
        {
            if ch == open {
                depth += if fwd { 1 } else { -1 };
            } else if ch == close {
                depth += if fwd { -1 } else { 1 };
            }
            if depth == 0 {
                return Some(q);
            }
        }
        q = if fwd { b.next_pos(q)? } else { b.prev_pos(q)? };
    }
}

/// Find the innermost unescaped `open`...`close` pair that encloses `p`.
fn enclosing_pair(b: &Buffer, p: Pos, open: char, close: char) -> Option<(Pos, Pos)> {
    // Walk backwards to find the unmatched opener.
    let mut depth = 0i64;
    let mut q = p;
    let start = loop {
        if let Some(ch) = b.char_at(q)
            && !is_escaped(b.line(q.line), q.col)
        {
            if ch == close && q != p {
                depth += 1;
            } else if ch == open {
                if depth == 0 {
                    break q;
                }
                depth -= 1;
            }
        }
        q = b.prev_pos(q)?;
    };
    let mut depth = 0i64;
    let mut q = start;
    loop {
        q = b.next_pos(q)?;
        if let Some(ch) = b.char_at(q)
            && !is_escaped(b.line(q.line), q.col)
        {
            if ch == open {
                depth += 1;
            } else if ch == close {
                if depth == 0 {
                    return Some((start, q));
                }
                depth -= 1;
            }
        }
    }
}

/// Byte offset in `s` → char column.
fn byte_to_col(s: &str, byte: usize) -> usize {
    s[..byte].chars().count()
}

fn col_to_byte(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map(|(i, _)| i).unwrap_or(s.len())
}

/// Translate a Vim "magic" pattern into Rust regex syntax.
pub fn vim_to_regex(pat: &str) -> String {
    let mut out = String::new();
    let mut it = pat.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some(n @ ('(' | ')' | '|' | '+' | '?' | '{' | '}')) => out.push(n),
                Some('=') => out.push('?'),
                Some('<') | Some('>') => out.push_str("\\b"),
                Some('/') => out.push('/'),
                Some(n) => {
                    out.push('\\');
                    out.push(n);
                }
                None => out.push_str("\\\\"),
            },
            '(' | ')' | '|' | '+' | '?' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn compile_search(pat: &str) -> Option<Regex> {
    let smart_ignore = !pat.chars().any(|c| c.is_uppercase());
    let body = vim_to_regex(pat);
    let src = if smart_ignore {
        format!("(?i){body}")
    } else {
        body
    };
    Regex::new(&src).ok().or_else(|| {
        let lit = regex::escape(pat);
        Regex::new(&if smart_ignore {
            format!("(?i){lit}")
        } else {
            lit
        })
        .ok()
    })
}

/// Translate a Vim replacement string to the `regex` crate's syntax.
fn vim_replacement(rep: &str) -> String {
    let mut out = String::new();
    let mut it = rep.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some(d @ '0'..='9') => {
                    out.push_str("${");
                    out.push(d);
                    out.push('}');
                }
                Some('n') | Some('r') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('&') => out.push('&'),
                Some('$') => out.push_str("$$"),
                Some(o) => out.push(o),
                None => out.push('\\'),
            },
            '&' => out.push_str("${0}"),
            '$' => out.push_str("$$"),
            _ => out.push(c),
        }
    }
    out
}

fn split_unescaped(s: &str, delim: char) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some(n) if n == delim => parts.last_mut().unwrap().push(n),
                Some(n) => {
                    parts.last_mut().unwrap().push('\\');
                    parts.last_mut().unwrap().push(n);
                }
                None => parts.last_mut().unwrap().push('\\'),
            }
        } else if c == delim {
            parts.push(String::new());
        } else {
            parts.last_mut().unwrap().push(c);
        }
    }
    parts
}

// ------------------------------------------------------------------- parser

fn ch(k: &Key) -> Option<char> {
    match k {
        Key::Char(c) => Some(*c),
        _ => None,
    }
}

fn parse_obj(keys: &[Key], i: usize) -> Result<(TextObj, usize), bool> {
    // Err(true) = incomplete, Err(false) = invalid
    let Some(k) = keys.get(i) else {
        return Err(true);
    };
    let around = match ch(k) {
        Some('i') => false,
        Some('a') => true,
        _ => return Err(false),
    };
    let Some(k2) = keys.get(i + 1) else {
        return Err(true);
    };
    let obj = match ch(k2) {
        Some('w') => TextObj::Word(false, around),
        Some('W') => TextObj::Word(true, around),
        Some(q @ ('"' | '\'' | '`')) => TextObj::Quote(q, around),
        Some('(' | ')' | 'b') => TextObj::Pair('(', ')', around),
        Some('{' | '}' | 'B') => TextObj::Pair('{', '}', around),
        Some('[' | ']') => TextObj::Pair('[', ']', around),
        Some('<' | '>') => TextObj::Pair('<', '>', around),
        Some('$') => TextObj::Math(around),
        Some('e') => TextObj::Env(around),
        _ => return Err(false),
    };
    Ok((obj, 2))
}

fn parse_motion(keys: &[Key], i: usize) -> Result<(Motion, usize), bool> {
    let Some(k) = keys.get(i) else {
        return Err(true);
    };
    let m = match k {
        Key::Left | Key::Backspace | Key::Ctrl('h') => Motion::Left,
        Key::Right => Motion::Right,
        Key::Up | Key::Ctrl('p') => Motion::Up,
        Key::Down | Key::Ctrl('n') | Key::Ctrl('j') => Motion::Down,
        Key::Home => Motion::LineStart,
        Key::End => Motion::LineEnd,
        Key::Enter => Motion::NextLineStart,
        Key::Char(c) => match c {
            'h' => Motion::Left,
            'l' | ' ' => Motion::Right,
            'j' => Motion::Down,
            'k' => Motion::Up,
            'w' => Motion::WordFwd(false),
            'W' => Motion::WordFwd(true),
            'b' => Motion::WordBack(false),
            'B' => Motion::WordBack(true),
            'e' => Motion::WordEnd(false),
            'E' => Motion::WordEnd(true),
            '0' => Motion::LineStart,
            '^' => Motion::FirstNonBlank,
            '$' => Motion::LineEnd,
            'G' => Motion::LastLine,
            '%' => Motion::MatchPair,
            '}' => Motion::ParaFwd,
            '{' => Motion::ParaBack,
            'H' => Motion::ScreenTop,
            'M' => Motion::ScreenMid,
            'L' => Motion::ScreenBot,
            'n' => Motion::SearchNext(false),
            'N' => Motion::SearchNext(true),
            '*' => Motion::SearchWord(true),
            '#' => Motion::SearchWord(false),
            '+' => Motion::NextLineStart,
            '-' => Motion::PrevLineStart,
            '_' => Motion::CurrentLine,
            ';' => Motion::RepeatFind(false),
            ',' => Motion::RepeatFind(true),
            'f' | 'F' | 't' | 'T' => {
                let Some(k2) = keys.get(i + 1) else {
                    return Err(true);
                };
                let target = match k2 {
                    Key::Char(t) => *t,
                    Key::Tab => '\t',
                    _ => return Err(false),
                };
                return Ok((Motion::Find(*c, target), 2));
            }
            '\'' | '`' => {
                let Some(k2) = keys.get(i + 1) else {
                    return Err(true);
                };
                let Some(m) = ch(k2) else { return Err(false) };
                return Ok((Motion::Mark(m, *c == '`'), 2));
            }
            'g' => {
                let Some(k2) = keys.get(i + 1) else {
                    return Err(true);
                };
                let m = match ch(k2) {
                    Some('g') => Motion::FirstLine,
                    Some('e') => Motion::WordEndBack(false),
                    Some('E') => Motion::WordEndBack(true),
                    Some('j') => Motion::DisplayDown,
                    Some('k') => Motion::DisplayUp,
                    Some('0') => Motion::LineStart,
                    Some('_') => Motion::LineEnd,
                    _ => return Err(false),
                };
                return Ok((m, 2));
            }
            _ => return Err(false),
        },
        _ => return Err(false),
    };
    Ok((m, 1))
}

fn parse_count(keys: &[Key], i: &mut usize) -> Option<usize> {
    let mut n: Option<usize> = None;
    while let Some(Key::Char(c)) = keys.get(*i) {
        if c.is_ascii_digit() && (n.is_some() || *c != '0') {
            n = Some(
                n.unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(*c as usize - '0' as usize),
            );
            *i += 1;
        } else {
            break;
        }
    }
    n
}

fn parse(keys: &[Key], visual: bool) -> Parse {
    let mut i = 0;
    let mut reg = None;
    if keys.first() == Some(&Key::Char('"')) {
        match keys.get(1) {
            None => return Parse::Incomplete,
            Some(Key::Char(c)) => reg = Some(*c),
            Some(_) => return Parse::Invalid,
        }
        i = 2;
    }
    let count1 = parse_count(keys, &mut i);
    let Some(k) = keys.get(i) else {
        return Parse::Incomplete;
    };

    // Operators
    let (op, op_len) = match ch(k) {
        Some('d') => (Some(Op::Delete), 1),
        Some('c') => (Some(Op::Change), 1),
        Some('y') => (Some(Op::Yank), 1),
        Some('>') => (Some(Op::Indent), 1),
        Some('<') => (Some(Op::Dedent), 1),
        Some('=') => (Some(Op::Reindent), 1),
        Some('g') => match keys.get(i + 1) {
            None => return Parse::Incomplete,
            Some(Key::Char('~')) => (Some(Op::Toggle), 2),
            Some(Key::Char('u')) => (Some(Op::Lower), 2),
            Some(Key::Char('U')) => (Some(Op::Upper), 2),
            _ => (None, 0),
        },
        _ => (None, 0),
    };
    let done = |count: Option<usize>, action| Parse::Done(Cmd { reg, count, action });

    if let Some(op) = op {
        if visual {
            return done(count1, Action::Operate(op, Target::Selection));
        }
        let mut j = i + op_len;
        let count2 = parse_count(keys, &mut j);
        let count = match (count1, count2) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(1).saturating_mul(b.unwrap_or(1))),
        };
        let Some(k2) = keys.get(j) else {
            return Parse::Incomplete;
        };
        // Doubled operator: dd, cc, yy, >>, <<, g~~, guu, gUU (also gugu etc).
        let doubled = match (op, ch(k2)) {
            (Op::Delete, Some('d')) | (Op::Change, Some('c')) | (Op::Yank, Some('y')) => true,
            (Op::Indent, Some('>')) | (Op::Dedent, Some('<')) | (Op::Reindent, Some('=')) => true,
            (Op::Toggle, Some('~')) | (Op::Lower, Some('u')) | (Op::Upper, Some('U')) => true,
            (Op::Toggle | Op::Lower | Op::Upper, Some('g')) => match keys.get(j + 1) {
                None => return Parse::Incomplete,
                Some(Key::Char(c))
                    if (op == Op::Toggle && *c == '~')
                        || (op == Op::Lower && *c == 'u')
                        || (op == Op::Upper && *c == 'U') =>
                {
                    true
                }
                _ => false,
            },
            _ => false,
        };
        if doubled {
            return done(count, Action::Operate(op, Target::Line));
        }
        if matches!(ch(k2), Some('i') | Some('a')) {
            return match parse_obj(keys, j) {
                Ok((obj, _)) => done(count, Action::Operate(op, Target::Obj(obj))),
                Err(true) => Parse::Incomplete,
                Err(false) => Parse::Invalid,
            };
        }
        return match parse_motion(keys, j) {
            Ok((m, _)) => done(count, Action::Operate(op, Target::Motion(m))),
            Err(true) => Parse::Incomplete,
            Err(false) => Parse::Invalid,
        };
    }

    // Visual-mode specific keys
    if visual {
        let s = match k {
            Key::Char('o') | Key::Char('O') => Some(Action::Simple(Simple::SwapEnds)),
            Key::Char('x') | Key::Delete => Some(Action::Operate(Op::Delete, Target::Selection)),
            Key::Char('X') | Key::Char('D') => Some(Action::Operate(Op::Delete, Target::Line)),
            Key::Char('s') => Some(Action::Operate(Op::Change, Target::Selection)),
            Key::Char('S') | Key::Char('R') | Key::Char('C') => {
                Some(Action::Operate(Op::Change, Target::Line))
            }
            Key::Char('Y') => Some(Action::Operate(Op::Yank, Target::Line)),
            Key::Char('~') => Some(Action::Operate(Op::Toggle, Target::Selection)),
            Key::Char('u') => Some(Action::Operate(Op::Lower, Target::Selection)),
            Key::Char('U') => Some(Action::Operate(Op::Upper, Target::Selection)),
            Key::Char('i') | Key::Char('a') => {
                return match parse_obj(keys, i) {
                    Ok((obj, _)) => done(count1, Action::Simple(Simple::VisualObj(obj))),
                    Err(true) => Parse::Incomplete,
                    Err(false) => Parse::Invalid,
                };
            }
            _ => None,
        };
        if let Some(a) = s {
            return done(count1, a);
        }
    }

    // Simple commands
    let simple = match k {
        Key::Esc | Key::Ctrl('c') | Key::Ctrl('[') => Some(Simple::Escape),
        Key::Delete => {
            return done(
                count1,
                Action::Operate(Op::Delete, Target::Motion(Motion::Right)),
            );
        }
        Key::Ctrl('r') => Some(Simple::Redo),
        Key::Ctrl('d') => Some(Simple::ScrollHalf(true)),
        Key::Ctrl('u') => Some(Simple::ScrollHalf(false)),
        Key::Ctrl('f') | Key::PageDown => Some(Simple::ScrollPage(true)),
        Key::Ctrl('b') | Key::PageUp => Some(Simple::ScrollPage(false)),
        Key::Ctrl('e') => Some(Simple::ScrollLine(true)),
        Key::Ctrl('y') => Some(Simple::ScrollLine(false)),
        Key::Paste(_) => Some(Simple::PasteText),
        Key::Char(c) => match c {
            'x' => {
                return done(
                    count1,
                    Action::Operate(Op::Delete, Target::Motion(Motion::Right)),
                );
            }
            'X' => {
                return done(
                    count1,
                    Action::Operate(Op::Delete, Target::Motion(Motion::Left)),
                );
            }
            's' => {
                return done(
                    count1,
                    Action::Operate(Op::Change, Target::Motion(Motion::Right)),
                );
            }
            'S' => return done(count1, Action::Operate(Op::Change, Target::Line)),
            'D' => {
                return done(
                    count1,
                    Action::Operate(Op::Delete, Target::Motion(Motion::LineEnd)),
                );
            }
            'C' => {
                return done(
                    count1,
                    Action::Operate(Op::Change, Target::Motion(Motion::LineEnd)),
                );
            }
            'Y' => {
                return done(
                    count1,
                    Action::Operate(Op::Yank, Target::Motion(Motion::LineEnd)),
                );
            }
            'r' => match keys.get(i + 1) {
                None => return Parse::Incomplete,
                Some(Key::Char(t)) => Some(Simple::Replace(*t)),
                Some(Key::Enter) => Some(Simple::Replace('\n')),
                Some(Key::Tab) => Some(Simple::Replace('\t')),
                Some(_) => return Parse::Invalid,
            },
            '~' => Some(Simple::ToggleCase),
            'J' => Some(Simple::Join(true)),
            'p' => Some(Simple::Put(true)),
            'P' => Some(Simple::Put(false)),
            'u' => Some(Simple::Undo),
            '.' => Some(Simple::Dot),
            'i' => Some(Simple::Insert(InsKind::Before)),
            'I' => Some(Simple::Insert(InsKind::LineStart)),
            'a' => Some(Simple::Insert(InsKind::After)),
            'A' => Some(Simple::Insert(InsKind::LineEnd)),
            'o' => Some(Simple::Insert(InsKind::Below)),
            'O' => Some(Simple::Insert(InsKind::Above)),
            'R' => Some(Simple::ReplaceMode),
            'v' => Some(Simple::Visual),
            'V' => Some(Simple::VisualLine),
            ':' => Some(Simple::Ex),
            '/' => Some(Simple::Search(true)),
            '?' => Some(Simple::Search(false)),
            'm' => match keys.get(i + 1) {
                None => return Parse::Incomplete,
                Some(Key::Char(m)) => Some(Simple::SetMark(*m)),
                Some(_) => return Parse::Invalid,
            },
            'z' => match keys.get(i + 1) {
                None => return Parse::Incomplete,
                Some(Key::Char('z')) | Some(Key::Char('.')) => Some(Simple::Z(ScrollTo::Center)),
                Some(Key::Char('t')) | Some(Key::Enter) => Some(Simple::Z(ScrollTo::Top)),
                Some(Key::Char('b')) | Some(Key::Char('-')) => Some(Simple::Z(ScrollTo::Bottom)),
                Some(Key::Char('=')) => Some(Simple::SpellSuggest),
                Some(Key::Char('g')) => Some(Simple::SpellGood),
                Some(_) => return Parse::Invalid,
            },
            ']' | '[' => match keys.get(i + 1) {
                None => return Parse::Incomplete,
                Some(Key::Char('s')) => Some(Simple::SpellJump(matches!(k, Key::Char(']')))),
                Some(_) => return Parse::Invalid,
            },
            'Z' => match keys.get(i + 1) {
                None => return Parse::Incomplete,
                Some(Key::Char('Z')) => Some(Simple::SaveQuit),
                Some(Key::Char('Q')) => Some(Simple::QuitForce),
                Some(_) => return Parse::Invalid,
            },
            'g' => match keys.get(i + 1) {
                None => return Parse::Incomplete,
                Some(Key::Char('v')) => Some(Simple::Reselect),
                Some(Key::Char('J')) => Some(Simple::Join(false)),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    if let Some(s) = simple {
        return done(count1, Action::Simple(s));
    }
    match parse_motion(keys, i) {
        Ok((m, _)) => done(count1, Action::Move(m)),
        Err(true) => Parse::Incomplete,
        Err(false) => Parse::Invalid,
    }
}

// ------------------------------------------------------------------- engine

/// The visual selection as an inclusive range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub start: Pos,
    pub end: Pos,
    pub linewise: bool,
}

impl Vim {
    pub fn new() -> Self {
        Self {
            mode: Mode::Normal,
            cursor: Pos::default(),
            want_col: 0,
            anchor: Pos::default(),
            last_visual: None,
            pending: Vec::new(),
            registers: HashMap::new(),
            last_clip: None,
            last_find: None,
            search: None,
            search_fwd: true,
            search_re: None,
            hlsearch: true,
            can_format: true,
            cmdline: String::new(),
            cmd_kind: CmdKind::Ex,
            cmd_from_visual: false,
            cmd_history: Vec::new(),
            history_idx: None,
            message: None,
            dot: None,
            recording: None,
            replaying: false,
            insert: InsertSession::default(),
            completion: None,
            index: Default::default(),
            spell: None,
            spell_file: false,
            spell_states: Default::default(),
            spell_menu: None,
            marks: HashMap::new(),
            top_line: 0,
            view_rows: 40,
            wrap_cols: 0,
            opts: Opts::default(),
            effects: Vec::new(),
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn cmd_kind(&self) -> CmdKind {
        self.cmd_kind
    }

    pub fn message(&self) -> Option<(&str, bool)> {
        self.message.as_ref().map(|(m, e)| (m.as_str(), *e))
    }

    pub fn set_message(&mut self, msg: impl Into<String>, error: bool) {
        self.message = Some((msg.into(), error));
    }

    pub fn pending_keys(&self) -> String {
        self.pending
            .iter()
            .map(|k| match k {
                Key::Char(c) => c.to_string(),
                Key::Ctrl(c) => format!("^{}", c.to_ascii_uppercase()),
                _ => String::new(),
            })
            .collect()
    }

    pub fn set_viewport(&mut self, top_line: usize, rows: usize, wrap_cols: usize) {
        self.top_line = top_line;
        self.view_rows = rows.max(1);
        self.wrap_cols = wrap_cols;
    }

    /// The pattern to highlight: the live search being typed, or the last one.
    pub fn highlight_regex(&mut self) -> Option<Regex> {
        let pat = if self.mode == Mode::Command && self.cmd_kind != CmdKind::Ex {
            if self.cmdline.is_empty() {
                return None;
            }
            self.cmdline.clone()
        } else {
            if !self.hlsearch {
                return None;
            }
            self.search.clone()?
        };
        self.regex_for(&pat)
    }

    fn regex_for(&mut self, pat: &str) -> Option<Regex> {
        if let Some((p, re)) = &self.search_re
            && p == pat
        {
            return re.clone();
        }
        let re = compile_search(pat);
        self.search_re = Some((pat.to_string(), re.clone()));
        re
    }

    pub fn selection(&self) -> Option<Selection> {
        match self.mode {
            Mode::Visual | Mode::VisualLine => {
                let (s, e) = if self.anchor <= self.cursor {
                    (self.anchor, self.cursor)
                } else {
                    (self.cursor, self.anchor)
                };
                Some(Selection {
                    start: s,
                    end: e,
                    linewise: self.mode == Mode::VisualLine,
                })
            }
            Mode::Command if self.cmd_from_visual => self.last_visual.map(|(a, c, m)| {
                let (s, e) = if a <= c { (a, c) } else { (c, a) };
                Selection {
                    start: s,
                    end: e,
                    linewise: m == Mode::VisualLine,
                }
            }),
            _ => None,
        }
    }

    /// Reset transient state when switching to another buffer.
    pub fn reset_for_buffer(&mut self, cursor: Pos) {
        self.mode = Mode::Normal;
        self.pending.clear();
        self.spell_menu = None;
        self.cursor = cursor;
        self.want_col = cursor.col;
        self.recording = None;
        self.cmd_from_visual = false;
        self.last_visual = None;
        self.marks.clear();
    }

    // ------------------------------------------------------------ mouse

    pub fn click(&mut self, buf: &Buffer, p: Pos) {
        self.pending.clear();
        self.completion = None;
        self.spell_menu = None;
        if matches!(self.mode, Mode::Visual | Mode::VisualLine | Mode::Command) {
            if self.mode == Mode::Command {
                self.cmdline.clear();
            }
            self.mode = Mode::Normal;
        }
        let allow_eol = matches!(self.mode, Mode::Insert | Mode::Replace);
        if allow_eol {
            buf_checkpoint_hint(&mut self.insert);
        }
        self.cursor = buf.clamp(p, allow_eol);
        self.want_col = self.cursor.col;
    }

    pub fn drag(&mut self, buf: &Buffer, p: Pos) {
        let p = buf.clamp(p, false);
        if p == self.cursor && self.mode != Mode::Visual {
            return;
        }
        if self.mode != Mode::Visual && self.mode != Mode::VisualLine {
            if matches!(self.mode, Mode::Insert | Mode::Replace) {
                self.finish_insert_plain(buf);
            }
            self.mode = Mode::Visual;
            self.anchor = buf.clamp(self.cursor, false);
        }
        self.cursor = p;
        self.want_col = p.col;
    }

    pub fn select_word_at(&mut self, buf: &Buffer, p: Pos) {
        self.click(buf, p);
        if let Some((s, e)) = self.text_object(buf, TextObj::Word(false, false), 1)
            && e > s
        {
            self.mode = Mode::Visual;
            self.anchor = s;
            self.cursor = buf.prev_pos(e).filter(|q| *q >= s).unwrap_or(s);
        }
    }

    fn finish_insert_plain(&mut self, buf: &Buffer) {
        self.mode = Mode::Normal;
        self.cursor = buf.clamp(self.cursor, false);
        self.recording = None;
    }

    // ------------------------------------------------------------ input

    pub fn handle_key(
        &mut self,
        buf: &mut Buffer,
        key: Key,
        clip: &mut dyn FnMut() -> Option<String>,
    ) -> Vec<Effect> {
        self.key(buf, key, clip);
        std::mem::take(&mut self.effects)
    }

    fn key(&mut self, buf: &mut Buffer, key: Key, clip: &mut dyn FnMut() -> Option<String>) {
        if self.spell_menu.is_some() && self.spell_menu_key(buf, &key) {
            return;
        }
        match self.mode {
            Mode::Insert | Mode::Replace => self.insert_key(buf, key),
            Mode::Command => self.command_key(buf, key, clip),
            Mode::Normal | Mode::Visual | Mode::VisualLine => {
                if self.pending.is_empty() && !matches!(key, Key::Char(':')) {
                    self.message = None;
                }
                self.pending.push(key);
                let visual = self.mode != Mode::Normal;
                match parse(&self.pending, visual) {
                    Parse::Incomplete => {}
                    Parse::Invalid => self.pending.clear(),
                    Parse::Done(cmd) => {
                        let keys = std::mem::take(&mut self.pending);
                        self.execute(buf, cmd, keys, clip);
                    }
                }
            }
        }
    }

    fn is_change(cmd: &Cmd, visual: bool) -> bool {
        if visual {
            return false;
        }
        match cmd.action {
            Action::Operate(op, _) => op != Op::Yank,
            Action::Simple(s) => matches!(
                s,
                Simple::Replace(_)
                    | Simple::ToggleCase
                    | Simple::Join(_)
                    | Simple::Put(_)
                    | Simple::Insert(_)
                    | Simple::ReplaceMode
                    | Simple::PasteText
            ),
            Action::Move(_) => false,
        }
    }

    fn execute(
        &mut self,
        buf: &mut Buffer,
        cmd: Cmd,
        keys: Vec<Key>,
        clip: &mut dyn FnMut() -> Option<String>,
    ) {
        let visual = matches!(self.mode, Mode::Visual | Mode::VisualLine);
        if Self::is_change(&cmd, visual) && !self.replaying {
            self.recording = Some(keys.clone());
        }
        match cmd.action {
            Action::Move(m) => {
                let n = cmd.count.unwrap_or(1);
                if let Some((p, _)) = self.eval_motion(buf, m, n, cmd.count.is_some(), None) {
                    let jump = matches!(
                        m,
                        Motion::LastLine
                            | Motion::FirstLine
                            | Motion::SearchNext(_)
                            | Motion::SearchWord(_)
                            | Motion::MatchPair
                            | Motion::Mark(..)
                    );
                    if jump {
                        self.marks.insert('\'', self.cursor);
                    }
                    self.cursor = buf.clamp(p, false);
                    if !matches!(m, Motion::Up | Motion::Down) {
                        self.want_col = if m == Motion::LineEnd {
                            usize::MAX
                        } else {
                            self.cursor.col
                        };
                    }
                }
            }
            Action::Operate(op, target) => self.operate(buf, op, target, cmd.count, cmd.reg, clip),
            Action::Simple(s) => self.simple(buf, s, cmd, keys, clip),
        }
        if matches!(self.mode, Mode::Normal | Mode::Visual | Mode::VisualLine) {
            self.cursor = buf.clamp(self.cursor, false);
        }
        // A change that did not enter insert mode is complete now.
        if self.mode != Mode::Insert
            && self.mode != Mode::Replace
            && let Some(rec) = self.recording.take()
        {
            self.dot = Some(rec);
        }
    }

    // ------------------------------------------------------------ motions

    fn eval_motion(
        &mut self,
        buf: &Buffer,
        m: Motion,
        n: usize,
        has_count: bool,
        op: Option<Op>,
    ) -> Option<(Pos, Kind)> {
        let c = self.cursor;
        let n = n.max(1);
        let res = match m {
            Motion::Left => (Pos::new(c.line, c.col.saturating_sub(n)), Kind::Exclusive),
            Motion::Right => {
                let len = buf.line_len(c.line);
                let limit = if op.is_some() || matches!(self.mode, Mode::Visual | Mode::VisualLine)
                {
                    len
                } else {
                    len.saturating_sub(1)
                };
                (
                    Pos::new(c.line, (c.col + n).min(limit.max(c.col))),
                    Kind::Exclusive,
                )
            }
            Motion::Up | Motion::Down => {
                let line = if m == Motion::Up {
                    c.line.checked_sub(n)
                } else {
                    Some(c.line + n).filter(|l| *l <= buf.last_line())
                };
                let line = match line {
                    Some(l) => l,
                    None if op.is_some() => return None,
                    None => {
                        if m == Motion::Up {
                            0
                        } else {
                            buf.last_line()
                        }
                    }
                };
                let col = self.want_col.min(buf.line_len(line).saturating_sub(1));
                (Pos::new(line, col), Kind::Linewise)
            }
            Motion::DisplayDown | Motion::DisplayUp => {
                let mut p = c;
                for _ in 0..n {
                    p = self.display_move(buf, p, m == Motion::DisplayDown);
                }
                (p, Kind::Exclusive)
            }
            Motion::WordFwd(big) => {
                let mut p = c;
                for i in 0..n {
                    let prev = p;
                    p = word_forward(buf, p, big);
                    // "dw" on the last word of a line stops at the line end.
                    if op.is_some() && i == n - 1 && p.line > prev.line {
                        p = Pos::new(prev.line, buf.line_len(prev.line));
                        if buf.line_len(prev.line) == 0 {
                            p = Pos::new(prev.line, 0);
                        }
                    }
                }
                (p, Kind::Exclusive)
            }
            Motion::WordBack(big) => {
                let mut p = c;
                for _ in 0..n {
                    p = word_back(buf, p, big);
                }
                (p, Kind::Exclusive)
            }
            Motion::WordEnd(big) => {
                let mut p = c;
                for _ in 0..n {
                    p = word_end(buf, p, big);
                }
                (p, Kind::Inclusive)
            }
            Motion::WordEndBack(big) => {
                let mut p = c;
                for _ in 0..n {
                    p = word_end_back(buf, p, big);
                }
                (p, Kind::Inclusive)
            }
            Motion::LineStart => (Pos::new(c.line, 0), Kind::Exclusive),
            Motion::FirstNonBlank => (
                Pos::new(c.line, buf.first_non_blank(c.line)),
                Kind::Exclusive,
            ),
            Motion::LineEnd => {
                let line = (c.line + n - 1).min(buf.last_line());
                (
                    Pos::new(line, buf.line_len(line).saturating_sub(1)),
                    Kind::Inclusive,
                )
            }
            Motion::LastLine => {
                let line = if has_count {
                    (n - 1).min(buf.last_line())
                } else {
                    buf.last_line()
                };
                (Pos::new(line, buf.first_non_blank(line)), Kind::Linewise)
            }
            Motion::FirstLine => {
                let line = if has_count {
                    (n - 1).min(buf.last_line())
                } else {
                    0
                };
                (Pos::new(line, buf.first_non_blank(line)), Kind::Linewise)
            }
            Motion::Find(kind, t) => {
                self.last_find = Some((kind, t));
                return self.find_in_line(buf, kind, t, n, false);
            }
            Motion::RepeatFind(rev) => {
                let (kind, t) = self.last_find?;
                let kind = if rev {
                    match kind {
                        'f' => 'F',
                        'F' => 'f',
                        't' => 'T',
                        _ => 't',
                    }
                } else {
                    kind
                };
                return self.find_in_line(buf, kind, t, n, true);
            }
            Motion::MatchPair => {
                if has_count {
                    let line = ((buf.line_count() * n).div_ceil(100))
                        .saturating_sub(1)
                        .min(buf.last_line());
                    (Pos::new(line, buf.first_non_blank(line)), Kind::Linewise)
                } else {
                    (match_pair(buf, c)?, Kind::Inclusive)
                }
            }
            Motion::ParaFwd => {
                let mut p = c;
                for _ in 0..n {
                    p = para_fwd(buf, p);
                }
                (p, Kind::Exclusive)
            }
            Motion::ParaBack => {
                let mut p = c;
                for _ in 0..n {
                    p = para_back(buf, p);
                }
                (p, Kind::Exclusive)
            }
            Motion::ScreenTop | Motion::ScreenMid | Motion::ScreenBot => {
                let top = self.top_line.min(buf.last_line());
                let bottom =
                    (self.top_line + self.view_rows.saturating_sub(1)).min(buf.last_line());
                let line = match m {
                    Motion::ScreenTop => (top + n - 1).min(bottom),
                    Motion::ScreenBot => bottom.saturating_sub(n - 1).max(top),
                    _ => (top + bottom) / 2,
                };
                (Pos::new(line, buf.first_non_blank(line)), Kind::Linewise)
            }
            Motion::SearchNext(rev) => {
                let pat = self.search.clone()?;
                let fwd = self.search_fwd != rev;
                self.hlsearch = true;
                let mut p = c;
                for _ in 0..n {
                    p = self.search_from(buf, &pat, p, fwd)?;
                }
                (p, Kind::Exclusive)
            }
            Motion::SearchWord(fwd) => {
                let (s, e) = self.text_object(buf, TextObj::Word(false, false), 1)?;
                if cls_at(buf, s, false) != Cls::Word {
                    self.set_message("E348: No string under cursor", true);
                    return None;
                }
                // Word chars are alphanumeric or '_', so no escaping is needed.
                let word = buf.text_range(s, e);
                let pat = format!("\\<{word}\\>");
                self.search = Some(pat.clone());
                self.search_fwd = fwd;
                self.hlsearch = true;
                let mut p = s;
                for _ in 0..n {
                    p = self.search_from(buf, &pat, p, fwd)?;
                }
                (p, Kind::Exclusive)
            }
            Motion::NextLineStart => {
                let line = c.line + n;
                if line > buf.last_line() {
                    if op.is_some() {
                        return None;
                    }
                    return Some((
                        Pos::new(c.line, buf.first_non_blank(c.line)),
                        Kind::Linewise,
                    ));
                }
                (Pos::new(line, buf.first_non_blank(line)), Kind::Linewise)
            }
            Motion::PrevLineStart => {
                let line = c.line.checked_sub(n)?;
                (Pos::new(line, buf.first_non_blank(line)), Kind::Linewise)
            }
            Motion::CurrentLine => {
                let line = (c.line + n - 1).min(buf.last_line());
                (Pos::new(line, buf.first_non_blank(line)), Kind::Linewise)
            }
            Motion::Mark(mk, exact) => {
                let p = match mk {
                    '<' => self.last_visual.map(|(a, b, _)| a.min(b))?,
                    '>' => self.last_visual.map(|(a, b, _)| a.max(b))?,
                    _ => match self.marks.get(&mk) {
                        Some(p) => *p,
                        None => {
                            self.set_message("E20: Mark not set", true);
                            return None;
                        }
                    },
                };
                let p = buf.clamp(p, false);
                if exact {
                    (p, Kind::Exclusive)
                } else {
                    (
                        Pos::new(p.line, buf.first_non_blank(p.line)),
                        Kind::Linewise,
                    )
                }
            }
        };
        Some(res)
    }

    fn display_move(&self, buf: &Buffer, p: Pos, down: bool) -> Pos {
        if self.wrap_cols == 0 || !self.opts.wrap {
            let line = if down {
                (p.line + 1).min(buf.last_line())
            } else {
                p.line.saturating_sub(1)
            };
            return Pos::new(line, p.col.min(buf.line_len(line).saturating_sub(1)));
        }
        let starts = wrap_starts(buf.line(p.line), self.wrap_cols);
        let seg = starts.iter().rposition(|s| *s <= p.col).unwrap_or(0);
        let off = p.col - starts[seg];
        let clamp_seg = |line: usize, starts: &[usize], seg: usize| {
            let s = starts[seg];
            let e = starts.get(seg + 1).copied().unwrap_or(buf.line_len(line));
            let max = if e > s { e - 1 } else { s };
            Pos::new(line, (s + off).min(max))
        };
        if down {
            if seg + 1 < starts.len() {
                clamp_seg(p.line, &starts, seg + 1)
            } else if p.line < buf.last_line() {
                let st = wrap_starts(buf.line(p.line + 1), self.wrap_cols);
                clamp_seg(p.line + 1, &st, 0)
            } else {
                p
            }
        } else if seg > 0 {
            clamp_seg(p.line, &starts, seg - 1)
        } else if p.line > 0 {
            let st = wrap_starts(buf.line(p.line - 1), self.wrap_cols);
            clamp_seg(p.line - 1, &st, st.len() - 1)
        } else {
            p
        }
    }

    fn find_in_line(
        &self,
        buf: &Buffer,
        kind: char,
        t: char,
        n: usize,
        repeat: bool,
    ) -> Option<(Pos, Kind)> {
        let c = self.cursor;
        let line = buf.line(c.line);
        match kind {
            'f' | 't' => {
                let mut from = c.col + 1;
                if kind == 't' && repeat {
                    from += 1;
                }
                let mut found = None;
                let mut count = 0;
                for i in from..line.len() {
                    if line[i] == t {
                        count += 1;
                        if count == n {
                            found = Some(i);
                            break;
                        }
                    }
                }
                let i = found?;
                let col = if kind == 't' { i - 1 } else { i };
                Some((Pos::new(c.line, col), Kind::Inclusive))
            }
            _ => {
                let mut end = c.col;
                if kind == 'T' && repeat {
                    end = end.saturating_sub(1);
                }
                let mut count = 0;
                let mut found = None;
                for i in (0..end.min(line.len())).rev() {
                    if line[i] == t {
                        count += 1;
                        if count == n {
                            found = Some(i);
                            break;
                        }
                    }
                }
                let i = found?;
                let col = if kind == 'T' { i + 1 } else { i };
                Some((Pos::new(c.line, col), Kind::Exclusive))
            }
        }
    }

    fn search_from(&mut self, buf: &Buffer, pat: &str, from: Pos, fwd: bool) -> Option<Pos> {
        let Some(re) = self.regex_for(pat) else {
            self.set_message(format!("E486: Invalid pattern: {pat}"), true);
            return None;
        };
        let lines = buf.line_count();
        let matches_in = |l: usize| -> Vec<usize> {
            let s = buf.line_string(l);
            re.find_iter(&s)
                .map(|m| byte_to_col(&s, m.start()))
                .collect()
        };
        if fwd {
            for step in 0..=lines {
                let l = (from.line + step) % lines;
                let cols = matches_in(l);
                let hit = if step == 0 {
                    cols.into_iter().find(|c| *c > from.col)
                } else if step == lines {
                    cols.into_iter().find(|c| *c <= from.col)
                } else {
                    cols.into_iter().next()
                };
                if let Some(col) = hit {
                    if from.line + step >= lines {
                        self.set_message("search hit BOTTOM, continuing at TOP", false);
                    }
                    return Some(Pos::new(l, col));
                }
            }
        } else {
            for step in 0..=lines {
                let l = (from.line + lines * 2 - step) % lines;
                let cols = matches_in(l);
                let hit = if step == 0 {
                    cols.into_iter().rev().find(|c| *c < from.col)
                } else if step == lines {
                    cols.into_iter().rev().find(|c| *c >= from.col)
                } else {
                    cols.into_iter().next_back()
                };
                if let Some(col) = hit {
                    if step > from.line {
                        self.set_message("search hit TOP, continuing at BOTTOM", false);
                    }
                    return Some(Pos::new(l, col));
                }
            }
        }
        self.set_message(format!("E486: Pattern not found: {pat}"), true);
        None
    }

    // ------------------------------------------------------------ text objects

    /// Returns a charwise `[start, end)` range.
    fn text_object(&self, buf: &Buffer, obj: TextObj, _count: usize) -> Option<(Pos, Pos)> {
        let c = self.cursor;
        match obj {
            TextObj::Word(big, around) => {
                let line = buf.line(c.line);
                if line.is_empty() {
                    return None;
                }
                let col = c.col.min(line.len() - 1);
                let k = cls(Some(line[col]), big);
                let mut s = col;
                while s > 0 && cls(Some(line[s - 1]), big) == k {
                    s -= 1;
                }
                let mut e = col + 1;
                while e < line.len() && cls(Some(line[e]), big) == k {
                    e += 1;
                }
                if around {
                    if k != Cls::Blank {
                        let mut e2 = e;
                        while e2 < line.len() && line[e2].is_whitespace() {
                            e2 += 1;
                        }
                        if e2 > e {
                            e = e2;
                        } else {
                            while s > 0 && line[s - 1].is_whitespace() {
                                s -= 1;
                            }
                        }
                    } else if e < line.len() {
                        let k2 = cls(Some(line[e]), big);
                        while e < line.len() && cls(Some(line[e]), big) == k2 {
                            e += 1;
                        }
                    }
                }
                Some((Pos::new(c.line, s), Pos::new(c.line, e)))
            }
            TextObj::Quote(q, around) => {
                let line = buf.line(c.line);
                let quotes: Vec<usize> = (0..line.len())
                    .filter(|&i| line[i] == q && !is_escaped(line, i))
                    .collect();
                let mut pair = None;
                for w in quotes.chunks(2) {
                    if w.len() == 2 && w[0] <= c.col && c.col <= w[1] {
                        pair = Some((w[0], w[1]));
                        break;
                    }
                }
                if pair.is_none() {
                    pair = quotes
                        .chunks(2)
                        .find(|w| w.len() == 2 && w[0] > c.col)
                        .map(|w| (w[0], w[1]));
                }
                let (a, b) = pair?;
                if around {
                    let mut e = b + 1;
                    while e < line.len() && line[e].is_whitespace() {
                        e += 1;
                    }
                    Some((Pos::new(c.line, a), Pos::new(c.line, e)))
                } else {
                    Some((Pos::new(c.line, a + 1), Pos::new(c.line, b)))
                }
            }
            TextObj::Pair(open, close, around) => {
                // Not inside a pair: use the next one on this line, so `ci{`
                // on `\title{...}` changes the argument (like targets.vim).
                let (s, e) = enclosing_pair(buf, c, open, close).or_else(|| {
                    let line = buf.line(c.line);
                    let next =
                        (c.col..line.len()).find(|&i| line[i] == open && !is_escaped(line, i))?;
                    enclosing_pair(buf, Pos::new(c.line, next), open, close)
                })?;
                if around {
                    Some((s, Pos::new(e.line, e.col + 1)))
                } else {
                    Some(inner_range(buf, Pos::new(s.line, s.col + 1), e))
                }
            }
            TextObj::Math(around) => {
                let line = buf.line(c.line);
                let dollars: Vec<usize> = (0..line.len())
                    .filter(|&i| line[i] == '$' && !is_escaped(line, i))
                    .collect();
                let (a, b) = dollars
                    .chunks(2)
                    .find(|w| w.len() == 2 && w[0] <= c.col && c.col <= w[1])
                    .map(|w| (w[0], w[1]))?;
                if around {
                    Some((Pos::new(c.line, a), Pos::new(c.line, b + 1)))
                } else {
                    Some((Pos::new(c.line, a + 1), Pos::new(c.line, b)))
                }
            }
            TextObj::Env(around) => {
                let (bs, be, es, ee) = enclosing_env(buf, c)?;
                if around {
                    Some((bs, ee))
                } else {
                    Some(inner_range(buf, be, es))
                }
            }
        }
    }

    // ------------------------------------------------------------ registers

    fn set_register(&mut self, reg: Option<char>, text: String, linewise: bool, yank: bool) {
        if reg == Some('_') {
            return;
        }
        let r = Register {
            text: text.clone(),
            linewise,
        };
        match reg {
            Some(c @ 'a'..='z') => {
                self.registers.insert(c, r.clone());
            }
            Some(c @ 'A'..='Z') => {
                let e = self.registers.entry(c.to_ascii_lowercase()).or_default();
                e.text.push_str(&text);
                e.linewise |= linewise;
            }
            Some('+') | Some('*') => {
                self.effects.push(Effect::Clipboard(text.clone()));
                self.last_clip = Some((text.clone(), linewise));
            }
            _ => {}
        }
        self.registers.insert('"', r.clone());
        if yank {
            self.registers.insert('0', r);
        }
        if reg.is_none() && self.opts.unnamedplus {
            self.effects.push(Effect::Clipboard(text.clone()));
            self.last_clip = Some((text, linewise));
        }
    }

    fn get_register(
        &mut self,
        reg: Option<char>,
        clip: &mut dyn FnMut() -> Option<String>,
    ) -> Option<Register> {
        let from_clip =
            |this: &mut Self, clip: &mut dyn FnMut() -> Option<String>| -> Option<Register> {
                let text = clip()?;
                let linewise = match &this.last_clip {
                    Some((t, lw)) if *t == text => *lw,
                    _ => text.ends_with('\n'),
                };
                Some(Register { text, linewise })
            };
        match reg {
            Some('+') | Some('*') => {
                from_clip(self, clip).or_else(|| self.registers.get(&'"').cloned())
            }
            None if self.opts.unnamedplus => {
                from_clip(self, clip).or_else(|| self.registers.get(&'"').cloned())
            }
            None => self.registers.get(&'"').cloned(),
            Some(c) => self.registers.get(&c.to_ascii_lowercase()).cloned(),
        }
    }

    /// One level of indentation as text.
    fn indent_unit(&self) -> String {
        if self.opts.expandtab {
            " ".repeat(self.opts.shiftwidth.max(1))
        } else {
            "\t".into()
        }
    }

    // ------------------------------------------------------------ formatting

    fn format_options(&self, collapse_blank_lines: bool) -> FormatOptions {
        let mut o = FormatOptions::new(self.opts.shiftwidth, self.opts.expandtab);
        o.collapse_blank_lines = collapse_blank_lines;
        o
    }

    /// Format the whole document (one undo step). Returns whether anything
    /// changed; on error nothing is changed.
    pub fn format_document(&mut self, buf: &mut Buffer) -> Result<bool, String> {
        if !self.can_format {
            return Err(NOT_TEX.into());
        }
        let lines: Vec<String> = (0..buf.line_count()).map(|i| buf.line_string(i)).collect();
        let f = format_lines(&lines, &self.format_options(true))?;
        if f.lines == lines {
            return Ok(false);
        }
        // Keep the cursor on the same text: same line, same distance from
        // the first non-blank character.
        let cur = self.cursor;
        let old_first = buf.first_non_blank(cur.line);
        let line = f.line_map.get(cur.line).copied().unwrap_or(0);
        buf.replace_all(&f.lines.join("\n"), cur);
        let line = line.min(buf.last_line());
        let first = buf.first_non_blank(line);
        let col = first + cur.col.saturating_sub(old_first);
        let max = if self.mode == Mode::Insert {
            buf.line_len(line)
        } else {
            buf.line_len(line).saturating_sub(1)
        };
        self.cursor = Pos::new(line, col.min(max));
        self.want_col = self.cursor.col;
        Ok(true)
    }

    /// `:Format`, `Ctrl+Shift+F`: format and say how it went.
    pub fn format_and_report(&mut self, buf: &mut Buffer) {
        match self.format_document(buf) {
            Ok(true) => self.set_message("Formatted", false),
            Ok(false) => self.set_message("Already formatted", false),
            Err(err) => self.set_message(err, true),
        }
    }

    /// Re-indent lines `a..=b`, keeping the number of lines. The whole
    /// document is read so that the indentation follows its structure.
    fn reindent_lines(&mut self, buf: &mut Buffer, a: usize, b: usize) -> Result<bool, String> {
        if !self.can_format {
            return Err(NOT_TEX.into());
        }
        let lines: Vec<String> = (0..buf.line_count()).map(|i| buf.line_string(i)).collect();
        let f = format_lines(&lines, &self.format_options(false))?;
        let b = b.min(lines.len().saturating_sub(1));
        if (a..=b).all(|l| f.lines[l] == lines[l]) {
            return Ok(false);
        }
        buf.checkpoint(self.cursor);
        for l in a..=b {
            buf.set_line(l, &f.lines[l]);
        }
        Ok(true)
    }

    // ------------------------------------------------------------ operators

    fn operate(
        &mut self,
        buf: &mut Buffer,
        op: Op,
        target: Target,
        count: Option<usize>,
        reg: Option<char>,
        clip: &mut dyn FnMut() -> Option<String>,
    ) {
        let _ = clip;
        let n = count.unwrap_or(1);
        let start = self.cursor;
        // Compute range [s, e) and whether linewise.
        let (s, e, linewise) = match target {
            Target::Line => {
                if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                    let sel = self.selection().unwrap();
                    (Pos::new(sel.start.line, 0), Pos::new(sel.end.line, 0), true)
                } else {
                    let last = (start.line + n - 1).min(buf.last_line());
                    (Pos::new(start.line, 0), Pos::new(last, 0), true)
                }
            }
            Target::Selection => {
                let sel = self.selection().unwrap();
                if sel.linewise {
                    (Pos::new(sel.start.line, 0), Pos::new(sel.end.line, 0), true)
                } else {
                    let len = buf.line_len(sel.end.line);
                    let end = if sel.end.col >= len {
                        // Selecting past the end of a line includes its break.
                        if sel.end.line < buf.last_line() {
                            Pos::new(sel.end.line, len + 1)
                        } else {
                            Pos::new(sel.end.line, len)
                        }
                    } else {
                        Pos::new(sel.end.line, sel.end.col + 1)
                    };
                    (sel.start, end, false)
                }
            }
            Target::Obj(obj) => {
                let Some((s, e)) = self.text_object(buf, obj, n) else {
                    return;
                };
                (s, e, false)
            }
            Target::Motion(m) => {
                let res = match (op, m) {
                    // "cw" on a word behaves like "ce", except that on the last
                    // char of a word it changes just the rest of that word.
                    (Op::Change, Motion::WordFwd(big)) if cls_at(buf, start, big) != Cls::Blank => {
                        let at_end = buf.next_pos(start).is_none_or(|nx| {
                            nx.line != start.line || cls_at(buf, nx, big) != cls_at(buf, start, big)
                        });
                        let mut p = start;
                        let skip = if at_end { 1 } else { 0 };
                        for _ in skip..n {
                            p = word_end(buf, p, big);
                        }
                        Some((p, Kind::Inclusive))
                    }
                    _ => self.eval_motion(buf, m, n, count.is_some(), Some(op)),
                };
                let Some((t, kind)) = res else { return };
                let (mut s, mut e) = if t < start { (t, start) } else { (start, t) };
                let mut kind = kind;
                if kind == Kind::Exclusive
                    && e.col == 0
                    && e.line > s.line
                    && !matches!(m, Motion::DisplayDown | Motion::DisplayUp)
                {
                    // :h exclusive-linewise
                    let fnb = buf.first_non_blank(s.line);
                    e = Pos::new(e.line - 1, buf.line_len(e.line - 1));
                    if s.col <= fnb {
                        kind = Kind::Linewise;
                    } else {
                        kind = Kind::Exclusive;
                    }
                }
                match kind {
                    Kind::Linewise => (Pos::new(s.line, 0), Pos::new(e.line, 0), true),
                    Kind::Inclusive => {
                        e.col = (e.col + 1).min(buf.line_len(e.line));
                        s.col = s.col.min(buf.line_len(s.line));
                        (s, e, false)
                    }
                    Kind::Exclusive => {
                        e.col = e.col.min(buf.line_len(e.line));
                        (s, e, false)
                    }
                }
            }
        };

        if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
            self.last_visual = Some((self.anchor, self.cursor, self.mode));
            self.mode = Mode::Normal;
        }

        match op {
            Op::Yank => {
                let text = if linewise {
                    lines_text(buf, s.line, e.line)
                } else {
                    buf.text_range(s, e)
                };
                self.set_register(reg, text, linewise, true);
                self.cursor = if linewise {
                    Pos::new(s.line, if start.line == s.line { start.col } else { 0 })
                } else {
                    s
                };
            }
            Op::Delete => {
                buf.checkpoint(self.cursor);
                if linewise {
                    let text = buf.delete_lines(s.line, e.line);
                    self.set_register(reg, text, true, false);
                    let l = s.line.min(buf.last_line());
                    self.cursor = Pos::new(l, buf.first_non_blank(l));
                } else {
                    let text = buf.delete(s, e);
                    if !text.is_empty() {
                        self.set_register(reg, text, false, false);
                    }
                    self.cursor = s;
                }
                self.want_col = self.cursor.col;
            }
            Op::Change => {
                buf.checkpoint(self.cursor);
                if linewise {
                    let indent = buf.indent_of(s.line);
                    let text = lines_text(buf, s.line, e.line);
                    buf.delete_lines(s.line, e.line);
                    buf.insert_lines(s.line, std::slice::from_ref(&indent));
                    self.set_register(reg, text, true, false);
                    self.cursor = Pos::new(s.line, indent.chars().count());
                } else {
                    let text = buf.delete(s, e);
                    if !text.is_empty() {
                        self.set_register(reg, text, false, false);
                    }
                    self.cursor = s;
                }
                self.start_insert(1, None);
            }
            Op::Indent | Op::Dedent => {
                buf.checkpoint(self.cursor);
                let times = if target == Target::Selection { n } else { 1 };
                for l in s.line..=e.line {
                    for _ in 0..times {
                        self.shift_line(buf, l, op == Op::Indent);
                    }
                }
                self.cursor = Pos::new(s.line, buf.first_non_blank(s.line));
            }
            Op::Reindent => {
                match self.reindent_lines(buf, s.line, e.line) {
                    Ok(_) => {
                        let n = e.line - s.line + 1;
                        if n > 2 {
                            self.set_message(format!("{n} lines indented"), false);
                        }
                    }
                    Err(err) => self.set_message(err, true),
                }
                self.cursor = Pos::new(s.line, buf.first_non_blank(s.line));
            }
            Op::Lower | Op::Upper | Op::Toggle => {
                buf.checkpoint(self.cursor);
                let (s2, e2) = if linewise {
                    (Pos::new(s.line, 0), Pos::new(e.line, buf.line_len(e.line)))
                } else {
                    (s, e)
                };
                let text = buf.text_range(s2, e2);
                let mapped: String = text
                    .chars()
                    .map(|ch| match op {
                        Op::Lower => ch.to_lowercase().next().unwrap_or(ch),
                        Op::Upper => ch.to_uppercase().next().unwrap_or(ch),
                        _ => toggle_case(ch),
                    })
                    .collect();
                if mapped != text {
                    buf.delete(s2, e2);
                    buf.insert(s2, &mapped);
                }
                self.cursor = s;
            }
        }
    }

    fn shift_line(&self, buf: &mut Buffer, l: usize, indent: bool) {
        let line = buf.line_string(l);
        if line.trim().is_empty() {
            return;
        }
        let sw = self.opts.shiftwidth.max(1);
        if indent {
            let pad = if self.opts.expandtab {
                " ".repeat(sw)
            } else {
                "\t".to_string()
            };
            buf.set_line(l, &format!("{pad}{line}"));
        } else {
            let mut removed = 0;
            let mut idx = 0;
            for ch in line.chars() {
                if removed >= sw {
                    break;
                }
                match ch {
                    ' ' => {
                        removed += 1;
                        idx += 1;
                    }
                    '\t' => {
                        removed = sw;
                        idx += 1;
                    }
                    _ => break,
                }
            }
            buf.set_line(l, &line[idx..]);
        }
    }

    // ------------------------------------------------------------ simple

    fn simple(
        &mut self,
        buf: &mut Buffer,
        s: Simple,
        cmd: Cmd,
        keys: Vec<Key>,
        clip: &mut dyn FnMut() -> Option<String>,
    ) {
        let n = cmd.count.unwrap_or(1).max(1);
        let c = self.cursor;
        match s {
            Simple::Escape => {
                if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                    self.last_visual = Some((self.anchor, self.cursor, self.mode));
                    self.mode = Mode::Normal;
                }
            }
            Simple::Replace(t) => {
                let len = buf.line_len(c.line);
                if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                    let sel = self.selection().unwrap();
                    buf.checkpoint(c);
                    for l in sel.start.line..=sel.end.line {
                        let (a, b) = if sel.linewise {
                            (0, buf.line_len(l))
                        } else {
                            let a = if l == sel.start.line {
                                sel.start.col
                            } else {
                                0
                            };
                            let b = if l == sel.end.line {
                                (sel.end.col + 1).min(buf.line_len(l))
                            } else {
                                buf.line_len(l)
                            };
                            (a, b)
                        };
                        for col in a..b {
                            if t != '\n' {
                                buf.replace_char(Pos::new(l, col), t);
                            }
                        }
                    }
                    self.last_visual = Some((self.anchor, self.cursor, self.mode));
                    self.mode = Mode::Normal;
                    self.cursor = sel.start;
                    return;
                }
                if c.col + n > len {
                    return;
                }
                buf.checkpoint(c);
                if t == '\n' {
                    buf.delete(c, Pos::new(c.line, c.col + n));
                    let indent = buf.indent_of(c.line);
                    let end = buf.insert(c, &format!("\n{indent}"));
                    self.cursor = end;
                } else {
                    for i in 0..n {
                        buf.replace_char(Pos::new(c.line, c.col + i), t);
                    }
                    self.cursor = Pos::new(c.line, c.col + n - 1);
                }
            }
            Simple::ToggleCase => {
                let len = buf.line_len(c.line);
                if len == 0 {
                    return;
                }
                buf.checkpoint(c);
                let end = (c.col + n).min(len);
                for col in c.col..end {
                    let p = Pos::new(c.line, col);
                    if let Some(ch) = buf.char_at(p) {
                        buf.replace_char(p, toggle_case(ch));
                    }
                }
                self.cursor = Pos::new(c.line, end.min(len - 1));
            }
            Simple::Join(spaces) => {
                let (first, mut times) = if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                    let sel = self.selection().unwrap();
                    self.last_visual = Some((self.anchor, self.cursor, self.mode));
                    self.mode = Mode::Normal;
                    (sel.start.line, (sel.end.line - sel.start.line).max(1))
                } else {
                    (c.line, n.max(2) - 1)
                };
                if first >= buf.last_line() {
                    return;
                }
                times = times.min(buf.last_line() - first);
                buf.checkpoint(c);
                let mut join_col = 0;
                for _ in 0..times {
                    let cur_len = buf.line_len(first);
                    if spaces {
                        let cur = buf.line_string(first);
                        let next = buf.line_string(first + 1);
                        let trimmed = next.trim_start();
                        let ends_blank = cur.ends_with(|c: char| c.is_whitespace());
                        let need_space = !trimmed.is_empty()
                            && !cur.is_empty()
                            && !ends_blank
                            && !trimmed.starts_with(')');
                        join_col = if need_space {
                            cur_len
                        } else {
                            cur_len.saturating_sub(usize::from(ends_blank))
                        };
                        let joined = format!("{cur}{}{trimmed}", if need_space { " " } else { "" });
                        buf.delete_lines(first + 1, first + 1);
                        buf.set_line(first, &joined);
                    } else {
                        join_col = cur_len;
                        buf.delete(Pos::new(first, cur_len), Pos::new(first, cur_len + 1));
                    }
                }
                self.cursor = Pos::new(first, join_col);
            }
            Simple::Put(after) => {
                if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                    let Some(r) = self.get_register(cmd.reg, clip) else {
                        return;
                    };
                    let sel = self.selection().unwrap();
                    self.last_visual = Some((self.anchor, self.cursor, self.mode));
                    buf.checkpoint(c);
                    let removed;
                    if sel.linewise {
                        removed = buf.delete_lines(sel.start.line, sel.end.line);
                        let lines = reg_lines(&r);
                        let at = sel.start.line;
                        if r.linewise {
                            buf.insert_lines(at, &lines);
                        } else {
                            buf.insert_lines(at, std::slice::from_ref(&r.text));
                        }
                        self.cursor = Pos::new(at, buf.first_non_blank(at));
                        self.mode = Mode::Normal;
                        self.set_register(None, removed, true, false);
                    } else {
                        let len = buf.line_len(sel.end.line);
                        let end = if sel.end.col >= len && sel.end.line < buf.last_line() {
                            Pos::new(sel.end.line, len + 1)
                        } else {
                            Pos::new(sel.end.line, (sel.end.col + 1).min(len))
                        };
                        removed = buf.delete(sel.start, end);
                        if r.linewise {
                            let text = format!("\n{}\n", r.text.trim_end_matches('\n'));
                            buf.insert(sel.start, &text);
                            self.cursor = Pos::new(sel.start.line + 1, 0);
                        } else {
                            let endp = buf.insert(sel.start, &r.text);
                            self.cursor = buf
                                .prev_pos(endp)
                                .filter(|p| *p >= sel.start)
                                .unwrap_or(sel.start);
                        }
                        self.mode = Mode::Normal;
                        self.set_register(None, removed, false, false);
                    }
                    return;
                }
                let Some(r) = self.get_register(cmd.reg, clip) else {
                    self.set_message("E353: Nothing in register", true);
                    return;
                };
                buf.checkpoint(c);
                if r.linewise {
                    let one = reg_lines(&r);
                    let mut lines = Vec::new();
                    for _ in 0..n {
                        lines.extend(one.iter().cloned());
                    }
                    let at = if after { c.line + 1 } else { c.line };
                    buf.insert_lines(at, &lines);
                    self.cursor = Pos::new(at, buf.first_non_blank(at));
                } else {
                    let text = r.text.repeat(n);
                    let col = if after && buf.line_len(c.line) > 0 {
                        c.col + 1
                    } else {
                        c.col
                    };
                    let at = Pos::new(c.line, col);
                    let end = buf.insert(at, &text);
                    self.cursor = if text.contains('\n') {
                        at
                    } else {
                        buf.prev_pos(end).filter(|p| *p >= at).unwrap_or(at)
                    };
                }
                self.want_col = self.cursor.col;
            }
            Simple::PasteText => {
                if let Some(Key::Paste(text)) = keys.last() {
                    buf.checkpoint(c);
                    let col = if buf.line_len(c.line) > 0 {
                        c.col + 1
                    } else {
                        0
                    };
                    let end = buf.insert(Pos::new(c.line, col), text);
                    self.cursor = buf.prev_pos(end).unwrap_or(end);
                }
            }
            Simple::Undo => {
                for _ in 0..n {
                    match buf.undo(self.cursor) {
                        Some(p) => self.cursor = p,
                        None => {
                            self.set_message("Already at oldest change", false);
                            break;
                        }
                    }
                }
            }
            Simple::Redo => {
                for _ in 0..n {
                    match buf.redo(self.cursor) {
                        Some(p) => self.cursor = p,
                        None => {
                            self.set_message("Already at newest change", false);
                            break;
                        }
                    }
                }
            }
            Simple::Dot => {
                let Some(mut keys) = self.dot.clone() else {
                    return;
                };
                if let Some(cnt) = cmd.count {
                    // Replace the recorded leading count with the new one.
                    let mut i = 0;
                    if keys.first() == Some(&Key::Char('"')) {
                        i = 2;
                    }
                    let mut j = i;
                    parse_count(&keys, &mut j);
                    keys.drain(i..j);
                    for (k, d) in cnt.to_string().chars().enumerate() {
                        keys.insert(i + k, Key::Char(d));
                    }
                }
                self.replaying = true;
                for k in keys {
                    self.key(buf, k, clip);
                }
                self.replaying = false;
                if matches!(self.mode, Mode::Insert | Mode::Replace) {
                    self.key(buf, Key::Esc, clip);
                }
            }
            Simple::Insert(kind) => {
                if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                    return;
                }
                buf.checkpoint(c);
                match kind {
                    InsKind::Before => {}
                    InsKind::LineStart => {
                        self.cursor = Pos::new(c.line, buf.first_non_blank(c.line))
                    }
                    InsKind::After => {
                        if buf.line_len(c.line) > 0 {
                            self.cursor = Pos::new(c.line, c.col + 1);
                        }
                    }
                    InsKind::LineEnd => self.cursor = Pos::new(c.line, buf.line_len(c.line)),
                    InsKind::Below | InsKind::Above => {
                        self.open_line(buf, kind == InsKind::Below);
                    }
                }
                self.start_insert(n, Some(kind));
            }
            Simple::ReplaceMode => {
                buf.checkpoint(c);
                self.start_insert(n, None);
                self.mode = Mode::Replace;
            }
            Simple::Visual | Simple::VisualLine => {
                let target = if s == Simple::Visual {
                    Mode::Visual
                } else {
                    Mode::VisualLine
                };
                if self.mode == target {
                    self.last_visual = Some((self.anchor, self.cursor, self.mode));
                    self.mode = Mode::Normal;
                } else {
                    if self.mode == Mode::Normal {
                        self.anchor = self.cursor;
                    }
                    self.mode = target;
                }
            }
            Simple::Reselect => {
                if let Some((a, cur, m)) = self.last_visual {
                    self.anchor = buf.clamp(a, false);
                    self.cursor = buf.clamp(cur, false);
                    self.mode = m;
                }
            }
            Simple::SwapEnds => {
                std::mem::swap(&mut self.anchor, &mut self.cursor);
            }
            Simple::VisualObj(obj) => {
                if let Some((s, e)) = self.text_object(buf, obj, n)
                    && e > s
                {
                    self.anchor = s;
                    self.cursor = buf.prev_pos(e).filter(|p| *p >= s).unwrap_or(s);
                    if e.col == 0 && e.line > s.line {
                        self.cursor = Pos::new(e.line - 1, buf.line_len(e.line - 1));
                    }
                    self.mode = Mode::Visual;
                }
            }
            Simple::Ex => {
                self.cmd_from_visual = matches!(self.mode, Mode::Visual | Mode::VisualLine);
                if self.cmd_from_visual {
                    self.last_visual = Some((self.anchor, self.cursor, self.mode));
                    self.cmdline = "'<,'>".to_string();
                } else {
                    self.cmdline.clear();
                    if let Some(cnt) = cmd.count {
                        self.cmdline = if cnt == 1 {
                            ".".into()
                        } else {
                            format!(".,.+{}", cnt - 1)
                        };
                    }
                }
                self.cmd_kind = CmdKind::Ex;
                self.mode = Mode::Command;
                self.history_idx = None;
            }
            Simple::Search(fwd) => {
                self.cmd_from_visual = false;
                if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
                    self.last_visual = Some((self.anchor, self.cursor, self.mode));
                }
                self.cmdline.clear();
                self.cmd_kind = if fwd {
                    CmdKind::SearchFwd
                } else {
                    CmdKind::SearchBack
                };
                self.mode = Mode::Command;
                self.history_idx = None;
            }
            Simple::ScrollHalf(down) | Simple::ScrollPage(down) | Simple::ScrollLine(down) => {
                let amount = match s {
                    Simple::ScrollHalf(_) => cmd.count.unwrap_or((self.view_rows / 2).max(1)),
                    Simple::ScrollPage(_) => n * self.view_rows.saturating_sub(2).max(1),
                    _ => n,
                };
                let delta = if down {
                    amount as i64
                } else {
                    -(amount as i64)
                };
                self.effects.push(Effect::ScrollLines(delta));
                if !matches!(s, Simple::ScrollLine(_)) {
                    let line = (c.line as i64 + delta).clamp(0, buf.last_line() as i64) as usize;
                    self.cursor = Pos::new(line, buf.first_non_blank(line));
                    self.want_col = self.cursor.col;
                }
            }
            Simple::Z(to) => self.effects.push(Effect::ScrollCursor(to)),
            Simple::SpellJump(fwd) => {
                self.spell_jump(buf, fwd, n);
            }
            Simple::SpellSuggest => {
                self.open_spell_menu(buf, c, false);
            }
            Simple::SpellGood => {
                if self.speller().is_none() {
                    self.set_message("Spell checking is off (:set spell)", true);
                } else if let Some((_, _, w)) = self.spell_word_at(buf, c) {
                    self.add_to_dictionary(&w);
                } else {
                    self.set_message("No word to add here", true);
                }
            }
            Simple::SaveQuit => self.effects.push(Effect::SaveQuit),
            Simple::QuitForce => self.effects.push(Effect::Quit { force: true }),
            Simple::SetMark(m) => {
                self.marks.insert(m, c);
            }
        }
    }

    fn open_line(&mut self, buf: &mut Buffer, below: bool) {
        let c = self.cursor;
        let indent = buf.indent_of(c.line);
        let at = if below { c.line + 1 } else { c.line };
        buf.insert_lines(at, std::slice::from_ref(&indent));
        self.cursor = Pos::new(at, indent.chars().count());
    }

    fn start_insert(&mut self, count: usize, kind: Option<InsKind>) {
        self.mode = Mode::Insert;
        self.insert = InsertSession {
            count: count.max(1),
            kind,
            keys: Vec::new(),
        };
    }

    // ------------------------------------------------------------ insert mode

    fn insert_key(&mut self, buf: &mut Buffer, key: Key) {
        // Keys that drive an open completion menu.
        let mut refresh = false;
        if let Some(menu) = &mut self.completion {
            let n = menu.items.len().max(1);
            match key {
                Key::Tab | Key::Down | Key::Ctrl('n') => {
                    menu.selected = (menu.selected + 1) % n;
                    return;
                }
                Key::BackTab | Key::Up | Key::Ctrl('p') => {
                    menu.selected = (menu.selected + n - 1) % n;
                    return;
                }
                Key::PageDown => {
                    menu.selected = (menu.selected + 8).min(n - 1);
                    return;
                }
                Key::PageUp => {
                    menu.selected = menu.selected.saturating_sub(8);
                    return;
                }
                Key::Enter | Key::Ctrl('y') => {
                    self.accept_completion(buf);
                    return;
                }
                Key::Ctrl('e') => {
                    self.completion = None;
                    return;
                }
                // Typing narrows the list.
                Key::Char(_) | Key::Backspace | Key::Ctrl('h') => refresh = true,
                // Anything else (Esc, arrows, Ctrl-w...) closes the menu and
                // then does what it normally does.
                _ => self.completion = None,
            }
        }
        // Tab (and Ctrl-n / Ctrl-p, as in Vim) starts completing. Repeats
        // (`.` and counts) replay the accepted text instead.
        if self.mode == Mode::Insert && !self.replaying && self.completion.is_none() {
            let started = match key {
                Key::Tab if self.opts.complete => self.open_completion(buf, true),
                Key::Ctrl('n') | Key::Ctrl('p') => {
                    if !self.open_completion(buf, true) {
                        self.set_message("No completions here", false);
                    }
                    true
                }
                _ => false,
            };
            if started {
                return;
            }
        }
        if let Some(rec) = &mut self.recording {
            rec.push(key.clone());
        }
        match key {
            Key::Esc | Key::Ctrl('c') | Key::Ctrl('[') => {
                // Repeat the inserted text for a count (3ihi<Esc>).
                let session = std::mem::take(&mut self.insert);
                if session.count > 1 {
                    for _ in 1..session.count {
                        if matches!(session.kind, Some(InsKind::Below) | Some(InsKind::Above)) {
                            self.open_line(buf, true);
                        }
                        for k in &session.keys {
                            self.insert_edit(buf, k.clone());
                        }
                    }
                }
                self.mode = Mode::Normal;
                self.marks.insert('^', self.cursor);
                self.cursor = Pos::new(self.cursor.line, self.cursor.col.saturating_sub(1));
                self.cursor = buf.clamp(self.cursor, false);
                self.want_col = self.cursor.col;
                if let Some(rec) = self.recording.take() {
                    self.dot = Some(rec);
                }
            }
            Key::Left
            | Key::Right
            | Key::Up
            | Key::Down
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown => {
                let c = self.cursor;
                self.cursor = match key {
                    Key::Left => Pos::new(c.line, c.col.saturating_sub(1)),
                    Key::Right => Pos::new(c.line, (c.col + 1).min(buf.line_len(c.line))),
                    Key::Up | Key::PageUp => {
                        let l =
                            c.line
                                .saturating_sub(if key == Key::Up { 1 } else { self.view_rows });
                        Pos::new(l, self.want_col.min(buf.line_len(l)))
                    }
                    Key::Down | Key::PageDown => {
                        let l = (c.line + if key == Key::Down { 1 } else { self.view_rows })
                            .min(buf.last_line());
                        Pos::new(l, self.want_col.min(buf.line_len(l)))
                    }
                    Key::Home => Pos::new(c.line, 0),
                    _ => Pos::new(c.line, buf.line_len(c.line)),
                };
                if !matches!(key, Key::Up | Key::Down | Key::PageUp | Key::PageDown) {
                    self.want_col = self.cursor.col;
                }
                // Moving breaks the undo step and the repeatable insert.
                buf.checkpoint(self.cursor);
                self.insert.keys.clear();
                self.insert.count = 1;
                self.recording = None;
            }
            other => {
                self.insert.keys.push(other.clone());
                self.insert_edit(buf, other);
                if refresh {
                    self.refresh_completion(buf);
                }
            }
        }
    }

    // ------------------------------------------------------------ completion

    /// The open completion menu, if any.
    // ------------------------------------------------------------ spelling

    /// The checker, when spelling is on for this file.
    pub fn speller(&self) -> Option<std::rc::Rc<crate::spell::Spell>> {
        if self.opts.spell && self.spell_file {
            self.spell.clone()
        } else {
            None
        }
    }

    /// Misspelled words of `line`: `(start, end, word)`.
    pub fn misspelled_on(&mut self, buf: &Buffer, line: usize) -> Vec<(usize, usize, String)> {
        let Some(sp) = self.speller() else {
            return Vec::new();
        };
        let states = self.spell_states.get(buf);
        let Some(st) = states.get(line) else {
            return Vec::new();
        };
        let st = st.clone();
        crate::spell::misspelled(&sp, buf.line(line), &st)
    }

    /// The checkable word at `p`: `(start, end, word)`.
    fn spell_word_at(&mut self, buf: &Buffer, p: Pos) -> Option<(usize, usize, String)> {
        let st = self.spell_states.get(buf).get(p.line)?.clone();
        let mut st = st;
        let line = buf.line(p.line);
        crate::spell::words(line, &mut st)
            .into_iter()
            .find(|&(a, b)| p.col >= a && p.col < b.max(a + 1))
            .map(|(a, b)| (a, b, line[a..b].iter().collect()))
    }

    pub fn spell_menu(&self) -> Option<&SpellMenu> {
        self.spell_menu.as_ref()
    }

    /// Open the suggestions for the word at `p`. With `only_misspelled`
    /// (a right-click) nothing opens on a correct word. Returns whether a
    /// menu opened.
    pub fn open_spell_menu(&mut self, buf: &Buffer, p: Pos, only_misspelled: bool) -> bool {
        let Some(sp) = self.speller() else {
            if !only_misspelled {
                self.set_message("Spell checking is off (:set spell)", true);
            }
            return false;
        };
        let Some((a, b, word)) = self.spell_word_at(buf, p) else {
            if !only_misspelled {
                self.set_message("No word to check here", true);
            }
            return false;
        };
        let misspelled = !sp.is_correct(&word);
        if only_misspelled && !misspelled {
            return false;
        }
        let items = sp.suggest(&word, 8);
        // Leave insert or visual mode: the menu is a normal-mode tool.
        if matches!(self.mode, Mode::Insert | Mode::Replace) {
            self.finish_insert_plain(buf);
        }
        self.completion = None;
        self.click(buf, Pos::new(p.line, a));
        if !misspelled && items.is_empty() {
            self.set_message(format!("\"{word}\" is spelled correctly"), false);
        }
        self.spell_menu = Some(SpellMenu {
            word,
            line: p.line,
            start: a,
            end: b,
            items,
            selected: 0,
            misspelled,
        });
        true
    }

    pub fn close_spell_menu(&mut self) {
        self.spell_menu = None;
    }

    pub fn spell_menu_select(&mut self, i: usize) {
        if let Some(m) = &mut self.spell_menu {
            m.selected = i.min(m.rows() - 1);
        }
    }

    /// Use row `i` of the menu: a replacement, or add the word.
    pub fn spell_menu_accept(&mut self, buf: &mut Buffer, i: usize) {
        let Some(m) = self.spell_menu.take() else {
            return;
        };
        // The text may have changed since the menu opened.
        let now: String = buf
            .line(m.line.min(buf.last_line()))
            .get(m.start..m.end)
            .map(|c| c.iter().collect())
            .unwrap_or_default();
        if m.line > buf.last_line() || now != m.word {
            self.set_message("The word changed; try again", true);
            return;
        }
        if i < m.items.len() {
            let new = &m.items[i];
            buf.checkpoint(self.cursor);
            buf.delete(Pos::new(m.line, m.start), Pos::new(m.line, m.end));
            buf.insert(Pos::new(m.line, m.start), new);
            self.cursor = Pos::new(m.line, m.start);
            self.want_col = m.start;
            self.set_message(format!("\"{}\" → \"{new}\"", m.word), false);
        } else if i == m.items.len() {
            self.add_to_dictionary(&m.word);
        }
    }

    fn add_to_dictionary(&mut self, word: &str) {
        let Some(sp) = self.spell.clone() else {
            return;
        };
        match sp.add_word(word) {
            Ok(()) => self.set_message(format!("Added \"{word}\" to your dictionary"), false),
            Err(e) => self.set_message(e, true),
        }
    }

    /// Keys while the suggestions are open. Returns true when used up.
    fn spell_menu_key(&mut self, buf: &mut Buffer, key: &Key) -> bool {
        let Some(m) = &self.spell_menu else {
            return false;
        };
        let rows = m.rows();
        let sel = m.selected;
        match key {
            Key::Down | Key::Tab | Key::Ctrl('n') | Key::Char('j') => {
                self.spell_menu_select((sel + 1) % rows);
                true
            }
            Key::Up | Key::BackTab | Key::Ctrl('p') | Key::Char('k') => {
                self.spell_menu_select((sel + rows - 1) % rows);
                true
            }
            Key::Enter => {
                self.spell_menu_accept(buf, sel);
                true
            }
            Key::Char(d @ '1'..='9') => {
                let i = *d as usize - '1' as usize;
                if i < rows {
                    self.spell_menu_accept(buf, i);
                } else {
                    self.spell_menu = None;
                }
                true
            }
            Key::Esc | Key::Ctrl('c') | Key::Ctrl('[') | Key::Char('q') => {
                self.spell_menu = None;
                true
            }
            _ => {
                // Anything else closes the menu and does its usual job.
                self.spell_menu = None;
                false
            }
        }
    }

    /// `]s` / `[s`: the next / previous misspelled word, wrapping around.
    fn spell_jump(&mut self, buf: &Buffer, fwd: bool, n: usize) {
        if self.speller().is_none() {
            self.set_message("Spell checking is off (:set spell)", true);
            return;
        }
        let lines = buf.line_count();
        for _ in 0..n {
            let c = self.cursor;
            let mut found = None;
            let mut wrapped = false;
            for k in 0..=lines {
                let l = if fwd {
                    (c.line + k) % lines
                } else {
                    (c.line + lines - k % lines) % lines
                };
                if k > 0 && ((fwd && l <= c.line) || (!fwd && l >= c.line)) {
                    wrapped = true;
                }
                let words = self.misspelled_on(buf, l);
                let pick = if fwd {
                    words.into_iter().find(|w| k > 0 || w.0 > c.col)
                } else {
                    words.into_iter().rev().find(|w| k > 0 || w.0 < c.col)
                };
                if let Some(w) = pick {
                    // The start line comes round again at the end.
                    if k == lines && ((fwd && w.0 > c.col) || (!fwd && w.0 < c.col)) {
                        break;
                    }
                    found = Some((l, w.0));
                    break;
                }
            }
            match found {
                Some((l, col)) => {
                    if wrapped {
                        self.set_message(
                            if fwd {
                                "search hit BOTTOM, continuing at TOP"
                            } else {
                                "search hit TOP, continuing at BOTTOM"
                            },
                            false,
                        );
                    }
                    self.cursor = Pos::new(l, col);
                    self.want_col = col;
                }
                None => {
                    self.set_message("No misspelled words", false);
                    return;
                }
            }
        }
    }

    pub fn completion(&self) -> Option<&Completion> {
        self.completion
            .as_ref()
            .filter(|_| self.mode == Mode::Insert)
    }

    pub fn close_completion(&mut self) {
        self.completion = None;
    }

    /// Select a menu item (mouse hover or click).
    pub fn completion_select(&mut self, i: usize) {
        if let Some(m) = &mut self.completion
            && i < m.items.len()
        {
            m.selected = i;
        }
    }

    /// Move the menu selection by `delta` items (mouse wheel), without
    /// wrapping around.
    pub fn completion_step(&mut self, delta: i64) {
        if let Some(m) = &mut self.completion {
            let last = m.items.len().saturating_sub(1) as i64;
            m.selected = (m.selected as i64 + delta).clamp(0, last) as usize;
        }
    }

    /// Accept the selected menu item (mouse click).
    pub fn completion_accept(&mut self, buf: &mut Buffer) {
        if self.mode == Mode::Insert {
            self.accept_completion(buf);
        }
    }

    /// Start completing at the cursor. With `explicit` (Tab), a single
    /// match is accepted at once and a lack of matches is reported. Returns
    /// false when there is nothing to complete here, so Tab can indent.
    fn open_completion(&mut self, buf: &mut Buffer, explicit: bool) -> bool {
        let c = buf.clamp(self.cursor, true);
        let Some(ctx) = complete::context(buf.line(c.line), c.col) else {
            return false;
        };
        let items = complete::candidates(&ctx, buf, c.line, &self.index);
        if items.is_empty() {
            if ctx.kind == CompKind::Word {
                return false;
            }
            if explicit {
                let what = if ctx.prefix.is_empty() {
                    "here".to_string()
                } else {
                    format!("for {}", ctx.prefix)
                };
                self.set_message(format!("No completions {what}"), false);
            }
            return true;
        }
        let single = items.len() == 1;
        self.completion = Some(Completion {
            items,
            selected: 0,
            start: Pos::new(c.line, ctx.start),
            kind: ctx.kind,
        });
        if explicit && single {
            self.accept_completion(buf);
        }
        true
    }

    /// Recompute the menu after typing; close it when the text no longer
    /// matches anything.
    fn refresh_completion(&mut self, buf: &Buffer) {
        let Some(menu) = self.completion.take() else {
            return;
        };
        let c = self.cursor;
        let Some(ctx) = complete::context(buf.line(c.line), c.col) else {
            return;
        };
        if c.line != menu.start.line || ctx.start != menu.start.col || ctx.kind != menu.kind {
            return;
        }
        let items = complete::candidates(&ctx, buf, c.line, &self.index);
        if items.is_empty() {
            return;
        }
        let current = &menu.items[menu.selected.min(menu.items.len() - 1)].text;
        let selected = items.iter().position(|i| &i.text == current).unwrap_or(0);
        self.completion = Some(Completion {
            items,
            selected,
            ..menu
        });
    }

    /// Replace the typed text with the selected item.
    fn accept_completion(&mut self, buf: &mut Buffer) {
        let Some(menu) = self.completion.take() else {
            return;
        };
        let c = buf.clamp(self.cursor, true);
        if c.line != menu.start.line || c.col < menu.start.col {
            return;
        }
        let Some(item) = menu.items.get(menu.selected) else {
            return;
        };
        let line = buf.line(c.line).to_vec();
        let name = item.text.clone();
        let mut before = name.clone();
        let mut after = String::new();
        // Also replace the rest of the word after the cursor.
        let stop: fn(char) -> bool = match menu.kind {
            CompKind::Command => |ch| !(ch.is_ascii_alphabetic() || ch == '@'),
            CompKind::Word => |ch| !ch.is_alphanumeric(),
            CompKind::Env(_) => |ch| matches!(ch, '}' | '{' | '\\') || ch.is_whitespace(),
            _ => |ch| matches!(ch, '}' | '{' | ',' | '\\') || ch.is_whitespace(),
        };
        let mut end = c.col;
        while end < line.len() && !stop(line[end]) {
            end += 1;
        }
        let mut remove_after = end - c.col;
        let next = line.get(end).copied();
        match menu.kind {
            CompKind::Command if item.arg && !matches!(next, Some('{' | '[' | '*')) => {
                before.push('{');
                after.push('}');
            }
            CompKind::Env(begin) => {
                let closed = next == Some('}');
                remove_after += usize::from(closed);
                before.push('}');
                let rest = &line[end + usize::from(closed)..];
                let (nb, ne) = complete::count_env(buf, &name, c.line);
                if begin && rest.iter().all(|ch| ch.is_whitespace()) && ne <= nb {
                    // Add the matching \end and put the cursor inside.
                    remove_after = line.len() - c.col;
                    let indent = buf.indent_of(c.line);
                    let unit = self.indent_unit();
                    let end_line = format!("\n{indent}\\end{{{name}}}");
                    if complete::env_takes_arg(&name) {
                        before.push('{');
                        after = format!("}}\n{indent}{unit}{end_line}");
                    } else {
                        let body = if complete::is_list_env(&name) {
                            "\\item "
                        } else {
                            ""
                        };
                        before.push_str(&format!("\n{indent}{unit}{body}"));
                        after = end_line;
                    }
                }
            }
            _ => {}
        }
        let key = Key::Complete {
            remove_before: c.col - menu.start.col,
            remove_after,
            before,
            after,
        };
        if let Some(rec) = &mut self.recording {
            rec.push(key.clone());
        }
        self.insert.keys.push(key.clone());
        self.cursor = c;
        self.insert_edit(buf, key);
        // `\begin{}`, `\ref{}`, `\cite{}`...: go straight on to the argument.
        if menu.kind == CompKind::Command && item.arg {
            self.open_completion(buf, false);
        }
    }

    fn insert_edit(&mut self, buf: &mut Buffer, key: Key) {
        let c = buf.clamp(self.cursor, true);
        match key {
            Key::Char(ch) => {
                if self.mode == Mode::Replace && c.col < buf.line_len(c.line) {
                    buf.replace_char(c, ch);
                    self.cursor = Pos::new(c.line, c.col + 1);
                } else if self.mode == Mode::Insert && self.opts.autopairs {
                    self.cursor = pairs::type_char(buf, c, ch);
                } else {
                    self.cursor = buf.insert_char(c, ch);
                }
            }
            Key::Complete {
                remove_before,
                remove_after,
                before,
                after,
            } => {
                let start = Pos::new(c.line, c.col.saturating_sub(remove_before));
                let end = Pos::new(c.line, (c.col + remove_after).min(buf.line_len(c.line)));
                buf.delete(start, end);
                self.cursor = buf.insert(start, &before);
                buf.insert(self.cursor, &after);
            }
            Key::Paste(text) => {
                self.cursor = buf.insert(c, &text);
            }
            Key::Enter | Key::Ctrl('j') | Key::Ctrl('m') => {
                let line = buf.line(c.line);
                let indent: String = line
                    .iter()
                    .take(c.col)
                    .take_while(|ch| **ch == ' ' || **ch == '\t')
                    .collect();
                // Drop trailing whitespace left on the line we are breaking.
                let mut cut = c.col;
                while cut > indent.chars().count() && line[cut - 1].is_whitespace() {
                    cut -= 1;
                }
                if cut < c.col {
                    buf.delete(Pos::new(c.line, cut), c);
                }
                let p = Pos::new(c.line, cut);
                // Enter between a pair, as in `{|}`: put the closer on its
                // own line and the cursor on an indented line between.
                let opened = self.mode == Mode::Insert
                    && self.opts.autopairs
                    && cut == c.col
                    && pairs::between_pair(buf.line(c.line), c.col);
                if opened {
                    let inner = format!("{indent}{}", self.indent_unit());
                    self.cursor = buf.insert(p, &format!("\n{inner}"));
                    buf.insert(self.cursor, &format!("\n{indent}"));
                } else {
                    self.cursor = buf.insert(p, &format!("\n{indent}"));
                }
            }
            Key::Tab => {
                if self.opts.expandtab {
                    let sw = self.opts.shiftwidth.max(1);
                    let n = sw - (c.col % sw);
                    self.cursor = buf.insert(c, &" ".repeat(n));
                } else {
                    self.cursor = buf.insert_char(c, '\t');
                }
            }
            Key::Backspace | Key::Ctrl('h') => {
                let both = if self.mode == Mode::Insert && self.opts.autopairs {
                    pairs::empty_pair_len(buf.line(c.line), c.col)
                } else {
                    None
                };
                if let Some(after) = both {
                    // `(|)` loses both halves.
                    buf.delete(Pos::new(c.line, c.col - 1), Pos::new(c.line, c.col + after));
                    self.cursor = Pos::new(c.line, c.col - 1);
                } else if c.col > 0 {
                    buf.delete(Pos::new(c.line, c.col - 1), c);
                    self.cursor = Pos::new(c.line, c.col - 1);
                } else if c.line > 0 {
                    let len = buf.line_len(c.line - 1);
                    buf.delete(Pos::new(c.line - 1, len), Pos::new(c.line - 1, len + 1));
                    self.cursor = Pos::new(c.line - 1, len);
                }
            }
            Key::Delete => {
                let len = buf.line_len(c.line);
                if c.col < len {
                    buf.delete(c, Pos::new(c.line, c.col + 1));
                } else if c.line < buf.last_line() {
                    buf.delete(c, Pos::new(c.line, len + 1));
                }
            }
            Key::Ctrl('w') => {
                if c.col == 0 {
                    if c.line > 0 {
                        let len = buf.line_len(c.line - 1);
                        buf.delete(Pos::new(c.line - 1, len), Pos::new(c.line - 1, len + 1));
                        self.cursor = Pos::new(c.line - 1, len);
                    }
                    return;
                }
                let line = buf.line(c.line);
                let mut s = c.col;
                while s > 0 && line[s - 1].is_whitespace() {
                    s -= 1;
                }
                if s > 0 {
                    let k = cls(Some(line[s - 1]), false);
                    while s > 0 && cls(Some(line[s - 1]), false) == k {
                        s -= 1;
                    }
                }
                buf.delete(Pos::new(c.line, s), c);
                self.cursor = Pos::new(c.line, s);
            }
            Key::Ctrl('u') => {
                let fnb = buf.first_non_blank(c.line);
                let s = if c.col > fnb { fnb } else { 0 };
                buf.delete(Pos::new(c.line, s), c);
                self.cursor = Pos::new(c.line, s);
            }
            Key::Ctrl('t') => {
                let before = buf.line_len(c.line);
                self.shift_line(buf, c.line, true);
                let added = buf.line_len(c.line) - before;
                self.cursor = Pos::new(c.line, c.col + added);
            }
            Key::Ctrl('d') | Key::BackTab => {
                let before = buf.line_len(c.line);
                self.shift_line(buf, c.line, false);
                let removed = before - buf.line_len(c.line);
                self.cursor = Pos::new(c.line, c.col.saturating_sub(removed));
            }
            _ => {}
        }
        self.want_col = self.cursor.col;
    }

    // ------------------------------------------------------------ command line

    fn command_key(
        &mut self,
        buf: &mut Buffer,
        key: Key,
        clip: &mut dyn FnMut() -> Option<String>,
    ) {
        let _ = clip;
        match key {
            Key::Esc | Key::Ctrl('c') | Key::Ctrl('[') => {
                self.mode = Mode::Normal;
                self.cmdline.clear();
                self.cmd_from_visual = false;
            }
            Key::Enter => {
                let line = std::mem::take(&mut self.cmdline);
                self.mode = Mode::Normal;
                if !line.is_empty() {
                    self.cmd_history.retain(|h| h != &line);
                    self.cmd_history.push(line.clone());
                }
                match self.cmd_kind {
                    CmdKind::Ex => self.run_ex(buf, &line),
                    CmdKind::SearchFwd | CmdKind::SearchBack => {
                        let fwd = self.cmd_kind == CmdKind::SearchFwd;
                        let pat = if line.is_empty() {
                            self.search.clone()
                        } else {
                            Some(line)
                        };
                        if let Some(pat) = pat {
                            self.search = Some(pat.clone());
                            self.search_fwd = fwd;
                            self.hlsearch = true;
                            if let Some(p) = self.search_from(buf, &pat, self.cursor, fwd) {
                                self.marks.insert('\'', self.cursor);
                                self.cursor = p;
                                self.want_col = p.col;
                            }
                        }
                    }
                }
                self.cmd_from_visual = false;
                self.cursor = buf.clamp(self.cursor, false);
            }
            Key::Backspace | Key::Ctrl('h') => {
                if self.cmdline.pop().is_none() {
                    self.mode = Mode::Normal;
                    self.cmd_from_visual = false;
                }
            }
            Key::Ctrl('u') => self.cmdline.clear(),
            Key::Ctrl('w') => {
                let t = self.cmdline.trim_end().len();
                self.cmdline.truncate(t);
                while let Some(ch) = self.cmdline.chars().last() {
                    if ch.is_alphanumeric() || ch == '_' {
                        self.cmdline.pop();
                    } else {
                        break;
                    }
                }
            }
            Key::Up | Key::Down => {
                if self.cmd_history.is_empty() {
                    return;
                }
                let len = self.cmd_history.len();
                let idx = match (self.history_idx, key == Key::Up) {
                    (None, true) => Some(len - 1),
                    (None, false) => None,
                    (Some(i), true) => Some(i.saturating_sub(1)),
                    (Some(i), false) => (i + 1 < len).then_some(i + 1),
                };
                self.history_idx = idx;
                self.cmdline = idx.map(|i| self.cmd_history[i].clone()).unwrap_or_default();
            }
            Key::Char(ch) => self.cmdline.push(ch),
            Key::Tab => self.cmdline.push(' '),
            Key::Paste(t) => self.cmdline.push_str(t.lines().next().unwrap_or("")),
            _ => {}
        }
    }

    fn parse_address(&self, buf: &Buffer, s: &str, i: &mut usize) -> Option<usize> {
        let bytes: Vec<char> = s.chars().collect();
        let mut base: Option<usize> = None;
        match bytes.get(*i) {
            Some('.') => {
                base = Some(self.cursor.line);
                *i += 1;
            }
            Some('$') => {
                base = Some(buf.last_line());
                *i += 1;
            }
            Some('\'') => {
                let m = *bytes.get(*i + 1)?;
                *i += 2;
                base = Some(match m {
                    '<' => self.last_visual.map(|(a, b, _)| a.min(b).line)?,
                    '>' => self.last_visual.map(|(a, b, _)| a.max(b).line)?,
                    _ => self.marks.get(&m)?.line,
                });
            }
            Some(c) if c.is_ascii_digit() => {
                let mut n = 0usize;
                while let Some(c) = bytes.get(*i).filter(|c| c.is_ascii_digit()) {
                    n = n * 10 + (*c as usize - '0' as usize);
                    *i += 1;
                }
                base = Some(n.saturating_sub(1));
            }
            _ => {}
        }
        // +N / -N offsets
        while let Some(op @ ('+' | '-')) = bytes.get(*i).copied() {
            *i += 1;
            let mut n = 0usize;
            let mut any = false;
            while let Some(c) = bytes.get(*i).filter(|c| c.is_ascii_digit()) {
                n = n * 10 + (*c as usize - '0' as usize);
                *i += 1;
                any = true;
            }
            if !any {
                n = 1;
            }
            let b = base.unwrap_or(self.cursor.line);
            base = Some(if op == '+' {
                b + n
            } else {
                b.saturating_sub(n)
            });
        }
        base.map(|l| l.min(buf.last_line()))
    }

    fn run_ex(&mut self, buf: &mut Buffer, line: &str) {
        let line = line.trim_start_matches(':').trim();
        if line.is_empty() {
            return;
        }
        // Range
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let mut range: Option<(usize, usize)> = None;
        if chars.first() == Some(&'%') {
            range = Some((0, buf.last_line()));
            i = 1;
        } else if let Some(a) = self.parse_address(buf, line, &mut i) {
            if chars.get(i) == Some(&',') {
                i += 1;
                let b = self.parse_address(buf, line, &mut i).unwrap_or(a);
                range = Some((a.min(b), a.max(b)));
            } else {
                range = Some((a, a));
            }
        }
        let rest: String = chars[i..].iter().collect();
        let rest = rest.trim();
        let (name, arg) = match rest.find(|c: char| !c.is_ascii_alphabetic()) {
            Some(0) => (&rest[..1], rest[1..].trim_start()),
            Some(p) => (&rest[..p], rest[p..].trim()),
            None => (rest, ""),
        };
        let bang = arg.starts_with('!');
        let arg_nobang = arg.trim_start_matches('!').trim();

        match name {
            "" => {
                if let Some((_, b)) = range {
                    self.marks.insert('\'', self.cursor);
                    self.cursor = Pos::new(b, buf.first_non_blank(b));
                }
            }
            "w" | "write" | "up" | "update" => self.effects.push(Effect::Save),
            "q" | "quit" | "qa" | "qall" | "quita" | "quitall" | "close" => {
                self.effects.push(Effect::Quit { force: bang })
            }
            "wq" | "x" | "xit" | "exit" | "wqa" | "wqall" | "xa" | "xall" => {
                self.effects.push(Effect::SaveQuit)
            }
            "e" | "edit" => {
                if arg_nobang.is_empty() {
                    self.set_message("E32: No file name", true);
                } else {
                    self.effects.push(Effect::OpenFile(arg_nobang.to_string()));
                }
            }
            "Format" | "format" | "fmt" | "Fmt" => match range {
                Some((a, b)) if !(a == 0 && b == buf.last_line()) => {
                    match self.reindent_lines(buf, a, b) {
                        Ok(true) => self.set_message("Formatted", false),
                        Ok(false) => self.set_message("Already formatted", false),
                        Err(err) => self.set_message(err, true),
                    }
                }
                _ => self.format_and_report(buf),
            },
            "layout" | "Layout" => self
                .effects
                .push(Effect::Layout(arg_nobang.trim().to_string())),
            "make" | "compile" | "Make" | "latex" | "VimtexCompile" => {
                self.effects.push(Effect::Compile)
            }
            "noh" | "nohl" | "nohlsearch" => self.hlsearch = false,
            "s" | "substitute" | "&" | "&&" => {
                let (a, b) = range.unwrap_or((self.cursor.line, self.cursor.line));
                self.substitute(
                    buf,
                    a,
                    b,
                    if name == "s" || name == "substitute" {
                        arg
                    } else {
                        ""
                    },
                );
            }
            "d" | "delete" => {
                let (a, b) = range.unwrap_or((self.cursor.line, self.cursor.line));
                buf.checkpoint(self.cursor);
                let text = buf.delete_lines(a, b);
                self.set_register(None, text, true, false);
                let l = a.min(buf.last_line());
                self.cursor = Pos::new(l, buf.first_non_blank(l));
            }
            "y" | "yank" => {
                let (a, b) = range.unwrap_or((self.cursor.line, self.cursor.line));
                let text = lines_text(buf, a, b);
                self.set_register(None, text, true, true);
            }
            ">" | "<" => {
                let (a, b) = range.unwrap_or((self.cursor.line, self.cursor.line));
                buf.checkpoint(self.cursor);
                let times = 1 + arg.chars().filter(|c| c.to_string() == name).count();
                for l in a..=b {
                    for _ in 0..times {
                        self.shift_line(buf, l, name == ">");
                    }
                }
            }
            "j" | "join" => {
                let (a, b) = range.unwrap_or((self.cursor.line, self.cursor.line + 1));
                self.cursor = Pos::new(a, 0);
                let cnt = (b - a + 1).max(2);
                let cmd = Cmd {
                    reg: None,
                    count: Some(cnt),
                    action: Action::Simple(Simple::Join(true)),
                };
                let mut none = || None;
                self.simple(buf, Simple::Join(true), cmd, Vec::new(), &mut none);
            }
            "set" | "se" => {
                for opt in arg.split_whitespace() {
                    if !self.set_option(opt) {
                        self.set_message(format!("E518: Unknown option: {opt}"), true);
                        return;
                    }
                }
            }
            "u" | "undo" => {
                if let Some(p) = buf.undo(self.cursor) {
                    self.cursor = p;
                }
            }
            "red" | "redo" => {
                if let Some(p) = buf.redo(self.cursor) {
                    self.cursor = p;
                }
            }
            _ => self.set_message(format!("E492: Not an editor command: {line}"), true),
        }
    }

    fn set_option(&mut self, opt: &str) -> bool {
        let (name, val) = match opt.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (opt, None),
        };
        let (name, on) = match name.strip_prefix("no") {
            Some(n)
                if matches!(
                    n,
                    "nu" | "number"
                        | "rnu"
                        | "relativenumber"
                        | "wrap"
                        | "et"
                        | "expandtab"
                        | "hls"
                        | "hlsearch"
                        | "ap"
                        | "autopairs"
                        | "spell"
                ) =>
            {
                (n, false)
            }
            _ => (name, true),
        };
        match name {
            "nu" | "number" => self.opts.number = on,
            "rnu" | "relativenumber" => self.opts.relative_number = on,
            "wrap" => self.opts.wrap = on,
            "et" | "expandtab" => self.opts.expandtab = on,
            "hls" | "hlsearch" => self.hlsearch = on,
            "ap" | "autopairs" => self.opts.autopairs = on,
            "spell" => {
                self.opts.spell = on;
                self.spell_menu = None;
            }
            "sw" | "shiftwidth" | "ts" | "tabstop" | "sts" | "softtabstop" => {
                match val.and_then(|v| v.parse::<usize>().ok()) {
                    Some(v) if v > 0 && v <= 16 => self.opts.shiftwidth = v,
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }

    fn substitute(&mut self, buf: &mut Buffer, a: usize, b: usize, arg: &str) {
        let mut it = arg.chars();
        let Some(delim) = it.next() else {
            self.set_message("E35: No previous regular expression", true);
            return;
        };
        if delim.is_alphanumeric() || delim == '\\' || delim == '"' || delim == ' ' {
            self.set_message(
                "E146: Regular expressions can't be delimited by letters",
                true,
            );
            return;
        }
        let parts = split_unescaped(it.as_str(), delim);
        let pat = if parts[0].is_empty() {
            self.search.clone().unwrap_or_default()
        } else {
            parts[0].clone()
        };
        if pat.is_empty() {
            self.set_message("E35: No previous regular expression", true);
            return;
        }
        let rep = parts.get(1).cloned().unwrap_or_default();
        let flags = parts.get(2).cloned().unwrap_or_default();
        let global = flags.contains('g');
        let ignore = flags.contains('i');
        let body = vim_to_regex(&pat);
        let src = if ignore { format!("(?i){body}") } else { body };
        let re = match Regex::new(&src) {
            Ok(r) => r,
            Err(_) => {
                self.set_message(format!("E486: Invalid pattern: {pat}"), true);
                return;
            }
        };
        self.search = Some(pat);
        let rep = vim_replacement(&rep);
        buf.checkpoint(self.cursor);
        let mut subs = 0;
        let mut lines_changed = 0;
        let mut last = None;
        let mut l = a;
        let mut end = b.min(buf.last_line());
        while l <= end {
            let s = buf.line_string(l);
            let n = if global {
                re.find_iter(&s).count()
            } else {
                re.find(&s).map_or(0, |_| 1)
            };
            if n > 0 {
                let new = if global {
                    re.replace_all(&s, rep.as_str())
                } else {
                    re.replacen(&s, 1, rep.as_str())
                };
                let new = new.into_owned();
                subs += n;
                lines_changed += 1;
                if new.contains('\n') {
                    let parts: Vec<String> = new.split('\n').map(String::from).collect();
                    let extra = parts.len() - 1;
                    buf.delete_lines(l, l);
                    buf.insert_lines(l, &parts);
                    last = Some(l + extra);
                    l += extra;
                    end += extra;
                } else {
                    buf.set_line(l, &new);
                    last = Some(l);
                }
            }
            l += 1;
        }
        match last {
            Some(l) => {
                self.cursor = Pos::new(l, buf.first_non_blank(l));
                if subs > 1 {
                    self.set_message(
                        format!(
                            "{subs} substitutions on {lines_changed} line{}",
                            if lines_changed == 1 { "" } else { "s" }
                        ),
                        false,
                    );
                }
            }
            None => self.set_message(
                format!(
                    "E486: Pattern not found: {}",
                    self.search.clone().unwrap_or_default()
                ),
                true,
            ),
        }
    }
}

fn buf_checkpoint_hint(_s: &mut InsertSession) {
    // Clicking in insert mode starts a new repeatable insert.
    _s.keys.clear();
    _s.count = 1;
}

fn toggle_case(c: char) -> char {
    if c.is_lowercase() {
        c.to_uppercase().next().unwrap_or(c)
    } else if c.is_uppercase() {
        c.to_lowercase().next().unwrap_or(c)
    } else {
        c
    }
}

fn lines_text(buf: &Buffer, a: usize, b: usize) -> String {
    let mut s = String::new();
    for l in a..=b.min(buf.last_line()) {
        s.push_str(&buf.line_string(l));
        s.push('\n');
    }
    s
}

fn reg_lines(r: &Register) -> Vec<String> {
    let t = r.text.strip_suffix('\n').unwrap_or(&r.text);
    t.split('\n').map(String::from).collect()
}

/// Shrink an inner range so delimiters on their own lines are excluded
/// (like Vim's `i{` on a block).
fn inner_range(buf: &Buffer, mut s: Pos, mut e: Pos) -> (Pos, Pos) {
    if s.col >= buf.line_len(s.line) && s.line < e.line {
        s = Pos::new(s.line + 1, 0);
    }
    if e.line > s.line
        && buf.line(e.line)[..e.col.min(buf.line_len(e.line))]
            .iter()
            .all(|c| c.is_whitespace())
    {
        e = Pos::new(e.line - 1, buf.line_len(e.line - 1));
    }
    if e < s { (s, s) } else { (s, e) }
}

/// Find the innermost `\begin{x}`...`\end{x}` around `p`. Returns
/// (begin start, begin end, end start, end end).
fn enclosing_env(buf: &Buffer, p: Pos) -> Option<(Pos, Pos, Pos, Pos)> {
    thread_local! {
        static RE: Regex = Regex::new(r"\\(begin|end)\s*\{([^}]*)\}").unwrap();
    }
    let mut stack: Vec<(String, Pos, Pos)> = Vec::new();
    let mut best: Option<(Pos, Pos, Pos, Pos)> = None;
    RE.with(|re| {
        for l in 0..buf.line_count() {
            let s = buf.line_string(l);
            // Ignore anything after an unescaped comment sign.
            let code_end = {
                let chars: Vec<char> = s.chars().collect();
                let mut end = s.len();
                for (i, c) in chars.iter().enumerate() {
                    if *c == '%' && !is_escaped(&chars, i) {
                        end = col_to_byte(&s, i);
                        break;
                    }
                }
                end
            };
            for cap in re.captures_iter(&s[..code_end]) {
                let m = cap.get(0).unwrap();
                let start = Pos::new(l, byte_to_col(&s, m.start()));
                let end = Pos::new(l, byte_to_col(&s, m.end()));
                let name = cap[2].to_string();
                if &cap[1] == "begin" {
                    stack.push((name, start, end));
                } else if let Some(idx) = stack.iter().rposition(|(n, _, _)| *n == name) {
                    let (_, bs, be) = stack[idx].clone();
                    stack.truncate(idx);
                    if bs <= p && p < end {
                        // innermost = the one with the latest begin
                        if best.is_none_or(|b| bs > b.0) {
                            best = Some((bs, be, start, end));
                        }
                    }
                }
            }
        }
    });
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    struct T {
        b: Buffer,
        v: Vim,
        clip: Option<String>,
    }

    impl T {
        fn new(text: &str) -> Self {
            let mut v = Vim::new();
            v.opts.unnamedplus = false;
            Self {
                b: Buffer::from_str(text),
                v,
                clip: None,
            }
        }
        fn keys(&mut self, s: &str) -> Vec<Effect> {
            let mut out = Vec::new();
            let mut chars = s.chars().peekable();
            while let Some(c) = chars.next() {
                let key = if c == '<' {
                    let mut name = String::new();
                    let mut closed = false;
                    for n in chars.by_ref() {
                        if n == '>' {
                            closed = true;
                            break;
                        }
                        name.push(n);
                    }
                    if !closed {
                        Key::Char('<')
                    } else {
                        match name.as_str() {
                            "Esc" => Key::Esc,
                            "CR" => Key::Enter,
                            "BS" => Key::Backspace,
                            "Tab" => Key::Tab,
                            "Del" => Key::Delete,
                            "lt" => Key::Char('<'),
                            n if n.starts_with("C-") => Key::Ctrl(n.chars().nth(2).unwrap()),
                            _ => panic!("unknown key {name}"),
                        }
                    }
                } else {
                    Key::Char(c)
                };
                let clip = self.clip.clone();
                let mut get = move || clip.clone();
                let eff = self.v.handle_key(&mut self.b, key, &mut get);
                for e in &eff {
                    if let Effect::Clipboard(t) = e {
                        self.clip = Some(t.clone());
                    }
                }
                out.extend(eff);
            }
            out
        }
        fn text(&self) -> String {
            self.b.to_string()
        }
        fn cur(&self) -> (usize, usize) {
            (self.v.cursor.line, self.v.cursor.col)
        }
    }

    #[test]
    fn basic_motions() {
        let mut t = T::new("hello world foo\nsecond line");
        t.keys("w");
        assert_eq!(t.cur(), (0, 6));
        t.keys("e");
        assert_eq!(t.cur(), (0, 10));
        t.keys("b");
        assert_eq!(t.cur(), (0, 6));
        t.keys("$");
        assert_eq!(t.cur(), (0, 14));
        t.keys("j");
        assert_eq!(t.cur(), (1, 10));
        t.keys("0");
        assert_eq!(t.cur(), (1, 0));
        t.keys("gg");
        assert_eq!(t.cur(), (0, 0));
        t.keys("G");
        assert_eq!(t.cur(), (1, 0));
        t.keys("k3l");
        assert_eq!(t.cur(), (0, 3));
    }

    #[test]
    fn word_motion_punct_and_lines() {
        let mut t = T::new("\\section{Intro}\n\nnext");
        t.keys("w");
        assert_eq!(t.cur(), (0, 1));
        t.keys("w");
        assert_eq!(t.cur(), (0, 8));
        t.keys("w");
        assert_eq!(t.cur(), (0, 9));
        t.keys("w");
        assert_eq!(t.cur(), (0, 14));
        t.keys("w");
        assert_eq!(t.cur(), (1, 0));
        t.keys("w");
        assert_eq!(t.cur(), (2, 0));
    }

    #[test]
    fn delete_word_and_line() {
        let mut t = T::new("one two three\nfour");
        t.keys("dw");
        assert_eq!(t.text(), "two three\nfour");
        t.keys("$dw");
        assert_eq!(t.text(), "two thre\nfour");
        t.keys("dd");
        assert_eq!(t.text(), "four");
        t.keys("u");
        assert_eq!(t.text(), "two thre\nfour");
        t.keys("u");
        assert_eq!(t.text(), "two three\nfour");
        t.keys("<C-r>");
        assert_eq!(t.text(), "two thre\nfour");
    }

    #[test]
    fn dw_at_last_word_of_line() {
        let mut t = T::new("foo bar\nbaz");
        t.keys("wdw");
        assert_eq!(t.text(), "foo \nbaz");
    }

    #[test]
    fn change_word_and_dot() {
        let mut t = T::new("foo foo foo");
        t.keys("cwbar<Esc>");
        assert_eq!(t.text(), "bar foo foo");
        assert_eq!(t.cur(), (0, 2));
        t.keys("w.");
        assert_eq!(t.text(), "bar bar foo");
        t.keys("w.");
        assert_eq!(t.text(), "bar bar bar");
    }

    #[test]
    fn counts() {
        let mut t = T::new("a b c d e f");
        t.keys("2dw");
        assert_eq!(t.text(), "c d e f");
        t.keys("d2w");
        assert_eq!(t.text(), "e f");
        let mut t = T::new("1\n2\n3\n4\n5");
        t.keys("3dd");
        assert_eq!(t.text(), "4\n5");
        t.keys("p");
        assert_eq!(t.text(), "4\n1\n2\n3\n5");
    }

    #[test]
    fn yank_put() {
        let mut t = T::new("line1\nline2");
        t.keys("yyjp");
        assert_eq!(t.text(), "line1\nline2\nline1");
        assert_eq!(t.cur(), (2, 0));
        t.keys("ggyiwGP");
        assert_eq!(t.text(), "line1\nline2\nline1line1");
        let mut t = T::new("abc");
        t.keys("xp");
        assert_eq!(t.text(), "bac");
    }

    #[test]
    fn insert_variants() {
        let mut t = T::new("  hello");
        t.keys("Ia<Esc>");
        assert_eq!(t.text(), "  ahello");
        t.keys("Az<Esc>");
        assert_eq!(t.text(), "  ahelloz");
        t.keys("onew<Esc>");
        assert_eq!(t.text(), "  ahelloz\n  new");
        t.keys("Otop<Esc>");
        assert_eq!(t.text(), "  ahelloz\n  top\n  new");
        let mut t = T::new("");
        t.keys("3ihi<Esc>");
        assert_eq!(t.text(), "hihihi");
        t.keys("u");
        assert_eq!(t.text(), "");
    }

    #[test]
    fn insert_enter_autoindent_and_backspace() {
        let mut t = T::new("    item");
        t.keys("A<CR>next<Esc>");
        assert_eq!(t.text(), "    item\n    next");
        t.keys("I<BS><BS><Esc>");
        assert_eq!(t.text(), "    item\n  next");
        t.keys("0i<BS><Esc>");
        assert_eq!(t.text(), "    item  next");
    }

    #[test]
    fn text_objects() {
        let mut t = T::new("\\textbf{bold text} after");
        t.keys("foci{X<Esc>");
        assert_eq!(t.text(), "\\textbf{X} after");
        let mut t = T::new("say \"hello there\" ok");
        t.keys("fhdi\"");
        assert_eq!(t.text(), "say \"\" ok");
        let mut t = T::new("a $x^2 + y$ b");
        t.keys("fxca$z<Esc>");
        assert_eq!(t.text(), "a z b");
        let mut t = T::new("one two three");
        t.keys("wdaw");
        assert_eq!(t.text(), "one three");
    }

    #[test]
    fn env_text_object() {
        let mut t = T::new("\\begin{itemize}\n  \\item a\n  \\item b\n\\end{itemize}\nrest");
        t.keys("jdie");
        assert_eq!(t.text(), "\\begin{itemize}\n\n\\end{itemize}\nrest");
        let mut t = T::new("x\n\\begin{eq}\n  y\n\\end{eq}\nz");
        t.keys("jjdae");
        assert_eq!(t.text(), "x\n\nz");
    }

    #[test]
    fn nested_braces_text_object() {
        let mut t = T::new("\\frac{a}{\\sqrt{b}}");
        t.keys("fbdi{");
        assert_eq!(t.text(), "\\frac{a}{\\sqrt{}}");
        t.keys("u0f{l;l");
        // cursor on '\' of \sqrt inside second group
        t.keys("da{");
        assert_eq!(t.text(), "\\frac{a}");
    }

    #[test]
    fn visual_mode() {
        let mut t = T::new("hello world");
        t.keys("vey");
        assert_eq!(t.cur(), (0, 0));
        t.keys("$p");
        assert_eq!(t.text(), "hello worldhello");
        let mut t = T::new("a\nb\nc");
        t.keys("Vjd");
        assert_eq!(t.text(), "c");
        let mut t = T::new("abc def");
        t.keys("vlU");
        assert_eq!(t.text(), "ABc def");
        let mut t = T::new("abc def");
        t.keys("wviwcxyz<Esc>");
        assert_eq!(t.text(), "abc xyz");
    }

    #[test]
    fn indent() {
        let mut t = T::new("a\nb");
        t.keys(">>");
        assert_eq!(t.text(), "  a\nb");
        t.keys(">j");
        assert_eq!(t.text(), "    a\n  b");
        t.keys("<lt><lt>");
        assert_eq!(t.text(), "  a\n  b");
    }

    #[test]
    fn find_and_repeat() {
        let mut t = T::new("a,b,c,d");
        t.keys("f,");
        assert_eq!(t.cur(), (0, 1));
        t.keys(";");
        assert_eq!(t.cur(), (0, 3));
        t.keys(",");
        assert_eq!(t.cur(), (0, 1));
        t.keys("dt,");
        assert_eq!(t.text(), "a,c,d");
        t.keys("0dt,");
        assert_eq!(t.text(), ",c,d");
        t.keys("ct,X<Esc>");
        assert_eq!(t.text(), "X,d");
    }

    #[test]
    fn search() {
        let mut t = T::new("alpha\nbeta\nalpha beta");
        t.keys("/beta<CR>");
        assert_eq!(t.cur(), (1, 0));
        t.keys("n");
        assert_eq!(t.cur(), (2, 6));
        t.keys("n");
        assert_eq!(t.cur(), (1, 0));
        t.keys("N");
        assert_eq!(t.cur(), (2, 6));
        t.keys("gg*");
        assert_eq!(t.cur(), (2, 0));
    }

    #[test]
    fn substitute() {
        let mut t = T::new("foo bar foo\nfoo");
        t.keys(":s/foo/baz/<CR>");
        assert_eq!(t.text(), "baz bar foo\nfoo");
        t.keys(":%s/foo/qux/g<CR>");
        assert_eq!(t.text(), "baz bar qux\nqux");
        t.keys(":%s/\\(b\\)a/\\1o/g<CR>");
        assert_eq!(t.text(), "boz bor qux\nqux");
        t.keys(":%s/q(u)?x/[&]/<CR>");
        assert_eq!(t.text(), "boz bor qux\nqux");
        t.keys(":%s/qux/[&]/<CR>");
        assert_eq!(t.text(), "boz bor [qux]\n[qux]");
    }

    #[test]
    fn ex_commands() {
        let mut t = T::new("a\nb\nc\nd");
        assert_eq!(t.keys(":w<CR>"), vec![Effect::Save]);
        assert_eq!(t.keys(":wq<CR>"), vec![Effect::SaveQuit]);
        assert_eq!(t.keys(":q!<CR>"), vec![Effect::Quit { force: true }]);
        t.keys(":3<CR>");
        assert_eq!(t.cur(), (2, 0));
        t.keys(":2,3d<CR>");
        assert_eq!(t.text(), "a\nd");
        assert_eq!(
            t.keys(":e chapters/one.tex<CR>"),
            vec![Effect::OpenFile("chapters/one.tex".into())]
        );
        t.keys(":set nornu<CR>");
        assert!(!t.v.opts.relative_number);
        t.keys(":bogus<CR>");
        assert!(t.v.message().unwrap().1);
        assert_eq!(
            t.keys(":layout pdf<CR>"),
            vec![Effect::Layout("pdf".into())]
        );
        assert_eq!(t.keys(":layout<CR>"), vec![Effect::Layout(String::new())]);
    }

    #[test]
    fn join_lines() {
        let mut t = T::new("one\n   two\nthree");
        t.keys("J");
        assert_eq!(t.text(), "one two\nthree");
        assert_eq!(t.cur(), (0, 3));
        t.keys("u3J");
        assert_eq!(t.text(), "one two three");
    }

    #[test]
    fn replace_and_toggle() {
        let mut t = T::new("abcd");
        t.keys("2rx");
        assert_eq!(t.text(), "xxcd");
        t.keys("l~");
        assert_eq!(t.text(), "xxCd");
        t.keys("0gUiw");
        assert_eq!(t.text(), "XXCD");
        let mut t = T::new("abc");
        t.keys("Rxy<Esc>");
        assert_eq!(t.text(), "xyc");
    }

    #[test]
    fn match_pair_and_paragraph() {
        let mut t = T::new("f(a, (b))\n\npara");
        t.keys("%");
        assert_eq!(t.cur(), (0, 8));
        t.keys("%");
        assert_eq!(t.cur(), (0, 1));
        t.keys("}");
        assert_eq!(t.cur(), (1, 0));
        t.keys("}");
        assert_eq!(t.cur(), (2, 3));
    }

    #[test]
    fn d_dollar_and_c_dollar() {
        let mut t = T::new("hello world");
        t.keys("wD");
        assert_eq!(t.text(), "hello ");
        t.keys("0C<Esc>");
        assert_eq!(t.text(), "");
        let mut t = T::new("");
        t.keys("x");
        assert_eq!(t.text(), "");
        t.keys("D");
        assert_eq!(t.text(), "");
    }

    #[test]
    fn clipboard_register() {
        let mut t = T::new("abc\ndef");
        t.v.opts.unnamedplus = true;
        let eff = t.keys("yy");
        assert_eq!(eff, vec![Effect::Clipboard("abc\n".into())]);
        t.clip = Some("XY".into());
        t.keys("jp");
        assert_eq!(t.text(), "abc\ndXYef");
        t.clip = Some("line\n".into());
        t.keys("P");
        assert_eq!(t.text(), "abc\nline\ndXYef");
    }

    #[test]
    fn cc_keeps_indent() {
        let mut t = T::new("  foo\nbar");
        t.keys("ccx<Esc>");
        assert_eq!(t.text(), "  x\nbar");
    }

    #[test]
    fn marks_and_visual_reselect() {
        let mut t = T::new("one\ntwo\nthree");
        t.keys("jmaG'a");
        assert_eq!(t.cur(), (1, 0));
        t.keys("vl<Esc>gvd");
        assert_eq!(t.text(), "one\no\nthree");
    }

    #[test]
    fn ge_and_unicode() {
        let mut t = T::new("añb café");
        t.keys("w");
        assert_eq!(t.cur(), (0, 4));
        t.keys("ge");
        assert_eq!(t.cur(), (0, 2));
        t.keys("$x");
        assert_eq!(t.text(), "añb caf");
    }

    #[test]
    fn display_motion_gj() {
        let mut t = T::new("aaaa bbbb cccc\nx");
        t.v.set_viewport(0, 10, 5);
        t.keys("gj");
        assert_eq!(t.cur(), (0, 5));
        t.keys("gj");
        assert_eq!(t.cur(), (0, 10));
        t.keys("gj");
        assert_eq!(t.cur(), (1, 0));
        t.keys("gk");
        assert_eq!(t.cur(), (0, 10));
    }

    #[test]
    fn vim_regex_translation() {
        assert_eq!(vim_to_regex("\\(a\\|b\\)+"), "(a|b)\\+");
        assert_eq!(vim_to_regex("\\<word\\>"), "\\bword\\b");
        assert_eq!(vim_to_regex("f(x)"), "f\\(x\\)");
        assert_eq!(vim_replacement("[&] \\1 $"), "[${0}] ${1} $$");
    }

    /// A Vim on a TeX file with the system's en_US dictionary, or None when
    /// it is not installed.
    fn spelled(text: &str) -> Option<(T, tempfile::TempDir)> {
        let dir = tempfile::tempdir().unwrap();
        let sp = crate::spell::Spell::load("en_US", &dir.path().join("words.txt")).ok()?;
        let mut t = T::new(text);
        t.v.spell = Some(std::rc::Rc::new(sp));
        t.v.spell_file = true;
        Some((t, dir))
    }

    #[test]
    fn spell_jumps_wrap_and_skip_tex() {
        let Some((mut t, _d)) =
            spelled("\\section{Intro} teh cat\n\\label{sec:qwzx} fine $wrold$\nall good recieve")
        else {
            return;
        };
        assert_eq!(t.v.misspelled_on(&t.b, 1), vec![]);
        t.keys("]s");
        assert_eq!(t.cur(), (0, 16));
        t.keys("]s");
        assert_eq!(t.cur(), (2, 9));
        t.keys("]s");
        assert_eq!(t.cur(), (0, 16));
        assert!(t.v.message().unwrap().0.contains("BOTTOM"));
        t.keys("[s");
        assert_eq!(t.cur(), (2, 9));
        t.keys("gg2]s");
        assert_eq!(t.cur(), (2, 9));
        t.keys(":set nospell<CR>]s");
        assert_eq!(t.cur(), (2, 9));
        assert!(t.v.message().unwrap().1);
        t.keys(":set spell<CR>");
        t.v.spell_file = false;
        t.keys("gg]s");
        assert_eq!(t.cur(), (0, 0));
    }

    #[test]
    fn spell_suggestions_replace_and_undo() {
        let Some((mut t, _d)) = spelled("I will recieve it") else {
            return;
        };
        t.keys("w");
        t.keys("w");
        t.keys("ll");
        t.keys("z=");
        let m = t.v.spell_menu().expect("menu").clone();
        assert_eq!((m.word.as_str(), m.start, m.end), ("recieve", 7, 14));
        assert!(m.misspelled);
        let i = m.items.iter().position(|w| w == "receive").unwrap();
        assert_eq!(t.cur(), (0, 7));
        for _ in 0..i {
            t.keys("j");
        }
        t.keys("<CR>");
        assert_eq!(t.text(), "I will receive it");
        assert!(t.v.spell_menu().is_none());
        t.keys("u");
        assert_eq!(t.text(), "I will recieve it");
        // Digits pick a row; Esc closes; other keys close and still work.
        t.keys("z=1");
        assert_ne!(t.text(), "I will recieve it");
        t.keys("u");
        t.keys("z=<Esc>");
        assert!(t.v.spell_menu().is_none());
        assert_eq!(t.text(), "I will recieve it");
        t.keys("z=x");
        assert!(t.v.spell_menu().is_none());
        assert_eq!(t.text(), "I will ecieve it");
        // On a correct word z= says so; on math there is no word.
        let Some((mut t, _d)) = spelled("fine $x$") else {
            return;
        };
        t.keys("z=");
        assert!(t.v.spell_menu().is_none_or(|m| !m.misspelled));
        t.keys("<Esc>$z=");
        assert!(t.v.spell_menu().is_none());
        assert!(t.v.message().unwrap().1);
    }

    #[test]
    fn spell_menu_rejects_a_stale_word() {
        let Some((mut t, _d)) = spelled("teh end") else {
            return;
        };
        t.keys("z=");
        assert!(t.v.spell_menu().is_some());
        t.b.insert(Pos::new(0, 0), "x");
        t.v.spell_menu_accept(&mut t.b, 0);
        assert_eq!(t.text(), "xteh end");
        assert!(t.v.message().unwrap().1);
    }

    #[test]
    fn zg_adds_to_the_personal_dictionary() {
        let Some((mut t, d)) = spelled("Omatexian rocks") else {
            return;
        };
        assert_eq!(t.v.misspelled_on(&t.b, 0).len(), 1);
        t.keys("zg");
        assert!(t.v.misspelled_on(&t.b, 0).is_empty());
        assert_eq!(
            std::fs::read_to_string(d.path().join("words.txt")).unwrap(),
            "Omatexian\n"
        );
        // The last row of the menu does the same.
        let Some((mut t, d)) = spelled("Blorptastic day") else {
            return;
        };
        t.keys("z=");
        let rows = t.v.spell_menu().unwrap().rows();
        t.v.spell_menu_accept(&mut t.b, rows - 1);
        assert!(t.v.misspelled_on(&t.b, 0).is_empty());
        assert!(
            std::fs::read_to_string(d.path().join("words.txt"))
                .unwrap()
                .contains("Blorptastic")
        );
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    fn feed(v: &mut Vim, b: &mut Buffer, s: &str) {
        let mut none = || None;
        for c in s.chars() {
            v.handle_key(b, Key::Char(c), &mut none);
        }
    }

    #[test]
    fn count_g_then_change_inner_brace() {
        let src = "a\nb\nc\nd\ne\nf\ng\nh\n\\title{Report Title}\nj\n\\maketitle\n";
        let mut b = Buffer::from_str(src);
        let mut v = Vim::new();
        v.opts.unnamedplus = false;
        v.cursor = Pos { line: 10, col: 1 };
        feed(&mut v, &mut b, "9G");
        assert_eq!(v.cursor.line, 8);
        feed(&mut v, &mut b, "ci{My Thesis");
        v.handle_key(&mut b, Key::Esc, &mut || None);
        assert_eq!(b.line_string(8), "\\title{My Thesis}");
        assert_eq!(b.line_string(10), "\\maketitle");
    }
}

#[cfg(test)]
mod regression_tests2 {
    use super::*;
    #[test]
    fn open_line_below_has_no_stray_indent() {
        let mut b = Buffer::from_str("\\maketitle\n\nx\n");
        let mut v = Vim::new();
        v.opts.unnamedplus = false;
        v.cursor = Pos { line: 0, col: 9 };
        for c in "o\\undefinedcmd here".chars() {
            v.handle_key(&mut b, Key::Char(c), &mut || None);
        }
        v.handle_key(&mut b, Key::Esc, &mut || None);
        assert_eq!(b.line_string(1), "\\undefinedcmd here");
    }
}

#[cfg(test)]
mod regression_tests3 {
    use super::*;
    #[test]
    fn search_after_substitute_highlights_pattern() {
        let mut b = Buffer::from_str(
            "\\author{Your Name}\n\\include{chapters/introduction}\n\\include{chapters/background}\n",
        );
        let mut v = Vim::new();
        v.opts.unnamedplus = false;
        let k = |v: &mut Vim, b: &mut Buffer, s: &str| {
            for c in s.chars() {
                v.handle_key(b, Key::Char(c), &mut || None);
            }
        };
        k(&mut v, &mut b, ":%s/Your Name/Ada Lovelace/g");
        v.handle_key(&mut b, Key::Enter, &mut || None);
        k(&mut v, &mut b, "/include");
        v.handle_key(&mut b, Key::Enter, &mut || None);
        let re = v.highlight_regex().unwrap();
        eprintln!("search={:?} re={}", v.search, re.as_str());
        let line = b.line_string(2);
        let m: Vec<_> = re.find_iter(&line).map(|m| (m.start(), m.end())).collect();
        assert_eq!(m, vec![(1, 8)]);
    }
}

#[cfg(test)]
mod format_tests {
    use super::*;

    fn run(text: &str, keys: &str) -> (Vim, Buffer) {
        let mut b = Buffer::from_str(text);
        let mut v = Vim::new();
        v.opts.unnamedplus = false;
        for c in keys.chars() {
            let key = match c {
                '\n' => Key::Enter,
                '\x1b' => Key::Esc,
                c => Key::Char(c),
            };
            v.handle_key(&mut b, key, &mut || None);
        }
        (v, b)
    }

    const SRC: &str = "\\begin{itemize}\n\\item a\n      \\item b\n\n\n\\end{itemize}";

    #[test]
    fn double_equals_reindents_one_line() {
        let (_, b) = run(SRC, "jj==");
        assert_eq!(
            b.to_string(),
            "\\begin{itemize}\n\\item a\n  \\item b\n\n\n\\end{itemize}"
        );
    }

    #[test]
    fn equals_motion_and_visual_keep_line_count() {
        let (v, b) = run(SRC, "gg=G");
        assert_eq!(
            b.to_string(),
            "\\begin{itemize}\n  \\item a\n  \\item b\n\n\n\\end{itemize}"
        );
        assert_eq!(v.cursor, Pos::new(0, 0));
        let (v, b) = run(SRC, "jVj=");
        assert_eq!(
            b.to_string(),
            "\\begin{itemize}\n  \\item a\n  \\item b\n\n\n\\end{itemize}"
        );
        assert_eq!(v.mode, Mode::Normal);
    }

    #[test]
    fn format_command_formats_and_undoes_in_one_step() {
        let (mut v, mut b) = run(SRC, "jjfb:Format\n");
        assert_eq!(
            b.to_string(),
            "\\begin{itemize}\n  \\item a\n  \\item b\n\n\\end{itemize}"
        );
        // The cursor stays on the "b".
        assert_eq!(b.char_at(v.cursor), Some('b'));
        v.handle_key(&mut b, Key::Char('u'), &mut || None);
        assert_eq!(b.to_string(), SRC);
        let (v, _) = run("x\n", ":fmt\n");
        assert_eq!(
            v.message.as_ref().map(|m| m.0.as_str()),
            Some("Already formatted")
        );
    }
}

#[cfg(test)]
mod completion_tests {
    use super::*;

    /// Run keys (`\t` Tab, `\n` Enter, `\x1b` Esc, `\x08` Backspace,
    /// `\x0e` Ctrl-n) on a buffer; returns the text with `|` at the cursor.
    fn run_with(v: &mut Vim, text: &str, keys: &str) -> String {
        let mut b = Buffer::from_str(text);
        for c in keys.chars() {
            let key = match c {
                '\t' => Key::Tab,
                '\n' => Key::Enter,
                '\x1b' => Key::Esc,
                '\x08' => Key::Backspace,
                '\x0e' => Key::Ctrl('n'),
                '\x0f' => Key::BackTab,
                c => Key::Char(c),
            };
            v.handle_key(&mut b, key, &mut || None);
        }
        let mut lines: Vec<String> = (0..b.line_count()).map(|i| b.line_string(i)).collect();
        let cur = v.cursor;
        let mut l: Vec<char> = lines[cur.line].chars().collect();
        l.insert(cur.col.min(l.len()), '|');
        lines[cur.line] = l.into_iter().collect();
        lines.join("\n")
    }

    fn vim() -> Vim {
        let mut v = Vim::new();
        v.opts.unnamedplus = false;
        v
    }

    fn run(text: &str, keys: &str) -> String {
        run_with(&mut vim(), text, keys)
    }

    #[test]
    fn brackets_close_and_step_over() {
        assert_eq!(run("", "i\\frac{a}{b}"), "\\frac{a}{b}|");
        assert_eq!(run("", "i(\x08"), "|");
        assert_eq!(run("", "i\\[\n"), "\\[\n  |\n\\]");
        assert_eq!(run("", "i\\item{\n"), "\\item{\n  |\n}");
        // Undo removes the whole insert, pairs included.
        assert_eq!(run("", "ia(b\x1bu"), "|");
        // Can be turned off.
        let mut v = vim();
        v.opts.autopairs = false;
        assert_eq!(run_with(&mut v, "", "i("), "(|");
    }

    #[test]
    fn tab_completes_a_single_command_and_its_argument() {
        // `\textbf` has one match, itself, which takes an argument.
        assert_eq!(run("", "i\\textbf\t"), "\\textbf{|}");
        assert_eq!(run("", "i\\textbf\tbold}."), "\\textbf{bold}.|");
        // `\textb` also matches `\textbackslash`: a menu, Enter takes the first.
        assert_eq!(run("", "i\\textb\t\n"), "\\textbf{|}");
    }

    #[test]
    fn tab_indents_when_there_is_nothing_to_complete() {
        assert_eq!(run("", "i\t"), "  |");
        assert_eq!(run("", "ia \t"), "a   |");
        // A word with no other match also indents.
        assert_eq!(run("", "iqq\t"), "qq  |");
        let mut v = vim();
        v.opts.complete = false;
        assert_eq!(run_with(&mut v, "", "i\\textb\t"), "\\textb  |");
    }

    #[test]
    fn menu_cycles_and_accepts() {
        // `\sec` matches \section, \section*, \sectionmark... Tab opens the
        // menu, Tab again moves to the second item, Enter accepts.
        let mut v = vim();
        let mut b = Buffer::from_str("");
        for k in "i\\sec".chars() {
            v.handle_key(&mut b, Key::Char(k), &mut || None);
        }
        v.handle_key(&mut b, Key::Tab, &mut || None);
        let items: Vec<String> = v
            .completion()
            .unwrap()
            .items
            .iter()
            .map(|i| i.text.clone())
            .collect();
        assert_eq!(&items[..2], ["\\section", "\\section*"]);
        v.handle_key(&mut b, Key::Tab, &mut || None);
        v.handle_key(&mut b, Key::Enter, &mut || None);
        assert_eq!(b.to_string(), "\\section*");
        assert!(v.completion().is_none());
        assert_eq!(v.mode(), Mode::Insert);
    }

    #[test]
    fn typing_filters_and_escape_leaves_insert() {
        let mut v = vim();
        let mut b = Buffer::from_str("");
        for k in "i\\s".chars() {
            v.handle_key(&mut b, Key::Char(k), &mut || None);
        }
        v.handle_key(&mut b, Key::Tab, &mut || None);
        let n = v.completion().unwrap().items.len();
        for k in "ubs".chars() {
            v.handle_key(&mut b, Key::Char(k), &mut || None);
        }
        let m = v.completion().unwrap();
        assert!(m.items.len() < n);
        assert_eq!(m.items[0].text, "\\subsection");
        // A character that ends the command closes the menu.
        v.handle_key(&mut b, Key::Char(' '), &mut || None);
        assert!(v.completion().is_none());
        // Esc with the menu open closes it and leaves insert mode.
        for k in "\\alp".chars() {
            v.handle_key(&mut b, Key::Char(k), &mut || None);
        }
        v.handle_key(&mut b, Key::Ctrl('n'), &mut || None);
        assert!(v.completion().is_some() || b.to_string().ends_with("\\alpha"));
        v.handle_key(&mut b, Key::Esc, &mut || None);
        assert!(v.completion().is_none());
        assert_eq!(v.mode(), Mode::Normal);
    }

    #[test]
    fn begin_completion_adds_the_end() {
        let r = run("", "i\\begin{itemiz\t");
        assert_eq!(r, "\\begin{itemize}\n  \\item |\n\\end{itemize}");
        let r = run("  ", "A\\begin{tabula\t\n");
        assert_eq!(r, "  \\begin{tabular}{|}\n    \n  \\end{tabular}");
        // An \end already waiting below is not doubled.
        let r = run("\n\\end{center}", "ggi\\begin{cente\t");
        assert_eq!(r, "\\begin{center}|\n\\end{center}");
        // \end{ offers the open environment.
        let r = run("\\begin{figure}\nx", "Go\\end{\t\n");
        assert_eq!(r, "\\begin{figure}\nx\n\\end{figure}|");
    }

    #[test]
    fn labels_citations_and_words() {
        let mut v = vim();
        let mut ix = ProjectIndex::default();
        ix.add_bib("@book{knuth84,\n title={TeX}\n}");
        v.index = std::rc::Rc::new(ix);
        assert_eq!(run_with(&mut v, "", "i\\cite{kn\t"), "\\cite{knuth84|}");
        assert_eq!(
            run("\\label{fig:plot}\n", "Gi\\ref{fi\t"),
            "\\label{fig:plot}\n\\ref{fig:plot|}"
        );
        assert_eq!(
            run("Integration\n", "GiInte\t"),
            "Integration\nIntegration|"
        );
    }

    #[test]
    fn dot_repeats_the_completed_text() {
        let r = run("\n", "i\\textbf\tx\x1bj.");
        assert_eq!(r, "\\textbf{x}\n\\textbf{|x}");
    }

    #[test]
    fn shift_tab_dedents() {
        assert_eq!(run("    x", "A\x0f"), "  x|");
    }
}
