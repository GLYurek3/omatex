//! Reviewing, as in Overleaf: tracked changes and comments.
//!
//! In **Reviewing** mode, what this user types is recorded as a tracked
//! insertion and what they delete as a tracked deletion (the text leaves the
//! file; the review keeps it until someone accepts or rejects it). Anyone
//! can **comment** on a piece of text; comments get replies, can be
//! resolved, reopened, edited and deleted. **Viewing** mode makes the files
//! read-only.
//!
//! Positions are character offsets in a file (a line break counts as one).
//! Each file's review keeps the text it was last seen with; whenever the
//! buffer changes, the two are compared and every range is moved along
//! ([`FileReview::observe`]). The same comparison recovers the ranges when
//! the file changed while the project was closed.
//!
//! The review is kept next to `project.toml`, outside the git repository
//! (`review.json`).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// What a user's edits do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Edits change the files directly.
    #[default]
    Editing,
    /// Edits are tracked, for others to accept or reject.
    Reviewing,
    /// The files cannot be changed (comments still can).
    Viewing,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Editing, Mode::Reviewing, Mode::Viewing];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Editing => "Editing",
            Mode::Reviewing => "Reviewing",
            Mode::Viewing => "Viewing",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Mode::Editing => "Edit the files directly",
            Mode::Reviewing => "Your edits become suggestions: tracked changes",
            Mode::Viewing => "Read and comment, without changing the files",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Insert,
    Delete,
}

/// A tracked change. An insertion covers `start..end`; a deletion sits at
/// `start` (`end == start`) and keeps the deleted `text`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub id: String,
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
    /// The deleted text (deletions only).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    pub author: String,
    /// Unix seconds.
    pub time: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub author: String,
    pub time: i64,
    pub text: String,
    #[serde(default)]
    pub edited: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resolved {
    pub by: String,
    pub time: i64,
}

/// A comment and its replies, on `start..end` (empty once its text is
/// gone: the comment stays where it was).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub start: usize,
    pub end: usize,
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<Resolved>,
}

/// A change or a comment, as a live session shares them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Entry {
    Change(Change),
    Thread(Thread),
}

impl Entry {
    pub fn id(&self) -> &str {
        match self {
            Entry::Change(c) => &c.id,
            Entry::Thread(t) => &t.id,
        }
    }

    /// Where it starts and ends.
    pub fn range(&self) -> (usize, usize) {
        match self {
            Entry::Change(c) => (c.start, c.end),
            Entry::Thread(t) => (t.start, t.end),
        }
    }

    pub fn set_range(&mut self, start: usize, end: usize) {
        match self {
            Entry::Change(c) => (c.start, c.end) = (start, end),
            Entry::Thread(t) => (t.start, t.end) = (start, end),
        }
    }

    /// A deletion: one position, kept to the left of text typed there.
    pub fn is_point(&self) -> bool {
        matches!(self, Entry::Change(c) if c.kind == Kind::Delete)
    }

    /// The entry without its position (which a live session keeps as
    /// anchors), as text.
    pub fn wire(&self) -> String {
        let mut e = self.clone();
        e.set_range(0, 0);
        serde_json::to_string(&e).unwrap_or_default()
    }

    pub fn from_wire(s: &str) -> Option<Entry> {
        serde_json::from_str(s).ok()
    }
}

/// Who is editing, for tracked changes.
#[derive(Clone, Debug)]
pub struct Who {
    pub name: String,
    pub time: i64,
}

/// An edit to the buffer that accepting or rejecting needs.
#[derive(Clone, Debug, PartialEq)]
pub enum TextOp {
    Delete { start: usize, end: usize },
    Insert { at: usize, text: String },
}

/// One file's tracked changes and comments.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileReview {
    pub changes: Vec<Change>,
    pub threads: Vec<Thread>,
    /// The text the ranges are positions in.
    pub text: String,
    /// The buffer version `text` was taken from (None: not seen yet in
    /// this run).
    #[serde(skip)]
    version: Option<u64>,
    /// Where each line of `text` starts.
    #[serde(skip)]
    starts: Vec<usize>,
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn byte_of(s: &str, ch: usize) -> usize {
    s.char_indices().nth(ch).map_or(s.len(), |(b, _)| b)
}

