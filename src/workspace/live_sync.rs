//! Keeping the project window and a live session's shared document in step.
//!
//! Each frame, before the window is drawn:
//! 1. what changed here goes into the document: open buffers whose version
//!    moved, and (every second) files changed on disk, new or deleted;
//! 2. others' updates are applied, then written into open buffers (the
//!    cursor, marks and selection move with the text around them) or to
//!    the files on disk;
//! 3. our cursor goes out.
//!
//! After the window was drawn, what was typed goes out at once.
//!
//! The first time (joining, or starting a session) the document wins: open
//! buffers and files take its text, and files it does not have are added
//! to it.
//!
//! The review (tracked changes and comments) goes along: each entry is a
//! key of its own in the document, its position kept as anchors in the
//! file's text, so it stays put whatever others type meanwhile. Ours go
//! out after our text does; others' are taken after their text is in.
//!
//! So does the chat: a key per message (see [`crate::chat`]).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;

use super::{Doc, Workspace, safe_rel};
use crate::app::Shared;
use crate::collab::Cursor;
use crate::editor::buffer::{Buffer, LiveHook, LiveUndo, Pos};
use crate::editor::view::RemoteCaret;
use crate::livedoc::{Anchor, LiveDoc, MAX_BLOB, MAX_TEXT};
use crate::review::Entry;

/// How often files on disk are looked at.
const SCAN_EVERY: Duration = Duration::from_secs(1);
/// At most this many files are shared.
const MAX_FILES: usize = 5000;

#[derive(Default)]
pub(super) struct LiveState {
    attached: bool,
    /// Buffer versions as last given to the document.
    versions: HashMap<PathBuf, u64>,
    /// Buffers whose undo goes through the session.
    hooked: HashSet<PathBuf>,
    /// Files on disk (not open) as last seen: modification time and size.
    seen: HashMap<PathBuf, (Option<SystemTime>, u64)>,
    scanned: Option<Instant>,
    /// An update could not be applied (told once).
    warned: bool,
    /// Review entries as the document has them from us (or we took them
    /// from it), by key.
    review_sent: HashMap<String, String>,
    /// The review's change count when it was last sent.
    review_gen: Option<u64>,
}

/// A review entry's key in the document: the file, a NUL, the entry's id.
fn review_key(file: &str, id: &str) -> String {
    format!("{file}\u{0}{id}")
}

/// The offset in units of the `chars`th character of `text`.
fn units_at(text: &str, chars: usize) -> u32 {
    text.chars().take(chars).map(|c| c.len_utf16() as u32).sum()
}

/// The character at an offset in units of `text`.
fn chars_at(text: &str, units: u32) -> usize {
    let mut u = 0;
    for (i, c) in text.chars().enumerate() {
        if u >= units {
            return i;
        }
        u += c.len_utf16() as u32;
    }
    text.chars().count()
}

/// A review entry as the document keeps it: its two anchors and the entry
/// (without its position).
fn encode_entry(d: &LiveDoc, file: &str, text: &str, e: &Entry) -> Option<String> {
    use data_encoding::BASE64;
    let (s, t) = e.range();
    // A range keeps text typed at its edges outside; a deletion keeps to
    // the text before it.
    let a = d.anchor_to(file, units_at(text, s), e.is_point())?;
    let b = d.anchor_to(file, units_at(text, t), true)?;
    Some(format!(
        "{} {} {}",
        BASE64.encode(&LiveDoc::encode_anchor(&a)),
        BASE64.encode(&LiveDoc::encode_anchor(&b)),
        e.wire()
    ))
}

