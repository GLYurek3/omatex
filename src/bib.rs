//! BibTeX entries: reading and writing `.bib` text, importing RIS, and
//! what the reference manager shows of an entry (authors, year, a cleaned
//! title, a one-line citation) and searches in it.

use std::collections::HashMap;

/// A field's value as written in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// `{...}` or `"..."`: the text between the delimiters.
    Text(String),
    /// Anything else, kept verbatim: a number (`1984`), a macro (`jan`) or
    /// a concatenation (`"A" # b`).
    Raw(String),
}

impl Value {
    pub fn as_str(&self) -> &str {
        match self {
            Value::Text(s) | Value::Raw(s) => s,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Lower case: `article`, `book`, `inproceedings`...
    pub kind: String,
    pub key: String,
    /// Field names in lower case, in the order they were written.
    pub fields: Vec<(String, Value)>,
}

/// An entry and the line (0-based) its `@` is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    pub line: usize,
    pub entry: Entry,
}

/// The entries of a `.bib` text, and what could not be read.
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub entries: Vec<Located>,
    pub errors: Vec<String>,
}

/// The entry types offered for a new entry.
pub const KINDS: &[&str] = &[
    "article",
    "book",
    "inproceedings",
    "incollection",
    "inbook",
    "phdthesis",
    "mastersthesis",
    "techreport",
    "misc",
    "online",
    "unpublished",
    "manual",
    "proceedings",
    "booklet",
];

// ---------------------------------------------------------------- reading

struct Reader<'a> {
    s: &'a [char],
    i: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.i += 1;
        }
    }
    /// Past a `{...}` group starting at the cursor; returns its inside.
    fn braced(&mut self) -> Option<String> {
        debug_assert_eq!(self.peek(), Some('{'));
        let start = self.i + 1;
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            self.i += 1;
            match c {
                '\\' => self.i += 1,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(self.s[start..self.i - 1].iter().collect());
                    }
                }
                _ => {}
            }
        }
        None
    }
    /// Past a `"..."` string (quotes inside braces do not end it).
    fn quoted(&mut self) -> Option<String> {
        let start = self.i + 1;
        self.i += 1;
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            self.i += 1;
            match c {
                '\\' => self.i += 1,
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                '"' if depth == 0 => return Some(self.s[start..self.i - 1].iter().collect()),
                _ => {}
            }
        }
        None
    }
    fn word(&mut self) -> String {
        let start = self.i;
        while self.peek().is_some_and(|c| {
            !c.is_whitespace() && !matches!(c, '=' | ',' | '#' | '{' | '}' | '(' | ')' | '"')
        }) {
            self.i += 1;
        }
        self.s[start..self.i].iter().collect()
    }
    /// A field value: parts joined by `#`. Stops before `,` or the closer.
    fn value(&mut self) -> Option<Value> {
        let start = self.i;
        let mut parts = 0;
        let mut only: Option<String>;
        loop {
            self.skip_ws();
            let part = match self.peek()? {
                '{' => Some(self.braced()?),
                '"' => Some(self.quoted()?),
                _ => {
                    let w = self.word();
                    if w.is_empty() {
                        return None;
                    }
                    None
                }
            };
            parts += 1;
            only = part;
            self.skip_ws();
            if self.peek() == Some('#') {
                self.i += 1;
                continue;
            }
            break;
        }
        if parts == 1
            && let Some(text) = only
        {
            return Some(Value::Text(text));
        }
        let raw: String = self.s[start..self.i].iter().collect();
        Some(Value::Raw(raw.trim().to_string()))
    }
    /// Skip to just past the `closer` that matches the entry's opening.
    fn skip_entry(&mut self, closer: char) {
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            self.i += 1;
            match c {
                '{' => depth += 1,
                '}' if depth > 0 => depth -= 1,
                c if c == closer && depth == 0 => return,
                _ => {}
            }
        }
    }
}

