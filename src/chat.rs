//! The project's chat: messages between the people working on it in a
//! live session, as in Overleaf's chat.
//!
//! Messages are never changed once sent, so everyone's copies merge by
//! putting them together: each has a random id, and they are shown in the
//! order they were written. In a live session each message is a key of its
//! own in the shared document ([`crate::livedoc::LiveDoc::chat_set`]), so
//! someone joining gets what was said before.
//!
//! The chat is kept next to `project.toml`, outside the git repository
//! (`chat.json`).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// A message is at most this many characters.
pub const MAX_TEXT: usize = 4000;
/// At most this many messages are kept (the oldest go first).
const MAX_MESSAGES: usize = 5000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    /// The name of whoever wrote it.
    pub author: String,
    pub text: String,
    /// When it was written (seconds since 1970, by the writer's clock).
    pub time: i64,
}

impl Message {
    /// A new message from `author`, or `None` when `text` is blank.
    pub fn new(author: &str, text: &str, time: i64) -> Option<Message> {
        let text = clean_text(text);
        (!text.is_empty()).then(|| Message {
            id: uuid::Uuid::new_v4().simple().to_string(),
            author: crate::collab::clean_name(author),
            text,
            time,
        })
    }

    /// As it goes into the shared document.
    pub fn wire(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// A message from the shared document: read with care, as anyone in
    /// the session may have written it.
    pub fn from_wire(key: &str, v: &str) -> Option<Message> {
        let m: Message = serde_json::from_str(v).ok()?;
        let text = clean_text(&m.text);
        (m.id == key && !m.id.is_empty() && m.id.len() <= 64 && !text.is_empty()).then(|| Message {
            author: crate::collab::clean_name(&m.author),
            text,
            ..m
        })
    }
}

/// No control characters but line breaks and tabs, no blank lines around
/// it, not too long.
fn clean_text(text: &str) -> String {
    let s: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .take(MAX_TEXT)
        .collect();
    s.trim().to_string()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    /// Oldest first.
    pub messages: Vec<Message>,
}

impl Chat {
    pub fn load(path: &Path) -> Chat {
        let mut c: Chat = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let all = std::mem::take(&mut c.messages);
        for m in all {
            c.put(m);
        }
        c
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if self.messages.is_empty() {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        crate::util::write_atomic(path, text.as_bytes()).map_err(|e| e.to_string())
    }

    pub fn has(&self, id: &str) -> bool {
        self.messages.iter().any(|m| m.id == id)
    }

    /// Add a message in its place. Returns whether it was new.
    pub fn put(&mut self, m: Message) -> bool {
        if self.has(&m.id) {
            return false;
        }
        let at = self
            .messages
            .partition_point(|x| (x.time, &x.id) <= (m.time, &m.id));
        self.messages.insert(at, m);
        if self.messages.len() > MAX_MESSAGES {
            let extra = self.messages.len() - MAX_MESSAGES;
            self.messages.drain(..extra);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_merge_in_the_order_they_were_written() {
        let mut a = Chat::default();
        let one = Message::new("Ada", "First", 10).unwrap();
        let two = Message::new("Sam", "Second", 20).unwrap();
        let three = Message::new("Ada", "Third", 30).unwrap();
        assert!(a.put(three.clone()));
        assert!(a.put(one.clone()));
        assert!(a.put(two.clone()));
        // The same message twice is kept once.
        assert!(!a.put(two.clone()));
        let texts: Vec<&str> = a.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["First", "Second", "Third"]);
    }

    #[test]
    fn blank_and_odd_messages() {
        assert!(Message::new("Ada", "  \n\t ", 1).is_none());
        let m = Message::new("  Ada\u{7} ", " hi\u{1b}[31m\nthere ", 1).unwrap();
        assert_eq!(m.author, "Ada");
        assert_eq!(m.text, "hi[31m\nthere");
        let long = Message::new("Ada", &"x".repeat(MAX_TEXT + 50), 1).unwrap();
        assert_eq!(long.text.chars().count(), MAX_TEXT);
    }

    #[test]
    fn messages_from_others_are_checked() {
        let m = Message::new("Sam", "Hello", 5).unwrap();
        assert_eq!(Message::from_wire(&m.id, &m.wire()), Some(m.clone()));
        // Under another key, or not a message at all.
        assert_eq!(Message::from_wire("other", &m.wire()), None);
        assert_eq!(Message::from_wire(&m.id, "{}"), None);
        assert_eq!(Message::from_wire(&m.id, "nonsense"), None);
        let mut blank = m.clone();
        blank.text = "   ".into();
        assert_eq!(Message::from_wire(&m.id, &blank.wire()), None);
        let mut rude = m.clone();
        rude.author = "\u{7}".repeat(3);
        assert_eq!(
            Message::from_wire(&m.id, &rude.wire()).unwrap().author,
            "Someone"
        );
    }

    #[test]
    fn the_chat_is_saved_and_an_empty_one_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.json");
        let mut c = Chat::default();
        c.save(&path).unwrap();
        assert!(!path.exists());
        c.put(Message::new("Ada", "Hi", 1).unwrap());
        c.put(Message::new("Sam", "Hello", 2).unwrap());
        c.save(&path).unwrap();
        assert_eq!(Chat::load(&path), c);
        c.messages.clear();
        c.save(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(Chat::load(&path), Chat::default());
    }
}
