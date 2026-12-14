//! The reference manager: search the personal library and the project's
//! bibliography, add references (by DOI, arXiv ID, ISBN, BibTeX or a file),
//! edit them, and cite them at the cursor. Shown as a window in a project
//! and as a page on the project list.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, Color32, RichText, Sense, Ui, vec2};

use crate::bib::{self, Entry};
use crate::config::Settings;
use crate::library::{self, Added, Library};
use crate::theme::{Colors, mix};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Scope {
    #[default]
    Project,
    Library,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Sort {
    #[default]
    Author,
    Newest,
    Added,
    Title,
}

impl Sort {
    const ALL: [Sort; 4] = [Sort::Author, Sort::Newest, Sort::Title, Sort::Added];
    fn label(self, scope: Scope) -> &'static str {
        match self {
            Sort::Author => "Author",
            Sort::Newest => "Newest first",
            Sort::Title => "Title",
            Sort::Added if scope == Scope::Project => "File order",
            Sort::Added => "Recently added",
        }
    }
}

/// What the list shows and searches of an entry, worked out once.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    hay: String,
    author: String,
    year: String,
    title: String,
    who: String,
}

impl Meta {
    pub fn of(e: &Entry) -> Self {
        let title = e.title();
        Meta {
            hay: e.haystack(),
            author: e
                .names()
                .first()
                .map(|n| bib::fold(&n.family))
                .unwrap_or_default(),
            year: e.year(),
            who: e.authors_short(),
            title,
        }
    }
}

/// An entry of one of the project's `.bib` files.
pub struct ProjectEntry {
    pub file: PathBuf,
    pub line: usize,
    pub entry: Entry,
    pub meta: Meta,
}

/// What the reference manager knows of the open project.
#[derive(Default)]
pub struct ProjectBib {
    pub entries: Vec<ProjectEntry>,
    /// Keys cited in the TeX files that no `.bib` file (or `\bibitem`) has.
    pub missing: Vec<String>,
    /// Where new references go, relative to the project.
    pub target: PathBuf,
    /// The document loads a bibliography (`\bibliography`, `\addbibresource`).
    pub loads_bib: bool,
    /// The open file is TeX source: citations go to its cursor.
    pub can_cite: bool,
    /// Problems in the project's `.bib` files: (file, message).
    pub errors: Vec<(PathBuf, String)>,
    pub main_file: String,
    /// The document uses biblatex (`\printbibliography`) rather than BibTeX.
    pub biblatex: bool,
}

impl ProjectBib {
    fn has(&self, key: &str) -> bool {
        self.entries.iter().any(|e| e.entry.key == key)
    }
}

/// What the manager asks of the project.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Cite these keys at the cursor (library references are copied into
    /// the project first).
    Cite(Vec<String>),
    /// Copy library references into the project's bibliography.
    AddToProject(Vec<String>),
    /// Show an entry of a `.bib` file in the editor.
    Open(PathBuf, usize),
    /// Make the main file load the bibliography.
    LoadBibliography,
}

struct Editing {
    /// `None` for a new reference.
    old_key: Option<String>,
    text: String,
    error: Option<String>,
}

#[derive(Default)]
pub struct RefsState {
    pub scope: Scope,
    sort: Sort,
    search: String,
    /// The reference shown on the right.
    focus: Option<String>,
    /// References picked for an action on several (Ctrl/Shift+click).
    picked: BTreeSet<String>,
    anchor: Option<String>,
    add_text: String,
    lookup: Option<(String, Receiver<Result<Entry, String>>)>,
    import_rx: Option<Receiver<Vec<PathBuf>>>,
    status: Option<(String, bool)>,
    edit: Option<Editing>,
    confirm_delete: bool,
    /// Put the keyboard in the search box next frame.
    pub focus_search: bool,
    /// Scroll the focused row into view next frame.
    scroll_focus: bool,
    /// Library entries' [`Meta`], for the library generation it was made for.
    lib_meta: Option<(u64, Vec<Meta>)>,
}

/// A row of the list.
struct Row<'a> {
    entry: &'a Entry,
    meta: &'a Meta,
    in_project: bool,
    in_library: bool,
    at: Option<(&'a Path, usize)>,
}

impl RefsState {
    /// Show the manager, freshly: search box focused.
    pub fn opened(&mut self, in_project: bool) {
        self.focus_search = true;
        // Messages and questions from the last time are stale now.
        self.status = None;
        self.confirm_delete = false;
        if !in_project {
            self.scope = Scope::Library;
        }
    }

    #[cfg(test)]
    pub fn search_text(&self) -> &str {
        &self.search
    }

    /// Whether Escape belongs to the manager (closing an editor or a question).
    pub fn wants_escape(&self) -> bool {
        self.edit.is_some() || self.confirm_delete
    }

    pub fn set_status(&mut self, msg: impl Into<String>, error: bool) {
        self.status = Some((msg.into(), error));
    }

    fn select(&mut self, key: &str) {
        self.focus = Some(key.to_string());
        self.picked.clear();
        self.picked.insert(key.to_string());
        self.anchor = Some(key.to_string());
        self.scroll_focus = true;
        self.confirm_delete = false;
    }
}

fn save(lib: &mut Library, st: &mut RefsState) -> bool {
    match lib.save() {
        Ok(()) => true,
        Err(e) => {
            st.set_status(e, true);
            false
        }
    }
}

/// Add references to the library (and, in the project view, to the
/// project), and say what happened.
fn add_entries(
    lib: &mut Library,
    st: &mut RefsState,
    entries: Vec<Entry>,
    project: Option<&ProjectBib>,
    actions: &mut Vec<Action>,
) {
    let (mut new, mut old) = (Vec::new(), Vec::new());
    for e in entries {
        match lib.add(e) {
            Added::New(k) => new.push(k),
            Added::Exists(k) => old.push(k),
        }
    }
    if !new.is_empty() && !save(lib, st) {
        return;
    }
    let all: Vec<String> = new.iter().chain(&old).cloned().collect();
    let Some(first) = all.first() else {
        st.set_status("No references were found there", true);
        return;
    };
    let mut msg = match (new.len(), old.len()) {
        (1, 0) => format!("Added {} to your library", new[0]),
        (n, 0) => format!("Added {n} references to your library"),
        (0, 1) => format!("Already in your library as {}", old[0]),
        (0, n) => format!("All {n} are already in your library"),
        (n, m) => format!("Added {n} references to your library ({m} were there already)"),
    };
    if let Some(p) = project
        && st.scope == Scope::Project
    {
        let missing: Vec<String> = all.iter().filter(|k| !p.has(k)).cloned().collect();
        if !missing.is_empty() {
            msg.push_str(&format!(" and to {}", p.target.display()));
            actions.push(Action::AddToProject(missing));
        }
    }
    st.set_status(msg, false);
    st.select(first);
    if all.len() > 1 {
        st.picked = all.into_iter().collect();
    }
}

