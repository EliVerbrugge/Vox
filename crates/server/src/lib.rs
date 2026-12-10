//! Dedicated server. Players connect over WebSocket (`/ws`), browse or create lobbies, and a
//! lobby's host starts its match. The server runs each match on its own thread: every `turn_ms`
//! it runs the commands players sent since the last turn and sends everyone what changed, so a
//! slow client only lags itself. Any number of lobbies and matches run side by side. It can also
//! serve the built client (`dist/`) with the cross-origin headers the game needs.
//!
//! It also serves the 2D reference client (`clients/2d`, plain JavaScript over the documented
//! protocol) at `/2d/`.
//!
//! A player who drops out can come back with their token and gets the game as it is now (see
//! `vs_net_protocol`).

pub mod lobbies;
pub mod room;
pub mod sim;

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
use vs_sim::maps::ConfigWire;
use vs_net_protocol::{ClientMsg, PROTOCOL, ServerMsg, decode, encode};

use lobbies::Lobbies;
use room::{ConnId, Out};

/// The largest message a client may send. Commands are tiny, but a snapshot (a whole save game,
/// to catch someone up) can run to megabytes; this only stops a client from making the server
/// buffer something huge.
const MAX_MESSAGE: usize = 32 * 1024 * 1024;
/// How often the server pings each connection.
const PING_EVERY: Duration = Duration::from_secs(10);
/// A connection silent this long (no message, not even a pong) is dropped.
const SILENT_LIMIT: Duration = Duration::from_secs(30);
/// Chat lines a connection may send per [`CHAT_WINDOW`]; the rest are dropped.
const CHAT_BURST: u32 = 5;
const CHAT_WINDOW: Duration = Duration::from_secs(5);

pub struct Options {
    /// Real milliseconds between turns (66 in play; tests use less to run faster).
    pub turn_ms: u64,
    /// The map and enemies for every match (each lobby's host picks how it's won).
    pub config: ConfigWire,
    /// Serve the built web client from here.
    pub static_dir: Option<PathBuf>,
    /// Most lobbies open at once, and most connections.
    pub max_lobbies: usize,
    pub max_connections: usize,
    /// A connection silent this long (no message, not even a pong to the server's pings) is
    /// dropped, and a match nobody is left in closes.
    pub silent_limit: Duration,
}

impl Options {
    pub fn new(config: ConfigWire) -> Self {
        Self { turn_ms: vs_net_protocol::TURN_MS, config, static_dir: None, max_lobbies: 32, max_connections: 512, silent_limit: SILENT_LIMIT }
    }
}

enum Event {
    /// A client said a valid hello (`build`: it runs the server's build, so it may watch the
    /// blocks). `reply` gets its connection number, or why not.
    Connect { out: mpsc::UnboundedSender<Wire>, build: bool, reply: oneshot::Sender<Result<ConnId, String>> },
    Msg(ConnId, ClientMsg),
    Leave(ConnId),
    /// Output from a server-run match's thread: (lobby code, output).
    Sim(String, sim::SimOut),
}

/// A message to a client: JSON.
enum Wire {
    Text(String),
}

/// Each connection's outbox, and whether it runs the server's build.
type Clients = BTreeMap<ConnId, (mpsc::UnboundedSender<Wire>, bool)>;

