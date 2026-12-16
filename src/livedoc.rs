//! The project as everyone in a live session shares it: a CRDT document
//! ([yrs], the Rust port of Yjs) that the peers' edits merge into, whatever
//! order they arrive in.
//!
//! The document holds every text file as a shared text (its content as the
//! editor's buffer has it: without the final line break, which is kept
//! apart), and other files (images...) as bytes. Edits made here are found
//! by comparing the text with the document ([`LiveDoc::set_text`]) and go out
//! as small updates ([`LiveDoc::take_outbox`]); updates from others are
//! applied with [`LiveDoc::apply_remote`], and [`LiveDoc::take_touched`]
//! says which files they changed.
//!
//! Undo is per file and only ever undoes this user's own edits: others'
//! changes come in a transaction of their own origin, which the undo
//! managers do not track.
//!
//! Offsets are in UTF-16 units, as yrs counts them ([`units`]).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use yrs::types::{DeepObservable, Event, PathSegment};
use yrs::undo::{Options as UndoOptions, UndoManager};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, Assoc, Doc, GetString, IndexedSequence, Map, MapRef, OffsetKind, Options, Origin, Out,
    ReadTxn, StateVector, StickyIndex, Text, TextPrelim, TextRef, Transact, Update,
};

/// The origin of transactions holding others' changes.
const REMOTE: &str = "remote";
/// Text files larger than this are not shared live.
pub const MAX_TEXT: usize = 4 << 20;
/// Other files larger than this are not shared live.
pub const MAX_BLOB: usize = 16 << 20;

/// The length of `s` in yrs' units (UTF-16).
pub fn units(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

fn char_units(c: char) -> u32 {
    c.len_utf16() as u32
}

/// Which files others changed (paths that were removed included).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Touched {
    pub texts: BTreeSet<String>,
    pub blobs: BTreeSet<String>,
    /// Review entries (see [`LiveDoc::review_set`]).
    pub review: BTreeSet<String>,
    /// Chat messages (see [`LiveDoc::chat_set`]).
    pub chat: BTreeSet<String>,
}

impl Touched {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.texts.is_empty()
            && self.blobs.is_empty()
            && self.review.is_empty()
            && self.chat.is_empty()
    }
}

/// A position that moves with the text around it.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor(StickyIndex);

pub struct LiveDoc {
    doc: Doc,
    /// Path → text (without the final line break).
    files: MapRef,
    /// Path → whether the file ends with a line break.
    eols: MapRef,
    /// Path → bytes, for files that are not text.
    blobs: MapRef,
    /// The review's tracked changes and comments: an entry per key.
    review: MapRef,
    /// The chat: a message per key (its id).
    chat: MapRef,
    outbox: Arc<Mutex<Vec<Vec<u8>>>>,
    touched: Arc<Mutex<Touched>>,
    /// Undo per file, with the text it was made for (a file made anew gets
    /// a new text, and then a new undo manager).
    undo: HashMap<String, (TextRef, UndoManager<()>)>,
}