/// The edits turning `old` into `new`, in characters, last first (so each
/// can be applied without moving the ones still to come): one for typing,
/// one per changed group of lines for a large change.
pub fn char_edits(old: &str, new: &str) -> Vec<(usize, usize, String)> {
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
    let old_mid: String = a[pre..a.len() - suf].iter().collect();
    let new_mid: String = b[pre..b.len() - suf].iter().collect();
    if old_mid.len() + new_mid.len() < 4096 || !old_mid.contains('\n') {
        return vec![(pre, a.len() - suf - pre, new_mid)];
    }
    let ol: Vec<&str> = old_mid.split_inclusive('\n').collect();
    let nl: Vec<&str> = new_mid.split_inclusive('\n').collect();
    let mut starts = Vec::with_capacity(ol.len() + 1);
    let mut acc = pre;
    for l in &ol {
        starts.push(acc);
        acc += l.chars().count();
    }
    starts.push(acc);
    let deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
    let mut out = Vec::new();
    for op in similar::capture_diff_slices_deadline(similar::Algorithm::Myers, &ol, &nl, deadline) {
        if op.tag() == similar::DiffTag::Equal {
            continue;
        }
        let (or, nr) = (op.old_range(), op.new_range());
        let at = starts[or.start];
        let del = starts[or.end] - at;
        out.push((at, del, nl[nr].concat()));
    }
    out.reverse();
    out
}

