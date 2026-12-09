//! Real server, real WebSockets, headless clients that show the matches the server runs: each
//! builds the match's world, keeps it from the server's feeds (blocks and records) and sends its
//! player's commands.

use vs_game::records::Records;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use vs_core::App;
use vs_core::glam::IVec2;
use vs_game::actions::{Action, Plan, UpgradeTarget};
use vs_game::commands::{Answer, RefusalCode};
use vs_game::maps::MatchMode;
use vs_game::players::{PerPlayer, PlayerId};
use vs_net_protocol::{ClientMsg, PROTOCOL, ServerMsg, decode, encode, version};

/// A small map (384 blocks across): every client builds the whole world, and these tests are
/// about the server, not the size of the map.
fn small_world() -> vs_game::maps::WorldSettings {
    vs_game::maps::WorldSettings { half_chunks: 6, river_x: 60.0, river_amplitude: 18.0, river_wavelength: 240.0, spawn_radius: 100.0, extra_rivers: 1, ..Default::default() }
}

async fn start_server(turn_ms: u64, config: vs_game::maps::GameConfig) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut options = vs_server::Options::new((&config).into());
    options.turn_ms = turn_ms;
    tokio::spawn(vs_server::serve(listener, options));
    format!("ws://{addr}/ws")
}

fn creative() -> vs_game::maps::GameConfig {
    vs_game::maps::GameConfig { world: small_world(), creative: true, ..Default::default() }
}

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn say(ws: &mut Socket, msg: &ClientMsg) {
    ws.send(Message::Text(encode(msg).into())).await.unwrap();
}

/// How a test client gets into a match: one hosts a lobby and starts it once enough players have
/// joined; the others find it in the list and join.
#[derive(Clone, Copy)]
enum Role {
    Host { players: u8, mode: MatchMode },
    Guest,
}

/// Walks the lobby part of a client's connection, one server message at a time.
struct Lobbying {
    role: Role,
    name: String,
    asked: bool,
    started: bool,
}

impl Lobbying {
    fn new(role: Role, name: &str) -> Self {
        Self { role, name: name.into(), asked: false, started: false }
    }

    async fn on(&mut self, ws: &mut Socket, msg: &ServerMsg) {
        match (self.role, msg) {
            (Role::Host { players, mode }, ServerMsg::Lobbies(_)) if !self.asked => {
                self.asked = true;
                say(ws, &ClientMsg::CreateLobby { name: String::new(), player: self.name.clone(), max_players: players, mode, private: false }).await;
            }
            (Role::Host { players, .. }, ServerMsg::Lobby(view)) if view.players.len() >= players as usize && !self.started => {
                self.started = true;
                say(ws, &ClientMsg::StartGame).await;
            }
            (Role::Guest, ServerMsg::Lobbies(list)) if !self.started => match list.first() {
                Some(lobby) => {
                    self.started = true;
                    say(ws, &ClientMsg::JoinLobby { code: lobby.code.clone(), player: self.name.clone() }).await;
                }
                None => {
                    // The host hasn't opened it yet.
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    say(ws, &ClientMsg::ListLobbies).await;
                }
            },
            _ => {}
        }
    }
}

/// What a client does as its game goes: given its player number, its game and the game's tick,
/// the commands to send; and whether it's done (it then stops with its game).
trait Play: Send {
    fn act(&mut self, me: u8, app: &mut App, tick: u64) -> Vec<Action>;
    fn done(&mut self, me: u8, app: &mut App, tick: u64) -> bool;
}

/// Plays until done. `drop_at`: leave at this tick and come back with the token (the game is
/// then rebuilt from what the server sends). Its number and game at the end.
async fn client(url: String, role: Role, name: &'static str, play: impl Play, drop_at: Option<u64>) -> (u8, App) {
    let (me, app, _) = answered_client(url, role, name, play, drop_at).await;
    (me, app)
}

