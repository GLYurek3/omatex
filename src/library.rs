//! The personal reference library, kept in one `.bib` file shared by every
//! project, and looking references up online by DOI, arXiv ID or ISBN.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::SystemTime;

use crate::bib::{self, Entry};

pub struct Library {
    path: PathBuf,
    pub entries: Vec<Entry>,
    /// Problems reading the file when it was loaded.
    pub load_errors: Vec<String>,
    /// The file could not be read fully: it is copied aside before the
    /// first save, so nothing in it is lost.
    needs_backup: bool,
    mtime: Option<SystemTime>,
    generation: u64,
}

/// What adding an entry did.
#[derive(Debug, PartialEq, Eq)]
pub enum Added {
    /// Added under this key.
    New(String),
    /// The library already has this work, under this key.
    Exists(String),
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl Library {
    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join("library.bib")
    }

    pub fn load(path: PathBuf) -> Self {
        let mut lib = Library {
            path,
            entries: Vec::new(),
            load_errors: Vec::new(),
            needs_backup: false,
            mtime: None,
            generation: 1,
        };
        lib.read();
        lib
    }

    fn read(&mut self) {
        self.mtime = mtime(&self.path);
        self.entries.clear();
        self.load_errors.clear();
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let p = bib::parse(&text);
                self.load_errors = p.errors;
                // Keys must be unique: a repeated key keeps the first entry.
                for l in p.entries {
                    if self.get(&l.entry.key).is_some() {
                        self.load_errors.push(format!(
                            "Line {}: key {} is used twice",
                            l.line + 1,
                            l.entry.key
                        ));
                        continue;
                    }
                    self.entries.push(l.entry);
                }
                self.needs_backup = !self.load_errors.is_empty();
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                self.load_errors
                    .push(format!("Could not read the library: {e}"));
                self.needs_backup = true;
            }
        }
        self.generation += 1;
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Changes on every change to the entries.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Read the file again if something else changed it.
    pub fn reload_if_changed(&mut self) -> bool {
        let now = mtime(&self.path);
        if now.is_some() && now != self.mtime {
            self.read();
            return true;
        }
        false
    }

    pub fn save(&mut self) -> Result<(), String> {
        if self.needs_backup && self.path.exists() {
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            let backup = self.path.with_extension(format!("bib.{stamp}.bak"));
            std::fs::copy(&self.path, &backup)
                .map_err(|e| format!("Could not back up the library before saving: {e}"))?;
        }
        let mut text = String::from(
            "% OmaTeX reference library. OmaTeX rewrites this file when the\n\
             % library changes: entries edited here are kept, comments are not.\n\n",
        );
        text.push_str(&bib::write_all(&self.entries));
        crate::util::write_atomic(&self.path, text.as_bytes())
            .map_err(|e| format!("Could not save the library: {e}"))?;
        self.needs_backup = false;
        self.mtime = mtime(&self.path);
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.key == key)
    }

    /// The entry for the same work (same DOI, or same title and year).
    pub fn find_same(&self, e: &Entry) -> Option<&Entry> {
        self.entries.iter().find(|x| bib::same_work(x, e))
    }

    /// A key for `e` that no entry uses.
    pub fn free_key(&self, e: &Entry) -> String {
        bib::make_key(e, |k| self.get(k).is_some())
    }

    /// Add an entry. It keeps its key when that key is valid and free;
    /// otherwise it gets a new one.
    pub fn add(&mut self, mut e: Entry) -> Added {
        if let Some(x) = self.find_same(&e) {
            return Added::Exists(x.key.clone());
        }
        if !bib::valid_key(&e.key) || self.get(&e.key).is_some() {
            e.key = self.free_key(&e);
        }
        let key = e.key.clone();
        self.entries.push(e);
        self.generation += 1;
        Added::New(key)
    }

    /// Replace the entry `old_key` with `e` (which may have another key).
    pub fn update(&mut self, old_key: &str, e: Entry) -> Result<(), String> {
        if !bib::valid_key(&e.key) {
            return Err(format!(
                "\"{}\" cannot be a citation key: use letters, digits and - _ : . / only",
                e.key
            ));
        }
        if e.key != old_key && self.get(&e.key).is_some() {
            return Err(format!("Another reference already has the key {}", e.key));
        }
        let Some(slot) = self.entries.iter_mut().find(|x| x.key == old_key) else {
            return Err(format!("{old_key} is no longer in the library"));
        };
        *slot = e;
        self.generation += 1;
        Ok(())
    }

    /// Remove entries; returns how many went.
    pub fn remove(&mut self, keys: &[String]) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| !keys.contains(&e.key));
        let n = before - self.entries.len();
        if n > 0 {
            self.generation += 1;
        }
        n
    }
}