/// Read every entry of a `.bib` text. `@string` macros are not expanded;
/// `@comment`, `@preamble` and text between entries are skipped.
pub fn parse(text: &str) -> Parsed {
    let s: Vec<char> = text.chars().collect();
    let mut r = Reader { s: &s, i: 0 };
    let mut out = Parsed::default();
    let mut line = 0usize;
    let mut counted = 0usize;
    let mut line_at = |i: usize, line: &mut usize| {
        *line += s[counted..i].iter().filter(|c| **c == '\n').count();
        counted = i;
        *line
    };
    while r.i < s.len() {
        if s[r.i] != '@' {
            r.i += 1;
            continue;
        }
        let at = r.i;
        let at_line = line_at(at, &mut line);
        r.i += 1;
        r.skip_ws();
        let kind = r.word().to_ascii_lowercase();
        r.skip_ws();
        let closer = match r.peek() {
            Some('{') => '}',
            Some('(') => ')',
            _ => continue,
        };
        if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        r.i += 1;
        // Like BibTeX, `@comment` is only a word: what follows is read on.
        if kind == "comment" {
            continue;
        }
        if matches!(kind.as_str(), "preamble" | "string") {
            r.skip_entry(closer);
            continue;
        }
        r.skip_ws();
        let key_start = r.i;
        while r
            .peek()
            .is_some_and(|c| !c.is_whitespace() && c != ',' && c != closer)
        {
            r.i += 1;
        }
        let key: String = s[key_start..r.i].iter().collect();
        r.skip_ws();
        if key.is_empty() || key.contains('=') {
            out.errors
                .push(format!("Line {}: an @{kind} entry has no key", at_line + 1));
            r.skip_entry(closer);
            continue;
        }
        let mut entry = Entry {
            kind,
            key,
            fields: Vec::new(),
        };
        let mut closed = false;
        let mut bad = false;
        loop {
            r.skip_ws();
            match r.peek() {
                None => break,
                Some(',') => {
                    r.i += 1;
                    continue;
                }
                Some(c) if c == closer => {
                    r.i += 1;
                    closed = true;
                    break;
                }
                _ => {}
            }
            let name = r.word().to_ascii_lowercase();
            r.skip_ws();
            if name.is_empty() || r.peek() != Some('=') {
                bad = true;
                break;
            }
            r.i += 1;
            match r.value() {
                Some(v) => {
                    if let Some(f) = entry.fields.iter_mut().find(|f| f.0 == name) {
                        f.1 = v;
                    } else {
                        entry.fields.push((name, v));
                    }
                }
                None => {
                    bad = true;
                    break;
                }
            }
        }
        if bad {
            out.errors.push(format!(
                "Line {}: entry {} could not be read",
                at_line + 1,
                entry.key
            ));
            // Resume at the next line that starts an entry.
            r.i = at + 1;
            while r.i < s.len() && !(s[r.i] == '@' && (r.i == 0 || s[r.i - 1] == '\n')) {
                r.i += 1;
            }
            continue;
        }
        if !closed {
            out.errors.push(format!(
                "Line {}: entry {} is not closed",
                at_line + 1,
                entry.key
            ));
        }
        out.entries.push(Located {
            line: at_line,
            entry,
        });
    }
    out
}

// ---------------------------------------------------------------- writing

impl Entry {
    pub fn new(kind: &str, key: &str) -> Self {
        Entry {
            kind: kind.to_ascii_lowercase(),
            key: key.to_string(),
            fields: Vec::new(),
        }
    }

    /// The field's text, as written (not cleaned).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|f| f.0 == name)
            .map(|f| f.1.as_str().trim())
            .filter(|v| !v.is_empty())
    }

    /// Set a field to text, keeping its place; an empty value removes it.
    pub fn set(&mut self, name: &str, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            self.remove(name);
            return;
        }
        let v = Value::Text(value.to_string());
        match self.fields.iter_mut().find(|f| f.0 == name) {
            Some(f) => f.1 = v,
            None => self.fields.push((name.to_string(), v)),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.fields.retain(|f| f.0 != name);
    }

    /// Put the fields in the usual order (author, title, where, when...),
    /// keeping any others after them in their order.
    pub fn tidy(&mut self) {
        const ORDER: &[&str] = &[
            "author",
            "editor",
            "title",
            "subtitle",
            "journal",
            "journaltitle",
            "booktitle",
            "series",
            "edition",
            "chapter",
            "school",
            "institution",
            "organization",
            "publisher",
            "address",
            "location",
            "howpublished",
            "type",
            "year",
            "month",
            "date",
            "volume",
            "number",
            "issue",
            "pages",
            "pagetotal",
            "eprint",
            "archiveprefix",
            "eprinttype",
            "primaryclass",
            "doi",
            "isbn",
            "issn",
            "url",
            "urldate",
            "note",
            "keywords",
            "abstract",
        ];
        let rank = |n: &str| ORDER.iter().position(|o| *o == n).unwrap_or(ORDER.len());
        // A stable sort keeps unknown fields in their order.
        self.fields.sort_by_key(|f| rank(&f.0));
    }

    /// The entry as BibTeX, one field per line with the `=` lined up.
    pub fn to_bibtex(&self) -> String {
        let w = self
            .fields
            .iter()
            .map(|f| f.0.chars().count())
            .max()
            .unwrap_or(0)
            .min(13);
        let mut s = format!("@{}{{{},\n", self.kind, self.key);
        for (name, v) in &self.fields {
            let value = match v {
                Value::Text(t) => format!("{{{t}}}"),
                Value::Raw(r) => r.clone(),
            };
            s.push_str(&format!("  {name:<w$} = {value},\n"));
        }
        s.push('}');
        s
    }
}

/// Several entries as a `.bib` text, separated by blank lines.
pub fn write_all<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> String {
    let mut s = String::new();
    for e in entries {
        if !s.is_empty() {
            s.push_str("\n\n");
        }
        s.push_str(&e.to_bibtex());
    }
    if !s.is_empty() {
        s.push('\n');
    }
    s
}

// ---------------------------------------------------------------- display