/// The text for a new reference.
const NEW_TEMPLATE: &str =
    "@article{,\n  author  = {},\n  title   = {},\n  journal = {},\n  year    = {},\n}";

/// Parse what the BibTeX editor holds: exactly one entry. An empty key
/// (`@article{,`) is allowed: the library makes one.
fn parse_edited(text: &str) -> Result<Entry, String> {
    static EMPTY_KEY: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(\s*@\s*\w+\s*[{(])\s*,").unwrap());
    const PLACEHOLDER: &str = "omatex-new-key";
    let fixed = EMPTY_KEY.replace(text, format!("${{1}}{PLACEHOLDER},"));
    let p = bib::parse(&fixed);
    if let Some(e) = p.errors.first() {
        return Err(e.clone());
    }
    match p.entries.len() {
        0 => Err("Write one BibTeX entry, such as @article{key, title = {...}}".into()),
        1 => {
            let mut e = p.entries.into_iter().next().unwrap().entry;
            if e.key == PLACEHOLDER {
                e.key.clear();
            }
            if e.fields.iter().all(|(_, v)| v.as_str().trim().is_empty()) {
                return Err("The reference has no fields filled in".into());
            }
            // Empty fields from the template are left out.
            e.fields.retain(|(_, v)| !v.as_str().trim().is_empty());
            Ok(e)
        }
        n => Err(format!("Write one entry at a time (there are {n})")),
    }
}

fn pick_files(title: &'static str) -> Receiver<Vec<PathBuf>> {
    let (tx, rx) = channel();
    let zenity = Path::new("/usr/bin/zenity").exists();
    std::thread::spawn(move || {
        let portal = !zenity || crate::util::file_portal_available();
        let picked = if portal {
            rfd::FileDialog::new()
                .set_title(title)
                .add_filter("References (.bib, .ris)", &["bib", "ris", "txt"])
                .pick_files()
        } else {
            None
        };
        let paths = match picked {
            Some(p) => p,
            None if !portal => std::process::Command::new("zenity")
                .args([
                    "--file-selection",
                    "--multiple",
                    "--separator=\n",
                    &format!("--title={title}"),
                    "--file-filter=References (.bib .ris) | *.bib *.ris *.txt",
                    "--file-filter=All files | *",
                ])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(PathBuf::from)
                        .collect()
                })
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let _ = tx.send(paths);
    });
    rx
}

/// Results that arrived from the background.
fn poll(
    ctx: &egui::Context,
    lib: &mut Library,
    st: &mut RefsState,
    project: Option<&ProjectBib>,
    actions: &mut Vec<Action>,
) {
    if let Some((_, rx)) = &st.lookup {
        match rx.try_recv() {
            Ok(Ok(e)) => {
                st.lookup = None;
                st.add_text.clear();
                add_entries(lib, st, vec![e], project, actions);
            }
            Ok(Err(e)) => {
                st.lookup = None;
                st.set_status(e, true);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(_) => st.lookup = None,
        }
    }
    if let Some(rx) = &st.import_rx {
        match rx.try_recv() {
            Ok(paths) => {
                st.import_rx = None;
                if !paths.is_empty() {
                    import_files(lib, st, &paths);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
            }
            Err(_) => st.import_rx = None,
        }
    }
}

fn import_files(lib: &mut Library, st: &mut RefsState, paths: &[PathBuf]) {
    let mut entries = Vec::new();
    let mut problems = Vec::new();
    for p in paths {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match std::fs::metadata(p) {
            Ok(m) if m.len() > 50 * 1024 * 1024 => {
                problems.push(format!("{name} is too large"));
                continue;
            }
            Err(e) => {
                problems.push(format!("{name}: {e}"));
                continue;
            }
            _ => {}
        }
        match std::fs::read(p) {
            Ok(bytes) => {
                let (es, errs) = bib::parse_any(&String::from_utf8_lossy(&bytes));
                if es.is_empty() && errs.is_empty() {
                    problems.push(format!("{name} has no BibTeX or RIS references"));
                }
                problems.extend(errs.into_iter().map(|e| format!("{name}: {e}")));
                entries.extend(es);
            }
            Err(e) => problems.push(format!("{name}: {e}")),
        }
    }
    let n = entries.len();
    let (mut added, mut dup) = (0, 0);
    let mut first = None;
    for e in entries {
        match lib.add(e) {
            Added::New(k) => {
                added += 1;
                first.get_or_insert(k);
            }
            Added::Exists(_) => dup += 1,
        }
    }
    if added > 0 && !save(lib, st) {
        return;
    }
    let mut msg = if n == 0 {
        String::from("Nothing was imported")
    } else {
        format!(
            "Imported {added} reference{}",
            if added == 1 { "" } else { "s" }
        )
    };
    if dup > 0 {
        msg.push_str(&format!(", {dup} already in your library"));
    }
    if !problems.is_empty() {
        msg.push_str(&format!(
            ". {} could not be read: {}",
            problems.len(),
            problems
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    st.set_status(msg, added == 0 && (!problems.is_empty() || n == 0));
    st.scope = Scope::Library;
    if let Some(k) = first {
        st.select(&k);
    }
}

/// Act on what was typed or pasted in the add box.
fn submit_add(
    settings: &Settings,
    lib: &mut Library,
    st: &mut RefsState,
    project: Option<&ProjectBib>,
    actions: &mut Vec<Action>,
) {
    let text = st.add_text.trim().to_string();
    if text.is_empty() || st.lookup.is_some() {
        return;
    }
    if text.contains('@') && text.contains(['{', '(']) {
        let (entries, errors) = bib::parse_any(&text);
        if entries.is_empty() {
            st.set_status(
                errors
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "That is not a BibTeX entry".into()),
                true,
            );
            return;
        }
        st.add_text.clear();
        add_entries(lib, st, entries, project, actions);
        return;
    }
    let Some(id) = library::identify(&text) else {
        st.set_status(
            "Paste a DOI, an arXiv ID, an ISBN or a BibTeX entry (or a link to a paper)",
            true,
        );
        return;
    };
    // Already there?
    if let library::Ident::Doi(d) = &id
        && let Some(e) = lib
            .entries
            .iter()
            .find(|e| e.doi().is_some_and(|x| x.eq_ignore_ascii_case(d)))
    {
        let e = e.clone();
        st.add_text.clear();
        add_entries(lib, st, vec![e], project, actions);
        return;
    }
    if !settings.online_lookup {
        st.set_status(
            "Online lookups are turned off (Settings → References). Paste the BibTeX instead.",
            true,
        );
        return;
    }
    let what = id.describe();
    st.set_status(format!("Looking up {what}…"), false);
    st.lookup = Some((what, library::spawn_fetch(id)));
}

/// A small coloured label.
fn badge(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .stroke(egui::Stroke::new(
            1.0,
            mix(Color32::TRANSPARENT, color, 0.7),
        ))
        .corner_radius(3.0)
        .inner_margin(egui::Margin::symmetric(5, 0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(color));
        });
}

/// A row of the list; returns its response.
fn row_ui(
    ui: &mut Ui,
    c: &Colors,
    row: &Row,
    focused: bool,
    picked: bool,
    scope: Scope,
) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 46.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if focused {
            mix(c.bg, c.accent, 0.28)
        } else if picked {
            mix(c.bg, c.accent, 0.16)
        } else if resp.hovered() {
            mix(c.bg, c.accent, 0.08)
        } else {
            Color32::TRANSPARENT
        };
        p.rect_filled(rect, 4.0, fill);
        if focused {
            p.rect_filled(
                egui::Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
                1.5,
                c.accent,
            );
        }
        let left = rect.left() + 10.0;
        let right = rect.right() - 8.0;
        let mono = egui::FontId::monospace(12.0);
        let small = egui::FontId::proportional(11.5);
        let body = egui::TextStyle::Body.resolve(ui.style());
        // Line 1: key, then badges and the year on the right.
        let mut x = right;
        let year = &row.meta.year;
        if !year.is_empty() {
            let r = p.text(
                egui::pos2(x, rect.top() + 12.0),
                egui::Align2::RIGHT_CENTER,
                year,
                small.clone(),
                c.dim,
            );
            x = r.left() - 10.0;
        }
        let mark = match scope {
            Scope::Library if row.in_project => Some(("✔ in project", c.success)),
            Scope::Project if !row.in_library => Some(("not in library", c.faint)),
            _ => None,
        };
        if let Some((t, col)) = mark {
            let r = p.text(
                egui::pos2(x, rect.top() + 12.0),
                egui::Align2::RIGHT_CENTER,
                t,
                small.clone(),
                col,
            );
            x = r.left() - 10.0;
        }
        let key_job = egui::text::LayoutJob {
            wrap: egui::text::TextWrapping::truncate_at_width((x - left).max(20.0)),
            ..egui::text::LayoutJob::single_section(
                row.entry.key.clone(),
                egui::TextFormat::simple(mono, c.accent),
            )
        };
        let g = p.layout_job(key_job);
        p.galley(
            egui::pos2(left, rect.top() + 12.0 - g.size().y / 2.0),
            g,
            c.accent,
        );
        // Line 2: who and what.
        let mut job = egui::text::LayoutJob::default();
        if !row.meta.who.is_empty() {
            job.append(
                &row.meta.who,
                0.0,
                egui::TextFormat::simple(body.clone(), c.bright),
            );
            job.append(" · ", 0.0, egui::TextFormat::simple(body.clone(), c.faint));
        }
        let title = if row.meta.title.is_empty() {
            "(no title)"
        } else {
            &row.meta.title
        };
        job.append(title, 0.0, egui::TextFormat::simple(body, c.fg));
        job.wrap = egui::text::TextWrapping::truncate_at_width(right - left);
        let g = p.layout_job(job);
        p.galley(
            egui::pos2(left, rect.top() + 32.0 - g.size().y / 2.0),
            g,
            c.fg,
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::ListItem,
            ui.is_enabled(),
            focused || picked,
            format!("{} {}", row.entry.key, row.meta.title),
        )
    });
    resp
}

fn sort_rows(rows: &mut [Row], sort: Sort) {
    match sort {
        Sort::Author => rows.sort_by(|a, b| {
            (&a.meta.author, &a.meta.year, &a.meta.title).cmp(&(
                &b.meta.author,
                &b.meta.year,
                &b.meta.title,
            ))
        }),
        Sort::Newest => rows.sort_by(|a, b| {
            b.meta
                .year
                .cmp(&a.meta.year)
                .then(a.meta.author.cmp(&b.meta.author))
        }),
        Sort::Title => rows.sort_by(|a, b| bib::fold(&a.meta.title).cmp(&bib::fold(&b.meta.title))),
        Sort::Added => {}
    }
}

/// A change to the library asked for while the list was drawn, made after.
enum Op {
    /// Save project references to the library.
    Keep(Vec<Entry>),
    /// A new reference written by hand.
    Create(Entry),
    Update {
        old: String,
        entry: Entry,
    },
    Remove(Vec<String>),
}

/// The rows to show (searched and sorted), and how many there are before
/// searching.
fn build_rows<'a>(
    lib: &'a Library,
    lib_meta: &'a [Meta],
    project: Option<&'a ProjectBib>,
    scope: Scope,
    search: &str,
    sort: Sort,
) -> (Vec<Row<'a>>, usize) {
    let mut rows: Vec<Row> = match (scope, project) {
        (Scope::Project, Some(p)) => {
            let mut seen = std::collections::HashSet::new();
            p.entries
                .iter()
                .filter(|e| seen.insert(e.entry.key.as_str()))
                .map(|e| Row {
                    entry: &e.entry,
                    meta: &e.meta,
                    in_project: true,
                    in_library: lib.get(&e.entry.key).is_some()
                        || lib.find_same(&e.entry).is_some(),
                    at: Some((e.file.as_path(), e.line)),
                })
                .collect()
        }
        _ => lib
            .entries
            .iter()
            .zip(lib_meta)
            .map(|(e, m)| Row {
                entry: e,
                meta: m,
                in_project: project.is_some_and(|p| p.has(&e.key)),
                in_library: true,
                at: None,
            })
            .collect(),
    };
    let total = rows.len();
    if !search.trim().is_empty() {
        rows.retain(|r| bib::matches(&r.meta.hay, search));
    }
    sort_rows(&mut rows, sort);
    if sort == Sort::Added && scope == Scope::Library {
        rows.reverse();
    }
    (rows, total)
}