/// [`client`], also returning the answers to its commands (numbered 1, 2, … in the order given).
async fn answered_client(url: String, role: Role, name: &'static str, mut play: impl Play, drop_at: Option<u64>) -> (u8, App, Vec<Answer>) {
    let (mut seq, mut answers) = (0u32, Vec::new());
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    // (Compressed, as our own client asks: the bigger messages come as binary frames.)
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version(), compress: true }).await;
    let mut lobbying = Lobbying::new(role, name);
    let (mut app, mut me, mut code, mut token, mut dropped) = (None::<App>, 0u8, String::new(), String::new(), false);
    loop {
        let Some(Ok(msg)) = ws.next().await else { panic!("{name}: connection closed") };
        let (msg, binary) = match msg {
            Message::Binary(b) => (Message::Text(vs_net_protocol::inflate(&b).unwrap().into()), true),
            m => (m, false),
        };
        match msg {
            Message::Text(t) => {
                assert_eq!(binary, t.len() >= vs_net_protocol::COMPRESS_FROM, "{name}: big messages (only) come compressed");
                let msg = decode::<ServerMsg>(&t).unwrap();
                lobbying.on(&mut ws, &msg).await;
                match msg {
                    ServerMsg::Lobby(v) if code.is_empty() => code = v.code,
                    // The match began, or we're back in it: the world from the config, then the
                    // feeds (as the page does).
                    ServerMsg::Start { config, player, token: tk, .. } => {
                        (me, token) = (player, tk);
                        app = Some(vs_game::build_app_as(&config.to_config().unwrap(), PlayerId(player)));
                        say(&mut ws, &ClientMsg::Watch(vs_net_protocol::Feed::Blocks)).await;
                        say(&mut ws, &ClientMsg::Watch(vs_net_protocol::Feed::State)).await;
                    }
                    ServerMsg::Blocks(b) => {
                        if let Some(a) = app.as_mut() {
                            vs_game::feed::take_blocks(&mut a.world, &b);
                        }
                    }
                    ServerMsg::State(s) => {
                        if let Some(a) = app.as_mut() {
                            vs_game::feed::take_state(&mut a.world, &s);
                        }
                    }
                    ServerMsg::Ping { seq, .. } => say(&mut ws, &ClientMsg::Pong(seq)).await,
                    ServerMsg::Answers(list) => answers.extend(list),
                    ServerMsg::Refused(why) | ServerMsg::Notice(why) | ServerMsg::RejoinFailed(why) => panic!("{name}: {why}"),
                    _ => {}
                }
            }
            _ => continue,
        }
        let Some(a) = app.as_mut() else { continue };
        let tick = a.world.resource::<vs_core::Time>().tick;
        let cmds = play.act(me, a, tick);
        if !cmds.is_empty() {
            let numbered = cmds
                .into_iter()
                .map(|c| {
                    seq += 1;
                    (seq, c)
                })
                .collect();
            say(&mut ws, &ClientMsg::Actions(numbered)).await;
        }
        if drop_at.is_some_and(|d| tick >= d) && !dropped {
            dropped = true;
            drop(ws);
            tokio::time::sleep(Duration::from_millis(200)).await;
            let (w, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
            ws = w;
            say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version(), compress: true }).await;
            say(&mut ws, &ClientMsg::Rejoin { code: code.clone(), token: token.clone() }).await;
            app = None;
            continue;
        }
        if play.done(me, a, tick) {
            return (me, app.take().unwrap(), answers);
        }
    }
}

/// Gives `cmds` once past tick `at`, and plays until tick `until`.
struct Script {
    at: u64,
    cmds: Vec<Action>,
    until: u64,
}

impl Play for Script {
    fn act(&mut self, _: u8, _: &mut App, tick: u64) -> Vec<Action> {
        if tick > self.at { std::mem::take(&mut self.cmds) } else { Vec::new() }
    }
    fn done(&mut self, _: u8, _: &mut App, tick: u64) -> bool {
        tick >= self.until
    }
}

fn train_two(until: u64) -> Script {
    Script { at: 30, cmds: vec![Action::Train { unit: "worker".into(), at: None }, Action::Train { unit: "worker".into(), at: None }], until }
}

/// Player `p`'s workers, by a client's records.
fn workers(app: &mut App, p: u8) -> u32 {
    let book = app.world.resource::<vs_game::rules::RuleBook>().clone();
    app.world.resource::<Records>().count(&book, p).workers
}