/// Split at ` and ` outside braces (BibTeX's name separator).
fn split_names(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '{' => depth += 1,
            '}' => depth -= 1,
            c if depth == 0 && c.is_whitespace() => {
                let rest = &chars[i + 1..chars.len().min(i + 5)];
                if rest.len() == 4
                    && rest[..3]
                        .iter()
                        .zip("and".chars())
                        .all(|(a, b)| a.to_ascii_lowercase() == b)
                    && rest[3].is_whitespace()
                {
                    out.push(chars[start..i].iter().collect::<String>());
                    i += 4;
                    start = i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.push(chars[start.min(chars.len())..].iter().collect());
    out.into_iter()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

/// Split at commas outside braces.
fn split_commas(s: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        out.last_mut().unwrap().push(c);
    }
    out.into_iter().map(|p| p.trim().to_string()).collect()
}

/// Words outside braces (a braced group is one word).
fn split_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            c if c.is_whitespace() && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A person's name: (given names, family name), both cleaned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub given: String,
    pub family: String,
}

impl Name {
    pub fn full(&self) -> String {
        if self.given.is_empty() {
            self.family.clone()
        } else {
            format!("{} {}", self.given, self.family)
        }
    }
}

fn parse_name(raw: &str) -> Name {
    let parts = split_commas(raw);
    if parts.len() >= 2 {
        // "von Last, First" or "von Last, Jr, First".
        let given = parts.last().cloned().unwrap_or_default();
        return Name {
            given: clean(&given),
            family: clean(&parts[0]),
        };
    }
    let words = split_words(raw);
    if words.len() <= 1 {
        return Name {
            given: String::new(),
            family: clean(raw),
        };
    }
    // "First von Last": the von part starts at the first lower-case word.
    let last = words.len() - 1;
    let von = words[..last]
        .iter()
        .position(|w| w.chars().next().is_some_and(char::is_lowercase))
        .unwrap_or(last);
    Name {
        given: clean(&words[..von].join(" ")),
        family: clean(&words[von..].join(" ")),
    }
}

impl Entry {
    /// The authors, or the editors when there are no authors.
    pub fn names(&self) -> Vec<Name> {
        let raw = self.get("author").or_else(|| self.get("editor"));
        raw.map(|r| {
            split_names(r)
                .iter()
                .filter(|n| n.as_str() != "others")
                .map(|n| parse_name(n))
                .collect()
        })
        .unwrap_or_default()
    }

    /// "Knuth", "Knuth & Lamport" or "Knuth et al.".
    pub fn authors_short(&self) -> String {
        let n = self.names();
        match n.len() {
            0 => String::new(),
            1 => n[0].family.clone(),
            2 => format!("{} & {}", n[0].family, n[1].family),
            _ => format!("{} et al.", n[0].family),
        }
    }

    /// Every author's full name, comma separated.
    pub fn authors_long(&self) -> String {
        let n: Vec<String> = self.names().iter().map(Name::full).collect();
        match n.len() {
            0 => String::new(),
            1 => n[0].clone(),
            _ => format!("{} and {}", n[..n.len() - 1].join(", "), n[n.len() - 1]),
        }
    }

    pub fn year(&self) -> String {
        let y = self.get("year").or_else(|| self.get("date")).unwrap_or("");
        let digits: String = y.chars().filter(|c| c.is_ascii_digit()).take(4).collect();
        if digits.len() == 4 { digits } else { clean(y) }
    }

    pub fn title(&self) -> String {
        clean(self.get("title").unwrap_or(""))
    }

    /// Where it appeared: the journal, the book, the publisher...
    pub fn venue(&self) -> String {
        [
            "journal",
            "journaltitle",
            "booktitle",
            "school",
            "institution",
            "publisher",
            "organization",
            "howpublished",
            "eprinttype",
        ]
        .iter()
        .find_map(|f| self.get(f))
        .map(clean)
        .or_else(|| {
            let arxiv = self
                .get("archiveprefix")
                .is_some_and(|p| p.eq_ignore_ascii_case("arxiv"));
            arxiv.then(|| self.get("eprint").map(|id| format!("arXiv:{id}")))?
        })
        .unwrap_or_default()
    }

    pub fn doi(&self) -> Option<String> {
        self.get("doi").map(|d| {
            let d = d.trim();
            d.strip_prefix("https://doi.org/")
                .or_else(|| d.strip_prefix("http://dx.doi.org/"))
                .or_else(|| d.strip_prefix("https://dx.doi.org/"))
                .unwrap_or(d)
                .to_string()
        })
    }

    /// A link to the work: its URL, its DOI or its arXiv page.
    pub fn link(&self) -> Option<String> {
        if let Some(d) = self.doi() {
            return Some(format!("https://doi.org/{d}"));
        }
        if let Some(u) = self.get("url") {
            return Some(u.to_string());
        }
        let arxiv = self
            .get("archiveprefix")
            .or_else(|| self.get("eprinttype"))
            .is_some_and(|p| p.eq_ignore_ascii_case("arxiv"));
        if arxiv && let Some(id) = self.get("eprint") {
            return Some(format!("https://arxiv.org/abs/{id}"));
        }
        None
    }

    /// A one-line reference: "Knuth, D. E. (1984). Literate programming.
    /// The Computer Journal, 27(2), 97–111."
    pub fn citation(&self) -> String {
        let mut s = String::new();
        let names = self.names();
        let authors = if names.len() > 3 {
            format!("{} et al.", names[0].full())
        } else {
            self.authors_long()
        };
        if !authors.is_empty() {
            s.push_str(&authors);
            if self.get("author").is_none() {
                s.push_str(" (ed.)");
            }
            s.push(' ');
        }
        let y = self.year();
        if !y.is_empty() {
            s.push_str(&format!("({y}). "));
        } else if !s.is_empty() {
            s = s.trim_end().to_string() + ". ";
        }
        let title = self.title();
        if !title.is_empty() {
            s.push_str(title.trim_end_matches('.'));
            s.push_str(". ");
        }
        let venue = self.venue();
        if !venue.is_empty() {
            s.push_str(&venue);
            if let Some(v) = self.get("volume") {
                s.push_str(&format!(", {}", clean(v)));
                if let Some(n) = self.get("number").or_else(|| self.get("issue")) {
                    s.push_str(&format!("({})", clean(n)));
                }
            }
            if let Some(p) = self.get("pages") {
                s.push_str(&format!(", {}", clean(p)));
            }
            s.push('.');
        }
        s.trim().to_string()
    }

    /// Lower-case, accent-free text to search in.
    pub fn haystack(&self) -> String {
        let mut h = format!("{} {} {}", self.key, self.kind, self.year());
        for n in self.names() {
            h.push(' ');
            h.push_str(&n.full());
        }
        for f in [
            "title",
            "subtitle",
            "journal",
            "journaltitle",
            "booktitle",
            "publisher",
            "school",
            "institution",
            "keywords",
            "doi",
            "eprint",
            "isbn",
            "note",
            "series",
        ] {
            if let Some(v) = self.get(f) {
                h.push(' ');
                h.push_str(&clean(v));
            }
        }
        fold(&h)
    }
}

/// Whether every word of `query` is in `haystack` (from [`Entry::haystack`]).
pub fn matches(haystack: &str, query: &str) -> bool {
    let q = fold(query);
    let mut any = false;
    for w in q.split(|c: char| c.is_whitespace() || c == ',') {
        if w.is_empty() {
            continue;
        }
        any = true;
        if !haystack.contains(w) {
            return false;
        }
    }
    any
}

// ---------------------------------------------------------------- TeX to text

/// Accented letters: accent command, base letter, result.
const ACCENTS: &[(char, &str)] = &[
    (
        '\'',
        "aá eé ií oó uú yý AÁ EÉ IÍ OÓ UÚ YÝ cć CĆ nń NŃ sś SŚ zź ZŹ lĺ LĹ rŕ RŔ gǵ",
    ),
    ('`', "aà eè iì oò uù AÀ EÈ IÌ OÒ UÙ"),
    ('^', "aâ eê iî oô uû AÂ EÊ IÎ OÔ UÛ cĉ gĝ hĥ jĵ sŝ wŵ yŷ"),
    ('"', "aä eë iï oö uü yÿ AÄ EË IÏ OÖ UÜ YŸ"),
    ('~', "aã nñ oõ AÃ NÑ OÕ iĩ uũ"),
    ('=', "aā eē iī oō uū AĀ EĒ IĪ OŌ UŪ"),
    ('.', "zż ZŻ eė EĖ gġ cċ CĊ Iİ"),
    ('u', "aă gğ uŭ AĂ GĞ UŬ"),
    ('v', "cč dď eě nň rř sš tť zž CČ DĎ EĚ NŇ RŘ SŠ TŤ ZŽ"),
    ('H', "oő uű OŐ UŰ"),
    ('c', "cç sş tţ CÇ SŞ TŢ"),
    ('k', "aą eę AĄ EĘ"),
    ('r', "aå uů AÅ UŮ"),
];

fn accent(cmd: char, base: char) -> Option<char> {
    let (_, table) = ACCENTS.iter().find(|(c, _)| *c == cmd)?;
    table.split(' ').find_map(|pair| {
        let mut it = pair.chars();
        (it.next()? == base).then(|| it.next()).flatten()
    })
}

fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "ss" => "ß",
        "o" => "ø",
        "O" => "Ø",
        "ae" => "æ",
        "AE" => "Æ",
        "oe" => "œ",
        "OE" => "Œ",
        "aa" => "å",
        "AA" => "Å",
        "l" => "ł",
        "L" => "Ł",
        "i" => "i",
        "j" => "j",
        "dh" => "ð",
        "th" => "þ",
        "textendash" => "–",
        "textemdash" => "—",
        "ldots" | "dots" | "textellipsis" => "…",
        "textquoteright" => "’",
        "textquoteleft" => "‘",
        "LaTeX" => "LaTeX",
        "TeX" => "TeX",
        "BibTeX" => "BibTeX",
        "LaTeXe" => "LaTeX2e",
        "textregistered" => "®",
        "texttrademark" => "™",
        "copyright" | "textcopyright" => "©",
        "S" => "§",
        "P" => "¶",
        "textdegree" => "°",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "lambda" => "λ",
        "mu" => "μ",
        "pi" => "π",
        "sigma" => "σ",
        "tau" => "τ",
        "phi" => "φ",
        "omega" => "ω",
        _ => return None,
    })
}

