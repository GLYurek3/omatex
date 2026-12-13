//! English spell checking with the system's Hunspell dictionaries (the
//! `hunspell-en_us` package), through the pure-Rust `spellbook` engine.
//!
//! Only prose is checked: [`words`] walks a line of TeX and returns the
//! words outside commands, math, comments, verbatim text and arguments that
//! are not prose (labels, citations, file names, package options...).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

/// Folders searched for `<code>.aff` / `<code>.dic`.
fn dict_dirs() -> Vec<PathBuf> {
    let mut v = vec![
        crate::config::home().join(".local/share/hunspell"),
        PathBuf::from("/usr/share/hunspell"),
        PathBuf::from("/usr/share/myspell/dicts"),
        PathBuf::from("/usr/share/myspell"),
    ];
    if let Some(extra) = std::env::var_os("OMATEX_DICT_DIR") {
        v.insert(0, PathBuf::from(extra));
    }
    v
}

/// A readable name for a dictionary code such as `en_US-large`.
pub fn label(code: &str) -> String {
    let (base, large) = match code.strip_suffix("-large") {
        Some(b) => (b, true),
        None => (code, false),
    };
    let region = match base {
        "en_US" => "US",
        "en_GB" => "UK",
        "en_CA" => "Canada",
        "en_AU" => "Australia",
        "en_NZ" => "New Zealand",
        "en_ZA" => "South Africa",
        "en_IE" => "Ireland",
        "en_IN" => "India",
        other => other.strip_prefix("en_").unwrap_or(other),
    };
    if large {
        format!("English ({region}, large word list)")
    } else {
        format!("English ({region})")
    }
}

/// Installed English dictionaries: (code, .dic path), sorted, US first.
pub fn dictionaries() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for dir in dict_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "dic") {
                continue;
            }
            let Some(code) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !code.starts_with("en_") || !p.with_extension("aff").is_file() {
                continue;
            }
            if !out.iter().any(|(c, _)| c == code) {
                out.push((code.to_string(), p));
            }
        }
    }
    out.sort_by_key(|(c, _)| (!c.starts_with("en_US"), c.clone()));
    out
}

/// The personal dictionary: one word per line.
pub fn user_dict_path() -> PathBuf {
    crate::config::data_dir().join("dictionary.txt")
}

pub struct Spell {
    pub code: String,
    dict: RefCell<spellbook::Dictionary>,
    user_path: PathBuf,
    cache: RefCell<HashMap<String, bool>>,
}

impl std::fmt::Debug for Spell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Spell({})", self.code)
    }
}

impl Spell {
    /// Load dictionary `code` (e.g. `en_US`) and the personal word list.
    pub fn load(code: &str, user_path: &Path) -> Result<Spell, String> {
        let dic = dictionaries()
            .into_iter()
            .find(|(c, _)| c == code)
            .map(|(_, p)| p)
            .ok_or_else(|| {
                format!(
                    "No {} dictionary is installed (install the hunspell-en_us package)",
                    label(code)
                )
            })?;
        let read = |p: &Path| {
            std::fs::read(p)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .map_err(|e| format!("Cannot read {}: {e}", p.display()))
        };
        let aff = read(&dic.with_extension("aff"))?;
        let dic_text = read(&dic)?;
        let mut dict = spellbook::Dictionary::new(&aff, &dic_text)
            .map_err(|e| format!("Cannot load the {} dictionary: {e}", label(code)))?;
        if let Ok(words) = std::fs::read_to_string(user_path) {
            for w in words.lines().map(str::trim).filter(|w| !w.is_empty()) {
                let _ = dict.add(w);
            }
        }
        Ok(Spell {
            code: code.to_string(),
            dict: RefCell::new(dict),
            user_path: user_path.to_path_buf(),
            cache: RefCell::new(HashMap::new()),
        })
    }