/// A client that doesn't build the world itself needs only the protocol number (no game
/// version): it plays, everything it hears is JSON, and the blocks (on top of the world as the
/// server's build generates it) aren't for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_without_the_game_version_plays_but_does_not_get_the_blocks() {
    let url = start_server(10, creative()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    ws.send(Message::Text(format!(r#"{{"Hello": {{"protocol": {PROTOCOL}}}}}"#).into())).await.unwrap();
    say(&mut ws, &ClientMsg::CreateLobby { name: String::new(), player: "Bot".into(), max_players: 1, mode: MatchMode::Coop { waves: 5 }, private: true }).await;
    let (mut started, mut pings, mut refused) = (false, 0, false);
    tokio::time::timeout(Duration::from_secs(60), async {
        while pings < 3 || !refused {
            match ws.next().await {
                Some(Ok(Message::Binary(_))) => panic!("binary for a JSON client"),
                Some(Ok(Message::Text(t))) => match decode::<ServerMsg>(&t).unwrap() {
                    ServerMsg::Lobby(_) if !started => {
                        started = true;
                        say(&mut ws, &ClientMsg::StartGame).await;
                    }
                    ServerMsg::Start { .. } => say(&mut ws, &ClientMsg::Watch(vs_net_protocol::Feed::Blocks)).await,
                    ServerMsg::Notice(why) if why.contains("version") => refused = true,
                    ServerMsg::Blocks(_) => panic!("blocks for a client without the game version"),
                    ServerMsg::Ping { seq, .. } => {
                        pings += 1;
                        say(&mut ws, &ClientMsg::Pong(seq)).await;
                    }
                    ServerMsg::Refused(why) | ServerMsg::Notice(why) => panic!("{why}"),
                    _ => {}
                },
                Some(Ok(_)) => {}
                _ => panic!("connection closed"),
            }
        }
    })
    .await
    .expect("three seconds of a running match");
}

/// The 2D reference client speaks the server's protocol number.
#[test]
fn the_javascript_client_speaks_this_protocol() {
    let js = include_str!("../../../clients/2d/protocol.js");
    assert!(js.contains(&format!("export const PROTOCOL = {PROTOCOL};")), "clients/2d/protocol.js: set PROTOCOL to {PROTOCOL}");
}

/// The headless JavaScript client (`clients/2d/bot.mjs`, no game code: the documented protocol
/// only) plays the headless client's `smoke` scenario: trains a worker, fells trees and digs a
/// pit, and sees all three. Needs Node (with WebSocket: 22+, or 20+ with a flag); without it,
/// says so and passes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_javascript_bot_plays_a_match() {
    let node = |args: &[&str]| std::process::Command::new("node").args(args).output();
    let flag = match node(&["-e", "process.exit(typeof WebSocket === 'function' ? 0 : 1)"]) {
        Err(_) => {
            eprintln!("node isn't installed: skipping the JavaScript bot");
            return;
        }
        Ok(o) if o.status.success() => None,
        Ok(_) => Some("--experimental-websocket"),
    };
    let url = start_server(10, creative()).await;
    let bot = concat!(env!("CARGO_MANIFEST_DIR"), "/../../clients/2d/bot.mjs");
    let args: Vec<String> = flag.into_iter().chain([bot, url.as_str()]).map(String::from).collect();
    let out = tokio::task::spawn_blocking(move || std::process::Command::new("node").args(&args).output()).await.unwrap().expect("node runs");
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    println!("{stdout}");
    assert!(out.status.success(), "the bot failed: {stdout}{stderr}");
}

/// The JavaScript layout (`clients/2d/layout.js`) draws the map exactly as the game's own
/// (`vs_core::lattice`): every shape, cells and points all over (negative ones too). Needs Node;
/// without it, says so and passes.
#[test]
fn the_javascript_layout_matches_the_games() {
    use vs_core::glam::{IVec2, Vec2};
    use vs_core::lattice::{self, Shape};
    if std::process::Command::new("node").arg("--version").output().is_err() {
        eprintln!("node isn't installed: skipping the layout check");
        return;
    }
    let p = |v: Vec2| [v.x, v.y];
    let mut cases = Vec::new();
    for shape in Shape::ALL {
        for z in -5..5 {
            for x in -5..5 {
                let cell = IVec2::new(x, z);
                let point = Vec2::new(x as f32 + 0.37, z as f32 + 0.81);
                let plane = Vec2::new(x as f32 * 0.93 + 0.21, z as f32 * 0.77 + 0.49);
                cases.push(serde_json::json!({
                    "shape": shape.name(), "cell": [x, z], "point": p(point), "plane": p(plane),
                    "center": p(lattice::center(shape, cell)),
                    "polygon": lattice::polygon(shape, cell).into_iter().map(p).collect::<Vec<_>>(),
                    "gap": lattice::gap(shape, cell).map(|g| g.into_iter().map(p).collect::<Vec<_>>()),
                    "to_plane": p(lattice::to_plane(shape, point)),
                    "from_plane": p(lattice::from_plane(shape, plane)),
                    "cell_at": lattice::cell_at(shape, plane).to_array(),
                }));
            }
        }
    }
    use std::io::Write;
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../clients/2d/layout_check.mjs");
    let mut child = std::process::Command::new("node").arg(script).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().expect("node runs");
    child.stdin.take().unwrap().write_all(serde_json::to_string(&cases).unwrap().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    println!("{stdout}");
    assert!(out.status.success(), "the layouts differ: {stdout}{stderr}");
}

/// The 2D client's page and scripts are served at /2d/.
#[tokio::test]
async fn the_2d_client_is_served() {
    let url = start_server(50, creative()).await;
    let http = url.replace("ws://", "").replace("/ws", "");
    for (path, has) in [("/2d/", "<canvas"), ("/2d/client.js", "applyState"), ("/2d/protocol.js", "PROTOCOL"), ("/2d/layout.js", "cellAt")] {
        let mut s = tokio::net::TcpStream::connect(&http).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut body = String::new();
        s.read_to_string(&mut body).await.unwrap();
        assert!(body.starts_with("HTTP/1.1 200") && body.contains(has), "{path}: {}", &body[..body.len().min(200)]);
    }
}

#[tokio::test]
async fn wrong_versions_are_refused() {
    let url = start_server(50, creative()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: "0.0.1".into(), compress: false }).await;
    let Some(Ok(Message::Text(t))) = ws.next().await else { panic!("no reply") };
    assert!(matches!(decode::<ServerMsg>(&t).unwrap(), ServerMsg::Refused(_)));
}

/// Two clients show the match the server runs, one of which drops out and comes back. Both end
/// up showing the same game, with the orders each gave.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_players_show_the_same_match_and_one_rejoins() {
    let url = start_server(10, creative()).await;
    let ann = tokio::spawn(client(url.clone(), Role::Host { players: 2, mode: MatchMode::Coop { waves: 5 } }, "Ann", train_two(3000), None));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bea = tokio::spawn(client(url.clone(), Role::Guest, "Bea", train_two(3200), Some(1500)));
    let (a, mut ann) = tokio::time::timeout(Duration::from_secs(120), ann).await.expect("Ann finishes").unwrap();
    let (b, mut bea) = tokio::time::timeout(Duration::from_secs(120), bea).await.expect("Bea finishes").unwrap();
    assert_ne!(a, b);
    // Each player's two trained workers are there, on both screens.
    for app in [&mut ann, &mut bea] {
        for p in [a, b] {
            let n = workers(app, p);
            assert!(n >= 8, "player {p} has {n} workers");
        }
    }
    // Bea (back after dropping out) shows what the server has.
    let (fa, fb) = (ann.world.resource::<Records>().units().count(), bea.world.resource::<Records>().units().count());
    assert!(fb >= fa.saturating_sub(5), "Bea sees the units ({fb} vs {fa})");
}

/// Every command gets an answer under its number, and only its sender hears it: done, or
/// refused and why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_player_hears_what_came_of_their_commands() {
    let url = start_server(10, creative()).await;
    // 1: train a worker (done). 2: upgrade the keep without the goods (not enough). 3: a
    // building nobody has (not found).
    let cmds = vec![Action::Train { unit: "worker".into(), at: None }, Action::Upgrade { target: UpgradeTarget::Keep }, Action::Destroy { id: 999_999 }];
    let ann = tokio::spawn(answered_client(url.clone(), Role::Host { players: 2, mode: MatchMode::Coop { waves: 5 } }, "Ann", Script { at: 30, cmds, until: 400 }, None));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bea = tokio::spawn(answered_client(url, Role::Guest, "Bea", Script { at: u64::MAX, cmds: Vec::new(), until: 400 }, None));
    let (_, _, ann) = tokio::time::timeout(Duration::from_secs(120), ann).await.expect("Ann finishes").unwrap();
    let (_, _, bea) = tokio::time::timeout(Duration::from_secs(120), bea).await.expect("Bea finishes").unwrap();
    assert!(bea.is_empty(), "Bea gave no orders and hears nothing of Ann's: {bea:?}");
    assert_eq!(ann.len(), 3, "{ann:?}");
    assert_eq!(ann[0], Answer::Done { seq: 1 });
    assert!(matches!(&ann[1], Answer::Refused { seq: 2, reason } if reason.code == RefusalCode::NotEnough && reason.text.contains("Not enough")), "{:?}", ann[1]);
    assert!(matches!(&ann[2], Answer::Refused { seq: 3, reason } if reason.code == RefusalCode::NotFound), "{:?}", ann[2]);
}

