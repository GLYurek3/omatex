//! A line-based text buffer with copy-on-write lines and snapshot undo.
//!
//! Columns are counted in `char`s, never bytes, so every index into a line is
//! safe for any UTF-8 text.

use std::rc::Rc;

pub type Line = Rc<Vec<char>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

impl Pos {
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// What a live session does with the buffer's undo: steps are the
/// session's, and undo takes back only this user's own edits.
pub trait LiveHook {
    /// A new undo step starts; `text` is the buffer now.
    fn checkpoint(&mut self, text: &str);
    /// Undo (or redo) this user's last step, given the buffer now.
    fn undo(&mut self, text: &str, redo: bool) -> LiveUndo;
}

pub enum LiveUndo {
    /// The session is over: the buffer's own undo applies.
    NotLive,
    /// Nothing of this user's to undo.
    Nothing,
    /// The text after undoing.
    Text(String),
}

#[derive(Clone)]
struct Snapshot {
    lines: Vec<Line>,
    cursor: Pos,
}

pub struct Buffer {
    lines: Vec<Line>,
    /// Changes on every modification (including undo/redo); never goes back.
    /// Unique across all buffers, so caches keyed by it cannot mix up files.
    version: u64,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Whether the buffer changed since the most recent checkpoint.
    changed_since_checkpoint: bool,
    /// Whether the content differs from what is on disk.
    dirty: bool,
    /// Set during a live session.
    pub live: Option<Box<dyn LiveHook>>,
}

const UNDO_LIMIT: usize = 1000;

/// A version number no buffer has had yet.
fn next_version() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Default for Buffer {
    fn default() -> Self {
        Self::from_str("")
    }
}

impl Buffer {
    pub fn from_str(text: &str) -> Self {
        let text = text.replace("\r\n", "\n");
        let lines: Vec<Line> = text
            .split('\n')
            .map(|l| Rc::new(l.chars().collect()))
            .collect();
        Self {
            lines,
            version: next_version(),
            undo: Vec::new(),
            redo: Vec::new(),
            changed_since_checkpoint: false,
            dirty: false,
            live: None,
        }
    }

    /// Replace the whole content (e.g. after a file changed on disk), keeping
    /// the ability to undo back to the previous content.
    pub fn replace_all(&mut self, text: &str, cursor: Pos) {
        self.checkpoint(cursor);
        let fresh = Buffer::from_str(text);
        self.lines = fresh.lines;
        self.touch();
    }