/// Serve until the listener fails.
pub async fn serve(listener: tokio::net::TcpListener, opts: Options) -> std::io::Result<()> {
    let (tx, rx) = mpsc::unbounded_channel();
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
    let mut lobbies = Lobbies::new(opts.config, opts.max_lobbies, seed);
    lobbies.turn_ms = opts.turn_ms;
    let sims = tx.clone();
    lobbies.sim_sink = Some(std::sync::Arc::new(move |code: &str, out| {
        let _ = sims.send(Event::Sim(code.to_string(), out));
    }));
    tokio::spawn(hub(rx, lobbies, opts.turn_ms, opts.max_connections));
    let silent = opts.silent_limit;
    let mut app = Router::new()
        .route("/ws", get(ws_handler))
        .route("/2d", get(|| async { axum::response::Redirect::permanent("/2d/") }))
        .route("/2d/", get(|| two_d(axum::extract::Path("index.html".to_string()))))
        .route("/2d/{file}", get(two_d))
        .with_state((tx, silent));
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
        // Browsers check for a newer copy every time (a 304 if nothing changed), so nobody joins
        // with an old build the server would turn away.
        let fresh = tower_http::set_header::SetResponseHeaderLayer::overriding(HeaderName::from_static("cache-control"), HeaderValue::from_static("no-cache"));
        app = app.fallback_service(tower_http::services::ServeDir::new(dir)).layer(coop).layer(coep).layer(fresh);
    }
    axum::serve(listener, app).await
}

/// The 2D reference client's files, built into the server.
const TWO_D: [(&str, &str, &str); 4] = [
    ("index.html", "text/html; charset=utf-8", include_str!("../../../clients/2d/index.html")),
    ("client.js", "text/javascript; charset=utf-8", include_str!("../../../clients/2d/client.js")),
    ("protocol.js", "text/javascript; charset=utf-8", include_str!("../../../clients/2d/protocol.js")),
    ("layout.js", "text/javascript; charset=utf-8", include_str!("../../../clients/2d/layout.js")),
];

async fn two_d(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    use axum::response::IntoResponse;
    match TWO_D.iter().find(|(name, ..)| *name == file) {
        Some((_, mime, body)) => ([(axum::http::header::CONTENT_TYPE, *mime), (axum::http::header::CACHE_CONTROL, "no-cache")], *body).into_response(),
        None => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

fn send(clients: &Clients, out: Vec<Out>) {
    for Out { to, msg } in out {
        let text = encode(&msg);
        for conn in to {
            if let Some((c, _)) = clients.get(&conn) {
                let _ = c.send(Wire::Text(text.clone()));
            }
        }
    }
}

/// Checks a client's first message: whether it runs the server's build (said its version: it
/// builds the world itself and may watch the blocks), or (`Err`) why it's refused. Others only
/// need to speak the protocol.
fn check_hello(hello: &ClientMsg) -> Result<bool, String> {
    match hello {
        ClientMsg::Hello { protocol, version, .. } => {
            if *protocol != PROTOCOL {
                return Err(format!("protocol {protocol}, server speaks {PROTOCOL}"));
            }
            if !version.is_empty() && *version != vs_net_protocol::version() {
                return Err(format!("game version {version}, server runs {}", vs_net_protocol::version()));
            }
            Ok(!version.is_empty())
        }
        _ => Err("expected Hello".into()),
    }
}

/// The one task that owns every lobby and match: connections send it events, and one clock
/// turns all running matches. (A relay does little per turn; the matches' simulations run on
/// the clients.)
async fn hub(mut events: mpsc::UnboundedReceiver<Event>, mut lobbies: Lobbies, turn_ms: u64, max_connections: usize) {
    let mut clients = Clients::new();
    let mut chat_rate: BTreeMap<ConnId, (tokio::time::Instant, u32)> = BTreeMap::new();
    let mut next_conn: ConnId = 1;
    let mut clock = tokio::time::interval(Duration::from_millis(turn_ms.max(1)));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { return };
                match event {
                    Event::Connect { out, build, reply } => {
                        if clients.len() >= max_connections {
                            let _ = reply.send(Err("the server is full".into()));
                            continue;
                        }
                        let conn = next_conn;
                        next_conn += 1;
                        clients.insert(conn, (out, build));
                        log::info!("connection {conn} ({} connected)", clients.len());
                        let _ = reply.send(Ok(conn));
                        // Start them off with what there is to join.
                        send(&clients, vec![Out::one(conn, ServerMsg::Lobbies(lobbies.list()))]);
                    }
                    Event::Msg(conn, ClientMsg::Chat(text)) => {
                        // A few lines at a time: more than CHAT_BURST in CHAT_WINDOW is dropped.
                        let now = tokio::time::Instant::now();
                        let (since, n) = chat_rate.entry(conn).or_insert((now, 0));
                        if now.duration_since(*since) > CHAT_WINDOW {
                            (*since, *n) = (now, 0);
                        }
                        *n += 1;
                        if *n <= CHAT_BURST {
                            send(&clients, lobbies.handle(conn, ClientMsg::Chat(text)));
                        }
                    }
                    // (Blocks are on top of the world as this build generates it.)
                    Event::Msg(conn, ClientMsg::Watch(vs_net_protocol::Feed::Blocks)) if !clients.get(&conn).is_some_and(|c| c.1) => {
                        send(&clients, vec![Out::one(conn, ServerMsg::Notice("the blocks feed needs the game's version in your hello".into()))]);
                    }
                    Event::Msg(conn, msg) => send(&clients, lobbies.handle(conn, msg)),
                    Event::Sim(code, out) => send(&clients, lobbies.sim_out(&code, out)),
                    Event::Leave(conn) => {
                        clients.remove(&conn);
                        chat_rate.remove(&conn);
                        log::info!("connection {conn} left ({} connected)", clients.len());
                        send(&clients, lobbies.disconnect(conn));
                    }
                }
            }
            _ = clock.tick() => send(&clients, lobbies.tick()),
        }
    }
}