/// A client asks what an action would do and gets its plan under its number, while nothing
/// is done.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plans_come_back_without_anything_being_done() {
    let url = start_server(10, creative()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version(), compress: false }).await;
    say(&mut ws, &ClientMsg::CreateLobby { name: String::new(), player: "Ann".into(), max_players: 1, mode: MatchMode::Coop { waves: 5 }, private: true }).await;
    let mut plans: Vec<(u32, Plan)> = Vec::new();
    let (mut started, mut asked) = (false, false);
    tokio::time::timeout(Duration::from_secs(60), async {
        while plans.len() < 2 {
            let Some(Ok(msg)) = ws.next().await else { panic!("connection closed") };
            let Message::Text(t) = msg else { continue };
            match decode::<ServerMsg>(&t).unwrap() {
                ServerMsg::Lobby(_) if !started => {
                    started = true;
                    say(&mut ws, &ClientMsg::StartGame).await;
                }
                ServerMsg::Start { .. } if !asked => {
                    asked = true;
                    say(&mut ws, &ClientMsg::Plan { seq: 1, action: Action::Train { unit: "worker".into(), at: None } }).await;
                    let far = Action::Place { kind: vs_game::buildings::BuildingKind::House, tiles: vec![[100_000, 100_000]] };
                    say(&mut ws, &ClientMsg::Plan { seq: 2, action: far }).await;
                }
                ServerMsg::Planned { seq, plan } => plans.push((seq, plan)),
                ServerMsg::Ping { seq, .. } => say(&mut ws, &ClientMsg::Pong(seq)).await,
                ServerMsg::Refused(why) | ServerMsg::Notice(why) => panic!("{why}"),
                _ => {}
            }
        }
    })
    .await
    .expect("both plans came back");
    plans.sort_by_key(|(seq, _)| *seq);
    assert_eq!(plans[0].1.cost, vec![(vs_game::actions::Resource::Food, 20)]);
    assert!(plans[0].1.problem.is_none(), "{:?}", plans[0].1);
    let off_map = plans[1].1.problem.as_ref().expect("a house off the map can't be built");
    assert_eq!(off_map.code, RefusalCode::Blocked, "{off_map:?}");
}