    /// Load in a background thread (a dictionary takes a moment to parse).
    pub fn load_async(code: &str) -> Receiver<Result<Spell, String>> {
        let (tx, rx) = channel();
        let code = code.to_string();
        let user = user_dict_path();
        std::thread::spawn(move || {
            let _ = tx.send(Spell::load(&code, &user));
        });
        rx
    }

    /// Whether `word` (as returned by [`words`]) is spelled correctly.
    pub fn is_correct(&self, word: &str) -> bool {
        if let Some(ok) = self.cache.borrow().get(word) {
            return *ok;
        }
        let ok = self.check_uncached(word);
        self.cache.borrow_mut().insert(word.to_string(), ok);
        ok
    }

    fn check_uncached(&self, word: &str) -> bool {
        let chars: Vec<char> = word.chars().collect();
        if chars.len() < 2 || chars.iter().any(|c| c.is_numeric()) {
            return true;
        }
        // Acronyms (PDF, NASA) and names with inner capitals (LaTeX, iPhone)
        // are left alone.
        let letters: Vec<char> = chars
            .iter()
            .copied()
            .filter(|c| c.is_alphabetic())
            .collect();
        if letters.iter().all(|c| c.is_uppercase()) {
            return true;
        }
        if letters.iter().skip(1).any(|c| c.is_uppercase()) {
            return true;
        }
        let w = word.replace('’', "'");
        let dict = self.dict.borrow();
        if dict.check(&w) {
            return true;
        }
        // Possessive or plural of a known word or name ("Smith's").
        if let Some(stem) = w.strip_suffix("'s") {
            return dict.check(stem);
        }
        false
    }

    /// Up to `max` suggestions for a misspelled word.
    pub fn suggest(&self, word: &str, max: usize) -> Vec<String> {
        let w = word.replace('’', "'");
        let mut out = Vec::new();
        self.dict.borrow().suggest(&w, &mut out);
        let mut seen = std::collections::HashSet::new();
        out.retain(|s| seen.insert(s.clone()) && s != &w);
        out.truncate(max);
        out
    }

    /// Accept `word` from now on and save it to the personal dictionary.
    pub fn add_word(&self, word: &str) -> Result<(), String> {
        let w = word.replace('’', "'");
        let w = w.trim();
        if w.is_empty() || w.contains(char::is_whitespace) {
            return Err("Only single words can be added".into());
        }
        if let Some(dir) = self.user_path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut text = std::fs::read_to_string(&self.user_path).unwrap_or_default();
        if !text.lines().any(|l| l.trim() == w) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(w);
            text.push('\n');
            crate::util::write_atomic(&self.user_path, text.as_bytes())
                .map_err(|e| format!("Cannot save the dictionary: {e}"))?;
        }
        let _ = self.dict.borrow_mut().add(w);
        self.cache.borrow_mut().clear();
        Ok(())
    }
}

// ------------------------------------------------------------- shared loader

enum Loaded {
    Nothing,
    Loading(String, Receiver<Result<Spell, String>>),
    Ready(std::rc::Rc<Spell>),
    Failed(String, String),
}

thread_local! {
    static LOADED: RefCell<Loaded> = const { RefCell::new(Loaded::Nothing) };
}

/// What [`shared`] has to offer right now.
pub enum Status {
    Loading,
    Ready(std::rc::Rc<Spell>),
    Failed(String),
}

/// The dictionary `code`, loaded once in the background and shared by every
/// open project. Call it each frame; it switches when `code` changes.
pub fn shared(code: &str) -> Status {
    LOADED.with(|l| {
        let mut l = l.borrow_mut();
        let same = match &*l {
            Loaded::Nothing => false,
            Loaded::Loading(c, _) | Loaded::Failed(c, _) => c == code,
            Loaded::Ready(s) => s.code == code,
        };
        if !same {
            *l = Loaded::Loading(code.to_string(), Spell::load_async(code));
        }
        if let Loaded::Loading(c, rx) = &*l {
            match rx.try_recv() {
                Ok(Ok(s)) => *l = Loaded::Ready(std::rc::Rc::new(s)),
                Ok(Err(e)) => *l = Loaded::Failed(c.clone(), e),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    *l = Loaded::Failed(c.clone(), "The dictionary failed to load".into())
                }
            }
        }
        match &*l {
            Loaded::Ready(s) => Status::Ready(s.clone()),
            Loaded::Failed(_, e) => Status::Failed(e.clone()),
            _ => Status::Loading,
        }
    })
}

