//! Reviewing in the project window: what is typed becomes tracked changes
//! (in Reviewing mode), the marks in the editor, and the review panel
//! beside it, as in Overleaf.
//!
//! Every frame, each open file's review catches up with its buffer
//! ([`seen`]): the user's own edits are tracked for them while reviewing;
//! a file reloaded from disk or changed by someone in a live session only
//! moves the ranges. In Viewing mode, an edit is put back.
//!
//! The panel lines its entries up with the text they belong to, the way
//! Overleaf does: the entry the cursor is in sits next to its line, the
//! others make room above and below it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Rect, RichText, Sense, Stroke};

use super::{Doc, Workspace};
use crate::app::Shared;
use crate::editor::buffer::{Buffer, Pos};
use crate::editor::view::{ReviewKind, ReviewMark};
use crate::review::{Change, FileReview, Kind, Mode, Review, TextOp, Thread, Who};
use crate::theme::Colors;
use crate::util;

/// The panel's width (less when the window is narrow).
pub(super) const PANEL_W: f32 = 310.0;

/// The review's name for a file.
pub(super) fn key_of(rel: &Path) -> String {
    rel.to_string_lossy().replace('\\', "/")
}

/// Bring `rel`'s review up to date with its buffer; edits since the last
/// look are tracked for `who`. In Editing mode a file with nothing to
/// review is not followed (its next look catches up without tracking).
/// Returns whether the review changed.
pub(super) fn seen(review: &mut Review, rel: &Path, buf: &Buffer, who: Option<&Who>) -> bool {
    let key = key_of(rel);
    let idle = review.mode == Mode::Editing;
    let f = match review.files.get_mut(&key) {
        Some(f) => f,
        None if idle => return false,
        None => review.files.entry(key).or_default(),
    };
    if idle && f.is_empty() {
        f.untracked_next();
        return false;
    }
    if f.seen_version() == Some(buf.version()) {
        return false;
    }
    f.observe(&buf.to_string(), buf.version(), who)
}

/// `rel`'s review, made if needed and up to date with the buffer.
fn file_mut<'a>(
    review: &'a mut Review,
    rel: &Path,
    buf: &Buffer,
    who: Option<&Who>,
) -> &'a mut FileReview {
    let f = review.files.entry(key_of(rel)).or_default();
    if f.seen_version() != Some(buf.version()) {
        f.observe(&buf.to_string(), buf.version(), who);
    }
    f
}

/// A change as the panel shows it: an insertion gets its text.
fn shown(f: &FileReview, ch: &Change) -> Change {
    let mut ch = ch.clone();
    if ch.kind == Kind::Insert {
        ch.text = f.slice(ch.start, ch.end);
    }
    ch
}

fn author_color(c: &Colors, name: &str) -> Color32 {
    crate::live::peer_color(c, name)
}