/// A client that knows nothing of voxels: it watches the tiles, finds its keep and the ground
/// beside it on the map, digs there, and sees the tiles go down.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_sees_the_world_as_tiles_and_its_digging_in_them() {
    use vs_game::tiles::{Ground, Map, Tile};
    let url = start_server(10, creative()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version(), compress: false }).await;
    say(&mut ws, &ClientMsg::CreateLobby { name: String::new(), player: "Ann".into(), max_players: 1, mode: MatchMode::Coop { waves: 5 }, private: true }).await;
    let mut tiles: std::collections::BTreeMap<[i32; 2], Tile> = Default::default();
    let mut map: Option<Map> = None;
    let mut pit: Vec<([i32; 2], i16)> = Vec::new();
    let mut started = false;
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let Some(Ok(msg)) = ws.next().await else { panic!("connection closed") };
            let Message::Text(t) = msg else { continue };
            match decode::<ServerMsg>(&t).unwrap() {
                ServerMsg::Lobby(_) if !started => {
                    started = true;
                    say(&mut ws, &ClientMsg::StartGame).await;
                }
                ServerMsg::Start { .. } => say(&mut ws, &ClientMsg::Watch(vs_net_protocol::Feed::Tiles)).await,
                ServerMsg::Map(m) => {
                    for r in &m.regions {
                        for (i, t) in r.tiles().enumerate() {
                            if let Some(t) = t {
                                tiles.insert([r.at[0] + i as i32 % r.size[0] as i32, r.at[1] + i as i32 / r.size[0] as i32], t);
                            }
                        }
                    }
                    // The keep's east edge, then a 3×3 pit eight tiles past it.
                    let east = tiles.iter().filter(|(_, t)| t.ground == Ground::Keep).map(|(at, _)| *at).max_by_key(|at| (at[0], -at[1])).expect("a keep on the map");
                    let c = [east[0] + 8, east[1]];
                    pit = (-1..=1).flat_map(|dz| (-1..=1).map(move |dx| [c[0] + dx, c[1] + dz])).map(|at| (at, tiles[&at].height)).collect();
                    let floor = pit.iter().map(|(_, h)| *h).min().unwrap() - 1;
                    let area = vs_game::actions::Rect { min: [c[0] - 1, c[1] - 1], max: [c[0] + 1, c[1] + 1] };
                    say(&mut ws, &ClientMsg::Actions(vec![(1, Action::Dig { area, floor: floor as i32, steps: true })])).await;
                    map = Some(m);
                }
                ServerMsg::Tiles(changes) => {
                    for c in changes.tiles {
                        tiles.insert(c.at, c.tile);
                    }
                    if !pit.is_empty() && pit.iter().all(|(at, h)| tiles[at].height < *h) {
                        break;
                    }
                }
                ServerMsg::Answers(a) => assert!(matches!(a.as_slice(), [Answer::Done { seq: 1 }]), "{a:?}"),
                ServerMsg::Ping { seq, .. } => say(&mut ws, &ClientMsg::Pong(seq)).await,
                ServerMsg::Refused(why) | ServerMsg::Notice(why) => panic!("{why}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the pit shows in the tiles");
    let map = map.unwrap();
    // Fog of war: the map came with what the player has seen (round its keep), not all of it.
    assert!(tiles.len() > 500 && tiles.len() < (map.width * map.depth) as usize / 2, "{} of {} tiles seen", tiles.len(), map.width * map.depth);
}

