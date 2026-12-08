//! Multiplayer client: a WebSocket to the game server (`vs-server`).
//!
//! `?mode=mp` connects to `wss://<this host>/ws` when the page is on HTTPS (a reverse proxy in
//! front of the server) and to `ws://<this host>:9000/ws` otherwise; `&server=ws://…` picks another.
//! The server runs the match: local commands go to it instead of into the game, and the game
//! shown here is a mirror brought up to date by the server's frames.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use vs_net_protocol::{ClientMsg, LobbyUi, PROTOCOL, ServerMsg, decode, encode, version};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, WebSocket};

pub struct NetSession {
    ws: WebSocket,
    url: String,
    inbox: Rc<RefCell<VecDeque<ServerMsg>>>,
    open: Rc<Cell<bool>>,
    closed: Rc<Cell<bool>>,
    /// The lobby code and token that get us back into the running match; said right after the
    /// hello whenever the socket (re)opens.
    rejoin: Rc<RefCell<Option<(String, String)>>>,
    /// When we last tried to reconnect (ms).
    reconnect_at: f64,
    /// Our round trip to the server (ms), as it measured it (0: not yet).
    pub rtt_ms: u32,
    /// The lobby side: open lobbies, the one we're in, the server's last notice.
    pub lobby: LobbyUi,
    pub started: bool,
    pub player: u8,
    /// What to tell the player about the connection.
    pub status: String,
    /// When the last frame was applied (ms), for smoothing between ticks.
    pub last_turn_at: f64,
    /// Who is connected, by player number (the last the server said).
    pub presence: Vec<bool>,
    /// Frames that arrived, oldest first, waiting to be applied to the game.
    pub frames: VecDeque<vs_game::replica::Frame>,
}

/// What the game driver (the worker, or the page without one) has to do after a server message.
pub enum NetEvent {
    /// Start over with this game (the match began, or we're back in it).
    NewGame(vs_core::App),
    /// Remember (`Some`: lobby code, token) or forget (`None`) how to get back into the match.
    Rejoin(Option<(String, String)>),
    /// A chat line: who said it (and their player number in a match), and what.
    Chat(String, Option<u8>, String),
    /// The host ended the match: back to the lobby.
    BackToLobby,
    /// What came of our commands.
    Answers(Vec<vs_game::commands::Answer>),
    /// The game as the feed's records tell it.
    State(Box<vs_game::view::State>),
}

/// How long to wait between reconnection attempts (ms).
const RECONNECT_MS: f64 = 3000.0;

/// The server to join, if the page asked for multiplayer.
pub fn server_url() -> Option<String> {
    let w = web_sys::window()?;
    let params = web_sys::UrlSearchParams::new_with_str(&w.location().search().ok()?).ok()?;
    if params.get("mode").as_deref() != Some("mp") {
        return None;
    }
    if let Some(url) = params.get("server") {
        return Some(url);
    }
    let location = w.location();
    // Served over HTTPS the page can only open a secure socket, and the server sits behind the
    // same host's proxy; in development the server listens on its own port.
    if location.protocol().ok().as_deref() == Some("https:") {
        let host = location.host().ok().filter(|h| !h.is_empty())?;
        return Some(format!("wss://{host}/ws"));
    }
    let host = location.hostname().ok().filter(|h| !h.is_empty()).unwrap_or_else(|| "127.0.0.1".into());
    Some(format!("ws://{host}:9000/ws"))
}

impl NetSession {
    pub fn connect(url: &str) -> Result<Self, String> {
        let inbox: Rc<RefCell<VecDeque<ServerMsg>>> = Rc::default();
        let (open, closed) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        let rejoin: Rc<RefCell<Option<(String, String)>>> = Rc::default();
        let ws = open_socket(url, &inbox, &open, &closed, &rejoin)?;
        Ok(Self {
            ws,
            url: url.to_string(),
            inbox,
            open,
            closed,
            rejoin,
            reconnect_at: 0.0,
            rtt_ms: 0,
            lobby: LobbyUi::default(),
            started: false,
            player: 0,
            status: format!("Connecting to {url}…"),
            last_turn_at: 0.0,
            presence: Vec::new(),
            frames: VecDeque::new(),
        })
    }