/// A piece of text for the panel: one line, at most `max` characters.
fn shorten(s: &str, max: usize) -> String {
    let one: String = s
        .chars()
        .map(|ch| match ch {
            '\n' => '⏎',
            '\t' => ' ',
            ch => ch,
        })
        .collect();
    if one.chars().count() > max {
        let mut t: String = one.chars().take(max).collect();
        t.push('…');
        t
    } else {
        one
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    /// The open file's entries, beside its text.
    #[default]
    File,
    /// Every file's entries, in a list.
    Overview,
    /// Resolved comments.
    Resolved,
}

/// A new comment being written.
pub(super) struct Composer {
    file: String,
    start: usize,
    end: usize,
    text: String,
    focus: bool,
}

/// Accept or reject several changes, once confirmed.
pub(super) struct Bulk {
    file: String,
    accept: bool,
    ids: Vec<String>,
}

#[derive(Default)]
pub(super) struct ReviewUi {
    /// The panel is shown.
    pub open: bool,
    tab: Tab,
    composer: Option<Composer>,
    /// Replies being written, by thread.
    replies: HashMap<String, String>,
    /// A message being edited: thread, message, text.
    editing: Option<(String, String, String)>,
    /// An entry clicked in the panel, shown open until the cursor moves.
    picked: Option<(String, Pos)>,
    confirm: Option<Bulk>,
    /// The review changed since it was saved.
    pub dirty: bool,
    saved_at: Option<Instant>,
    /// When the "you are viewing" note was last shown.
    note_at: Option<Instant>,
    /// The name setting and the name it gives (asking git is slow).
    name: Option<(String, String)>,
    /// Entry heights as last drawn, for lining them up.
    heights: HashMap<String, f32>,
    /// Counts changes to the review (a live session sends them).
    pub generation: u64,
}

impl ReviewUi {
    /// The review changed: save it, and send it to a live session.
    pub fn touch(&mut self) {
        self.dirty = true;
        self.generation += 1;
    }
}

/// What the panel asks for, done after it is drawn.
enum Act {
    Jump {
        file: String,
        off: usize,
        pick: Option<String>,
        center: bool,
    },
    Accept(String, Vec<String>),
    Reject(String, Vec<String>),
    Confirm(Bulk),
    StartComment,
    Comment {
        file: String,
        start: usize,
        end: usize,
        text: String,
    },
    CancelComment,
    Reply {
        file: String,
        thread: String,
        text: String,
    },
    Resolve(String, String),
    Reopen(String, String),
    DeleteThread(String, String),
    EditMessage {
        file: String,
        thread: String,
        msg: String,
        text: String,
    },
    DeleteMessage(String, String, String),
    Mode(Mode),
}

/// One entry of the current file's column.
enum Entry {
    Change(Change),
    Thread(Thread),
    /// Buttons for the selected text.
    Selection {
        start: usize,
        end: usize,
        changes: Vec<String>,
    },
    Composer,
}

impl Entry {
    fn key(&self) -> String {
        match self {
            Entry::Change(c) => c.id.clone(),
            Entry::Thread(t) => t.id.clone(),
            Entry::Selection { .. } => "+selection".into(),
            Entry::Composer => "+composer".into(),
        }
    }
}

impl Workspace {
    fn review_path(&self) -> PathBuf {
        self.project.dir.join("review.json")
    }

    /// This user's name for reviews.
    fn review_name(&mut self, sh: &Shared) -> String {
        let set = sh.settings.your_name.trim().to_string();
        if let Some((s, n)) = &self.review_ui.name
            && *s == set
        {
            return n.clone();
        }
        let n = sh.settings.display_name();
        self.review_ui.name = Some((set, n.clone()));
        n
    }

    fn me(&mut self, sh: &Shared) -> Who {
        Who {
            name: self.review_name(sh),
            time: chrono::Utc::now().timestamp(),
        }
    }

    /// Before the window is drawn: who edits are tracked for.
    pub(super) fn review_begin_frame(&mut self, sh: &Shared) {
        self.review_who = if self.review.mode == Mode::Reviewing {
            Some(self.me(sh))
        } else {
            None
        };
    }

    /// Catch every open file's review up with its buffer (in Viewing mode,
    /// putting edits back), and save now and then.
    pub(super) fn review_sweep(&mut self, sh: &mut Shared) {
        let who = self.review_who.clone();
        let viewing = self.review.mode == Mode::Viewing;
        let mut reverted = None;
        for (rel, doc) in self.docs.iter_mut() {
            let Doc::Text { buf, .. } = doc else { continue };
            if viewing
                && let Some(f) = self.review.files.get(&key_of(rel))
                && f.seen_version().is_some_and(|v| v != buf.version())
                && buf.to_string() != f.text
            {
                let text = f.text.clone();
                buf.set_text(&text);
                reverted = Some(rel.clone());
            }
            if seen(&mut self.review, rel, buf, who.as_ref()) {
                self.review_ui.touch();
            }
        }
        if let Some(rel) = reverted {
            if self.current.as_ref() == Some(&rel)
                && let Some(Doc::Text { buf, .. }) = self.docs.get(&rel)
            {
                let p = self.vim.cursor;
                self.vim.click(buf, p);
            }
            let now = Instant::now();
            if self
                .review_ui
                .note_at
                .is_none_or(|t| now.duration_since(t) > Duration::from_secs(4))
            {
                self.review_ui.note_at = Some(now);
                sh.toasts
                    .info("Viewing: the files are read-only (switch mode in the review panel)");
            }
        }
        if self.review_ui.dirty
            && self
                .review_ui
                .saved_at
                .is_none_or(|t| t.elapsed() > Duration::from_secs(1))
        {
            self.review_save(sh);
        }
    }

    fn review_save(&mut self, sh: &mut Shared) {
        self.review_ui.saved_at = Some(Instant::now());
        self.review_ui.dirty = false;
        if let Err(e) = self.review.save(&self.review_path()) {
            sh.toasts.error(format!("Could not save the review: {e}"));
        }
    }

    /// Tracked changes and open comments in the project's files (a deleted
    /// file's are kept, in case it comes back from History, but not
    /// counted).
    pub(super) fn review_counts(&self) -> (usize, usize) {
        self.review
            .files
            .iter()
            .filter(|(k, f)| !f.is_empty() && self.files.join(k).exists())
            .fold((0, 0), |(c, t), (_, f)| {
                (c + f.changes.len(), t + f.open_threads().count())
            })
    }

    /// Save if anything changed (closing the project).
    pub(super) fn review_save_quietly(&mut self) {
        if self.review_ui.dirty {
            self.review_ui.dirty = false;
            let _ = self.review.save(&self.review_path());
        }
    }

    /// The cursor's offset in `f` (the current file's review).
    fn cursor_off(&self, f: &FileReview) -> usize {
        f.offset(self.vim.cursor.line, self.vim.cursor.col)
    }

    /// The picked entry, if the cursor has not moved since.
    fn picked(&self) -> Option<&str> {
        self.review_ui
            .picked
            .as_ref()
            .filter(|(_, at)| *at == self.vim.cursor)
            .map(|(id, _)| id.as_str())
    }

    /// The entries the cursor is in (or the one picked in the panel).
    fn focused_ids(&self, f: &FileReview) -> Vec<String> {
        if let Some(p) = self.picked() {
            return vec![p.to_string()];
        }
        let cur = self.cursor_off(f);
        let mut out: Vec<String> = f
            .changes
            .iter()
            .filter(|c| match c.kind {
                Kind::Insert => c.start <= cur && cur <= c.end,
                Kind::Delete => c.start == cur,
            })
            .map(|c| c.id.clone())
            .collect();
        out.extend(
            f.open_threads()
                .filter(|t| t.start <= cur && cur <= t.end)
                .map(|t| t.id.clone()),
        );
        out
    }

    /// The marks to draw in the editor for `rel`.
    pub(super) fn review_marks(&self, rel: &Path, c: &Colors) -> Vec<ReviewMark> {
        let Some(f) = self.review.files.get(&key_of(rel)) else {
            return Vec::new();
        };
        let focused = self.focused_ids(f);
        let pos = |o: usize| {
            let (l, col) = f.pos(o);
            Pos::new(l, col)
        };
        let mut out = Vec::new();
        for t in f.open_threads() {
            out.push(ReviewMark {
                start: pos(t.start),
                end: pos(t.end),
                kind: ReviewKind::Comment,
                color: c.warning,
                focused: focused.contains(&t.id),
                tip: String::new(),
            });
        }
        for ch in &f.changes {
            out.push(ReviewMark {
                start: pos(ch.start),
                end: pos(ch.end),
                kind: match ch.kind {
                    Kind::Insert => ReviewKind::Insert,
                    Kind::Delete => ReviewKind::Delete,
                },
                color: author_color(c, &ch.author),
                focused: focused.contains(&ch.id),
                tip: match ch.kind {
                    Kind::Delete => format!("{}  ·  {}", shorten(&ch.text, 400), ch.author),
                    Kind::Insert => String::new(),
                },
            });
        }
        out
    }

    /// The editor's selection, `[start, end)`.
    fn review_selection(&self, buf: &Buffer) -> Option<(Pos, Pos)> {
        if let Some(s) = self.vim.selection() {
            let (a, b) = if s.linewise {
                (
                    Pos::new(s.start.line, 0),
                    Pos::new(s.end.line, buf.line_len(s.end.line)),
                )
            } else {
                let len = buf.line_len(s.end.line);
                (s.start, Pos::new(s.end.line, (s.end.col + 1).min(len)))
            };
            return (a < b).then_some((a, b));
        }
        self.vim.plain_selection()
    }

    /// Comment on the selected text (Ctrl+Shift+C, the panel's button).
    pub(super) fn review_start_comment(&mut self, sh: &mut Shared) {
        let Some(rel) = self.current.clone() else {
            return;
        };
        let Some(Doc::Text { buf, .. }) = self.docs.get(&rel) else {
            return;
        };
        let Some((a, b)) = self.review_selection(buf) else {
            sh.toasts.info("Select the text to comment on first");
            return;
        };
        let who = self.review_who.clone();
        let f = file_mut(&mut self.review, &rel, buf, who.as_ref());
        let (start, end) = (f.offset(a.line, a.col), f.offset(b.line, b.col));
        self.review_ui.composer = Some(Composer {
            file: key_of(&rel),
            start,
            end,
            text: String::new(),
            focus: true,
        });
        self.review_ui.open = true;
        self.review_ui.tab = Tab::File;
    }

    pub(super) fn review_set_mode(&mut self, sh: &mut Shared, mode: Mode) {
        if self.review.mode == mode {
            return;
        }
        // Whatever was typed before the switch counts as before.
        self.review_sweep(sh);
        self.review.mode = mode;
        self.review_ui.touch();
        self.review_begin_frame(sh);
        self.review_sweep(sh);
        sh.toasts.info(match mode {
            Mode::Editing => "Editing: changes go straight into the files",
            Mode::Reviewing => "Reviewing: your changes are tracked",
            Mode::Viewing => "Viewing: the files are read-only",
        });
    }

    /// `:review [comment|track|editing|reviewing|viewing]`.
    pub(super) fn review_command(&mut self, sh: &mut Shared, arg: &str) {
        match arg.trim().to_ascii_lowercase().as_str() {
            "" | "panel" => self.review_ui.open = !self.review_ui.open,
            "comment" | "c" => self.review_start_comment(sh),
            "track" | "t" => {
                let m = if self.review.mode == Mode::Reviewing {
                    Mode::Editing
                } else {
                    Mode::Reviewing
                };
                self.review_set_mode(sh, m);
            }
            "editing" | "edit" => self.review_set_mode(sh, Mode::Editing),
            "reviewing" | "review" => self.review_set_mode(sh, Mode::Reviewing),
            "viewing" | "view" => self.review_set_mode(sh, Mode::Viewing),
            other => sh.toasts.error(format!(
                "Unknown :review argument \"{other}\" (comment, track, editing, reviewing, viewing)"
            )),
        }
    }

    /// Go to an offset in a file, opening it if needed.
    fn review_jump(&mut self, ctx: &egui::Context, file: &str, off: usize, center: bool) {
        let rel = PathBuf::from(file);
        if self.current.as_ref() != Some(&rel) {
            self.open_file(ctx, &rel, None);
        }
        let who = self.review_who.clone();
        let Some(Doc::Text { buf, .. }) = self.docs.get(&rel) else {
            return;
        };
        seen(&mut self.review, &rel, buf, who.as_ref());
        let Some(f) = self.review.files.get(file) else {
            return;
        };
        let (l, col) = f.pos(off);
        self.vim.click(buf, Pos::new(l, col));
        if center {
            self.view.center_cursor();
        }
        self.view.focus();
    }

    /// Reject changes: put deleted text back, take inserted text out (one
    /// undo step).
    fn review_reject(&mut self, ctx: &egui::Context, file: &str, ids: &[String]) {
        let rel = PathBuf::from(file);
        if !self.docs.contains_key(&rel) {
            self.open_file(ctx, &rel, None);
        }
        let is_current = self.current.as_ref() == Some(&rel);
        let who = self.review_who.clone();
        let Some(Doc::Text { buf, cursor, .. }) = self.docs.get_mut(&rel) else {
            return;
        };
        seen(&mut self.review, &rel, buf, who.as_ref());
        buf.checkpoint(if is_current { self.vim.cursor } else { *cursor });
        for id in ids {
            // One at a time, so each finds the text where it is now.
            let f = file_mut(&mut self.review, &rel, buf, None);
            let Some(op) = f.reject(id) else { continue };
            let pos = |o: usize| {
                let (l, c) = f.pos(o);
                Pos::new(l, c)
            };
            match op {
                TextOp::Delete { start, end } => {
                    let (a, b) = (pos(start), pos(end));
                    buf.delete(a, b);
                }
                TextOp::Insert { at, text } => {
                    let p = pos(at);
                    buf.insert(p, &text);
                }
            }
            seen(&mut self.review, &rel, buf, None);
        }
        if is_current {
            let p = self.vim.cursor;
            self.vim.click(buf, p);
        } else {
            *cursor = buf.clamp(*cursor, false);
        }
        self.review_ui.touch();
        self.last_edit = Some(Instant::now());
    }

    fn review_do(&mut self, ctx: &egui::Context, sh: &mut Shared, acts: Vec<Act>) {
        for act in acts {
            let viewing = self.review.mode == Mode::Viewing;
            match act {
                Act::Jump {
                    file,
                    off,
                    pick,
                    center,
                } => {
                    self.review_jump(ctx, &file, off, center);
                    self.review_ui.picked = pick.map(|id| (id, self.vim.cursor));
                }
                Act::Accept(file, ids) if !viewing => {
                    if let Some(f) = self.review.files.get_mut(&file) {
                        for id in &ids {
                            f.accept(id);
                        }
                        self.review_ui.touch();
                    }
                }
                Act::Reject(file, ids) if !viewing => self.review_reject(ctx, &file, &ids),
                Act::Accept(..) | Act::Reject(..) => {
                    sh.toasts.info("You are viewing: switch to Editing or Reviewing to accept or reject changes");
                }
                Act::Confirm(b) => self.review_ui.confirm = Some(b),
                Act::StartComment => self.review_start_comment(sh),
                Act::Comment {
                    file,
                    start,
                    end,
                    text,
                } => {
                    let me = self.me(sh);
                    let f = self.review.files.entry(file.clone()).or_default();
                    let total = f.text.chars().count();
                    let id = f.add_comment(start.min(total), end.min(total), &me, text.trim());
                    self.review_ui.composer = None;
                    self.review_ui.touch();
                    // The selection is done with.
                    if let Some(Doc::Text { buf, .. }) = self.docs.get(Path::new(&file)) {
                        let p = self.vim.cursor;
                        self.vim.click(buf, p);
                    }
                    self.review_ui.picked = Some((id, self.vim.cursor));
                    self.view.focus();
                }
                Act::CancelComment => {
                    self.review_ui.composer = None;
                    self.view.focus();
                }
                Act::Reply { file, thread, text } => {
                    let me = self.me(sh);
                    if let Some(f) = self.review.files.get_mut(&file)
                        && f.reply(&thread, &me, text.trim())
                    {
                        self.review_ui.replies.remove(&thread);
                        self.review_ui.touch();
                    }
                }
                Act::Resolve(file, thread) => {
                    let me = self.me(sh);
                    if let Some(f) = self.review.files.get_mut(&file) {
                        f.set_resolved(&thread, Some(&me));
                        self.review_ui.touch();
                    }
                }
                Act::Reopen(file, thread) => {
                    if let Some(f) = self.review.files.get_mut(&file) {
                        f.set_resolved(&thread, None);
                        self.review_ui.touch();
                    }
                }
                Act::DeleteThread(file, thread) => {
                    if let Some(f) = self.review.files.get_mut(&file) {
                        f.delete_thread(&thread);
                        self.review_ui.touch();
                    }
                }
                Act::EditMessage {
                    file,
                    thread,
                    msg,
                    text,
                } => {
                    if let Some(f) = self.review.files.get_mut(&file) {
                        f.edit_message(&thread, &msg, text.trim());
                        self.review_ui.touch();
                    }
                    self.review_ui.editing = None;
                }
                Act::DeleteMessage(file, thread, msg) => {
                    if let Some(f) = self.review.files.get_mut(&file) {
                        f.delete_message(&thread, &msg);
                        self.review_ui.touch();
                    }
                }
                Act::Mode(m) => self.review_set_mode(sh, m),
            }
        }
    }

    /// The review panel, in `rect` beside the editor.
    pub(super) fn review_panel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        sh: &mut Shared,
        c: &Colors,
    ) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, c.panel);
        ui.painter().line_segment(
            [rect.left_top(), rect.left_bottom()],
            Stroke::new(1.0, c.border),
        );
        let me = self.review_name(sh);
        let mut acts = Vec::new();
        let inner = rect.shrink2(egui::vec2(8.0, 6.0));
        let mut head = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        let resolved_n: usize = self
            .review
            .files
            .values()
            .map(|f| f.threads.iter().filter(|t| t.resolved.is_some()).count())
            .sum();
        // A narrow panel (a small window) has a shorter first tab.
        let file_tab = if head.available_width() < 280.0 {
            "File"
        } else {
            "Current file"
        };
        head.horizontal(|ui| {
            for (t, label) in [(Tab::File, file_tab), (Tab::Overview, "Overview")] {
                if ui
                    .selectable_label(self.review_ui.tab == t, label)
                    .clicked()
                {
                    self.review_ui.tab = t;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = ui
                    .selectable_label(
                        self.review_ui.tab == Tab::Resolved,
                        format!("✔ {resolved_n}"),
                    )
                    .on_hover_text("Resolved comments");
                if r.clicked() {
                    self.review_ui.tab = if self.review_ui.tab == Tab::Resolved {
                        Tab::File
                    } else {
                        Tab::Resolved
                    };
                }
            });
        });
        // The mode, as Overleaf's Editing / Reviewing / Viewing switch.
        head.horizontal(|ui| {
            let mode = self.review.mode;
            let (text, color) = match mode {
                Mode::Editing => ("Track changes is off", c.dim),
                Mode::Reviewing => ("Track changes is on", c.success),
                Mode::Viewing => ("Viewing: read-only", c.warning),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(format!("{} ⏷", mode.label()), |ui| {
                    for m in Mode::ALL {
                        let tip = match m {
                            Mode::Reviewing => format!("{} (Ctrl+Shift+A)", m.hint()),
                            _ => m.hint().to_string(),
                        };
                        if ui
                            .selectable_label(mode == m, m.label())
                            .on_hover_text(tip)
                            .clicked()
                        {
                            acts.push(Act::Mode(m));
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("Editing, Reviewing (track changes) or Viewing");
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let l = egui::Label::new(RichText::new(text).small().color(color));
                    ui.add(l.truncate());
                });
            });
        });
        head.add_space(2.0);
        head.separator();
        let body = Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, head.min_rect().bottom() + 2.0),
            rect.max,
        );
        let mut bui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body.shrink2(egui::vec2(7.0, 0.0)))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        bui.set_clip_rect(body.intersect(ui.clip_rect()));
        match self.review_ui.tab {
            Tab::File => self.review_file_column(&mut bui, body, c, &me, &mut acts),
            Tab::Overview => self.review_overview(&mut bui, c, &mut acts),
            Tab::Resolved => self.review_resolved(&mut bui, c, &mut acts),
        }
        self.review_confirm(ctx, c, &mut acts);
        self.review_do(ctx, sh, acts);
    }

    /// The current file's entries beside its text.
    fn review_file_column(
        &mut self,
        ui: &mut egui::Ui,
        body: Rect,
        c: &Colors,
        me: &str,
        acts: &mut Vec<Act>,
    ) {
        let Some(rel) = self.current.clone() else {
            return;
        };
        let key = key_of(&rel);
        let Some(Doc::Text { buf, .. }) = self.docs.get(&rel) else {
            ui.label(
                RichText::new("Open a text file to review it")
                    .small()
                    .color(c.faint),
            );
            return;
        };
        let sel = self.review_selection(buf);
        let f = self.review.files.get(&key);
        let focused = f.map(|f| self.focused_ids(f)).unwrap_or_default();
        let to_pos = |o: usize| {
            f.map(|f| {
                let (l, c) = f.pos(o);
                Pos::new(l, c)
            })
            .unwrap_or_default()
        };
        // (start offset, its position, entry)
        let mut entries: Vec<(usize, Pos, Entry)> = Vec::new();
        if let Some(f) = f {
            for ch in &f.changes {
                entries.push((ch.start, to_pos(ch.start), Entry::Change(shown(f, ch))));
            }
            for t in f.open_threads() {
                entries.push((t.start, to_pos(t.start), Entry::Thread(t.clone())));
            }
        }
        let composing = self
            .review_ui
            .composer
            .as_ref()
            .filter(|k| k.file == key)
            .map(|k| k.start);
        if let Some(start) = composing {
            entries.push((start, to_pos(start), Entry::Composer));
        } else if let Some((a, b)) = sel {
            let (start, end, changes) = match f {
                Some(f) => {
                    let (s, e) = (f.offset(a.line, a.col), f.offset(b.line, b.col));
                    (s, e, f.changes_in(s, e))
                }
                None => (0, 0, Vec::new()),
            };
            entries.push((
                start,
                a,
                Entry::Selection {
                    start,
                    end,
                    changes,
                },
            ));
        }
        entries
            .sort_by_key(|(s, _, e)| (*s, !matches!(e, Entry::Selection { .. } | Entry::Composer)));
        if entries.is_empty() {
            ui.add_space(8.0);
            ui.label(
                RichText::new("No changes or comments in this file.")
                    .small()
                    .color(c.faint),
            );
            ui.label(
                RichText::new("Select text to comment on it (Ctrl+Shift+C).\nIn Reviewing mode, your edits are tracked.")
                    .small()
                    .color(c.faint),
            );
            return;
        }

        // Line the entries up: the focused one beside its text, the others
        // pushed up or down to make room.
        let gap = 6.0;
        let heights: Vec<f32> = entries
            .iter()
            .map(|(_, _, e)| *self.review_ui.heights.get(&e.key()).unwrap_or(&64.0))
            .collect();
        let want: Vec<f32> = entries
            .iter()
            .map(|(_, p, _)| self.view.screen_y(*p).unwrap_or(body.top()) - 2.0)
            .collect();
        let n = entries.len();
        let anchor = entries.iter().position(|(_, _, e)| match e {
            Entry::Composer | Entry::Selection { .. } => true,
            Entry::Change(ch) => focused.contains(&ch.id),
            Entry::Thread(t) => focused.contains(&t.id),
        });
        let mut ys = vec![0.0f32; n];
        match anchor {
            Some(k) => {
                ys[k] = want[k].max(body.top() + 4.0);
                for i in k + 1..n {
                    ys[i] = want[i].max(ys[i - 1] + heights[i - 1] + gap);
                }
                for i in (0..k).rev() {
                    ys[i] = want[i].min(ys[i + 1] - heights[i] - gap);
                }
            }
            None => {
                for i in 0..n {
                    let floor = if i == 0 {
                        f32::MIN
                    } else {
                        ys[i - 1] + heights[i - 1] + gap
                    };
                    ys[i] = want[i].max(floor);
                }
            }
        }
        let x = ui.max_rect().left();
        let w = ui.max_rect().width();
        let viewing = self.review.mode == Mode::Viewing;
        for (i, (start, _, e)) in entries.iter().enumerate() {
            let y = ys[i];
            if y > body.bottom() || y + heights[i] < body.top() - 200.0 {
                continue;
            }
            let ek = e.key();
            let is_focus = anchor == Some(i);
            let at = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, heights[i]));
            // The card's background takes clicks: go to its text.
            let click = ui.interact(at, egui::Id::unique(("review-card", &ek)), Sense::click());
            let mut card = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, 4000.0)))
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            let frame = egui::Frame::new()
                .fill(if is_focus { c.raised } else { c.bg })
                .stroke(Stroke::new(1.0, if is_focus { c.accent } else { c.border }))
                .corner_radius(3)
                .inner_margin(egui::Margin::same(7));
            let shown = frame.show(&mut card, |ui| {
                ui.set_width(w - 16.0);
                match e {
                    Entry::Change(ch) => change_card(ui, c, &key, ch, viewing, acts),
                    Entry::Thread(t) => {
                        thread_card(ui, c, &key, t, me, is_focus, &mut self.review_ui, acts)
                    }
                    Entry::Selection {
                        start,
                        end,
                        changes,
                    } => selection_card(ui, c, &key, *start, *end, changes, viewing, acts),
                    Entry::Composer => composer_card(ui, c, &mut self.review_ui, acts),
                }
            });
            self.review_ui
                .heights
                .insert(ek.clone(), shown.response.rect.height());
            if click.clicked() {
                let pick = match e {
                    Entry::Change(ch) => Some(ch.id.clone()),
                    Entry::Thread(t) => Some(t.id.clone()),
                    _ => None,
                };
                acts.push(Act::Jump {
                    file: key.clone(),
                    off: *start,
                    pick,
                    center: false,
                });
            }
        }
        // Keep lining up while the editor scrolls or the cards settle.
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }

    /// Every file's changes and open comments, in a list.
    fn review_overview(&mut self, ui: &mut egui::Ui, c: &Colors, acts: &mut Vec<Act>) {
        let files: Vec<(String, FileReview)> = self
            .review
            .files
            .iter()
            .filter(|(k, f)| {
                (!f.changes.is_empty() || f.open_threads().next().is_some())
                    && self.files.join(k).exists()
            })
            .map(|(k, f)| (k.clone(), f.clone()))
            .collect();
        if files.is_empty() {
            ui.add_space(8.0);
            ui.label(
                RichText::new("No changes or comments in this project.")
                    .small()
                    .color(c.faint),
            );
            return;
        }
        let viewing = self.review.mode == Mode::Viewing;
        egui::ScrollArea::vertical()
            .id_salt("review-overview")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (key, f) in &files {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("📝 {key}")).strong().color(c.bright));
                        let (n, t) = (f.changes.len(), f.open_threads().count());
                        ui.label(
                            RichText::new(format!(
                                "{n} change{} · {t} comment{}",
                                if n == 1 { "" } else { "s" },
                                if t == 1 { "" } else { "s" }
                            ))
                            .small()
                            .color(c.faint),
                        );
                    });
                    if !f.changes.is_empty() && !viewing {
                        ui.horizontal(|ui| {
                            let ids: Vec<String> = f.changes.iter().map(|c| c.id.clone()).collect();
                            if ui.small_button("✔ Accept all").clicked() {
                                acts.push(Act::Confirm(Bulk {
                                    file: key.clone(),
                                    accept: true,
                                    ids: ids.clone(),
                                }));
                            }
                            if ui.small_button("✖ Reject all").clicked() {
                                acts.push(Act::Confirm(Bulk {
                                    file: key.clone(),
                                    accept: false,
                                    ids,
                                }));
                            }
                        });
                    }
                    let mut items: Vec<(usize, bool, usize)> = f
                        .changes
                        .iter()
                        .enumerate()
                        .map(|(i, ch)| (ch.start, true, i))
                        .chain(
                            f.threads
                                .iter()
                                .enumerate()
                                .filter(|(_, t)| t.resolved.is_none())
                                .map(|(i, t)| (t.start, false, i)),
                        )
                        .collect();
                    items.sort();
                    for (start, is_change, i) in items {
                        let (line, _) = f.pos(start);
                        let r = egui::Frame::new()
                            .fill(c.bg)
                            .stroke(Stroke::new(1.0, c.border))
                            .corner_radius(3)
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(format!("Line {}", line + 1))
                                        .small()
                                        .color(c.faint),
                                );
                                if is_change {
                                    change_card(
                                        ui,
                                        c,
                                        key,
                                        &shown(f, &f.changes[i]),
                                        viewing,
                                        acts,
                                    );
                                } else {
                                    let t = &f.threads[i];
                                    quote(ui, c, &f.slice(t.start, t.end));
                                    for m in &t.messages {
                                        message_line(ui, c, &m.author, m.time, &m.text);
                                    }
                                }
                            });
                        let id = if is_change {
                            f.changes[i].id.clone()
                        } else {
                            f.threads[i].id.clone()
                        };
                        if r.response.interact(Sense::click()).clicked() {
                            acts.push(Act::Jump {
                                file: key.clone(),
                                off: start,
                                pick: Some(id),
                                center: true,
                            });
                        }
                        ui.add_space(4.0);
                    }
                    ui.separator();
                }
            });
    }

    /// Resolved comments: reopen or delete.
    fn review_resolved(&mut self, ui: &mut egui::Ui, c: &Colors, acts: &mut Vec<Act>) {
        let mut list: Vec<(String, String, Thread)> = Vec::new();
        for (key, f) in &self.review.files {
            if !self.files.join(key).exists() {
                continue;
            }
            for t in f.threads.iter().filter(|t| t.resolved.is_some()) {
                list.push((key.clone(), f.slice(t.start, t.end), t.clone()));
            }
        }
        ui.label(RichText::new("Resolved comments").strong().color(c.bright));
        if list.is_empty() {
            ui.label(
                RichText::new("No resolved comments.")
                    .small()
                    .color(c.faint),
            );
            return;
        }
        list.sort_by_key(|(_, _, t)| std::cmp::Reverse(t.resolved.as_ref().map(|r| r.time)));
        egui::ScrollArea::vertical()
            .id_salt("review-resolved")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (key, text, t) in &list {
                    egui::Frame::new()
                        .fill(c.bg)
                        .stroke(Stroke::new(1.0, c.border))
                        .corner_radius(3)
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(format!("📝 {key}")).small().color(c.dim));
                            quote(ui, c, text);
                            for m in &t.messages {
                                message_line(ui, c, &m.author, m.time, &m.text);
                            }
                            if let Some(r) = &t.resolved {
                                ui.label(
                                    RichText::new(format!(
                                        "Resolved by {} · {}",
                                        r.by,
                                        util::ago(r.time)
                                    ))
                                    .small()
                                    .color(c.success),
                                );
                            }
                            ui.horizontal(|ui| {
                                if ui.small_button("Re-open").clicked() {
                                    acts.push(Act::Reopen(key.clone(), t.id.clone()));
                                }
                                if ui
                                    .small_button("🗑")
                                    .on_hover_text("Delete this comment")
                                    .clicked()
                                {
                                    acts.push(Act::DeleteThread(key.clone(), t.id.clone()));
                                }
                            });
                        });
                    ui.add_space(4.0);
                }
            });
    }

    /// Asks before accepting or rejecting several changes.
    fn review_confirm(&mut self, ctx: &egui::Context, c: &Colors, acts: &mut Vec<Act>) {
        let Some(b) = &self.review_ui.confirm else {
            return;
        };
        let (n, accept) = (b.ids.len(), b.accept);
        let mut close = false;
        let mut go = false;
        egui::Modal::new(egui::Id::unique("review-bulk")).show(ctx, |ui| {
            ui.set_width(360.0);
            let verb = if accept { "Accept" } else { "Reject" };
            ui.heading(format!("{verb} {n} change{}?", if n == 1 { "" } else { "s" }));
            ui.label(if accept {
                "The changes stay in the text and are no longer tracked."
            } else {
                "Inserted text is removed and deleted text is put back. You can undo it in the editor."
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let b = egui::Button::new(RichText::new(verb).color(c.on_accent)).fill(if accept {
                    c.accent
                } else {
                    c.error
                });
                if ui.add(b).clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
        });
        if go && let Some(b) = self.review_ui.confirm.take() {
            acts.push(if b.accept {
                Act::Accept(b.file, b.ids)
            } else {
                Act::Reject(b.file, b.ids)
            });
        } else if close {
            self.review_ui.confirm = None;
        }
    }
}

fn dot(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, color);
}

