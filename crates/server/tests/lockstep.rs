//! Real server, real WebSockets, two headless game clients in lockstep.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use vs_core::glam::IVec2;
use vs_game::commands::{CommandQueue, DesignationKind, PlayerCommand};
use vs_game::maps::MatchMode;
use vs_net_protocol::{ClientMsg, Lockstep, PROTOCOL, ServerMsg, decode, encode, version};

/// Tests that time how the clients keep pace run one at a time: sharing the machine with another
/// game would slow them for reasons that have nothing to do with the server.
static TIMED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn timed() -> tokio::sync::MutexGuard<'static, ()> {
    TIMED.lock().await
}

/// A small map (384 blocks across): every client simulates the whole world, and these tests are
/// about the server, not the size of the map.
fn small_world() -> vs_game::maps::WorldSettings {
    vs_game::maps::WorldSettings { half_chunks: 6, river_x: 60.0, river_amplitude: 18.0, river_wavelength: 240.0, spawn_radius: 100.0, extra_rivers: 1, ..Default::default() }
}

async fn start_server(turn_ms: u64) -> String {
    start_server_with(turn_ms, vs_game::maps::GameConfig { world: small_world(), ..Default::default() }).await
}

async fn start_server_with(turn_ms: u64, config: vs_game::maps::GameConfig) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut options = vs_server::Options::new((&config).into());
    options.turn_ms = turn_ms;
    // (These tests play lockstep clients; `server_run` below tests matches the server runs.)
    options.lockstep = true;
    tokio::spawn(vs_server::serve(listener, options));
    format!("ws://{addr}/ws")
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

#[derive(Default)]
struct Report {
    hashes: Vec<(u64, u64)>,
    desyncs: usize,
    /// (when, next turn to run), sampled as the client goes.
    progress: Vec<(Instant, u32)>,
    /// The player number the server gave this client.
    me: usize,
    /// Workers each player had at the end.
    workers: Vec<u32>,
    /// Workers each player trained and lost.
    trained_lost: Vec<(u32, u32)>,
}

/// Play until `turns` turns have run. `script`: commands to issue at given turns. `nap`: stop
/// reading for a while at this turn (a throttled background tab).
async fn client(url: String, role: Role, turns: u32, script: Vec<(u32, PlayerCommand)>, nap: Option<(u32, Duration)>, report: Arc<Mutex<Report>>) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.expect("connect");
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version() }).await;
    let mut lobbying = Lobbying::new(role, "tester");
    let mut app = None;
    let mut lock = Lockstep::default();
    let mut script = script.into_iter().peekable();
    let mut napped = false;
    while let Some(Ok(msg)) = ws.next().await {
        let Message::Text(text) = msg else { continue };
        let msg = decode::<ServerMsg>(&text).unwrap();
        lobbying.on(&mut ws, &msg).await;
        match msg {
            ServerMsg::Start { config, turn_ticks, player, .. } => {
                report.lock().unwrap().me = player as usize;
                app = Some(vs_game::build_app_as(&config.to_config().unwrap(), vs_game::players::PlayerId(player)));
                lock = Lockstep::new(turn_ticks);
            }
            ServerMsg::Turn { n, cmds } => lock.push_turn(n, cmds),
            ServerMsg::Desync { .. } => report.lock().unwrap().desyncs += 1,
            ServerMsg::Refused(why) | ServerMsg::Notice(why) => panic!("refused: {why}"),
            _ => {}
        }
        let Some(app) = app.as_mut() else { continue };
        // Local input goes to the server, not into the game.
        while script.peek().is_some_and(|(t, _)| *t <= lock.next_turn()) {
            let (_, c) = script.next().unwrap();
            app.world.resource_mut::<CommandQueue>().push(c);
        }
        if let Some(m) = lock.outgoing_commands(app) {
            ws.send(Message::Text(encode(&m).into())).await.unwrap();
        }
        lock.run(app, 8);
        for h in lock.outgoing_hashes() {
            if let ClientMsg::Hash { tick, hash } = h {
                report.lock().unwrap().hashes.push((tick, hash));
            }
            ws.send(Message::Text(encode(&h).into())).await.unwrap();
        }
        report.lock().unwrap().progress.push((Instant::now(), lock.next_turn()));
        if let Some((at, how_long)) = nap
            && !napped
            && lock.next_turn() >= at
        {
            napped = true;
            tokio::time::sleep(how_long).await;
        }
        if lock.next_turn() >= turns {
            let players = vs_game::players::count(&app.world) as u8;
            report.lock().unwrap().workers = (0..players).map(|p| vs_game::players::count_owned::<vs_game::workers::Worker>(&mut app.world, vs_game::players::PlayerId(p))).collect();
            report.lock().unwrap().trained_lost = app.world.resource::<vs_game::players::PerPlayer<vs_game::stats::GameStats>>().0.iter().map(|s| (s.workers_trained, s.workers_lost)).collect();
            // Give the server a moment to compare the last hashes.
            tokio::time::sleep(Duration::from_millis(200)).await;
            break;
        }
    }
}