impl Default for LiveDoc {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveDoc {
    pub fn new() -> Self {
        let doc = Doc::with_options(Options {
            offset_kind: OffsetKind::Utf16,
            ..Options::default()
        });
        let files = doc.get_or_insert_map("files");
        let eols = doc.get_or_insert_map("eols");
        let blobs = doc.get_or_insert_map("blobs");
        let review = doc.get_or_insert_map("review");
        let chat = doc.get_or_insert_map("chat");
        let outbox: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let touched: Arc<Mutex<Touched>> = Arc::default();
        let remote = Origin::from(REMOTE);
        {
            let outbox = outbox.clone();
            let remote = remote.clone();
            let _ = doc.observe_update_v1("omatex-outbox", move |txn, e| {
                if txn.origin() != Some(&remote) {
                    outbox.lock().unwrap().push(e.update.clone());
                }
            });
        }
        let touch = |touched: Arc<Mutex<Touched>>, texts: bool| {
            let remote = remote.clone();
            move |txn: &yrs::TransactionMut, events: &yrs::types::Events| {
                if txn.origin() != Some(&remote) {
                    return;
                }
                let mut t = touched.lock().unwrap();
                let set = if texts { &mut t.texts } else { &mut t.blobs };
                for e in events.iter() {
                    match e {
                        Event::Map(m) => {
                            for k in m.keys(txn).keys() {
                                set.insert(k.to_string());
                            }
                        }
                        other => {
                            let path = match other {
                                Event::Text(t) => t.path(),
                                _ => continue,
                            };
                            if let Some(PathSegment::Key(k)) = path.front() {
                                set.insert(k.to_string());
                            }
                        }
                    }
                }
            }
        };
        files.observe_deep("omatex-files", touch(touched.clone(), true));
        eols.observe_deep("omatex-eols", touch(touched.clone(), true));
        blobs.observe_deep("omatex-blobs", touch(touched.clone(), false));
        // Review entries and chat messages: keys whose values others set.
        let keys = |touched: Arc<Mutex<Touched>>, chat: bool| {
            let remote = remote.clone();
            move |txn: &yrs::TransactionMut, events: &yrs::types::Events| {
                if txn.origin() != Some(&remote) {
                    return;
                }
                let mut t = touched.lock().unwrap();
                let set = if chat { &mut t.chat } else { &mut t.review };
                for e in events.iter() {
                    if let Event::Map(m) = e {
                        for k in m.keys(txn).keys() {
                            set.insert(k.to_string());
                        }
                    }
                }
            }
        };
        review.observe_deep("omatex-review", keys(touched.clone(), false));
        chat.observe_deep("omatex-chat", keys(touched.clone(), true));
        LiveDoc {
            doc,
            files,
            eols,
            blobs,
            review,
            chat,
            outbox,
            touched,
            undo: HashMap::new(),
        }
    }

    /// A document from another peer's full state.
    pub fn from_state(state: &[u8]) -> Result<Self, String> {
        let d = Self::new();
        d.apply_remote(state)?;
        d.take_touched();
        Ok(d)
    }

    /// Everything, for a peer joining.
    pub fn state(&self) -> Vec<u8> {
        self.doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default())
    }