fn quote(ui: &mut egui::Ui, c: &Colors, text: &str) {
    if text.is_empty() {
        return;
    }
    ui.add(
        egui::Label::new(
            RichText::new(format!("“{}”", shorten(text, 140)))
                .small()
                .italics()
                .color(c.faint),
        )
        .wrap(),
    );
}

/// A card's top line: buttons on the right first, then `left` in what is
/// left of the width (its labels cut short rather than pushing them out).
fn header(ui: &mut egui::Ui, right: impl FnOnce(&mut egui::Ui), left: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            right(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), left);
        });
    });
}

/// An author's name and when, cut short to fit.
fn who_when(ui: &mut egui::Ui, c: &Colors, author: &str, when: String) {
    let color = author_color(c, author);
    ui.add(egui::Label::new(RichText::new(author).strong().color(color)).truncate());
    ui.add(egui::Label::new(RichText::new(when).small().color(c.faint)).truncate());
}

fn message_line(ui: &mut egui::Ui, c: &Colors, author: &str, time: i64, text: &str) {
    header(ui, |_| {}, |ui| who_when(ui, c, author, util::ago(time)));
    ui.add(egui::Label::new(RichText::new(text).color(c.fg)).wrap());
}

fn change_card(
    ui: &mut egui::Ui,
    c: &Colors,
    file: &str,
    ch: &Change,
    viewing: bool,
    acts: &mut Vec<Act>,
) {
    let color = author_color(c, &ch.author);
    header(
        ui,
        |ui| {
            let off = if viewing {
                "You are viewing: switch to Editing or Reviewing"
            } else {
                ""
            };
            let reject = ui
                .add_enabled(
                    !viewing,
                    egui::Button::new(RichText::new("✖").color(c.error)).small(),
                )
                .on_hover_text("Reject")
                .on_disabled_hover_text(off);
            if reject.clicked() {
                acts.push(Act::Reject(file.to_string(), vec![ch.id.clone()]));
            }
            let accept = ui
                .add_enabled(
                    !viewing,
                    egui::Button::new(RichText::new("✔").color(c.success)).small(),
                )
                .on_hover_text("Accept")
                .on_disabled_hover_text(off);
            if accept.clicked() {
                acts.push(Act::Accept(file.to_string(), vec![ch.id.clone()]));
            }
        },
        |ui| {
            dot(ui, color);
            who_when(ui, c, &ch.author, util::ago(ch.time));
        },
    );
    let (verb, text) = match ch.kind {
        Kind::Insert => ("Added", RichText::new(shorten(&ch.text, 160))),
        Kind::Delete => (
            "Deleted",
            RichText::new(shorten(&ch.text, 160)).strikethrough(),
        ),
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(verb).small().color(c.dim));
        ui.add(egui::Label::new(text.monospace().color(color)).wrap());
    });
}

