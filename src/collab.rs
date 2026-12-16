//! Live sessions: OmaTeX windows connected over the internet, without a
//! server of our own.
//!
//! One person **hosts**: their OmaTeX makes an [iroh] endpoint and an
//! invite code holding its address and a random secret. **Guests** connect
//! with the code; a wrong secret is refused without asking the host. For
//! the rest, the host sees a knock and allows or refuses it. An allowed
//! guest is sent the project as a change file (see [`crate::share`]).
//!
//! Connections are end-to-end encrypted QUIC. When two computers cannot
//! reach each other directly, iroh passes the (still encrypted) traffic
//! through a relay: iroh's public ones, one of the user's own, or none
//! (then only computers on the same network can connect).
//!
//! The network runs on a small tokio runtime of its own; the UI talks to it
//! through [`Session::send`] and [`Session::poll`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl, Watcher};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The protocol, as named in the connection handshake.
pub const ALPN: &[u8] = b"omatex/live/1";
/// Messages carry this; another version is refused with a clear reason.
const VERSION: u32 = 2;
const INVITE_PREFIX: &str = "omatex-live:";
/// A message (not the project) is at most this large.
const MAX_MSG: usize = 1 << 20;
/// The project sent to a guest is at most this large.
const MAX_PROJECT: u64 = 1 << 30;
const NAME_MAX: usize = 40;

/// Which relay helps computers that cannot reach each other directly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relay {
    /// iroh's free public relays.
    Public,
    /// A relay the user runs (its URL).
    Custom(String),
    /// None: only computers on the same network can connect.
    Off,
}

impl Relay {
    fn mode(&self) -> Result<RelayMode, String> {
        Ok(match self {
            Relay::Public => RelayMode::Default,
            Relay::Off => RelayMode::Disabled,
            Relay::Custom(url) => {
                let url: RelayUrl = url
                    .trim()
                    .parse()
                    .map_err(|_| format!("\"{url}\" is not a relay address (https://…)"))?;
                RelayMode::custom([url])
            }
        })
    }
}

/// Someone in a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    /// Their endpoint's public key: who they are, as far as the network is
    /// concerned.
    pub id: String,
    /// The name they gave (not checked).
    pub name: String,
    pub host: bool,
}

impl Peer {
    /// A few characters of the key, to tell people with one name apart.
    pub fn short_id(&self) -> String {
        self.id.chars().take(6).collect()
    }
}

/// A name as others see it: one line, no control characters, not too long.
pub fn clean_name(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX)
        .collect();
    let s = s.trim();
    if s.is_empty() {
        "Someone".into()
    } else {
        s.to_string()
    }
}

// ------------------------------------------------------------------ invites

/// What an invite code holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Invite {
    pub v: u32,
    pub addr: EndpointAddr,
    pub secret: String,
    /// The project's and the host's names, to show before joining.
    pub project: String,
    pub host: String,
    /// The host's relay, which guests use too, to find the host (codes
    /// from before this was added have none: guests use their own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<Relay>,
}

impl Invite {
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        format!(
            "{INVITE_PREFIX}{}",
            data_encoding::BASE64URL_NOPAD.encode(&json)
        )
    }

    /// Read a code as pasted: spaces and line breaks (from chat apps)
    /// are ignored.
    pub fn decode(code: &str) -> Result<Invite, String> {
        let bad =
            || "That is not an OmaTeX invite code. Copy the whole code and try again.".to_string();
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        let body = code.strip_prefix(INVITE_PREFIX).ok_or_else(bad)?;
        let json = data_encoding::BASE64URL_NOPAD
            .decode(body.as_bytes())
            .map_err(|_| bad())?;
        let inv: Invite = serde_json::from_slice(&json).map_err(|_| bad())?;
        if inv.v > VERSION {
            return Err("This invite is from a newer OmaTeX. Update OmaTeX to join.".into());
        }
        if let Some(r) = &inv.relay
            && r.mode().is_err()
        {
            return Err("This invite names a relay that is not a valid address.".into());
        }
        Ok(inv)
    }

    /// The relay to join with: the host's, so the host can be found
    /// (`own` for codes that do not say).
    pub fn relay_for(&self, own: &Relay) -> Relay {
        self.relay.clone().unwrap_or_else(|| own.clone())
    }
}

/// A random secret for an invite.
fn new_secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Compare secrets without stopping at the first difference.
fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

// ------------------------------------------------------------------ wire

/// Frames: a 4-byte big-endian length, a kind byte, then the payload.
mod kind {
    /// A [`super::Wire`] message (JSON).
    pub const MSG: u8 = 0;
    /// An update to the shared document.
    pub const UPDATE: u8 = 1;
    /// Where someone's cursor is (JSON [`super::Cursor`]).
    pub const CURSOR: u8 = 2;
    /// The project for a guest let in (a change file).
    pub const PROJECT: u8 = 3;
    /// The shared document's full state for a guest let in.
    pub const STATE: u8 = 4;
}