fn host(players: u8) -> Role {
    Role::Host { players, mode: MatchMode::Survival }
}

fn script() -> Vec<(u32, PlayerCommand)> {
    vec![
        (5, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(30, 30) }),
        (20, PlayerCommand::BuildWall { from: IVec2::new(-6, -4), to: IVec2::new(-6, 4), height: 3, material: vs_game::materials::Material::StoneWall }),
        (60, PlayerCommand::TrainWorker),
        (100, PlayerCommand::CallWave),
        (300, PlayerCommand::PlaceBuilding { kind: vs_game::buildings::BuildingKind::Pallet, column: IVec2::new(8, 8) }),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_clients_stay_in_lockstep() {
    let _one_at_a_time = timed().await;
    // (A clock slow enough for debug-build clients to keep up, so orders land near their turns.)
    let url = start_server(8).await;
    let (a, b) = (Arc::new(Mutex::new(Report::default())), Arc::new(Mutex::new(Report::default())));
    const TURNS: u32 = 900; // one minute of game time
    // One client gives the orders; the other trains two workers. Both must end in the same state.
    let ta = tokio::spawn(client(url.clone(), host(2), TURNS, script(), None, a.clone()));
    let tb = tokio::spawn(client(url, Role::Guest, TURNS, vec![(150, PlayerCommand::TrainWorker), (160, PlayerCommand::TrainWorker)], None, b.clone()));
    tokio::time::timeout(Duration::from_secs(120), async {
        ta.await.unwrap();
        tb.await.unwrap();
    })
    .await
    .expect("finished in time");
    let (a, b) = (a.lock().unwrap(), b.lock().unwrap());
    assert!(a.hashes.len() >= 50, "hashes reported: {}", a.hashes.len());
    let n = a.hashes.len().min(b.hashes.len());
    assert_eq!(a.hashes[..n], b.hashes[..n], "both clients computed the same states");
    assert_eq!(a.desyncs + b.desyncs, 0, "the server saw no desync");
    // The orders really did something.
    let unique: std::collections::BTreeSet<_> = a.hashes.iter().map(|h| h.1).collect();
    assert_eq!(unique.len(), a.hashes.len());
    // Each client plays as its own player (6 workers each to start; who joined first, and so is
    // player 0, is a race): the watcher trained two and, having called no wave, kept them all;
    // the other trained one and called its wave, which may have cost it some. Both games agree.
    assert_ne!(a.me, b.me);
    assert_eq!(a.workers[b.me], 8, "the watcher trained their own workers (trained, lost: {:?})", a.trained_lost);
    assert!(a.workers[a.me] <= 7, "the other's orders were their own: {:?}", a.workers);
    assert_eq!(a.workers, b.workers);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_client_does_not_stall_the_other() {
    let _one_at_a_time = timed().await;
    let url = start_server(5).await;
    let (a, b) = (Arc::new(Mutex::new(Report::default())), Arc::new(Mutex::new(Report::default())));
    let nap = Duration::from_millis(1500);
    let ta = tokio::spawn(client(url.clone(), host(2), 700, script(), None, a.clone()));
    // Player 2's tab goes to sleep for 1.5 s at turn 100, then catches up.
    let tb = tokio::spawn(client(url, Role::Guest, 700, vec![], Some((100, nap)), b.clone()));
    tokio::time::timeout(Duration::from_secs(120), async {
        ta.await.unwrap();
        tb.await.unwrap();
    })
    .await
    .expect("finished in time");
    let (a, b) = (a.lock().unwrap(), b.lock().unwrap());
    // Find player 2's nap: the longest gap between its progress samples.
    let (gap_start, gap_end) = b
        .progress
        .windows(2)
        .map(|w| (w[0].0, w[1].0))
        .max_by_key(|(s, e)| *e - *s)
        .unwrap();
    assert!(gap_end - gap_start >= nap, "player 2 really stalled");
    let turn_at = |t: Instant| a.progress.iter().take_while(|p| p.0 <= t).last().map_or(0, |p| p.1);
    let advanced = turn_at(gap_end) - turn_at(gap_start);
    // Player 1's pace during the nap should match its pace overall. (Not a fixed number:
    // timer resolution varies; on Windows a "5 ms" clock really ticks every ~15.6 ms.)
    let (first, last) = (a.progress.first().unwrap(), a.progress.last().unwrap());
    let overall = (last.1 - first.1) as f32 / (last.0 - first.0).as_secs_f32();
    let during = advanced as f32 / (gap_end - gap_start).as_secs_f32();
    assert!(during >= overall * 0.6, "player 1 kept playing while player 2 slept: {during:.0} turns/s vs {overall:.0} overall");
    let n = a.hashes.len().min(b.hashes.len());
    assert_eq!(a.hashes[..n], b.hashes[..n], "and player 2 caught up in step");
    assert_eq!(a.desyncs + b.desyncs, 0);
}

/// Two lobbies on one server, each its own match with its own turns and orders. Once the first
/// is running it's off the list, so the second pair's guest finds only their host.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_matches_run_side_by_side() {
    let _one_at_a_time = timed().await;
    let url = start_server(8).await;
    let reports: Vec<_> = (0..4).map(|_| Arc::new(Mutex::new(Report::default()))).collect();
    const TURNS: u32 = 300;
    // Match one: orders and a worker. Match two: nobody does anything.
    let one = [
        tokio::spawn(client(url.clone(), host(2), TURNS, script(), None, reports[0].clone())),
        tokio::spawn(client(url.clone(), Role::Guest, TURNS, vec![(50, PlayerCommand::TrainWorker)], None, reports[1].clone())),
    ];
    // Wait until the first match is on its way before opening the second.
    tokio::time::timeout(Duration::from_secs(30), async {
        while reports[0].lock().unwrap().progress.is_empty() || reports[1].lock().unwrap().progress.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the first match started");
    let two = [
        tokio::spawn(client(url.clone(), host(2), TURNS, vec![], None, reports[2].clone())),
        tokio::spawn(client(url, Role::Guest, TURNS, vec![], None, reports[3].clone())),
    ];
    tokio::time::timeout(Duration::from_secs(120), async {
        for t in one.into_iter().chain(two) {
            t.await.unwrap();
        }
    })
    .await
    .expect("finished in time");
    let r: Vec<_> = reports.iter().map(|r| std::mem::take(&mut *r.lock().unwrap())).collect();
    for (a, b) in [(&r[0], &r[1]), (&r[2], &r[3])] {
        let n = a.hashes.len().min(b.hashes.len());
        assert!(n >= 10, "hashes compared: {n}");
        assert_eq!(a.hashes[..n], b.hashes[..n], "a match's players computed the same states");
        assert_eq!(a.desyncs + b.desyncs, 0);
        assert_ne!(a.me, b.me);
    }
    // They really are different games: one had orders, the other none (however late the
    // orders landed on a busy machine).
    let n = r[0].hashes.len().min(r[2].hashes.len());
    assert_ne!(r[0].hashes[..n], r[2].hashes[..n]);
}

#[tokio::test]
async fn wrong_versions_are_refused() {
    let url = start_server(50).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: "0.0.1".into() }).await;
    let Some(Ok(Message::Text(t))) = ws.next().await else { panic!("no reply") };
    assert!(matches!(decode::<ServerMsg>(&t).unwrap(), ServerMsg::Refused(_)));
}

/// What a bot saw by the end: its number, its state hashes, and every player's waves beaten
/// and wins as its own game had them.
#[derive(Default, Debug)]
struct BotReport {
    me: u8,
    hashes: Vec<(u64, u64)>,
    desyncs: usize,
    waves: Vec<u32>,
    won: Vec<bool>,
}

/// A bot player: builds two bolt turrets beside its own keep, calls its own wave, and plays
/// until the match is decided (or `turns` run out).
async fn bot(url: String, role: Role, turns: u32, report: Arc<Mutex<BotReport>>) {
    use vs_game::players::{PerPlayer, PlayerId};
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.expect("connect");
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version() }).await;
    let mut lobbying = Lobbying::new(role, "bot");
    let (mut app, mut lock, mut me, mut ordered) = (None, Lockstep::default(), 0u8, false);
    while let Some(Ok(msg)) = ws.next().await {
        let Message::Text(text) = msg else { continue };
        let msg = decode::<ServerMsg>(&text).unwrap();
        lobbying.on(&mut ws, &msg).await;
        match msg {
            ServerMsg::Start { config, turn_ticks, player, .. } => {
                me = player;
                app = Some(vs_game::build_app_as(&config.to_config().unwrap(), PlayerId(me)));
                lock = Lockstep::new(turn_ticks);
            }
            ServerMsg::Turn { n, cmds } => lock.push_turn(n, cmds),
            ServerMsg::Desync { .. } => report.lock().unwrap().desyncs += 1,
            ServerMsg::Refused(why) | ServerMsg::Notice(why) => panic!("refused: {why}"),
            _ => {}
        }
        let Some(app) = app.as_mut() else { continue };
        if !ordered && lock.next_turn() >= 5 {
            ordered = true;
            let k = app.world.resource::<PerPlayer<vs_game::keep::Keep>>()[PlayerId(me)].base;
            let mut q = app.world.resource_mut::<CommandQueue>();
            for d in [IVec2::new(7, 0), IVec2::new(-7, 0)] {
                let kind = vs_game::buildings::BuildingKind::Turret(vs_game::turrets::TurretKind::Bolt);
                q.push(PlayerCommand::PlaceBuilding { kind, column: IVec2::new(k.x, k.z) + d });
            }
            q.push(PlayerCommand::CallWave);
        }
        if let Some(m) = lock.outgoing_commands(app) {
            ws.send(Message::Text(encode(&m).into())).await.unwrap();
        }
        lock.run(app, 8);
        for h in lock.outgoing_hashes() {
            if let ClientMsg::Hash { tick, hash } = h {
                report.lock().unwrap().hashes.push((tick, hash));
            }
            ws.send(Message::Text(encode(&h).into())).await.unwrap();
        }
        let decided = app.world.resource::<PerPlayer<vs_game::stats::GameStats>>().0.iter().all(|s| s.over);
        if decided || lock.next_turn() >= turns {
            {
                let mut r = report.lock().unwrap();
                r.me = me;
                r.waves = app.world.resource::<PerPlayer<vs_game::enemy::Waves>>().0.iter().map(|w| w.wave).collect();
                r.won = app.world.resource::<PerPlayer<vs_game::stats::GameStats>>().0.iter().map(|s| s.won).collect();
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            break;
        }
    }
}