/// TeX markup to plain text: accents become letters, braces and
/// formatting commands go, `--` becomes a dash.
pub fn clean(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' => {
                i += 1;
                let Some(&n) = c.get(i) else { break };
                if n.is_ascii_alphabetic() {
                    let st = i;
                    while i < c.len() && c[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let name: String = c[st..i].iter().collect();
                    let one = name.chars().count() == 1;
                    let accent_cmd = one && "uvHckr".contains(name.as_str());
                    if accent_cmd {
                        // `\v{c}`, `\v c`, `\c{c}`
                        while i < c.len() && c[i] == ' ' {
                            i += 1;
                        }
                        let (base, skip) = accent_arg(&c, i);
                        if let Some(b) = base {
                            let cmd = name.chars().next().unwrap();
                            out.push(accent(cmd, b).unwrap_or(b));
                            i += skip;
                            continue;
                        }
                    }
                    if let Some(sym) = symbol(&name) {
                        out.push_str(sym);
                        // A control word eats the spaces after it.
                        while i < c.len() && c[i] == ' ' {
                            i += 1;
                        }
                        // `{\o}` and `\o{}`
                        if c.get(i) == Some(&'{') && c.get(i + 1) == Some(&'}') {
                            i += 2;
                        }
                    }
                    // Other commands (\emph, \textbf...) go; their argument stays.
                } else if "'`^\"~=.".contains(n) {
                    i += 1;
                    let (base, skip) = accent_arg(&c, i);
                    match base {
                        Some(b) => {
                            out.push(accent(n, b).unwrap_or(b));
                            i += skip;
                        }
                        None => out.push(n),
                    }
                } else {
                    // `\&`, `\%`, `\$`, `\_`, `\#`, `\{`; `\\` and `\,` are spaces.
                    match n {
                        '\\' | ',' | ';' | ' ' => out.push(' '),
                        '-' | '/' => {}
                        _ => out.push(n),
                    }
                    i += 1;
                }
            }
            '{' | '}' | '$' => i += 1,
            '~' => {
                out.push(' ');
                i += 1;
            }
            '-' if c.get(i + 1) == Some(&'-') => {
                if c.get(i + 2) == Some(&'-') {
                    out.push('—');
                    i += 3;
                } else {
                    out.push('–');
                    i += 2;
                }
            }
            '`' if c.get(i + 1) == Some(&'`') => {
                out.push('“');
                i += 2;
            }
            '\'' if c.get(i + 1) == Some(&'\'') => {
                out.push('”');
                i += 2;
            }
            ch if ch.is_whitespace() => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
                i += 1;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The letter an accent applies to at `i`: `e`, `{e}`, `{\i}`. Returns the
/// letter and how many chars it took.
fn accent_arg(c: &[char], i: usize) -> (Option<char>, usize) {
    match c.get(i) {
        Some('{') => {
            let j = i + 1;
            if c.get(j) == Some(&'\\') && matches!(c.get(j + 1), Some('i' | 'j')) {
                let b = c[j + 1];
                if c.get(j + 2) == Some(&'}') {
                    return (Some(b), 4);
                }
                return (None, 0);
            }
            match (c.get(j), c.get(j + 1)) {
                (Some(&b), Some('}')) if b.is_alphabetic() => (Some(b), 3),
                _ => (None, 0),
            }
        }
        Some('\\') if matches!(c.get(i + 1), Some('i' | 'j')) => (Some(c[i + 1]), 2),
        Some(&b) if b.is_alphabetic() => (Some(b), 1),
        _ => (None, 0),
    }
}

/// Lower case without accents, for searching: "Gödel" → "godel".
pub fn fold(s: &str) -> String {
    static BACK: std::sync::LazyLock<HashMap<char, char>> = std::sync::LazyLock::new(|| {
        let mut m = HashMap::new();
        for (_, table) in ACCENTS {
            for pair in table.split(' ') {
                let mut it = pair.chars();
                if let (Some(b), Some(a)) = (it.next(), it.next()) {
                    m.insert(a, b);
                }
            }
        }
        m
    });
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            'ß' => out.push_str("ss"),
            'æ' | 'Æ' => out.push_str("ae"),
            'œ' | 'Œ' => out.push_str("oe"),
            'ø' | 'Ø' => out.push('o'),
            'ł' | 'Ł' => out.push('l'),
            'ı' => out.push('i'),
            _ => {
                let base = BACK.get(&ch).copied().unwrap_or(ch);
                out.extend(base.to_lowercase());
            }
        }
    }
    out
}