async fn ws_handler(ws: WebSocketUpgrade, State((tx, silent)): State<(mpsc::UnboundedSender<Event>, Duration)>) -> Response {
    ws.max_message_size(MAX_MESSAGE).on_upgrade(move |socket| connection(socket, tx, silent))
}

async fn connection(socket: WebSocket, events: mpsc::UnboundedSender<Event>, silent: Duration) {
    let (mut sink, mut stream) = socket.split();
    let refuse = |why: String| encode(&ServerMsg::Refused(why));
    // The first message must be a valid Hello.
    let hello = match stream.next().await {
        Some(Ok(Message::Text(t))) => decode::<ClientMsg>(&t),
        _ => return,
    };
    let Ok(hello) = hello else { return };
    let compress = matches!(hello, ClientMsg::Hello { compress: true, .. });
    let build = match check_hello(&hello) {
        Ok(build) => build,
        Err(why) => {
            let _ = sink.send(Message::Text(refuse(why).into())).await;
            return;
        }
    };
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Wire>();
    let (reply_tx, reply_rx) = oneshot::channel();
    if events.send(Event::Connect { out: out_tx, build, reply: reply_tx }).is_err() {
        return;
    }
    let id = match reply_rx.await {
        Ok(Ok(id)) => id,
        Ok(Err(why)) => {
            let _ = sink.send(Message::Text(refuse(why).into())).await;
            return;
        }
        Err(_) => return,
    };
    // Everything the hub sends this player goes out through its own task, so a slow
    // connection never holds up the clock. It also pings now and then: browsers answer by
    // themselves, so a connection that stays silent is one that has died (a phone asleep, a
    // dropped network) even if it never said goodbye.
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(PING_EVERY.min(silent / 3));
        let mut deflater = vs_net_protocol::Deflater::default();
        loop {
            tokio::select! {
                wire = out_rx.recv() => {
                    let Some(wire) = wire else { break };
                    let Wire::Text(text) = wire;
                    // (Compressed here, on the connection's own task, not the hub's.)
                    let msg = if compress && text.len() >= vs_net_protocol::COMPRESS_FROM {
                        Message::Binary(deflater.deflate(&text).into())
                    } else {
                        Message::Text(text.into())
                    };
                    if sink.send(msg).await.is_err() {
                        break;
                    }
                }
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    // Nothing heard for this long (not even a pong): the player is gone. Once everyone in a
    // match is gone, the match closes.
    while let Ok(Some(Ok(msg))) = tokio::time::timeout(silent, stream.next()).await {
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