fn max_len(kind: u8) -> usize {
    match kind {
        kind::MSG => MAX_MSG,
        kind::UPDATE => 64 << 20,
        kind::CURSOR => 64 << 10,
        kind::PROJECT => MAX_PROJECT as usize,
        kind::STATE => 512 << 20,
        _ => 0,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Wire {
    /// Guest → host, first.
    Hello {
        version: u32,
        name: String,
        secret: String,
    },
    /// Host → guest: the host is asked.
    Wait,
    /// Host → guest: allowed. The project and the document's state follow.
    Welcome { peers: Vec<Peer> },
    /// Host → guest: not allowed (then the connection closes).
    Refuse { reason: String },
    /// Host → guests: who is in the session now.
    Peers { peers: Vec<Peer> },
    /// Either way: leaving, or the session ends.
    Bye { reason: String },
}

/// Where someone is: a file, and anchors (see [`crate::livedoc::Anchor`])
/// for the cursor and the selection's ends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    /// Whose (filled in by the host).
    #[serde(default)]
    pub from: String,
    pub path: Option<String>,
    #[serde(default)]
    pub head: Vec<u8>,
    #[serde(default)]
    pub sel: Option<(Vec<u8>, Vec<u8>)>,
}

fn raw(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    out
}

fn frame(msg: &Wire) -> Vec<u8> {
    raw(kind::MSG, &serde_json::to_vec(msg).unwrap_or_default())
}

fn cursor_frame(c: &Cursor) -> Vec<u8> {
    raw(kind::CURSOR, &serde_json::to_vec(c).unwrap_or_default())
}

async fn read_frame(recv: &mut RecvStream) -> Result<(u8, Vec<u8>), String> {
    let mut head = [0u8; 5];
    recv.read_exact(&mut head)
        .await
        .map_err(|e| e.to_string())?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if len > max_len(head[4]) {
        return Err("frame too large or of an unknown kind".into());
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
    Ok((head[4], buf))
}

/// A frame that must be a message (the handshake).
async fn read_msg(recv: &mut RecvStream) -> Result<Wire, String> {
    match read_frame(recv).await? {
        (kind::MSG, b) => serde_json::from_slice(&b).map_err(|e| e.to_string()),
        _ => Err("expected a message".into()),
    }
}

async fn write_msg(send: &mut SendStream, msg: &Wire) -> Result<(), String> {
    send.write_all(&frame(msg)).await.map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ the session

/// UI → network.
#[derive(Debug)]
pub enum Cmd {
    /// Host: let a knocking guest in, sending them the project (a change
    /// file) and the shared document's state.
    Admit {
        id: String,
        project: Vec<u8>,
        state: Vec<u8>,
    },
    /// Host: turn a knocking guest away.
    Refuse { id: String },
    /// Host: send a guest out of the session.
    Remove { id: String },
    /// An update made here: the host sends it to every guest, a guest to
    /// the host.
    Update(Vec<u8>),
    /// Host: pass a guest's update on to the other guests.
    Relay { update: Vec<u8>, except: String },
    /// Where our cursor is now.
    Cursor(Cursor),
    /// Leave (a guest) or end the session (the host).
    End,
}

/// Network → UI.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Host: the session is open. `relay`: reachable over the internet
    /// (otherwise only on the same network).
    Ready { invite: String, relay: bool },
    /// Host: someone with the code asks to join.
    Knock(Peer),
    /// Host: a knocking guest gave up before being let in.
    KnockGone(String),
    /// Guest: connected; the host is being asked.
    Waiting,
    /// Guest: let in, with the project (a change file) and the shared
    /// document's state.
    Welcome { project: Vec<u8>, state: Vec<u8> },
    /// Who is in the session now (the host included).
    Peers(Vec<Peer>),
    /// An update to the shared document, from `from` (a guest, for the
    /// host to relay; the host for a guest).
    Update { from: String, update: Vec<u8> },
    /// Where someone's cursor is.
    Cursor(Cursor),
    /// The session is over for us.
    Ended(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Host,
    Guest,
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// Events to the UI, waking it for each.
#[derive(Clone)]
struct Events {
    tx: std::sync::mpsc::Sender<Event>,
    wake: Waker,
}

impl Events {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        (self.wake)();
    }
}

/// A live session, hosted or joined.
pub struct Session {
    pub role: Role,
    /// Our own key (see [`Peer::id`]).
    pub id: String,
    cmds: UnboundedSender<Cmd>,
    events: std::sync::mpsc::Receiver<Event>,
    rt: Option<tokio::runtime::Runtime>,
}

impl Session {
    /// Host a session for `project`. Events start with [`Event::Ready`].
    pub fn host(relay: &Relay, name: &str, project: &str, wake: Waker) -> Result<Session, String> {
        let mode = relay.mode()?;
        let relay = relay.clone();
        let me_name = clean_name(name);
        let project = project.to_string();
        Self::start(Role::Host, mode, wake, move |ep, cmds, ev| {
            host_main(ep, cmds, ev, me_name, project, relay)
        })
    }

    /// Join with an invite code, through the relay the code names (`own`
    /// when it names none). Events start with [`Event::Waiting`] or
    /// [`Event::Ended`].
    pub fn join(own: &Relay, name: &str, code: &str, wake: Waker) -> Result<Session, String> {
        let invite = Invite::decode(code)?;
        let mode = invite.relay_for(own).mode()?;
        let name = clean_name(name);
        Self::start(Role::Guest, mode, wake, move |ep, cmds, ev| {
            guest_main(ep, cmds, ev, name, invite)
        })
    }

    fn start<F, Fut>(role: Role, mode: RelayMode, wake: Waker, main: F) -> Result<Session, String>
    where
        F: FnOnce(Endpoint, UnboundedReceiver<Cmd>, Events) -> Fut,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("omatex-live")
            .enable_all()
            .build()
            .map_err(|e| format!("Could not start the network: {e}"))?;
        let mut b = Endpoint::builder(presets::Minimal).relay_mode(mode);
        if role == Role::Host {
            b = b.alpns(vec![ALPN.to_vec()]);
        }
        let ep = rt
            .block_on(b.bind())
            .map_err(|e| format!("Could not start the network: {e}"))?;
        let id = ep.id().to_string();
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        let events = Events { tx: ev_tx, wake };
        rt.spawn(main(ep, cmd_rx, events));
        Ok(Session {
            role,
            id,
            cmds: cmd_tx,
            events: ev_rx,
            rt: Some(rt),
        })
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }

    /// Events since the last call.
    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.cmds.send(Cmd::End);
        // Let goodbyes go out without holding up the window.
        if let Some(rt) = self.rt.take() {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(800));
                rt.shutdown_timeout(Duration::from_secs(2));
            });
        }
    }
}