fn apply_ops(lib: &mut Library, st: &mut RefsState, ops: Vec<Op>) {
    for op in ops {
        match op {
            Op::Keep(es) => {
                let n = es.len();
                let mut last = None;
                for e in es {
                    let key = e.key.clone();
                    last = Some((key, lib.add(e)));
                }
                if !save(lib, st) {
                    continue;
                }
                let msg = match last {
                    Some((key, added)) if n == 1 => match added {
                        Added::New(k) if k == key => format!("Saved {k} to your library"),
                        Added::New(k) => format!("Saved to your library as {k} ({key} was taken)"),
                        Added::Exists(k) => format!("Already in your library as {k}"),
                    },
                    _ => format!("Saved {n} references to your library"),
                };
                st.set_status(msg, false);
            }
            Op::Create(e) => {
                let added = lib.add(e);
                if !save(lib, st) {
                    continue;
                }
                let (Added::New(key) | Added::Exists(key)) = &added;
                let key = key.clone();
                st.set_status(
                    match added {
                        Added::New(_) => format!("Added {key} to your library"),
                        Added::Exists(_) => format!("Already in your library as {key}"),
                    },
                    false,
                );
                st.edit = None;
                st.scope = Scope::Library;
                st.search.clear();
                st.select(&key);
            }
            Op::Update { old, entry } => {
                let key = entry.key.clone();
                match lib.update(&old, entry) {
                    Ok(()) => {
                        if save(lib, st) {
                            st.set_status(format!("Saved {key}"), false);
                        }
                        st.edit = None;
                        st.select(&key);
                    }
                    Err(e) => {
                        if let Some(ed) = &mut st.edit {
                            ed.error = Some(e);
                        }
                    }
                }
            }
            Op::Remove(keys) => {
                let n = lib.remove(&keys);
                if save(lib, st) {
                    st.set_status(
                        format!(
                            "Deleted {n} reference{} from your library",
                            if n == 1 { "" } else { "s" }
                        ),
                        false,
                    );
                }
                st.confirm_delete = false;
                st.picked.clear();
                st.focus = None;
            }
        }
    }
}