/// A client that knows nothing of the simulation's components: it watches the records, sees
/// its workers and keep, trains a worker and sees it appear.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_sees_the_game_as_records_and_its_new_worker_in_them() {
    use vs_game::view::Thing;
    let url = start_server(10, creative()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version(), compress: false }).await;
    say(&mut ws, &ClientMsg::CreateLobby { name: String::new(), player: "Ann".into(), max_players: 1, mode: MatchMode::Coop { waves: 5 }, private: true }).await;
    let mut things: std::collections::BTreeMap<u32, Thing> = Default::default();
    let mut started = false;
    let mut start_workers = None;
    let workers = |things: &std::collections::BTreeMap<u32, Thing>| things.values().filter(|t| matches!(t, Thing::Unit(u) if u.kind == "worker" && u.owner == Some(0))).count();
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let Some(Ok(msg)) = ws.next().await else { panic!("connection closed") };
            let Message::Text(t) = msg else { continue };
            match decode::<ServerMsg>(&t).unwrap() {
                ServerMsg::Lobby(_) if !started => {
                    started = true;
                    say(&mut ws, &ClientMsg::StartGame).await;
                }
                ServerMsg::Start { .. } => say(&mut ws, &ClientMsg::Watch(vs_net_protocol::Feed::State)).await,
                ServerMsg::State(s) => {
                    if s.full {
                        things.clear();
                    }
                    for t in s.spawned.into_iter().chain(s.changed) {
                        things.insert(t.id(), t);
                    }
                    for (id, by) in s.moved.iter() {
                        if let Some(t) = things.get_mut(&id) {
                            t.move_by(by);
                        }
                    }
                    for id in s.gone {
                        things.remove(&id);
                    }
                    if let Some(p) = s.player
                        && start_workers.is_none()
                    {
                        start_workers = Some(workers(&things));
                        assert!(p.keep.id.is_some() && !p.keep.fallen, "{:?}", p.keep);
                        say(&mut ws, &ClientMsg::Actions(vec![(1, Action::Train { unit: "worker".into(), at: None })])).await;
                    }
                    if start_workers.is_some_and(|n| workers(&things) > n) {
                        break;
                    }
                }
                ServerMsg::Answers(a) => assert!(matches!(a.as_slice(), [Answer::Done { seq: 1 }]), "{a:?}"),
                ServerMsg::Ping { seq, .. } => say(&mut ws, &ClientMsg::Pong(seq)).await,
                ServerMsg::Refused(why) | ServerMsg::Notice(why) => panic!("{why}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the new worker shows in the records");
    assert_eq!(start_workers, Some(vs_game::maps::StartSettings::default().workers as usize));
}