impl FileReview {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.threads.is_empty()
    }

    /// Bring the ranges up to date with the buffer: `text` as of
    /// `version`. Changes since the last look are tracked for `who` (none:
    /// they just move the ranges). The first look in a run never tracks:
    /// it catches up with edits made outside OmaTeX. Returns whether the
    /// review itself changed.
    pub fn observe(&mut self, text: &str, version: u64, who: Option<&Who>) -> bool {
        if self.version == Some(version) {
            return false;
        }
        let who = if self.version.is_none() { None } else { who };
        let changed = self.follow(text, who);
        self.version = Some(version);
        changed
    }

    /// Move the ranges to `text`, tracking for `who`; whether the review
    /// changed.
    fn follow(&mut self, text: &str, who: Option<&Who>) -> bool {
        if self.text == text {
            if self.starts.is_empty() {
                self.reindex();
            }
            return false;
        }
        let before = (self.changes.clone(), self.threads.clone());
        for (at, del, ins) in char_edits(&self.text, text) {
            self.apply(at, del, &ins, who);
        }
        debug_assert_eq!(self.text, text);
        self.text = text.to_string();
        self.reindex();
        (self.changes.clone(), self.threads.clone()) != before
    }

    /// Move the ranges to `text` without tracking (a file that is not
    /// open, as a live session has it). Its buffer's next look starts over.
    pub fn catch_up(&mut self, text: &str) -> bool {
        if self.text == text {
            if self.starts.is_empty() {
                self.reindex();
            }
            return false;
        }
        self.version = None;
        self.follow(text, None)
    }

    /// Put in a change or comment (from a live session), replacing the one
    /// with the same id.
    pub fn put(&mut self, entry: Entry) {
        let total = self.text.chars().count();
        match entry {
            Entry::Change(mut c) => {
                self.remove(&c.id);
                c.start = c.start.min(total);
                c.end = if c.kind == Kind::Delete {
                    c.start
                } else {
                    c.end.clamp(c.start, total)
                };
                if c.kind == Kind::Delete || c.start < c.end {
                    self.changes.push(c);
                }
            }
            Entry::Thread(mut t) => {
                self.remove(&t.id);
                t.start = t.start.min(total);
                t.end = t.end.clamp(t.start, total);
                self.threads.push(t);
            }
        }
        self.sort();
    }

    /// Take out the change or comment with this id.
    pub fn remove(&mut self, id: &str) -> bool {
        let n = self.changes.len() + self.threads.len();
        self.changes.retain(|c| c.id != id);
        self.threads.retain(|t| t.id != id);
        self.changes.len() + self.threads.len() != n
    }

    /// Every change and comment, for a live session.
    pub fn entries(&self) -> Vec<Entry> {
        self.changes
            .iter()
            .cloned()
            .map(Entry::Change)
            .chain(self.threads.iter().cloned().map(Entry::Thread))
            .collect()
    }

    /// The buffer version `text` was taken from, if seen in this run.
    pub fn seen_version(&self) -> Option<u64> {
        self.version
    }

    /// Forget the buffer version, so the next look does not track (the
    /// file was reloaded, or the change came from someone else).
    pub fn untracked_next(&mut self) {
        self.version = None;
    }

    fn reindex(&mut self) {
        self.starts.clear();
        self.starts.push(0);
        for (i, ch) in self.text.chars().enumerate() {
            if ch == '\n' {
                self.starts.push(i + 1);
            }
        }
    }

    /// Line and column of an offset.
    pub fn pos(&self, off: usize) -> (usize, usize) {
        if self.starts.is_empty() {
            return (0, off);
        }
        let line = self.starts.partition_point(|s| *s <= off).saturating_sub(1);
        (line, off - self.starts[line])
    }

    /// The offset of a line and column (clamped to the text).
    pub fn offset(&self, line: usize, col: usize) -> usize {
        let total = self.text.chars().count();
        let Some(s) = self.starts.get(line) else {
            return total;
        };
        let end = self.starts.get(line + 1).map_or(total, |n| n - 1);
        (s + col).min(end)
    }

    /// The text of `start..end`.
    pub fn slice(&self, start: usize, end: usize) -> String {
        self.text
            .chars()
            .skip(start)
            .take(end.saturating_sub(start))
            .collect()
    }

    /// Replace `del` characters at `at` with `ins`, moving every range;
    /// tracked for `who` if given.
    fn apply(&mut self, at: usize, del: usize, ins: &str, who: Option<&Who>) {
        let b = at + del;
        if del > 0 {
            self.delete_range(at, b, who);
        }
        let n = ins.chars().count();
        if n > 0 {
            self.insert_at(at, n, ins, who);
        }
        let (x, y) = (byte_of(&self.text, at), byte_of(&self.text, b));
        let y = y.max(x);
        self.text.replace_range(x..y, ins);
    }

    fn in_insertion(&self, i: usize) -> bool {
        self.changes
            .iter()
            .any(|c| c.kind == Kind::Insert && c.start <= i && i < c.end)
    }

    fn delete_range(&mut self, a: usize, b: usize, who: Option<&Who>) {
        let del = b - a;
        let map = |p: usize| {
            if p <= a {
                p
            } else if p >= b {
                p - del
            } else {
                a
            }
        };
        // What becomes a tracked deletion: the text outside insertions (a
        // tracked insertion deleted again is simply gone), with this
        // author's deletions inside or at the edges of the range folded in,
        // in the order of the text.
        let mut merged = None;
        if let Some(w) = who {
            let deleted: Vec<char> = self.text.chars().skip(a).take(del).collect();
            let mut text = String::new();
            let mut folded = Vec::new();
            for i in a..=b {
                for (k, c) in self.changes.iter().enumerate() {
                    if c.kind == Kind::Delete && c.start == i && c.author == w.name {
                        text.push_str(&c.text);
                        folded.push(k);
                    }
                }
                if i < b && !self.in_insertion(i) {
                    text.push(deleted[i - a]);
                }
            }
            let mut k = 0;
            self.changes.retain(|_| {
                k += 1;
                !folded.contains(&(k - 1))
            });
            if !text.is_empty() {
                merged = Some(Change {
                    id: new_id(),
                    kind: Kind::Delete,
                    start: a,
                    end: a,
                    text,
                    author: w.name.clone(),
                    time: w.time,
                });
            }
        }
        for c in &mut self.changes {
            c.start = map(c.start);
            c.end = map(c.end);
        }
        self.changes
            .retain(|c| c.kind == Kind::Delete || c.start < c.end);
        for t in &mut self.threads {
            t.start = map(t.start);
            t.end = map(t.end);
        }
        if let Some(m) = merged {
            self.changes.push(m);
        }
        self.sort();
    }

    fn insert_at(&mut self, a: usize, n: usize, ins: &str, who: Option<&Who>) {
        // Putting deleted text back (undo, or typing it again) takes the
        // deletion away instead of adding an insertion.
        let back = self.changes.iter().position(|c| {
            c.kind == Kind::Delete
                && c.start == a
                && c.text == ins
                && who.is_none_or(|w| w.name == c.author)
        });
        let back = back.map(|i| self.changes.remove(i)).is_some();
        let mut extended = back;
        let mut split = Vec::new();
        for c in &mut self.changes {
            match c.kind {
                Kind::Delete => {
                    if c.start > a {
                        c.start += n;
                        c.end += n;
                    }
                }
                Kind::Insert => {
                    let mine = who.is_some_and(|w| w.name == c.author);
                    if !back && !extended && mine && c.start <= a && a <= c.end {
                        c.end += n;
                        extended = true;
                    } else if c.start >= a {
                        c.start += n;
                        c.end += n;
                    } else if a < c.end {
                        if who.is_some() && !back {
                            // Someone else's insertion: split around ours.
                            split.push(Change {
                                id: new_id(),
                                start: a + n,
                                end: c.end + n,
                                ..c.clone()
                            });
                            c.end = a;
                        } else {
                            c.end += n;
                        }
                    }
                }
            }
        }
        self.changes.extend(split);
        for t in &mut self.threads {
            if t.start > a || (t.start == a && t.end > a) {
                t.start += n;
                t.end += n;
            } else if a < t.end {
                t.end += n;
            }
        }
        if let (Some(w), false) = (who, extended) {
            self.changes.push(Change {
                id: new_id(),
                kind: Kind::Insert,
                start: a,
                end: a + n,
                text: String::new(),
                author: w.name.clone(),
                time: w.time,
            });
        }
        self.sort();
    }

    fn sort(&mut self) {
        self.changes
            .sort_by_key(|c| (c.start, c.kind == Kind::Insert));
        self.threads.sort_by_key(|t| (t.start, t.end));
    }

    #[cfg(test)]
    pub fn thread(&self, id: &str) -> Option<&Thread> {
        self.threads.iter().find(|t| t.id == id)
    }

    pub fn thread_mut(&mut self, id: &str) -> Option<&mut Thread> {
        self.threads.iter_mut().find(|t| t.id == id)
    }

    /// Accept a change: it stays as it is, no longer tracked.
    pub fn accept(&mut self, id: &str) -> bool {
        let n = self.changes.len();
        self.changes.retain(|c| c.id != id);
        self.changes.len() != n
    }

    /// Reject a change: forget it, and say what to do to the buffer to
    /// undo it (remove the inserted text, put the deleted text back).
    pub fn reject(&mut self, id: &str) -> Option<TextOp> {
        let i = self.changes.iter().position(|c| c.id == id)?;
        let c = self.changes.remove(i);
        Some(match c.kind {
            Kind::Insert => TextOp::Delete {
                start: c.start,
                end: c.end,
            },
            Kind::Delete => TextOp::Insert {
                at: c.start,
                text: c.text,
            },
        })
    }

    /// The changes touching `start..end` (a deletion at either edge
    /// counts).
    pub fn changes_in(&self, start: usize, end: usize) -> Vec<String> {
        self.changes
            .iter()
            .filter(|c| match c.kind {
                Kind::Insert => c.start < end && start < c.end,
                Kind::Delete => start <= c.start && c.start <= end,
            })
            .map(|c| c.id.clone())
            .collect()
    }

    /// Start a comment on `start..end`.
    pub fn add_comment(&mut self, start: usize, end: usize, who: &Who, text: &str) -> String {
        let id = new_id();
        self.threads.push(Thread {
            id: id.clone(),
            start,
            end,
            messages: vec![Message {
                id: new_id(),
                author: who.name.clone(),
                time: who.time,
                text: text.to_string(),
                edited: false,
            }],
            resolved: None,
        });
        self.sort();
        id
    }

    pub fn reply(&mut self, thread: &str, who: &Who, text: &str) -> bool {
        let Some(t) = self.thread_mut(thread) else {
            return false;
        };
        t.messages.push(Message {
            id: new_id(),
            author: who.name.clone(),
            time: who.time,
            text: text.to_string(),
            edited: false,
        });
        true
    }

    pub fn set_resolved(&mut self, thread: &str, who: Option<&Who>) -> bool {
        let Some(t) = self.thread_mut(thread) else {
            return false;
        };
        t.resolved = who.map(|w| Resolved {
            by: w.name.clone(),
            time: w.time,
        });
        true
    }

    pub fn delete_thread(&mut self, thread: &str) -> bool {
        let n = self.threads.len();
        self.threads.retain(|t| t.id != thread);
        self.threads.len() != n
    }

    pub fn edit_message(&mut self, thread: &str, msg: &str, text: &str) -> bool {
        let Some(m) = self
            .thread_mut(thread)
            .and_then(|t| t.messages.iter_mut().find(|m| m.id == msg))
        else {
            return false;
        };
        if m.text != text {
            m.text = text.to_string();
            m.edited = true;
        }
        true
    }

    /// Delete one message; the first one takes the whole thread with it.
    pub fn delete_message(&mut self, thread: &str, msg: &str) -> bool {
        let Some(t) = self.thread_mut(thread) else {
            return false;
        };
        match t.messages.iter().position(|m| m.id == msg) {
            Some(0) => self.delete_thread(thread),
            Some(i) => {
                t.messages.remove(i);
                true
            }
            None => false,
        }
    }

    /// Open comments (not resolved).
    pub fn open_threads(&self) -> impl Iterator<Item = &Thread> {
        self.threads.iter().filter(|t| t.resolved.is_none())
    }
}