// ------------------------------------------------------------------ TeX words

/// What carries over from one line to the next.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanState {
    /// Inside `\[ ... \]` or `$$ ... $$`.
    display: bool,
    /// Inside an environment that is not prose; ends at `\end{name}`.
    skip_env: Option<String>,
    /// Inside a skipped `{...}` argument that continues on the next line.
    skip_depth: u32,
}

/// Environments whose contents are not prose.
const SKIP_ENVS: &[&str] = &[
    "equation",
    "align",
    "alignat",
    "flalign",
    "gather",
    "multline",
    "eqnarray",
    "math",
    "displaymath",
    "split",
    "verbatim",
    "Verbatim",
    "BVerbatim",
    "lstlisting",
    "minted",
    "comment",
    "tikzpicture",
    "pgfpicture",
    "tikzcd",
    "axis",
    "filecontents",
    "thebibliography",
    "CD",
    "dmath",
    "subequations_math",
    "algorithmic",
    "code",
];

/// Commands whose braced arguments are not prose, with how many braced
/// arguments to skip (`u8::MAX`: all that follow). Optional `[...]`
/// arguments are always skipped.
pub(crate) const SKIP_ARGS: &[(&str, u8)] = &[
    ("label", 1),
    ("ref", 1),
    ("eqref", 1),
    ("cref", 1),
    ("Cref", 1),
    ("crefrange", 2),
    ("autoref", 1),
    ("pageref", 1),
    ("nameref", 1),
    ("vref", 1),
    ("hyperref", 0),
    ("cite", 1),
    ("citep", 1),
    ("citet", 1),
    ("citealp", 1),
    ("citealt", 1),
    ("citeauthor", 1),
    ("citeyear", 1),
    ("parencite", 1),
    ("textcite", 1),
    ("autocite", 1),
    ("footcite", 1),
    ("nocite", 1),
    ("fullcite", 1),
    ("Textcite", 1),
    ("Parencite", 1),
    ("Autocite", 1),
    ("usepackage", 1),
    ("RequirePackage", 1),
    ("documentclass", 1),
    ("input", 1),
    ("include", 1),
    ("includeonly", 1),
    ("includegraphics", 1),
    ("includepdf", 1),
    ("includesvg", 1),
    ("bibliography", 1),
    ("bibliographystyle", 1),
    ("addbibresource", 1),
    ("url", 1),
    ("href", 1),
    ("path", 1),
    ("newcommand", u8::MAX),
    ("renewcommand", u8::MAX),
    ("providecommand", u8::MAX),
    ("newenvironment", u8::MAX),
    ("renewenvironment", u8::MAX),
    ("DeclareMathOperator", 2),
    ("NewDocumentCommand", u8::MAX),
    ("RenewDocumentCommand", u8::MAX),
    ("def", u8::MAX),
    ("let", u8::MAX),
    ("definecolor", u8::MAX),
    ("color", 1),
    ("textcolor", 1),
    ("colorbox", 1),
    ("fcolorbox", 2),
    ("pagecolor", 1),
    ("setlength", 2),
    ("addtolength", 2),
    ("setcounter", 2),
    ("addtocounter", 2),
    ("newcounter", 1),
    ("stepcounter", 1),
    ("refstepcounter", 1),
    ("numberwithin", 2),
    ("hspace", 1),
    ("vspace", 1),
    ("pagestyle", 1),
    ("thispagestyle", 1),
    ("pagenumbering", 1),
    ("graphicspath", 1),
    ("usetikzlibrary", 1),
    ("tikzset", 1),
    ("pgfplotsset", 1),
    ("usepgfplotslibrary", 1),
    ("lstset", 1),
    ("lstinputlisting", 1),
    ("inputminted", 2),
    ("mintinline", 2),
    ("geometry", 1),
    ("newgeometry", 1),
    ("hypersetup", 1),
    ("setmainfont", 1),
    ("setsansfont", 1),
    ("setmonofont", 1),
    ("setmathfont", 1),
    ("fontspec", 1),
    ("newfontfamily", 2),
    ("bibitem", 1),
    ("value", 1),
    ("arabic", 1),
    ("roman", 1),
    ("Roman", 1),
    ("alph", 1),
    ("Alph", 1),
    ("fontsize", 2),
    ("linespread", 1),
    ("setstretch", 1),
    ("columnwidth", 0),
    ("multicolumn", 2),
    ("multirow", 2),
    ("rule", 2),
    ("raisebox", 1),
    ("resizebox", 2),
    ("scalebox", 1),
    ("rotatebox", 1),
    ("makebox", 1),
    ("framebox", 1),
    ("parbox", 1),
    ("SI", 2),
    ("si", 1),
    ("num", 1),
    ("qty", 2),
    ("unit", 1),
    ("ang", 1),
    ("pgfmathsetmacro", u8::MAX),
    ("node", 0),
    ("draw", 0),
    ("verbatiminput", 1),
    ("newtheorem", 1),
    ("theoremstyle", 1),
    ("captionsetup", 1),
    ("setbeamertemplate", u8::MAX),
    ("usetheme", 1),
    ("usecolortheme", 1),
    ("usefonttheme", 1),
    ("setbeamercolor", u8::MAX),
    ("setbeamerfont", u8::MAX),
    ("titleformat", 1),
    ("glsadd", 1),
    ("gls", 1),
    ("Gls", 1),
    ("glspl", 1),
    ("acrshort", 1),
    ("acrlong", 1),
    ("acrfull", 1),
    ("ac", 1),
    ("acp", 1),
    ("newacronym", 1),
    ("selectlanguage", 1),
    ("foreignlanguage", 1),
    ("index", 1),
    ("hyphenation", 1),
];