/// The reference manager. `project` is the open project, if any. Returns
/// what the project should do.
pub fn show(
    ui: &mut Ui,
    c: &Colors,
    settings: &Settings,
    lib: &mut Library,
    st: &mut RefsState,
    project: Option<&ProjectBib>,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let ctx = ui.ctx().clone();
    if project.is_none() {
        st.scope = Scope::Library;
    }
    poll(&ctx, lib, st, project, &mut actions);
    if lib.reload_if_changed() {
        st.set_status("The library file changed on disk and was read again", false);
    }
    // Escape closes the editor or the question first.
    if st.wants_escape()
        && !egui::Popup::is_any_open(&ctx)
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        st.edit = None;
        st.confirm_delete = false;
    }

    // Library metadata, made again when the library changes.
    let gen_ = lib.generation();
    if st.lib_meta.as_ref().is_none_or(|(g, _)| *g != gen_) {
        st.lib_meta = Some((gen_, lib.entries.iter().map(Meta::of).collect()));
    }
    let order: Vec<String> = {
        let meta = &st.lib_meta.as_ref().unwrap().1;
        let (rows, _) = build_rows(lib, meta, project, st.scope, &st.search, st.sort);
        rows.iter().map(|r| r.entry.key.clone()).collect()
    };
    // The focus stays on a visible row when there is one.
    if st.edit.is_none() && st.focus.as_ref().is_none_or(|f| !order.contains(f)) {
        st.focus = order.first().cloned();
        st.picked = st.focus.iter().cloned().collect();
        st.anchor = st.focus.clone();
    }
    st.picked.retain(|k| order.contains(k));

    // ------------------------------------------------------------ keyboard
    let search_id = egui::Id::unique("refs-search");
    let add_id = egui::Id::unique("refs-add");
    if st.edit.is_none() && !egui::Popup::is_any_open(&ctx) {
        let focused = ctx.memory(|m| m.focused());
        // Arrows and Enter drive the list from the search box, or when no
        // text field has the keyboard.
        let ours = focused.is_none_or(|f| f == search_id);
        if ours {
            let (up, down, enter) = ctx.input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                )
            });
            let at = st
                .focus
                .as_ref()
                .and_then(|f| order.iter().position(|k| k == f));
            let next = match (up, down, at) {
                (true, _, Some(i)) if i > 0 => Some(i - 1),
                (_, true, Some(i)) if i + 1 < order.len() => Some(i + 1),
                (_, true, None) if !order.is_empty() => Some(0),
                _ => None,
            };
            if let Some(n) = next {
                st.select(&order[n].clone());
            }
            if enter && project.is_some_and(|p| p.can_cite) && !st.picked.is_empty() {
                actions.push(Action::Cite(ordered(&order, &st.picked)));
            }
        }
    }

    // ------------------------------------------------------------ top bar
    // Right to left: the sort and the tabs first, the search box takes the
    // rest of the row.
    let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            egui::ComboBox::from_id_salt("refs-sort")
                .selected_text(st.sort.label(st.scope))
                .width(130.0)
                .show_ui(ui, |ui| {
                    for s in Sort::ALL {
                        ui.selectable_value(&mut st.sort, s, s.label(st.scope));
                    }
                })
                .response
                .on_hover_text("Order of the list");
            if let Some(p) = project {
                ui.add_space(6.0);
                let tabs = [
                    (Scope::Library, format!("Library · {}", lib.entries.len())),
                    (
                        Scope::Project,
                        format!("This project · {}", p.entries.len()),
                    ),
                ];
                for (s, label) in tabs {
                    let on = st.scope == s;
                    let tip = if s == Scope::Project {
                        format!(
                            "References in this project's .bib files ({})",
                            p.target.display()
                        )
                    } else {
                        "Your personal library, shared by all projects".to_string()
                    };
                    if ui
                        .selectable_label(
                            on,
                            RichText::new(label).color(if on { c.on_accent } else { c.fg }),
                        )
                        .on_hover_text(tip)
                        .clicked()
                    {
                        st.scope = s;
                        st.confirm_delete = false;
                        st.edit = None;
                    }
                }
            }
            ui.add_space(6.0);
            if !st.search.is_empty()
                && ui
                    .small_button("✖")
                    .on_hover_text("Clear the search")
                    .clicked()
            {
                st.search.clear();
            }
            let r = ui.add(
                egui::TextEdit::singleline(&mut st.search)
                    .id(search_id)
                    .hint_text("🔍  Search by author, title, year, journal, key or DOI")
                    .desired_width(ui.available_width().max(120.0)),
            );
            if std::mem::take(&mut st.focus_search) {
                r.request_focus();
            }
        },
    );
    ui.add_space(4.0);

    // ------------------------------------------------------------ add bar
    ui.horizontal(|ui| {
        let busy = st.lookup.is_some();
        let w = (ui.available_width() - 260.0).max(200.0);
        let hint = if settings.online_lookup {
            "Add: paste a DOI, arXiv ID, ISBN, a link to a paper, or BibTeX"
        } else {
            "Add: paste BibTeX (online lookups are off)"
        };
        let r = ui.add_enabled(
            !busy,
            egui::TextEdit::singleline(&mut st.add_text)
                .id(add_id)
                .hint_text(hint)
                .desired_width(w),
        );
        let entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if busy {
            ui.add(egui::Spinner::new());
            if let Some((what, _)) = &st.lookup {
                ui.label(RichText::new(what).small().color(c.dim));
            }
        } else if ui
            .add_enabled(!st.add_text.trim().is_empty(), egui::Button::new("Add"))
            .on_hover_text(if st.scope == Scope::Project && project.is_some() {
                "Add to your library and to this project"
            } else {
                "Add to your library"
            })
            .clicked()
            || entered
        {
            submit_add(settings, lib, st, project, &mut actions);
        }
        if !busy {
            if ui
                .add_enabled(st.import_rx.is_none(), egui::Button::new("⬆ Import…"))
                .on_hover_text(
                    "Add the references of .bib or .ris files (from Zotero, Mendeley, JabRef, a publisher…) to your library",
                )
                .clicked()
            {
                st.import_rx = Some(pick_files("Import references"));
            }
            if ui.button("✚ New").on_hover_text("Write a reference by hand").clicked() {
                st.edit = Some(Editing {
                    old_key: None,
                    text: NEW_TEMPLATE.to_string(),
                    error: None,
                });
                st.confirm_delete = false;
            }
        }
    });

    // ------------------------------------------------------------ messages
    if let Some((msg, err)) = st.status.clone() {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(msg)
                    .small()
                    .color(if err { c.error } else { c.dim }),
            );
            if ui.small_button("✖").on_hover_text("Dismiss").clicked() {
                st.status = None;
            }
        });
    }
    if let Some(p) = project {
        notices(ui, c, lib, p, &mut actions);
    }
    if !lib.load_errors.is_empty() && st.scope == Scope::Library {
        ui.label(
            RichText::new(format!(
                "Part of {} could not be read ({}). It is backed up before the library is next saved.",
                lib.path().display(),
                lib.load_errors.first().cloned().unwrap_or_default()
            ))
            .small()
            .color(c.warning),
        );
    }
    ui.add_space(4.0);

    // ------------------------------------------------------------ body
    let meta = st.lib_meta.take();
    let mut ops = Vec::new();
    {
        let lib_ro: &Library = lib;
        let empty = Vec::new();
        let m = meta.as_ref().map_or(&empty, |m| &m.1);
        let (rows, total) = build_rows(lib_ro, m, project, st.scope, &st.search, st.sort);
        let order: Vec<String> = rows.iter().map(|r| r.entry.key.clone()).collect();
        let detail_w = (ui.available_width() * 0.42).clamp(320.0, 460.0);
        let list_w = ui.available_width() - detail_w - 14.0;
        let h = ui.available_height().max(200.0);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                vec2(list_w, h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_size(vec2(list_w, h));
                    egui::Frame::new()
                        .fill(c.deep)
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::same(4))
                        .show(ui, |ui| {
                            ui.set_min_size(vec2(list_w - 8.0, h - 8.0));
                            list_ui(ui, c, st, &rows, total, project, &order, &mut actions);
                        });
                },
            );
            ui.separator();
            ui.allocate_ui_with_layout(
                vec2(detail_w, h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_size(vec2(detail_w, h));
                    egui::ScrollArea::vertical()
                        .id_salt("refs-detail")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(detail_w - 12.0);
                            detail_ui(
                                ui,
                                c,
                                settings,
                                lib_ro,
                                st,
                                &rows,
                                &order,
                                project,
                                &mut actions,
                                &mut ops,
                            );
                        });
                },
            );
        });
    }
    st.lib_meta = meta;
    apply_ops(lib, st, ops);
    actions
}

