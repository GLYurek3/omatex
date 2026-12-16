//! The chat panel: talking with the others in a live session while
//! working, as in Overleaf's chat. See [`crate::chat`].

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use eframe::egui::{self, RichText};

use super::Workspace;
use crate::app::Shared;
use crate::chat::{Chat, Message};
use crate::livedoc::LiveDoc;
use crate::theme::Colors;

/// Messages from one person this close together share a header.
const GROUP_SECS: i64 = 5 * 60;

#[derive(Default)]
pub(super) struct ChatUi {
    pub open: bool,
    draft: String,
    /// Messages from others since the panel was last looked at.
    pub unread: usize,
    /// Put the cursor in the message box.
    focus: bool,
}

impl Workspace {
    fn chat_path(&self) -> PathBuf {
        self.project.dir.join("chat.json")
    }

    pub(super) fn load_chat(dir: &std::path::Path) -> Chat {
        Chat::load(&dir.join("chat.json"))
    }

    fn chat_save(&self, sh: &mut Shared) {
        if let Err(e) = self.chat.save(&self.chat_path()) {
            sh.toasts.error(format!("Could not save the chat: {e}"));
        }
    }

    /// Show or hide the chat.
    pub(super) fn chat_toggle(&mut self) {
        self.chat_ui.open = !self.chat_ui.open;
        if self.chat_ui.open {
            self.chat_ui.unread = 0;
            self.chat_ui.focus = true;
        }
    }

    /// Send what was typed.
    fn chat_send(&mut self, sh: &mut Shared) {
        let Some(doc) = sh
            .live
            .doc
            .clone()
            .filter(|_| self.live_attached() && sh.live.is_for(&self.project.id))
        else {
            return;
        };
        let now = chrono::Utc::now().timestamp();
        let Some(m) = Message::new(&sh.settings.display_name(), &self.chat_ui.draft, now) else {
            return;
        };
        self.chat_ui.draft.clear();
        doc.borrow_mut().chat_set(&m.id, &m.wire());
        self.chat.put(m);
        self.chat_save(sh);
        // It goes out with the frame's other changes (after the window
        // was drawn).
    }

    /// Joining or starting: everyone gets everything said before.
    pub(super) fn chat_attach(&mut self, doc: &Rc<RefCell<LiveDoc>>) {
        let keys: BTreeSet<String> = doc.borrow().chat_keys().into_iter().collect();
        let mut changed = false;
        {
            let mut d = doc.borrow_mut();
            for m in &self.chat.messages {
                if !keys.contains(&m.id) {
                    d.chat_set(&m.id, &m.wire());
                }
            }
        }
        for m in Self::chat_read(doc, &keys) {
            changed |= self.chat.put(m);
        }
        if changed {
            // An error shows the next time a message comes or goes.
            let _ = self.chat.save(&self.chat_path());
        }
    }

    fn chat_read(doc: &Rc<RefCell<LiveDoc>>, keys: &BTreeSet<String>) -> Vec<Message> {
        let d = doc.borrow();
        keys.iter()
            .filter_map(|k| Message::from_wire(k, &d.chat_get(k)?))
            .collect()
    }

    /// Messages others sent.
    pub(super) fn chat_take(
        &mut self,
        doc: &Rc<RefCell<LiveDoc>>,
        keys: &BTreeSet<String>,
        sh: &mut Shared,
    ) {
        let mut new = Vec::new();
        for m in Self::chat_read(doc, keys) {
            if self.chat.put(m.clone()) {
                new.push(m);
            }
        }
        if new.is_empty() {
            return;
        }
        self.chat_save(sh);
        if !self.chat_ui.open {
            self.chat_ui.unread += new.len();
            if let Some(m) = new.last() {
                let mut text: String = m
                    .text
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(80)
                    .collect();
                if text.chars().count() < m.text.chars().count() {
                    text.push('…');
                }
                sh.toasts.info(format!("{}: {text}", m.author));
            }
        }
    }