// ---------------------------------------------------------------- lookup

/// Something a reference can be looked up by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ident {
    Doi(String),
    Arxiv(String),
    Isbn(String),
}

impl Ident {
    pub fn describe(&self) -> String {
        match self {
            Ident::Doi(d) => format!("DOI {d}"),
            Ident::Arxiv(a) => format!("arXiv:{a}"),
            Ident::Isbn(i) => format!("ISBN {i}"),
        }
    }
}

fn isbn_ok(d: &str) -> bool {
    let v: Vec<u32> = d
        .chars()
        .map(|c| {
            if c == 'X' || c == 'x' {
                10
            } else {
                c.to_digit(10).unwrap_or(99)
            }
        })
        .collect();
    if v.iter().any(|&x| x == 99) {
        return false;
    }
    match v.len() {
        10 => {
            // Only the check digit may be X.
            v[..9].iter().all(|&x| x < 10)
                && v.iter()
                    .enumerate()
                    .map(|(i, &x)| (10 - i as u32) * x)
                    .sum::<u32>()
                    % 11
                    == 0
        }
        13 => {
            v.iter().all(|&x| x < 10)
                && v.iter()
                    .enumerate()
                    .map(|(i, &x)| if i % 2 == 0 { x } else { 3 * x })
                    .sum::<u32>()
                    % 10
                    == 0
        }
        _ => false,
    }
}

/// What a pasted identifier or link is.
pub fn identify(input: &str) -> Option<Ident> {
    use regex::Regex;
    use std::sync::LazyLock;
    static ARXIV_NEW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:arxiv[:./a-z]*?)?\b(\d{4}\.\d{4,5})(v\d+)?\b").unwrap()
    });
    static ARXIV_OLD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b([a-z\-]+(?:\.[a-z]{2})?/\d{7})(v\d+)?\b").unwrap());
    static DOI: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\b(10\.\d{4,9}/[^\s"<>]+)"#).unwrap());
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    // An arXiv DOI (10.48550/arXiv.x) is looked up as a DOI.
    if let Some(m) = DOI.captures(s) {
        let doi = m[1].trim_end_matches(['.', ',', ';', ')', ']']).to_string();
        // Publisher links end with extras such as `/full` or `?via=x`.
        let doi = doi.split(['?', '#']).next().unwrap_or("").to_string();
        if !lower.contains("arxiv.org/") {
            return Some(Ident::Doi(doi));
        }
    }
    let arxivish = lower.contains("arxiv");
    if let Some(m) = ARXIV_NEW.captures(s)
        && (arxivish || s.len() <= 22)
    {
        return Some(Ident::Arxiv(m[1].to_string()));
    }
    if arxivish && let Some(m) = ARXIV_OLD.captures(s) {
        return Some(Ident::Arxiv(m[1].to_string()));
    }
    let isbn_text = lower
        .trim_start_matches("isbn")
        .trim_start_matches("-13")
        .trim_start_matches("-10")
        .trim_start_matches(':')
        .trim();
    let digits: String = isbn_text
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .collect();
    if isbn_ok(&digits)
        && isbn_text
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | ' ' | 'x'))
    {
        return Some(Ident::Isbn(digits.to_uppercase()));
    }
    None
}