/// Keys of `picked` in list order.
fn ordered(order: &[String], picked: &BTreeSet<String>) -> Vec<String> {
    order
        .iter()
        .filter(|k| picked.contains(*k))
        .cloned()
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn list_ui(
    ui: &mut Ui,
    c: &Colors,
    st: &mut RefsState,
    rows: &[Row],
    total: usize,
    project: Option<&ProjectBib>,
    order: &[String],
    actions: &mut Vec<Action>,
) {
    if rows.is_empty() {
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            let (head, tip) = if total > 0 {
                ("Nothing matches the search", "Search for an author, a word of the title, a year or a key.")
            } else if st.scope == Scope::Project {
                (
                    "This project has no references yet",
                    "Add one above (it goes into your library too), or pick references in the Library tab and add them to the project.",
                )
            } else {
                (
                    "Your library is empty",
                    "Paste a DOI, an arXiv ID, an ISBN or BibTeX above, or import a .bib or .ris file. References in your library can be cited in any project.",
                )
            };
            ui.label(RichText::new(head).heading().color(c.dim));
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(tip).color(c.faint)).wrap());
        });
        return;
    }
    let scroll = std::mem::take(&mut st.scroll_focus);
    egui::ScrollArea::vertical()
        .id_salt("refs-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for row in rows {
                let key = &row.entry.key;
                let focused = st.focus.as_deref() == Some(key.as_str());
                let picked = st.picked.contains(key);
                let r = row_ui(ui, c, row, focused, picked, st.scope);
                if focused && scroll {
                    r.scroll_to_me(None);
                }
                if r.clicked() {
                    let m = ui.input(|i| i.modifiers);
                    if m.command {
                        if !st.picked.remove(key) {
                            st.picked.insert(key.clone());
                        }
                        st.focus = Some(key.clone());
                        st.anchor = Some(key.clone());
                    } else if m.shift
                        && let Some(a) = st
                            .anchor
                            .as_ref()
                            .and_then(|a| order.iter().position(|k| k == a))
                        && let Some(b) = order.iter().position(|k| k == key)
                    {
                        let (lo, hi) = (a.min(b), a.max(b));
                        st.picked = order[lo..=hi].iter().cloned().collect();
                        st.focus = Some(key.clone());
                    } else {
                        st.select(key);
                        st.scroll_focus = false;
                    }
                    st.edit = None;
                    st.confirm_delete = false;
                }
                if r.double_clicked() {
                    if let Some(p) = project.filter(|p| p.can_cite) {
                        let _ = p;
                        actions.push(Action::Cite(vec![key.clone()]));
                    } else if let Some((f, l)) = row.at {
                        actions.push(Action::Open(f.to_path_buf(), l));
                    }
                }
            }
        });
}