/// Phase 2's goal: four bot players in one match, each fighting off its own wave at its own
/// keep, all in step: a co-op match won together.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_bots_survive_their_own_waves_together() {
    let _one_at_a_time = timed().await;
    // A compact four-keep map, short weak first waves, co-op to one wave beaten.
    let config = vs_game::maps::GameConfig {
        players: 4,
        world: vs_game::maps::WorldSettings { half_chunks: 9, river_x: 90.0, river_amplitude: 25.0, river_wavelength: 360.0, spawn_radius: 120.0, extra_rivers: 1, ..Default::default() },
        enemies: vs_game::maps::EnemySettings { first_wave: 2, health: 3.0, ..Default::default() },
        ..Default::default()
    };
    // (A clock the debug-build bots keep up with, so their orders land near their turns.)
    let url = start_server_with(8, config).await;
    let reports: Vec<_> = (0..4).map(|_| Arc::new(Mutex::new(BotReport::default()))).collect();
    let roles = [Role::Host { players: 4, mode: MatchMode::Coop { waves: 1 } }, Role::Guest, Role::Guest, Role::Guest];
    let bots: Vec<_> = reports.iter().zip(roles).map(|(r, role)| tokio::spawn(bot(url.clone(), role, 6000, r.clone()))).collect();
    tokio::time::timeout(Duration::from_secs(300), async {
        for b in bots {
            b.await.unwrap();
        }
    })
    .await
    .expect("finished in time");
    let r: Vec<_> = reports.iter().map(|r| std::mem::take(&mut *r.lock().unwrap())).collect();
    let mut mes: Vec<u8> = r.iter().map(|r| r.me).collect();
    mes.sort();
    assert_eq!(mes, [0, 1, 2, 3], "four players");
    for b in &r {
        println!("player {}: waves {:?}, won {:?}", b.me, b.waves, b.won);
        assert_eq!(b.desyncs, 0, "no desync");
        assert_eq!(b.waves, [1, 1, 1, 1], "everyone beat their own first wave");
        assert_eq!(b.won, [true; 4], "a co-op win for all four");
    }
    let n = r.iter().map(|b| b.hashes.len()).min().unwrap();
    assert!(n >= 5, "hashes compared: {n}");
    for b in &r[1..] {
        assert_eq!(b.hashes[..n], r[0].hashes[..n], "every client computed the same states");
    }
}