pub(crate) fn starts_with(line: &[char], i: usize, s: &str) -> bool {
    let mut j = i;
    for c in s.chars() {
        if line.get(j) != Some(&c) {
            return false;
        }
        j += 1;
    }
    true
}

pub(crate) fn find(line: &[char], from: usize, s: &str) -> Option<usize> {
    (from..line.len()).find(|&i| starts_with(line, i, s))
}

/// Skip a `{...}` or `[...]` group starting at `i` (which holds the opener).
/// Returns the index after the group, or `Err(depth)` if the line ends
/// inside it.
pub(crate) fn skip_group(line: &[char], i: usize) -> Result<usize, u32> {
    let (open, close) = if line[i] == '[' {
        ('[', ']')
    } else {
        ('{', '}')
    };
    let mut depth = 0u32;
    let mut j = i;
    while j < line.len() {
        let c = line[j];
        if c == '\\' {
            j += 2;
            continue;
        }
        if c == '%' && open == '{' {
            break;
        }
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Ok(j + 1);
            }
        }
        j += 1;
    }
    // Only a brace group can sensibly continue on the next line.
    Err(if open == '{' { depth } else { 0 })
}

/// Skip argument groups after a command: optional `[...]` always, and up to
/// `braces` `{...}` groups. Returns the new index; sets `skip_depth` when a
/// skipped group continues past the line.
fn skip_args(line: &[char], mut i: usize, mut braces: u8, st: &mut ScanState) -> usize {
    while i < line.len() {
        // `\section*{` and friends: the star belongs to the command.
        match line[i] {
            '[' => match skip_group(line, i) {
                Ok(j) => i = j,
                Err(_) => return line.len(),
            },
            '{' if braces > 0 => match skip_group(line, i) {
                Ok(j) => {
                    i = j;
                    braces = braces.saturating_sub(1);
                }
                Err(d) => {
                    st.skip_depth = d;
                    return line.len();
                }
            },
            _ => break,
        }
    }
    i
}

