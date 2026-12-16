//! The project view: file tree | editor | PDF (or history), like Overleaf.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Color32, RichText, TextureHandle};

use crate::app::{JobMsg, Shared, ToastKind};
use crate::compile::{self, CompileResult, Level, StopHandle};
use crate::config::{Engine, Layout, Settings};
use crate::editor::buffer::{Buffer, Pos};
use crate::editor::complete::ProjectIndex;
use crate::editor::view::EditorView;
use crate::editor::vim::{Effect, Mode, Vim};
use crate::git::{self, Commit, RefName, Refs, Signature};
use crate::pdf::{PdfAction, PdfViewer, Tint};
use crate::project::Project;
use crate::refs_view::{self, ProjectBib, ProjectEntry};
use crate::share::{self, Incoming};
use crate::share_view::{self, MergeAction};
use crate::theme::Colors;
use crate::util;

mod chat_ui;
mod live_sync;
mod review_ui;

pub enum WsAction {
    None,
    Home,
    Open(String),
}

#[derive(Clone)]
struct Node {
    name: String,
    rel: PathBuf,
    is_dir: bool,
    children: Vec<Node>,
}

enum Doc {
    Text {
        buf: Buffer,
        cursor: Pos,
        mtime: Option<SystemTime>,
        eol: bool,
    },
    Image {
        tex: TextureHandle,
        size: [usize; 2],
    },
    Binary {
        bytes: u64,
    },
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum RightPane {
    Pdf,
    History,
}

/// What a branch or tag operation may have changed.
#[derive(Clone, PartialEq, Eq, Debug)]
enum RefKind {
    /// Only branches or tags.
    Refs,
    /// The files too (switching, merging): open files are reloaded.
    Files,
    /// Deleting this branch; git may refuse when its versions would be lost.
    DeleteBranch(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GitOp {
    Auto,
    Manual,
    Restore,
}

enum Modal {
    NewEntry {
        dir: PathBuf,
        name: String,
        folder: bool,
    },
    Rename {
        rel: PathBuf,
        name: String,
    },
    Delete {
        rel: PathBuf,
    },
    Commit {
        message: String,
    },
    Restore {
        hash: String,
        short: String,
        when: String,
    },
    RenameProject {
        name: String,
    },
    SaveTemplate {
        name: String,
        desc: String,
    },
    NewBranch {
        name: String,
        /// A commit, or `HEAD`.
        start: String,
        /// How the start is described ("the current version", a hash).
        label: String,
        switch: bool,
    },
    RenameBranch {
        old: String,
        name: String,
    },
    /// `force`: git refused because the branch has versions found nowhere else.
    DeleteBranch {
        name: String,
        force: bool,
    },
    Merge {
        name: String,
        into: String,
    },
    NewTag {
        name: String,
        message: String,
        target: String,
        label: String,
    },
    DeleteTag {
        name: String,
    },
}

/// Change-file work done in the background.
enum ShareMsg {
    /// A change file was written.
    Sent(Result<PathBuf, String>),
    /// No file was chosen.
    Cancelled,
    /// A change file was read and its merge planned.
    Planned(Result<Incoming, String>),
    /// The merge is done (a message for the user).
    Merged(Result<String, String>),
}

#[derive(Default)]
struct History {
    commits: Vec<Commit>,
    loading: Option<Receiver<Result<Vec<Commit>, String>>>,
    selected: Option<String>,
    patch: Option<(String, String)>,
    /// The selected version's signature (`None` inside: not signed).
    signature: Option<(String, Option<Signature>)>,
    patch_rx: Option<Receiver<PatchLoad>>,
    error: Option<String>,
    refs: Refs,
    refs_rx: Option<Receiver<Result<Refs, String>>>,
}

/// A version's patch and signature.
type PatchLoad = (String, Result<String, String>, Option<Signature>);

pub struct Workspace {
    pub project: Project,
    files: PathBuf,
    tree: Vec<Node>,
    tree_at: Instant,
    /// Files seen by the last tree scan, to notice added or removed files.
    tree_files: Vec<PathBuf>,
    /// The completion index being rebuilt in the background.
    index_rx: Option<Receiver<ProjectIndex>>,
    /// Something changed while the index was being rebuilt.
    index_stale: bool,
    expanded: HashSet<PathBuf>,
    selected_dir: PathBuf,
    docs: HashMap<PathBuf, Doc>,
    current: Option<PathBuf>,
    vim: Vim,
    view: EditorView,
    pdf: PdfViewer,
    /// The right pane's share of the window width, kept when the window is
    /// resized or the pane comes back after another layout.
    right_frac: Option<f32>,
    /// Window width last frame, and whether the right pane was shown.
    last_win_w: f32,
    right_shown: bool,
    compile_rx: Option<Receiver<CompileResult>>,
    compile_stop: StopHandle,
    compile_started: Instant,
    compile_queued: bool,
    last_result: Option<CompileResult>,
    show_log: bool,
    raw_log: bool,
    git_rx: Option<Receiver<(GitOp, Result<Option<String>, String>)>>,
    last_commit_try: Instant,
    last_commit: Option<(SystemTime, String)>,
    right: RightPane,
    history: History,
    /// A branch or tag operation running in the background.
    ref_rx: Option<(Receiver<Result<String, String>>, RefKind)>,
    /// The "Branches & tags" window is open.
    git_manager: bool,
    modal: Option<Modal>,
    last_edit: Option<Instant>,
    compile_due: Option<Instant>,
    file_check_at: Instant,
    closed: bool,
    /// Cursor positions saved when the project was last closed, for files
    /// not opened yet this time.
    remembered: HashMap<PathBuf, Pos>,
    /// Whether opening a file goes to its remembered position.
    restore_positions: bool,
    upload_rx: Option<Receiver<Vec<PathBuf>>>,
    /// The last dictionary error shown, so it is shown once.
    spell_error: Option<String>,
    /// Word count of the document, when shown.
    stats: Option<crate::wordcount::Counts>,
    /// What the count was made from (main file, buffer versions) and when.
    stats_key: Option<u64>,
    stats_at: Option<Instant>,
    has_zenity: bool,
    /// The reference manager window is open.
    refs_open: bool,
    /// The project's bibliography as the reference manager shows it, and
    /// when it was read.
    refs_bib: Option<(Instant, ProjectBib)>,
    /// The library (generation, offered or not) given to the completion index.
    index_library: Option<(u64, bool)>,
    /// Change-file work running in the background.
    share_rx: Option<Receiver<ShareMsg>>,
    /// The live session's state in this window.
    live: live_sync::LiveState,
    /// The file outline under the file tree.
    outline: crate::outline::Outline,
    /// The outline's height when open, and whether it was open last frame
    /// (reopening brings back that height).
    outline_h: Option<f32>,
    outline_was_open: bool,
    /// Tracked changes and comments (Overleaf's review).
    review: crate::review::Review,
    review_ui: review_ui::ReviewUi,
    /// Who this frame's edits are tracked for (Reviewing mode).
    review_who: Option<crate::review::Who>,
    /// Messages with the others in live sessions.
    chat: crate::chat::Chat,
    chat_ui: chat_ui::ChatUi,
    /// Live session host: the project being packed for an allowed guest.
    admit_rx: Option<Receiver<(String, Result<Vec<u8>, String>)>>,
    /// Changes from a change file, shown in the merge screen.
    incoming: Option<Incoming>,
    /// A change file to get once the project is open (from the home screen).
    pub pending_changes: Option<PathBuf>,
}

fn scan(dir: &Path, rel: &Path) -> Vec<Node> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir.join(rel)) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git"
            || name.starts_with(".omatex-tmp")
            || (name.starts_with('.') && name.contains(".omatex-tmp-"))
        {
            continue;
        }
        let r = rel.join(&name);
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let children = if is_dir { scan(dir, &r) } else { Vec::new() };
        out.push(Node {
            name,
            rel: r,
            is_dir,
            children,
        });
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

fn all_files(nodes: &[Node], out: &mut Vec<PathBuf>) {
    for n in nodes {
        if n.is_dir {
            all_files(&n.children, out);
        } else {
            out.push(n.rel.clone());
        }
    }
}

fn file_icon(name: &str, is_dir: bool, open: bool) -> &'static str {
    if is_dir {
        return if open { "🗁" } else { "🗀" };
    }
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "tex" | "ltx" | "sty" | "cls" => "📝",
        "bib" | "bst" => "📚",
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "eps" => "🖼",
        "pdf" => "📕",
        _ => "🗋",
    }
}

/// Files the LaTeX formatter understands.
/// Files whose prose is spell checked: TeX documents, not packages.
fn is_prose_source(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "tex" | "ltx"))
}

/// What starts a line comment in this file, for `gc`. TeX and its
/// relatives use `%`; files with no line comments (Markdown, plain text)
/// have none.
fn comment_marker(p: &Path) -> Option<&'static str> {
    let name = p.file_name()?.to_str()?.to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "makefile" | "latexmkrc" | ".latexmkrc" | ".gitignore"
    ) {
        return Some("#");
    }
    let ext = p.extension().and_then(|e| e.to_str())?.to_ascii_lowercase();
    match ext.as_str() {
        "tex" | "ltx" | "sty" | "cls" | "tikz" | "bib" | "bst" | "dtx" | "ins" | "def" | "cfg"
        | "clo" | "fd" | "bbx" | "cbx" | "lbx" | "pgf" | "mp" | "m" => Some("%"),
        "py" | "sh" | "bash" | "zsh" | "toml" | "yml" | "yaml" | "r" | "pl" | "rb" | "conf"
        | "cmake" | "mk" | "gp" | "gnuplot" => Some("#"),
        "lua" | "hs" | "sql" => Some("--"),
        "c" | "h" | "cpp" | "hpp" | "cc" | "rs" | "js" | "ts" | "java" | "go" | "asy" => Some("//"),
        "vim" => Some("\""),
        _ => None,
    }
}

fn is_tex_source(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "tex" | "ltx" | "sty" | "cls" | "tikz"
        )
    })
}