/// What a client that can drop out and come back saw.
#[derive(Default)]
struct RejoinReport {
    /// (tick, hash) computed after the last resync.
    hashes: Vec<(u64, u64)>,
    /// Desyncs announced after the last resync.
    desyncs: usize,
    resyncs: usize,
    snapshots_sent: usize,
    me: Option<u8>,
}

/// A client that plays `turns` turns, answering snapshot requests and reloading on resyncs.
/// `drop_at`: close the connection at this turn, wait, and rejoin with the token from the start.
async fn rejoining_client(url: String, role: Role, turns: u32, script: Vec<(u32, PlayerCommand)>, drop_at: Option<u32>, report: Arc<Mutex<RejoinReport>>) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.expect("connect");
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version() }).await;
    let mut lobbying = Lobbying::new(role, "rejoiner");
    let (mut app, mut lock) = (None, Lockstep::default());
    let (mut code, mut token) = (String::new(), String::new());
    let mut script = script.into_iter().peekable();
    let mut dropped = false;
    loop {
        let Some(Ok(msg)) = ws.next().await else { break };
        let Message::Text(text) = msg else { continue };
        let msg = decode::<ServerMsg>(&text).unwrap();
        lobbying.on(&mut ws, &msg).await;
        match msg {
            ServerMsg::Lobby(view) => code = view.code,
            ServerMsg::Start { config, turn_ticks, player, token: t, .. } => {
                token = t;
                report.lock().unwrap().me = Some(player);
                app = Some(vs_game::build_app_as(&config.to_config().unwrap(), vs_game::players::PlayerId(player)));
                lock = Lockstep::new(turn_ticks);
            }
            ServerMsg::Turn { n, cmds } => lock.push_turn(n, cmds),
            ServerMsg::SnapshotRequest => {
                if let Some(app) = app.as_mut() {
                    report.lock().unwrap().snapshots_sent += 1;
                    let m = vs_net_protocol::snapshot(app, &lock);
                    ws.send(Message::Text(encode(&m).into())).await.unwrap();
                }
            }
            ServerMsg::Resync { turn, player, turn_ticks, names, snapshot, turns, .. } => {
                app = Some(vs_net_protocol::resync_app(&snapshot, player, names).expect("the snapshot loads"));
                lock = Lockstep::resume(turn_ticks, turn, turns);
                let mut r = report.lock().unwrap();
                r.resyncs += 1;
                r.hashes.clear();
                r.desyncs = 0;
            }
            ServerMsg::Desync { .. } => report.lock().unwrap().desyncs += 1,
            ServerMsg::RejoinFailed(why) => panic!("rejoin refused: {why}"),
            ServerMsg::Refused(why) | ServerMsg::Notice(why) => panic!("refused: {why}"),
            _ => {}
        }
        let Some(a) = app.as_mut() else { continue };
        while script.peek().is_some_and(|(t, _)| *t <= lock.next_turn()) {
            let (_, c) = script.next().unwrap();
            a.world.resource_mut::<CommandQueue>().push(c);
        }
        if let Some(m) = lock.outgoing_commands(a) {
            ws.send(Message::Text(encode(&m).into())).await.unwrap();
        }
        lock.run(a, 8);
        for h in lock.outgoing_hashes() {
            if let ClientMsg::Hash { tick, hash } = h {
                report.lock().unwrap().hashes.push((tick, hash));
            }
            ws.send(Message::Text(encode(&h).into())).await.unwrap();
        }
        if !dropped && drop_at.is_some_and(|t| lock.next_turn() >= t) {
            // The connection drops (and the game with it, as if the tab was closed).
            dropped = true;
            let _ = ws.close(None).await;
            app = None;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let (new_ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.expect("reconnect");
            ws = new_ws;
            say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version() }).await;
            say(&mut ws, &ClientMsg::Rejoin { code: code.clone(), token: token.clone() }).await;
            continue;
        }
        if app.is_some() && lock.next_turn() >= turns {
            tokio::time::sleep(Duration::from_millis(300)).await;
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_player_who_drops_out_rejoins_and_everyone_stays_in_step() {
    let _one_at_a_time = timed().await;
    // (Turns slow enough that a debug build keeps up while also saving and loading the game.)
    let url = start_server(25).await;
    let (a, b) = (Arc::new(Mutex::new(RejoinReport::default())), Arc::new(Mutex::new(RejoinReport::default())));
    const TURNS: u32 = 600;
    let coop = Role::Host { players: 2, mode: MatchMode::Coop { waves: 10 } };
    let ta = tokio::spawn(rejoining_client(url.clone(), coop, TURNS, script(), None, a.clone()));
    // The guest gives orders before and after it drops out, so the snapshot has work in it.
    let guest_script = vec![
        (10, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-60, -60), max: IVec2::new(60, 60) }),
        (150, PlayerCommand::TrainWorker),
        (400, PlayerCommand::TrainWorker),
    ];
    let tb = tokio::spawn(rejoining_client(url, Role::Guest, TURNS, guest_script, Some(200), b.clone()));
    tokio::time::timeout(Duration::from_secs(240), async {
        ta.await.unwrap();
        tb.await.unwrap();
    })
    .await
    .expect("finished in time");
    let (a, b) = (a.lock().unwrap(), b.lock().unwrap());
    assert_eq!(b.me, Some(1), "the guest kept its number");
    assert_eq!(a.snapshots_sent, 1, "the player who stayed sent one snapshot");
    assert_eq!((a.resyncs, b.resyncs), (1, 1), "both reloaded it");
    assert!(a.hashes.len() >= 10, "hashes after the rejoin: {}", a.hashes.len());
    let common: Vec<_> = a.hashes.iter().filter(|h| b.hashes.contains(h)).collect();
    let a_ticks: Vec<u64> = a.hashes.iter().map(|h| h.0).filter(|t| b.hashes.iter().any(|h| h.0 == *t)).collect();
    assert_eq!(common.len(), a_ticks.len(), "the same state at every tick both reported after the rejoin");
    assert_eq!(a.desyncs + b.desyncs, 0, "no desync after the rejoin");
}