/// Percent-encode a DOI for a URL path (keeping `/`).
fn encode_path(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:;()".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn curl(url: &str, accept: &str, site: &str) -> Result<String, String> {
    let out = std::process::Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--location",
            "--fail",
            "--max-time",
            "25",
            "--user-agent",
            "OmaTeX reference lookup",
            "--header",
            &format!("Accept: {accept}"),
            url,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|_| "Online lookups need curl: omarchy pkg add curl".to_string())?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    Err(match out.status.code() {
        Some(22) => "NOTFOUND".to_string(),
        Some(6 | 7) => format!("Could not reach {site}. Are you online?"),
        Some(28) => format!("{site} did not answer in time"),
        _ => {
            let err = String::from_utf8_lossy(&out.stderr);
            format!(
                "Could not reach {site}: {}",
                err.trim().trim_start_matches("curl: ")
            )
        }
    })
}

/// Look a reference up online. Blocks: run it off the UI thread.
pub fn fetch(id: &Ident) -> Result<Entry, String> {
    let not_found = |e: String| {
        if e == "NOTFOUND" {
            format!("No reference was found for {}", id.describe())
        } else {
            e
        }
    };
    match id {
        Ident::Doi(d) => {
            let url = format!("https://doi.org/{}", encode_path(d));
            let text =
                curl(&url, "application/x-bibtex; charset=utf-8", "doi.org").map_err(not_found)?;
            from_doi_bibtex(&text, d)
        }
        Ident::Arxiv(a) => {
            let url = format!("https://export.arxiv.org/api/query?id_list={a}");
            let text = curl(&url, "application/atom+xml", "arxiv.org").map_err(not_found)?;
            from_arxiv(&text, a)
        }
        Ident::Isbn(i) => {
            let url = format!(
                "https://openlibrary.org/api/books?bibkeys=ISBN:{i}&format=json&jscmd=data"
            );
            let text = curl(&url, "application/json", "openlibrary.org").map_err(not_found)?;
            from_openlibrary(&text, i)
        }
    }
}

/// [`fetch`] in the background.
pub fn spawn_fetch(id: Ident) -> Receiver<Result<Entry, String>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch(&id));
    });
    rx
}

/// The BibTeX doi.org sends (from Crossref or DataCite), tidied.
pub fn from_doi_bibtex(text: &str, doi: &str) -> Result<Entry, String> {
    let mut p = bib::parse(text);
    if p.entries.is_empty() {
        return Err(format!("doi.org has no BibTeX for DOI {doi}"));
    }
    let mut e = p.entries.remove(0).entry;
    // The key is made again (`Knuth_1984`, `https://doi.org/...` are poor keys).
    e.key = String::new();
    // A link to the DOI is the DOI again.
    if e.get("url").is_some_and(|u| u.contains("doi.org/")) {
        e.remove("url");
    }
    e.remove("copyright");
    if e.get("doi").is_none() {
        e.set("doi", doi);
    }
    let fix_dashes: Vec<(String, String)> = e
        .fields
        .iter()
        .filter(|(_, v)| matches!(v, bib::Value::Text(t) if t.contains('–') || t.contains('—')))
        .map(|(n, v)| (n.clone(), v.as_str().replace('—', "---").replace('–', "--")))
        .collect();
    for (n, v) in fix_dashes {
        e.set(&n, &v);
    }
    e.tidy();
    Ok(e)
}

fn xml_unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(end) = rest.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") => u32::from_str_radix(&ent[2..], 16)
                .ok()
                .and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text of every `<tag ...>text</tag>` in `xml`.
