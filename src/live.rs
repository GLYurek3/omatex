//! The live session as the app sees it: its state, its events and its
//! window. The network side is in [`crate::collab`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};

use crate::app::Toasts;
use crate::collab::{Cmd, Cursor, Event, Invite, Peer, Relay, Role, Session};
use crate::config::Settings;
use crate::livedoc::LiveDoc;
use crate::theme::Colors;

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Host: getting online.
    Starting,
    /// Host: open; `relay` tells whether people elsewhere can reach it.
    Open { invite: String, relay: bool },
    /// Guest: connecting to the host.
    Connecting,
    /// Guest: the host is being asked.
    Waiting,
    /// Guest: let in.
    In,
}

/// The "Join a live session" dialog.
#[derive(Default)]
pub struct JoinForm {
    pub code: String,
}

#[derive(Default)]
pub struct Live {
    session: Option<Session>,
    pub phase: Option<Phase>,
    pub peers: Vec<Peer>,
    /// Host: people asking to join.
    pub knocks: Vec<Peer>,
    /// Host: allowed guests whose copy of the project is being packed.
    pub admitting: Vec<String>,
    /// Host: allowed guests for the project window to pack the project for.
    pub to_admit: Vec<String>,
    /// The session's project (the host's; the guest's once it is made).
    pub project_id: Option<String>,
    pub project_name: String,
    pub host_name: String,
    /// The relay the session goes through (a guest's is the host's).
    pub relay: Option<Relay>,
    /// The session window is open.
    pub window: bool,
    pub join: Option<JoinForm>,
    /// Guest: the project the host sent (a change file), for the app to
    /// open.
    pub arrived: Option<Vec<u8>>,
    /// The shared document (the guest's once let in).
    pub doc: Option<Rc<RefCell<LiveDoc>>>,
    /// Others' updates not applied yet (the project window applies them
    /// after sending its own edits), with who sent them.
    incoming: Vec<(String, Vec<u8>)>,
    /// Where the others are, by key.
    pub cursors: HashMap<String, Cursor>,
    /// Our cursor as last sent, and when.
    sent_cursor: Option<(Cursor, Instant)>,
}

impl Live {
    pub fn active(&self) -> bool {
        self.session.is_some()
    }

    pub fn role(&self) -> Option<Role> {
        self.session.as_ref().map(|s| s.role)
    }

    /// Whether the session is about project `id`.
    pub fn is_for(&self, id: &str) -> bool {
        self.active() && self.project_id.as_deref() == Some(id)
    }