/// A player whose connection goes quiet (a phone asleep, a dropped network, no goodbye) is let
/// go; once nobody is left the match closes, and coming back to it is refused rather than
/// rejoining a dead game.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_match_everyone_has_silently_left_closes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let mut options = vs_server::Options::new((&vs_game::maps::GameConfig { world: small_world(), creative: true, ..Default::default() }).into());
    options.turn_ms = 20;
    options.silent_limit = Duration::from_millis(900);
    options.lockstep = true;
    tokio::spawn(vs_server::serve(listener, options));
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version() }).await;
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
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version() }).await;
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
                ServerMsg::Resync { .. } | ServerMsg::SnapshotRequest => return Ok(()),
                _ => {}
            }
        }
    })
    .await
    .expect("an answer");
    assert!(answer.is_err(), "the match closed once its only player went quiet");
}

/// A server-run match: two clients that only mirror the server's frames, one of which drops out
/// and comes back. Both end up showing the same game, with the orders each gave.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_run() {
    use vs_game::replica::{Frame, Mirror, fingerprint};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let mut options = vs_server::Options::new((&vs_game::maps::GameConfig { world: small_world(), creative: true, ..Default::default() }).into());
    options.turn_ms = 10;
    tokio::spawn(vs_server::serve(listener, options));

    /// A mirroring client: plays until its game reaches `until` ticks (`drop_at`: leave at this
    /// tick and come back with the token). Its game at the end.
    async fn mirror_client(url: String, role: Role, name: &'static str, until: u64, drop_at: Option<u64>) -> (u8, vs_core::App) {
        let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
        say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version() }).await;
        let mut lobbying = Lobbying::new(role, name);
        let (mut app, mut me, mut code, mut token, mut trained) = (None::<vs_core::App>, 0u8, String::new(), String::new(), false);
        let mut dropped = false;
        loop {
            let Some(Ok(msg)) = ws.next().await else { panic!("{name}: connection closed") };
            match msg {
                Message::Binary(bytes) => {
                    let Some(a) = app.as_mut() else { continue };
                    Mirror::apply(&mut a.world, &Frame::decode(&bytes).unwrap()).unwrap();
                }
                Message::Text(t) => {
                    let msg = decode::<ServerMsg>(&t).unwrap();
                    lobbying.on(&mut ws, &msg).await;
                    match msg {
                        ServerMsg::Lobby(v) if code.is_empty() => code = v.code,
                        ServerMsg::Start { config, player, token: tk, server_run, .. } => {
                            assert!(server_run, "the server runs this match");
                            (me, token) = (player, tk);
                            app = Some(vs_game::build_app_as(&config.to_config().unwrap(), vs_game::players::PlayerId(player)));
                        }
                        ServerMsg::Resync { player, snapshot, server_run, .. } => {
                            assert!(server_run);
                            let mut a = vs_game::save::load_json(&snapshot).unwrap();
                            vs_game::players::set_local(&mut a.world, vs_game::players::PlayerId(player));
                            app = Some(a);
                        }
                        ServerMsg::Ping { seq, .. } => say(&mut ws, &ClientMsg::Pong(seq)).await,
                        ServerMsg::Refused(why) | ServerMsg::Notice(why) | ServerMsg::RejoinFailed(why) => panic!("{name}: {why}"),
                        _ => {}
                    }
                }
                _ => continue,
            }
            let Some(a) = app.as_mut() else { continue };
            let tick = a.world.resource::<vs_core::Time>().tick;
            if tick > 30 && !trained {
                trained = true;
                say(&mut ws, &ClientMsg::Commands { turn: 0, cmds: vec![PlayerCommand::TrainWorker, PlayerCommand::TrainWorker] }).await;
            }
            if drop_at.is_some_and(|d| tick >= d) && !dropped {
                dropped = true;
                drop(ws);
                tokio::time::sleep(Duration::from_millis(200)).await;
                let (w, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
                ws = w;
                say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version() }).await;
                say(&mut ws, &ClientMsg::Rejoin { code: code.clone(), token: token.clone() }).await;
                app = None;
                continue;
            }
            if tick >= until {
                return (me, app.take().unwrap());
            }
        }
    }

    let ann = tokio::spawn(mirror_client(url.clone(), Role::Host { players: 2, mode: MatchMode::Coop { waves: 5 } }, "Ann", 3000, None));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bea = tokio::spawn(mirror_client(url.clone(), Role::Guest, "Bea", 3200, Some(1500)));
    let (a, mut ann) = tokio::time::timeout(Duration::from_secs(120), ann).await.expect("Ann finishes").unwrap();
    let (b, mut bea) = tokio::time::timeout(Duration::from_secs(120), bea).await.expect("Bea finishes").unwrap();
    assert_ne!(a, b);
    // Each player's two trained workers are there, on both screens.
    for app in [&mut ann, &mut bea] {
        for p in [a, b] {
            let n = vs_game::players::count_owned::<vs_game::workers::Worker>(&mut app.world, vs_game::players::PlayerId(p));
            assert!(n >= 8, "player {p} has {n} workers");
        }
    }
    // Bea (back after dropping out) shows what the server has: compare at the same tick by
    // letting Ann's view be the reference only for things that don't change (the keeps).
    let (fa, fb) = (fingerprint(&mut ann.world), fingerprint(&mut bea.world));
    assert!(fb.0.len() >= fa.0.len().saturating_sub(5), "Bea sees the units ({} vs {})", fb.0.len(), fa.0.len());
}