fn xml_all(xml: &str, tag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut rest = xml;
    while let Some(p) = rest.find(&open) {
        rest = &rest[p + open.len()..];
        // `<name>` but not `<names>`.
        if !rest.starts_with(['>', ' ', '\n', '\t', '/']) {
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        if rest[..gt].ends_with('/') {
            rest = &rest[gt + 1..];
            continue;
        }
        let body = &rest[gt + 1..];
        let Some(end) = body.find(&close) else { break };
        out.push(
            xml_unescape(&body[..end])
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
        rest = &body[end + close.len()..];
    }
    out
}

/// An attribute of the first `<tag ...>` in `xml`.
fn xml_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let p = xml.find(&format!("<{tag} "))?;
    let gt = xml[p..].find('>')? + p;
    let head = &xml[p..gt];
    let key = format!("{attr}=\"");
    let a = head.find(&key)? + key.len();
    let e = head[a..].find('"')? + a;
    Some(xml_unescape(&head[a..e]))
}

/// The arXiv API's Atom feed to a `@misc` entry, as arXiv itself suggests.
pub fn from_arxiv(xml: &str, id: &str) -> Result<Entry, String> {
    let Some(start) = xml.find("<entry>") else {
        return Err(format!("No paper was found for arXiv:{id}"));
    };
    let entry = &xml[start
        ..xml[start..]
            .find("</entry>")
            .map_or(xml.len(), |e| start + e)];
    let title = xml_all(entry, "title")
        .into_iter()
        .next()
        .unwrap_or_default();
    if title.is_empty() || title == "Error" {
        return Err(format!("No paper was found for arXiv:{id}"));
    }
    let authors: Vec<String> = xml_all(entry, "name")
        .iter()
        .map(|n| bib::escape(n))
        .collect();
    let year: String = xml_all(entry, "published")
        .first()
        .map(|p| p.chars().take(4).collect())
        .unwrap_or_default();
    let mut e = Entry::new("misc", "");
    e.set("title", &bib::escape(&title));
    e.set("author", &authors.join(" and "));
    e.set("year", &year);
    e.set("eprint", id);
    e.set("archiveprefix", "arXiv");
    if let Some(cat) = xml_attr(entry, "arxiv:primary_category", "term") {
        e.set("primaryclass", &cat);
    }
    if let Some(doi) = xml_all(entry, "arxiv:doi").first() {
        e.set("doi", doi);
    }
    if let Some(j) = xml_all(entry, "arxiv:journal_ref").first() {
        e.set("note", &bib::escape(j));
    }
    e.set("url", &format!("https://arxiv.org/abs/{id}"));
    if let Some(a) = xml_all(entry, "summary").first() {
        e.set("abstract", &bib::escape(a));
    }
    Ok(e)
}

/// Open Library's book data to a `@book` entry.
pub fn from_openlibrary(json: &str, isbn: &str) -> Result<Entry, String> {
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|_| "Open Library sent something unexpected".to_string())?;
    let Some(book) = v.get(format!("ISBN:{isbn}")) else {
        return Err(format!("No book was found for ISBN {isbn}"));
    };
    let s = |k: &str| {
        book.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    let names = |k: &str| -> Vec<String> {
        book.get(k)
            .and_then(|a| a.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("name").and_then(|n| n.as_str()))
                    .map(bib::escape)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut e = Entry::new("book", "");
    let mut title = s("title");
    let sub = s("subtitle");
    if !sub.is_empty() {
        title = format!("{title}: {sub}");
    }
    if title.is_empty() {
        return Err(format!("No book was found for ISBN {isbn}"));
    }
    e.set("title", &bib::escape(&title));
    e.set("author", &names("authors").join(" and "));
    e.set("publisher", &names("publishers").join(" and "));
    e.set(
        "address",
        &names("publish_places").first().cloned().unwrap_or_default(),
    );
    let date = s("publish_date");
    let year = date
        .split(|c: char| !c.is_ascii_digit())
        .find(|w| w.len() == 4)
        .unwrap_or("");
    e.set("year", year);
    if let Some(n) = book.get("number_of_pages").and_then(|n| n.as_u64()) {
        e.set("pagetotal", &n.to_string());
    }
    e.set("isbn", isbn);
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(s: &str) -> Entry {
        bib::parse(s).entries.remove(0).entry
    }

    #[test]
    fn library_adds_updates_removes_and_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.bib");
        let mut lib = Library::load(path.clone());
        assert!(lib.entries.is_empty() && lib.load_errors.is_empty());
        let k = entry(
            "@article{x, author={Knuth, D.}, title={Literate Programming}, year={1984}, doi={10.1/a}}",
        );
        assert_eq!(lib.add(k.clone()), Added::New("x".into()));
        // The same work again (by DOI), whatever its key.
        let mut again = k.clone();
        again.key = "other".into();
        assert_eq!(lib.add(again), Added::Exists("x".into()));
        // A taken or invalid key gets a new one.
        let b = entry("@book{x, author={Knuth, D.}, title={The TeXbook}, year={1984}}");
        assert_eq!(lib.add(b), Added::New("knuth1984texbook".into()));
        let mut c = entry("@book{bad, title={Untitled Thoughts}}");
        c.key = "has space".into();
        assert_eq!(lib.add(c), Added::New("untitled".into()));
        assert!(
            lib.update("x", entry("@article{knuth84, title={LP}}"))
                .is_ok()
        );
        assert!(
            lib.update("knuth84", entry("@article{untitled, title={LP}}"))
                .is_err()
        );
        let mut spaced = entry("@article{ab, title={LP}}");
        spaced.key = "a b".into();
        assert!(lib.update("knuth84", spaced).is_err());
        lib.save().unwrap();
        let g = lib.generation();
        assert!(!lib.reload_if_changed());
        let read = Library::load(path.clone());
        let keys: Vec<&str> = read.entries.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, ["knuth84", "knuth1984texbook", "untitled"]);
        assert_eq!(lib.remove(&["untitled".into(), "nope".into()]), 1);
        assert!(lib.generation() > g);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("% OmaTeX reference library")
        );
    }

    #[test]
    fn a_library_that_cannot_be_read_fully_is_backed_up_before_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.bib");
        let original = "@book{a, title={A}}\n@book{b, title = }\n@book{a, title={dup}}\n";
        std::fs::write(&path, original).unwrap();
        let mut lib = Library::load(path.clone());
        assert_eq!(lib.entries.len(), 1);
        assert_eq!(lib.load_errors.len(), 2, "{:?}", lib.load_errors);
        lib.save().unwrap();
        let baks: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".bak"))
            .collect();
        assert_eq!(baks.len(), 1);
        assert_eq!(std::fs::read_to_string(baks[0].path()).unwrap(), original);
        // Only once.
        lib.save().unwrap();
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            2,
            "library.bib and one backup"
        );
    }

    #[test]
    fn identifies_what_was_pasted() {
        let d = |s: &str| Some(Ident::Doi(s.to_string()));
        assert_eq!(
            identify("10.1093/comjnl/27.2.97"),
            d("10.1093/comjnl/27.2.97")
        );
        assert_eq!(
            identify("https://doi.org/10.1145/3290605.3300234"),
            d("10.1145/3290605.3300234")
        );
        assert_eq!(identify("doi: 10.1000/xyz123."), d("10.1000/xyz123"));
        assert_eq!(
            identify("https://dl.acm.org/doi/10.1145/3290605.3300234?download=true"),
            d("10.1145/3290605.3300234")
        );
        assert_eq!(
            identify("10.48550/arXiv.1706.03762"),
            d("10.48550/arXiv.1706.03762")
        );
        let a = |s: &str| Some(Ident::Arxiv(s.to_string()));
        assert_eq!(identify("1706.03762"), a("1706.03762"));
        assert_eq!(identify("arXiv:1706.03762v7"), a("1706.03762"));
        assert_eq!(
            identify("https://arxiv.org/abs/2101.00001v2"),
            a("2101.00001")
        );
        assert_eq!(
            identify("https://arxiv.org/pdf/1706.03762"),
            a("1706.03762")
        );
        assert_eq!(identify("arXiv:hep-th/9901001"), a("hep-th/9901001"));
        assert_eq!(
            identify("ISBN 978-0-201-13447-6"),
            Some(Ident::Isbn("9780201134476".into()))
        );
        assert_eq!(
            identify("0-201-13447-0"),
            Some(Ident::Isbn("0201134470".into()))
        );
        assert_eq!(
            identify("080442957X"),
            Some(Ident::Isbn("080442957X".into()))
        );
        assert_eq!(identify("978-0-201-13447-5"), None, "bad check digit");
        assert_eq!(identify("Knuth literate programming"), None);
        assert_eq!(identify("   "), None);
    }

    #[test]
    fn tidies_doi_bibtex() {
        let crossref = " @article{Knuth_1984, title={Literate Programming}, volume={27}, url={http://dx.doi.org/10.1093/comjnl/27.2.97}, DOI={10.1093/comjnl/27.2.97}, number={2}, journal={The Computer Journal}, publisher={Oxford University Press (OUP)}, author={Knuth, D. E.}, year={1984}, month=feb, pages={97–111} }\n";
        let e = from_doi_bibtex(crossref, "10.1093/comjnl/27.2.97").unwrap();
        assert_eq!(e.key, "");
        assert_eq!(e.get("url"), None);
        assert_eq!(e.get("doi"), Some("10.1093/comjnl/27.2.97"));
        assert_eq!(e.get("pages"), Some("97--111"));
        assert_eq!(e.get("month"), Some("feb"));
        let names: Vec<&str> = e.fields.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "author",
                "title",
                "journal",
                "publisher",
                "year",
                "month",
                "volume",
                "number",
                "pages",
                "doi"
            ]
        );
        assert_eq!(e.title(), "Literate Programming");
        assert!(from_doi_bibtex("<html>Not found</html>", "10.1/x").is_err());
    }

    #[test]
    fn reads_arxiv_atom() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title type="html">ArXiv Query: id_list=1706.03762</title>
  <entry>
    <id>http://arxiv.org/abs/1706.03762v7</id>
    <published>2017-06-12T17:57:34Z</published>
    <title>Attention Is All You
      Need &amp; More</title>
    <summary>  The dominant sequence transduction models...
    </summary>
    <author><name>Ashish Vaswani</name></author>
    <author><name>Noam Shazeer</name><arxiv:affiliation>G</arxiv:affiliation></author>
    <arxiv:doi xmlns:arxiv="http://arxiv.org/schemas/atom">10.5555/3295222</arxiv:doi>
    <arxiv:primary_category xmlns:arxiv="http://arxiv.org/schemas/atom" term="cs.CL" scheme="http://arxiv.org/schemas/atom"/>
    <category term="cs.CL" scheme="http://arxiv.org/schemas/atom"/>
  </entry>