// ------------------------------------------------------------------ host

/// What a guest's connection task tells the host's main task.
enum FromGuest {
    Knock(Peer, UnboundedSender<Out>),
    Update(String, Vec<u8>),
    Cursor(String, Cursor),
    Gone(String),
}

/// What the host's main task tells a guest's connection task.
enum Out {
    Frame(Vec<u8>),
    /// A last message; then the connection closes.
    Last(Vec<u8>),
}

struct Guest {
    peer: Peer,
    out: UnboundedSender<Out>,
}

async fn host_main(
    ep: Endpoint,
    mut cmds: UnboundedReceiver<Cmd>,
    ev: Events,
    name: String,
    project: String,
    relay: Relay,
) {
    let online = if relay != Relay::Off {
        tokio::time::timeout(Duration::from_secs(10), ep.online())
            .await
            .is_ok()
    } else {
        wait_for_addresses(&ep).await;
        false
    };
    let me = Peer {
        id: ep.id().to_string(),
        name: name.clone(),
        host: true,
    };
    let secret = new_secret();
    let invite = Invite {
        v: VERSION,
        addr: ep.addr(),
        secret: secret.clone(),
        project,
        host: name,
        relay: Some(relay),
    };
    ev.send(Event::Ready {
        invite: invite.encode(),
        relay: online,
    });
    ev.send(Event::Peers(vec![me.clone()]));

    let (from_tx, mut from_rx) = unbounded_channel::<FromGuest>();
    let mut knocking: HashMap<String, Guest> = HashMap::new();
    let mut guests: Vec<Guest> = Vec::new();
    let peers = |guests: &[Guest]| -> Vec<Peer> {
        std::iter::once(me.clone())
            .chain(guests.iter().map(|g| g.peer.clone()))
            .collect()
    };
    let broadcast = |guests: &[Guest], ev: &Events| {
        let list = peers(guests);
        let f = frame(&Wire::Peers {
            peers: list.clone(),
        });
        for g in guests {
            let _ = g.out.send(Out::Frame(f.clone()));
        }
        ev.send(Event::Peers(list));
    };
    let send_all = |guests: &[Guest], f: Vec<u8>, except: Option<&str>| {
        for g in guests.iter().filter(|g| Some(g.peer.id.as_str()) != except) {
            let _ = g.out.send(Out::Frame(f.clone()));
        }
    };

    loop {
        tokio::select! {
            incoming = ep.accept() => {
                let Some(incoming) = incoming else { break };
                let tx = from_tx.clone();
                let secret = secret.clone();
                tokio::spawn(async move {
                    if let Ok(conn) = incoming.await {
                        serve_guest(conn, secret, tx).await;
                    }
                });
            }
            msg = from_rx.recv() => match msg {
                Some(FromGuest::Knock(peer, out)) => {
                    let taken = knocking.contains_key(&peer.id)
                        || guests.iter().any(|g| g.peer.id == peer.id)
                        || peer.id == me.id;
                    if taken {
                        let _ = out.send(Out::Last(frame(&Wire::Refuse {
                            reason: "You are already in this session.".into(),
                        })));
                    } else {
                        ev.send(Event::Knock(peer.clone()));
                        knocking.insert(peer.id.clone(), Guest { peer, out });
                    }
                }
                // Only guests let in may change the project.
                Some(FromGuest::Update(id, update)) => {
                    if guests.iter().any(|g| g.peer.id == id) {
                        ev.send(Event::Update { from: id, update });
                    }
                }
                Some(FromGuest::Cursor(id, mut c)) => {
                    if guests.iter().any(|g| g.peer.id == id) {
                        c.from = id;
                        send_all(&guests, cursor_frame(&c), Some(&c.from));
                        ev.send(Event::Cursor(c));
                    }
                }
                Some(FromGuest::Gone(id)) => {
                    if knocking.remove(&id).is_some() {
                        ev.send(Event::KnockGone(id));
                    } else if let Some(i) = guests.iter().position(|g| g.peer.id == id) {
                        guests.remove(i);
                        broadcast(&guests, &ev);
                    }
                }
                None => {}
            },
            cmd = cmds.recv() => match cmd {
                Some(Cmd::Admit { id, project, state }) => {
                    if let Some(g) = knocking.remove(&id) {
                        guests.push(g);
                        let list = peers(&guests);
                        let g = guests.last().unwrap();
                        let _ = g.out.send(Out::Frame(frame(&Wire::Welcome { peers: list })));
                        let _ = g.out.send(Out::Frame(raw(kind::PROJECT, &project)));
                        let _ = g.out.send(Out::Frame(raw(kind::STATE, &state)));
                        broadcast(&guests, &ev);
                    }
                }
                Some(Cmd::Refuse { id }) => {
                    if let Some(g) = knocking.remove(&id) {
                        let _ = g.out.send(Out::Last(frame(&Wire::Refuse {
                            reason: "The host did not let you in.".into(),
                        })));
                    }
                }
                Some(Cmd::Remove { id }) => {
                    if let Some(i) = guests.iter().position(|g| g.peer.id == id) {
                        let g = guests.remove(i);
                        let _ = g.out.send(Out::Last(frame(&Wire::Bye {
                            reason: "The host removed you from the session.".into(),
                        })));
                        broadcast(&guests, &ev);
                    }
                }
                Some(Cmd::Update(u)) => send_all(&guests, raw(kind::UPDATE, &u), None),
                Some(Cmd::Relay { update, except }) => {
                    send_all(&guests, raw(kind::UPDATE, &update), Some(&except));
                }
                Some(Cmd::Cursor(mut c)) => {
                    c.from = me.id.clone();
                    send_all(&guests, cursor_frame(&c), None);
                }
                Some(Cmd::End) | None => {
                    let bye = frame(&Wire::Bye {
                        reason: "The host ended the session.".into(),
                    });
                    for g in guests.iter().chain(knocking.values()) {
                        let _ = g.out.send(Out::Last(bye.clone()));
                    }
                    // Give the goodbyes a moment to go out.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    break;
                }
            },
        }
    }
    ev.send(Event::Ended("The session has ended.".into()));
    ep.close().await;
}