fn decode_entry(d: &LiveDoc, file: &str, text: &str, v: &str) -> Option<Entry> {
    use data_encoding::BASE64;
    let mut parts = v.splitn(3, ' ');
    let (a, b, wire) = (parts.next()?, parts.next()?, parts.next()?);
    let anchor = |s: &str| {
        let bytes = BASE64.decode(s.as_bytes()).ok()?;
        let a = LiveDoc::decode_anchor(&bytes)?;
        d.resolve_in(file, &a).map(|u| chars_at(text, u))
    };
    let mut e = Entry::from_wire(wire)?;
    let s = anchor(a)?;
    let t = if e.is_point() { s } else { anchor(b)?.max(s) };
    e.set_range(s, t);
    Some(e)
}

/// Undo in a live session: steps and undo go through the shared document.
struct Hook {
    doc: Weak<RefCell<LiveDoc>>,
    key: String,
}

impl LiveHook for Hook {
    fn checkpoint(&mut self, text: &str) {
        if let Some(d) = self.doc.upgrade()
            && let Ok(mut d) = d.try_borrow_mut()
        {
            d.checkpoint(&self.key, text);
        }
    }

    fn undo(&mut self, text: &str, redo: bool) -> LiveUndo {
        let Some(d) = self.doc.upgrade() else {
            return LiveUndo::NotLive;
        };
        let Ok(mut d) = d.try_borrow_mut() else {
            return LiveUndo::Nothing;
        };
        match d.undo(&self.key, text, redo) {
            Some(t) => LiveUndo::Text(t),
            None => LiveUndo::Nothing,
        }
    }
}

/// A file's path as the document names it.
fn key_of(rel: &Path) -> Option<String> {
    let s = rel.to_str()?;
    (!s.is_empty()).then(|| s.to_string())
}

/// A path from the document, if it is safe: inside the project, not in
/// `.git`.
fn rel_of(key: &str) -> Option<PathBuf> {
    if key.len() > 1024 {
        return None;
    }
    let p = safe_rel(key)?;
    (!p.components().any(|c| c.as_os_str() == ".git")).then_some(p)
}

/// A file's text as the editor holds it: without the final line break,
/// and whether there was one.
fn split_text(s: &str) -> (String, bool) {
    let s = s.replace("\r\n", "\n");
    match s.strip_suffix('\n') {
        Some(body) => (body.to_string(), true),
        None => (s, false),
    }
}

fn join_text(body: &str, eol: bool) -> String {
    if eol {
        format!("{body}\n")
    } else {
        body.to_string()
    }
}

/// Every file under `root` (not `.git`, not following links).
fn walk(root: &Path) -> Vec<(PathBuf, std::fs::Metadata)> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name();
            if name == ".git" {
                continue;
            }
            // Not following links: a link is neither a file nor a folder.
            let Ok(meta) = e.metadata() else { continue };
            let r = rel.join(&name);
            if meta.is_dir() {
                stack.push(r);
            } else if meta.is_file() {
                out.push((r, meta));
                if out.len() >= MAX_FILES {
                    return out;
                }
            }
        }
    }
    out
}

/// Write a file from the session, creating folders, never through a link
/// or over a folder.
fn write_in(root: &Path, rel: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut p = root.to_path_buf();
    if let Some(parent) = rel.parent() {
        for c in parent.components() {
            p.push(c);
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
                Ok(_) => return Err(format!("{} is in the way", p.display())),
                Err(_) => std::fs::create_dir(&p).map_err(|e| e.to_string())?,
            }
        }
    }
    let path = root.join(rel);
    if let Ok(m) = std::fs::symlink_metadata(&path)
        && !m.is_file()
    {
        return Err(format!("{} is not a file", rel.display()));
    }
    std::fs::write(&path, bytes).map_err(|e| e.to_string())
}

/// Delete a file the session deleted (only a plain file).
fn delete_in(root: &Path, rel: &Path) {
    let path = root.join(rel);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        let _ = std::fs::remove_file(&path);
    }
}

fn stamp(m: &std::fs::Metadata) -> (Option<SystemTime>, u64) {
    (m.modified().ok(), m.len())
}