</feed>"#;
        let e = from_arxiv(xml, "1706.03762").unwrap();
        assert_eq!(e.kind, "misc");
        assert_eq!(e.get("title"), Some("Attention Is All You Need \\& More"));
        assert_eq!(e.get("author"), Some("Ashish Vaswani and Noam Shazeer"));
        assert_eq!(e.get("year"), Some("2017"));
        assert_eq!(e.get("eprint"), Some("1706.03762"));
        assert_eq!(e.get("primaryclass"), Some("cs.CL"));
        assert_eq!(e.get("doi"), Some("10.5555/3295222"));
        assert_eq!(
            e.get("abstract"),
            Some("The dominant sequence transduction models...")
        );
        assert_eq!(e.authors_short(), "Vaswani & Shazeer");
        let none = r#"<feed><title>ArXiv Query</title><opensearch:totalResults>0</opensearch:totalResults></feed>"#;
        assert!(from_arxiv(none, "1234.56789").is_err());
        let error = "<feed><entry><id>http://arxiv.org/api/errors</id><title>Error</title><summary>incorrect id format</summary></entry></feed>";
        assert!(from_arxiv(error, "x").is_err());
    }

    #[test]
    fn reads_open_library() {
        let json = r#"{"ISBN:9780201134476": {"title": "The TeXbook", "subtitle": "A Guide", "authors": [{"url": "u", "name": "Donald E. Knuth"}], "publishers": [{"name": "Addison-Wesley"}], "publish_places": [{"name": "Reading, Mass"}], "publish_date": "May 1984", "number_of_pages": 483}}"#;
        let e = from_openlibrary(json, "9780201134476").unwrap();
        assert_eq!(e.kind, "book");
        assert_eq!(e.get("title"), Some("The TeXbook: A Guide"));
        assert_eq!(e.get("author"), Some("Donald E. Knuth"));
        assert_eq!(e.get("publisher"), Some("Addison-Wesley"));
        assert_eq!(e.get("year"), Some("1984"));
        assert_eq!(e.get("pagetotal"), Some("483"));
        assert!(from_openlibrary("{}", "9780201134476").is_err());
        assert!(from_openlibrary("not json", "9780201134476").is_err());
    }
}