/// Without a relay the invite needs this computer's own addresses, which
/// appear shortly after binding.
async fn wait_for_addresses(ep: &Endpoint) {
    let mut w = ep.watch_addr();
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if w.get().ip_addrs().next().is_some() {
                return;
            }
            if w.updated().await.is_err() {
                return;
            }
        }
    })
    .await;
}

/// One guest's connection, from their hello to their goodbye.
async fn serve_guest(conn: Connection, secret: String, to_host: UnboundedSender<FromGuest>) {
    let id = conn.remote_id().to_string();
    let opened = tokio::time::timeout(Duration::from_secs(15), conn.accept_bi()).await;
    let Ok(Ok((mut send, mut recv))) = opened else {
        return;
    };
    let hello = tokio::time::timeout(Duration::from_secs(15), read_msg(&mut recv)).await;
    let name = match hello {
        Ok(Ok(Wire::Hello {
            version,
            name,
            secret: s,
        })) => {
            if version != VERSION {
                refuse(
                    &conn,
                    &mut send,
                    "You and the host use different OmaTeX versions. Update both and try again.",
                )
                .await;
                return;
            }
            if !same_secret(&s, &secret) {
                refuse(
                    &conn,
                    &mut send,
                    "This invite is not valid any more. Ask the host for a new one.",
                )
                .await;
                return;
            }
            clean_name(&name)
        }
        _ => {
            conn.close(1u32.into(), b"bad hello");
            return;
        }
    };
    let (out_tx, mut out_rx) = unbounded_channel::<Out>();
    let peer = Peer {
        id: id.clone(),
        name,
        host: false,
    };
    if write_msg(&mut send, &Wire::Wait).await.is_err()
        || to_host.send(FromGuest::Knock(peer, out_tx)).is_err()
    {
        return;
    }
    let writer = async {
        while let Some(out) = out_rx.recv().await {
            match out {
                Out::Frame(f) => {
                    if send.write_all(&f).await.is_err() {
                        return;
                    }
                }
                Out::Last(f) => {
                    let _ = send.write_all(&f).await;
                    let _ = send.finish();
                    // The guest closes once it has read it.
                    let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
                    return;
                }
            }
        }
    };
    let reader = async {
        loop {
            match read_frame(&mut recv).await {
                Err(_) => return,
                Ok((kind::UPDATE, u)) => {
                    let _ = to_host.send(FromGuest::Update(id.clone(), u));
                }
                Ok((kind::CURSOR, c)) => {
                    if let Ok(c) = serde_json::from_slice::<Cursor>(&c) {
                        let _ = to_host.send(FromGuest::Cursor(id.clone(), c));
                    }
                }
                Ok((kind::MSG, m)) => {
                    if let Ok(Wire::Bye { .. }) = serde_json::from_slice::<Wire>(&m) {
                        return;
                    }
                }
                Ok(_) => {}
            }
        }
    };
    tokio::select! {
        _ = writer => {}
        _ = reader => {}
    }
    conn.close(0u32.into(), b"bye");
    let _ = to_host.send(FromGuest::Gone(id));
}