/// Warnings about the project's bibliography, with a button that fixes each.
fn notices(ui: &mut Ui, c: &Colors, lib: &Library, p: &ProjectBib, actions: &mut Vec<Action>) {
    let card = |ui: &mut Ui, color: Color32, add: &mut dyn FnMut(&mut Ui)| {
        egui::Frame::new()
            .fill(mix(c.bg, color, 0.10))
            .stroke(egui::Stroke::new(1.0, mix(c.bg, color, 0.45)))
            .corner_radius(5.0)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| add(ui));
            });
        ui.add_space(3.0);
    };
    if !p.missing.is_empty() {
        let from_lib: Vec<String> = p
            .missing
            .iter()
            .filter(|k| lib.get(k).is_some())
            .cloned()
            .collect();
        let shown: Vec<&str> = p.missing.iter().take(6).map(String::as_str).collect();
        let more = p.missing.len().saturating_sub(shown.len());
        card(ui, c.warning, &mut |ui: &mut Ui| {
            ui.label(RichText::new("⚠").color(c.warning));
            let mut text = format!(
                "{} cited key{} {} no reference: {}",
                p.missing.len(),
                if p.missing.len() == 1 { "" } else { "s" },
                if p.missing.len() == 1 { "has" } else { "have" },
                shown.join(", ")
            );
            if more > 0 {
                text.push_str(&format!(" and {more} more"));
            }
            ui.label(RichText::new(text).color(c.fg));
            if !from_lib.is_empty()
                && ui
                    .button(format!(
                        "Add {} from your library",
                        if from_lib.len() == 1 {
                            "it".to_string()
                        } else {
                            from_lib.len().to_string()
                        }
                    ))
                    .on_hover_text(format!(
                        "Copy {} into {}",
                        from_lib.join(", "),
                        p.target.display()
                    ))
                    .clicked()
            {
                actions.push(Action::AddToProject(from_lib.clone()));
            }
        });
    }
    if !p.loads_bib && (!p.entries.is_empty() || !lib.entries.is_empty()) {
        let (cmd, tip) = if p.biblatex {
            (
                format!("\\addbibresource{{{}}}", p.target.display()),
                "Adds \\addbibresource to the preamble and \\printbibliography before \\end{document}".to_string(),
            )
        } else {
            let stem = p.target.with_extension("");
            (
                format!("\\bibliography{{{}}}", stem.display()),
                format!(
                    "Adds \\bibliographystyle{{plain}} and \\bibliography{{{}}} before \\end{{document}}",
                    stem.display()
                ),
            )
        };
        card(ui, c.accent, &mut |ui: &mut Ui| {
            ui.label(RichText::new("ℹ").color(c.accent));
            ui.label(
                RichText::new(format!(
                    "{} does not load a bibliography yet, so citations print as [?].",
                    p.main_file
                ))
                .color(c.fg),
            );
            if ui
                .button(format!("Add {cmd}"))
                .on_hover_text(tip.as_str())
                .clicked()
            {
                actions.push(Action::LoadBibliography);
            }
        });
    }
    if let Some((f, e)) = p.errors.first() {
        card(ui, c.error, &mut |ui: &mut Ui| {
            ui.label(RichText::new("✖").color(c.error));
            let more = if p.errors.len() > 1 {
                format!(" (and {} more problems)", p.errors.len() - 1)
            } else {
                String::new()
            };
            ui.label(RichText::new(format!("{}: {e}{more}", f.display())).color(c.fg));
        });
    }
}

/// Copy text to the clipboard.
fn copy(ctx: &egui::Context, text: String) {
    crate::editor::view::write_clipboard(ctx, text);
}