    /// Updates made here since the last call, to send to the others.
    pub fn take_outbox(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut *self.outbox.lock().unwrap())
    }

    /// Apply an update from another peer.
    pub fn apply_remote(&self, update: &[u8]) -> Result<(), String> {
        let u = Update::decode_v1(update).map_err(|e| format!("a bad update: {e}"))?;
        let mut txn = self.doc.transact_mut_with(REMOTE);
        txn.apply_update(u)
            .map_err(|e| format!("an update that does not fit: {e}"))
    }

    /// Files others changed since the last call.
    pub fn take_touched(&self) -> Touched {
        std::mem::take(&mut *self.touched.lock().unwrap())
    }

    // ------------------------------------------------------------ reading

    pub fn text_paths(&self) -> Vec<String> {
        let txn = self.doc.transact();
        let mut v: Vec<String> = self.files.keys(&txn).map(str::to_string).collect();
        v.sort();
        v
    }

    pub fn blob_paths(&self) -> Vec<String> {
        let txn = self.doc.transact();
        let mut v: Vec<String> = self.blobs.keys(&txn).map(str::to_string).collect();
        v.sort();
        v
    }

    fn text_ref<T: ReadTxn>(&self, txn: &T, path: &str) -> Option<TextRef> {
        match self.files.get(txn, path) {
            Some(Out::YText(t)) => Some(t),
            _ => None,
        }
    }

    /// A text file: its content (without the final line break) and
    /// whether it ends with one.
    pub fn text(&self, path: &str) -> Option<(String, bool)> {
        let txn = self.doc.transact();
        let t = self.text_ref(&txn, path)?;
        let eol = matches!(self.eols.get(&txn, path), Some(Out::Any(Any::Bool(true))));
        Some((t.get_string(&txn), eol))
    }

    pub fn has_text(&self, path: &str) -> bool {
        self.files.contains_key(&self.doc.transact(), path)
    }

    pub fn blob(&self, path: &str) -> Option<Vec<u8>> {
        match self.blobs.get(&self.doc.transact(), path) {
            Some(Out::Any(Any::Buffer(b))) => Some(b.to_vec()),
            _ => None,
        }
    }

    // ------------------------------------------------------------ local edits

    /// Bring a text file in line with `body` (made here). Returns whether
    /// anything changed.
    pub fn set_text(&mut self, path: &str, body: &str, eol: bool) -> bool {
        let mut txn = self.doc.transact_mut();
        let mut changed = false;
        match self.text_ref(&txn, path) {
            Some(t) => {
                let old = t.get_string(&txn);
                for e in edits(&old, body) {
                    if e.del > 0 {
                        t.remove_range(&mut txn, e.at, e.del);
                    }
                    if !e.ins.is_empty() {
                        t.insert(&mut txn, e.at, &e.ins);
                    }
                    changed = true;
                }
            }
            None => {
                self.files.insert(&mut txn, path, TextPrelim::new(body));
                changed = true;
            }
        }
        let old_eol = matches!(self.eols.get(&txn, path), Some(Out::Any(Any::Bool(true))));
        if old_eol != eol || !self.eols.contains_key(&txn, path) {
            self.eols.insert(&mut txn, path, eol);
            changed = true;
        }
        if self.blobs.contains_key(&txn, path) {
            self.blobs.remove(&mut txn, path);
            changed = true;
        }
        changed
    }

    /// Bring a file that is not text in line with `bytes`.
    pub fn set_blob(&mut self, path: &str, bytes: &[u8]) -> bool {
        let mut txn = self.doc.transact_mut();
        let same =
            matches!(self.blobs.get(&txn, path), Some(Out::Any(Any::Buffer(b))) if *b == *bytes);
        if same {
            return false;
        }
        self.blobs
            .insert(&mut txn, path, Any::Buffer(Arc::from(bytes)));
        if self.files.contains_key(&txn, path) {
            self.files.remove(&mut txn, path);
            self.eols.remove(&mut txn, path);
        }
        true
    }

    /// A file was deleted here.
    pub fn remove(&mut self, path: &str) -> bool {
        let mut changed = false;
        {
            let mut txn = self.doc.transact_mut();
            for m in [&self.files, &self.eols, &self.blobs] {
                changed |= m.remove(&mut txn, path).is_some();
            }
        }
        // After the transaction: dropping an undo manager needs the
        // document to itself.
        self.undo.remove(path);
        changed
    }

    // ------------------------------------------------------------ undo

    fn undo_manager(&mut self, path: &str) -> Option<&mut UndoManager<()>> {
        let t = self.text_ref(&self.doc.transact(), path)?;
        let fresh = match self.undo.get(path) {
            Some((old, _)) => old != &t,
            None => true,
        };
        if fresh {
            let mut um = UndoManager::with_options(UndoOptions {
                // Steps are separated by [`LiveDoc::checkpoint`], as the
                // editor separates them, not by time.
                capture_timeout_millis: u64::MAX / 4,
                ..UndoOptions::default()
            });
            um.expand_scope(&self.doc, &t);
            self.undo.insert(path.to_string(), (t, um));
        }
        self.undo.get_mut(path).map(|(_, um)| um)
    }

    /// The editor starts a new undo step in `path`, whose text is `body`.
    pub fn checkpoint(&mut self, path: &str, body: &str) {
        let eol = self.text(path).map(|(_, e)| e).unwrap_or(true);
        self.set_text(path, body, eol);
        if let Some(um) = self.undo_manager(path) {
            um.reset();
        }
    }

    /// Undo (or redo) this user's last change to `path`, whose text is
    /// `body`. Returns the text after it, or `None` when there is nothing
    /// to undo.
    pub fn undo(&mut self, path: &str, body: &str, redo: bool) -> Option<String> {
        let eol = self.text(path).map(|(_, e)| e).unwrap_or(true);
        self.set_text(path, body, eol);
        let um = self.undo_manager(path)?;
        let done = if redo {
            um.redo_blocking()
        } else {
            um.undo_blocking()
        };
        if !done {
            return None;
        }
        um.reset();
        self.text(path).map(|(t, _)| t)
    }

    // ------------------------------------------------------------ review

    /// Every review entry's key.
    pub fn review_keys(&self) -> Vec<String> {
        let txn = self.doc.transact();
        let mut v: Vec<String> = self.review.keys(&txn).map(str::to_string).collect();
        v.sort();
        v
    }

    pub fn review_get(&self, key: &str) -> Option<String> {
        match self.review.get(&self.doc.transact(), key) {
            Some(Out::Any(Any::String(s))) => Some(s.to_string()),
            _ => None,
        }
    }

    /// Set a review entry (made here). Returns whether it changed.
    pub fn review_set(&mut self, key: &str, value: &str) -> bool {
        if self.review_get(key).as_deref() == Some(value) {
            return false;
        }
        let mut txn = self.doc.transact_mut();
        self.review.insert(&mut txn, key, Any::from(value));
        true
    }

    pub fn review_remove(&mut self, key: &str) -> bool {
        let mut txn = self.doc.transact_mut();
        self.review.remove(&mut txn, key).is_some()
    }

    // ------------------------------------------------------------ chat

    /// Every chat message's key.
    pub fn chat_keys(&self) -> Vec<String> {
        let txn = self.doc.transact();
        self.chat.keys(&txn).map(str::to_string).collect()
    }

    pub fn chat_get(&self, key: &str) -> Option<String> {
        match self.chat.get(&self.doc.transact(), key) {
            Some(Out::Any(Any::String(s))) => Some(s.to_string()),
            _ => None,
        }
    }

    /// Add a chat message (made here, or one we had that the session did
    /// not). Returns whether it was new.
    pub fn chat_set(&mut self, key: &str, value: &str) -> bool {
        if self.chat.contains_key(&self.doc.transact(), key) {
            return false;
        }
        let mut txn = self.doc.transact_mut();
        self.chat.insert(&mut txn, key, Any::from(value));
        true
    }

    // ------------------------------------------------------------ anchors

    /// An anchor at `offset` (in units) in `path` that keeps to the text
    /// before it (`before`) or after it, when text is typed right there.
    pub fn anchor_to(&self, path: &str, offset: u32, before: bool) -> Option<Anchor> {
        let txn = self.doc.transact();
        let t = self.text_ref(&txn, path)?;
        let len = t.len(&txn);
        let assoc = if before { Assoc::Before } else { Assoc::After };
        t.sticky_index(&txn, offset.min(len), assoc).map(Anchor)
    }

    /// An anchor at `offset` (in units) in `path`.
    pub fn anchor(&self, path: &str, offset: u32) -> Option<Anchor> {
        let txn = self.doc.transact();
        let t = self.text_ref(&txn, path)?;
        let len = t.len(&txn);
        t.sticky_index(&txn, offset.min(len), Assoc::After)
            .map(Anchor)
    }

    /// Where an anchor is now (in units).
    #[cfg(test)]
    pub fn resolve(&self, a: &Anchor) -> Option<u32> {
        a.0.get_offset(&self.doc.transact()).map(|o| o.index)
    }

    pub fn encode_anchor(a: &Anchor) -> Vec<u8> {
        a.0.encode_v1()
    }

    pub fn decode_anchor(bytes: &[u8]) -> Option<Anchor> {
        StickyIndex::decode_v1(bytes).ok().map(Anchor)
    }

    /// Where an anchor is now, if it points into `path`.
    pub fn resolve_in(&self, path: &str, a: &Anchor) -> Option<u32> {
        let txn = self.doc.transact();
        let t = self.text_ref(&txn, path)?;
        let o = a.0.get_offset(&txn)?;
        let branch: &yrs::branch::Branch = t.as_ref();
        (o.branch.id() == branch.id()).then_some(o.index)
    }
}