async fn refuse(conn: &Connection, send: &mut SendStream, reason: &str) {
    let _ = write_msg(
        send,
        &Wire::Refuse {
            reason: reason.into(),
        },
    )
    .await;
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(5), conn.closed()).await;
}

// ------------------------------------------------------------------ guest

/// What the guest's reader task passes on.
enum FromHost {
    Msg(Wire),
    Welcome { project: Vec<u8>, state: Vec<u8> },
    Update(Vec<u8>),
    Cursor(Cursor),
    Lost,
}

async fn guest_main(
    ep: Endpoint,
    mut cmds: UnboundedReceiver<Cmd>,
    ev: Events,
    name: String,
    invite: Invite,
) {
    let host_id = invite.addr.id.to_string();
    let connected = tokio::time::timeout(
        Duration::from_secs(30),
        ep.connect(invite.addr.clone(), ALPN),
    )
    .await;
    let conn = match connected {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            ev.send(Event::Ended(format!(
                "Could not reach {}'s session ({e}). It may have ended, or the network is blocking it.",
                invite.host
            )));
            ep.close().await;
            return;
        }
        Err(_) => {
            ev.send(Event::Ended(format!(
                "Could not reach {}'s session in time. It may have ended, or the network is blocking it.",
                invite.host
            )));
            ep.close().await;
            return;
        }
    };
    let Ok((mut send, mut recv)) = conn.open_bi().await else {
        ev.send(Event::Ended("Lost the connection to the host.".into()));
        ep.close().await;
        return;
    };
    let hello = Wire::Hello {
        version: VERSION,
        name,
        secret: invite.secret.clone(),
    };
    if write_msg(&mut send, &hello).await.is_err() {
        ev.send(Event::Ended("Lost the connection to the host.".into()));
        ep.close().await;
        return;
    }
    // Reading runs on its own, so a frame is never cut off halfway.
    let (in_tx, mut in_rx) = unbounded_channel::<FromHost>();
    tokio::spawn(async move {
        let mut project = None;
        loop {
            let msg = match read_frame(&mut recv).await {
                Ok((kind::MSG, m)) => match serde_json::from_slice::<Wire>(&m) {
                    Ok(w) => FromHost::Msg(w),
                    Err(_) => continue,
                },
                Ok((kind::UPDATE, u)) => FromHost::Update(u),
                Ok((kind::CURSOR, c)) => match serde_json::from_slice::<Cursor>(&c) {
                    Ok(c) => FromHost::Cursor(c),
                    Err(_) => continue,
                },
                Ok((kind::PROJECT, p)) => {
                    project = Some(p);
                    continue;
                }
                Ok((kind::STATE, state)) => match project.take() {
                    Some(project) => FromHost::Welcome { project, state },
                    None => FromHost::Lost,
                },
                Ok(_) => continue,
                Err(_) => FromHost::Lost,
            };
            let lost = matches!(msg, FromHost::Lost);
            if in_tx.send(msg).is_err() || lost {
                return;
            }
        }
    });
    loop {
        tokio::select! {
            msg = in_rx.recv() => match msg {
                Some(FromHost::Msg(Wire::Wait)) => ev.send(Event::Waiting),
                Some(FromHost::Msg(Wire::Welcome { peers } | Wire::Peers { peers })) => {
                    ev.send(Event::Peers(peers));
                }
                Some(FromHost::Welcome { project, state }) => {
                    ev.send(Event::Welcome { project, state });
                }
                Some(FromHost::Update(update)) => ev.send(Event::Update {
                    from: host_id.clone(),
                    update,
                }),
                Some(FromHost::Cursor(c)) => ev.send(Event::Cursor(c)),
                Some(FromHost::Msg(Wire::Refuse { reason } | Wire::Bye { reason })) => {
                    ev.send(Event::Ended(reason));
                    break;
                }
                Some(FromHost::Msg(_)) => {}
                Some(FromHost::Lost) | None => {
                    ev.send(Event::Ended("Lost the connection to the host.".into()));
                    break;
                }
            },
            cmd = cmds.recv() => match cmd {
                Some(Cmd::Update(u)) => {
                    if send.write_all(&raw(kind::UPDATE, &u)).await.is_err() {
                        ev.send(Event::Ended("Lost the connection to the host.".into()));
                        break;
                    }
                }
                Some(Cmd::Cursor(c)) => {
                    let _ = send.write_all(&cursor_frame(&c)).await;
                }
                Some(Cmd::End) | None => {
                    let _ = write_msg(&mut send, &Wire::Bye { reason: "left".into() }).await;
                    let _ = send.finish();
                    let _ = tokio::time::timeout(Duration::from_millis(500), send.stopped()).await;
                    ev.send(Event::Ended("You left the session.".into()));
                    break;
                }
                Some(_) => {}
            },
        }
    }
    conn.close(0u32.into(), b"bye");
    ep.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waker() -> Waker {
        Arc::new(|| {})
    }

    /// Wait for an event matching `f`, returning it and what came before.
    fn wait_for(s: &Session, what: &str, f: impl Fn(&Event) -> bool) -> Event {
        for _ in 0..1000 {
            // One at a time, so events after the match stay for later.
            while let Ok(e) = s.events.try_recv() {
                if f(&e) {
                    return e;
                }
                if let Event::Ended(r) = &e {
                    panic!("ended while waiting for {what}: {r}");
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    fn ended(s: &Session, what: &str) -> String {
        for _ in 0..1000 {
            while let Ok(e) = s.events.try_recv() {
                if let Event::Ended(r) = e {
                    return r;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    fn host() -> (Session, String) {
        let h = Session::host(&Relay::Off, "Alice", "Paper", waker()).unwrap();
        let Event::Ready { invite, relay } =
            wait_for(&h, "ready", |e| matches!(e, Event::Ready { .. }))
        else {
            unreachable!()
        };
        assert!(!relay);
        (h, invite)
    }

    #[test]
    fn invites_survive_chat_apps_and_junk_is_refused() {
        let ep_addr: EndpointAddr =
            EndpointAddr::new(iroh::SecretKey::from_bytes(&[7u8; 32]).public());
        let inv = Invite {
            v: VERSION,
            addr: ep_addr,
            secret: new_secret(),
            project: "Paper".into(),
            host: "Alice".into(),
            relay: None,
        };
        let code = inv.encode();
        assert!(code.starts_with(INVITE_PREFIX));
        // Wrapped over lines, with spaces around it.
        let wrapped: String = code
            .chars()
            .enumerate()
            .flat_map(|(i, c)| if i % 30 == 29 { vec![c, '\n'] } else { vec![c] })
            .collect();
        assert_eq!(Invite::decode(&format!("  {wrapped} \n")).unwrap(), inv);
        assert!(Invite::decode("hello").is_err());
        assert!(Invite::decode("omatex-live:!!!").is_err());
        assert!(Invite::decode(&code[..code.len() - 5]).is_err());
    }

    #[test]
    fn invites_tell_guests_which_relay_to_use() {
        let addr = EndpointAddr::new(iroh::SecretKey::from_bytes(&[9u8; 32]).public());
        let mut inv = Invite {
            v: VERSION,
            addr,
            secret: new_secret(),
            project: "Paper".into(),
            host: "Alice".into(),
            relay: Some(Relay::Custom("https://relay.example.org".into())),
        };
        let back = Invite::decode(&inv.encode()).unwrap();
        assert_eq!(back, inv);
        // The host's relay wins over the guest's own.
        assert_eq!(
            back.relay_for(&Relay::Public),
            Relay::Custom("https://relay.example.org".into())
        );
        for r in [Relay::Public, Relay::Off] {
            inv.relay = Some(r.clone());
            assert_eq!(
                Invite::decode(&inv.encode())
                    .unwrap()
                    .relay_for(&Relay::Off),
                r
            );
        }
        // A code from before relays were in it: the guest's own.
        inv.relay = None;
        let code = inv.encode();
        let json = data_encoding::BASE64URL_NOPAD
            .decode(code.strip_prefix(INVITE_PREFIX).unwrap().as_bytes())
            .unwrap();
        assert!(!String::from_utf8(json).unwrap().contains("relay"));
        let own = Relay::Custom("https://mine.example.org".into());
        assert_eq!(Invite::decode(&code).unwrap().relay_for(&own), own);
        // A relay that is not an address is refused before joining.
        inv.relay = Some(Relay::Custom("not a url".into()));
        assert!(Invite::decode(&inv.encode()).unwrap_err().contains("relay"));
    }

    #[test]
    fn the_host_puts_its_relay_in_the_invite() {
        let (_h, invite) = host();
        assert_eq!(Invite::decode(&invite).unwrap().relay, Some(Relay::Off));
    }

    #[test]
    fn names_and_secrets() {
        assert_eq!(clean_name("  Bob\n\u{7}  "), "Bob");
        assert_eq!(clean_name(""), "Someone");
        assert_eq!(clean_name(&"x".repeat(100)).len(), NAME_MAX);
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("abc", "abcd"));
        assert_ne!(new_secret(), new_secret());
        assert!(Relay::Custom("not a url".into()).mode().is_err());
        assert!(
            Relay::Custom("https://relay.example.org".into())
                .mode()
                .is_ok()
        );
    }

    #[test]
    fn a_guest_knocks_is_let_in_and_gets_the_project() {
        let (h, invite) = host();
        let g = Session::join(&Relay::Off, "Bob", &invite, waker()).unwrap();
        wait_for(&g, "waiting", |e| *e == Event::Waiting);
        let Event::Knock(peer) = wait_for(&h, "knock", |e| matches!(e, Event::Knock(_))) else {
            unreachable!()
        };
        assert_eq!(peer.name, "Bob");
        assert_eq!(peer.id, g.id);
        let project = vec![42u8; 300_000];
        h.send(Cmd::Admit {
            id: peer.id.clone(),
            project: project.clone(),
            state: b"state".to_vec(),
        });
        assert_eq!(
            wait_for(&g, "welcome", |e| matches!(e, Event::Welcome { .. })),
            Event::Welcome {
                project,
                state: b"state".to_vec()
            }
        );
        let Event::Peers(list) = wait_for(&g, "peers", |e| matches!(e, Event::Peers(_))) else {
            unreachable!()
        };
        assert_eq!(list.len(), 2);
        assert!(list[0].host && list[0].name == "Alice" && list[0].id == h.id);
        assert_eq!(list[1].name, "Bob");
        wait_for(
            &h,
            "two peers",
            |e| matches!(e, Event::Peers(l) if l.len() == 2),
        );
        // The guest leaves; the host sees it.
        g.send(Cmd::End);
        assert_eq!(ended(&g, "guest left"), "You left the session.");
        wait_for(
            &h,
            "one peer",
            |e| matches!(e, Event::Peers(l) if l.len() == 1),
        );
    }

    /// Let a guest named `name` in.
    fn admitted(h: &Session, invite: &str, name: &str) -> Session {
        let g = Session::join(&Relay::Off, name, invite, waker()).unwrap();
        let Event::Knock(peer) = wait_for(h, "knock", |e| matches!(e, Event::Knock(_))) else {
            unreachable!()
        };
        h.send(Cmd::Admit {
            id: peer.id,
            project: Vec::new(),
            state: Vec::new(),
        });
        wait_for(&g, "welcome", |e| matches!(e, Event::Welcome { .. }));
        g
    }

    #[test]
    fn edits_and_cursors_reach_everyone_through_the_host() {
        let (h, invite) = host();
        let b = admitted(&h, &invite, "Bob");
        let c = admitted(&h, &invite, "Carol");
        // Bob's edit goes to the host, who passes it on to Carol.
        b.send(Cmd::Update(b"bob-edit".to_vec()));
        let Event::Update { from, update } =
            wait_for(&h, "bob's update", |e| matches!(e, Event::Update { .. }))
        else {
            unreachable!()
        };
        assert_eq!(
            (from.as_str(), update.as_slice()),
            (b.id.as_str(), &b"bob-edit"[..])
        );
        h.send(Cmd::Relay {
            update: update.clone(),
            except: from,
        });
        assert_eq!(
            wait_for(&c, "relayed", |e| matches!(e, Event::Update { .. })),
            Event::Update {
                from: h.id.clone(),
                update
            }
        );
        // The host's own edit reaches both.
        h.send(Cmd::Update(b"alice-edit".to_vec()));
        for g in [&b, &c] {
            wait_for(
                g,
                "host's update",
                |e| matches!(e, Event::Update { update, .. } if update == b"alice-edit"),
            );
        }
        // Cursors carry who they belong to; the host's own included.
        c.send(Cmd::Cursor(Cursor {
            from: "forged".into(),
            path: Some("main.tex".into()),
            head: vec![1, 2, 3],
            sel: None,
        }));
        for s in [&h, &b] {
            let Event::Cursor(cur) =
                wait_for(s, "carol's cursor", |e| matches!(e, Event::Cursor(_)))
            else {
                unreachable!()
            };
            assert_eq!(cur.from, c.id);
            assert_eq!(cur.head, vec![1, 2, 3]);
        }
        h.send(Cmd::Cursor(Cursor::default()));
        let Event::Cursor(cur) = wait_for(&b, "host cursor", |e| matches!(e, Event::Cursor(_)))
        else {
            unreachable!()
        };
        assert_eq!(cur.from, h.id);
        // Bob never got his own update back.
        assert!(
            !b.poll()
                .iter()
                .any(|e| matches!(e, Event::Update { update, .. } if update == b"bob-edit"))
        );
    }

    #[test]
    fn a_guest_not_let_in_cannot_change_anything() {
        let (h, invite) = host();
        let g = Session::join(&Relay::Off, "Eve", &invite, waker()).unwrap();
        wait_for(&h, "knock", |e| matches!(e, Event::Knock(_)));
        g.send(Cmd::Update(b"sneaky".to_vec()));
        g.send(Cmd::Cursor(Cursor::default()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !h.poll()
                .iter()
                .any(|e| matches!(e, Event::Update { .. } | Event::Cursor(_)))
        );
    }

    #[test]
    fn a_refused_or_removed_guest_hears_why() {
        let (h, invite) = host();
        let g = Session::join(&Relay::Off, "Mallory", &invite, waker()).unwrap();
        let Event::Knock(peer) = wait_for(&h, "knock", |e| matches!(e, Event::Knock(_))) else {
            unreachable!()
        };
        h.send(Cmd::Refuse { id: peer.id });
        assert_eq!(ended(&g, "refused"), "The host did not let you in.");

        let g = Session::join(&Relay::Off, "Bob", &invite, waker()).unwrap();
        let Event::Knock(peer) = wait_for(&h, "knock", |e| matches!(e, Event::Knock(_))) else {
            unreachable!()
        };
        h.send(Cmd::Admit {
            id: peer.id.clone(),
            project: b"p".to_vec(),
            state: Vec::new(),
        });
        wait_for(&g, "welcome", |e| matches!(e, Event::Welcome { .. }));
        h.send(Cmd::Remove { id: peer.id });
        assert_eq!(
            ended(&g, "removed"),
            "The host removed you from the session."
        );
    }

    #[test]
    fn a_wrong_secret_never_reaches_the_host() {
        let (h, invite) = host();
        let mut inv = Invite::decode(&invite).unwrap();
        inv.secret = new_secret();
        let g = Session::join(&Relay::Off, "Eve", &inv.encode(), waker()).unwrap();
        assert!(ended(&g, "refused").contains("not valid"));
        assert!(!h.poll().iter().any(|e| matches!(e, Event::Knock(_))));
    }

    #[test]
    fn ending_the_session_tells_everyone() {
        let (h, invite) = host();
        let g = Session::join(&Relay::Off, "Bob", &invite, waker()).unwrap();
        let Event::Knock(peer) = wait_for(&h, "knock", |e| matches!(e, Event::Knock(_))) else {
            unreachable!()
        };
        h.send(Cmd::Admit {
            id: peer.id,
            project: Vec::new(),
            state: Vec::new(),
        });
        wait_for(&g, "welcome", |e| matches!(e, Event::Welcome { .. }));
        // A second guest still knocking hears it too.
        let k = Session::join(&Relay::Off, "Carol", &invite, waker()).unwrap();
        wait_for(&h, "second knock", |e| matches!(e, Event::Knock(_)));
        h.send(Cmd::End);
        assert_eq!(ended(&g, "ended"), "The host ended the session.");
        assert_eq!(ended(&k, "ended"), "The host ended the session.");
        assert_eq!(ended(&h, "host ended"), "The session has ended.");
    }
}