#[allow(clippy::too_many_arguments)]
fn detail_ui(
    ui: &mut Ui,
    c: &Colors,
    settings: &Settings,
    lib: &Library,
    st: &mut RefsState,
    rows: &[Row],
    order: &[String],
    project: Option<&ProjectBib>,
    actions: &mut Vec<Action>,
    ops: &mut Vec<Op>,
) {
    let can_cite = project.is_some_and(|p| p.can_cite);
    let cite_tip = |keys: &[String]| -> String {
        if project.is_none() {
            "Open a project to cite".into()
        } else if !can_cite {
            "Open a .tex file in the editor to cite at its cursor".into()
        } else {
            format!(
                "Insert \\{}{{{}}} at the cursor",
                settings.cite_command,
                keys.join(",")
            )
        }
    };

    // ---- the BibTeX editor
    if let Some(ed) = &mut st.edit {
        ui.label(
            RichText::new(if ed.old_key.is_some() {
                "Edit reference"
            } else {
                "New reference"
            })
            .heading()
            .strong(),
        );
        ui.label(
            RichText::new(
                "BibTeX. Leave the key empty (@article{,) to make one from the author, year and title. Empty fields are left out.",
            )
            .small()
            .color(c.dim),
        );
        if ed.old_key.is_none() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Type:").small().color(c.dim));
                for k in bib::KINDS.iter().take(9) {
                    if ui
                        .small_button(*k)
                        .on_hover_text(format!("Start a @{k} entry"))
                        .clicked()
                    {
                        ed.text = template_for(k);
                    }
                }
            });
        }
        ui.add_space(4.0);
        ui.add(
            egui::TextEdit::multiline(&mut ed.text)
                .id(egui::Id::unique("refs-editor"))
                .code_editor()
                .desired_rows(16)
                .desired_width(f32::INFINITY),
        );
        if let Some(e) = &ed.error {
            ui.label(RichText::new(e).color(c.error));
        }
        let mut cancel = false;
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Save").strong()).clicked() {
                match parse_edited(&ed.text) {
                    Err(e) => ed.error = Some(e),
                    Ok(mut e) => match &ed.old_key {
                        None if !e.key.is_empty() && lib.get(&e.key).is_some() => {
                            ed.error =
                                Some(format!("Another reference already has the key {}", e.key));
                        }
                        None => {
                            if !bib::valid_key(&e.key) {
                                e.key.clear();
                            }
                            ops.push(Op::Create(e));
                        }
                        Some(old) => {
                            // An emptied key is made again from the
                            // reference (its own old key counts as free).
                            if e.key.is_empty() {
                                e.key = bib::make_key(&e, |k| k != old && lib.get(k).is_some());
                            }
                            ops.push(Op::Update {
                                old: old.clone(),
                                entry: e,
                            });
                        }
                    },
                }
            }
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });
        if cancel {
            st.edit = None;
        }
        return;
    }

    // ---- several picked
    if st.picked.len() > 1 {
        let keys = ordered(order, &st.picked);
        ui.label(
            RichText::new(format!("{} references", keys.len()))
                .heading()
                .strong(),
        );
        ui.label(
            RichText::new("Ctrl+click adds or removes one, Shift+click picks a range.")
                .small()
                .color(c.dim),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    can_cite,
                    egui::Button::new(RichText::new("Cite all").strong()),
                )
                .on_hover_text(cite_tip(&keys))
                .on_disabled_hover_text(cite_tip(&keys))
                .clicked()
            {
                actions.push(Action::Cite(keys.clone()));
            }
            if let Some(p) = project {
                let out: Vec<String> = keys.iter().filter(|k| !p.has(k)).cloned().collect();
                if st.scope == Scope::Library
                    && ui
                        .add_enabled(
                            !out.is_empty(),
                            egui::Button::new(format!("Add {} to project", out.len())),
                        )
                        .on_hover_text(format!("Copy into {}", p.target.display()))
                        .clicked()
                {
                    actions.push(Action::AddToProject(out));
                }
                if st.scope == Scope::Project {
                    let not_in_lib: Vec<&Row> = rows
                        .iter()
                        .filter(|r| keys.contains(&r.entry.key) && !r.in_library)
                        .collect();
                    if ui
                        .add_enabled(
                            !not_in_lib.is_empty(),
                            egui::Button::new(format!("Save {} to library", not_in_lib.len())),
                        )
                        .on_hover_text("Keep these references in your library, for other projects")
                        .clicked()
                    {
                        ops.push(Op::Keep(
                            not_in_lib.iter().map(|r| r.entry.clone()).collect(),
                        ));
                    }
                }
            }
            if ui
                .button("🗐 Copy BibTeX")
                .on_hover_text("Copy these entries as BibTeX")
                .clicked()
            {
                let text = bib::write_all(
                    rows.iter()
                        .filter(|r| keys.contains(&r.entry.key))
                        .map(|r| r.entry),
                );
                copy(ui.ctx(), text);
                st.set_status(format!("Copied {} entries", keys.len()), false);
            }
            if st.scope == Scope::Library
                && ui
                    .button(RichText::new("🗑 Delete…").color(c.error))
                    .clicked()
            {
                st.confirm_delete = true;
            }
        });
        if st.confirm_delete && st.scope == Scope::Library {
            confirm_delete(ui, c, st, &keys, ops);
        }
        ui.add_space(10.0);
        for k in keys.iter().take(40) {
            if let Some(r) = rows.iter().find(|r| &r.entry.key == k) {
                ui.label(
                    RichText::new(format!("{}  {}", r.entry.key, r.meta.title))
                        .small()
                        .color(c.fg),
                );
            }
        }
        return;
    }

    // ---- one reference
    let Some(row) = st
        .focus
        .as_ref()
        .and_then(|f| rows.iter().find(|r| &r.entry.key == f))
    else {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("📖").size(40.0).color(c.faint));
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    RichText::new(if project.is_some() {
                        "Pick a reference to see it here. ↑ ↓ move, Enter cites, Ctrl+click picks several."
                    } else {
                        "Pick a reference to see it here. ↑ ↓ move, Ctrl+click picks several."
                    })
                    .color(c.faint),
                )
                .wrap(),
            );
        });
        return;
    };
    let e = row.entry;
    let key = e.key.clone();
    let title = if row.meta.title.is_empty() {
        "(no title)".to_string()
    } else {
        row.meta.title.clone()
    };
    ui.add(egui::Label::new(RichText::new(title).size(17.0).strong().color(c.bright)).wrap());
    let authors = e.authors_long();
    if !authors.is_empty() {
        let label = if e.get("author").is_none() {
            format!("{authors} (editors)")
        } else {
            authors
        };
        ui.add(egui::Label::new(RichText::new(label).color(c.fg)).wrap());
    }
    let mut where_ = e.venue();
    let year = e.year();
    if !year.is_empty() {
        if !where_.is_empty() {
            where_.push_str(" · ");
        }
        where_.push_str(&year);
    }
    if !where_.is_empty() {
        ui.add(egui::Label::new(RichText::new(where_).color(c.dim)).wrap());
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let r = ui
            .add(
                egui::Label::new(RichText::new(&key).monospace().color(c.accent))
                    .sense(Sense::click()),
            )
            .on_hover_text("The citation key. Click to copy it.");
        if r.clicked() {
            copy(ui.ctx(), key.clone());
            st.set_status(format!("Copied {key}"), false);
        }
        badge(ui, &format!("@{}", e.kind), c.dim);
        if row.in_project && st.scope == Scope::Library {
            badge(ui, "✔ in project", c.success);
        }
        if let Some((f, l)) = row.at {
            badge(ui, &format!("{}:{}", f.display(), l + 1), c.dim);
        }
    });
    ui.add_space(8.0);

    // Actions.
    ui.horizontal_wrapped(|ui| {
        let keys = vec![key.clone()];
        if project.is_some()
            && ui
                .add_enabled(
                    can_cite,
                    egui::Button::new(
                        RichText::new(format!("Cite  \\{}", settings.cite_command)).strong(),
                    ),
                )
                .on_hover_text(cite_tip(&keys))
                .on_disabled_hover_text(cite_tip(&keys))
                .clicked()
        {
            actions.push(Action::Cite(keys.clone()));
        }
        if let Some(p) = project {
            if st.scope == Scope::Library {
                if row.in_project {
                    ui.add_enabled(false, egui::Button::new("✔ In project"))
                        .on_disabled_hover_text(format!("{} has {key}", p.target.display()));
                } else if ui
                    .button("Add to project")
                    .on_hover_text(format!(
                        "Copy into {} without citing it yet",
                        p.target.display()
                    ))
                    .clicked()
                {
                    actions.push(Action::AddToProject(keys.clone()));
                }
            } else {
                if let Some((f, l)) = row.at
                    && ui
                        .button("Show in editor")
                        .on_hover_text(format!("Open {} at line {}", f.display(), l + 1))
                        .clicked()
                {
                    actions.push(Action::Open(f.to_path_buf(), l));
                }
                if row.in_library {
                    ui.add_enabled(false, egui::Button::new("✔ In library"));
                } else if ui
                    .button("Save to library")
                    .on_hover_text("Keep this reference in your library, for other projects")
                    .clicked()
                {
                    ops.push(Op::Keep(vec![e.clone()]));
                }
            }
        }
        if ui
            .button("🗐 Copy")
            .on_hover_text("Copy the BibTeX entry")
            .clicked()
        {
            copy(ui.ctx(), e.to_bibtex());
            st.set_status(format!("Copied the BibTeX of {key}"), false);
        }
        if st.scope == Scope::Library {
            if ui
                .button("Edit")
                .on_hover_text("Edit the BibTeX of this reference")
                .clicked()
            {
                st.edit = Some(Editing {
                    old_key: Some(key.clone()),
                    text: e.to_bibtex(),
                    error: None,
                });
                st.confirm_delete = false;
            }
            if ui
                .button(RichText::new("🗑").color(c.error))
                .on_hover_text("Delete from your library")
                .clicked()
            {
                st.confirm_delete = true;
            }
        }
    });
    if st.confirm_delete && st.scope == Scope::Library {
        confirm_delete(ui, c, st, std::slice::from_ref(&key), ops);
        return;
    }
    if let Some(link) = e
        .link()
        .filter(|l| l.starts_with("https://") || l.starts_with("http://"))
    {
        ui.add_space(4.0);
        let shown: String = link.chars().take(70).collect();
        if ui
            .add(
                egui::Label::new(RichText::new(format!("{shown} ↗")).small().color(c.accent))
                    .sense(Sense::click()),
            )
            .on_hover_text("Open in the browser")
            .clicked()
        {
            crate::util::open_external(Path::new(&link));
        }
    }
    ui.add_space(8.0);
    ui.label(RichText::new("REFERENCE").small().strong().color(c.accent));
    ui.add(egui::Label::new(RichText::new(e.citation()).color(c.fg)).wrap());
    if let Some(a) = e.get("abstract") {
        ui.add_space(8.0);
        ui.label(RichText::new("ABSTRACT").small().strong().color(c.accent));
        ui.add(egui::Label::new(RichText::new(bib::clean(a)).small().color(c.dim)).wrap());
    }
    ui.add_space(8.0);
    ui.label(RichText::new("BIBTEX").small().strong().color(c.accent));
    egui::Frame::new()
        .fill(c.deep)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(
                    RichText::new(e.to_bibtex())
                        .monospace()
                        .size(11.5)
                        .color(c.fg),
                )
                .wrap()
                .selectable(true),
            );
        });
}