/// Two lobbies on one server, each its own match with its own orders. Once the first is running
/// it's off the list, so the second pair's guest finds only their host.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_matches_run_side_by_side() {
    let url = start_server(10, creative()).await;
    let coop = Role::Host { players: 2, mode: MatchMode::Coop { waves: 5 } };
    let idle = || Script { at: u64::MAX, cmds: Vec::new(), until: 900 };
    // Match one: both players train workers.
    let one = [tokio::spawn(client(url.clone(), coop, "Ann", train_two(900), None)), tokio::spawn(client(url.clone(), Role::Guest, "Bea", train_two(900), None))];
    // Wait until the first match is on its way (off the list) before opening the second.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // Match two: nobody does anything.
    let two = [tokio::spawn(client(url.clone(), coop, "Cy", idle(), None)), tokio::spawn(client(url, Role::Guest, "Di", idle(), None))];
    let mut games = Vec::new();
    for t in one.into_iter().chain(two) {
        games.push(tokio::time::timeout(Duration::from_secs(120), t).await.expect("finished in time").unwrap());
    }
    let start = vs_game::maps::StartSettings::default().workers as u32;
    for (i, (_, app)) in games.iter_mut().enumerate() {
        let trained = i < 2;
        for p in [0, 1] {
            let n = workers(app, p);
            assert_eq!(n, start + if trained { 2 } else { 0 }, "game {i}, player {p}: {n} workers");
        }
    }
    assert_ne!(games[0].0, games[1].0);
    assert_ne!(games[2].0, games[3].0);
}

/// A bot: builds two bolt turrets beside its own keep, calls its own wave, and plays until the
/// match is decided (or `until` ticks).
struct Bot {
    ordered: bool,
    until: u64,
}

impl Play for Bot {
    fn act(&mut self, me: u8, app: &mut App, tick: u64) -> Vec<Action> {
        if self.ordered || tick < 10 {
            return Vec::new();
        }
        self.ordered = true;
        let k = app.world.resource::<PerPlayer<vs_game::keep::Keep>>()[PlayerId(me)].base;
        let kind = vs_game::buildings::BuildingKind::Turret(vs_game::turrets::TurretKind::Bolt);
        let mut cmds: Vec<_> = [IVec2::new(7, 0), IVec2::new(-7, 0)].into_iter().map(|d| Action::Place { kind, tiles: vec![(IVec2::new(k.x, k.z) + d).to_array()] }).collect();
        cmds.push(Action::CallWave);
        cmds
    }
    fn done(&mut self, _: u8, app: &mut App, tick: u64) -> bool {
        app.world.resource::<Records>().player.as_ref().is_some_and(|p| p.over) || tick >= self.until
    }
}