    /// The panel on the right edge of the window.
    pub(super) fn chat_panel(&mut self, ui: &mut egui::Ui, sh: &mut Shared, c: &Colors) {
        let live = self.live_attached() && sh.live.is_for(&self.project.id);
        let me = sh.settings.display_name();
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Chat").strong().color(c.fg));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("✖")
                    .on_hover_text("Close the chat")
                    .clicked()
                {
                    close = true;
                }
            });
        });
        ui.separator();

        // The message box sits at the bottom; the messages fill the rest.
        let mut send = false;
        egui::Panel::bottom("ws-chat-compose")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 6)))
            .show_separator_line(false)
            .show(ui, |ui| {
                if !live {
                    ui.label(
                        RichText::new(
                            "Start or join a live session (⇅ Share) to talk with the others.",
                        )
                        .small()
                        .color(c.dim),
                    );
                    return;
                }
                let id = egui::Id::unique(("ws-chat-input", &self.project.id));
                let enter = super::review_ui::plain_enter(ui, id);
                let r = ui.add(
                    egui::TextEdit::multiline(&mut self.chat_ui.draft)
                        .id(id)
                        .hint_text("Send a message to your collaborators…")
                        .char_limit(crate::chat::MAX_TEXT)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                if self.chat_ui.focus {
                    r.request_focus();
                    self.chat_ui.focus = false;
                }
                ui.label(
                    RichText::new("Enter sends · Shift+Enter: new line")
                        .small()
                        .color(c.faint),
                );
                send = enter;
            });
        if send {
            self.chat_send(sh);
            self.chat_ui.focus = true;
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.chat.messages.is_empty() {
                    ui.add_space(16.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No messages yet").color(c.dim));
                        ui.label(
                            RichText::new(
                                "What you write here reaches everyone in the live session, \
                                 and stays with the project.",
                            )
                            .small()
                            .color(c.faint),
                        );
                    });
                    return;
                }
                let width = ui.available_width();
                let mut prev: Option<&Message> = None;
                for m in &self.chat.messages {
                    let mine = m.author == me;
                    let grouped =
                        prev.is_some_and(|p| p.author == m.author && m.time - p.time < GROUP_SECS);
                    if !grouped {
                        ui.add_space(6.0);
                    }
                    let align = if mine {
                        egui::Align::Max
                    } else {
                        egui::Align::Min
                    };
                    ui.with_layout(egui::Layout::top_down(align), |ui| {
                        if !grouped {
                            let name = if mine { "You" } else { m.author.as_str() };
                            let color = if mine {
                                c.accent
                            } else {
                                crate::live::peer_color(c, &m.author)
                            };
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(name).strong().small().color(color));
                                ui.label(RichText::new(short_time(m.time)).small().color(c.faint))
                                    .on_hover_text(crate::util::local_datetime(m.time));
                            });
                        }
                        let fill = if mine {
                            c.accent.gamma_multiply(0.22)
                        } else {
                            c.raised
                        };
                        egui::Frame::new()
                            .fill(fill)
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.set_max_width((width * 0.85 - 16.0).max(60.0));
                                // Lines start on the left, in every bubble.
                                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(&m.text).color(c.fg))
                                            .wrap()
                                            .selectable(true),
                                    );
                                });
                            });
                    });
                    ui.add_space(2.0);
                    prev = Some(m);
                }
                ui.add_space(4.0);
            });
        if close {
            self.chat_ui.open = false;
        }
        // Looking at it reads everything.
        self.chat_ui.unread = 0;
    }
}

/// "14:05" today, "3 Mar, 14:05" before.
fn short_time(ts: i64) -> String {
    use chrono::TimeZone;
    let Some(t) = chrono::Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    if t.date_naive() == chrono::Local::now().date_naive() {
        t.format("%H:%M").to_string()
    } else {
        t.format("%-d %b, %H:%M").to_string()
    }
}