/// A saved relative path, if it stays inside the project.
fn safe_rel(s: &str) -> Option<PathBuf> {
    let p = PathBuf::from(s);
    let ok = !s.is_empty()
        && p.components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
    ok.then_some(p)
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl Workspace {
    pub fn open(
        ctx: &egui::Context,
        project: Project,
        settings: &Settings,
        colors: &Colors,
    ) -> Result<Self, String> {
        let files = project.files_dir();
        if !files.is_dir() {
            return Err(format!(
                "The project folder is missing: {}",
                files.display()
            ));
        }
        if !git::is_repo(&files) {
            git::init(&files)?;
            let _ = git::commit_all(&files, "Start version history");
        }
        let tree = scan(&files, Path::new(""));
        let mut ws = Self {
            files: files.clone(),
            tree,
            tree_at: Instant::now(),
            tree_files: Vec::new(),
            index_rx: None,
            index_stale: false,
            expanded: HashSet::new(),
            selected_dir: PathBuf::new(),
            docs: HashMap::new(),
            current: None,
            vim: Vim::new(),
            view: EditorView::new(egui::Id::unique(("editor", &project.id))),
            pdf: PdfViewer::new(ctx),
            right_frac: None,
            last_win_w: 0.0,
            right_shown: false,
            compile_rx: None,
            compile_stop: StopHandle::default(),
            compile_started: Instant::now(),
            compile_queued: false,
            last_result: None,
            show_log: false,
            raw_log: false,
            git_rx: None,
            last_commit_try: Instant::now(),
            last_commit: None,
            right: RightPane::Pdf,
            history: History::default(),
            ref_rx: None,
            git_manager: false,
            modal: None,
            last_edit: None,
            compile_due: None,
            file_check_at: Instant::now(),
            closed: false,
            remembered: HashMap::new(),
            restore_positions: false,
            upload_rx: None,
            spell_error: None,
            stats: None,
            stats_key: None,
            stats_at: None,
            has_zenity: Path::new("/usr/bin/zenity").exists(),
            refs_open: false,
            refs_bib: None,
            index_library: None,
            share_rx: None,
            admit_rx: None,
            live: Default::default(),
            outline: Default::default(),
            outline_h: None,
            outline_was_open: false,
            review: crate::review::Review::load(&project.dir.join("review.json")),
            review_ui: Default::default(),
            review_who: None,
            chat: Self::load_chat(&project.dir),
            chat_ui: Default::default(),
            incoming: None,
            pending_changes: None,
            project,
        };
        // Open the review panel when there is something to review.
        let (changes, threads) = ws.review_counts();
        ws.review_ui.open = changes + threads > 0;
        ws.apply_settings(settings, colors);
        // Expand the folders of the main file.
        let main = PathBuf::from(&ws.project.meta.main_file);
        let mut restore = None;
        let mut anc = main.parent();
        while let Some(a) = anc.filter(|a| !a.as_os_str().is_empty()) {
            ws.expanded.insert(a.to_path_buf());
            anc = a.parent();
        }
        // Positions from last time, unless they are too old to be useful.
        if let Some(p) = ws
            .project
            .load_positions()
            .filter(|p| p.fresh(crate::project::now(), settings.restore_position_days))
        {
            for (f, [line, col]) in &p.cursors {
                if let Some(f) = safe_rel(f) {
                    ws.remembered.insert(f, Pos::new(*line, *col));
                }
            }
            ws.restore_positions = settings.restore_position;
            if ws.restore_positions {
                restore = p
                    .file
                    .as_deref()
                    .and_then(safe_rel)
                    .filter(|f| ws.files.join(f).is_file());
            }
        }
        let first = if let Some(f) = restore {
            Some(f)
        } else if ws.files.join(&main).is_file() {
            Some(main)
        } else {
            let mut v = Vec::new();
            all_files(&ws.tree, &mut v);
            v.into_iter()
                .find(|p| p.extension().is_some_and(|e| e == "tex"))
        };
        if let Some(f) = first {
            ws.open_file(ctx, &f, None);
        }
        let pdf = ws.project.pdf_path();
        if pdf.exists() {
            ws.pdf.load(&pdf);
        }
        ws.refresh_last_commit();
        ws.refresh_index();
        ws.start_compile();
        Ok(ws)
    }

    fn apply_settings(&mut self, s: &Settings, c: &Colors) {
        self.vim.opts.relative_number = s.relative_number;
        self.vim.opts.wrap = s.wrap;
        self.vim.opts.shiftwidth = s.shiftwidth;
        self.vim.opts.textwidth = if s.hard_wrap { s.text_width } else { 0 };
        self.vim.opts.unnamedplus = s.clipboard_unnamedplus;
        self.vim.opts.autopairs = s.autopairs;
        self.vim.opts.complete = s.tab_complete;
        self.vim.opts.autocomplete = s.complete_while_typing;
        self.vim.opts.spell = s.spell_check;
        self.vim.opts.vim = s.vim_mode;
        self.pdf.vim = s.vim_mode;
        let macros = if s.tab_macros {
            s.macros.clone()
        } else {
            Vec::new()
        };
        if *self.vim.macros != macros {
            self.vim.macros = std::rc::Rc::new(macros);
        }
        self.pdf.set_tint(s.pdf_theme_colors.then_some(Tint {
            paper: c.bg,
            ink: c.fg,
        }));
    }

    /// Hand the shared dictionary to the editor once it has loaded.
    fn poll_spell(&mut self, ctx: &egui::Context, code: &str) {
        if !self.vim.opts.spell {
            return;
        }
        match crate::spell::shared(code) {
            crate::spell::Status::Ready(s) => {
                if self
                    .vim
                    .spell
                    .as_ref()
                    .is_none_or(|old| !std::rc::Rc::ptr_eq(old, &s))
                {
                    self.vim.spell = Some(s);
                    ctx.request_repaint();
                }
            }
            crate::spell::Status::Loading => {
                self.vim.spell = None;
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            crate::spell::Status::Failed(e) => {
                self.vim.spell = None;
                if self.spell_error.as_deref() != Some(e.as_str()) {
                    self.vim.set_message(e.clone(), true);
                    self.spell_error = Some(e);
                }
            }
        }
    }

    pub fn on_settings_changed(&mut self, s: &Settings, c: &Colors) {
        self.apply_settings(s, c);
    }

    pub fn on_theme_changed(&mut self, s: &Settings, c: &Colors) {
        self.pdf.set_tint(s.pdf_theme_colors.then_some(Tint {
            paper: c.bg,
            ink: c.fg,
        }));
    }

    fn refresh_last_commit(&mut self) {
        if let Ok(log) = git::log(&self.files, 1)
            && let Some(c) = log.first()
        {
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(c.time.max(0) as u64);
            self.last_commit = Some((t, c.short.clone()));
        }
    }

    // ------------------------------------------------------------------ files

    fn current_text(&mut self) -> Option<(&mut Buffer, &mut Pos)> {
        let cur = self.current.clone()?;
        match self.docs.get_mut(&cur) {
            Some(Doc::Text { buf, cursor, .. }) => Some((buf, cursor)),
            _ => None,
        }
    }

    fn stash_cursor(&mut self) {
        let c = self.vim.cursor;
        if let Some((_, cursor)) = self.current_text() {
            *cursor = c;
        }
    }

    fn open_file(&mut self, ctx: &egui::Context, rel: &Path, line: Option<usize>) {
        let rel = rel.to_path_buf();
        self.vim.close_completion();
        let path = self.files.join(&rel);
        if !path.is_file() {
            return;
        }
        if self.current.as_ref() != Some(&rel) {
            self.save_current_quiet();
            self.stash_cursor();
        }
        if !self.docs.contains_key(&rel) {
            let doc = match std::fs::read(&path) {
                Ok(bytes) if util::looks_textual(&bytes) => {
                    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
                    let eol = text.ends_with('\n');
                    let body = if eol {
                        &text[..text.len() - 1]
                    } else {
                        &text[..]
                    };
                    // Where the cursor was when the project was last closed.
                    let remembered = self.remembered.remove(&rel);
                    Doc::Text {
                        buf: Buffer::from_str(body),
                        cursor: remembered
                            .filter(|_| self.restore_positions)
                            .unwrap_or_default(),
                        mtime: mtime(&path),
                        eol,
                    }
                }
                Ok(bytes) if util::is_image(&rel) => match image::load_from_memory(&bytes) {
                    Ok(img) => {
                        let img = img.to_rgba8();
                        let size = [img.width() as usize, img.height() as usize];
                        let ci = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                        let tex = ctx.load_texture(
                            format!("img-{}", rel.display()),
                            ci,
                            egui::TextureOptions::LINEAR,
                        );
                        Doc::Image { tex, size }
                    }
                    Err(_) => Doc::Binary {
                        bytes: bytes.len() as u64,
                    },
                },
                Ok(bytes) => Doc::Binary {
                    bytes: bytes.len() as u64,
                },
                Err(_) => return,
            };
            self.docs.insert(rel.clone(), doc);
        }
        let mut cursor = Pos::default();
        if let Some(Doc::Text { buf, cursor: c, .. }) = self.docs.get_mut(&rel) {
            cursor = *c;
            if let Some(l) = line {
                let l = l.saturating_sub(1).min(buf.last_line());
                cursor = Pos::new(l, buf.first_non_blank(l));
            }
            cursor = buf.clamp(cursor, false);
        }
        let switched = self.current.as_ref() != Some(&rel);
        self.current = Some(rel.clone());
        self.vim.reset_for_buffer(cursor);
        if switched {
            self.view.reset();
        } else {
            self.view.center_cursor();
        }
        self.view.focus();
        if let Some(parent) = rel.parent() {
            let mut a = Some(parent);
            while let Some(p) = a.filter(|p| !p.as_os_str().is_empty()) {
                self.expanded.insert(p.to_path_buf());
                a = p.parent();
            }
            self.selected_dir = parent.to_path_buf();
        }
    }

    fn write_doc(files: &Path, rel: &Path, doc: &mut Doc) -> Result<bool, String> {
        if let Doc::Text {
            buf,
            mtime: mt,
            eol,
            ..
        } = doc
        {
            if !buf.is_dirty() {
                return Ok(false);
            }
            let mut text = buf.to_string();
            if *eol {
                text.push('\n');
            }
            let path = files.join(rel);
            util::write_atomic(&path, text.as_bytes())
                .map_err(|e| format!("Could not save {}: {e}", rel.display()))?;
            buf.mark_saved();
            *mt = mtime(&path);
            return Ok(true);
        }
        Ok(false)
    }

    fn save_current_quiet(&mut self) {
        let Some(cur) = self.current.clone() else {
            return;
        };
        if let Some(doc) = self.docs.get_mut(&cur) {
            let _ = Self::write_doc(&self.files, &cur, doc);
        }
    }

    fn save_all(&mut self) -> Result<(), String> {
        if self.any_dirty() {
            self.refresh_index();
        }
        let mut err = None;
        for (rel, doc) in self.docs.iter_mut() {
            if let Err(e) = Self::write_doc(&self.files, rel, doc) {
                err = Some(e);
            }
        }
        err.map_or(Ok(()), Err)
    }

    /// Format the open TeX file. `report` shows the outcome in the status
    /// line; errors are always shown.
    fn format_current(&mut self, sh: &mut Shared, report: bool) {
        let Some(cur) = self.current.clone() else {
            return;
        };
        let Some(Doc::Text { buf, .. }) = self.docs.get_mut(&cur) else {
            return;
        };
        if !is_tex_source(&cur) {
            if report {
                self.vim.set_message(
                    "Only TeX files (.tex, .sty, .cls, ...) can be formatted",
                    true,
                );
            }
            return;
        }
        self.vim.can_format = true;
        match self.vim.format_document(buf) {
            Ok(changed) => {
                if report {
                    self.vim.set_message(
                        if changed {
                            "Formatted"
                        } else {
                            "Already formatted"
                        },
                        false,
                    );
                }
                if changed {
                    self.last_edit = Some(Instant::now());
                    if sh.settings.auto_compile {
                        self.compile_due = Some(Instant::now() + Duration::from_millis(1500));
                    }
                }
            }
            Err(e) => self.vim.set_message(e, true),
        }
    }

    fn any_dirty(&self) -> bool {
        self.docs
            .values()
            .any(|d| matches!(d, Doc::Text { buf, .. } if buf.is_dirty()))
    }

    /// Re-read open documents changed on disk (e.g. by git restore or another
    /// editor). Unsaved local edits win.
    fn reload_changed(&mut self, force: bool) {
        let mut gone = Vec::new();
        for (rel, doc) in self.docs.iter_mut() {
            let path = self.files.join(rel);
            if !path.exists() {
                gone.push(rel.clone());
                continue;
            }
            if let Doc::Text {
                buf,
                mtime: mt,
                eol,
                cursor,
            } = doc
            {
                let now = mtime(&path);
                if now != *mt
                    && (force || !buf.is_dirty())
                    && let Ok(text) = std::fs::read_to_string(&path)
                {
                    let text = text.replace("\r\n", "\n");
                    let new_eol = text.ends_with('\n');
                    let body = if new_eol {
                        &text[..text.len() - 1]
                    } else {
                        &text[..]
                    };
                    if body != buf.to_string() {
                        // Edits from outside are not tracked; ours before
                        // them are.
                        let who = self.review_who.as_ref();
                        let a = review_ui::seen(&mut self.review, rel, buf, who);
                        buf.replace_all(body, *cursor);
                        if a | review_ui::seen(&mut self.review, rel, buf, None) {
                            self.review_ui.touch();
                        }
                    }
                    buf.mark_saved();
                    *eol = new_eol;
                    *mt = now;
                }
            }
        }
        for g in gone {
            self.docs.remove(&g);
            if self.current.as_ref() == Some(&g) {
                self.current = None;
            }
        }
        // Keep the Vim cursor valid for the current buffer.
        if let Some(cur) = self.current.clone()
            && let Some(Doc::Text { buf, .. }) = self.docs.get(&cur)
        {
            self.vim.cursor = buf.clamp(
                self.vim.cursor,
                matches!(self.vim.mode(), Mode::Insert | Mode::Replace),
            );
        }
    }

    fn rescan(&mut self) {
        self.tree = scan(&self.files, Path::new(""));
        self.tree_at = Instant::now();
        let mut files = Vec::new();
        all_files(&self.tree, &mut files);
        if files != self.tree_files {
            self.tree_files = files;
            self.refresh_index();
        }
    }

    /// Rebuild the completion index (labels, citations, files...) in the
    /// background.
    fn refresh_index(&mut self) {
        if self.index_rx.is_some() {
            self.index_stale = true;
            return;
        }
        let (tx, rx) = channel();
        let root = self.files.clone();
        std::thread::spawn(move || {
            let _ = tx.send(ProjectIndex::scan(&root));
        });
        self.index_rx = Some(rx);
    }

    fn poll_index(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.index_rx else { return };
        match rx.try_recv() {
            Ok(ix) => {
                self.vim.index = std::rc::Rc::new(ix);
                self.index_library = None;
                self.index_rx = None;
                if std::mem::take(&mut self.index_stale) {
                    self.refresh_index();
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.index_rx = None,
        }
    }

    // ------------------------------------------------------------------ compile

    fn start_compile(&mut self) {
        if self.compile_rx.is_some() {
            self.compile_queued = true;
            return;
        }
        let _ = self.save_all();
        let (tx, rx) = channel();
        let stop = StopHandle::default();
        let src = self.files.clone();
        let build = self.project.build_dir();
        let main = self.project.meta.main_file.clone();
        let engine = self.project.meta.engine;
        let stop2 = stop.clone();
        std::thread::spawn(move || {
            let r = compile::run_blocking(&src, &build, &main, engine, Some(stop2));
            let _ = tx.send(r);
        });
        self.compile_rx = Some(rx);
        self.compile_stop = stop;
        self.compile_started = Instant::now();
        self.compile_due = None;
    }

    fn poll_compile(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.compile_rx else { return };
        match rx.try_recv() {
            Ok(r) => {
                self.compile_rx = None;
                if let Some(pdf) = &r.pdf {
                    self.pdf.load(pdf);
                }
                if r.count(Level::Error) > 0
                    && self
                        .last_result
                        .as_ref()
                        .is_none_or(|p| p.count(Level::Error) == 0)
                    && r.pdf.is_none()
                {
                    self.show_log = true;
                }
                self.last_result = Some(r);
                if self.compile_queued {
                    self.compile_queued = false;
                    self.start_compile();
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100))
            }
            Err(_) => self.compile_rx = None,
        }
    }

    fn recompile_from_scratch(&mut self) {
        let build = self.project.build_dir();
        if build.starts_with(self.project.dir.as_path()) {
            let _ = std::fs::remove_dir_all(&build);
        }
        self.pdf.clear();
        self.start_compile();
    }

    // ------------------------------------------------------------------ git

    fn start_commit(&mut self, op: GitOp, message: String, restore_to: Option<(String, String)>) {
        if self.git_busy() {
            return;
        }
        let _ = self.save_all();
        let dir = self.files.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let r = match restore_to {
                Some((hash, label)) => git::restore(&dir, &hash, &label),
                None => git::commit_all(&dir, &message),
            };
            let _ = tx.send((op, r));
        });
        self.git_rx = Some(rx);
        self.last_commit_try = Instant::now();
    }

    fn poll_git(&mut self, ctx: &egui::Context, sh: &mut Shared) {
        let Some(rx) = &self.git_rx else { return };
        match rx.try_recv() {
            Ok((op, r)) => {
                self.git_rx = None;
                match r {
                    Ok(Some(hash)) => {
                        self.last_commit = Some((SystemTime::now(), hash.clone()));
                        match op {
                            GitOp::Manual => sh.toasts.success(format!("Committed version {hash}")),
                            GitOp::Restore => sh
                                .toasts
                                .success("Restored. The restore was recorded as a new version."),
                            GitOp::Auto => {}
                        }
                        if self.right == RightPane::History {
                            self.load_history();
                        }
                    }
                    Ok(None) => {
                        if op == GitOp::Manual {
                            sh.toasts.info("Nothing changed since the last version");
                        }
                    }
                    Err(e) => sh.toasts.error(format!("Git: {e}")),
                }
                if op == GitOp::Restore {
                    self.reload_changed(true);
                    self.rescan();
                    self.start_compile();
                }
                self.project.touch();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(150))
            }
            Err(_) => self.git_rx = None,
        }
    }

    fn load_history(&mut self) {
        let dir = self.files.clone();
        let (tx, rx) = channel();
        let (rtx, rrx) = channel();
        std::thread::spawn(move || {
            let _ = rtx.send(git::refs(&dir));
            let _ = tx.send(git::log(&dir, 2000));
        });
        self.history.loading = Some(rx);
        self.history.refs_rx = Some(rrx);
    }

    fn load_patch(&mut self, hash: String) {
        let dir = self.files.clone();
        let (tx, rx) = channel();
        self.history.selected = Some(hash.clone());
        let sign = git::signing();
        std::thread::spawn(move || {
            let r = git::show(&dir, &hash);
            let sig = git::signature(&dir, &hash, &sign).ok().flatten();
            let _ = tx.send((hash, r, sig));
        });
        self.history.patch_rx = Some(rx);
    }

    fn git_busy(&self) -> bool {
        self.git_rx.is_some()
            || self.ref_rx.is_some()
            || self.share_rx.is_some()
            || self.admit_rx.is_some()
            || self.incoming.is_some()
    }

    /// A dialog (or the merge screen) is on top of the project.
    fn overlay_open(&self) -> bool {
        self.modal.is_some() || self.incoming.is_some()
    }

    /// Run a branch or tag operation in the background (it may commit, and
    /// GPG may ask for a passphrase).
    fn start_ref_op(
        &mut self,
        sh: &mut Shared,
        kind: RefKind,
        op: impl FnOnce(&Path) -> Result<String, String> + Send + 'static,
    ) {
        if self.git_busy() {
            sh.toasts.info("Git is busy. Try again in a moment.");
            return;
        }
        let _ = self.save_all();
        let dir = self.files.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(op(&dir));
        });
        self.ref_rx = Some((rx, kind));
    }

    fn poll_refs(&mut self, ctx: &egui::Context, sh: &mut Shared) {
        let Some((rx, kind)) = &self.ref_rx else {
            return;
        };
        let r = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(150));
                return;
            }
            Err(_) => Err("The git operation stopped unexpectedly".into()),
        };
        let kind = kind.clone();
        self.ref_rx = None;
        match r {
            Ok(msg) => sh.toasts.success(msg),
            Err(e) => match &kind {
                RefKind::DeleteBranch(name) if git::is_unmerged_error(&e) => {
                    self.modal = Some(Modal::DeleteBranch {
                        name: name.clone(),
                        force: true,
                    });
                }
                _ => sh.toasts.error(format!("Git: {e}")),
            },
        }
        if kind == RefKind::Files {
            // The files on disk are now the other branch's.
            self.reload_changed(true);
            self.rescan();
            if self.current.is_none() {
                let main = PathBuf::from(&self.project.meta.main_file);
                if self.files.join(&main).is_file() {
                    self.open_file(ctx, &main, None);
                }
            }
            self.start_compile();
        }
        if let Ok(log) = git::log(&self.files, 1)
            && let Some(c) = log.first()
        {
            self.last_commit = Some((SystemTime::now(), c.short.clone()));
        }
        self.load_history();
        self.project.touch();
    }

    /// Wait for a running branch or tag operation (before something else
    /// touches the repository); its result is still handled next frame.
    fn wait_for_ref_op(&mut self, timeout: Duration) {
        if let Some((rx, kind)) = self.ref_rx.take() {
            let r = rx
                .recv_timeout(timeout)
                .unwrap_or_else(|_| Err("Git took too long".into()));
            let (tx, rx) = channel();
            let _ = tx.send(r);
            self.ref_rx = Some((rx, kind));
        }
    }

    fn poll_history(&mut self) {
        if let Some(rx) = &self.history.loading
            && let Ok(r) = rx.try_recv()
        {
            self.history.loading = None;
            match r {
                Ok(c) => {
                    self.history.commits = c;
                    self.history.error = None;
                }
                Err(e) => self.history.error = Some(e),
            }
        }
        if let Some(rx) = &self.history.patch_rx
            && let Ok((hash, r, sig)) = rx.try_recv()
        {
            self.history.patch_rx = None;
            self.history.signature = Some((hash.clone(), sig));
            self.history.patch = Some((hash, r.unwrap_or_else(|e| e)));
        }
        if let Some(rx) = &self.history.refs_rx
            && let Ok(r) = rx.try_recv()
        {
            self.history.refs_rx = None;
            match r {
                Ok(r) => self.history.refs = r,
                Err(e) => self.history.error = Some(e),
            }
        }
    }

    /// Save and commit right now (waiting for any running commit first), so a
    /// destructive file operation can always be undone from History.
    fn snapshot(&mut self, message: &str) {
        let _ = self.save_all();
        if let Some(rx) = self.git_rx.take() {
            let _ = rx.recv_timeout(Duration::from_secs(10));
        }
        self.wait_for_ref_op(Duration::from_secs(30));
        if let Ok(Some(hash)) = git::commit_all(&self.files, message) {
            self.last_commit = Some((SystemTime::now(), hash));
        }
    }

    /// Remember the open file and every file's cursor for next time.
    fn save_positions(&self) {
        if !self.project.dir.is_dir() {
            return;
        }
        let mut p = crate::project::Positions {
            saved: crate::project::now(),
            file: self
                .current
                .as_ref()
                .and_then(|f| f.to_str())
                .map(String::from),
            cursors: Default::default(),
        };
        // Files not opened this time keep their old positions.
        let docs = self.docs.iter().filter_map(|(f, d)| match d {
            Doc::Text { cursor, .. } => Some((f, *cursor)),
            _ => None,
        });
        for (f, pos) in self.remembered.iter().map(|(f, p)| (f, *p)).chain(docs) {
            if let Some(name) = f.to_str()
                && self.files.join(f).is_file()
            {
                p.cursors.insert(name.to_string(), [pos.line, pos.col]);
            }
        }
        let _ = self.project.save_positions(&p);
    }

    /// Save everything and record a final commit (synchronously).
    pub fn close(&mut self, settings: &Settings) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.stash_cursor();
        let _ = self.save_all();
        self.review_save_quietly();
        self.save_positions();
        self.compile_stop.stop();
        // Wait for a running commit so two never race.
        if let Some(rx) = self.git_rx.take() {
            let _ = rx.recv_timeout(Duration::from_secs(10));
        }
        self.wait_for_ref_op(Duration::from_secs(10));
        // A change file being read or merged finishes first; changes not
        // merged are dropped.
        if let Some(rx) = self.share_rx.take() {
            let _ = rx.recv_timeout(Duration::from_secs(60));
        }
        if let Some(rx) = self.admit_rx.take() {
            let _ = rx.recv_timeout(Duration::from_secs(60));
        }
        if self.incoming.take().is_some() {
            share::drop_incoming(&self.files);
        }
        if settings.autocommit {
            let _ = git::commit_all(&self.files, "Auto-commit on close");
        }
        self.project.touch();
    }

    // ------------------------------------------------------------------ export

    fn export_zip(&self, sh: &mut Shared) {
        let p = self.project.clone();
        let tx = sh.jobs.clone();
        std::thread::spawn(move || {
            let dir = crate::config::downloads_dir();
            let _ = std::fs::create_dir_all(&dir);
            let out = util::unique_path(&dir, &p.meta.name, "zip");
            match crate::project::zip_project(&p, &out) {
                Ok(()) => {
                    let _ = tx.send(JobMsg::Toast(
                        format!(
                            "Saved {}",
                            out.file_name().unwrap_or_default().to_string_lossy()
                        ),
                        ToastKind::Success,
                        Some(out),
                    ));
                }
                Err(e) => {
                    let _ = tx.send(JobMsg::Toast(
                        format!("Download failed: {e}"),
                        ToastKind::Error,
                        None,
                    ));
                }
            }
        });
    }

    fn export_pdf(&self, sh: &mut Shared) {
        let src = self.project.pdf_path();
        if !src.exists() {
            sh.toasts
                .error("There is no PDF yet. Compile the project first.");
            return;
        }
        let dir = crate::config::downloads_dir();
        let _ = std::fs::create_dir_all(&dir);
        let out = util::unique_path(&dir, &self.project.meta.name, "pdf");
        match std::fs::copy(&src, &out) {
            Ok(_) => sh.toasts.push(
                format!(
                    "Saved {}",
                    out.file_name().unwrap_or_default().to_string_lossy()
                ),
                ToastKind::Success,
                Some(out),
            ),
            Err(e) => sh.toasts.error(format!("Download failed: {e}")),
        }
    }

    // ------------------------------------------------------------------ change files

    /// Write the project's history to a change file in Downloads.
    fn send_changes(&mut self, sh: &mut Shared) {
        if self.git_busy() {
            sh.toasts.info("Git is busy. Try again in a moment.");
            return;
        }
        let _ = self.save_all();
        let p = self.project.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let out = crate::config::downloads_dir();
            let _ = tx.send(ShareMsg::Sent(share::export(&p, &out)));
        });
        self.share_rx = Some(rx);
    }

    /// Read a change file (asking for one when `file` is `None`) and plan
    /// merging it.
    pub fn get_changes(&mut self, sh: &mut Shared, file: Option<PathBuf>) {
        if self.git_busy() {
            sh.toasts
                .info("Finish what git is doing first, then get the changes again.");
            return;
        }
        let _ = self.save_all();
        let dir = self.files.clone();
        let scratch = self.project.dir.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let file = match file {
                Some(f) => f,
                None => match util::pick_file(
                    "Get changes from a change file",
                    "OmaTeX change files",
                    &[share::EXT, "OMATEX"],
                ) {
                    Some(f) => f,
                    None => {
                        let _ = tx.send(ShareMsg::Cancelled);
                        return;
                    }
                },
            };
            let _ = tx.send(ShareMsg::Planned(share::receive(&dir, &scratch, &file)));
        });
        self.share_rx = Some(rx);
    }

    fn poll_share(&mut self, ctx: &egui::Context, sh: &mut Shared) {
        let Some(rx) = &self.share_rx else { return };
        let msg = match rx.try_recv() {
            Ok(m) => m,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Err(_) => ShareMsg::Merged(Err("The git operation stopped unexpectedly".into())),
        };
        self.share_rx = None;
        match msg {
            ShareMsg::Cancelled => {}
            ShareMsg::Sent(Ok(out)) => {
                sh.toasts.push(
                    format!(
                        "Saved {}. Send it to your collaborators: they Import it on the home screen, or use Share → Get changes.",
                        out.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    ToastKind::Success,
                    Some(out),
                );
                self.after_share_commit();
            }
            ShareMsg::Sent(Err(e)) => sh.toasts.error(format!("Could not save the changes: {e}")),
            ShareMsg::Planned(Ok(inc)) => {
                self.after_share_commit();
                if inc.plan == share::Plan::UpToDate {
                    sh.toasts.info(format!(
                        "You already have all of {}'s changes",
                        inc.header.sender
                    ));
                } else {
                    self.incoming = Some(inc);
                }
            }
            ShareMsg::Planned(Err(e)) => {
                self.after_share_commit();
                sh.toasts.error(e);
            }
            ShareMsg::Merged(r) => {
                match r {
                    Ok(msg) => sh.toasts.success(msg),
                    Err(e) => sh.toasts.error(format!("Nothing was merged: {e}")),
                }
                // The files on disk may be new.
                self.reload_changed(true);
                self.rescan();
                if self.current.is_none() {
                    let main = PathBuf::from(&self.project.meta.main_file);
                    if self.files.join(&main).is_file() {
                        self.open_file(ctx, &main, None);
                    }
                }
                self.start_compile();
                self.after_share_commit();
            }
        }
    }

    /// Show the newest version after change-file work committed.
    /// Live session host: pack the project for the next allowed guest, once
    /// git is free (packing commits the current work first).
    fn poll_admit(&mut self, ctx: &egui::Context, sh: &mut Shared) {
        if let Some(rx) = &self.admit_rx {
            match rx.try_recv() {
                Ok((id, project)) => {
                    self.admit_rx = None;
                    self.after_share_commit();
                    sh.live.admit_ready(&id, project, sh.toasts);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                Err(_) => self.admit_rx = None,
            }
            return;
        }
        if !sh.live.is_for(&self.project.id) || sh.live.to_admit.is_empty() {
            return;
        }
        if self.git_busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let id = sh.live.to_admit.remove(0);
        let _ = self.save_all();
        let p = self.project.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let out = p.dir.join("live-out");
            let r = share::export(&p, &out).and_then(|file| {
                let bytes = std::fs::read(&file).map_err(|e| e.to_string());
                let _ = std::fs::remove_dir_all(&out);
                bytes
            });
            let _ = tx.send((id, r));
        });
        self.admit_rx = Some(rx);
    }

    fn after_share_commit(&mut self) {
        if let Ok(log) = git::log(&self.files, 1)
            && let Some(c) = log.first()
        {
            self.last_commit = Some((SystemTime::now(), c.short.clone()));
        }
        if self.right == RightPane::History {
            self.load_history();
        }
        self.project.touch();
    }

    fn export_version(&self, sh: &mut Shared, hash: &str, short: &str) {
        let dir = crate::config::downloads_dir();
        let _ = std::fs::create_dir_all(&dir);
        let out = util::unique_path(
            &dir,
            &format!("{} ({short})", self.project.meta.name),
            "zip",
        );
        match git::archive_zip(&self.files, hash, &out) {
            Ok(()) => sh.toasts.push(
                format!(
                    "Saved {}",
                    out.file_name().unwrap_or_default().to_string_lossy()
                ),
                ToastKind::Success,
                Some(out),
            ),
            Err(e) => sh.toasts.error(format!("Download failed: {e}")),
        }
    }

    fn import_files(&mut self, paths: Vec<PathBuf>, sh: &mut Shared) {
        let mut n = 0;
        for p in paths {
            let Some(name) = p.file_name() else { continue };
            let dst = self.files.join(&self.selected_dir).join(name);
            if !dst.starts_with(&self.files) {
                continue;
            }
            let r = if p.is_dir() {
                util::copy_dir(&p, &dst, &|rel| util::is_git_path(rel))
            } else {
                std::fs::copy(&p, &dst).map(|_| ())
            };
            match r {
                Ok(()) => n += 1,
                Err(e) => sh
                    .toasts
                    .error(format!("Could not add {}: {e}", p.display())),
            }
        }
        if n > 0 {
            sh.toasts
                .success(format!("Added {n} item{}", if n == 1 { "" } else { "s" }));
            self.rescan();
        }
    }

    // ------------------------------------------------------------------ UI

    pub fn ui(&mut self, ui: &mut egui::Ui, sh: &mut Shared) -> WsAction {
        let ctx = ui.ctx().clone();
        let mut action = WsAction::None;
        self.review_begin_frame(sh);
        self.review_sweep(sh);
        self.poll_compile(&ctx);
        self.poll_git(&ctx, sh);
        self.poll_refs(&ctx, sh);
        self.poll_share(&ctx, sh);
        self.poll_admit(&ctx, sh);
        self.live_sync(&ctx, sh);
        // Waits while git is busy (e.g. committing as the project opens).
        if !self.git_busy()
            && let Some(file) = self.pending_changes.take()
        {
            self.get_changes(sh, Some(file));
        }
        self.poll_history();
        self.poll_index(&ctx);
        self.sync_library_index(sh);
        self.poll_spell(&ctx, &sh.settings.spell_dict);
        if sh.settings.show_word_count {
            self.update_stats(&ctx);
        }
        if let Some(rx) = &self.upload_rx
            && let Ok(paths) = rx.try_recv()
        {
            self.upload_rx = None;
            self.import_files(paths, sh);
        }

        // Files dropped onto the window are added to the selected folder.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        // A dropped change file is merged, not added to the project.
        let (changes, dropped): (Vec<PathBuf>, Vec<PathBuf>) =
            dropped.into_iter().partition(|p| share::is_change_file(p));
        if let Some(file) = changes.first() {
            self.get_changes(sh, Some(file.clone()));
        }
        if !dropped.is_empty() {
            self.import_files(dropped, sh);
        }

        // Global shortcuts (taken before the editor sees them).
        if !self.overlay_open() && !self.git_manager && sh.live.join.is_none() {
            let (format, save, build, refs) = ctx.input_mut(|i| {
                (
                    i.consume_key(
                        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                        egui::Key::F,
                    ),
                    i.consume_key(egui::Modifiers::COMMAND, egui::Key::S),
                    i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter),
                    i.consume_key(
                        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                        egui::Key::R,
                    ),
                )
            });
            if refs {
                if self.refs_open {
                    self.close_refs();
                } else {
                    self.open_refs(sh);
                }
            }
            // Overleaf's review keys. Ctrl+J is Vim's when Vim keys are on
            // (:review toggles the panel there).
            let vim_keys = sh.settings.vim_mode;
            let (comment, track, panel) = ctx.input_mut(|i| {
                let comment = i.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::C,
                );
                if comment {
                    // Ctrl+Shift+C also arrives as a copy.
                    i.events.retain(|e| !matches!(e, egui::Event::Copy));
                }
                (
                    comment,
                    i.consume_key(
                        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                        egui::Key::A,
                    ),
                    !vim_keys && i.consume_key(egui::Modifiers::COMMAND, egui::Key::J),
                )
            });
            if comment {
                self.review_start_comment(sh);
            }
            if track {
                self.review_command(sh, "track");
            }
            if panel {
                self.review_ui.open = !self.review_ui.open;
            }
            if format {
                self.format_current(sh, true);
            }
            if save {
                if sh.settings.format_on_save {
                    self.format_current(sh, false);
                }
                let _ = self.save_all();
                self.start_compile();
            }
            if build {
                self.start_compile();
            }
        }

        // ---- timers
        let now = Instant::now();
        if let Some(t) = self.last_edit {
            if now.duration_since(t) > Duration::from_millis(700)
                && self.any_dirty()
                && let Err(e) = self.save_all()
            {
                sh.toasts.error(e);
            }
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        if let Some(due) = self.compile_due {
            if now >= due {
                self.compile_due = None;
                self.start_compile();
            } else {
                ctx.request_repaint_after(due - now);
            }
        }
        if sh.settings.autocommit
            && now.duration_since(self.last_commit_try)
                >= Duration::from_secs(sh.settings.autocommit_secs.max(10))
        {
            let msg = "Auto-commit".to_string();
            self.start_commit(GitOp::Auto, msg, None);
        }
        if sh.settings.autocommit {
            let left = Duration::from_secs(sh.settings.autocommit_secs.max(10))
                .saturating_sub(now.duration_since(self.last_commit_try));
            ctx.request_repaint_after(left + Duration::from_millis(50));
        }
        if now.duration_since(self.file_check_at) > Duration::from_millis(1500) {
            self.file_check_at = now;
            self.reload_changed(false);
            ctx.request_repaint_after(Duration::from_millis(1600));
        }
        if now.duration_since(self.tree_at) > Duration::from_secs(3) {
            self.rescan();
        }

        let c = sh.colors.clone();
        let layout = sh.settings.layout;
        let pdf_only = layout == Layout::PdfOnly;
        // A layout change asked for this frame (menu, :layout, PDF window).
        let mut want_layout: Option<Layout> = None;
        let bar_frame = egui::Frame::new()
            .fill(c.panel)
            .inner_margin(egui::Margin::symmetric(10, 6));

        // ---------------------------------------------------------------- top bar
        egui::Panel::top("ws-top").frame(bar_frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                // A narrow window (e.g. beside the PDF window) gets icon-only
                // buttons so the bar does not overlap itself.
                let compact = ui.available_width() < 900.0;
                let pick =
                    |full: &'static str, short: &'static str| if compact { short } else { full };
                if ui
                    .button(pick("⏴ Projects", "⏴"))
                    .on_hover_text("Back to all projects (:q)")
                    .clicked()
                {
                    action = WsAction::Home;
                }
                ui.separator();
                let name = RichText::new(&self.project.meta.name).strong().color(c.fg);
                let name_w = if compact { 140.0 } else { 320.0 };
                let name_resp = ui
                    .scope(|ui| {
                        ui.set_max_width(name_w);
                        ui.add(
                            egui::Label::new(name)
                                .sense(egui::Sense::click())
                                .truncate(),
                        )
                    })
                    .inner;
                if name_resp
                    .on_hover_text(format!("{}\nClick to rename", self.project.meta.name))
                    .clicked()
                {
                    self.modal = Some(Modal::RenameProject {
                        name: self.project.meta.name.clone(),
                    });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("⚙").on_hover_text("Settings").clicked() {
                        *sh.show_settings = !*sh.show_settings;
                    }
                    ui.menu_button(pick("⇅ Share", "⇅"), |ui| {
                        ui.label(RichText::new("Download").small().color(c.dim));
                        if ui.button("Source (.zip)").clicked() {
                            self.export_zip(sh);
                            ui.close();
                        }
                        if ui.button("PDF").clicked() {
                            self.export_pdf(sh);
                            ui.close();
                        }
                        ui.separator();
                        ui.label(RichText::new("Work with others").small().color(c.dim));
                        if ui
                            .button("Send changes as a file…")
                            .on_hover_text(
                                "Save this project's versions to a change file in Downloads.\nSend it any way you like; the others get it with Get changes.",
                            )
                            .clicked()
                        {
                            self.send_changes(sh);
                            ui.close();
                        }
                        if ui
                            .button("Get changes from a file…")
                            .on_hover_text(
                                "Merge a change file someone sent you.\nYou can also drop it onto the window.",
                            )
                            .clicked()
                        {
                            self.get_changes(sh, None);
                            ui.close();
                        }
                        ui.separator();
                        ui.label(RichText::new("Live session").small().color(c.dim));
                        if sh.live.is_for(&self.project.id) {
                            if ui.button("Show live session").clicked() {
                                sh.live.window = true;
                                ui.close();
                            }
                        } else if sh.live.active() {
                            ui.add_enabled(false, egui::Button::new("Start live session…"))
                                .on_disabled_hover_text("You are in another live session");
                        } else {
                            if ui
                                .button("Start live session…")
                                .on_hover_text(
                                    "Get an invite code for this project.\nYou choose who comes in; they get a copy of the project.",
                                )
                                .clicked()
                            {
                                let (id, name) =
                                    (self.project.id.clone(), self.project.meta.name.clone());
                                let doc = self.live_doc_now();
                                if let Err(e) =
                                    sh.live.host_session(&ctx, sh.settings, &id, &name, doc)
                                {
                                    sh.toasts.error(e);
                                }
                                ui.close();
                            }
                            if ui
                                .button("Join a live session…")
                                .on_hover_text("Join with an invite code someone sent you")
                                .clicked()
                            {
                                sh.live.join = Some(Default::default());
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("Save as template…").clicked() {
                            self.modal = Some(Modal::SaveTemplate {
                                name: self.project.meta.name.clone(),
                                desc: String::new(),
                            });
                            ui.close();
                        }
                        if ui.button("Open project folder").clicked() {
                            util::open_external(&self.files);
                            ui.close();
                        }
                    })
                    .response
                    .on_hover_text("Download the source or the PDF, work with others");
                    if sh.live.active() {
                        let n = sh.live.peers.len().max(1);
                        let waiting = !sh.live.knocks.is_empty();
                        let text = RichText::new(if compact {
                            "●".to_string()
                        } else {
                            format!("● Live ({n})")
                        })
                        .color(if waiting { c.warning } else { c.success });
                        let tip = if waiting {
                            "Someone is asking to join"
                        } else {
                            "The live session: invite code and who is in it"
                        };
                        if ui.button(text).on_hover_text(tip).clicked() {
                            sh.live.window = !sh.live.window;
                        }
                    }
                    ui.menu_button("◫", |ui| {
                        ui.label(RichText::new("Layout").small().color(c.dim));
                        for l in Layout::ALL {
                            if ui
                                .selectable_label(layout == l, l.label())
                                .on_hover_text(l.hint())
                                .clicked()
                            {
                                want_layout = Some(l);
                                ui.close();
                            }
                        }
                        ui.separator();
                        ui.label(
                            RichText::new(":layout split · editor · pdf · window")
                                .small()
                                .color(c.faint),
                        );
                    })
                    .response
                    .on_hover_text(format!("Layout: {}", layout.label()));
                    // Editor only and PDF only swap with one click.
                    if let Some(other) = layout.swap() {
                        let text = if compact {
                            "⇄".to_string()
                        } else {
                            format!("⇄ {}", other.label())
                        };
                        if ui
                            .button(text)
                            .on_hover_text(format!(
                                "Switch to {} (:layout {})",
                                other.label(),
                                other.short()
                            ))
                            .clicked()
                        {
                            want_layout = Some(other);
                        }
                    }
                    if ui
                        .selectable_label(self.refs_open, pick("📖 References", "📖"))
                        .on_hover_text("Cite and manage references (Ctrl+Shift+R, :Refs)")
                        .clicked()
                    {
                        if self.refs_open {
                            self.close_refs();
                        } else {
                            self.open_refs(sh);
                        }
                    }
                    // Chat, with what came while it was closed.
                    let unread = self.chat_ui.unread;
                    let mut text = pick("💭 Chat", "💭").to_string();
                    if unread > 0 {
                        text.push_str(&format!(" {unread}"));
                    }
                    let mut rt = RichText::new(text);
                    if unread > 0 {
                        rt = rt.color(c.accent).strong();
                    }
                    if ui
                        .selectable_label(self.chat_ui.open, rt)
                        .on_hover_text(if unread > 0 {
                            format!("Chat: {unread} new (:chat)")
                        } else {
                            "Chat with the others in a live session (:chat)".to_string()
                        })
                        .clicked()
                    {
                        self.chat_toggle();
                    }
                    // Review: the panel with tracked changes and comments.
                    let (changes, threads) = self.review_counts();
                    let n = changes + threads;
                    let mut text = pick("💬 Review", "💬").to_string();
                    if n > 0 {
                        text.push_str(&format!(" {n}"));
                    }
                    let keys = if sh.settings.vim_mode { ":review" } else { "Ctrl+J" };
                    if ui
                        .selectable_label(self.review_ui.open, text)
                        .on_hover_text(format!(
                            "Review: tracked changes and comments ({keys})\n{changes} changes · {threads} open comments"
                        ))
                        .clicked()
                    {
                        self.review_ui.open = !self.review_ui.open;
                    }
                    // The mode, as Overleaf's Editing / Reviewing / Viewing switch.
                    let mode = self.review.mode;
                    let (icon, color) = match mode {
                        crate::review::Mode::Editing => ("✏", c.fg),
                        crate::review::Mode::Reviewing => ("📝", c.success),
                        crate::review::Mode::Viewing => ("👁", c.warning),
                    };
                    let text = if compact {
                        format!("{icon} ⏷")
                    } else {
                        format!("{icon} {} ⏷", mode.label())
                    };
                    ui.menu_button(RichText::new(text).color(color), |ui| {
                        for m in crate::review::Mode::ALL {
                            let keys = match m {
                                crate::review::Mode::Reviewing => "  Ctrl+Shift+A",
                                _ => "",
                            };
                            let r = ui.selectable_label(
                                mode == m,
                                RichText::new(m.label()).strong(),
                            );
                            ui.label(
                                RichText::new(format!("{}{keys}", m.hint()))
                                    .small()
                                    .color(c.dim),
                            );
                            ui.add_space(4.0);
                            if r.clicked() {
                                self.review_set_mode(sh, m);
                                ui.close();
                            }
                        }
                        ui.separator();
                        ui.label(
                            RichText::new(":review editing · reviewing · viewing")
                                .small()
                                .color(c.faint),
                        );
                    })
                    .response
                    .on_hover_text(format!(
                        "{}: {}\nEditing, Reviewing (track changes) or Viewing",
                        mode.label(),
                        mode.hint()
                    ));
                    let hist = ui
                        .selectable_label(
                            self.right == RightPane::History,
                            pick("🕓 History", "🕓"),
                        )
                        .on_hover_text("Version history");
                    if hist.clicked() {
                        self.right = if self.right == RightPane::History {
                            RightPane::Pdf
                        } else {
                            RightPane::History
                        };
                        if self.right == RightPane::History {
                            self.load_history();
                        }
                    }
                    if ui
                        .button(pick("✔ Commit", "✔"))
                        .on_hover_text("Record a named version now")
                        .clicked()
                    {
                        self.modal = Some(Modal::Commit {
                            message: String::new(),
                        });
                    }
                    ui.separator();
                    // Log button with counts
                    let (errs, warns) = self
                        .last_result
                        .as_ref()
                        .map(|r| (r.count(Level::Error), r.count(Level::Warning)))
                        .unwrap_or((0, 0));
                    let log_text = if errs > 0 {
                        RichText::new(format!("✖ {errs}  ⚠ {warns}")).color(c.error)
                    } else if warns > 0 {
                        RichText::new(format!("⚠ {warns}")).color(c.warning)
                    } else {
                        RichText::new("Logs").color(c.fg)
                    };
                    if ui
                        .selectable_label(self.show_log, log_text)
                        .on_hover_text("Errors, warnings and the raw log")
                        .clicked()
                    {
                        self.show_log = !self.show_log;
                    }
                    let engine = self.project.meta.engine;
                    let menu = ui.menu_button("▾", |ui| {
                        if ui
                            .checkbox(&mut sh.settings.auto_compile, "Auto compile")
                            .changed()
                        {
                            sh.settings_changed = true;
                        }
                        if ui
                            .add_enabled(
                                self.current.as_deref().is_some_and(is_tex_source),
                                egui::Button::new("Format document").shortcut_text("Ctrl+Shift+F"),
                            )
                            .on_disabled_hover_text("Open a .tex file to format it")
                            .clicked()
                        {
                            self.format_current(sh, true);
                            ui.close();
                        }
                        if ui.button("Recompile from scratch").clicked() {
                            self.recompile_from_scratch();
                            ui.close();
                        }
                        if self.compile_rx.is_some() && ui.button("Stop compilation").clicked() {
                            self.compile_stop.stop();
                            ui.close();
                        }
                        ui.separator();
                        ui.label(RichText::new("Engine").small().color(c.dim));
                        for e in Engine::ALL {
                            if ui
                                .selectable_label(self.project.meta.engine == e, e.label())
                                .clicked()
                            {
                                if self.project.meta.engine != e {
                                    self.project.meta.engine = e;
                                    let _ = self.project.save_meta();
                                    self.start_compile();
                                }
                                ui.close();
                            }
                        }
                        ui.separator();
                        ui.label(RichText::new("Main document").small().color(c.dim));
                        let mut files = Vec::new();
                        all_files(&self.tree, &mut files);
                        for f in files
                            .iter()
                            .filter(|f| f.extension().is_some_and(|e| e == "tex"))
                        {
                            let s = f.to_string_lossy().into_owned();
                            if ui
                                .selectable_label(self.project.meta.main_file == s, &s)
                                .clicked()
                            {
                                self.project.meta.main_file = s;
                                let _ = self.project.save_meta();
                                self.pdf.clear();
                                self.start_compile();
                                ui.close();
                            }
                        }
                    });
                    menu.response.on_hover_text(format!(
                        "Engine ({}), main document, formatting",
                        engine.label()
                    ));
                    let compiling = self.compile_rx.is_some();
                    let label = if compiling {
                        format!(
                            "{}{:.0}s",
                            pick("⟳ Compiling… ", "⟳ "),
                            self.compile_started.elapsed().as_secs_f32()
                        )
                    } else {
                        pick("▶ Recompile", "▶").to_string()
                    };
                    let btn = egui::Button::new(RichText::new(label).color(c.on_accent).strong())
                        .fill(c.accent);
                    if ui
                        .add(btn)
                        .on_hover_text(format!(
                            "Compile with {} (Ctrl+Enter · :w compiles too)",
                            engine.label()
                        ))
                        .clicked()
                    {
                        self.recompile_clicked();
                    }
                });
            });
        });

        // ---------------------------------------------------------------- status line
        let status_frame = egui::Frame::new()
            .fill(c.deep)
            .inner_margin(egui::Margin::symmetric(0, 0));
        egui::Panel::bottom("ws-status")
            .frame(status_frame)
            .exact_size(sh.look.base_size * 2.0 + 6.0)
            .show(ui, |ui| {
                self.status_line(ui, &c, sh.settings.show_word_count);
            });

        // ---------------------------------------------------------------- log
        if self.show_log {
            egui::Panel::bottom("ws-log")
                .resizable(true)
                .default_size(200.0)
                .min_size(80.0)
                .frame(
                    egui::Frame::new()
                        .fill(c.panel)
                        .inner_margin(egui::Margin::same(8)),
                )
                .show(ui, |ui| {
                    if let Some((file, line)) = self.log_ui(ui, &c) {
                        self.open_file(&ctx, Path::new(&file), Some(line));
                    }
                });
        }

        // ---------------------------------------------------------------- tree
        if !pdf_only {
            egui::Panel::left("ws-tree")
                .resizable(true)
                .default_size(220.0)
                .min_size(140.0)
                .frame(
                    egui::Frame::new()
                        .fill(c.panel)
                        .inner_margin(egui::Margin::symmetric(6, 8)),
                )
                .show(ui, |ui| {
                    self.outline_panel(ui, sh, &c);
                    self.tree_panel(ui, &ctx, sh, &c);
                });
        }

        // The PDF takes keys only when nothing sits on top of it.
        self.pdf.keys_allowed = !self.overlay_open()
            && !self.git_manager
            && !*sh.show_settings
            && !self.refs_open
            && sh.live.join.is_none();

        // ---------------------------------------------------------------- chat
        if self.chat_ui.open {
            let w = ui.available_width();
            egui::Panel::right("ws-chat")
                .resizable(true)
                .default_size((w * 0.25).clamp(220.0, 320.0))
                .min_size(220.0)
                .max_size(560.0)
                .frame(
                    egui::Frame::new()
                        .fill(c.panel)
                        .inner_margin(egui::Margin::symmetric(8, 8)),
                )
                .show(ui, |ui| self.chat_panel(ui, sh, &c));
        }

        // ---------------------------------------------------------------- right pane
        // History takes the PDF's place; with no PDF pane it opens on the right.
        let show_right = layout == Layout::Split || (self.right == RightPane::History && !pdf_only);
        let avail_w = ui.available_width();
        let win_w = ctx.content_rect().width();
        // Re-apply the remembered share when the window changed size or the
        // pane reappears; otherwise the user's dragged width stands.
        let reflow = (win_w - self.last_win_w).abs() > 0.5 || !self.right_shown;
        self.last_win_w = win_w;
        self.right_shown = show_right;
        if show_right {
            let mut panel = egui::Panel::right("ws-right")
                .resizable(true)
                .default_size((avail_w * 0.48).max(300.0))
                .min_size(220.0);
            if reflow {
                // Until the user drags it, the PDF gets 45% of the window.
                let f = self.right_frac.unwrap_or(0.45);
                let max = (avail_w - 200.0).max(220.0);
                panel = panel.exact_size((f * win_w).clamp(220.0, max));
            }
            let resp = panel
                .frame(
                    egui::Frame::new()
                        .fill(c.deep)
                        .inner_margin(egui::Margin::ZERO),
                )
                .show(ui, |ui| match self.right {
                    RightPane::Pdf => {
                        if let Some(l) = self.pdf_pane(ui, &ctx, &c, layout) {
                            want_layout = Some(l);
                        }
                    }
                    RightPane::History => self.history_pane(ui, sh, &c),
                });
            if win_w > 0.0 {
                self.right_frac = Some(resp.response.rect.width() / win_w);
            }
        }

        // ---------------------------------------------------------------- PDF only
        if pdf_only {
            egui::CentralPanel::no_frame()
                .frame(egui::Frame::new().fill(c.deep))
                .show(ui, |ui| match self.right {
                    RightPane::Pdf => {
                        if let Some(l) = self.pdf_pane(ui, &ctx, &c, layout) {
                            want_layout = Some(l);
                        }
                    }
                    RightPane::History => self.history_pane(ui, sh, &c),
                });
        }

        // ---------------------------------------------------------------- editor
        if !pdf_only {
            egui::CentralPanel::no_frame().show(ui, |outer| {
            // The review panel takes the right side, beside the text.
            let full = outer.available_rect_before_wrap();
            let text_doc = matches!(
                self.current.as_ref().and_then(|c| self.docs.get(c)),
                Some(Doc::Text { .. })
            );
            let review_w = if self.review_ui.open && text_doc {
                review_ui::PANEL_W.min(full.width() * 0.45)
            } else {
                0.0
            };
            let ed_rect = egui::Rect::from_min_max(
                full.min,
                egui::pos2(full.right() - review_w, full.bottom()),
            );
            let mut ed_ui =
                outer.new_child(egui::UiBuilder::new().max_rect(ed_rect).layout(*outer.layout()));
            let ui = &mut ed_ui;
            let active = !self.overlay_open()
                && !self.git_manager
                && !*sh.show_settings
                && !self.refs_open
                && sh.live.join.is_none();
            let font = sh.settings.editor_font_size;
            let cur = self.current.clone();
            let mut effects = Vec::new();
            let mut edited = false;
            self.vim.can_format = cur.as_deref().is_some_and(is_tex_source);
        self.vim.spell_file = cur.as_deref().is_some_and(is_prose_source);
            self.vim.comment = cur.as_deref().and_then(comment_marker).map(String::from);
            let carets = self.live_carets(sh);
            let marks = cur
                .as_ref()
                .map(|r| self.review_marks(r, &c))
                .unwrap_or_default();
            match cur.as_ref().and_then(|c| self.docs.get_mut(c)) {
                Some(Doc::Text { buf, .. }) => {
                    // Errors and warnings from the last compile, for the gutter.
                    self.view.marks.clear();
                    if let (Some(r), Some(cur)) = (&self.last_result, &cur) {
                        for e in &r.entries {
                            let (Some(f), Some(l)) = (&e.file, e.line) else {
                                continue;
                            };
                            if e.level == Level::BadBox || Path::new(f) != cur.as_path() || l == 0 {
                                continue;
                            }
                            let m = self
                                .view
                                .marks
                                .entry(l - 1)
                                .or_insert((e.level == Level::Error, String::new()));
                            m.0 |= e.level == Level::Error;
                            if !m.1.is_empty() {
                                m.1.push('\n');
                            }
                            m.1.push_str(&e.message);
                        }
                    }
                    self.view.remote = carets;
                    self.view.review = marks;
                    let out = self.view.show(ui, buf, &mut self.vim, &c, font, active);
                    effects = out.effects;
                    edited = out.edited;
                }
                Some(Doc::Image { tex, size }) => {
                    let avail = ui.available_size();
                    let scale = (avail.x / size[0] as f32)
                        .min(avail.y / size[1] as f32)
                        .min(1.0)
                        * 0.95;
                    ui.centered_and_justified(|ui| {
                        ui.add(egui::Image::new((
                            tex.id(),
                            egui::vec2(size[0] as f32, size[1] as f32) * scale,
                        )));
                    });
                }
                Some(Doc::Binary { bytes }) => {
                    let b = *bytes;
                    ui.vertical_centered(|ui| {
                        ui.add_space(80.0);
                        ui.label(
                            RichText::new("This file cannot be edited here")
                                .heading()
                                .color(c.dim),
                        );
                        ui.label(format!(
                            "{} · {:.1} KB",
                            cur.as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default(),
                            b as f32 / 1024.0
                        ));
                        if ui.button("Open with the default app").clicked()
                            && let Some(p) = &cur
                        {
                            util::open_external(&self.files.join(p));
                        }
                    });
                }
                None => {
                    ui.vertical_centered(|ui| {
                        ui.add_space(80.0);
                        ui.label(
                            RichText::new("Pick a file from the tree")
                                .heading()
                                .color(c.dim),
                        );
                    });
                }
            }
            if edited {
                self.last_edit = Some(Instant::now());
                if sh.settings.auto_compile {
                    self.compile_due = Some(Instant::now() + Duration::from_millis(1500));
                }
            }
            for e in effects {
                match e {
                    Effect::Save => {
                        if sh.settings.format_on_save {
                            self.format_current(sh, false);
                        }
                        match self.save_all() {
                            Ok(()) => {
                                if let Some(cur) = &self.current {
                                    self.vim.set_message(
                                        format!("\"{}\" written", cur.display()),
                                        false,
                                    );
                                }
                            }
                            Err(e) => self.vim.set_message(e, true),
                        }
                        self.start_compile();
                    }
                    Effect::Compile => self.start_compile(),
                    Effect::Layout(arg) => {
                        if arg.is_empty() {
                            self.vim.set_message(format!("layout={}", layout.short()), false);
                        } else if let Some(l) =
                            Layout::ALL.into_iter().find(|l| l.short() == arg.to_lowercase())
                        {
                            want_layout = Some(l);
                        } else {
                            self.vim.set_message(
                                format!(
                                    "E475: Invalid argument: {arg} (use split, editor, pdf or window)"
                                ),
                                true,
                            );
                        }
                    }
                    Effect::Quit { .. } | Effect::SaveQuit => {
                        let _ = self.save_all();
                        action = WsAction::Home;
                    }
                    Effect::OpenFile(name) => match util::safe_relative(&name) {
                        Some(rel) => {
                            let path = self.files.join(&rel);
                            if !path.exists() {
                                if let Some(parent) = path.parent() {
                                    let _ = std::fs::create_dir_all(parent);
                                }
                                if let Err(e) = std::fs::write(&path, "") {
                                    self.vim
                                        .set_message(format!("Cannot create {name}: {e}"), true);
                                    continue;
                                }
                                self.rescan();
                            }
                            self.open_file(&ctx, &rel, None);
                        }
                        None => self
                            .vim
                            .set_message(format!("E499: Invalid file name: {name}"), true),
                    },
                    Effect::References => self.open_refs(sh),
                    Effect::Review(arg) => self.review_command(sh, &arg),
                    Effect::Chat => self.chat_toggle(),
                    Effect::CiteFromLibrary(key) => {
                        match self.add_to_project(std::slice::from_ref(&key), sh.library) {
                            Ok((file, added)) if !added.is_empty() => self.vim.set_message(
                                format!("Added {key} from your library to {}", file.display()),
                                false,
                            ),
                            Ok(_) => {}
                            Err(e) => self.vim.set_message(e, true),
                        }
                    }
                    _ => {}
                }
            }
                    if review_w > 0.0 {
                let r = egui::Rect::from_min_max(
                    egui::pos2(full.right() - review_w, full.top()),
                    full.max,
                );
                let mut pui = outer.new_child(egui::UiBuilder::new().max_rect(r));
                self.review_panel(&mut pui, &ctx, sh, &c);
            }
        });
        }

        // ---------------------------------------------------------------- PDF window
        if layout == Layout::PdfWindow && want_layout.is_none() {
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("{} — PDF — OmaTeX", self.project.meta.name))
                .with_app_id("omatex")
                .with_inner_size([820.0, 1000.0])
                .with_min_inner_size([320.0, 240.0]);
            let req = ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("omatex-pdf-window"),
                builder,
                |ui, _class| {
                    // Closing the window docks the PDF again.
                    if ui.input(|i| i.viewport().close_requested()) {
                        return Some(Layout::Split);
                    }
                    let ctx = ui.ctx().clone();
                    ui.painter().rect_filled(ui.max_rect(), 0.0, c.deep);
                    self.pdf_pane(ui, &ctx, &c, Layout::PdfWindow)
                },
            );
            if req.is_some() {
                want_layout = req;
            }
        }

        if let Some(l) = want_layout
            && l != sh.settings.layout
        {
            sh.settings.layout = l;
            sh.settings_changed = true;
            ctx.request_repaint();
        }

        if self.git_manager && self.modal.is_none() {
            self.git_manager_ui(&ctx, sh, &c);
        }
        if self.refs_open && self.modal.is_none() {
            self.refs_window(&ctx, sh, &c);
        }
        self.modals(&ctx, sh, &c);
        if let Some(inc) = &mut self.incoming {
            match share_view::merge_screen(&ctx, &c, inc) {
                MergeAction::None => {}
                MergeAction::Cancel => {
                    self.incoming = None;
                    share::drop_incoming(&self.files);
                    sh.toasts.info("Nothing was merged");
                }
                MergeAction::Merge => {
                    if let Some(inc) = self.incoming.take() {
                        let dir = self.files.clone();
                        let (tx, rx) = channel();
                        std::thread::spawn(move || {
                            let _ = tx.send(ShareMsg::Merged(share::finish(&dir, &inc)));
                        });
                        self.share_rx = Some(rx);
                    }
                }
            }
        }
        // What was typed this frame, before it goes out to a live session.
        self.review_sweep(sh);
        if matches!(action, WsAction::Home) {
            self.stash_cursor();
        }
        action
    }

    /// The Recompile button: compile now, or once more after the running one.
    fn recompile_clicked(&mut self) {
        if self.compile_rx.is_some() {
            self.compile_queued = true;
        } else {
            self.start_compile();
        }
    }

    /// Recount the document when it changed (at most a few times a second
    /// while typing) and every few seconds for changes made outside.
    fn update_stats(&mut self, ctx: &egui::Context) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.project.meta.main_file.hash(&mut h);
        let mut versions: Vec<(&PathBuf, u64)> = self
            .docs
            .iter()
            .filter_map(|(p, d)| match d {
                Doc::Text { buf, .. } => Some((p, buf.version())),
                _ => None,
            })
            .collect();
        versions.sort();
        versions.hash(&mut h);
        let key = h.finish();
        let changed = self.stats_key != Some(key);
        let age = self.stats_at.map(|t| t.elapsed());
        let due = match age {
            None => true,
            Some(a) => (changed && a >= Duration::from_millis(400)) || a >= Duration::from_secs(5),
        };
        if !due {
            if changed {
                ctx.request_repaint_after(Duration::from_millis(400));
            }
            return;
        }
        let files = self.files.clone();
        let docs = &self.docs;
        let read = |rel: &str| -> Option<String> {
            if let Some(Doc::Text { buf, .. }) = docs.get(Path::new(rel)) {
                return Some(buf.to_string());
            }
            let path = files.join(rel);
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
                return None;
            }
            std::fs::read(&path)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
        };
        self.stats = crate::wordcount::count(&self.project.meta.main_file, &read);
        self.stats_key = Some(key);
        self.stats_at = Some(Instant::now());
    }

    /// Words · Headers · Math inline · Math display of the whole document,
    /// drawn in the status line's row.
    fn stats_inline(&mut self, ui: &mut egui::Ui, c: &Colors) {
        use crate::wordcount::thousands;
        let text = |t: String, color: Color32| {
            egui::Label::new(RichText::new(t).monospace().color(color)).selectable(false)
        };
        let row = ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add(text("│  ".into(), c.faint));
            let Some(s) = self.stats else {
                ui.add(text("no main document to count".into(), c.dim));
                return;
            };
            let items = [
                ("Words", s.words()),
                ("Headers", s.headers),
                ("Math inline", s.math_inline),
                ("Math display", s.math_display),
            ];
            for (k, (name, n)) in items.into_iter().enumerate() {
                if k > 0 {
                    ui.add(text("  ·  ".into(), c.faint));
                }
                ui.add(text(format!("{name} "), c.dim));
                ui.add(text(thousands(n), c.fg));
            }
        });
        // The counters show the details on hover.
        let resp = ui.interact(
            row.response.rect,
            ui.scope_id().with("word-count"),
            egui::Sense::hover(),
        );
        if let Some(s) = self.stats {
            let main = &self.project.meta.main_file;
            let others = s.files.saturating_sub(1);
            let scope = match others {
                0 => format!("The whole document: {main}."),
                1 => format!("The whole document: {main} and 1 file it includes."),
                n => format!("The whole document: {main} and {n} files it includes."),
            };
            resp.on_hover_text(format!(
                "{scope}\n\nWords in text: {}\nWords in headers: {}\nWords in captions: {}\n\n\
                 Only the body counts, not the preamble. Commands, comments, math, code \
                 and labels, citations or file names are not words.",
                thousands(s.text_words),
                thousands(s.header_words),
                thousands(s.caption_words),
            ));
        }
    }

    fn status_line(&mut self, ui: &mut egui::Ui, c: &Colors, show_stats: bool) {
        let rect = ui.max_rect();
        let mode = self.vim.mode();
        let plain = !self.vim.opts.vim;
        let (label, color) = match mode {
            // Without Vim there are no modes, only the find box.
            Mode::Command if plain => ("FIND", c.warning),
            _ if plain => ("", c.accent),
            Mode::Normal => ("NORMAL", c.accent),
            Mode::Insert => ("INSERT", c.success),
            Mode::Replace => ("REPLACE", c.error),
            Mode::Visual => ("VISUAL", c.syn_command),
            Mode::VisualLine => ("V-LINE", c.syn_command),
            Mode::VisualBlock => ("V-BLOCK", c.syn_command),
            Mode::Command => ("COMMAND", c.warning),
        };
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            // A solid badge (a disabled button would be drawn faded).
            if !label.is_empty() {
                egui::Frame::new()
                    .fill(color)
                    .inner_margin(egui::Margin::symmetric(10, 3))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(label)
                                .strong()
                                .monospace()
                                .color(crate::theme::Palette::on(color)),
                        );
                    });
            }
            if mode == Mode::Command {
                let prefix = match self.vim.cmd_kind() {
                    _ if plain => "Find: ",
                    crate::editor::vim::CmdKind::Ex => ":",
                    crate::editor::vim::CmdKind::SearchFwd => "/",
                    crate::editor::vim::CmdKind::SearchBack => "?",
                };
                ui.label(
                    RichText::new(format!("{prefix}{}▏", self.vim.cmdline))
                        .monospace()
                        .color(c.fg),
                );
            } else {
                if let Some(cur) = &self.current {
                    let dirty =
                        matches!(self.docs.get(cur), Some(Doc::Text { buf, .. }) if buf.is_dirty());
                    let main = cur.to_string_lossy() == self.project.meta.main_file;
                    ui.label(
                        RichText::new(format!(
                            "{}{}{}",
                            cur.display(),
                            if dirty { " [+]" } else { "" },
                            if main { "  (main)" } else { "" }
                        ))
                        .monospace()
                        .color(c.fg),
                    );
                }
                if show_stats {
                    self.stats_inline(ui, c);
                }
                if let Some((msg, err)) = self.vim.message() {
                    ui.label(RichText::new(msg).monospace().color(if err {
                        c.error
                    } else {
                        c.dim
                    }));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                if let Some(Doc::Text { buf, .. }) =
                    self.current.as_ref().and_then(|p| self.docs.get(p))
                {
                    let cur = self.vim.cursor;
                    let pct = if buf.line_count() <= 1 {
                        100
                    } else {
                        (cur.line * 100) / (buf.line_count() - 1)
                    };
                    ui.label(
                        RichText::new(format!("{}:{}  {pct}%", cur.line + 1, cur.col + 1))
                            .monospace()
                            .color(c.dim),
                    );
                }
                let pending = self.vim.pending_keys();
                if !pending.is_empty() {
                    ui.label(RichText::new(pending).monospace().color(c.accent));
                }
                if self.git_rx.is_some() {
                    ui.label(RichText::new("committing…").small().color(c.dim));
                } else if let Some((t, hash)) = &self.last_commit {
                    let secs = SystemTime::now()
                        .duration_since(*t)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    let ts = chrono::Utc::now().timestamp() - secs;
                    ui.label(
                        RichText::new(format!("✔ {hash} · {}", util::ago(ts)))
                            .small()
                            .color(c.dim),
                    )
                    .on_hover_text("Last git commit. Versions are recorded automatically.");
                }
                if let Some(r) = &self.last_result
                    && self.compile_rx.is_none()
                {
                    let txt = if r.tool_missing.is_some() {
                        RichText::new("TeX not installed").color(c.error)
                    } else if r.pdf.is_none() {
                        RichText::new("compile failed").color(c.error)
                    } else {
                        RichText::new(format!("compiled in {:.1}s", r.duration.as_secs_f32()))
                            .color(c.dim)
                    };
                    ui.label(txt.small());
                }
            });
        });
        let _ = rect;
    }

    fn log_ui(&mut self, ui: &mut egui::Ui, c: &Colors) -> Option<(String, usize)> {
        let mut jump = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Compile log").strong());
            ui.selectable_value(&mut self.raw_log, false, "Issues");
            ui.selectable_value(&mut self.raw_log, true, "Raw log");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("✖").clicked() {
                    self.show_log = false;
                }
            });
        });
        ui.separator();
        let Some(r) = &self.last_result else {
            ui.label(RichText::new("Not compiled yet").color(c.dim));
            return None;
        };
        if self.raw_log {
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(&r.raw_log).monospace().small())
                            .selectable(true),
                    );
                });
            return None;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if r.entries.is_empty() {
                    if r.pdf.is_some() {
                        ui.label(RichText::new("✔ No errors or warnings").color(c.success));
                    } else {
                        ui.label(RichText::new(&r.raw_log).monospace().color(c.error));
                    }
                }
                let mut entries: Vec<_> = r.entries.iter().collect();
                entries.sort_by_key(|e| e.level);
                for e in entries {
                    let (icon, col) = match e.level {
                        Level::Error => ("✖", c.error),
                        Level::Warning => ("⚠", c.warning),
                        Level::BadBox => ("▭", c.dim),
                    };
                    let loc = match (&e.file, e.line) {
                        (Some(f), Some(l)) => format!("{f}:{l}"),
                        (Some(f), None) => f.clone(),
                        (None, Some(l)) => format!("line {l}"),
                        _ => String::new(),
                    };
                    let resp = ui
                        .horizontal(|ui| {
                            ui.label(RichText::new(icon).color(col));
                            if !loc.is_empty() {
                                ui.label(RichText::new(&loc).monospace().color(c.accent));
                            }
                            ui.label(RichText::new(&e.message).color(c.fg));
                        })
                        .response
                        .interact(egui::Sense::click());
                    if !e.context.is_empty() {
                        ui.indent(("ctx", &e.message, e.line), |ui| {
                            ui.label(RichText::new(&e.context).monospace().small().color(c.dim));
                        });
                    }
                    if resp.clicked() {
                        let file = e
                            .file
                            .clone()
                            .unwrap_or_else(|| self.project.meta.main_file.clone());
                        if let Some(l) = e.line {
                            jump = Some((file, l));
                        }
                    }
                    if resp.hovered() && e.line.is_some() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                }
            });
        jump
    }

    /// The file outline, at the bottom of the file tree's column (as in
    /// Overleaf). Its top edge can be dragged; its header folds it away.
    fn outline_panel(&mut self, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors) {
        let open = sh.settings.outline_open;
        // The header button and the frame's margins.
        let header_h = ui.text_style_height(&egui::TextStyle::Button)
            + 2.0 * ui.spacing().button_padding.y
            + ui.spacing().item_spacing.y
            + 10.0;
        let mut panel = egui::Panel::bottom("ws-outline").frame(
            egui::Frame::new()
                .fill(c.panel)
                .inner_margin(egui::Margin::symmetric(0, 4)),
        );
        let max_h = (ui.available_height() - 120.0).max(header_h + 40.0);
        panel = if open {
            let h = self
                .outline_h
                .unwrap_or((ui.available_height() * 0.4).max(120.0))
                .clamp(header_h + 40.0, max_h);
            let panel = panel
                .resizable(true)
                .default_size(h)
                .min_size(header_h + 40.0)
                .max_size(max_h);
            if self.outline_was_open {
                panel
            } else {
                panel.exact_size(h)
            }
        } else {
            panel.resizable(false).exact_size(header_h)
        };
        let mut jump = None;
        let shown = panel.show(ui, |ui| {
            let caret = if open { "▾" } else { "▸" };
            let header = ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("{caret} File outline"))
                            .strong()
                            .color(c.fg),
                    )
                    .fill(Color32::TRANSPARENT)
                    .stroke(egui::Stroke::NONE),
                )
                .on_hover_text(
                    "The sections of the open file. Click one to go to it.\n\
                     Sections in files you \\input or \\include are not shown.",
                );
            if header.clicked() {
                sh.settings.outline_open = !open;
                sh.settings_changed = true;
            }
            if !open {
                return;
            }
            let cursor = (self.vim.cursor.line, self.vim.cursor.col);
            // Fills the panel whatever it shows, so its height stays put.
            egui::ScrollArea::vertical()
                .id_salt("outline-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let note = |ui: &mut egui::Ui, t: &str| {
                        ui.label(RichText::new(t).small().color(c.faint));
                    };
                    let Some(rel) = self.current.clone() else {
                        return note(ui, "Open a file to see its outline");
                    };
                    let Some(Doc::Text { buf, .. }) = self.docs.get(&rel) else {
                        return note(ui, "No outline for this file");
                    };
                    if !is_tex_source(&rel) {
                        return note(ui, "The outline is for .tex files");
                    }
                    jump = self
                        .outline
                        .ui(ui, c, &rel, buf.version(), || buf.to_string(), cursor);
                });
        });
        if open && self.outline_was_open {
            self.outline_h = Some(shown.response.rect.height());
        }
        self.outline_was_open = open;
        // Like clicking the heading in the editor: the cursor goes there.
        if let Some((line, col)) = jump
            && let Some(rel) = &self.current
            && let Some(Doc::Text { buf, .. }) = self.docs.get(rel)
        {
            self.vim.click(buf, Pos::new(line, col));
            self.view.center_cursor();
            self.view.focus();
        }
    }

    fn tree_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, sh: &mut Shared, c: &Colors) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui
                .small_button("+ File")
                .on_hover_text("New file")
                .clicked()
            {
                self.modal = Some(Modal::NewEntry {
                    dir: self.selected_dir.clone(),
                    name: String::new(),
                    folder: false,
                });
            }
            if ui
                .small_button("+ Folder")
                .on_hover_text("New folder")
                .clicked()
            {
                self.modal = Some(Modal::NewEntry {
                    dir: self.selected_dir.clone(),
                    name: String::new(),
                    folder: true,
                });
            }
            if ui
                .small_button("⬆ Upload")
                .on_hover_text("Add files (or drop them onto the window)")
                .clicked()
                && self.upload_rx.is_none()
            {
                let (tx, rx) = channel();
                let zenity = self.has_zenity;
                std::thread::spawn(move || {
                    // Without a portal, rfd cannot show a chooser: use zenity.
                    // With one, a closed chooser means "cancel".
                    let portal = !zenity || crate::util::file_portal_available();
                    let picked = if portal {
                        rfd::FileDialog::new()
                            .set_title("Add files to the project")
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
                                "--title=Add files to the project",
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
                self.upload_rx = Some(rx);
            }
        });
        let target = if self.selected_dir.as_os_str().is_empty() {
            "/".to_string()
        } else {
            format!("{}/", self.selected_dir.display())
        };
        ui.label(
            RichText::new(format!("New files go into {target}"))
                .small()
                .color(c.faint),
        );
        ui.separator();
        let tree = self.tree.clone();
        let mut open: Option<PathBuf> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                // Clicking the empty area selects the root folder.
                self.tree_nodes(ui, &tree, 0, &mut open, sh, c);
                let rest = ui.allocate_response(
                    ui.available_size().max(egui::vec2(10.0, 40.0)),
                    egui::Sense::click(),
                );
                if rest.clicked() {
                    self.selected_dir = PathBuf::new();
                }
                rest.context_menu(|ui| {
                    if ui.button("New file…").clicked() {
                        self.modal = Some(Modal::NewEntry {
                            dir: PathBuf::new(),
                            name: String::new(),
                            folder: false,
                        });
                        ui.close();
                    }
                    if ui.button("New folder…").clicked() {
                        self.modal = Some(Modal::NewEntry {
                            dir: PathBuf::new(),
                            name: String::new(),
                            folder: true,
                        });
                        ui.close();
                    }
                    if ui.button("Open project folder").clicked() {
                        util::open_external(&self.files);
                        ui.close();
                    }
                });
            });
        if let Some(p) = open {
            self.open_file(ctx, &p, None);
        }
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let r = ui.max_rect();
            ui.painter().rect_stroke(
                r,
                4.0,
                egui::Stroke::new(2.0, c.accent),
                egui::StrokeKind::Inside,
            );
        }
    }

    fn tree_nodes(
        &mut self,
        ui: &mut egui::Ui,
        nodes: &[Node],
        depth: usize,
        open: &mut Option<PathBuf>,
        sh: &mut Shared,
        c: &Colors,
    ) {
        for n in nodes {
            let is_open = self.expanded.contains(&n.rel);
            let is_current = self.current.as_ref() == Some(&n.rel);
            let is_main = n.rel.to_string_lossy() == self.project.meta.main_file;
            let arrow = if n.is_dir {
                if is_open { "▾ " } else { "▸ " }
            } else {
                "   "
            };
            let text = format!(
                "{}{}{} {}",
                "    ".repeat(depth),
                arrow,
                file_icon(&n.name, n.is_dir, is_open),
                n.name
            );
            let mut rt = RichText::new(text).color(if is_current { c.on_accent } else { c.fg });
            if is_main {
                rt = rt.strong();
            }
            let selected_dir = n.is_dir && self.selected_dir == n.rel;
            let w = ui.available_width();
            let btn = egui::Button::new(rt)
                .fill(if is_current {
                    c.accent
                } else if selected_dir {
                    c.raised
                } else {
                    Color32::TRANSPARENT
                })
                .stroke(egui::Stroke::NONE)
                .min_size(egui::vec2(w, 0.0))
                .wrap_mode(egui::TextWrapMode::Truncate);
            let resp = ui.add(btn);
            let resp = if is_main {
                resp.on_hover_text("Main document")
            } else {
                resp
            };
            if resp.clicked() {
                if n.is_dir {
                    if is_open {
                        self.expanded.remove(&n.rel);
                    } else {
                        self.expanded.insert(n.rel.clone());
                    }
                    self.selected_dir = n.rel.clone();
                } else {
                    *open = Some(n.rel.clone());
                }
            }
            resp.context_menu(|ui| {
                let dir = if n.is_dir {
                    n.rel.clone()
                } else {
                    n.rel.parent().map(|p| p.to_path_buf()).unwrap_or_default()
                };
                if !n.is_dir && ui.button("Open").clicked() {
                    *open = Some(n.rel.clone());
                    ui.close();
                }
                if ui.button("Rename…").clicked() {
                    self.modal = Some(Modal::Rename {
                        rel: n.rel.clone(),
                        name: n.name.clone(),
                    });
                    ui.close();
                }
                if ui.button("Delete…").clicked() {
                    self.modal = Some(Modal::Delete { rel: n.rel.clone() });
                    ui.close();
                }
                ui.separator();
                if ui.button("New file here…").clicked() {
                    self.modal = Some(Modal::NewEntry {
                        dir: dir.clone(),
                        name: String::new(),
                        folder: false,
                    });
                    ui.close();
                }
                if ui.button("New folder here…").clicked() {
                    self.modal = Some(Modal::NewEntry {
                        dir,
                        name: String::new(),
                        folder: true,
                    });
                    ui.close();
                }
                if !n.is_dir
                    && n.name.ends_with(".tex")
                    && !is_main
                    && ui.button("Set as main document").clicked()
                {
                    self.project.meta.main_file = n.rel.to_string_lossy().into_owned();
                    let _ = self.project.save_meta();
                    self.pdf.clear();
                    self.start_compile();
                    sh.toasts
                        .info(format!("{} is now the main document", n.name));
                    ui.close();
                }
                ui.separator();
                if ui.button("Open with default app").clicked() {
                    util::open_external(&self.files.join(&n.rel));
                    ui.close();
                }
            });
            if n.is_dir && is_open {
                self.tree_nodes(ui, &n.children, depth + 1, open, sh, c);
            }
        }
    }

    /// The PDF with its toolbar. Returns a layout to switch to, if any.
    fn pdf_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        c: &Colors,
        layout: Layout,
    ) -> Option<Layout> {
        let mut want = None;
        let detached = layout == Layout::PdfWindow;
        egui::Panel::top("pdf-tools").frame(egui::Frame::new().fill(c.panel).inner_margin(egui::Margin::symmetric(8, 4))).show(ui, |ui| {
            ui.horizontal(|ui| {
                if detached {
                    let compiling = self.compile_rx.is_some();
                    let label = if compiling { "⟳ Compiling…" } else { "▶ Recompile" };
                    let btn = egui::Button::new(RichText::new(label).color(c.on_accent).strong()).fill(c.accent);
                    if ui.add(btn).on_hover_text("Compile the project").clicked() {
                        self.recompile_clicked();
                    }
                    if ui.button("⇤ Dock").on_hover_text("Put the PDF back beside the editor and close this window").clicked() {
                        want = Some(Layout::Split);
                    }
                }
                if ui.button("⇥ Show in PDF").on_hover_text("Show the editor cursor's position in the PDF (SyncTeX).\nDouble-click the PDF to jump back to the code.").clicked() {
                    self.forward_sync();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("+").on_hover_text("Zoom in (Ctrl+scroll)").clicked() {
                        self.pdf.zoom_in();
                    }
                    ui.label(RichText::new(format!("{:.0}%", self.pdf.zoom * 100.0)).small().color(c.dim));
                    if ui.small_button("-").on_hover_text("Zoom out").clicked() {
                        self.pdf.zoom_out();
                    }
                    if ui.small_button("Fit").on_hover_text("Fit width").clicked() {
                        self.pdf.zoom = 1.0;
                    }
                    if self.pdf.has_pdf() {
                        ui.label(RichText::new(format!("{} / {}", self.pdf.current_page(), self.pdf.page_count())).small().color(c.dim));
                    }
                });
            });
        });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if self.pdf.has_pdf() {
                // On its own (PDF only, or its own window) the PDF has the
                // keyboard; beside the editor, once it is clicked.
                let standalone = layout != Layout::Split;
                match self.pdf.ui(ui, Color32::WHITE, c.accent, standalone) {
                    PdfAction::Jump(file, line) => {
                        // Jumping to the code needs the editor on screen.
                        if layout == Layout::PdfOnly {
                            want = Some(Layout::Split);
                        }
                        if detached {
                            ctx.send_viewport_cmd_to(
                                egui::ViewportId::ROOT,
                                egui::ViewportCommand::Focus,
                            );
                        }
                        if let Ok(rel) = file.strip_prefix(&self.files) {
                            let rel = rel.to_path_buf();
                            self.open_file(ctx, &rel, Some(line));
                        } else if let Some(rel) = file.canonicalize().ok().and_then(|f| {
                            self.files
                                .canonicalize()
                                .ok()
                                .and_then(|root| f.strip_prefix(root).ok().map(|r| r.to_path_buf()))
                        }) {
                            self.open_file(ctx, &rel, Some(line));
                        }
                    }
                    PdfAction::None => {}
                }
            } else {
                ui.vertical_centered(|ui| {
                    ui.add_space(100.0);
                    if self.compile_rx.is_some() {
                        ui.add(egui::Spinner::new().size(28.0).color(c.accent));
                        ui.label(RichText::new("Compiling…").color(c.dim));
                    } else if let Some(r) = &self.last_result {
                        ui.label(RichText::new("No PDF").heading().color(c.dim));
                        if r.tool_missing.is_some() {
                            ui.label(RichText::new(&r.raw_log).monospace().color(c.error));
                        } else {
                            ui.label(
                                RichText::new(
                                    "The document did not produce any pages. Check the log.",
                                )
                                .color(c.dim),
                            );
                            if ui.button("Show log").clicked() {
                                self.show_log = true;
                            }
                        }
                    } else {
                        ui.label(RichText::new("Compile to see the PDF").color(c.dim));
                    }
                    if let Some(e) = &self.pdf.error {
                        ui.label(RichText::new(e).color(c.error));
                    }
                });
            }
        });
        want
    }

    fn forward_sync(&mut self) {
        let Some(pdf) = self.pdf.path().map(|p| p.to_path_buf()) else {
            return;
        };
        let Some(cur) = self.current.clone() else {
            return;
        };
        let cursor = self.vim.cursor;
        let abs = self.files.join(&cur);
        // Search the current line, then the next few if it has no output.
        for dl in 0..8 {
            if let Some(t) = crate::pdf::synctex_forward(&pdf, &abs, cursor.line + 1 + dl, 0) {
                self.pdf.show_target(t);
                return;
            }
        }
        self.vim
            .set_message("No PDF position for this line (compile first?)", true);
    }

    /// The "Branches & tags" window.
    // ------------------------------------------------------------ references

    /// Give the completion index the library's references (for `\cite{`).
    fn sync_library_index(&mut self, sh: &Shared) {
        let want = (sh.library.generation(), sh.settings.cite_from_library);
        if self.index_library == Some(want) {
            return;
        }
        let mut ix = (*self.vim.index).clone();
        ix.set_library(if want.1 { &sh.library.entries } else { &[] });
        self.vim.index = std::rc::Rc::new(ix);
        self.index_library = Some(want);
    }

    fn open_refs(&mut self, sh: &mut Shared) {
        self.vim.close_completion();
        self.refs_open = true;
        self.refs_bib = None;
        sh.refs.opened(true);
    }

    fn close_refs(&mut self) {
        self.refs_open = false;
        self.view.focus();
    }

    /// The text of a project file: the editor's version when it is open.
    fn file_text(&self, rel: &Path) -> Option<String> {
        match self.docs.get(rel) {
            Some(Doc::Text { buf, .. }) => Some(buf.to_string()),
            Some(_) => None,
            None => {
                let p = self.files.join(rel);
                if std::fs::metadata(&p).ok()?.len() > 8 * 1024 * 1024 {
                    return None;
                }
                std::fs::read(&p)
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
            }
        }
    }

    /// The folder the main file is in: TeX looks for `.bib` files there.
    fn main_dir(&self) -> PathBuf {
        Path::new(&self.project.meta.main_file)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    /// What the reference manager shows of the project: its `.bib` entries,
    /// where new ones go, and the citations that have no entry.
    fn project_bib(&self) -> ProjectBib {
        use regex::Regex;
        use std::sync::LazyLock;
        static CITE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\\[A-Za-z]*cite[A-Za-z]*\*?\s*(?:\[[^\]]*\]\s*){0,2}\{([^}]*)\}").unwrap()
        });
        static BIBITEM: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\\bibitem\s*(?:\[[^\]]*\])?\s*\{([^}]*)\}").unwrap());
        static BIBLIOGRAPHY: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\\bibliography\s*\{([^}]*)\}").unwrap());
        static ADDBIB: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\\(?:addbibresource|addglobalbib)\s*(?:\[[^\]]*\])?\s*\{([^}]*)\}")
                .unwrap()
        });
        static BIBLATEX: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\\usepackage\s*(?:\[[^\]]*\])?\s*\{[^}]*\bbiblatex\b|\\printbibliography")
                .unwrap()
        });
        let main_dir = self.main_dir();
        let mut out = ProjectBib {
            main_file: self.project.meta.main_file.clone(),
            ..Default::default()
        };
        let ext = |p: &Path| {
            p.extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        };
        let mut bibs: Vec<&PathBuf> = self.tree_files.iter().filter(|f| ext(f) == "bib").collect();
        bibs.sort();
        let mut cited: Vec<String> = Vec::new();
        let mut items = HashSet::new();
        let mut loaded: Vec<PathBuf> = Vec::new();
        for tex in self
            .tree_files
            .iter()
            .filter(|f| matches!(ext(f).as_str(), "tex" | "ltx"))
        {
            let Some(text) = self.file_text(tex) else {
                continue;
            };
            for line in text.lines() {
                let code = crate::editor::complete::strip_comment(line);
                if !code.contains('\\') {
                    continue;
                }
                for m in CITE.captures_iter(code) {
                    for k in m[1].split(',').map(str::trim) {
                        if !k.is_empty() && k != "*" && !cited.iter().any(|c| c == k) {
                            cited.push(k.to_string());
                        }
                    }
                }
                for m in BIBITEM.captures_iter(code) {
                    items.insert(m[1].trim().to_string());
                }
                for m in BIBLIOGRAPHY
                    .captures_iter(code)
                    .chain(ADDBIB.captures_iter(code))
                {
                    for name in m[1].split(',').map(str::trim).filter(|n| !n.is_empty()) {
                        let name = name.trim_start_matches("./");
                        let mut p = main_dir.join(name);
                        if p.extension().is_none() {
                            p.set_extension("bib");
                        }
                        if !loaded.contains(&p) {
                            loaded.push(p);
                        }
                    }
                }
                if BIBLATEX.is_match(code) {
                    out.biblatex = true;
                }
            }
        }
        out.loads_bib = !loaded.is_empty();
        out.target = loaded
            .first()
            .cloned()
            .or_else(|| {
                bibs.iter()
                    .find(|b| b.file_name().is_some_and(|n| n == "references.bib"))
                    .or(bibs.first())
                    .map(|b| (*b).clone())
            })
            .unwrap_or_else(|| main_dir.join("references.bib"));
        // The loaded files first, then the others.
        let mut files: Vec<PathBuf> = loaded.clone();
        for b in bibs {
            if !files.contains(b) {
                files.push(b.clone());
            }
        }
        for f in files {
            let Some(text) = self.file_text(&f) else {
                continue;
            };
            let p = crate::bib::parse(&text);
            for e in p.errors {
                out.errors.push((f.clone(), e));
            }
            for l in p.entries {
                out.entries.push(ProjectEntry {
                    meta: refs_view::Meta::of(&l.entry),
                    file: f.clone(),
                    line: l.line,
                    entry: l.entry,
                });
            }
        }
        let keys: HashSet<&str> = out.entries.iter().map(|e| e.entry.key.as_str()).collect();
        out.missing = cited
            .into_iter()
            .filter(|k| !keys.contains(k.as_str()) && !items.contains(k))
            .collect();
        out.can_cite = self.current.as_ref().is_some_and(|c| {
            is_tex_source(c) && matches!(self.docs.get(c), Some(Doc::Text { .. }))
        });
        out
    }

    /// Copy references from the library into the project's bibliography
    /// (those it does not have yet). Returns the file and the keys added.
    fn add_to_project(
        &mut self,
        keys: &[String],
        lib: &crate::library::Library,
    ) -> Result<(PathBuf, Vec<String>), String> {
        let bib = self.project_bib();
        let entries: Vec<&crate::bib::Entry> = keys
            .iter()
            .filter(|k| !bib.entries.iter().any(|e| &e.entry.key == *k))
            .filter_map(|k| lib.get(k))
            .collect();
        let rel = bib.target.clone();
        if entries.is_empty() {
            return Ok((rel, Vec::new()));
        }
        let added: Vec<String> = entries.iter().map(|e| e.key.clone()).collect();
        let body = crate::bib::write_all(entries.iter().copied());
        let body = body.trim_end_matches('\n');
        let cursor = if self.current.as_ref() == Some(&rel) {
            self.vim.cursor
        } else {
            Pos::default()
        };
        match self.docs.get_mut(&rel) {
            Some(doc @ Doc::Text { .. }) => {
                if let Doc::Text { buf, eol, .. } = doc {
                    buf.checkpoint(cursor);
                    let last = buf.last_line();
                    let end = Pos::new(last, buf.line_len(last));
                    let empty = buf.line_count() == 1 && buf.line_len(0) == 0;
                    let text = if empty {
                        body.to_string()
                    } else if buf.line_len(last) == 0 {
                        format!("\n{body}")
                    } else {
                        format!("\n\n{body}")
                    };
                    buf.insert(end, &text);
                    *eol = true;
                }
                Self::write_doc(&self.files, &rel, doc)?;
            }
            Some(_) => return Err(format!("{} is not a text file", rel.display())),
            None => {
                let path = self.files.join(&rel);
                let old = match std::fs::read(&path) {
                    Ok(b) => String::from_utf8_lossy(&b).into_owned(),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(e) => return Err(format!("Could not read {}: {e}", rel.display())),
                };
                let mut text = old.trim_end().to_string();
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(body);
                text.push('\n');
                util::write_atomic(&path, text.as_bytes())
                    .map_err(|e| format!("Could not write {}: {e}", rel.display()))?;
            }
        }
        self.refs_bib = None;
        self.rescan();
        self.refresh_index();
        Ok((rel, added))
    }

    /// Insert a citation of `keys` at the cursor of the open TeX file. In a
    /// `\cite{...}` already, the keys are added to it.
    fn insert_citation(&mut self, keys: &[String], cmd: &str) -> Result<String, String> {
        use crate::editor::complete::{self, Kind};
        let Some(cur) = self.current.clone() else {
            return Err("Open a .tex file in the editor to cite at its cursor".into());
        };
        if !is_tex_source(&cur) {
            return Err(format!(
                "{} is not a TeX file: open the .tex file to cite in",
                cur.display()
            ));
        }
        let insert_mode = matches!(self.vim.mode(), Mode::Insert);
        let Some(Doc::Text { buf, .. }) = self.docs.get_mut(&cur) else {
            return Err("Open a .tex file in the editor to cite at its cursor".into());
        };
        let c0 = buf.clamp(self.vim.cursor, true);
        let line: Vec<char> = buf.line(c0.line).to_vec();
        // In Normal mode the citation goes after the character under the
        // cursor, like `a` and `p`.
        let mut col = c0.col.min(line.len());
        if !insert_mode && col < line.len() {
            col += 1;
        }
        let (at, text, cited) = match complete::context(&line, col) {
            Some(ctx) if ctx.kind == Kind::Cite => {
                // The keys of this \cite{...}, to leave out those it has.
                let open = line[..ctx.start]
                    .iter()
                    .rposition(|c| *c == '{')
                    .unwrap_or(0);
                let close = line[col..]
                    .iter()
                    .position(|c| *c == '}')
                    .map_or(line.len(), |p| col + p);
                let arg: String = line[open + 1..close].iter().collect();
                let have: Vec<&str> = arg.split(',').map(str::trim).collect();
                let new: Vec<&String> = keys
                    .iter()
                    .filter(|k| !have.contains(&k.as_str()))
                    .collect();
                if new.is_empty() {
                    return Ok(format!("Already cited here: {}", keys.join(", ")));
                }
                let list = new.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(",");
                // After the key the cursor is in or on, or in an empty slot.
                let mut end = col;
                while end < close && !matches!(line[end], ',' | '}') {
                    end += 1;
                }
                let token: String = line[ctx.start..end].iter().collect();
                if token.trim().is_empty() {
                    (col, list, new.len())
                } else {
                    // Past trailing spaces of the key.
                    let mut e = end;
                    while e > ctx.start && line[e - 1] == ' ' {
                        e -= 1;
                    }
                    (e, format!(",{list}"), new.len())
                }
            }
            _ => (col, format!("\\{cmd}{{{}}}", keys.join(",")), keys.len()),
        };
        buf.checkpoint(self.vim.cursor);
        let end = buf.insert(Pos::new(c0.line, at), &text);
        self.vim.close_completion();
        self.vim.cursor = if insert_mode {
            end
        } else {
            Pos::new(end.line, end.col.saturating_sub(1))
        };
        let _ = cited;
        Ok(format!("Cited {}", keys.join(", ")))
    }

    /// Make the main file load the bibliography: `\bibliography` (BibTeX)
    /// or `\addbibresource` and `\printbibliography` (biblatex).
    fn load_bibliography(&mut self) -> Result<String, String> {
        let bib = self.project_bib();
        let main = PathBuf::from(&self.project.meta.main_file);
        let text = self
            .file_text(&main)
            .ok_or_else(|| format!("Could not read {}", main.display()))?;
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let find = |needle: &str| {
            lines
                .iter()
                .position(|l| crate::editor::complete::strip_comment(l).contains(needle))
        };
        let end_doc = find("\\end{document}");
        let main_dir = self.main_dir();
        // The path TeX is given: relative to the main file's folder.
        let target = bib.target.clone();
        let rel_target = target
            .strip_prefix(&main_dir)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| target.clone());
        let shown = rel_target.to_string_lossy().replace('\\', "/");
        let mut inserts: Vec<(usize, Vec<String>)> = Vec::new();
        let what;
        if bib.biblatex {
            let pkg = lines.iter().position(|l| {
                let code = crate::editor::complete::strip_comment(l);
                code.contains("\\usepackage") && code.contains("biblatex")
            });
            let at = pkg
                .map(|p| p + 1)
                .or_else(|| find("\\begin{document}"))
                .unwrap_or(0);
            inserts.push((at, vec![format!("\\addbibresource{{{shown}}}")]));
            if find("\\printbibliography").is_none() {
                inserts.push((
                    end_doc.unwrap_or(lines.len()),
                    vec!["\\printbibliography".to_string()],
                ));
            }
            what = format!("\\addbibresource{{{shown}}}");
        } else {
            let stem = shown.strip_suffix(".bib").unwrap_or(&shown).to_string();
            let mut add = Vec::new();
            if find("\\bibliographystyle").is_none() {
                add.push("\\bibliographystyle{plain}".to_string());
            }
            add.push(format!("\\bibliography{{{stem}}}"));
            inserts.push((end_doc.unwrap_or(lines.len()), add));
            what = format!("\\bibliography{{{stem}}}");
        }
        // Later lines first, so earlier line numbers stay right.
        inserts.sort_by(|a, b| b.0.cmp(&a.0));
        let added: usize = inserts.iter().map(|i| i.1.len()).sum();
        let first_at = inserts.iter().map(|i| i.0).min().unwrap_or(0);
        match self.docs.get_mut(&main) {
            Some(doc @ Doc::Text { .. }) => {
                if let Doc::Text { buf, .. } = doc {
                    buf.checkpoint(self.vim.cursor);
                    for (at, ls) in &inserts {
                        let at = (*at).min(buf.line_count());
                        buf.insert_lines(at, ls);
                    }
                }
                Self::write_doc(&self.files, &main, doc)?;
                if self.current.as_ref() == Some(&main) && self.vim.cursor.line >= first_at {
                    self.vim.cursor.line += added;
                }
            }
            Some(_) => return Err(format!("{} is not a text file", main.display())),
            None => {
                let mut ls = lines.clone();
                for (at, add) in &inserts {
                    let at = (*at).min(ls.len());
                    for (i, l) in add.iter().enumerate() {
                        ls.insert(at + i, l.clone());
                    }
                }
                let mut out = ls.join("\n");
                if text.ends_with('\n') || text.is_empty() {
                    out.push('\n');
                }
                util::write_atomic(&self.files.join(&main), out.as_bytes())
                    .map_err(|e| format!("Could not write {}: {e}", main.display()))?;
            }
        }
        // BibTeX stops at a missing database file: make an empty one.
        let tpath = self.files.join(&target);
        if !tpath.exists() && !self.docs.contains_key(&target) {
            if let Some(parent) = tpath.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = util::write_atomic(&tpath, b"");
            self.rescan();
        }
        self.refs_bib = None;
        self.refresh_index();
        Ok(format!("Added {what} to {}", main.display()))
    }

    fn refs_window(&mut self, ctx: &egui::Context, sh: &mut Shared, c: &Colors) {
        // Read again every second, so edits in the editor show up.
        let stale = self
            .refs_bib
            .as_ref()
            .is_none_or(|(t, _)| t.elapsed() > Duration::from_millis(1000));
        if stale {
            self.refs_bib = Some((Instant::now(), self.project_bib()));
        }
        ctx.request_repaint_after(Duration::from_millis(1000));
        let screen = ctx.content_rect();
        let size = egui::vec2(
            (screen.width() - 60.0).clamp(560.0, 1180.0),
            (screen.height() - 90.0).clamp(380.0, 720.0),
        );
        let mut open = true;
        let mut actions = Vec::new();
        {
            let bib = &self.refs_bib.as_ref().unwrap().1;
            egui::Window::new(RichText::new("📖  References").strong())
                .id(egui::Id::unique("refs-window"))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .fixed_size(size)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(ctx, |ui| {
                    actions = refs_view::show(ui, c, sh.settings, sh.library, sh.refs, Some(bib));
                });
        }
        if !sh.refs.wants_escape()
            && !egui::Popup::is_any_open(ctx)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            open = false;
        }
        for a in actions {
            match a {
                refs_view::Action::Cite(keys) => {
                    if let Err(e) = self.add_to_project(&keys, sh.library) {
                        sh.refs.set_status(e, true);
                        continue;
                    }
                    match self.insert_citation(&keys, &sh.settings.cite_command) {
                        Ok(msg) => {
                            self.vim.set_message(msg, false);
                            self.last_edit = Some(Instant::now());
                            if sh.settings.auto_compile {
                                self.compile_due =
                                    Some(Instant::now() + Duration::from_millis(1500));
                            }
                            open = false;
                        }
                        Err(e) => sh.refs.set_status(e, true),
                    }
                }
                refs_view::Action::AddToProject(keys) => {
                    match self.add_to_project(&keys, sh.library) {
                        Ok((file, added)) => sh.refs.set_status(
                            match added.len() {
                                0 => format!("{} has them already", file.display()),
                                1 => format!("Added {} to {}", added[0], file.display()),
                                n => format!("Added {n} references to {}", file.display()),
                            },
                            false,
                        ),
                        Err(e) => sh.refs.set_status(e, true),
                    }
                }
                refs_view::Action::Open(file, line) => {
                    open = false;
                    self.open_file(ctx, &file, Some(line + 1));
                }
                refs_view::Action::LoadBibliography => match self.load_bibliography() {
                    Ok(msg) => {
                        sh.refs.set_status(msg, false);
                        if sh.settings.auto_compile {
                            self.compile_due = Some(Instant::now() + Duration::from_millis(500));
                        }
                    }
                    Err(e) => sh.refs.set_status(e, true),
                },
            }
        }
        if !open {
            self.close_refs();
        }
    }

    fn git_manager_ui(&mut self, ctx: &egui::Context, sh: &mut Shared, c: &Colors) {
        enum Act {
            Switch(String),
            Merge(String),
            Rename(String),
            Delete(String),
            NewBranch,
            NewTag,
            Show(String),
            DeleteTag(String),
            Close,
        }
        let mut act = None;
        let busy = self.git_busy();
        let refs = self.history.refs.clone();
        let cur = refs.current.clone();
        let resp = egui::Modal::new(egui::Id::unique("git-manager")).show(ctx, |ui| {
            ui.set_width(620.0);
            ui.horizontal(|ui| {
                ui.heading("Branches & tags");
                if busy {
                    ui.add(egui::Spinner::new().color(c.accent));
                    ui.label(RichText::new("Working…").small().color(c.dim));
                }
            });
            ui.label(
                RichText::new(
                    "A branch is a separate line of versions. Switching saves and commits \
                     your work first, so nothing is lost.",
                )
                .small()
                .color(c.dim),
            );
            ui.add_space(6.0);
            // A row: name, details, and buttons (`buttons_w` wide) on the right.
            let row = |ui: &mut egui::Ui,
                       name: RichText,
                       detail: String,
                       buttons_w: f32,
                       add: &mut dyn FnMut(&mut egui::Ui)| {
                ui.horizontal(|ui| {
                    let left = egui::Layout::left_to_right(egui::Align::Center);
                    ui.allocate_ui_with_layout(egui::vec2(160.0, 20.0), left, |ui| {
                        ui.set_min_width(160.0);
                        ui.add(egui::Label::new(name).truncate().selectable(false));
                    });
                    let w = (ui.available_width() - buttons_w).max(60.0);
                    ui.allocate_ui_with_layout(egui::vec2(w, 20.0), left, |ui| {
                        ui.set_min_width(w);
                        ui.add(
                            egui::Label::new(RichText::new(detail).small().color(c.dim))
                                .truncate()
                                .selectable(false),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        add(ui)
                    });
                });
            };
            ui.add_enabled_ui(!busy, |ui| {
                ui.label(RichText::new("Branches").strong().color(c.accent));
                egui::ScrollArea::vertical()
                    .id_salt("branches")
                    .max_height(200.0)
                    .show(ui, |ui| {
                        for b in &refs.branches {
                            let name = if b.current {
                                RichText::new(format!("● {}", b.name))
                                    .strong()
                                    .color(c.accent)
                            } else {
                                RichText::new(format!("  {}", b.name)).color(c.fg)
                            };
                            let detail =
                                format!("{} · {} · {}", b.short, util::ago(b.time), b.subject);
                            let buttons_w = if b.current { 80.0 } else { 300.0 };
                            row(ui, name, detail, buttons_w, &mut |ui| {
                                if !b.current {
                                    if ui
                                        .small_button("Delete")
                                        .on_hover_text("Delete this branch")
                                        .clicked()
                                    {
                                        act = Some(Act::Delete(b.name.clone()));
                                    }
                                    if let Some(cur) = &cur
                                        && ui
                                            .small_button("Merge")
                                            .on_hover_text(format!(
                                                "Bring the changes from {} into {cur}",
                                                b.name
                                            ))
                                            .clicked()
                                    {
                                        act = Some(Act::Merge(b.name.clone()));
                                    }
                                }
                                if ui.small_button("Rename").clicked() {
                                    act = Some(Act::Rename(b.name.clone()));
                                }
                                if !b.current
                                    && ui
                                        .small_button("Switch")
                                        .on_hover_text("Commit your work, then open this branch")
                                        .clicked()
                                {
                                    act = Some(Act::Switch(b.name.clone()));
                                }
                            });
                        }
                    });
                if cur.is_none() && !refs.branches.is_empty() {
                    ui.label(
                        RichText::new("Not on a branch right now.")
                            .small()
                            .color(c.warning),
                    );
                }
                if ui.button("+ New branch…").clicked() {
                    act = Some(Act::NewBranch);
                }
                ui.add_space(6.0);
                ui.separator();
                ui.label(RichText::new("Tags").strong().color(c.accent));
                if refs.tags.is_empty() {
                    ui.label(
                        RichText::new("No tags yet. A tag names a version, e.g. \"submitted\".")
                            .small()
                            .color(c.dim),
                    );
                }
                egui::ScrollArea::vertical()
                    .id_salt("tags")
                    .max_height(200.0)
                    .show(ui, |ui| {
                        for t in &refs.tags {
                            let name = RichText::new(format!("🏷 {}", t.name)).color(c.fg);
                            let detail =
                                format!("{} · {} · {}", t.short, util::ago(t.time), t.message);
                            row(ui, name, detail, 140.0, &mut |ui| {
                                if ui.small_button("Delete").clicked() {
                                    act = Some(Act::DeleteTag(t.name.clone()));
                                }
                                if ui
                                    .small_button("Show")
                                    .on_hover_text("Show this version in History")
                                    .clicked()
                                {
                                    act = Some(Act::Show(t.commit.clone()));
                                }
                            });
                        }
                    });
                if ui.button("+ New tag…").clicked() {
                    act = Some(Act::NewTag);
                }
            });
            ui.add_space(8.0);
            if ui.button("Close").clicked() {
                act = Some(Act::Close);
            }
        });
        if resp.should_close() && act.is_none() {
            act = Some(Act::Close);
        }
        let into = cur.unwrap_or_default();
        match act {
            None => {}
            Some(Act::Close) => {
                self.git_manager = false;
                self.view.focus();
            }
            Some(Act::Switch(name)) => {
                self.start_ref_op(sh, RefKind::Files, move |d| git::switch_branch(d, &name));
            }
            Some(Act::Merge(name)) => self.modal = Some(Modal::Merge { name, into }),
            Some(Act::Rename(old)) => {
                self.modal = Some(Modal::RenameBranch {
                    name: old.clone(),
                    old,
                })
            }
            Some(Act::Delete(name)) => {
                self.modal = Some(Modal::DeleteBranch { name, force: false })
            }
            Some(Act::NewBranch) => {
                self.modal = Some(Modal::NewBranch {
                    name: String::new(),
                    start: "HEAD".into(),
                    label: "the current version".into(),
                    switch: true,
                })
            }
            Some(Act::NewTag) => {
                self.modal = Some(Modal::NewTag {
                    name: String::new(),
                    message: String::new(),
                    target: "HEAD".into(),
                    label: "the current version".into(),
                })
            }
            Some(Act::Show(hash)) => {
                self.git_manager = false;
                self.right = RightPane::History;
                self.load_patch(hash);
            }
            Some(Act::DeleteTag(name)) => self.modal = Some(Modal::DeleteTag { name }),
        }
    }

    fn history_pane(&mut self, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors) {
        egui::Panel::top("hist-tools")
            .frame(
                egui::Frame::new()
                    .fill(c.panel)
                    .inner_margin(egui::Margin::symmetric(8, 6)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("History").strong());
                    ui.label(
                        RichText::new(format!("{} versions", self.history.commits.len()))
                            .small()
                            .color(c.dim),
                    );
                    let branch = self
                        .history
                        .refs
                        .current
                        .clone()
                        .unwrap_or_else(|| "no branch".into());
                    if ui
                        .button(format!("🔀 {branch}"))
                        .on_hover_text("Branches and tags")
                        .clicked()
                    {
                        self.git_manager = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("✖")
                            .on_hover_text("Back to the PDF")
                            .clicked()
                        {
                            self.right = RightPane::Pdf;
                        }
                        if ui.small_button("⟳").clicked() {
                            self.load_history();
                        }
                    });
                });
            });
        let selected = self.history.selected.clone();
        let commit = selected
            .as_ref()
            .and_then(|h| self.history.commits.iter().find(|x| &x.hash == h).cloned());
        egui::Panel::top("hist-list")
            .resizable(true)
            .default_size(260.0)
            .min_size(100.0)
            .frame(
                egui::Frame::new()
                    .fill(c.deep)
                    .inner_margin(egui::Margin::symmetric(6, 4)),
            )
            .show(ui, |ui| {
                if self.history.loading.is_some() && self.history.commits.is_empty() {
                    ui.add(egui::Spinner::new().color(c.accent));
                }
                if let Some(e) = &self.history.error {
                    ui.label(RichText::new(e).color(c.error));
                }
                let mut clicked = None;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut last_day = String::new();
                        for cm in &self.history.commits {
                            let day = util::local_date(cm.time);
                            if day != last_day {
                                ui.add_space(4.0);
                                ui.label(RichText::new(&day).small().strong().color(c.accent));
                                last_day = day;
                            }
                            let is_sel = selected.as_deref() == Some(cm.hash.as_str());
                            let auto = cm.subject.starts_with("Auto-commit");
                            let time = chrono::DateTime::from_timestamp(cm.time, 0)
                                .map(|d| {
                                    d.with_timezone(&chrono::Local)
                                        .format("%H:%M:%S")
                                        .to_string()
                                })
                                .unwrap_or_default();
                            let font = egui::TextStyle::Button.resolve(ui.style());
                            let base = if is_sel {
                                c.on_accent
                            } else if auto {
                                c.dim
                            } else {
                                c.fg
                            };
                            let mut job = egui::text::LayoutJob::default();
                            let mut add = |t: &str, color: Color32| {
                                job.append(t, 0.0, egui::TextFormat::simple(font.clone(), color));
                            };
                            add(&format!("{time}  {}  ", cm.short), base);
                            // Branches and tags on this version.
                            for r in &cm.refs {
                                let (t, color) = match r {
                                    RefName::Tag(n) => (format!("🏷 {n}  "), c.warning),
                                    RefName::Branch(n) => (format!("🔀 {n}  "), c.success),
                                };
                                add(&t, if is_sel { c.on_accent } else { color });
                            }
                            add(&cm.subject, base);
                            let b = egui::Button::new(job)
                                .fill(if is_sel {
                                    c.accent
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .stroke(egui::Stroke::NONE)
                                .min_size(egui::vec2(ui.available_width(), 0.0))
                                .wrap_mode(egui::TextWrapMode::Truncate);
                            if ui
                                .add(b)
                                .on_hover_text(format!(
                                    "{}\n{} · {}",
                                    cm.subject,
                                    cm.author,
                                    util::local_datetime(cm.time)
                                ))
                                .clicked()
                            {
                                clicked = Some(cm.hash.clone());
                            }
                        }
                    });
                if let Some(h) = clicked {
                    self.load_patch(h);
                }
            });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let Some(cm) = commit else {
                ui.vertical_centered(|ui| {
                    ui.add_space(30.0);
                    ui.label(RichText::new("Select a version to see what changed").color(c.dim));
                    ui.label(
                        RichText::new("Versions are committed to git automatically.")
                            .small()
                            .color(c.faint),
                    );
                });
                return;
            };
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("↺ Restore this version").clicked() {
                            self.modal = Some(Modal::Restore {
                                hash: cm.hash.clone(),
                                short: cm.short.clone(),
                                when: util::local_datetime(cm.time),
                            });
                        }
                        if ui.button("⬇ Download this version").clicked() {
                            self.export_version(sh, &cm.hash, &cm.short);
                        }
                        if ui
                            .button("🏷 Tag this version")
                            .on_hover_text("Give this version a name")
                            .clicked()
                        {
                            self.modal = Some(Modal::NewTag {
                                name: String::new(),
                                message: String::new(),
                                target: cm.hash.clone(),
                                label: format!("version {}", cm.short),
                            });
                        }
                        if ui
                            .button("🔀 Branch from here")
                            .on_hover_text("Start a new branch at this version")
                            .clicked()
                        {
                            self.modal = Some(Modal::NewBranch {
                                name: String::new(),
                                start: cm.hash.clone(),
                                label: format!("version {}", cm.short),
                                switch: true,
                            });
                        }
                    });
                    match &self.history.signature {
                        Some((h, Some(sig))) if *h == cm.hash => {
                            let color = if sig.is_good() {
                                c.success
                            } else if sig.status == 'B' {
                                c.error
                            } else {
                                c.warning
                            };
                            ui.label(RichText::new(format!("🔏 {}", sig.describe())).color(color));
                        }
                        Some((h, None)) if *h == cm.hash => {
                            ui.label(RichText::new("Not signed").small().color(c.faint));
                        }
                        _ => {}
                    }
                });
            ui.separator();
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .id_salt("patch")
                .show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            match &self.history.patch {
                                Some((h, text)) if *h == cm.hash => {
                                    for line in text.lines().take(20000) {
                                        let rt = RichText::new(line).monospace();
                                        // Removed lines are also struck through and added
                                        // lines tinted, so diffs read clearly even in
                                        // monochrome themes like Lumon.
                                        let rt = if line.starts_with("+++")
                                            || line.starts_with("---")
                                        {
                                            rt.color(c.dim)
                                        } else if line.starts_with('+') {
                                            rt.color(c.success)
                                                .background_color(c.success.gamma_multiply(0.14))
                                        } else if line.starts_with('-') {
                                            rt.color(c.error)
                                                .strikethrough()
                                                .background_color(c.error.gamma_multiply(0.10))
                                        } else if line.starts_with("@@") {
                                            rt.color(c.accent)
                                        } else if line.starts_with("diff --git") {
                                            rt.color(c.warning).strong()
                                        } else {
                                            rt.color(c.fg)
                                        };
                                        ui.add(egui::Label::new(rt).extend());
                                    }
                                }
                                _ => {
                                    ui.add(egui::Spinner::new().color(c.accent));
                                }
                            }
                        });
                });
        });
    }

    fn modals(&mut self, ctx: &egui::Context, sh: &mut Shared, c: &Colors) {
        let Some(modal) = &mut self.modal else { return };
        let mut close = false;
        let mut ok = false;
        let resp = egui::Modal::new(egui::Id::unique("ws-modal")).show(ctx, |ui| {
            ui.set_width(380.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            match modal {
                Modal::NewEntry { dir, name, folder } => {
                    ui.heading(if *folder { "New folder" } else { "New file" });
                    let where_ = if dir.as_os_str().is_empty() { "the project root".into() } else { format!("{}/", dir.display()) };
                    ui.label(RichText::new(format!("In {where_}")).color(c.dim));
                    let r = ui.add(egui::TextEdit::singleline(name).hint_text(if *folder { "figures" } else { "chapter.tex" }).desired_width(f32::INFINITY));
                    r.request_focus();
                    ok = enter && !name.trim().is_empty();
                }
                Modal::Rename { rel, name } => {
                    ui.heading("Rename");
                    ui.label(RichText::new(rel.display().to_string()).color(c.dim));
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    r.request_focus();
                    ui.label(RichText::new("To move it, type a path from the project root, e.g. figures/plot.png").small().color(c.faint));
                    ok = enter && !name.trim().is_empty();
                }
                Modal::Delete { rel } => {
                    ui.heading("Delete");
                    ui.label(format!("Delete {}?", rel.display()));
                    ui.label(RichText::new("You can get it back from History.").small().color(c.dim));
                    ok = enter;
                }
                Modal::Commit { message } => {
                    ui.heading("Commit a version");
                    ui.label(RichText::new("Name this point in the history, e.g. \"Draft sent to supervisor\".").color(c.dim));
                    let r = ui.add(egui::TextEdit::singleline(message).hint_text("Describe the version").desired_width(f32::INFINITY));
                    r.request_focus();
                    ok = enter;
                }
                Modal::Restore { short, when, .. } => {
                    ui.heading("Restore this version?");
                    ui.label(format!("The project will go back to version {short} from {when}."));
                    ui.label(RichText::new("Nothing is lost: the current state is committed first, and the restore is recorded as a new version.").small().color(c.dim));
                    ok = enter;
                }
                Modal::RenameProject { name } => {
                    ui.heading("Rename project");
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    r.request_focus();
                    ok = enter && !name.trim().is_empty();
                }
                Modal::SaveTemplate { name, desc } => {
                    ui.heading("Save as template");
                    ui.label(RichText::new("New projects can start from a copy of this project's files.").color(c.dim));
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    ui.label("Description");
                    ui.add(egui::TextEdit::multiline(desc).desired_rows(2).desired_width(f32::INFINITY));
                }
                Modal::NewBranch { name, label, switch, .. } => {
                    ui.heading("New branch");
                    ui.label(RichText::new(format!("A separate line of versions, starting from {label}.")).color(c.dim));
                    let r = ui.add(egui::TextEdit::singleline(name).hint_text("e.g. second-draft").desired_width(f32::INFINITY));
                    r.request_focus();
                    ui.checkbox(switch, "Switch to it now");
                    ok = enter && !name.trim().is_empty();
                }
                Modal::RenameBranch { old, name } => {
                    ui.heading("Rename branch");
                    ui.label(RichText::new(old.as_str()).color(c.dim));
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    r.request_focus();
                    ok = enter && !name.trim().is_empty();
                }
                Modal::DeleteBranch { name, force } => {
                    ui.heading("Delete branch");
                    if *force {
                        ui.label(format!("{name} has versions that are on no other branch."));
                        ui.label(RichText::new("Deleting it loses those versions. Merge it first to keep them.").color(c.warning));
                    } else {
                        ui.label(format!("Delete the branch {name}?"));
                        ui.label(RichText::new("Its versions stay if another branch has them; otherwise you are asked again.").small().color(c.dim));
                    }
                    // Losing versions takes a click, not a stray Enter.
                    ok = enter && !*force;
                }
                Modal::Merge { name, into } => {
                    ui.heading("Merge branch");
                    ui.label(format!("Bring the changes from {name} into {into}?"));
                    ui.label(RichText::new("Your work is committed first. If both branches change the same lines, the merge is undone and nothing changes.").small().color(c.dim));
                    ok = enter;
                }
                Modal::NewTag { name, message, label, .. } => {
                    ui.heading("New tag");
                    ui.label(RichText::new(format!("Name {label}, e.g. \"submitted\" or \"v1.0\".")).color(c.dim));
                    let r = ui.add(egui::TextEdit::singleline(name).hint_text("Tag name").desired_width(f32::INFINITY));
                    if ui.memory(|m| m.focused().is_none()) {
                        r.request_focus();
                    }
                    ui.label("Message (optional)");
                    ui.add(egui::TextEdit::singleline(message).hint_text("Sent to the journal").desired_width(f32::INFINITY));
                    if git::signing().enabled {
                        ui.label(RichText::new("The tag will be signed with your GPG key.").small().color(c.dim));
                    }
                    ok = enter && !name.trim().is_empty();
                }
                Modal::DeleteTag { name } => {
                    ui.heading("Delete tag");
                    ui.label(format!("Delete the tag {name}?"));
                    ui.label(RichText::new("The version it names stays in the history.").small().color(c.dim));
                    ok = enter;
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = match modal {
                    Modal::Delete { .. } | Modal::DeleteTag { .. } => "Delete",
                    Modal::DeleteBranch { force: false, .. } => "Delete",
                    Modal::DeleteBranch { force: true, .. } => "Delete anyway",
                    Modal::NewBranch { .. } => "Create",
                    Modal::Merge { .. } => "Merge",
                    Modal::NewTag { .. } => "Tag",
                    Modal::Restore { .. } => "Restore",
                    Modal::Commit { .. } => "Commit",
                    Modal::SaveTemplate { .. } => "Save template",
                    Modal::NewEntry { .. } => "Create",
                    _ => "Rename",
                };
                if ui.add(egui::Button::new(RichText::new(label).color(c.on_accent)).fill(c.accent)).clicked() {
                    ok = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if resp.should_close() {
            close = true;
        }
        if ok {
            let modal = self.modal.take().unwrap();
            self.apply_modal(ctx, modal, sh);
        } else if close {
            self.modal = None;
            self.view.focus();
        }
    }

    fn apply_modal(&mut self, ctx: &egui::Context, modal: Modal, sh: &mut Shared) {
        match modal {
            Modal::NewEntry { dir, name, folder } => {
                let Some(rel) = util::safe_relative(&dir.join(name.trim()).to_string_lossy())
                else {
                    sh.toasts.error("That name is not allowed");
                    return;
                };
                let path = self.files.join(&rel);
                if path.exists() {
                    sh.toasts.error(format!("{} already exists", rel.display()));
                    return;
                }
                let r = if folder {
                    std::fs::create_dir_all(&path)
                } else {
                    path.parent()
                        .map(std::fs::create_dir_all)
                        .transpose()
                        .and_then(|_| std::fs::write(&path, ""))
                };
                match r {
                    Ok(()) => {
                        self.rescan();
                        if folder {
                            self.expanded.insert(rel.clone());
                            self.selected_dir = rel;
                        } else {
                            self.open_file(ctx, &rel, None);
                        }
                    }
                    Err(e) => sh
                        .toasts
                        .error(format!("Could not create {}: {e}", rel.display())),
                }
            }
            Modal::Rename { rel, name } => {
                // A plain name renames in place; a path with "/" is taken
                // from the project root, which also moves the item.
                let parent = rel.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                let n = name.trim();
                let target = if n.contains('/') {
                    n.trim_start_matches('/').to_string()
                } else {
                    parent.join(n).to_string_lossy().into_owned()
                };
                let Some(new_rel) = util::safe_relative(&target) else {
                    sh.toasts.error("That name is not allowed");
                    return;
                };
                if new_rel == rel {
                    return;
                }
                let (from, to) = (self.files.join(&rel), self.files.join(&new_rel));
                if to.exists() {
                    sh.toasts
                        .error(format!("{} already exists", new_rel.display()));
                    return;
                }
                if new_rel.starts_with(&rel) {
                    sh.toasts.error("A folder cannot be moved into itself");
                    return;
                }
                self.snapshot(&format!("Snapshot before renaming {}", rel.display()));
                if let Some(dir) = to.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = std::fs::rename(&from, &to) {
                    sh.toasts.error(format!("Rename failed: {e}"));
                    return;
                }
                // Re-key open documents under the new path.
                let keys: Vec<PathBuf> = self.docs.keys().cloned().collect();
                for k in keys {
                    if let Ok(rest) = k.strip_prefix(&rel) {
                        let nk = if rest.as_os_str().is_empty() {
                            new_rel.clone()
                        } else {
                            new_rel.join(rest)
                        };
                        if let Some(d) = self.docs.remove(&k) {
                            self.docs.insert(nk.clone(), d);
                        }
                        if self.current.as_ref() == Some(&k) {
                            self.current = Some(nk);
                        }
                    }
                }
                // Comments and tracked changes go with the file.
                self.review
                    .rename(&review_ui::key_of(&rel), &review_ui::key_of(&new_rel));
                self.review_ui.touch();
                let main = PathBuf::from(&self.project.meta.main_file);
                if let Ok(rest) = main.strip_prefix(&rel) {
                    let nm = if rest.as_os_str().is_empty() {
                        new_rel.clone()
                    } else {
                        new_rel.join(rest)
                    };
                    self.project.meta.main_file = nm.to_string_lossy().into_owned();
                    let _ = self.project.save_meta();
                }
                self.rescan();
            }
            Modal::Delete { rel } => {
                let path = self.files.join(&rel);
                if !path.starts_with(&self.files) || rel.as_os_str().is_empty() {
                    return;
                }
                // Record the file in history before it goes away.
                self.snapshot(&format!("Snapshot before deleting {}", rel.display()));
                let r = if path.is_dir() {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                match r {
                    Ok(()) => {
                        self.docs.retain(|k, _| !k.starts_with(&rel));
                        if self.current.as_ref().is_some_and(|c| c.starts_with(&rel)) {
                            self.current = None;
                        }
                        self.rescan();
                        sh.toasts.info(format!("Deleted {}", rel.display()));
                    }
                    Err(e) => sh.toasts.error(format!("Delete failed: {e}")),
                }
            }
            Modal::Commit { message } => {
                let msg = if message.trim().is_empty() {
                    format!(
                        "Version of {}",
                        chrono::Local::now().format("%Y-%m-%d %H:%M")
                    )
                } else {
                    message.trim().to_string()
                };
                self.start_commit(GitOp::Manual, msg, None);
            }
            Modal::Restore { hash, short, .. } => {
                self.start_commit(GitOp::Restore, String::new(), Some((hash, short)));
            }
            Modal::RenameProject { name } => {
                self.project.meta.name = name.trim().to_string();
                self.project.touch();
                let _ = sh.jobs.send(JobMsg::ProjectsChanged);
            }
            Modal::SaveTemplate { name, desc } => {
                let _ = self.save_all();
                match sh.store.save_as_template(&self.project, &name, &desc) {
                    Ok(t) => sh
                        .toasts
                        .success(format!("Saved template \"{}\"", t.meta.name)),
                    Err(e) => sh.toasts.error(format!("Could not save template: {e}")),
                }
            }
            Modal::NewBranch {
                name,
                start,
                switch,
                ..
            } => {
                let kind = if switch {
                    RefKind::Files
                } else {
                    RefKind::Refs
                };
                self.start_ref_op(sh, kind, move |d| {
                    git::create_branch(d, &name, &start, switch)
                });
            }
            Modal::RenameBranch { old, name } => {
                self.start_ref_op(sh, RefKind::Refs, move |d| {
                    git::rename_branch(d, &old, &name)
                });
            }
            Modal::DeleteBranch { name, force } => {
                let kind = RefKind::DeleteBranch(name.clone());
                self.start_ref_op(sh, kind, move |d| git::delete_branch(d, &name, force));
            }
            Modal::Merge { name, .. } => {
                self.start_ref_op(sh, RefKind::Files, move |d| git::merge(d, &name));
            }
            Modal::NewTag {
                name,
                message,
                target,
                ..
            } => {
                let sign = git::signing();
                self.start_ref_op(sh, RefKind::Refs, move |d| {
                    git::create_tag(d, &name, &target, &message, &sign)
                });
            }
            Modal::DeleteTag { name } => {
                self.start_ref_op(sh, RefKind::Refs, move |d| git::delete_tag(d, &name));
            }
        }
        self.view.focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Open a project in a workspace, as the app does.
    fn open_ws(ctx: &egui::Context, p: &Project, s: &Settings) -> Workspace {
        let colors = Colors::from_palette(&crate::theme::Palette::fallback());
        Workspace::open(ctx, p.clone(), s, &colors).unwrap()
    }

    /// A position that exists in the file: `line`, column 1 (or 0).
    fn spot(ws: &Workspace, line: usize) -> Pos {
        let Some(Doc::Text { buf, .. }) = ws.current.as_ref().and_then(|c| ws.docs.get(c)) else {
            panic!("no text file open")
        };
        buf.clamp(Pos::new(line, 1), false)
    }

    fn library(dir: &Path, bib: &str) -> crate::library::Library {
        std::fs::write(dir.join("library.bib"), bib).unwrap();
        crate::library::Library::load(dir.join("library.bib"))
    }

    fn text_of(ws: &Workspace, rel: &str) -> String {
        ws.file_text(Path::new(rel)).unwrap()
    }

    #[test]
    fn reference_manager_reads_adds_and_cites() {
        let d = tempfile::tempdir().unwrap();
        let store = crate::project::Store::open(d.path().join("store")).unwrap();
        let p = store.create("Paper", "builtin-article").unwrap();
        let ctx = egui::Context::default();
        let s = Settings {
            autocommit: false,
            ..Default::default()
        };
        let lib = library(
            d.path(),
            "@article{lamport1986latex, author={Leslie Lamport}, title={LaTeX}, year={1986}}\n\
             @book{knuth1984, author={Donald E. Knuth}, title={Other}, year={1984}}\n",
        );
        let mut ws = open_ws(&ctx, &p, &s);
        ws.rescan();

        // The article template cites knuth1984, which references.bib has.
        let b = ws.project_bib();
        assert!(b.loads_bib && !b.biblatex);
        assert_eq!(b.target, PathBuf::from("references.bib"));
        assert_eq!(b.entries.len(), 1);
        assert_eq!(b.entries[0].entry.key, "knuth1984");
        assert!(b.missing.is_empty(), "{:?}", b.missing);
        assert!(b.can_cite);

        // A citation with no entry is noticed, then copied from the library.
        let main = PathBuf::from("main.tex");
        let Some(Doc::Text { buf, .. }) = ws.docs.get_mut(&main) else {
            panic!()
        };
        let end = buf.last_line();
        buf.insert_lines(
            end,
            &["See \\citep[p.~2]{lamport1986latex, nobody}.".to_string()],
        );
        let b = ws.project_bib();
        assert_eq!(b.missing, ["lamport1986latex", "nobody"]);
        let (file, added) = ws
            .add_to_project(
                &[
                    "lamport1986latex".into(),
                    "knuth1984".into(),
                    "nobody".into(),
                ],
                &lib,
            )
            .unwrap();
        assert_eq!(file, PathBuf::from("references.bib"));
        assert_eq!(
            added,
            ["lamport1986latex"],
            "knuth1984 is there already, nobody is nowhere"
        );
        let bibtext = std::fs::read_to_string(ws.files.join("references.bib")).unwrap();
        assert!(
            bibtext.contains("}\n\n@article{lamport1986latex,\n"),
            "{bibtext}"
        );
        assert!(bibtext.ends_with("}\n"));
        assert_eq!(ws.project_bib().missing, ["nobody"]);
        // Adding again changes nothing.
        let (_, added) = ws
            .add_to_project(&["lamport1986latex".into()], &lib)
            .unwrap();
        assert!(added.is_empty());
        assert_eq!(
            std::fs::read_to_string(ws.files.join("references.bib")).unwrap(),
            bibtext
        );

        // Citing at the cursor, in Normal mode after the character under it.
        let Some(Doc::Text { buf, .. }) = ws.docs.get_mut(&main) else {
            panic!()
        };
        buf.insert_lines(0, &["As shown".to_string()]);
        ws.vim.cursor = Pos::new(0, 7);
        assert_eq!(
            ws.insert_citation(&["a".into(), "b".into()], "citep")
                .unwrap(),
            "Cited a, b"
        );
        assert_eq!(
            text_of(&ws, "main.tex").lines().next().unwrap(),
            "As shown\\citep{a,b}"
        );
        assert_eq!(ws.vim.cursor, Pos::new(0, 18), "on the closing brace");
        // Inside a \cite{...}: added to it, once.
        ws.vim.cursor = Pos::new(0, 16);
        ws.insert_citation(&["c".into(), "a".into()], "cite")
            .unwrap();
        assert_eq!(
            text_of(&ws, "main.tex").lines().next().unwrap(),
            "As shown\\citep{a,b,c}"
        );
        assert_eq!(
            ws.insert_citation(&["b".into()], "cite").unwrap(),
            "Already cited here: b"
        );
        // Undo takes the citation away in one step.
        let cur = ws.vim.cursor;
        let Some(Doc::Text { buf, .. }) = ws.docs.get_mut(&main) else {
            panic!()
        };
        buf.undo(cur);
        assert_eq!(buf.line_string(0), "As shown\\citep{a,b}");

        // Not in a .tex file.
        ws.open_file(&ctx, Path::new("references.bib"), None);
        assert!(ws.project_bib().can_cite == false);
        assert!(ws.insert_citation(&["a".into()], "cite").is_err());
    }

    #[test]
    fn reference_manager_loads_the_bibliography() {
        let d = tempfile::tempdir().unwrap();
        let store = crate::project::Store::open(d.path().join("store")).unwrap();
        let ctx = egui::Context::default();
        let s = Settings {
            autocommit: false,
            ..Default::default()
        };
        // BibTeX, in a project that has no .bib file yet.
        let p = store.create("Blank", "builtin-blank").unwrap();
        let mut ws = open_ws(&ctx, &p, &s);
        ws.rescan();
        let b = ws.project_bib();
        assert!(!b.loads_bib);
        assert_eq!(b.target, PathBuf::from("references.bib"));
        assert_eq!(
            ws.load_bibliography().unwrap(),
            "Added \\bibliography{references} to main.tex"
        );
        let t = text_of(&ws, "main.tex");
        assert!(
            t.contains("Start writing here.\n\n\\bibliographystyle{plain}\n\\bibliography{references}\n\\end{document}"),
            "{t}"
        );
        assert!(ws.files.join("references.bib").is_file());
        assert!(ws.project_bib().loads_bib);
        // The main file on disk too (it was saved).
        assert_eq!(
            std::fs::read_to_string(ws.files.join("main.tex"))
                .unwrap()
                .trim_end(),
            t.trim_end()
        );

        // biblatex.
        let p = store.create("Bl", "builtin-blank").unwrap();
        let mut ws = open_ws(&ctx, &p, &s);
        let main = PathBuf::from("main.tex");
        let Some(Doc::Text { buf, .. }) = ws.docs.get_mut(&main) else {
            panic!()
        };
        buf.insert_lines(3, &["\\usepackage[style=authoryear]{biblatex}".to_string()]);
        std::fs::write(ws.files.join("refs.bib"), "@book{a, title={A}}\n").unwrap();
        ws.rescan();
        let b = ws.project_bib();
        assert!(b.biblatex && !b.loads_bib);
        assert_eq!(b.target, PathBuf::from("refs.bib"));
        ws.load_bibliography().unwrap();
        let t = text_of(&ws, "main.tex");
        assert!(
            t.contains("{biblatex}\n\\addbibresource{refs.bib}\n"),
            "{t}"
        );
        assert!(t.contains("\\printbibliography\n\\end{document}"), "{t}");
        assert!(ws.project_bib().loads_bib);
    }

    #[test]
    fn cursor_positions_come_back_until_they_are_too_old() {
        let d = tempfile::tempdir().unwrap();
        let store = crate::project::Store::open(d.path().to_path_buf()).unwrap();
        let p = store.create("Paper", "builtin-article").unwrap();
        let ctx = egui::Context::default();
        let mut s = Settings::default();
        s.autocommit = false;
        let (main, bib) = (PathBuf::from("main.tex"), PathBuf::from("references.bib"));

        // First visit: move around two files, end in main.tex.
        let mut ws = open_ws(&ctx, &p, &s);
        assert_eq!(ws.current.as_ref(), Some(&main));
        assert_eq!(ws.vim.cursor, Pos::default());
        ws.open_file(&ctx, &bib, None);
        let bib_pos = spot(&ws, 3);
        ws.vim.cursor = bib_pos;
        ws.open_file(&ctx, &main, None);
        let main_pos = spot(&ws, 6);
        assert_ne!(main_pos, Pos::default());
        ws.vim.cursor = main_pos;
        ws.close(&s);
        let saved = p.load_positions().unwrap();
        assert_eq!(saved.file.as_deref(), Some("main.tex"));
        assert_eq!(saved.cursors["main.tex"], [main_pos.line, main_pos.col]);
        assert_eq!(saved.cursors["references.bib"], [bib_pos.line, bib_pos.col]);

        // Back again: the same file and spot; the other file remembers too.
        let mut ws = open_ws(&ctx, &p, &s);
        assert_eq!(ws.current.as_ref(), Some(&main));
        assert_eq!(ws.vim.cursor, main_pos);
        ws.open_file(&ctx, &bib, None);
        assert_eq!(ws.vim.cursor, bib_pos);
        ws.close(&s);

        // It reopens in the file it was left in.
        let mut ws = open_ws(&ctx, &p, &s);
        assert_eq!(ws.current.as_ref(), Some(&bib));
        assert_eq!(ws.vim.cursor, bib_pos);
        ws.open_file(&ctx, &main, None);
        ws.close(&s);

        // Turned off: start at the top of the main file, but keep the
        // positions for when it is turned back on.
        s.restore_position = false;
        let mut ws = open_ws(&ctx, &p, &s);
        assert_eq!(ws.current.as_ref(), Some(&main));
        assert_eq!(ws.vim.cursor, Pos::default());
        ws.vim.cursor = main_pos;
        ws.close(&s);
        assert_eq!(
            p.load_positions().unwrap().cursors["references.bib"],
            [bib_pos.line, bib_pos.col]
        );
        s.restore_position = true;

        // Too old: not used, and forgotten.
        let mut old = p.load_positions().unwrap();
        old.saved -= 91 * 86_400;
        p.save_positions(&old).unwrap();
        s.restore_position_days = 90;
        let mut ws = open_ws(&ctx, &p, &s);
        assert_eq!(ws.current.as_ref(), Some(&main));
        assert_eq!(ws.vim.cursor, Pos::default());
        ws.close(&s);
        assert!(
            !p.load_positions()
                .unwrap()
                .cursors
                .contains_key("references.bib")
        );
        // ...but with a longer limit the same age is fine.
        let mut old = p.load_positions().unwrap();
        old.saved -= 91 * 86_400;
        old.cursors
            .insert("main.tex".into(), [main_pos.line, main_pos.col]);
        p.save_positions(&old).unwrap();
        s.restore_position_days = 120;
        let mut ws = open_ws(&ctx, &p, &s);
        assert_eq!(ws.vim.cursor, main_pos);
        ws.close(&s);

        // Positions past the end of a file that shrank are clamped, and
        // paths leaving the project are ignored.
        let mut odd = p.load_positions().unwrap();
        odd.cursors.insert("main.tex".into(), [99_999, 5]);
        odd.cursors.insert("../outside.tex".into(), [1, 1]);
        odd.file = Some("../outside.tex".into());
        p.save_positions(&odd).unwrap();
        let ws = open_ws(&ctx, &p, &s);
        assert_eq!(ws.current.as_ref(), Some(&main));
        let Some(Doc::Text { buf, .. }) = ws.docs.get(&main) else {
            panic!()
        };
        assert_eq!(ws.vim.cursor.line, buf.last_line());
        assert!(!ws.remembered.keys().any(|k| k.starts_with("..")));
    }

    #[test]
    fn comment_markers_by_file_type() {
        let m = |p: &str| comment_marker(Path::new(p));
        assert_eq!(m("main.tex"), Some("%"));
        assert_eq!(m("chapters/Intro.TEX"), Some("%"));
        assert_eq!(m("refs.bib"), Some("%"));
        assert_eq!(m("style.sty"), Some("%"));
        assert_eq!(m("plot.py"), Some("#"));
        assert_eq!(m("Makefile"), Some("#"));
        assert_eq!(m("latexmkrc"), Some("#"));
        assert_eq!(m(".gitignore"), Some("#"));
        assert_eq!(m("filter.lua"), Some("--"));
        assert_eq!(m("code.rs"), Some("//"));
        assert_eq!(m("notes.txt"), None);
        assert_eq!(m("figure.png"), None);
    }
}