/// Four bot players in one match, each fighting off its own wave at its own keep: a co-op match
/// won together, as every client sees it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_bots_survive_their_own_waves_together() {
    // A compact four-keep map, short weak first waves, co-op to one wave beaten.
    let config = vs_game::maps::GameConfig {
        players: 4,
        world: vs_game::maps::WorldSettings { half_chunks: 9, river_x: 90.0, river_amplitude: 25.0, river_wavelength: 360.0, spawn_radius: 120.0, extra_rivers: 1, ..Default::default() },
        enemies: vs_game::maps::EnemySettings { first_wave: 2, health: 3.0, ..Default::default() },
        ..Default::default()
    };
    let url = start_server(8, config).await;
    let roles = [Role::Host { players: 4, mode: MatchMode::Coop { waves: 1 } }, Role::Guest, Role::Guest, Role::Guest];
    let names = ["Ann", "Bea", "Cy", "Di"];
    let bots: Vec<_> = roles.into_iter().zip(names).map(|(role, name)| tokio::spawn(client(url.clone(), role, name, Bot { ordered: false, until: 12_000 }, None))).collect();
    let mut mes = Vec::new();
    for b in bots {
        let (me, app) = tokio::time::timeout(Duration::from_secs(300), b).await.expect("finished in time").unwrap();
        let records = app.world.resource::<Records>();
        let waves: Vec<u32> = records.players.iter().map(|s| s.wave).collect();
        let won = records.player.as_ref().is_some_and(|p| p.won);
        println!("player {me}: waves {waves:?}, won {won}, over {:?}, tick {}, stats {:?}", records.player.as_ref().map(|p| p.over), records.tick, records.player.as_ref().map(|p| (p.wave.number, p.stats.enemies_killed)));
        assert_eq!(waves, [1, 1, 1, 1], "everyone beat their own first wave");
        assert!(won, "a co-op win for all four (player {me})");
        mes.push(me);
    }
    mes.sort();
    assert_eq!(mes, [0, 1, 2, 3], "four players");
}

/// A player whose connection goes quiet (a phone asleep, a dropped network, no goodbye) is let
/// go; once nobody is left the match closes, and coming back to it is refused rather than
/// rejoining a dead game.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_match_everyone_has_silently_left_closes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let mut options = vs_server::Options::new((&creative()).into());
    options.turn_ms = 20;
    options.silent_limit = Duration::from_millis(900);
    tokio::spawn(vs_server::serve(listener, options));
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version(), compress: false }).await;
    say(&mut ws, &ClientMsg::CreateLobby { name: String::new(), player: "Ann".into(), max_players: 2, mode: MatchMode::Coop { waves: 5 }, private: false }).await;
    let (mut code, mut token) = (String::new(), String::new());
    while token.is_empty() {
        let t = match ws.next().await {
            Some(Ok(Message::Text(t))) => t,
            Some(Ok(_)) => continue,
            _ => panic!("connection closed"),
        };
        match decode::<ServerMsg>(&t).unwrap() {
            ServerMsg::Lobby(v) if code.is_empty() => {
                code = v.code;
                say(&mut ws, &ClientMsg::StartGame).await;
            }
            ServerMsg::Start { token: t, .. } => token = t,
            _ => {}
        }
    }
    // Stop reading or answering anything: the socket stays open but goes quiet. The server
    // hangs up on it.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(m)) = ws.next().await {
            if matches!(m, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the server let the silent connection go");
    drop(ws);
    // Back with the token: the match is gone.
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version(), compress: false }).await;
    say(&mut ws, &ClientMsg::Rejoin { code, token }).await;
    let answer = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let t = match ws.next().await {
                Some(Ok(Message::Text(t))) => t,
                Some(Ok(_)) => continue,
                _ => panic!("connection closed"),
            };
            match decode::<ServerMsg>(&t).unwrap() {
                ServerMsg::RejoinFailed(why) => return Err(why),
                ServerMsg::Start { .. } => return Ok(()),
                _ => {}
            }
        }
    })
    .await
    .expect("an answer");
    assert!(answer.is_err(), "the match closed once its only player went quiet");
}