/// A project's review: the mode and every file's changes and comments.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    pub mode: Mode,
    /// By path relative to `files/`, with `/` separators.
    pub files: BTreeMap<String, FileReview>,
}

impl Review {
    pub fn load(path: &Path) -> Review {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        // Files with nothing to review are left out (with their text).
        let keep = Review {
            mode: self.mode,
            files: self
                .files
                .iter()
                .filter(|(_, f)| !f.is_empty())
                .map(|(k, f)| (k.clone(), f.clone()))
                .collect(),
        };
        if keep.files.is_empty() && keep.mode == Mode::Editing {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let text = serde_json::to_string(&keep).map_err(|e| e.to_string())?;
        crate::util::write_atomic(path, text.as_bytes()).map_err(|e| e.to_string())
    }

    /// A file was renamed (or moved): its review goes with it.
    pub fn rename(&mut self, from: &str, to: &str) {
        if let Some(f) = self.files.remove(from) {
            self.files.insert(to.to_string(), f);
        }
        let prefix = format!("{from}/");
        let inside: Vec<String> = self
            .files
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in inside {
            if let Some(f) = self.files.remove(&k) {
                self.files.insert(format!("{to}/{}", &k[prefix.len()..]), f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ada() -> Who {
        Who {
            name: "Ada".into(),
            time: 100,
        }
    }
    fn sam() -> Who {
        Who {
            name: "Sam".into(),
            time: 200,
        }
    }

    /// A review that has seen `text` (version 1).
    fn seen(text: &str) -> (FileReview, u64) {
        let mut f = FileReview::default();
        f.observe(text, 1, None);
        (f, 1)
    }

    fn step(f: &mut FileReview, v: &mut u64, text: &str, who: Option<&Who>) {
        *v += 1;
        f.observe(text, *v, who);
        assert_eq!(f.text, text);
    }

    fn summary(f: &FileReview) -> Vec<String> {
        f.changes
            .iter()
            .map(|c| match c.kind {
                Kind::Insert => format!("+{}:{}@{}", c.author, f.slice(c.start, c.end), c.start),
                Kind::Delete => format!("-{}:{}@{}", c.author, c.text, c.start),
            })
            .collect()
    }

    #[test]
    fn char_edits_rebuild_the_new_text() {
        let cases = [
            ("", "abc"),
            ("abc", ""),
            ("hello world", "hello there world"),
            ("héllo wörld", "héllo wörld!"),
            ("a\nb\nc", "a\nB\nc"),
        ];
        for (old, new) in cases {
            let mut s: Vec<char> = old.chars().collect();
            for (at, del, ins) in char_edits(old, new) {
                s.splice(at..at + del, ins.chars());
            }
            assert_eq!(s.iter().collect::<String>(), new);
        }
        // A large change, line by line.
        let old: String = (0..800).map(|i| format!("line {i}\n")).collect();
        let new = old
            .replace("line 100\n", "changed\n")
            .replace("line 700\n", "");
        let edits = char_edits(&old, &new);
        assert_eq!(edits.len(), 2);
        assert!(edits[0].0 > edits[1].0, "last first");
        let mut s: Vec<char> = old.chars().collect();
        for (at, del, ins) in edits {
            s.splice(at..at + del, ins.chars());
        }
        assert_eq!(s.iter().collect::<String>(), new);
    }

    #[test]
    fn typing_while_reviewing_is_one_growing_insertion() {
        let (mut f, mut v) = seen("The cat sat.");
        let w = ada();
        step(&mut f, &mut v, "The b cat sat.", Some(&w));
        step(&mut f, &mut v, "The bi cat sat.", Some(&w));
        step(&mut f, &mut v, "The big cat sat.", Some(&w));
        assert_eq!(summary(&f), ["+Ada:big @4"]);
        // Backspacing over it just shrinks it; all the way, it is gone.
        step(&mut f, &mut v, "The bi cat sat.", Some(&w));
        assert_eq!(summary(&f), ["+Ada:bi @4"]);
        step(&mut f, &mut v, "The cat sat.", Some(&w));
        assert!(f.changes.is_empty());
    }

    #[test]
    fn deleting_while_reviewing_keeps_the_text() {
        let (mut f, mut v) = seen("one two three");
        let w = ada();
        // Backspace through "two" from its end, one character at a time.
        step(&mut f, &mut v, "one tw three", Some(&w));
        step(&mut f, &mut v, "one t three", Some(&w));
        step(&mut f, &mut v, "one  three", Some(&w));
        assert_eq!(summary(&f), ["-Ada:two@4"]);
        // Delete forward from the same place: the text joins after.
        step(&mut f, &mut v, "one three", Some(&w));
        assert_eq!(summary(&f), ["-Ada:two @4"]);
        // Someone else's deletion next to it stays apart.
        step(&mut f, &mut v, "one hree", Some(&sam()));
        assert_eq!(summary(&f), ["-Ada:two @4", "-Sam:t@4"]);
    }

    #[test]
    fn replacing_a_word_is_a_deletion_then_an_insertion() {
        let (mut f, mut v) = seen("a red ball");
        let w = ada();
        step(&mut f, &mut v, "a  ball", Some(&w));
        step(&mut f, &mut v, "a b ball", Some(&w));
        step(&mut f, &mut v, "a blue ball", Some(&w));
        assert_eq!(summary(&f), ["-Ada:red@2", "+Ada:blue@2"]);
        // In one go (a paste over a selection) it comes out the same.
        let (mut g, mut v) = seen("a red ball");
        step(&mut g, &mut v, "a blue ball", Some(&w));
        assert_eq!(summary(&g), ["-Ada:red@2", "+Ada:blue@2"]);
    }

    #[test]
    fn undoing_a_deletion_takes_it_away() {
        let (mut f, mut v) = seen("keep this word");
        let w = ada();
        step(&mut f, &mut v, "keep word", Some(&w));
        assert_eq!(summary(&f), ["-Ada:this @5"]);
        step(&mut f, &mut v, "keep this word", Some(&w));
        assert!(f.changes.is_empty(), "{:?}", summary(&f));
    }

    #[test]
    fn deleting_across_an_insertion_only_records_the_old_text() {
        let (mut f, mut v) = seen("ab cd");
        let w = ada();
        step(&mut f, &mut v, "ab XY cd", Some(&w));
        assert_eq!(summary(&f), ["+Ada:XY @3"]);
        // Delete "b XY c": only "b " and "c" were there before.
        step(&mut f, &mut v, "ad", Some(&w));
        assert_eq!(summary(&f), ["-Ada:b c@1"]);
    }

    #[test]
    fn edits_without_tracking_move_everything() {
        let (mut f, mut v) = seen("alpha beta gamma");
        let w = ada();
        step(&mut f, &mut v, "alpha beta new gamma", Some(&w));
        step(&mut f, &mut v, "alpha new gamma", Some(&sam()));
        let c = f.add_comment(0, 5, &w, "Greek?");
        assert_eq!(summary(&f), ["-Sam:beta @6", "+Ada:new @6"]);
        // Plain edits before everything: all shift.
        step(&mut f, &mut v, ">> alpha new gamma", None);
        assert_eq!(summary(&f), ["-Sam:beta @9", "+Ada:new @9"]);
        let t = f.thread(&c).unwrap();
        assert_eq!(f.slice(t.start, t.end), "alpha");
        // Typing at the end of an insertion without tracking does not join it.
        step(&mut f, &mut v, ">> alpha new !gamma", None);
        assert_eq!(summary(&f), ["-Sam:beta @9", "+Ada:new @9"]);
        // Inside a comment, it grows; at its start, it moves.
        step(&mut f, &mut v, ">> alPHApha new !gamma", None);
        let t = f.thread(&c).unwrap();
        assert_eq!(f.slice(t.start, t.end), "alPHApha");
        step(&mut f, &mut v, ">> _alPHApha new !gamma", None);
        let t = f.thread(&c).unwrap();
        assert_eq!(f.slice(t.start, t.end), "alPHApha");
        // Deleting the commented text leaves the comment where it was.
        step(&mut f, &mut v, ">> _ new !gamma", None);
        let t = f.thread(&c).unwrap();
        assert_eq!((t.start, t.end), (4, 4));
    }

    #[test]
    fn typing_inside_someone_elses_insertion_splits_it() {
        let (mut f, mut v) = seen("x");
        step(&mut f, &mut v, "xabcd", Some(&ada()));
        step(&mut f, &mut v, "xabSAMcd", Some(&sam()));
        assert_eq!(summary(&f), ["+Ada:ab@1", "+Sam:SAM@3", "+Ada:cd@6"]);
    }

    #[test]
    fn accept_and_reject() {
        let (mut f, mut v) = seen("one TWO three");
        let w = ada();
        step(&mut f, &mut v, "one three", Some(&w));
        step(&mut f, &mut v, "one three four", Some(&w));
        assert_eq!(summary(&f), ["-Ada:TWO @4", "+Ada: four@9"]);
        let del = f.changes[0].id.clone();
        let ins = f.changes[1].id.clone();
        assert_eq!(
            f.reject(&del),
            Some(TextOp::Insert {
                at: 4,
                text: "TWO ".into()
            })
        );
        // The workspace puts the text back; the insertion moves along.
        step(&mut f, &mut v, "one TWO three four", None);
        assert_eq!(summary(&f), ["+Ada: four@13"]);
        assert!(f.accept(&ins));
        assert!(f.changes.is_empty());
        assert!(!f.accept(&ins));
        // Rejecting an insertion removes its text.
        step(&mut f, &mut v, "one TWO three four!", Some(&w));
        let id = f.changes[0].id.clone();
        assert_eq!(f.reject(&id), Some(TextOp::Delete { start: 18, end: 19 }));
    }

    #[test]
    fn changes_in_a_selection() {
        let (mut f, mut v) = seen("aaa bbb ccc");
        let w = ada();
        step(&mut f, &mut v, "aaa bbb ccc ddd", Some(&w));
        step(&mut f, &mut v, "aaa ccc ddd", Some(&w));
        assert_eq!(f.changes_in(0, 3).len(), 0);
        assert_eq!(f.changes_in(0, 4).len(), 1);
        assert_eq!(f.changes_in(0, 100).len(), 2);
        assert_eq!(f.changes_in(8, 9).len(), 1);
    }

    #[test]
    fn comments_reply_resolve_edit_delete() {
        let (mut f, _) = seen("Some text here.");
        let id = f.add_comment(5, 9, &ada(), "Which text?");
        assert!(f.reply(&id, &sam(), "This one."));
        let t = f.thread(&id).unwrap();
        assert_eq!(t.messages.len(), 2);
        let (first, second) = (t.messages[0].id.clone(), t.messages[1].id.clone());
        assert!(f.edit_message(&id, &second, "This one!"));
        assert!(f.thread(&id).unwrap().messages[1].edited);
        assert!(f.set_resolved(&id, Some(&sam())));
        assert_eq!(f.open_threads().count(), 0);
        assert!(f.set_resolved(&id, None));
        assert_eq!(f.open_threads().count(), 1);
        assert!(f.delete_message(&id, &second));
        assert_eq!(f.thread(&id).unwrap().messages.len(), 1);
        assert!(f.delete_message(&id, &first));
        assert!(f.thread(&id).is_none());
    }

    #[test]
    fn the_first_look_catches_up_without_tracking() {
        let (mut f, mut v) = seen("hello world");
        step(&mut f, &mut v, "hello big world", Some(&ada()));
        let id = f.add_comment(10, 15, &ada(), "Planet?");
        // Saved, then the file changed outside OmaTeX.
        let mut r = Review::default();
        r.files.insert("main.tex".into(), f);
        let json = serde_json::to_string(&r).unwrap();
        let mut back: Review = serde_json::from_str(&json).unwrap();
        let f = back.files.get_mut("main.tex").unwrap();
        f.observe("Oh, hello big world", 1, Some(&sam()));
        assert_eq!(summary(f), ["+Ada:big @10"]);
        let t = f.thread(&id).unwrap();
        assert_eq!(f.slice(t.start, t.end), "world");
        // Positions and offsets agree.
        f.observe("Oh,\nhello big world", 2, None);
        let t = f.thread(&id).unwrap();
        assert_eq!(f.pos(t.start), (1, 10));
        assert_eq!(f.offset(1, 10), t.start);
        assert_eq!(f.offset(0, 99), 3);
        assert_eq!(f.offset(9, 0), f.text.chars().count());
    }

    #[test]
    fn catching_up_and_entries_from_elsewhere() {
        let (mut f, mut v) = seen("one two");
        step(&mut f, &mut v, "one two three", Some(&ada()));
        // The file changed while closed (or in a live session): no tracking.
        assert!(f.catch_up("zero one two three"));
        assert_eq!(summary(&f), ["+Ada: three@12"]);
        assert_eq!(f.seen_version(), None);
        assert!(!f.catch_up("zero one two three"));
        // An entry over the wire keeps no position; it gets one here.
        let mut e = f.entries().remove(0);
        let w = e.wire();
        assert!(w.contains("\"start\":0,\"end\":0"), "{w}");
        let mut back = Entry::from_wire(&w).unwrap();
        assert_eq!(back.range(), (0, 0));
        back.set_range(5, 8);
        f.put(back.clone());
        assert_eq!(summary(&f), ["+Ada:one@5"]);
        // Out of range positions are clamped; an empty insertion is dropped.
        e.set_range(100, 200);
        f.put(e.clone());
        assert!(f.changes.is_empty());
        let mut d = Entry::Change(Change {
            id: "d".into(),
            kind: Kind::Delete,
            start: 0,
            end: 0,
            text: "gone".into(),
            author: "Sam".into(),
            time: 1,
        });
        assert!(d.is_point());
        d.set_range(4, 9);
        f.put(d);
        assert_eq!(summary(&f), ["-Sam:gone@4"]);
        assert!(f.remove("d"));
        assert!(!f.remove("d"));
    }

    #[test]
    fn saving_leaves_out_empty_files_and_renames_follow() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("review.json");
        let mut r = Review::default();
        r.files.insert("empty.tex".into(), seen("nothing").0);
        let (mut f, _) = seen("x");
        f.add_comment(0, 1, &ada(), "Hm");
        r.files.insert("ch/one.tex".into(), f);
        r.save(&path).unwrap();
        let back = Review::load(&path);
        assert_eq!(back.files.keys().collect::<Vec<_>>(), ["ch/one.tex"]);
        assert_eq!(back.files["ch/one.tex"].open_threads().count(), 1);
        let mut back = back;
        back.rename("ch", "chapters");
        assert_eq!(back.files.keys().collect::<Vec<_>>(), ["chapters/one.tex"]);
        back.rename("chapters/one.tex", "intro.tex");
        assert_eq!(back.files.keys().collect::<Vec<_>>(), ["intro.tex"]);
        // Nothing left in Editing mode: the file goes away.
        let empty = Review::default();
        empty.save(&path).unwrap();
        assert!(!path.exists());
        empty.save(&path).unwrap();
    }
}