fn confirm_delete(ui: &mut Ui, c: &Colors, st: &mut RefsState, keys: &[String], ops: &mut Vec<Op>) {
    ui.add_space(6.0);
    egui::Frame::new()
        .fill(mix(c.bg, c.error, 0.12))
        .stroke(egui::Stroke::new(1.0, mix(c.bg, c.error, 0.5)))
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let what = if keys.len() == 1 {
                keys[0].clone()
            } else {
                format!("these {} references", keys.len())
            };
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Delete {what} from your library? Projects keep their own copies."
                    ))
                    .color(c.fg),
                )
                .wrap(),
            );
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new("Delete").color(c.error).strong())
                    .clicked()
                {
                    ops.push(Op::Remove(keys.to_vec()));
                }
                if ui.button("Cancel").clicked() {
                    st.confirm_delete = false;
                }
            });
        });
}

/// An empty entry of a type, with the fields it usually needs.
fn template_for(kind: &str) -> String {
    let fields: &[&str] = match kind {
        "article" => &[
            "author", "title", "journal", "year", "volume", "number", "pages", "doi",
        ],
        "book" => &["author", "title", "publisher", "year", "address", "isbn"],
        "inproceedings" => &[
            "author",
            "title",
            "booktitle",
            "year",
            "pages",
            "publisher",
            "doi",
        ],
        "incollection" => &[
            "author",
            "title",
            "booktitle",
            "editor",
            "publisher",
            "year",
            "pages",
        ],
        "inbook" => &["author", "title", "chapter", "publisher", "year", "pages"],
        "phdthesis" | "mastersthesis" => &["author", "title", "school", "year"],
        "techreport" => &["author", "title", "institution", "number", "year"],
        "online" => &["author", "title", "url", "urldate", "year"],
        _ => &["author", "title", "howpublished", "year", "note"],
    };
    let w = fields.iter().map(|f| f.len()).max().unwrap_or(0);
    let mut s = format!("@{kind}{{,\n");
    for f in fields {
        s.push_str(&format!("  {f:<w$} = {{}},\n"));
    }
    s.push('}');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_bibtex_is_checked() {
        let e = parse_edited(
            NEW_TEMPLATE
                .replace("title   = {}", "title   = {Hello}")
                .as_str(),
        )
        .unwrap();
        assert_eq!(e.key, "");
        assert_eq!(e.fields.len(), 1, "empty fields are dropped");
        assert_eq!(e.get("title"), Some("Hello"));
        assert!(parse_edited(NEW_TEMPLATE).is_err(), "nothing filled in");
        assert!(parse_edited("@book{a, title={A}}\n@book{b, title={B}}").is_err());
        assert!(parse_edited("just words").is_err());
        assert!(parse_edited("@book{a, title = }").is_err());
        let e = parse_edited("@book{mine, title={T}}").unwrap();
        assert_eq!(e.key, "mine");
        for k in bib::KINDS {
            let t = template_for(k)
                .replace("title", "title")
                .replacen("{}", "{x}", 1);
            assert!(parse_edited(&t).is_ok(), "{k}: {t}");
        }
    }

    #[test]
    fn adding_reports_and_copies_into_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::load(dir.path().join("library.bib"));
        let mut st = RefsState::default();
        let p = ProjectBib {
            target: "references.bib".into(),
            ..Default::default()
        };
        let mut actions = Vec::new();
        st.scope = Scope::Project;
        st.add_text =
            "@book{k1, title={One}, author={A. Bee}, year={2001}}\n@book{k2, title={Two}}".into();
        submit_add(
            &Settings::default(),
            &mut lib,
            &mut st,
            Some(&p),
            &mut actions,
        );
        assert_eq!(lib.entries.len(), 2);
        assert_eq!(
            actions,
            vec![Action::AddToProject(vec!["k1".into(), "k2".into()])]
        );
        assert!(st.add_text.is_empty());
        assert_eq!(
            st.status.as_ref().unwrap().0,
            "Added 2 references to your library and to references.bib"
        );
        assert_eq!(st.picked.len(), 2);
        // Again: already there, nothing written twice.
        actions.clear();
        st.add_text = "@book{other, title={One}, year={2001}}".into();
        submit_add(&Settings::default(), &mut lib, &mut st, None, &mut actions);
        assert_eq!(lib.entries.len(), 2);
        assert_eq!(
            st.status.as_ref().unwrap().0,
            "Already in your library as k1"
        );
        // Not something that can be looked up.
        st.add_text = "hello there".into();
        submit_add(&Settings::default(), &mut lib, &mut st, None, &mut actions);
        assert!(st.status.as_ref().unwrap().1);
        // Lookups off.
        let off = Settings {
            online_lookup: false,
            ..Default::default()
        };
        st.add_text = "10.1000/xyz".into();
        submit_add(&off, &mut lib, &mut st, None, &mut actions);
        assert!(st.lookup.is_none());
        assert!(st.status.as_ref().unwrap().0.contains("turned off"));
    }

    #[test]
    fn imports_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = Library::load(dir.path().join("library.bib"));
        let mut st = RefsState::default();
        let a = dir.path().join("a.bib");
        let b = dir.path().join("b.ris");
        std::fs::write(&a, "@book{x, title={X}}\n@book{y, title={Y}}").unwrap();
        std::fs::write(
            &b,
            "TY  - JOUR\nTI  - Z\nAU  - Doe, J.\nPY  - 2020\nER  - \n",
        )
        .unwrap();
        import_files(&mut lib, &mut st, &[a, b, dir.path().join("missing.bib")]);
        assert_eq!(lib.entries.len(), 3);
        let (msg, err) = st.status.clone().unwrap();
        assert!(
            msg.starts_with("Imported 3 references. 1 could not be read"),
            "{msg}"
        );
        assert!(!err);
        assert_eq!(lib.entries[2].key, "doe2020z");
        assert!(
            std::fs::read_to_string(dir.path().join("library.bib"))
                .unwrap()
                .contains("@article{doe2020z,")
        );
    }
}
