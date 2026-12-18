//! The server runner: the real `vs-server` (its own, in this process on a free port, or one
//! given by URL) at its turn clock, and a WebSocket client per simulated player, which opens or
//! joins the lobby, sets it up as the scenario says (as a host would) and plays its script from
//! what the feeds tell it. With `mirror`, each client also does what our 3D client does with
//! the world: builds it from the match's config and keeps it up to date with the blocks feed,
//! to measure that.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;
use vs_net_protocol::{ClientMsg, Feed, PROTOCOL, RulesChoice, ServerMsg, decode, encode};

use crate::report::{Costs, Report, Samples};
use crate::{Options, Scenario, Script, View};

const NAMES: [&str; 8] = ["Ann", "Bea", "Cy", "Di", "Ed", "Flo", "Gus", "Hal"];

/// Play `s` against a server: `url` (`None`: our own, in this process).
pub fn run(s: &Scenario, o: &Options, url: Option<&str>) -> Result<Report, String> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(8).enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(play(s, o, url))
}

/// What a client measured.
#[derive(Default)]
struct Measured {
    /// Ticks behind the server's clock (sampled once a second).
    behind: Samples,
    rtt_ms: Samples,
    /// Between the records' updates, ms.
    gap_ms: Samples,
    records_kb: Samples,
    /// The records as they came (compressed).
    records_wire_kb: Samples,
    /// The mirror (`mirror`): applying blocks, and their size (JSON).
    apply_ms: Samples,
    blocks_kb: Samples,
    blocks_wire_kb: Samples,
    notices: Vec<String>,
}

struct Played {
    view: View,
    script: Script,
    measured: Measured,
}

async fn play(s: &Scenario, o: &Options, url: Option<&str>) -> Result<Report, String> {
    collect_server_log(o.progress);
    let players = o.players.unwrap_or(s.players).max(1);
    let minutes = o.minutes.unwrap_or(if o.short { s.short_minutes } else { s.minutes });
    let url = match url {
        Some(u) => u.to_string(),
        None => {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
            let url = format!("ws://{}/ws", listener.local_addr().map_err(|e| e.to_string())?);
            // (A scenario's own enemies are this server's.)
            let mut base: vs_sim::maps::ConfigWire = (&vs_sim::maps::GameConfig::default()).into();
            if let Some(e) = s.enemies {
                base.enemies = e;
            }
            let mut opts = vs_server::Options::new(base);
            if let Some(ms) = o.turn_ms {
                opts.turn_ms = ms;
            }
            tokio::spawn(vs_server::serve(listener, opts));
            url
        }
    };
    if o.progress {
        eprintln!("server at {url}");
    }
    let wall = Instant::now();
    let until = (minutes * 60.0 * vs_sim::FIXED_HZ as f64) as u64;
    let (code_tx, code_rx) = watch::channel(None::<String>);
    let tasks: Vec<_> = (0..players)
        .map(|i| {
            let (s, o, url, code_tx, code_rx) = (s.clone(), o.clone(), url.clone(), code_tx.clone(), code_rx.clone());
            tokio::spawn(async move { client(i, players, &s, &o, &url, until, code_tx, code_rx).await })
        })
        .collect();
    let mut played = Vec::new();
    for t in tasks {
        played.push(t.await.map_err(|e| e.to_string())??);
    }
    played.sort_by_key(|p| p.view.me);
    let mut all = Measured::default();
    let mut notes = Vec::new();
    for p in &mut played {
        let m = std::mem::take(&mut p.measured);
        all.behind.extend(m.behind.0);
        all.rtt_ms.extend(m.rtt_ms.0);
        all.gap_ms.extend(m.gap_ms.0);
        all.records_kb.extend(m.records_kb.0);
        all.records_wire_kb.extend(m.records_wire_kb.0);
        all.blocks_wire_kb.extend(m.blocks_wire_kb.0);
        all.apply_ms.extend(m.apply_ms.0);
        all.blocks_kb.extend(m.blocks_kb.0);
        notes.extend(m.notices.into_iter().map(|n| format!("player {}: {n}", p.view.me)));
    }
    let costs = Costs {
        turn_clock_ms: o.turn_ms.unwrap_or(vs_net_protocol::TURN_MS),
        records_kb: all.records_kb.stat(),
        blocks_kb: all.blocks_kb.stat(),
        records_wire_kb: all.records_wire_kb.stat(),
        blocks_wire_kb: all.blocks_wire_kb.stat(),
        behind_ticks: all.behind.stat(),
        rtt_ms: all.rtt_ms.stat(),
        gap_ms: all.gap_ms.stat(),
        apply_ms: all.apply_ms.stat(),
        ..Default::default()
    };
    let played_ticks = played.iter().map(|p| p.view.now()).max().unwrap_or(0);
    let per_player = played.iter().map(|p| crate::player_report(&p.view, &p.script, until)).collect();
    let mut census = take_server_log();
    census.extend(notes);
    Ok(Report { scenario: s.name.into(), runner: format!("server {url}"), players, played: crate::report::secs(played_ticks), wall: wall.elapsed().as_secs_f64(), costs, census, per_player })
}

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn say(ws: &mut Socket, msg: &ClientMsg) -> Result<(), String> {
    ws.send(Message::Text(encode(msg).into())).await.map_err(|e| e.to_string())
}