// ---------------------------------------------------------------- keys

const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "on", "of", "in", "for", "and", "to", "with", "from", "at", "by", "is",
    "are", "towards", "toward", "via", "using", "into", "about", "der", "die", "das", "le", "la",
    "les", "un", "une", "el", "los",
];

/// Letters and digits only, lower case, without accents.
fn key_part(s: &str) -> String {
    fold(s)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// A citation key like Google Scholar's: `knuth1984literate`. `taken`
/// says whether a key is in use; a letter is added until it is not.
pub fn make_key(e: &Entry, taken: impl Fn(&str) -> bool) -> String {
    let who = e
        .names()
        .first()
        .map(|n| {
            // The last word of the family name: "van der Waals" → "waals".
            let fam = n.family.split_whitespace().last().unwrap_or("").to_string();
            key_part(&fam)
        })
        .filter(|s| !s.is_empty())
        .or_else(|| {
            e.get("organization")
                .or_else(|| e.get("institution"))
                .map(|o| key_part(o.split_whitespace().next().unwrap_or("")))
        })
        .unwrap_or_default();
    let year = e.year();
    let year = if year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) {
        year
    } else {
        String::new()
    };
    let word = e
        .title()
        .split(|c: char| !c.is_alphanumeric())
        .map(key_part)
        .find(|w| !w.is_empty() && !STOP_WORDS.contains(&w.as_str()))
        .unwrap_or_default();
    let mut base = format!("{who}{year}{word}");
    if base.is_empty() {
        base = "ref".into();
    }
    if !taken(&base) {
        return base;
    }
    for suffix in 'a'..='z' {
        let k = format!("{base}{suffix}");
        if !taken(&k) {
            return k;
        }
    }
    (2..)
        .map(|n| format!("{base}_{n}"))
        .find(|k| !taken(k))
        .unwrap()
}