#[allow(clippy::too_many_arguments)]
fn thread_card(
    ui: &mut egui::Ui,
    c: &Colors,
    file: &str,
    t: &Thread,
    me: &str,
    focused: bool,
    st: &mut ReviewUi,
    acts: &mut Vec<Act>,
) {
    for (i, m) in t.messages.iter().enumerate() {
        let mut when = util::ago(m.time);
        if m.edited {
            when.push_str(" (edited)");
        }
        header(
            ui,
            |ui| {
                if m.author == me {
                    ui.menu_button("⋯", |ui| {
                        if ui.button("Edit").clicked() {
                            st.editing = Some((t.id.clone(), m.id.clone(), m.text.clone()));
                            ui.close();
                        }
                        let what = if i == 0 {
                            "Delete comment"
                        } else {
                            "Delete reply"
                        };
                        if ui.button(what).clicked() {
                            acts.push(Act::DeleteMessage(
                                file.to_string(),
                                t.id.clone(),
                                m.id.clone(),
                            ));
                            ui.close();
                        }
                    });
                }
                if i == 0
                    && ui
                        .small_button(RichText::new("✔").color(c.success))
                        .on_hover_text("Resolve")
                        .clicked()
                {
                    acts.push(Act::Resolve(file.to_string(), t.id.clone()));
                }
            },
            |ui| who_when(ui, c, &m.author, when),
        );
        let editing_this = st
            .editing
            .as_ref()
            .is_some_and(|(th, msg, _)| *th == t.id && *msg == m.id);
        if editing_this {
            let mut save = false;
            let mut cancel = false;
            if let Some((_, _, text)) = &mut st.editing {
                let id = egui::Id::unique(("review-edit", &m.id));
                let enter = ui.memory(|mem| mem.has_focus(id))
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                let r = ui.add(
                    egui::TextEdit::multiline(text)
                        .id(id)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                if !r.has_focus() && !r.lost_focus() && ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                save = enter;
                ui.horizontal(|ui| {
                    if ui.small_button("Save").clicked() {
                        save = true;
                    }
                    if ui.small_button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            }
            if save
                && let Some((th, msg, text)) = st.editing.clone()
                && !text.trim().is_empty()
            {
                acts.push(Act::EditMessage {
                    file: file.to_string(),
                    thread: th,
                    msg,
                    text,
                });
            }
            if cancel {
                st.editing = None;
            }
        } else {
            ui.add(egui::Label::new(RichText::new(&m.text).color(c.fg)).wrap());
        }
        ui.add_space(2.0);
    }
    let draft = st.replies.entry(t.id.clone()).or_default();
    if focused || !draft.is_empty() {
        let id = egui::Id::unique(("review-reply", &t.id));
        let enter = ui.memory(|mem| mem.has_focus(id))
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        ui.add(
            egui::TextEdit::multiline(draft)
                .id(id)
                .hint_text("Reply…  (Enter sends)")
                .desired_rows(1)
                .desired_width(f32::INFINITY),
        );
        if enter && !draft.trim().is_empty() {
            acts.push(Act::Reply {
                file: file.to_string(),
                thread: t.id.clone(),
                text: draft.clone(),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn selection_card(
    ui: &mut egui::Ui,
    c: &Colors,
    file: &str,
    _start: usize,
    _end: usize,
    changes: &[String],
    viewing: bool,
    acts: &mut Vec<Act>,
) {
    if ui
        .button("💬 Add comment")
        .on_hover_text("Comment on the selected text (Ctrl+Shift+C)")
        .clicked()
    {
        acts.push(Act::StartComment);
    }
    if !changes.is_empty() && !viewing {
        let n = changes.len();
        ui.horizontal(|ui| {
            if ui
                .small_button(RichText::new(format!("✔ Accept ({n})")).color(c.success))
                .on_hover_text("Accept the changes in the selection")
                .clicked()
            {
                acts.push(Act::Confirm(Bulk {
                    file: file.to_string(),
                    accept: true,
                    ids: changes.to_vec(),
                }));
            }
            if ui
                .small_button(RichText::new(format!("✖ Reject ({n})")).color(c.error))
                .on_hover_text("Reject the changes in the selection")
                .clicked()
            {
                acts.push(Act::Confirm(Bulk {
                    file: file.to_string(),
                    accept: false,
                    ids: changes.to_vec(),
                }));
            }
        });
    }
}

fn composer_card(ui: &mut egui::Ui, c: &Colors, st: &mut ReviewUi, acts: &mut Vec<Act>) {
    let Some(k) = &mut st.composer else { return };
    let id = egui::Id::unique("review-compose");
    let enter = ui.memory(|mem| mem.has_focus(id))
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let esc = ui.memory(|mem| mem.has_focus(id))
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let r = ui.add(
        egui::TextEdit::multiline(&mut k.text)
            .id(id)
            .hint_text("Add your comment here")
            .desired_rows(2)
            .desired_width(f32::INFINITY),
    );
    if k.focus {
        r.request_focus();
        k.focus = false;
    }
    ui.label(
        RichText::new("Enter adds it · Shift+Enter: new line")
            .small()
            .color(c.faint),
    );
    let mut go = enter;
    let mut cancel = esc;
    ui.horizontal(|ui| {
        if ui.button("Cancel").clicked() {
            cancel = true;
        }
        let b = egui::Button::new(RichText::new("Comment").color(c.on_accent)).fill(c.accent);
        if ui.add_enabled(!k.text.trim().is_empty(), b).clicked() {
            go = true;
        }
    });
    if cancel {
        acts.push(Act::CancelComment);
    } else if go && !k.text.trim().is_empty() {
        acts.push(Act::Comment {
            file: k.file.clone(),
            start: k.start,
            end: k.end,
            text: k.text.clone(),
        });
    }
}