/// One simulated player at seat `i` (0: the host, who opens the lobby and starts the match).
#[allow(clippy::too_many_arguments)]
async fn client(i: u8, players: u8, s: &Scenario, o: &Options, url: &str, until: u64, code_tx: watch::Sender<Option<String>>, mut code_rx: watch::Receiver<Option<String>>) -> Result<Played, String> {
    let name = NAMES[i as usize % NAMES.len()].to_string();
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.map_err(|e| format!("{name}: {e}"))?;
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: vs_net_protocol::version(), compress: true }).await?;
    let host = i == 0;
    let mut m = Measured::default();
    let (mut asked, mut joined, mut started) = (false, false, false);
    let mut game: Option<(View, Script)> = None;
    let mut mirror: Option<vs_core::App> = None;
    // The server's clock: when the first records came, and their tick.
    let mut clock: Option<(Instant, u64)> = None;
    let mut sampled = Instant::now();
    let mut last_records: Option<Instant> = None;
    // The last tick the feeds told of, and when.
    let mut heard: (Option<Instant>, u64) = (None, 0);
    let turn_ms = o.turn_ms.unwrap_or(vs_net_protocol::TURN_MS);
    let mut timer = tokio::time::interval(Duration::from_millis(turn_ms.max(1)));
    loop {
        let msg = tokio::select! {
            m = ws.next() => match m {
                Some(Ok(m)) => Some(m),
                Some(Err(e)) => return Err(format!("{name}: {e}")),
                None => return Err(format!("{name}: the server hung up")),
            },
            // (A guest joins once the host's lobby has a code.)
            changed = code_rx.changed(), if !host && !joined => {
                let code = code_rx.borrow().clone();
                if changed.is_ok()
                    && let Some(code) = code
                {
                    joined = true;
                    say(&mut ws, &ClientMsg::JoinLobby { code, player: name.clone() }).await?;
                }
                None
            }
            _ = timer.tick() => None,
        };
        // (Bigger messages come compressed, as our 3D client asks for them: `wire` is what came.)
        let got = match msg {
            Some(Message::Text(text)) => Some((text.len(), text.to_string())),
            Some(Message::Binary(bytes)) => Some((bytes.len(), vs_net_protocol::inflate(&bytes)?)),
            _ => None,
        };
        if let Some((wire, text)) = got {
            {
                let msg: ServerMsg = decode(&text)?;
                match msg {
                    ServerMsg::Lobbies(_) if host && !asked => {
                        asked = true;
                        let setup = &s.setup;
                        say(&mut ws, &ClientMsg::CreateLobby { name: format!("bot {}", s.name), player: name.clone(), max_players: players, mode: setup.mode, private: true }).await?;
                        say(&mut ws, &ClientMsg::LobbySettings { map: setup.map.unwrap_or(0), difficulty: if s.enemies.is_some() { u8::MAX } else { setup.difficulty.unwrap_or(1) }, creative: setup.creative, pick_starts: false, fog: setup.fog, custom_map: setup.custom_map.clone(), start: setup.start }).await?;
                        if setup.rules != vs_sim::rules::Rules::standard() {
                            say(&mut ws, &ClientMsg::LobbyRules(RulesChoice::Custom(setup.rules.clone()))).await?;
                        }
                    }
                    ServerMsg::Lobby(view) if host => {
                        if code_tx.borrow().is_none() {
                            let _ = code_tx.send(Some(view.code.clone()));
                        }
                        if view.players.len() >= players as usize && !started {
                            started = true;
                            say(&mut ws, &ClientMsg::StartGame).await?;
                        }
                    }
                    ServerMsg::Start { config, player, players: n, .. } => {
                        let config = config.to_config()?;
                        if o.mirror {
                            let mut app = vs_sim::build_app_with(&config);
                            vs_sim::players::set_local(&mut app.world, vs_sim::players::PlayerId(player));
                            mirror = Some(app);
                            say(&mut ws, &ClientMsg::Watch(Feed::Blocks)).await?;
                        }
                        game = Some((View::new(player, n, config), s.script_for(player)));
                        say(&mut ws, &ClientMsg::Watch(Feed::State)).await?;
                        say(&mut ws, &ClientMsg::Watch(Feed::Tiles)).await?;
                    }
                    ServerMsg::Ping { seq, rtt_ms } => {
                        // (The first pings have nothing measured yet.)
                        if seq > players as u32 {
                            m.rtt_ms.push(rtt_ms as f64);
                        }
                        say(&mut ws, &ClientMsg::Pong(seq)).await?;
                    }
                    ServerMsg::Refused(why) => return Err(format!("{name}: refused: {why}")),
                    ServerMsg::Notice(why) => m.notices.push(why),
                    ServerMsg::Blocks(b) => {
                        if let Some(app) = mirror.as_mut() {
                            m.blocks_kb.push(text.len() as f64 / 1024.0);
                            m.blocks_wire_kb.push(wire as f64 / 1024.0);
                            let t = Instant::now();
                            vs_sim::replica::apply_blocks(&mut app.world, &b);
                            m.apply_ms.push(t.elapsed().as_secs_f64() * 1000.0);
                        }
                    }
                    msg @ ServerMsg::State(_) => {
                        let now = Instant::now();
                        if let Some(prev) = last_records {
                            m.gap_ms.push((now - prev).as_secs_f64() * 1000.0);
                        }
                        last_records = Some(now);
                        m.records_kb.push(text.len() as f64 / 1024.0);
                        m.records_wire_kb.push(wire as f64 / 1024.0);
                        if let Some((v, _)) = game.as_mut() {
                            v.take(msg);
                        }
                    }
                    msg => {
                        if let Some((v, _)) = game.as_mut() {
                            v.take(msg);
                        }
                    }
                }
            }
        }
        let Some((v, script)) = game.as_mut() else { continue };
        // The match's clock between updates: the feeds come only after turns that changed
        // something, and the server runs a turn of TURN_TICKS every turn_ms (as documented).
        if v.records.tick > heard.1 || heard.0.is_none() && v.records.player.is_some() {
            heard = (Some(Instant::now()), v.records.tick);
        }
        if let Some(at) = heard.0 {
            let turns = (at.elapsed().as_secs_f64() * 1000.0 / turn_ms as f64) as u64;
            v.saw_tick(heard.1 + turns * vs_net_protocol::TURN_TICKS as u64);
        }
        // How far behind the server's clock this client's game is.
        if v.records.player.is_some() {
            let (start, first) = *clock.get_or_insert((Instant::now(), v.records.tick));
            if sampled.elapsed() >= Duration::from_secs(1) {
                sampled = Instant::now();
                let due = first as f64 + start.elapsed().as_secs_f64() * 1000.0 / turn_ms as f64 * vs_net_protocol::TURN_TICKS as f64;
                m.behind.push((due - v.records.tick as f64).max(0.0));
            }
        }
        script.update(v);
        for msg in v.flush() {
            say(&mut ws, &msg).await?;
        }
        if v.now() >= until || (o.stop_when_settled && script.settled(until)) {
            let _ = ws.close(None).await;
            let (view, script) = game.take().expect("the game");
            return Ok(Played { view, script, measured: m });
        }
    }
}

/// The server's log: its matches' minute reports go into the report (and to stderr while it runs).
static SERVER_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ECHO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Collect;

impl log::Log for Collect {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }

    fn log(&self, r: &log::Record) {
        let line = r.args().to_string();
        if ECHO.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!("  [server] {line}");
        }
        if line.contains(": minute:") {
            SERVER_LOG.lock().unwrap_or_else(|e| e.into_inner()).push(line);
        }
    }

    fn flush(&self) {}
}

fn collect_server_log(echo: bool) {
    ECHO.store(echo, std::sync::atomic::Ordering::Relaxed);
    if log::set_logger(&Collect).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

fn take_server_log() -> Vec<String> {
    std::mem::take(&mut *SERVER_LOG.lock().unwrap_or_else(|e| e.into_inner()))
}