/// Whether two entries are the same work: same DOI, or the same title and
/// year.
pub fn same_work(a: &Entry, b: &Entry) -> bool {
    if let (Some(x), Some(y)) = (a.doi(), b.doi()) {
        return x.eq_ignore_ascii_case(&y);
    }
    let (ta, tb) = (key_part(&a.title()), key_part(&b.title()));
    !ta.is_empty() && ta == tb && a.year() == b.year()
}

/// A key BibTeX accepts: no spaces, commas, braces, quotes, `#`, `%` or `=`.
pub fn valid_key(k: &str) -> bool {
    !k.is_empty()
        && !k.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | '{' | '}' | '"' | '#' | '%' | '=' | '(' | ')' | '\\' | '~' | '\''
                )
        })
}

// ---------------------------------------------------------------- RIS

/// Read RIS (exported by publishers, Zotero, Mendeley, EndNote...).
pub fn parse_ris(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut cur: Option<Vec<(String, String)>> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        let tag: String = line.chars().take(2).collect();
        let rest = line.get(2..).unwrap_or("");
        let value = rest
            .trim_start_matches(' ')
            .strip_prefix('-')
            .map(|v| v.trim().to_string());
        let is_tag = tag.len() == 2
            && tag.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && tag
                .chars()
                .nth(1)
                .is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        match (is_tag, value) {
            (true, Some(v)) => {
                if tag == "TY" {
                    cur = Some(vec![("TY".into(), v)]);
                } else if tag == "ER" {
                    if let Some(rec) = cur.take() {
                        out.push(ris_entry(&rec));
                    }
                } else if let Some(rec) = &mut cur {
                    rec.push((tag, v));
                }
            }
            _ => {
                // A continued line belongs to the previous tag.
                if let Some(rec) = &mut cur
                    && let Some(last) = rec.last_mut()
                    && !line.trim().is_empty()
                {
                    last.1.push(' ');
                    last.1.push_str(line.trim());
                }
            }
        }
    }
    if let Some(rec) = cur {
        out.push(ris_entry(&rec));
    }
    out
}

/// Characters TeX treats as special, escaped for a field value.
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' | '%' | '$' | '#' | '_' => {
                o.push('\\');
                o.push(c);
            }
            '{' | '}' => {}
            '–' => o.push_str("--"),
            '—' => o.push_str("---"),
            _ => o.push(c),
        }
    }
    o
}

fn ris_entry(rec: &[(String, String)]) -> Entry {
    let all = |t: &str| -> Vec<&str> {
        rec.iter()
            .filter(|(k, _)| k == t)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
            .collect()
    };
    let first = |tags: &[&str]| tags.iter().find_map(|t| all(t).first().copied());
    let ty = first(&["TY"]).unwrap_or("GEN");
    let kind = match ty {
        "JOUR" | "JFULL" | "MGZN" | "NEWS" | "EJOUR" => "article",
        "BOOK" | "EBOOK" | "EDBOOK" => "book",
        "CHAP" | "ECHAP" => "incollection",
        "CONF" | "CPAPER" => "inproceedings",
        "THES" => "phdthesis",
        "RPRT" => "techreport",
        "UNPB" | "MANSCPT" => "unpublished",
        "ELEC" | "WEB" | "BLOG" => "online",
        _ => "misc",
    };
    let mut e = Entry::new(kind, "");
    let authors: Vec<String> = ["AU", "A1"]
        .iter()
        .flat_map(|t| all(t))
        .map(escape)
        .collect();
    e.set("author", &authors.join(" and "));
    let editors: Vec<String> = ["ED", "A2"]
        .iter()
        .flat_map(|t| all(t))
        .map(escape)
        .collect();
    if kind != "article" {
        e.set("editor", &editors.join(" and "));
    }
    if let Some(t) = first(&["TI", "T1"]) {
        e.set("title", &escape(t));
    }
    let container = first(&["T2", "JF", "JO", "JA", "J2", "BT"]);
    match kind {
        "article" => e.set("journal", &escape(container.unwrap_or(""))),
        "incollection" | "inproceedings" => e.set("booktitle", &escape(container.unwrap_or(""))),
        _ => {}
    }
    if let Some(y) = first(&["PY", "Y1", "DA"]) {
        let year: String = y.chars().filter(char::is_ascii_digit).take(4).collect();
        e.set("year", &year);
    }
    for (tag, field) in [
        ("VL", "volume"),
        ("IS", "number"),
        ("PB", "publisher"),
        ("CY", "address"),
        ("DO", "doi"),
        ("UR", "url"),
        ("AB", "abstract"),
        ("ET", "edition"),
    ] {
        if let Some(v) = first(&[tag]) {
            let v = if field == "url" || field == "doi" {
                v.to_string()
            } else {
                escape(v)
            };
            e.set(field, &v);
        }
    }
    match (first(&["SP"]), first(&["EP"])) {
        (Some(s), Some(p)) => e.set("pages", &format!("{s}--{p}")),
        (Some(s), None) => e.set("pages", &s.replace('–', "--")),
        _ => {}
    }
    if let Some(sn) = first(&["SN"]) {
        e.set(if kind == "book" { "isbn" } else { "issn" }, sn);
    }
    let kw = all("KW");
    if !kw.is_empty() {
        e.set("keywords", &escape(&kw.join(", ")));
    }
    if kind == "phdthesis" {
        e.set("school", &escape(first(&["PB"]).unwrap_or("")));
        e.remove("publisher");
    }
    e
}