/// One replacement: at `at`, remove `del` units, then insert `ins`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub at: u32,
    pub del: u32,
    pub ins: String,
}

/// The edits turning `old` into `new`, last first (so each can be applied
/// in turn without moving the others). One edit for typing; for a large
/// change (formatting a file), one per changed group of lines.
pub fn edits(old: &str, new: &str) -> Vec<Edit> {
    if old == new {
        return Vec::new();
    }
    let a: Vec<char> = old.chars().collect();
    let b: Vec<char> = new.chars().collect();
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max_suf = a.len().min(b.len()) - pre;
    let suf = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suf)
        .take_while(|(x, y)| x == y)
        .count();
    let base: u32 = a[..pre].iter().map(|c| char_units(*c)).sum();
    let old_mid: String = a[pre..a.len() - suf].iter().collect();
    let new_mid: String = b[pre..b.len() - suf].iter().collect();
    if old_mid.len() + new_mid.len() < 4096 || !old_mid.contains('\n') {
        return vec![Edit {
            at: base,
            del: units(&old_mid),
            ins: new_mid,
        }];
    }
    let ol: Vec<&str> = old_mid.split_inclusive('\n').collect();
    let nl: Vec<&str> = new_mid.split_inclusive('\n').collect();
    let mut starts = Vec::with_capacity(ol.len() + 1);
    let mut acc = base;
    for l in &ol {
        starts.push(acc);
        acc += units(l);
    }
    starts.push(acc);
    let deadline = Some(Instant::now() + Duration::from_secs(2));
    let mut out = Vec::new();
    for op in similar::capture_diff_slices_deadline(similar::Algorithm::Myers, &ol, &nl, deadline) {
        if op.tag() == similar::DiffTag::Equal {
            continue;
        }
        let (or, nr) = (op.old_range(), op.new_range());
        out.push(Edit {
            at: starts[or.start],
            del: starts[or.end] - starts[or.start],
            ins: nl[nr].concat(),
        });
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two peers, passing updates both ways.
    fn sync(a: &LiveDoc, b: &LiveDoc) {
        for u in a.take_outbox() {
            b.apply_remote(&u).unwrap();
        }
        for u in b.take_outbox() {
            a.apply_remote(&u).unwrap();
        }
    }

    fn pair(files: &[(&str, &str)]) -> (LiveDoc, LiveDoc) {
        let mut a = LiveDoc::new();
        for (p, t) in files {
            a.set_text(p, t, true);
        }
        a.take_outbox();
        let b = LiveDoc::from_state(&a.state()).unwrap();
        (a, b)
    }

    fn apply(old: &str, es: &[Edit]) -> String {
        let mut v: Vec<u16> = old.encode_utf16().collect();
        for e in es {
            let at = e.at as usize;
            v.splice(at..at + e.del as usize, e.ins.encode_utf16());
        }
        String::from_utf16(&v).unwrap()
    }

    #[test]
    fn review_entries_travel_and_anchors_keep_their_side() {
        let (mut a, mut b) = pair(&[("main.tex", "abc def")]);
        assert!(a.review_set("main.tex\0x1", "one"));
        assert!(!a.review_set("main.tex\0x1", "one"));
        sync(&a, &b);
        assert_eq!(
            b.take_touched().review,
            BTreeSet::from(["main.tex\0x1".to_string()])
        );
        assert_eq!(b.review_keys(), ["main.tex\0x1"]);
        assert_eq!(b.review_get("main.tex\0x1").as_deref(), Some("one"));
        // Anchors around "def" (4..7): typing at either edge stays outside.
        let s = a.anchor_to("main.tex", 4, false).unwrap();
        let e = a.anchor_to("main.tex", 7, true).unwrap();
        let p = a.anchor_to("main.tex", 4, true).unwrap();
        let (s, e, p) = (
            LiveDoc::decode_anchor(&LiveDoc::encode_anchor(&s)).unwrap(),
            LiveDoc::decode_anchor(&LiveDoc::encode_anchor(&e)).unwrap(),
            LiveDoc::decode_anchor(&LiveDoc::encode_anchor(&p)).unwrap(),
        );
        // Two edits (one would replace "def" as a whole).
        b.set_text("main.tex", "abc XYdef", true);
        b.set_text("main.tex", "abc XYdefZ", true);
        sync(&b, &a);
        assert_eq!(a.resolve_in("main.tex", &s), Some(6));
        assert_eq!(a.resolve_in("main.tex", &e), Some(9));
        // A point that keeps to the text before it stays left of "XY".
        assert_eq!(a.resolve_in("main.tex", &p), Some(4));
        // Removal travels too.
        assert!(b.review_remove("main.tex\0x1"));
        sync(&b, &a);
        assert!(a.take_touched().review.contains("main.tex\0x1"));
        assert!(a.review_get("main.tex\0x1").is_none());
        assert!(a.review_keys().is_empty());
    }

    #[test]
    fn chat_messages_travel_and_reach_whoever_joins_later() {
        let (mut a, b) = pair(&[("main.tex", "abc")]);
        assert!(a.chat_set("m1", "hello"));
        // A message is never replaced.
        assert!(!a.chat_set("m1", "changed"));
        sync(&a, &b);
        let t = b.take_touched();
        assert_eq!(t.chat, BTreeSet::from(["m1".to_string()]));
        assert!(t.review.is_empty() && t.texts.is_empty());
        assert_eq!(b.chat_get("m1").as_deref(), Some("hello"));
        // Our own messages are not "touched".
        assert!(a.take_touched().chat.is_empty());
        let c = LiveDoc::from_state(&a.state()).unwrap();
        assert_eq!(c.chat_keys(), ["m1"]);
        assert_eq!(c.chat_get("m1").as_deref(), Some("hello"));
    }

    #[test]
    fn edits_rebuild_the_new_text() {
        let big: String = (0..400)
            .map(|i| format!("line {i} of the file\n"))
            .collect();
        let mut changed = big.replace("line 7 ", "LINE 7 ").replace("line 300 ", "");
        changed.push_str("tail 😀 é\n");
        let cases = [
            ("", "abc"),
            ("abc", ""),
            ("hello world", "hello brave world"),
            ("a😀b", "a😀😀b"),
            ("x\ny\nz", "x\nz"),
            (big.as_str(), changed.as_str()),
        ];
        for (old, new) in cases {
            let es = edits(old, new);
            assert_eq!(apply(old, &es), new, "{old:?} → {new:?}");
        }
        // A big change spread over the file stays several small edits.
        assert!(edits(&big, &changed).len() >= 3);
        assert!(edits("same", "same").is_empty());
    }

    #[test]
    fn both_typing_in_one_file_ends_up_the_same_for_both() {
        let (mut a, mut b) = pair(&[("main.tex", "Hello world.\nSecond line.")]);
        a.set_text("main.tex", "Hello brave world.\nSecond line.", true);
        b.set_text("main.tex", "Hello world.\nSecond line, edited.", true);
        sync(&a, &b);
        let want = "Hello brave world.\nSecond line, edited.";
        assert_eq!(a.text("main.tex").unwrap().0, want);
        assert_eq!(b.text("main.tex").unwrap().0, want);
        assert!(a.take_touched().texts.contains("main.tex"));
        assert!(b.take_touched().texts.contains("main.tex"));
    }

    #[test]
    fn files_come_and_go_and_blobs_travel() {
        let (mut a, b) = pair(&[("main.tex", "x")]);
        a.set_text("ch/intro.tex", "Intro", false);
        a.set_blob("fig.png", &[0, 1, 2, 255]);
        sync(&a, &b);
        assert_eq!(b.text("ch/intro.tex"), Some(("Intro".into(), false)));
        assert_eq!(b.blob("fig.png"), Some(vec![0, 1, 2, 255]));
        let t = b.take_touched();
        assert!(t.texts.contains("ch/intro.tex") && t.blobs.contains("fig.png"));
        // Removing a file that has undo steps.
        a.checkpoint("ch/intro.tex", "Intro!");
        a.remove("ch/intro.tex");
        sync(&a, &b);
        assert_eq!(b.text("ch/intro.tex"), None);
        assert!(b.take_touched().texts.contains("ch/intro.tex"));
        assert_eq!(b.text_paths(), vec!["main.tex".to_string()]);
        // Our own changes are not "touched by others".
        assert!(a.take_touched().is_empty());
    }

    #[test]
    fn undo_takes_back_only_my_own_edits() {
        let (mut a, mut b) = pair(&[("main.tex", "one two three")]);
        a.checkpoint("main.tex", "one two three");
        a.set_text("main.tex", "one TWO two three", true);
        sync(&a, &b);
        b.set_text("main.tex", "zero one TWO two three", true);
        sync(&a, &b);
        // Alice undoes: her TWO goes, Bob's zero stays.
        let now = a.text("main.tex").unwrap().0;
        assert_eq!(now, "zero one TWO two three");
        let after = a.undo("main.tex", &now, false).unwrap();
        assert_eq!(after, "zero one two three");
        sync(&a, &b);
        assert_eq!(b.text("main.tex").unwrap().0, "zero one two three");
        // Redo brings it back; nothing more to undo after that undo again.
        let re = a.undo("main.tex", &after, true).unwrap();
        assert_eq!(re, "zero one TWO two three");
        let back = a.undo("main.tex", &re, false).unwrap();
        assert_eq!(back, "zero one two three");
        assert_eq!(a.undo("main.tex", &back, false), None);
        let _ = &mut b;
    }

    #[test]
    fn checkpoints_split_undo_steps() {
        let (mut a, _b) = pair(&[("f.tex", "")]);
        a.checkpoint("f.tex", "");
        a.set_text("f.tex", "a", true);
        a.set_text("f.tex", "ab", true);
        a.checkpoint("f.tex", "abc");
        a.set_text("f.tex", "abcd", true);
        assert_eq!(a.undo("f.tex", "abcd", false).unwrap(), "abc");
        assert_eq!(a.undo("f.tex", "abc", false).unwrap(), "");
    }

    #[test]
    fn anchors_follow_others_edits() {
        let (a, mut b) = pair(&[("main.tex", "abc def")]);
        // Alice's cursor before "def".
        let anc = a.anchor("main.tex", 4).unwrap();
        let bytes = LiveDoc::encode_anchor(&anc);
        b.set_text("main.tex", "XYZ abc def", true);
        sync(&a, &b);
        assert_eq!(a.resolve(&anc), Some(8));
        // Bob sees it there too.
        let theirs = LiveDoc::decode_anchor(&bytes).unwrap();
        assert_eq!(b.resolve_in("main.tex", &theirs), Some(8));
        assert_eq!(b.resolve_in("other.tex", &theirs), None);
    }

    #[test]
    fn random_concurrent_edits_converge() {
        let mut seed = 0x2545F4914F6CDD1Du64;
        let mut rnd = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let (mut a, mut b) = pair(&[("f", "The quick brown fox\njumps over\nthe lazy dog.")]);
        for round in 0..200 {
            for d in [&mut a, &mut b] {
                let (mut t, _) = d.text("f").unwrap();
                let chars: Vec<char> = t.chars().collect();
                let i = rnd(chars.len() + 1);
                let j = (i + rnd(4)).min(chars.len());
                let ins = ["", "x", "é", "😀", "\n", "word "][rnd(6)];
                t = chars[..i].iter().collect::<String>()
                    + ins
                    + &chars[j..].iter().collect::<String>();
                d.set_text("f", &t, true);
            }
            if round % 3 == 0 {
                sync(&a, &b);
                assert_eq!(a.text("f"), b.text("f"), "round {round}");
            }
        }
        sync(&a, &b);
        assert_eq!(a.text("f"), b.text("f"));
    }
}