    /// Our own key.
    pub fn my_id(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.id.as_str())
    }

    fn waker(ctx: &egui::Context) -> Arc<dyn Fn() + Send + Sync> {
        let ctx = ctx.clone();
        Arc::new(move || ctx.request_repaint())
    }

    /// Host a session for a project.
    pub fn host_session(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        project_id: &str,
        project_name: &str,
        doc: LiveDoc,
    ) -> Result<(), String> {
        if self.active() {
            return Err("A live session is already running".into());
        }
        let name = settings.display_name();
        let relay = settings.relay();
        let s = Session::host(&relay, &name, project_name, Self::waker(ctx))?;
        doc.take_outbox();
        *self = Live {
            session: Some(s),
            phase: Some(Phase::Starting),
            project_id: Some(project_id.to_string()),
            project_name: project_name.to_string(),
            host_name: name,
            relay: Some(relay),
            window: true,
            doc: Some(Rc::new(RefCell::new(doc))),
            ..Live::default()
        };
        Ok(())
    }

    /// Others' updates since the last call are applied to the document
    /// (the host passes each on to the other guests). Errors name what went
    /// wrong with an update; the others still apply.
    pub fn apply_incoming(&mut self) -> Result<(), String> {
        let (Some(s), Some(doc)) = (&self.session, &self.doc) else {
            return Ok(());
        };
        let mut err = Ok(());
        for (from, update) in self.incoming.drain(..) {
            match doc.borrow().apply_remote(&update) {
                Ok(()) => {
                    if s.role == Role::Host {
                        s.send(Cmd::Relay {
                            update,
                            except: from,
                        });
                    }
                }
                Err(e) => err = Err(e),
            }
        }
        err
    }

    /// Whether others' updates wait to be applied.
    pub fn has_incoming(&self) -> bool {
        !self.incoming.is_empty()
    }

    /// Send the edits made here.
    pub fn flush(&self) {
        let (Some(s), Some(doc)) = (&self.session, &self.doc) else {
            return;
        };
        for u in doc.borrow().take_outbox() {
            s.send(Cmd::Update(u));
        }
    }

    /// Tell the others where our cursor is, when it moved (at most every
    /// 50 ms). Returns whether to try again soon (it was held back).
    pub fn send_cursor(&mut self, c: Cursor) -> bool {
        let Some(s) = &self.session else { return false };
        match &self.sent_cursor {
            Some((last, _)) if *last == c => false,
            Some((_, at)) if at.elapsed() < Duration::from_millis(50) => true,
            _ => {
                s.send(Cmd::Cursor(c.clone()));
                self.sent_cursor = Some((c, Instant::now()));
                false
            }
        }
    }

    /// Someone in the session, by key.
    pub fn peer(&self, id: &str) -> Option<&Peer> {
        self.peers.iter().find(|p| p.id == id)
    }

    /// Join a session with an invite code.
    pub fn join_session(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        code: &str,
    ) -> Result<(), String> {
        if self.active() {
            return Err("Leave the current live session first".into());
        }
        let invite = Invite::decode(code)?;
        let own = settings.relay();
        let s = Session::join(&own, &settings.display_name(), code, Self::waker(ctx))?;
        *self = Live {
            session: Some(s),
            phase: Some(Phase::Connecting),
            relay: Some(invite.relay_for(&own)),
            project_name: invite.project,
            host_name: invite.host,
            window: true,
            ..Live::default()
        };
        Ok(())
    }

    /// Leave (guest) or end (host) the session. Returns what to tell the
    /// user, if a session was running.
    pub fn end(&mut self) -> Option<&'static str> {
        let s = self.session.take()?;
        let msg = match s.role {
            Role::Host => "You ended the live session",
            Role::Guest => "You left the live session",
        };
        s.send(Cmd::End);
        drop(s);
        *self = Live::default();
        Some(msg)
    }

    /// Host: the project was packed for guest `id` (or could not be).
    pub fn admit_ready(&mut self, id: &str, project: Result<Vec<u8>, String>, toasts: &mut Toasts) {
        self.admitting.retain(|a| a != id);
        let (Some(s), Some(doc)) = (&self.session, &self.doc) else {
            return;
        };
        let name = self
            .knocks
            .iter()
            .find(|k| k.id == id)
            .map(|k| k.name.clone())
            .unwrap_or_default();
        self.knocks.retain(|k| k.id != id);
        match project {
            Ok(project) => s.send(Cmd::Admit {
                id: id.to_string(),
                project,
                // Everything up to now. What comes after is sent to the
                // new guest too, as the Admit goes out first.
                state: doc.borrow().state(),
            }),
            Err(e) => {
                toasts.error(format!("Could not send the project to {name}: {e}"));
                s.send(Cmd::Refuse { id: id.to_string() });
            }
        }
    }

    /// Handle what the network said since the last frame.
    pub fn poll(&mut self, toasts: &mut Toasts) {
        let Some(s) = &self.session else { return };
        let events = s.poll();
        for e in events {
            match e {
                Event::Ready { invite, relay } => self.phase = Some(Phase::Open { invite, relay }),
                Event::Knock(p) => {
                    toasts.info(format!("{} wants to join your live session", p.name));
                    self.knocks.push(p);
                    self.window = true;
                }
                Event::KnockGone(id) => {
                    self.knocks.retain(|k| k.id != id);
                    self.admitting.retain(|a| *a != id);
                    self.to_admit.retain(|a| *a != id);
                }
                Event::Waiting => self.phase = Some(Phase::Waiting),
                Event::Welcome { project, state } => match LiveDoc::from_state(&state) {
                    Ok(doc) => {
                        self.phase = Some(Phase::In);
                        self.arrived = Some(project);
                        self.doc = Some(Rc::new(RefCell::new(doc)));
                    }
                    Err(e) => {
                        toasts.error(format!("The shared project could not be read: {e}"));
                        self.end();
                        return;
                    }
                },
                Event::Update { from, update } => self.incoming.push((from, update)),
                Event::Cursor(c) => {
                    if c.path.is_some() {
                        self.cursors.insert(c.from.clone(), c);
                    } else {
                        self.cursors.remove(&c.from);
                    }
                }
                Event::Peers(list) => {
                    let me = self.my_id().map(str::to_string);
                    let was: Vec<String> = self.peers.iter().map(|p| p.id.clone()).collect();
                    // Name arrivals and departures, except our own.
                    if !was.is_empty() {
                        for p in list.iter().filter(|p| !was.contains(&p.id)) {
                            if Some(&p.id) != me.as_ref() {
                                toasts.info(format!("{} joined the live session", p.name));
                            }
                        }
                        for p in self
                            .peers
                            .iter()
                            .filter(|p| !list.iter().any(|q| q.id == p.id))
                        {
                            toasts.info(format!("{} left the live session", p.name));
                        }
                    }
                    self.cursors
                        .retain(|id, _| list.iter().any(|p| p.id == *id));
                    self.peers = list;
                }
                Event::Ended(reason) => {
                    toasts.info(reason);
                    self.session = None;
                    *self = Live::default();
                    return;
                }
            }
        }
    }

    // ------------------------------------------------------------------ UI

    /// The session window and the join dialog.
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        c: &Colors,
        settings: &Settings,
        toasts: &mut Toasts,
    ) {
        self.join_dialog(ctx, c, settings, toasts);
        if !self.active() || !self.window {
            return;
        }
        let mut open = true;
        let mut end = false;
        egui::Window::new("Live session")
            .id(egui::Id::unique("live-session"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(380.0)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-12.0, 48.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                end = self.window_body(ui, c);
            });
        if !open {
            self.window = false;
        }
        if end && let Some(msg) = self.end() {
            toasts.info(msg);
        }
    }

    /// Returns whether to end or leave the session.
    fn window_body(&mut self, ui: &mut egui::Ui, c: &Colors) -> bool {
        let host = self.role() == Some(Role::Host);
        match &self.phase {
            Some(Phase::Starting) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Opening the session…");
                });
            }
            Some(Phase::Open { invite, relay }) => {
                ui.label(format!(
                    "\"{}\" is open for live editing.",
                    self.project_name
                ));
                ui.label(
                    RichText::new("Send this invite code to the people you want to work with:")
                        .color(c.dim),
                );
                let mut shown = invite.clone();
                ui.add(
                    egui::TextEdit::multiline(&mut shown)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .interactive(false),
                );
                ui.horizontal(|ui| {
                    if ui.button("Copy code").clicked() {
                        crate::editor::view::write_clipboard(ui.ctx(), invite.clone());
                    }
                    ui.label(
                        RichText::new("You decide who comes in.")
                            .small()
                            .color(c.faint),
                    );
                });
                if !relay {
                    let text = if self.relay == Some(Relay::Off) {
                        "No relay is in use (see Settings → Working with others), so only people on your network can join."
                    } else {
                        "The relay could not be reached, so only people on your network can join. Check the relay in Settings → Working with others."
                    };
                    ui.label(RichText::new(text).small().color(c.warning));
                } else if let Some(Relay::Custom(url)) = &self.relay {
                    ui.label(
                        RichText::new(format!(
                            "The code tells the others' OmaTeX to use your relay ({}) to find you.",
                            url.trim()
                        ))
                        .small()
                        .color(c.faint),
                    );
                }
            }
            Some(Phase::Connecting) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Connecting to {}'s session…", self.host_name));
                });
            }
            Some(Phase::Waiting) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Waiting for {} to let you in…", self.host_name));
                });
            }
            Some(Phase::In) => {
                ui.label(format!(
                    "In {}'s session for \"{}\".",
                    self.host_name, self.project_name
                ));
                let note = match &self.relay {
                    Some(Relay::Custom(url)) => Some(format!(
                        "Through {}'s relay ({}), as their invite said.",
                        self.host_name,
                        url.trim()
                    )),
                    Some(Relay::Off) => Some("Without a relay, as the host's invite said.".into()),
                    _ => None,
                };
                if let Some(note) = note {
                    ui.label(RichText::new(note).small().color(c.faint));
                }
            }
            None => {}
        }

        if host && !self.knocks.is_empty() {
            ui.separator();
            let mut allow = None;
            let mut deny = None;
            for k in &self.knocks {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&k.name).strong());
                    ui.label(RichText::new(k.short_id()).monospace().small().color(c.faint))
                        .on_hover_text("The start of their key. The same person shows the same letters each time they join.");
                    ui.label("wants to join");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.admitting.contains(&k.id) {
                            ui.spinner();
                            ui.label(RichText::new("Sending the project…").small().color(c.dim));
                        } else {
                            if ui.button("Deny").clicked() {
                                deny = Some(k.id.clone());
                            }
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("Allow").color(c.on_accent))
                                        .fill(c.accent),
                                )
                                .clicked()
                            {
                                allow = Some(k.id.clone());
                            }
                        }
                    });
                });
            }
            if let Some(id) = allow {
                self.admitting.push(id.clone());
                self.to_admit.push(id);
            }
            if let Some(id) = deny {
                self.knocks.retain(|k| k.id != id);
                if let Some(s) = &self.session {
                    s.send(Cmd::Refuse { id });
                }
            }
        }

        if !self.peers.is_empty() {
            ui.separator();
            ui.label(
                RichText::new(format!("In the session ({})", self.peers.len()))
                    .small()
                    .color(c.dim),
            );
            let me = self.my_id().map(str::to_string);
            let mut remove = None;
            for p in &self.peers {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(peer_color(c, &p.id)));
                    ui.label(&p.name);
                    let mut tags = Vec::new();
                    if Some(&p.id) == me.as_ref() {
                        tags.push("you");
                    }
                    if p.host {
                        tags.push("host");
                    }
                    if !tags.is_empty() {
                        ui.label(RichText::new(tags.join(", ")).small().color(c.faint));
                    }
                    if host && !p.host {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Remove").clicked() {
                                remove = Some(p.id.clone());
                            }
                        });
                    }
                });
            }
            if let (Some(id), Some(s)) = (remove, &self.session) {
                s.send(Cmd::Remove { id });
            }
        }

        ui.separator();
        let label = if host { "End session" } else { "Leave session" };
        ui.button(label).clicked()
    }

    fn join_dialog(
        &mut self,
        ctx: &egui::Context,
        c: &Colors,
        settings: &Settings,
        toasts: &mut Toasts,
    ) {
        let Some(form) = &mut self.join else { return };
        let mut close = false;
        let mut go = false;
        let parsed = Invite::decode(&form.code);
        let modal = egui::Modal::new(egui::Id::unique("live-join")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Join a live session");
            ui.label(RichText::new("Paste the invite code the host sent you.").color(c.dim));
            let r = ui.add(
                egui::TextEdit::multiline(&mut form.code)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("omatex-live:…")
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
            r.request_focus();
            match (&parsed, form.code.trim().is_empty()) {
                (_, true) => {}
                (Ok(inv), _) => {
                    ui.label(format!("\"{}\", hosted by {}", inv.project, inv.host));
                    if let Some(note) = relay_note(inv, &settings.relay()) {
                        ui.label(RichText::new(note).small().color(c.dim));
                    }
                }
                (Err(e), _) => {
                    ui.label(RichText::new(e).small().color(c.warning));
                }
            }
            ui.label(
                RichText::new(format!(
                    "You join as {}. The host lets you in, then their project opens here.",
                    settings.display_name()
                ))
                .small()
                .color(c.faint),
            );
            ui.horizontal(|ui| {
                let btn =
                    egui::Button::new(RichText::new("Join").color(c.on_accent)).fill(c.accent);
                if ui.add_enabled(parsed.is_ok(), btn).clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if ui
                    .button("Paste")
                    .on_hover_text("Paste the code from the clipboard")
                    .clicked()
                    && let Some(t) = crate::editor::view::read_clipboard()
                {
                    form.code = t;
                }
            });
        });
        if modal.should_close() {
            close = true;
        }
        if go {
            let code = form.code.clone();
            self.join = None;
            if let Err(e) = self.join_session(ctx, settings, &code) {
                toasts.error(e);
            }
        } else if close {
            self.join = None;
        }
    }
}

/// What joining with `inv` does about the relay, when it is not the
/// user's own.
fn relay_note(inv: &Invite, own: &Relay) -> Option<String> {
    let theirs = inv.relay.as_ref()?;
    if theirs == own {
        return None;
    }
    Some(match theirs {
        Relay::Custom(url) => format!(
            "{} runs their own relay ({}). OmaTeX uses it for this session to find them; your settings stay as they are.",
            inv.host,
            url.trim()
        ),
        Relay::Public => format!(
            "{} uses iroh's public relays, so this session does too; your settings stay as they are.",
            inv.host
        ),
        Relay::Off => format!(
            "{} uses no relay: you can join only from the same network.",
            inv.host
        ),
    })
}

/// A steady color per person, from their key.
pub fn peer_color(c: &Colors, id: &str) -> egui::Color32 {
    let palette = [
        c.accent,
        c.syn_math,
        c.syn_env,
        c.syn_command,
        c.syn_brace,
        c.syn_special,
        c.syn_section,
        c.warning,
    ];
    let h = id
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    palette[(h as usize) % palette.len()]
}