/// Entries from a file the user picked: BibTeX, or RIS (by its contents,
/// whatever the extension).
pub fn parse_any(text: &str) -> (Vec<Entry>, Vec<String>) {
    let looks_ris = text
        .lines()
        .map(str::trim_start)
        .find(|l| !l.is_empty())
        .is_some_and(|l| l.starts_with("TY  -") || l.starts_with("TY -"));
    if looks_ris {
        return (parse_ris(text), Vec::new());
    }
    let p = parse(text);
    (p.entries.into_iter().map(|l| l.entry).collect(), p.errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
% A comment line
@string{cj = "The Computer Journal"}
@Article{knuth84,
  Author = {Knuth, Donald E.},
  title = "{Literate} Programming",
  journal = cj,
  year = 1984,
  month = feb,
  volume = {27}, number={2},
  pages = {97--111},
  doi = {10.1093/comjnl/27.2.97},
}

@comment{ignored {nested} }
@book(lamport94,
  author = {Leslie Lamport and others},
  title = {{\LaTeX}: A Document Preparation System},
  publisher = {Addison-Wesley},
  year = {1994},
)
@misc{who,
  author = {{World Health Organization}},
  title = {G{\"o}del's \emph{theorem} -- revisited \& more},
  note = "with {"}quotes{"}" # " and more",
}
"#;

    #[test]
    fn reads_entries_values_and_lines() {
        let p = parse(SAMPLE);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        let keys: Vec<&str> = p.entries.iter().map(|e| e.entry.key.as_str()).collect();
        assert_eq!(keys, ["knuth84", "lamport94", "who"]);
        assert_eq!(p.entries[0].line, 3);
        assert_eq!(p.entries[1].line, 15);
        let k = &p.entries[0].entry;
        assert_eq!(k.kind, "article");
        assert_eq!(k.get("author"), Some("Knuth, Donald E."));
        assert_eq!(k.get("title"), Some("{Literate} Programming"));
        assert_eq!(k.fields[2].1, Value::Raw("cj".into()));
        assert_eq!(k.get("year"), Some("1984"));
        assert_eq!(k.get("number"), Some("2"));
        let w = &p.entries[2].entry;
        assert_eq!(
            w.fields[2].1,
            Value::Raw(r#""with {"}quotes{"}" # " and more""#.into())
        );
    }

    #[test]
    fn display_helpers() {
        let p = parse(SAMPLE);
        let (k, l, w) = (
            &p.entries[0].entry,
            &p.entries[1].entry,
            &p.entries[2].entry,
        );
        assert_eq!(k.authors_short(), "Knuth");
        assert_eq!(k.title(), "Literate Programming");
        assert_eq!(k.year(), "1984");
        assert_eq!(
            k.citation(),
            "Donald E. Knuth (1984). Literate Programming. cj, 27(2), 97–111."
        );
        assert_eq!(
            k.link().as_deref(),
            Some("https://doi.org/10.1093/comjnl/27.2.97")
        );
        assert_eq!(l.authors_short(), "Lamport");
        assert_eq!(l.title(), "LaTeX: A Document Preparation System");
        assert_eq!(l.venue(), "Addison-Wesley");
        assert_eq!(w.authors_short(), "World Health Organization");
        assert_eq!(w.title(), "Gödel's theorem – revisited & more");
        assert!(matches(&w.haystack(), "godel revisited"));
        assert!(matches(&k.haystack(), "KNUTH 1984"));
        assert!(!matches(&k.haystack(), "knuth 1985"));
        assert!(!matches(&k.haystack(), "  "));
    }

    #[test]
    fn names() {
        let e = parse(
            "@misc{x, author = {Ludwig van Beethoven and de la Fontaine, Jean and Smith, Jr, John and Ann Lee and Bo Wu}}",
        )
        .entries
        .remove(0)
        .entry;
        let n = e.names();
        assert_eq!(n.len(), 5);
        assert_eq!(n[0].family, "van Beethoven");
        assert_eq!(n[0].given, "Ludwig");
        assert_eq!(n[1].family, "de la Fontaine");
        assert_eq!(n[2].given, "John");
        assert_eq!(e.authors_short(), "van Beethoven et al.");
        let two = Entry {
            kind: "misc".into(),
            key: "k".into(),
            fields: vec![("author".into(), Value::Text("A. Bee and C. Dee".into()))],
        };
        assert_eq!(two.authors_short(), "Bee & Dee");
        assert_eq!(two.authors_long(), "A. Bee and C. Dee");
        // "and" inside braces is part of a name.
        let org = parse("@misc{o, author={{Smith and Sons} and Mary Jones}}")
            .entries
            .remove(0)
            .entry;
        assert_eq!(org.names()[0].family, "Smith and Sons");
    }

    #[test]
    fn cleans_tex() {
        assert_eq!(
            clean(r#"Erd{\H o}s and Schr\"{o}dinger"#),
            "Erdős and Schrödinger"
        );
        assert_eq!(
            clean(r"\'Etienne B\'{e}zout, Fran\c{c}ois, \v{C}ech, {\o}stergaard"),
            "Étienne Bézout, François, Čech, østergaard"
        );
        assert_eq!(clean(r#"Stra\ss e, na\"{\i}ve"#), "Straße, naïve");
        assert_eq!(
            clean(r"pp.~1--2, 50\% off, \textbf{Bold}  text"),
            "pp. 1–2, 50% off, Bold text"
        );
        assert_eq!(clean(r"$\alpha$-helix"), "α-helix");
        assert_eq!(fold("Ångström Æsir ŁÓDŹ"), "angstrom aesir lodz");
    }

    #[test]
    fn writes_bibtex_that_reads_back() {
        let p = parse(SAMPLE);
        let text = write_all(p.entries.iter().map(|l| &l.entry));
        assert!(text.starts_with("@article{knuth84,\n  author  = {Knuth, Donald E.},\n"));
        assert!(text.contains("  journal = cj,\n"));
        let again = parse(&text);
        assert!(again.errors.is_empty());
        let a: Vec<Entry> = again.entries.into_iter().map(|l| l.entry).collect();
        let b: Vec<Entry> = p.entries.into_iter().map(|l| l.entry).collect();
        assert_eq!(a, b);
    }

    #[test]
    fn bad_entries_are_reported_and_skipped() {
        let p = parse(
            "@article{a, title = {Fine}}\n@article{b, title = }\n@book{c, title={Ok}}\n@misc{d, title = {never closed",
        );
        let keys: Vec<&str> = p.entries.iter().map(|e| e.entry.key.as_str()).collect();
        assert_eq!(keys, ["a", "c"]);
        assert_eq!(p.errors.len(), 2, "{:?}", p.errors);
        assert!(p.errors[0].contains("Line 2"));
        // Not an entry at all.
        assert!(parse("email me @ home").entries.is_empty());
    }

    #[test]
    fn keys() {
        let p = parse(SAMPLE);
        let k = &p.entries[0].entry;
        assert_eq!(make_key(k, |_| false), "knuth1984literate");
        assert_eq!(
            make_key(k, |s| s == "knuth1984literate"),
            "knuth1984literatea"
        );
        let w = &p.entries[2].entry;
        assert_eq!(make_key(w, |_| false), "organizationgodel");
        let e =
            parse("@misc{x, author={van der Waals, J.}, title={On the Continuity}, year={1873}}")
                .entries
                .remove(0)
                .entry;
        assert_eq!(make_key(&e, |_| false), "waals1873continuity");
        assert_eq!(make_key(&Entry::new("misc", ""), |_| false), "ref");
        assert!(valid_key("knuth:84-a_b.c/d"));
        assert!(!valid_key("a b") && !valid_key("a,b") && !valid_key(""));
    }

    #[test]
    fn same_work_by_doi_or_title() {
        let a = parse("@article{a, doi={10.1/X}, title={One}}")
            .entries
            .remove(0)
            .entry;
        let b = parse("@article{b, doi={https://doi.org/10.1/x}, title={Two}}")
            .entries
            .remove(0)
            .entry;
        assert!(same_work(&a, &b));
        let c = parse("@book{c, title={The {Art} of Code}, year=1999}")
            .entries
            .remove(0)
            .entry;
        let d = parse("@book{d, title={The Art of Code}, year={1999}}")
            .entries
            .remove(0)
            .entry;
        assert!(same_work(&c, &d));
        let e = parse("@book{d, title={The Art of Code}, year={2001}}")
            .entries
            .remove(0)
            .entry;
        assert!(!same_work(&c, &e));
    }

    #[test]
    fn reads_ris() {
        let ris = "TY  - JOUR\nAU  - Knuth, Donald E.\nAU  - Lamport, Leslie\nTI  - Literate programming & more\nT2  - The Computer Journal\nPY  - 1984/02/01\nVL  - 27\nIS  - 2\nSP  - 97\nEP  - 111\nDO  - 10.1093/comjnl/27.2.97\nKW  - tex\nKW  - programs\nER  - \n\nTY  - BOOK\nAU  - Lamport, Leslie\nTI  - LaTeX\nPB  - Addison-Wesley\nPY  - 1994\nSN  - 0201529831\nER  -\n";
        let (es, errs) = parse_any(ris);
        assert!(errs.is_empty());
        assert_eq!(es.len(), 2);
        let a = &es[0];
        assert_eq!(a.kind, "article");
        assert_eq!(
            a.get("author"),
            Some("Knuth, Donald E. and Lamport, Leslie")
        );
        assert_eq!(a.get("title"), Some("Literate programming \\& more"));
        assert_eq!(a.get("journal"), Some("The Computer Journal"));
        assert_eq!(a.get("year"), Some("1984"));
        assert_eq!(a.get("pages"), Some("97--111"));
        assert_eq!(a.get("keywords"), Some("tex, programs"));
        assert_eq!(es[1].kind, "book");
        assert_eq!(es[1].get("isbn"), Some("0201529831"));
        assert_eq!(es[1].get("publisher"), Some("Addison-Wesley"));
    }
}