/// The words to check on one line: `(start, end)` char ranges. `st` is the
/// state at the start of the line and becomes the state at its end.
pub fn words(line: &[char], st: &mut ScanState) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let n = line.len();
    let mut i = 0;
    let mut inline = false;
    while i < n {
        if let Some(env) = st.skip_env.clone() {
            match find(line, i, &format!("\\end{{{env}}}")) {
                Some(j) => {
                    st.skip_env = None;
                    i = j + env.chars().count() + 6;
                    continue;
                }
                None => return out,
            }
        }
        if st.skip_depth > 0 {
            while i < n && st.skip_depth > 0 {
                match line[i] {
                    '\\' => i += 1,
                    '{' => st.skip_depth += 1,
                    '}' => st.skip_depth -= 1,
                    '%' => return out,
                    _ => {}
                }
                i += 1;
            }
            continue;
        }
        if st.display || inline {
            // Look for the end of the math.
            let ends: &[&str] = if st.display {
                &["\\]", "$$"]
            } else {
                &["\\)", "$"]
            };
            let mut j = i;
            let mut found = None;
            while j < n {
                if line[j] == '%' {
                    break;
                }
                if line[j] == '\\' && !ends.iter().any(|e| starts_with(line, j, e)) {
                    j += 2;
                    continue;
                }
                if let Some(e) = ends.iter().find(|e| starts_with(line, j, e)) {
                    found = Some(j + e.len());
                    break;
                }
                j += 1;
            }
            match found {
                Some(k) => {
                    st.display = false;
                    inline = false;
                    i = k;
                    continue;
                }
                None => return out,
            }
        }
        let c = line[i];
        match c {
            '%' => return out,
            '\\' => {
                if i + 1 >= n {
                    return out;
                }
                let d = line[i + 1];
                if !d.is_ascii_alphabetic() {
                    match d {
                        '[' => st.display = true,
                        '(' => inline = true,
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
                match name.as_str() {
                    "begin" => {
                        if j < n && line[j] == '{' {
                            let close = (j..n).find(|&k| line[k] == '}');
                            let Some(close) = close else { return out };
                            let env: String = line[j + 1..close].iter().collect();
                            let base = env.trim_end_matches('*');
                            i = close + 1;
                            if SKIP_ENVS.contains(&base) {
                                st.skip_env = Some(env);
                            } else {
                                // \begin{tabular}{lll}, \begin{figure}[h]...
                                i = skip_args(line, i, u8::MAX, st);
                            }
                            continue;
                        }
                        i = j;
                    }
                    "end" => {
                        i = skip_args(line, j, 1, st);
                    }
                    "verb" | "lstinline" => {
                        if j < n {
                            let delim = if line[j] == '{' { '}' } else { line[j] };
                            i = (j + 1..n).find(|&k| line[k] == delim).map_or(n, |k| k + 1);
                        } else {
                            i = j;
                        }
                    }
                    _ => {
                        let braces = SKIP_ARGS
                            .iter()
                            .find(|(c, _)| *c == name)
                            .map_or(0, |(_, b)| *b);
                        i = skip_args(line, j, braces, st);
                    }
                }
                continue;
            }
            '$' => {
                if i + 1 < n && line[i + 1] == '$' {
                    st.display = true;
                    i += 2;
                } else {
                    inline = true;
                    i += 1;
                }
                continue;
            }
            _ => {}
        }
        if c.is_alphanumeric() {
            // The whitespace-delimited chunk: URLs and e-mail addresses are
            // skipped whole.
            let edge = |c: char| c.is_whitespace() || "{}()".contains(c);
            let cs = (0..i).rev().find(|&k| edge(line[k])).map_or(0, |k| k + 1);
            let ce = (i..n).find(|&k| edge(line[k])).unwrap_or(n);
            let chunk: String = line[cs..ce].iter().collect();
            if chunk.contains("://") || chunk.contains("www.") || chunk.contains('@') {
                i = ce;
                continue;
            }
            let mut j = i;
            while j < n {
                let ch = line[j];
                if ch.is_alphanumeric() {
                    j += 1;
                } else if (ch == '\'' || ch == '’') && j + 1 < n && line[j + 1].is_alphabetic() {
                    j += 1;
                } else {
                    break;
                }
            }
            let has_digit = line[i..j].iter().any(|c| c.is_numeric());
            // `word_x` and `file.tex`-like tokens are not prose.
            let glued = j < n
                && (line[j] == '_'
                    || (line[j] == '.' && line.get(j + 1).is_some_and(|c| c.is_alphabetic())))
                || (i > 0 && line[i - 1] == '_')
                || (i > 1 && line[i - 1] == '.' && line[i - 2].is_alphabetic());
            // Old-style accents split a word: caf\'e, \"{u}ber, na\"ive.
            let accent = |k: usize| {
                line.get(k) == Some(&'\\')
                    && line.get(k + 1).is_some_and(|c| "'`^\"~=.".contains(*c))
            };
            let accented = accent(j)
                || (i >= 2 && accent(i - 2))
                || (i >= 3 && line[i - 1] == '{' && accent(i - 3))
                || (i >= 5 && line[i - 1] == '}' && accent(i - 5));
            if !has_digit && !glued && !accented {
                out.push((i, j));
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

/// The scan state at the start of every line.
pub fn line_states(buf: &crate::editor::buffer::Buffer) -> Vec<ScanState> {
    let mut v = Vec::with_capacity(buf.line_count());
    let mut st = ScanState::default();
    for l in 0..buf.line_count() {
        v.push(st.clone());
        words(buf.line(l), &mut st);
    }
    v
}

/// Line scan states cached for one buffer version.
#[derive(Default)]
pub struct StateCache {
    version: Option<u64>,
    states: Vec<ScanState>,
}

impl StateCache {
    pub fn get(&mut self, buf: &crate::editor::buffer::Buffer) -> &[ScanState] {
        if self.version != Some(buf.version()) {
            self.states = line_states(buf);
            self.version = Some(buf.version());
        }
        &self.states
    }
}

/// Misspelled words on `line`: `(start, end, word)`.
pub fn misspelled(spell: &Spell, line: &[char], state: &ScanState) -> Vec<(usize, usize, String)> {
    let mut st = state.clone();
    words(line, &mut st)
        .into_iter()
        .filter_map(|(a, b)| {
            let w: String = line[a..b].iter().collect();
            (!spell.is_correct(&w)).then_some((a, b, w))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(s: &str) -> Vec<String> {
        let chars: Vec<char> = s.chars().collect();
        let mut st = ScanState::default();
        words(&chars, &mut st)
            .into_iter()
            .map(|(a, b)| chars[a..b].iter().collect())
            .collect()
    }

    fn lines(text: &str) -> Vec<String> {
        let mut st = ScanState::default();
        let mut out = Vec::new();
        for l in text.lines() {
            let chars: Vec<char> = l.chars().collect();
            for (a, b) in words(&chars, &mut st) {
                out.push(chars[a..b].iter().collect());
            }
        }
        out
    }

    #[test]
    fn prose_only() {
        assert_eq!(
            ws("Hello wrold, it's fine."),
            ["Hello", "wrold", "it's", "fine"]
        );
        assert_eq!(
            ws("\\section{Introdcution} text % a comment"),
            ["Introdcution", "text"]
        );
        assert_eq!(
            ws("See \\ref{fig:plot} and \\cite[p.~4]{knuth84}."),
            ["See", "and"]
        );
        assert_eq!(ws("\\textbf{bold} \\emph{word}"), ["bold", "word"]);
        assert_eq!(
            ws("Math $x + \\alpha y$ here \\(z\\) too"),
            ["Math", "here", "too"]
        );
        assert_eq!(ws("\\usepackage[utf8]{inputenc}"), Vec::<String>::new());
        assert_eq!(
            ws("\\includegraphics[width=3cm]{figs/dot} Caption"),
            ["Caption"]
        );
        assert_eq!(
            ws("\\href{https://x.org/abc}{the site} www.example.com"),
            ["the", "site"]
        );
        assert_eq!(ws("mail me@example.com now"), ["mail", "now"]);
        assert_eq!(ws("\\verb|nonword| \\lstinline{xyzzy} ok"), ["ok"]);
        assert_eq!(
            ws("well-known co-author"),
            ["well", "known", "co", "author"]
        );
        assert_eq!(ws("file main.tex and var_name, 3D, mp4"), ["file", "and"]);
        assert_eq!(ws("\\begin{tabular}{lll} a & b \\\\"), ["a", "b"]);
        assert_eq!(
            ws("\\begin{figure}[htbp] \\centering"),
            Vec::<String>::new()
        );
        assert_eq!(
            ws("\\newcommand{\\R}{\\mathbb{R}} \\hspace{2em}"),
            Vec::<String>::new()
        );
        assert_eq!(ws("``quoted'' text"), ["quoted", "text"]);
        assert_eq!(ws("50\\% of \\LaTeX{} users"), ["of", "users"]);
        assert_eq!(ws("caf\\'e \\\"{u}ber na\\\"ive ok"), ["ok"]);
    }

    #[test]
    fn multi_line_regions() {
        let text = "Before\n\\begin{equation}\n  E = mc^2 \\text{energy}\n\\end{equation} after\n\\[\n x \\]\nlater $$ y\n z $$ end\n\\begin{verbatim}\nqwfp\n\\end{verbatim}\n\\newcommand{\\foo}{%\n  bar baz}\ndone";
        assert_eq!(lines(text), ["Before", "after", "later", "end", "done"]);
    }

    fn spell() -> Option<Spell> {
        let dir = tempfile::tempdir().unwrap();
        let s = Spell::load("en_US", &dir.path().join("dict.txt")).ok()?;
        std::mem::forget(dir);
        Some(s)
    }

    #[test]
    fn checks_and_suggests_with_the_system_dictionary() {
        let Some(s) = spell() else {
            eprintln!("no en_US dictionary installed; skipping");
            return;
        };
        for w in [
            "hello", "Hello", "it's", "don’t", "running", "Smith's", "NASA", "LaTeX", "x",
        ] {
            assert!(s.is_correct(w), "{w}");
        }
        for w in ["wrold", "teh", "recieve", "Introdcution"] {
            assert!(!s.is_correct(w), "{w}");
        }
        assert!(s.suggest("recieve", 8).iter().any(|x| x == "receive"));
        assert!(s.suggest("wrold", 8).iter().any(|x| x == "world"));
    }

    #[test]
    fn personal_words_are_saved_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/dictionary.txt");
        let Ok(s) = Spell::load("en_US", &path) else {
            return;
        };
        assert!(!s.is_correct("Omatexian"));
        s.add_word("Omatexian").unwrap();
        s.add_word("Omatexian").unwrap();
        assert!(s.is_correct("Omatexian"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Omatexian\n");
        let again = Spell::load("en_US", &path).unwrap();
        assert!(again.is_correct("Omatexian"));
        assert!(s.add_word("two words").is_err());
    }

    #[test]
    fn labels() {
        assert_eq!(label("en_US"), "English (US)");
        assert_eq!(label("en_US-large"), "English (US, large word list)");
        assert_eq!(label("en_GB"), "English (UK)");
    }
}