impl Workspace {
    /// Host: the project as it is now (open buffers as they are), for a
    /// new session.
    pub(super) fn live_doc_now(&mut self) -> LiveDoc {
        let mut doc = LiveDoc::new();
        for (rel, meta) in walk(&self.files) {
            let Some(key) = key_of(&rel) else { continue };
            if let Some(Doc::Text { buf, eol, .. }) = self.docs.get(&rel) {
                let body = buf.to_string();
                if body.len() <= MAX_TEXT {
                    doc.set_text(&key, &body, *eol);
                }
                continue;
            }
            // Other files reach guests with the project's history; only
            // text is in the document from the start.
            if meta.len() as usize > MAX_TEXT {
                continue;
            }
            if let Ok(bytes) = std::fs::read(self.files.join(&rel))
                && crate::util::looks_textual(&bytes)
            {
                let (body, eol) = split_text(&String::from_utf8_lossy(&bytes));
                doc.set_text(&key, &body, eol);
            }
        }
        doc
    }

    /// Whether this window is in step with a live session.
    pub(super) fn live_attached(&self) -> bool {
        self.live.attached
    }

    /// Before the window is drawn: see the module's documentation.
    pub(super) fn live_sync(&mut self, ctx: &egui::Context, sh: &mut Shared) {
        let doc = match &sh.live.doc {
            Some(d) if sh.live.is_for(&self.project.id) => d.clone(),
            _ => {
                if self.live.attached {
                    self.live_detach();
                }
                return;
            }
        };
        if !self.live.attached {
            self.live_attach(ctx, &doc);
        }
        self.live_push_buffers(&doc);
        let due = self.live.scanned.is_none_or(|t| t.elapsed() >= SCAN_EVERY);
        if due {
            self.live_scan_disk(&doc);
            self.live.scanned = Some(Instant::now());
        }
        ctx.request_repaint_after(SCAN_EVERY);

        if sh.live.has_incoming() {
            // Where everything is, anchored to the text around it.
            let current = self.live_anchor_current(&doc);
            let others = self.live_anchor_others(&doc);
            if let Err(e) = sh.live.apply_incoming() {
                eprintln!("live session: {e}");
                if !self.live.warned {
                    self.live.warned = true;
                    sh.toasts.error(format!(
                        "A change from the session could not be applied ({e}). Your copy may differ from the others'."
                    ));
                }
            }
            let touched = doc.borrow().take_touched();
            if !touched.texts.is_empty() || !touched.blobs.is_empty() {
                self.live_take_remote(ctx, &doc, &touched, current, others);
            }
            // After the text they belong to.
            if !touched.review.is_empty() {
                self.live_review_take(&doc, &touched.review);
            }
            if !touched.chat.is_empty() {
                self.chat_take(&doc, &touched.chat, sh);
            }
        }

        let c = self.live_cursor(&doc.borrow());
        if sh.live.send_cursor(c) {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        sh.live.flush();
    }

    /// After the window was drawn: send what was typed.
    pub fn live_after(&mut self, sh: &mut Shared) {
        if !self.live.attached {
            return;
        }
        if let Some(doc) = sh.live.doc.clone() {
            self.live_push_buffers(&doc);
            self.live_review_publish(&doc);
            sh.live.flush();
        }
    }

    /// Send the review's entries that changed (after the text they are in).
    fn live_review_publish(&mut self, doc: &Rc<RefCell<LiveDoc>>) {
        if self.live.review_gen == Some(self.review_ui.generation) {
            return;
        }
        self.live.review_gen = Some(self.review_ui.generation);
        let mut d = doc.borrow_mut();
        let mut want: HashMap<String, String> = HashMap::new();
        let mut moved = false;
        for (file, f) in self.review.files.iter_mut() {
            let Some((text, _)) = d.text(file) else {
                continue;
            };
            // A file that is not open: its ranges catch up with the text.
            moved |= f.catch_up(&text);
            for e in f.entries() {
                if let Some(v) = encode_entry(&d, file, &text, &e) {
                    want.insert(review_key(file, e.id()), v);
                }
            }
        }
        for (k, v) in &want {
            if self.live.review_sent.get(k) != Some(v) {
                d.review_set(k, v);
                self.live.review_sent.insert(k.clone(), v.clone());
            }
        }
        let gone: Vec<String> = self
            .live
            .review_sent
            .keys()
            .filter(|k| !want.contains_key(*k))
            .cloned()
            .collect();
        for k in gone {
            d.review_remove(&k);
            self.live.review_sent.remove(&k);
        }
        drop(d);
        if moved {
            self.review_ui.touch();
        }
    }

    /// Take others' review entries (added, changed or removed).
    fn live_review_take(&mut self, doc: &Rc<RefCell<LiveDoc>>, keys: &BTreeSet<String>) {
        let d = doc.borrow();
        let mut changed = false;
        for k in keys {
            let Some((file, id)) = k.split_once('\u{0}') else {
                continue;
            };
            if rel_of(file).is_none() {
                continue;
            }
            let text = d.text(file).map(|(t, _)| t);
            let value = d.review_get(k);
            match (value, text) {
                (Some(v), Some(text)) => {
                    let Some(e) = decode_entry(&d, file, &text, &v).filter(|e| e.id() == id) else {
                        continue;
                    };
                    let f = self.review.files.entry(file.to_string()).or_default();
                    f.catch_up(&text);
                    f.put(e);
                    self.live.review_sent.insert(k.clone(), v);
                    changed = true;
                }
                _ => {
                    if let Some(f) = self.review.files.get_mut(file) {
                        changed |= f.remove(id);
                    }
                    self.live.review_sent.remove(k);
                }
            }
        }
        drop(d);
        if changed {
            self.review_ui.touch();
        }
    }

    /// Joining or starting: the session's review wins for the files it
    /// shares; with none yet, ours goes in.
    fn live_review_attach(&mut self, doc: &Rc<RefCell<LiveDoc>>) {
        let (keys, shared) = {
            let d = doc.borrow();
            let shared: HashSet<String> = d.text_paths().into_iter().collect();
            (d.review_keys(), shared)
        };
        if !keys.is_empty() {
            for (file, f) in self.review.files.iter_mut() {
                if shared.contains(file) {
                    let ids: Vec<String> = f.entries().iter().map(|e| e.id().to_string()).collect();
                    for id in ids {
                        f.remove(&id);
                    }
                }
            }
            let keys: BTreeSet<String> = keys.into_iter().collect();
            self.live_review_take(doc, &keys);
            self.review_ui.touch();
        }
        self.live.review_gen = None;
        self.live_review_publish(doc);
    }

    fn live_attach(&mut self, ctx: &egui::Context, doc: &Rc<RefCell<LiveDoc>>) {
        self.live = super::live_sync::LiveState {
            attached: true,
            ..Default::default()
        };
        let mut wrote = false;
        {
            let d = doc.borrow();
            // The document's text wins.
            for key in d.text_paths() {
                let (Some(rel), Some((body, eol))) = (rel_of(&key), d.text(&key)) else {
                    continue;
                };
                if let Some(Doc::Text { buf, eol: e, .. }) = self.docs.get_mut(&rel) {
                    let who = self.review_who.as_ref();
                    let a = super::review_ui::seen(&mut self.review, &rel, buf, who);
                    buf.set_text(&body);
                    if a | super::review_ui::seen(&mut self.review, &rel, buf, None) {
                        self.review_ui.touch();
                    }
                    *e = eol;
                    continue;
                }
                let want = join_text(&body, eol);
                let have = std::fs::read(self.files.join(&rel)).ok();
                if have.as_deref() != Some(want.as_bytes())
                    && write_in(&self.files, &rel, want.as_bytes()).is_ok()
                {
                    wrote = true;
                }
            }
            for key in d.blob_paths() {
                let (Some(rel), Some(bytes)) = (rel_of(&key), d.blob(&key)) else {
                    continue;
                };
                let have = std::fs::read(self.files.join(&rel)).ok();
                if have.as_deref() != Some(&bytes[..])
                    && write_in(&self.files, &rel, &bytes).is_ok()
                {
                    wrote = true;
                    self.docs.remove(&rel);
                }
            }
        }
        // Cursors stay inside the (possibly changed) buffers.
        if let Some(cur) = self.current.clone()
            && let Some(Doc::Text { buf, .. }) = self.docs.get(&cur)
        {
            let (ps, layout) = self.vim.positions(buf);
            let ps: Vec<Pos> = ps.iter().map(|p| buf.clamp(*p, true)).collect();
            self.vim.set_positions(buf, &ps, layout);
        }
        for d in self.docs.values_mut() {
            if let Doc::Text { buf, cursor, .. } = d {
                *cursor = buf.clamp(*cursor, true);
            }
        }
        // Files the document does not have are added to it (first scan),
        // as are open buffers.
        self.live_push_buffers(doc);
        self.live_scan_disk(doc);
        self.live.scanned = Some(Instant::now());
        self.live_review_attach(doc);
        self.chat_attach(doc);
        if wrote {
            self.rescan();
            self.refresh_index();
        }
        let _ = ctx;
    }

    fn live_detach(&mut self) {
        for d in self.docs.values_mut() {
            if let Doc::Text { buf, .. } = d
                && buf.live.take().is_some()
            {
                // Its snapshots would bring back text over others' edits.
                buf.clear_history();
            }
        }
        self.view.remote.clear();
        self.live = LiveState::default();
    }

    /// Open buffers that changed go into the document.
    fn live_push_buffers(&mut self, doc: &Rc<RefCell<LiveDoc>>) {
        let mut d = doc.borrow_mut();
        let weak = Rc::downgrade(doc);
        for (rel, slot) in self.docs.iter_mut() {
            let Doc::Text { buf, eol, .. } = slot else {
                continue;
            };
            let Some(key) = key_of(rel) else { continue };
            let v = buf.version();
            if self.live.versions.get(rel) == Some(&v) && d.has_text(&key) {
                continue;
            }
            let body = buf.to_string();
            if body.len() > MAX_TEXT {
                continue;
            }
            d.set_text(&key, &body, *eol);
            self.live.versions.insert(rel.clone(), v);
            if !self.live.hooked.contains(rel) {
                buf.live = Some(Box::new(Hook {
                    doc: weak.clone(),
                    key,
                }));
                self.live.hooked.insert(rel.clone());
            }
        }
        // Buffers closed or renamed.
        let docs = &self.docs;
        self.live
            .hooked
            .retain(|r| matches!(docs.get(r), Some(Doc::Text { .. })));
        self.live
            .versions
            .retain(|r, _| matches!(docs.get(r), Some(Doc::Text { .. })));
    }

    /// Files changed on disk (not open) go into the document; files gone
    /// from disk leave it.
    fn live_scan_disk(&mut self, doc: &Rc<RefCell<LiveDoc>>) {
        let mut d = doc.borrow_mut();
        // The first look (joining) shares text files only: everyone has
        // the other files from the project's history. After that, any file
        // that is new or changed is shared.
        let first = self.live.scanned.is_none();
        let mut now: HashMap<PathBuf, (Option<SystemTime>, u64)> = HashMap::new();
        for (rel, meta) in walk(&self.files) {
            let st = stamp(&meta);
            now.insert(rel.clone(), st);
            if matches!(self.docs.get(&rel), Some(Doc::Text { .. })) {
                continue;
            }
            let Some(key) = key_of(&rel) else { continue };
            if !first && self.live.seen.get(&rel) == Some(&st) {
                continue;
            }
            let limit = if first { MAX_TEXT } else { MAX_BLOB };
            if meta.len() as usize > limit {
                continue;
            }
            let Ok(bytes) = std::fs::read(self.files.join(&rel)) else {
                continue;
            };
            if bytes.len() <= MAX_TEXT && crate::util::looks_textual(&bytes) {
                let (body, eol) = split_text(&String::from_utf8_lossy(&bytes));
                d.set_text(&key, &body, eol);
            } else if !first {
                d.set_blob(&key, &bytes);
            }
        }
        // Deleted here (and not open).
        for rel in self.live.seen.keys() {
            if now.contains_key(rel) || matches!(self.docs.get(rel), Some(Doc::Text { .. })) {
                continue;
            }
            if let Some(key) = key_of(rel) {
                d.remove(&key);
            }
        }
        self.live.seen = now;
    }

    /// Anchors for everything Vim keeps in the current buffer.
    fn live_anchor_current(
        &self,
        doc: &Rc<RefCell<LiveDoc>>,
    ) -> Option<(PathBuf, Vec<Option<Anchor>>, crate::editor::vim::PosLayout)> {
        let rel = self.current.clone()?;
        let Some(Doc::Text { buf, .. }) = self.docs.get(&rel) else {
            return None;
        };
        let key = key_of(&rel)?;
        let d = doc.borrow();
        let (ps, layout) = self.vim.positions(buf);
        let anchors = ps
            .iter()
            .map(|p| d.anchor(&key, buf.units_of(*p)))
            .collect();
        Some((rel, anchors, layout))
    }

    /// Anchors for the cursors of the other open buffers.
    fn live_anchor_others(&self, doc: &Rc<RefCell<LiveDoc>>) -> HashMap<PathBuf, Anchor> {
        let d = doc.borrow();
        let mut out = HashMap::new();
        for (rel, slot) in &self.docs {
            if Some(rel) == self.current.as_ref() {
                continue;
            }
            if let Doc::Text { buf, cursor, .. } = slot
                && let Some(key) = key_of(rel)
                && let Some(a) = d.anchor(&key, buf.units_of(*cursor))
            {
                out.insert(rel.clone(), a);
            }
        }
        out
    }

    /// Others' changes into buffers and files.
    fn live_take_remote(
        &mut self,
        ctx: &egui::Context,
        doc: &Rc<RefCell<LiveDoc>>,
        touched: &crate::livedoc::Touched,
        current: Option<(PathBuf, Vec<Option<Anchor>>, crate::editor::vim::PosLayout)>,
        others: HashMap<PathBuf, Anchor>,
    ) {
        let d = doc.borrow();
        let mut files_changed = false;
        let mut reopen = None;
        for key in &touched.texts {
            let Some(rel) = rel_of(key) else { continue };
            match d.text(key) {
                Some((body, eol)) => {
                    if let Some(Doc::Text {
                        buf,
                        eol: e,
                        cursor,
                        ..
                    }) = self.docs.get_mut(&rel)
                    {
                        // Others' edits move the review's ranges; ours
                        // from before them are tracked first.
                        let who = self.review_who.as_ref();
                        let a = super::review_ui::seen(&mut self.review, &rel, buf, who);
                        buf.set_text(&body);
                        if a | super::review_ui::seen(&mut self.review, &rel, buf, None) {
                            self.review_ui.touch();
                        }
                        *e = eol;
                        self.live.versions.insert(rel.clone(), buf.version());
                        if let Some(a) = others.get(&rel) {
                            *cursor = match d.resolve_in(key, a) {
                                Some(u) => buf.pos_of_units(u),
                                None => buf.clamp(*cursor, true),
                            };
                        }
                        continue;
                    }
                    if matches!(self.docs.get(&rel), Some(_)) {
                        // An image or other file became text.
                        self.docs.remove(&rel);
                        if self.current.as_ref() == Some(&rel) {
                            reopen = Some(rel.clone());
                        }
                    }
                    let want = join_text(&body, eol);
                    let path = self.files.join(&rel);
                    let have = std::fs::read(&path).ok();
                    if have.as_deref() != Some(want.as_bytes()) {
                        if let Err(e) = write_in(&self.files, &rel, want.as_bytes()) {
                            eprintln!("live session: {}: {e}", rel.display());
                            continue;
                        }
                        files_changed |= have.is_none();
                    }
                    if let Ok(m) = std::fs::metadata(&path) {
                        self.live.seen.insert(rel, stamp(&m));
                    }
                }
                None if d.blob(key).is_none() => {
                    // Deleted by someone.
                    delete_in(&self.files, &rel);
                    self.live.seen.remove(&rel);
                    if self.docs.remove(&rel).is_some() && self.current.as_ref() == Some(&rel) {
                        self.current = None;
                    }
                    files_changed = true;
                }
                None => {}
            }
        }
        for key in &touched.blobs {
            let Some(rel) = rel_of(key) else { continue };
            match d.blob(key) {
                Some(bytes) => {
                    let path = self.files.join(&rel);
                    let have = std::fs::read(&path).ok();
                    if have.as_deref() != Some(&bytes[..]) {
                        if let Err(e) = write_in(&self.files, &rel, &bytes) {
                            eprintln!("live session: {}: {e}", rel.display());
                            continue;
                        }
                        files_changed |= have.is_none();
                        // An open image shows the new one.
                        if self.docs.remove(&rel).is_some() && self.current.as_ref() == Some(&rel) {
                            reopen = Some(rel.clone());
                        }
                    }
                    if let Ok(m) = std::fs::metadata(&path) {
                        self.live.seen.insert(rel, stamp(&m));
                    }
                }
                None if !d.has_text(key) => {
                    delete_in(&self.files, &rel);
                    self.live.seen.remove(&rel);
                    if self.docs.remove(&rel).is_some() && self.current.as_ref() == Some(&rel) {
                        self.current = None;
                    }
                    files_changed = true;
                }
                None => {}
            }
        }
        // Vim's positions, moved with the text.
        if let Some((rel, anchors, layout)) = current
            && touched.texts.contains(&key_of(&rel).unwrap_or_default())
            && let Some(Doc::Text { buf, .. }) = self.docs.get(&rel)
        {
            let key = key_of(&rel).unwrap_or_default();
            let (old, _) = self.vim.positions(buf);
            let ps: Vec<Pos> = anchors
                .iter()
                .zip(old)
                .map(|(a, fallback)| {
                    a.as_ref()
                        .and_then(|a| d.resolve_in(&key, a))
                        .map(|u| buf.pos_of_units(u))
                        .unwrap_or_else(|| buf.clamp(fallback, true))
                })
                .collect();
            self.vim.set_positions(buf, &ps, layout);
        }
        drop(d);
        if files_changed {
            self.rescan();
        }
        self.refresh_index();
        if let Some(rel) = reopen {
            self.open_file(ctx, &rel, None);
        }
    }

    /// Where our cursor is, for the others.
    fn live_cursor(&self, d: &LiveDoc) -> Cursor {
        let none = Cursor::default();
        let Some(rel) = &self.current else {
            return none;
        };
        let Some(Doc::Text { buf, .. }) = self.docs.get(rel) else {
            return none;
        };
        let Some(key) = key_of(rel) else { return none };
        let enc = |p: Pos| {
            d.anchor(&key, buf.units_of(p))
                .map(|a| LiveDoc::encode_anchor(&a))
        };
        let Some(head) = enc(self.vim.cursor) else {
            return none;
        };
        let sel = live_selection(&self.vim, buf).and_then(|(a, b)| Some((enc(a)?, enc(b)?)));
        Cursor {
            from: String::new(),
            path: Some(key),
            head,
            sel,
        }
    }

    /// Others' cursors in the current buffer, for the editor to draw.
    pub(super) fn live_carets(&self, sh: &Shared) -> Vec<RemoteCaret> {
        let (Some(doc), Some(rel)) = (&sh.live.doc, &self.current) else {
            return Vec::new();
        };
        if !self.live.attached {
            return Vec::new();
        }
        let Some(Doc::Text { buf, .. }) = self.docs.get(rel) else {
            return Vec::new();
        };
        let Some(key) = key_of(rel) else {
            return Vec::new();
        };
        let d = doc.borrow();
        let at = |bytes: &[u8]| {
            LiveDoc::decode_anchor(bytes)
                .and_then(|a| d.resolve_in(&key, &a))
                .map(|u| buf.pos_of_units(u))
        };
        let mut out = Vec::new();
        for (id, c) in &sh.live.cursors {
            if c.path.as_deref() != Some(key.as_str()) {
                continue;
            }
            let Some(pos) = at(&c.head) else { continue };
            let sel = c
                .sel
                .as_ref()
                .and_then(|(a, b)| Some((at(a)?, at(b)?)))
                .filter(|(a, b)| a < b);
            out.push(RemoteCaret {
                pos,
                sel,
                color: crate::live::peer_color(sh.colors, id),
                name: sh.live.peer(id).map(|p| p.name.clone()).unwrap_or_default(),
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

/// The selection to show others, as a range (end exclusive).
fn live_selection(vim: &crate::editor::vim::Vim, buf: &Buffer) -> Option<(Pos, Pos)> {
    if let Some(s) = vim.selection() {
        if s.block.is_some() {
            return None;
        }
        return Some(if s.linewise {
            (
                Pos::new(s.start.line, 0),
                Pos::new(s.end.line, buf.line_len(s.end.line)),
            )
        } else {
            let end = if s.end.col < buf.line_len(s.end.line) {
                Pos::new(s.end.line, s.end.col + 1)
            } else {
                s.end
            };
            (s.start, end)
        });
    }
    vim.plain_selection()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_from_others_stay_in_the_project() {
        assert_eq!(rel_of("main.tex"), Some(PathBuf::from("main.tex")));
        assert_eq!(rel_of("ch/intro.tex"), Some(PathBuf::from("ch/intro.tex")));
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            ".git/config",
            "a/.git/hooks/x",
        ] {
            assert_eq!(rel_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn writing_never_goes_through_a_link() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("files");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        assert!(write_in(&root, Path::new("link/x.tex"), b"no").is_err());
        assert!(!outside.join("x.tex").exists());
        std::os::unix::fs::symlink(outside.join("t"), root.join("f.tex")).unwrap();
        assert!(write_in(&root, Path::new("f.tex"), b"no").is_err());
        write_in(&root, Path::new("a/b/c.tex"), b"yes").unwrap();
        assert_eq!(std::fs::read(root.join("a/b/c.tex")).unwrap(), b"yes");
        // Walking does not follow links either, and skips .git.
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/HEAD"), "x").unwrap();
        std::fs::write(outside.join("secret"), "x").unwrap();
        let found: Vec<PathBuf> = walk(&root).into_iter().map(|(p, _)| p).collect();
        assert_eq!(found, vec![PathBuf::from("a/b/c.tex")]);
        // Deleting leaves links alone.
        delete_in(&root, Path::new("link"));
        assert!(root.join("link").exists());
    }

    #[test]
    fn line_breaks_at_the_end_survive() {
        assert_eq!(split_text("a\nb\n"), ("a\nb".into(), true));
        assert_eq!(split_text("a\r\nb"), ("a\nb".into(), false));
        assert_eq!(split_text(""), ("".into(), false));
        assert_eq!(join_text("a", true), "a\n");
        assert_eq!(split_text(&join_text("x\n", true)), ("x\n".into(), true));
    }
}