    pub fn to_string(&self) -> String {
        let mut s = String::with_capacity(self.lines.iter().map(|l| l.len() + 1).sum());
        for (i, l) in self.lines.iter().enumerate() {
            if i > 0 {
                s.push('\n');
            }
            s.extend(l.iter());
        }
        s
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn line(&self, i: usize) -> &[char] {
        self.lines.get(i).map(|l| l.as_slice()).unwrap_or(&[])
    }

    pub fn line_string(&self, i: usize) -> String {
        self.line(i).iter().collect()
    }

    pub fn line_len(&self, i: usize) -> usize {
        self.lines.get(i).map(|l| l.len()).unwrap_or(0)
    }

    pub fn last_line(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }

    pub fn char_at(&self, p: Pos) -> Option<char> {
        self.lines.get(p.line).and_then(|l| l.get(p.col)).copied()
    }

    /// First non-blank column of a line (or line length if all blank).
    pub fn first_non_blank(&self, line: usize) -> usize {
        let l = self.line(line);
        l.iter().position(|c| !c.is_whitespace()).unwrap_or(l.len())
    }

    pub fn indent_of(&self, line: usize) -> String {
        self.line(line)
            .iter()
            .take_while(|c| **c == ' ' || **c == '\t')
            .collect()
    }

    /// Clamp a position so it lies inside the buffer. `allow_eol` permits the
    /// column one past the last char (insert mode).
    pub fn clamp(&self, p: Pos, allow_eol: bool) -> Pos {
        let line = p.line.min(self.last_line());
        let len = self.line_len(line);
        let max = if allow_eol || len == 0 { len } else { len - 1 };
        Pos::new(line, p.col.min(max))
    }

    /// Next char position, moving onto the next line (col 0) at line end.
    pub fn next_pos(&self, p: Pos) -> Option<Pos> {
        if p.col + 1 < self.line_len(p.line) {
            Some(Pos::new(p.line, p.col + 1))
        } else if p.line + 1 < self.lines.len() {
            Some(Pos::new(p.line + 1, 0))
        } else {
            None
        }
    }

    /// Previous char position, moving to the last char of the previous line.
    pub fn prev_pos(&self, p: Pos) -> Option<Pos> {
        if p.col > 0 {
            Some(Pos::new(
                p.line,
                (p.col - 1).min(self.line_len(p.line).saturating_sub(1)),
            ))
        } else if p.line > 0 {
            Some(Pos::new(
                p.line - 1,
                self.line_len(p.line - 1).saturating_sub(1),
            ))
        } else {
            None
        }
    }

    // ---------------------------------------------------------------- undo

    /// Record the current state so the next modifications can be undone as
    /// one step. Calling it repeatedly without modifications is harmless.
    pub fn checkpoint(&mut self, cursor: Pos) {
        if let Some(mut h) = self.live.take() {
            h.checkpoint(&self.to_string());
            self.live = Some(h);
        }
        if !self.changed_since_checkpoint && !self.undo.is_empty() {
            // The previous checkpoint saw no change: just refresh its cursor.
            if let Some(top) = self.undo.last_mut()
                && top.lines.len() == self.lines.len()
                && top
                    .lines
                    .iter()
                    .zip(&self.lines)
                    .all(|(a, b)| Rc::ptr_eq(a, b))
            {
                top.cursor = cursor;
                return;
            }
        }
        self.undo.push(Snapshot {
            lines: self.lines.clone(),
            cursor,
        });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.changed_since_checkpoint = false;
    }

    /// Undo the most recent change. Returns the cursor to restore, on a
    /// character (as Vim's Normal mode wants).
    pub fn undo(&mut self, cursor: Pos) -> Option<Pos> {
        self.undo_to(cursor, false)
    }

    pub fn redo(&mut self, cursor: Pos) -> Option<Pos> {
        self.redo_to(cursor, false)
    }

    /// Undo; the cursor may come back at the end of a line (`allow_eol`),
    /// as an editor that is always typing wants.
    pub fn undo_to(&mut self, cursor: Pos, allow_eol: bool) -> Option<Pos> {
        if let Some(r) = self.live_undo(false, allow_eol) {
            return r;
        }
        // Drop a trailing checkpoint that recorded no change.
        while let Some(top) = self.undo.last() {
            let same = top.lines.len() == self.lines.len()
                && top
                    .lines
                    .iter()
                    .zip(&self.lines)
                    .all(|(a, b)| Rc::ptr_eq(a, b));
            if same {
                self.undo.pop();
            } else {
                break;
            }
        }
        let snap = self.undo.pop()?;
        self.redo.push(Snapshot {
            lines: std::mem::replace(&mut self.lines, snap.lines),
            cursor,
        });
        self.changed_since_checkpoint = false;
        self.bump();
        Some(self.clamp(snap.cursor, allow_eol))
    }

    pub fn redo_to(&mut self, cursor: Pos, allow_eol: bool) -> Option<Pos> {
        if let Some(r) = self.live_undo(true, allow_eol) {
            return r;
        }
        let snap = self.redo.pop()?;
        self.undo.push(Snapshot {
            lines: std::mem::replace(&mut self.lines, snap.lines),
            cursor,
        });
        self.changed_since_checkpoint = false;
        self.bump();
        Some(self.clamp(snap.cursor, allow_eol))
    }

    /// Undo through the live session: `None` when there is none.
    fn live_undo(&mut self, redo: bool, allow_eol: bool) -> Option<Option<Pos>> {
        let mut h = self.live.take()?;
        let old = self.to_string();
        let r = h.undo(&old, redo);
        self.live = Some(h);
        match r {
            LiveUndo::NotLive => None,
            LiveUndo::Nothing => Some(None),
            LiveUndo::Text(new) => {
                // The cursor goes where the text changed.
                let at = old
                    .chars()
                    .zip(new.chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                self.set_text(&new);
                self.changed_since_checkpoint = false;
                Some(Some(self.clamp(self.pos_of_char(at), allow_eol)))
            }
        }
    }

    /// Replace the content with `text`, changing only the lines that differ
    /// (unchanged lines keep sharing memory with undo snapshots), without
    /// recording an undo step. For text from a live session.
    pub fn set_text(&mut self, text: &str) {
        let new: Vec<&str> = text.split('\n').collect();
        let same = |a: &Line, b: &&str| a.iter().copied().eq(b.chars());
        let pre = self
            .lines
            .iter()
            .zip(&new)
            .take_while(|(a, b)| same(a, b))
            .count();
        if pre == new.len() && pre == self.lines.len() {
            return;
        }
        let max_suf = self.lines.len().min(new.len()) - pre;
        let suf = self
            .lines
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take(max_suf)
            .take_while(|(a, b)| same(a, b))
            .count();
        let mid: Vec<Line> = new[pre..new.len() - suf]
            .iter()
            .map(|l| Rc::new(l.chars().collect()))
            .collect();
        let end = self.lines.len() - suf;
        self.lines.splice(pre..end, mid);
        self.bump();
    }

    /// Forget undo and redo (a live session ended: its snapshots would
    /// bring back old text over others' edits).
    pub fn clear_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.changed_since_checkpoint = false;
    }

    /// The position of the `n`th character (a line break counts as one).
    pub fn pos_of_char(&self, mut n: usize) -> Pos {
        for (i, l) in self.lines.iter().enumerate() {
            if n <= l.len() {
                return Pos::new(i, n);
            }
            n -= l.len() + 1;
        }
        let last = self.last_line();
        Pos::new(last, self.line_len(last))
    }

    /// A position as an offset in UTF-16 units (as live sessions count).
    pub fn units_of(&self, p: Pos) -> u32 {
        let p = self.clamp(p, true);
        let w = |l: &[char]| l.iter().map(|c| c.len_utf16() as u32).sum::<u32>();
        let before: u32 = self.lines[..p.line].iter().map(|l| w(l) + 1).sum();
        before + w(&self.lines[p.line][..p.col])
    }

    /// The position at an offset in UTF-16 units (inside a surrogate pair:
    /// that character).
    pub fn pos_of_units(&self, mut n: u32) -> Pos {
        for (i, l) in self.lines.iter().enumerate() {
            for (col, c) in l.iter().enumerate() {
                let w = c.len_utf16() as u32;
                if n < w {
                    return Pos::new(i, col);
                }
                n -= w;
            }
            if n == 0 || i == self.last_line() {
                return Pos::new(i, l.len());
            }
            n -= 1;
        }
        Pos::default()
    }

    fn bump(&mut self) {
        self.version = next_version();
        self.dirty = true;
    }

    /// Mark a modification: bumps the version and invalidates redo.
    fn touch(&mut self) {
        self.bump();
        self.changed_since_checkpoint = true;
        self.redo.clear();
    }

    // ---------------------------------------------------------------- edits

    /// Insert text at `p` (col may equal line length). Returns the position
    /// just after the inserted text.
    pub fn insert(&mut self, p: Pos, text: &str) -> Pos {
        if text.is_empty() {
            return p;
        }
        let p = self.clamp(p, true);
        let text = text.replace("\r\n", "\n");
        let line = Rc::make_mut(&mut self.lines[p.line]);
        let tail: Vec<char> = line.split_off(p.col);
        let mut parts = text.split('\n');
        let first = parts.next().unwrap_or("");
        line.extend(first.chars());
        let mut end = Pos::new(p.line, line.len());
        let mut new_lines: Vec<Line> = Vec::new();
        for part in parts {
            new_lines.push(Rc::new(part.chars().collect()));
        }
        if new_lines.is_empty() {
            line.extend(tail);
        } else {
            let n = new_lines.len();
            let last = Rc::make_mut(new_lines.last_mut().unwrap());
            end = Pos::new(p.line + n, last.len());
            last.extend(tail);
            let at = p.line + 1;
            self.lines.splice(at..at, new_lines);
        }
        self.touch();
        end
    }

    pub fn insert_char(&mut self, p: Pos, c: char) -> Pos {
        let mut b = [0u8; 4];
        self.insert(p, c.encode_utf8(&mut b))
    }

    /// Text in the char range `[start, end)`; a column equal to the line
    /// length stands for the line break.
    pub fn text_range(&self, start: Pos, end: Pos) -> String {
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let mut s = String::new();
        if start.line >= self.lines.len() {
            return s;
        }
        let end = if end.line >= self.lines.len() {
            Pos::new(self.last_line(), self.line_len(self.last_line()))
        } else {
            end
        };
        let mut line = start.line;
        let mut col = start.col;
        loop {
            let l = self.line(line);
            if line == end.line {
                let a = col.min(l.len());
                let b = end.col.min(l.len());
                if a < b {
                    s.extend(&l[a..b]);
                }
                if end.col > l.len() && line + 1 < self.lines.len() {
                    s.push('\n');
                }
                break;
            }
            if col < l.len() {
                s.extend(&l[col..]);
            }
            s.push('\n');
            line += 1;
            col = 0;
        }
        s
    }

    /// Delete the char range `[start, end)`. A column past the end of a line
    /// includes its line break. Returns the removed text.
    pub fn delete(&mut self, start: Pos, end: Pos) -> String {
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if start.line >= self.lines.len() || start == end {
            return String::new();
        }
        let removed = self.text_range(start, end);
        if removed.is_empty() {
            return removed;
        }
        let mut end = end;
        if end.line >= self.lines.len() {
            end = Pos::new(self.last_line(), self.line_len(self.last_line()));
        }
        // Normalize an end column past line end to the start of the next line.
        if end.col > self.line_len(end.line) && end.line + 1 < self.lines.len() {
            end = Pos::new(end.line + 1, 0);
        }
        let end_col = end.col.min(self.line_len(end.line));
        let start_col = start.col.min(self.line_len(start.line));
        let tail: Vec<char> = self.line(end.line)[end_col..].to_vec();
        {
            let first = Rc::make_mut(&mut self.lines[start.line]);
            first.truncate(start_col);
            first.extend(tail);
        }
        if end.line > start.line {
            self.lines.drain(start.line + 1..=end.line);
        }
        self.touch();
        removed
    }

    /// Delete whole lines `a..=b`, returning their text (each line followed
    /// by '\n'). The buffer always keeps at least one (possibly empty) line.
    pub fn delete_lines(&mut self, a: usize, b: usize) -> String {
        let a = a.min(self.last_line());
        let b = b.min(self.last_line()).max(a);
        let mut s = String::new();
        for i in a..=b {
            s.extend(self.lines[i].iter());
            s.push('\n');
        }
        self.lines.drain(a..=b);
        if self.lines.is_empty() {
            self.lines.push(Rc::new(Vec::new()));
        }
        self.touch();
        s
    }

    /// Insert whole lines before line index `at` (at == line_count appends).
    pub fn insert_lines(&mut self, at: usize, lines: &[String]) {
        let at = at.min(self.lines.len());
        let new: Vec<Line> = lines.iter().map(|l| Rc::new(l.chars().collect())).collect();
        self.lines.splice(at..at, new);
        self.touch();
    }

    pub fn set_line(&mut self, i: usize, text: &str) {
        if i < self.lines.len() {
            let new: Vec<char> = text.chars().collect();
            if *self.lines[i] != new {
                self.lines[i] = Rc::new(new);
                self.touch();
            }
        }
    }

    pub fn replace_char(&mut self, p: Pos, c: char) {
        if p.line < self.lines.len()
            && p.col < self.line_len(p.line)
            && self.lines[p.line][p.col] != c
        {
            Rc::make_mut(&mut self.lines[p.line])[p.col] = c;
            self.touch();
        }
    }
}

/// Split a line into display rows of at most `cols` chars, preferring to
/// break after whitespace. Returns the start column of every row (always at
/// least `[0]`). Shared by the renderer and by `gj`/`gk`.
pub fn wrap_starts(line: &[char], cols: usize) -> Vec<usize> {
    let mut starts = vec![0];
    if cols == 0 || line.len() <= cols {
        return starts;
    }
    let mut start = 0;
    while line.len() - start > cols {
        let hard = start + cols;
        // Find the last whitespace within the row to break after.
        let mut brk = hard;
        let mut i = hard;
        while i > start + cols / 3 {
            if line[i - 1].is_whitespace() {
                brk = i;
                break;
            }
            i -= 1;
        }
        start = brk;
        starts.push(start);
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_text_changes_only_what_differs() {
        let mut b = Buffer::from_str("a\nb\nc\nd");
        let keep = b.lines[3].clone();
        b.set_text("a\nB\nB2\nd");
        assert_eq!(b.to_string(), "a\nB\nB2\nd");
        assert!(Rc::ptr_eq(&b.lines[3], &keep));
        let v = b.version();
        b.set_text("a\nB\nB2\nd");
        assert_eq!(b.version(), v);
        b.set_text("");
        assert_eq!(b.to_string(), "");
        b.set_text("x\n");
        assert_eq!(b.line_count(), 2);
        b.set_text("x\ny\nx\n");
        assert_eq!(b.to_string(), "x\ny\nx\n");
    }

    #[test]
    fn units_and_positions_round_trip() {
        let b = Buffer::from_str("a😀b\n\néx");
        for (p, u) in [
            (Pos::new(0, 0), 0),
            (Pos::new(0, 1), 1),
            (Pos::new(0, 2), 3),
            (Pos::new(0, 3), 4),
            (Pos::new(1, 0), 5),
            (Pos::new(2, 0), 6),
            (Pos::new(2, 2), 8),
        ] {
            assert_eq!(b.units_of(p), u, "{p:?}");
            assert_eq!(b.pos_of_units(u), p, "{u}");
        }
        assert_eq!(b.pos_of_units(99), Pos::new(2, 2));
        assert_eq!(b.pos_of_char(6), Pos::new(2, 1));
    }

    #[test]
    fn insert_and_delete_roundtrip() {
        let mut b = Buffer::from_str("hello\nworld");
        let end = b.insert(Pos::new(0, 5), " there\nnew");
        assert_eq!(b.to_string(), "hello there\nnew\nworld");
        assert_eq!(end, Pos::new(1, 3));
        let removed = b.delete(Pos::new(0, 5), Pos::new(1, 3));
        assert_eq!(removed, " there\nnew");
        assert_eq!(b.to_string(), "hello\nworld");
    }

    #[test]
    fn delete_line_break() {
        let mut b = Buffer::from_str("ab\ncd");
        let removed = b.delete(Pos::new(0, 2), Pos::new(0, 3));
        assert_eq!(removed, "\n");
        assert_eq!(b.to_string(), "abcd");
    }

    #[test]
    fn delete_lines_keeps_one() {
        let mut b = Buffer::from_str("a\nb");
        assert_eq!(b.delete_lines(0, 1), "a\nb\n");
        assert_eq!(b.line_count(), 1);
        assert_eq!(b.to_string(), "");
    }

    #[test]
    fn undo_redo() {
        let mut b = Buffer::from_str("abc");
        b.checkpoint(Pos::new(0, 0));
        b.insert(Pos::new(0, 3), "def");
        b.checkpoint(Pos::new(0, 5));
        b.delete(Pos::new(0, 0), Pos::new(0, 1));
        assert_eq!(b.to_string(), "bcdef");
        b.undo(Pos::default());
        assert_eq!(b.to_string(), "abcdef");
        b.undo(Pos::default());
        assert_eq!(b.to_string(), "abc");
        assert!(b.undo(Pos::default()).is_none());
        b.redo(Pos::default());
        assert_eq!(b.to_string(), "abcdef");
    }

    #[test]
    fn unicode_columns() {
        let mut b = Buffer::from_str("añb");
        b.insert(Pos::new(0, 2), "é");
        assert_eq!(b.to_string(), "añéb");
        assert_eq!(b.line_len(0), 4);
    }

    #[test]
    fn wrapping() {
        let line: Vec<char> = "aaaa bbbb cccc".chars().collect();
        assert_eq!(wrap_starts(&line, 10), vec![0, 10]);
        assert_eq!(wrap_starts(&line, 6), vec![0, 5, 10]);
        let long: Vec<char> = "x".repeat(25).chars().collect();
        assert_eq!(wrap_starts(&long, 10), vec![0, 10, 20]);
    }
}