    /// The status with the connection: frames waiting and round trip.
    pub fn status_line(&self) -> String {
        let ping = match self.rtt_ms {
            0 => String::new(),
            ms => format!(" · ping {ms} ms"),
        };
        format!("{} · {} frames waiting{ping}", self.status, self.frames.len())
    }

    /// Try to get back into the match whose code and token these are (e.g. after the page was
    /// reloaded): sent as soon as the socket is open.
    pub fn try_rejoin(&mut self, code: String, token: String) {
        let msg = ClientMsg::Rejoin { code: code.clone(), token: token.clone() };
        *self.rejoin.borrow_mut() = Some((code, token));
        self.send(&msg);
    }

    /// Handle a message about the running game (lobby messages are [`LobbyUi`]'s). `app` is the
    /// game being played, if any.
    pub fn handle(&mut self, msg: ServerMsg, app: Option<&mut vs_core::App>) -> Vec<NetEvent> {
        let mut events = Vec::new();
        match msg {
            ServerMsg::Start { config, players, player, names, token } => match config.to_config() {
                Ok(c) => {
                    // The same world, built here, then only mirrored.
                    self.frames.clear();
                    // This client plays as the player the server numbered it.
                    self.player = player;
                    let mut app = vs_game::build_app_as(&c, vs_game::players::PlayerId(player));
                    app.world.insert_resource(vs_game::players::PlayerNames(names));
                    app.world.insert_resource(vs_game::feed::FromFeed);
                    events.push(NetEvent::NewGame(app));
                    self.started = true;
                    // (We read the game's records too, as any client could.)
                    self.send(&ClientMsg::Watch(vs_net_protocol::Feed::State));
                    self.status = format!("Multiplayer · player {} of {players} · {}", player + 1, c.mode.label());
                    let code = self.lobby.lobby.as_ref().map(|l| l.code.clone()).unwrap_or_default();
                    *self.rejoin.borrow_mut() = Some((code.clone(), token.clone()));
                    events.push(NetEvent::Rejoin(Some((code, token))));
                }
                Err(e) => self.status = format!("Can't start: {e}"),
            },
            ServerMsg::Frame(bytes) if self.started => match vs_game::replica::Frame::decode(&bytes) {
                Ok(f) => self.frames.push_back(f),
                Err(e) => log::warn!("{e}"),
            },
            ServerMsg::Frame(_) => {}
            ServerMsg::Ping { seq, rtt_ms } => {
                self.rtt_ms = rtt_ms;
                self.send(&ClientMsg::Pong(seq));
            }
            ServerMsg::Resync { player, names, snapshot } => match vs_net_protocol::resync_app(&snapshot, player, names) {
                Ok(mut app) => {
                    // Frames before this were for the game being replaced (a full one follows).
                    self.frames.clear();
                    app.world.insert_resource(vs_game::players::PlayerPresence(self.presence.clone()));
                    app.world.insert_resource(vs_game::feed::FromFeed);
                    let players = vs_game::players::count(&app.world);
                    let mode = app.world.resource::<vs_game::maps::GameConfig>().mode.label();
                    events.push(NetEvent::NewGame(app));
                    self.player = player;
                    self.started = true;
                    // (Feeds belong to a connection: a rejoining one asks again.)
                    self.send(&ClientMsg::Watch(vs_net_protocol::Feed::State));
                    self.status = format!("Multiplayer · player {} of {players} · {mode}", player + 1);
                }
                Err(e) => self.status = format!("Couldn't get back into the match: {e}"),
            },
            ServerMsg::Presence(present) => {
                if let Some(app) = app {
                    app.world.insert_resource(vs_game::players::PlayerPresence(present.clone()));
                }
                self.presence = present;
            }
            ServerMsg::RejoinFailed(why) => {
                *self.rejoin.borrow_mut() = None;
                self.status = format!("Couldn't get back into that game: {why}");
                events.push(NetEvent::Rejoin(None));
            }
            ServerMsg::Chat { from, player, text } => events.push(NetEvent::Chat(from, player, text)),
            ServerMsg::Answers(list) => events.push(NetEvent::Answers(list)),
            // (This client plans its orders itself, on its own copy of the world.)
            ServerMsg::Planned { .. } => {}
            ServerMsg::State(s) if self.started => events.push(NetEvent::State(s)),
            // (Our client draws the world from its blocks: it doesn't watch the tiles.)
            ServerMsg::Map(_) | ServerMsg::Tiles(_) | ServerMsg::State(_) => {}
            ServerMsg::BackToLobby => {
                self.started = false;
                *self.rejoin.borrow_mut() = None;
                self.status = "Back in the lobby".into();
                events.push(NetEvent::Rejoin(None));
                events.push(NetEvent::BackToLobby);
            }
            ServerMsg::Refused(why) => self.status = format!("The server refused: {why}"),
            ServerMsg::Lobbies(_) | ServerMsg::Lobby(_) | ServerMsg::Left | ServerMsg::Notice(_) => {}
        }
        events
    }

