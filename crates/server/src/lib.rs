//! Dedicated lockstep server. One room for now: players connect over WebSocket (`/ws`), the
//! game starts when enough have joined, and the server broadcasts a turn every `turn_ms` no
//! matter what, so a slow client only lags itself. It compares the state hashes clients
//! report and announces desyncs. It can also serve the built client (`dist/`) with the
//! cross-origin headers the game needs.
//!
//! Planned (see `docs/multiplayer-plan.md`): a headless "shadow" simulation as the reference
//! for hashes and for snapshots when someone joins late or reconnects.

pub mod room;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderName, HeaderValue};
use axum::response::Response;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use vs_game::maps::ConfigWire;
use vs_net_protocol::{ClientMsg, PlayerId, ServerMsg, decode, encode};

use room::{Room, To};

pub struct Options {
    /// The game starts when this many players are connected.
    pub players: u8,
    /// Real milliseconds between turns (66 in play; tests use less to run faster).
    pub turn_ms: u64,
    pub config: ConfigWire,
    /// Serve the built web client from here.
    pub static_dir: Option<PathBuf>,
    /// The first player to join picks the match mode (otherwise `config` decides).
    pub host_picks_mode: bool,
}

enum Event {
    Join { hello: ClientMsg, out: mpsc::UnboundedSender<String>, reply: oneshot::Sender<Result<PlayerId, String>> },
    Msg(PlayerId, ClientMsg),
    Leave(PlayerId),
}

type Clients = BTreeMap<PlayerId, mpsc::UnboundedSender<String>>;

/// Serve until the listener fails.
pub async fn serve(listener: tokio::net::TcpListener, opts: Options) -> std::io::Result<()> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(room_task(rx, Room::new(opts.players, opts.config, opts.host_picks_mode), opts.turn_ms));
    let mut app = Router::new().route("/ws", get(ws_handler)).with_state(tx);
    if let Some(dir) = opts.static_dir {
        // SharedArrayBuffer (WASM threads) needs these on every page.
        let coop = tower_http::set_header::SetResponseHeaderLayer::overriding(
            HeaderName::from_static("cross-origin-opener-policy"),
            HeaderValue::from_static("same-origin"),
        );
        let coep = tower_http::set_header::SetResponseHeaderLayer::overriding(
            HeaderName::from_static("cross-origin-embedder-policy"),
            HeaderValue::from_static("require-corp"),
        );
        app = app.fallback_service(tower_http::services::ServeDir::new(dir)).layer(coop).layer(coep);
    }
    axum::serve(listener, app).await
}

fn send(clients: &Clients, out: Vec<(To, ServerMsg)>) {
    for (to, msg) in out {
        let text = encode(&msg);
        match to {
            To::One(p) => {
                if let Some(c) = clients.get(&p) {
                    let _ = c.send(text);
                }
            }
            To::All => {
                for c in clients.values() {
                    let _ = c.send(text.clone());
                }
            }
        }
    }
}

async fn room_task(mut events: mpsc::UnboundedReceiver<Event>, mut room: Room, turn_ms: u64) {
    let mut clients = Clients::new();
    let mut clock = tokio::time::interval(Duration::from_millis(turn_ms.max(1)));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { return };
                match event {
                    Event::Join { hello, out, reply } => {
                        let (result, msgs) = room.join(&hello);
                        if let Ok(id) = result {
                            clients.insert(id, out);
                            log::info!("player {id} joined ({} connected)", clients.len());
                        }
                        let _ = reply.send(result);
                        send(&clients, msgs);
                    }
                    Event::Msg(from, msg) => {
                        let msgs = room.message(from, msg);
                        send(&clients, msgs);
                    }
                    Event::Leave(id) => {
                        clients.remove(&id);
                        log::info!("player {id} left ({} connected)", clients.len());
                        let msgs = room.leave(id);
                        send(&clients, msgs);
                    }
                }
            }
            _ = clock.tick() => {
                if let Some(turn) = room.next_turn() {
                    send(&clients, vec![(To::All, turn)]);
                }
            }
        }
    }
}

async fn ws_handler(ws: WebSocketUpgrade, State(tx): State<mpsc::UnboundedSender<Event>>) -> Response {
    ws.on_upgrade(move |socket| connection(socket, tx))
}

async fn connection(socket: WebSocket, events: mpsc::UnboundedSender<Event>) {
    let (mut sink, mut stream) = socket.split();
    // The first message must be Hello.
    let hello = match stream.next().await {
        Some(Ok(Message::Text(t))) => decode::<ClientMsg>(&t),
        _ => return,
    };
    let Ok(hello) = hello else { return };
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let (reply_tx, reply_rx) = oneshot::channel();
    if events.send(Event::Join { hello, out: out_tx, reply: reply_tx }).is_err() {
        return;
    }
    let id = match reply_rx.await {
        Ok(Ok(id)) => id,
        Ok(Err(why)) => {
            let _ = sink.send(Message::Text(encode(&ServerMsg::Refused(why)).into())).await;
            return;
        }
        Err(_) => return,
    };
    // Everything the room sends this player goes out through its own task, so a slow
    // connection never holds up the room.
    let writer = tokio::spawn(async move {
        while let Some(text) = out_rx.recv().await {
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });
    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            Message::Text(t) => {
                if let Ok(m) = decode::<ClientMsg>(&t) {
                    let _ = events.send(Event::Msg(id, m));
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    let _ = events.send(Event::Leave(id));
    writer.abort();
}
