//! Multiplayer client: a WebSocket to the lockstep server (`vs-server`).
//!
//! `?mode=mp` connects to `wss://<this host>/ws` when the page is on HTTPS (a reverse proxy in
//! front of the server) and to `ws://<this host>:9000/ws` otherwise; `&server=ws://…` picks another.
//! The server is the clock: the game only advances when its turns arrive, and local commands
//! go to the server instead of straight into the game (see [`vs_net_protocol::Lockstep`]).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use vs_net_protocol::{ClientMsg, LobbyUi, Lockstep, PROTOCOL, ServerMsg, decode, encode, version};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, WebSocket};

pub struct NetSession {
    ws: WebSocket,
    inbox: Rc<RefCell<VecDeque<ServerMsg>>>,
    open: Rc<Cell<bool>>,
    closed: Rc<Cell<bool>>,
    pub lock: Lockstep,
    /// The lobby side: open lobbies, the one we're in, the server's last notice.
    pub lobby: LobbyUi,
    pub started: bool,
    pub player: u8,
    /// What to tell the player about the connection.
    pub status: String,
    /// When the last turn ran (ms), for smoothing between ticks.
    pub last_turn_at: f64,
    pub desynced: bool,
}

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
        let ws = WebSocket::new(url).map_err(|e| format!("can't open {url}: {e:?}"))?;
        let inbox: Rc<RefCell<VecDeque<ServerMsg>>> = Rc::default();
        let (open, closed) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
        {
            let inbox = inbox.clone();
            let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
                if let Some(text) = e.data().as_string() {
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
            let open = open.clone();
            let ws2 = ws.clone();
            let on_open = Closure::<dyn FnMut()>::new(move || {
                open.set(true);
                let _ = ws2.send_with_str(&encode(&ClientMsg::Hello { protocol: PROTOCOL, version: version() }));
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
        Ok(Self {
            ws,
            inbox,
            open,
            closed,
            lock: Lockstep::default(),
            lobby: LobbyUi::default(),
            started: false,
            player: 0,
            status: format!("Connecting to {url}…"),
            last_turn_at: 0.0,
            desynced: false,
        })
    }

    pub fn send(&self, msg: &ClientMsg) {
        if self.open.get() && !self.closed.get() {
            let _ = self.ws.send_with_str(&encode(msg));
        }
    }

    /// Messages that arrived since the last call.
    pub fn poll(&mut self) -> Vec<ServerMsg> {
        if self.closed.get() && !self.status.starts_with("Disconnected") {
            self.status = if self.open.get() {
                "Disconnected from the server".into()
            } else {
                "Couldn't reach the server (is vs-server running?)".into()
            };
        }
        self.inbox.borrow_mut().drain(..).collect()
    }
}