    pub fn send(&self, msg: &ClientMsg) {
        if self.open.get() && !self.closed.get() {
            let _ = self.ws.send_with_str(&encode(msg));
        }
    }

    /// Messages that arrived since the last call. A dropped connection during a match is
    /// reopened every few seconds, and the match rejoined.
    pub fn poll(&mut self) -> Vec<ServerMsg> {
        if self.closed.get() {
            let in_match = self.started && self.rejoin.borrow().is_some();
            let now = js_sys::Date::now();
            if in_match && now - self.reconnect_at > RECONNECT_MS {
                self.reconnect_at = now;
                self.status = "Disconnected from the server: reconnecting…".into();
                self.open.set(false);
                self.closed.set(false);
                match open_socket(&self.url, &self.inbox, &self.open, &self.closed, &self.rejoin) {
                    Ok(ws) => self.ws = ws,
                    Err(_) => self.closed.set(true),
                }
            } else if !in_match && !self.status.starts_with("Disconnected") {
                self.status = if self.open.get() {
                    "Disconnected from the server".into()
                } else {
                    "Couldn't reach the server (is vs-server running?)".into()
                };
            }
        }
        self.inbox.borrow_mut().drain(..).collect()
    }
}

/// Open the WebSocket: messages land in `inbox`, `open`/`closed` follow its state, and the hello
/// (plus a rejoin, if there's one to make) goes out the moment it opens.
fn open_socket(
    url: &str,
    inbox: &Rc<RefCell<VecDeque<ServerMsg>>>,
    open: &Rc<Cell<bool>>,
    closed: &Rc<Cell<bool>>,
    rejoin: &Rc<RefCell<Option<(String, String)>>>,
) -> Result<WebSocket, String> {
    let ws = WebSocket::new(url).map_err(|e| format!("can't open {url}: {e:?}"))?;
    {
        let inbox = inbox.clone();
        // Frames come as binary messages.
        ws.set_binary_type(web_sys::BinaryType::Arraybuffer);
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            if let Ok(buf) = e.data().dyn_into::<js_sys::ArrayBuffer>() {
                inbox.borrow_mut().push_back(ServerMsg::Frame(js_sys::Uint8Array::new(&buf).to_vec()));
            } else if let Some(text) = e.data().as_string() {
                match decode::<ServerMsg>(&text) {
                    Ok(m) => inbox.borrow_mut().push_back(m),
                    Err(err) => log::warn!("{err}"),
                }
            }
        });
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        on_message.forget();
    }
    {
        // Say hello the moment the socket opens (frames don't run in background tabs).
        let (open, rejoin) = (open.clone(), rejoin.clone());
        let ws2 = ws.clone();
        let on_open = Closure::<dyn FnMut()>::new(move || {
            open.set(true);
            let _ = ws2.send_with_str(&encode(&ClientMsg::Hello { protocol: PROTOCOL, version: version(), frames: true }));
            if let Some((code, token)) = rejoin.borrow().clone() {
                let _ = ws2.send_with_str(&encode(&ClientMsg::Rejoin { code, token }));
            }
        });
        ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        on_open.forget();
    }
    {
        let closed = closed.clone();
        let on_close = Closure::<dyn FnMut()>::new(move || closed.set(true));
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        on_close.forget();
    }
    Ok(ws)
}
