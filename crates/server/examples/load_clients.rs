//! A load run of the real thing: the game server (at its real turn clock) with several headless
//! clients that do what our 3D client's simulation worker does with a match: build the world
//! from the match's config, apply each binary frame the server sends to a mirror, capture what
//! changed for the page and encode it (the page's own copy and the meshing are left out), answer
//! pings and send the player's actions. Each player starts with many workers and 8 soldiers, in
//! a co-op match, and gives the workers several jobs at once: chopping round the keep, two pits,
//! a stone wall with stairs up it, three houses and a farm, and a crossing over
//! water near the keep (a bridge for even players, a tunnel for odd ones). After two
//! minutes the soldiers march to the next player's keep; after four everyone calls their wave.
//! Each client checks every few seconds whether its crossing can be walked yet.
//!
//! `cargo run --release -p vs-server --example load_clients -- [--players 4] [--workers 30]
//! [--minutes 5] [--map 0]` (`--map`: a preset of `vs_sim::maps::presets`)
//!
//! Reported: the server's own minute reports (turn times, what took them, path searches, frame
//! sizes), and per client: how far behind the server's clock its game is, the time to apply a
//! frame and to capture one for the page, frame sizes, its round trip as the server measured it,
//! and what came of its actions.

use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use vs_core::App;
use vs_core::glam::IVec2;
use vs_game::actions::{Action, LineKind, Rect};
use vs_game::commands::Answer;
use vs_game::maps::{MatchMode, StartSettings};
use vs_game::players::{PerPlayer, PlayerId};
use vs_game::replica::{Frame, Mirror, Replicator};
use vs_net_protocol::{ClientMsg, PROTOCOL, ServerMsg, decode, encode, version};

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("  [{:6.1} s server {}] {}", secs(), r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Seconds since the run started (to line the clients' spikes up with the server's log).
fn secs() -> f64 {
    START.get().map_or(0.0, |s| s.elapsed().as_secs_f64())
}

/// A frame later than this after the one before it, or a round trip longer, is reported as it
/// happens.
const SPIKE_MS: f64 = 120.0;

fn arg<T: std::str::FromStr>(name: &str, default: T) -> T {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(default)
}

#[derive(Default, Clone)]
struct Samples(Vec<f64>);

impl Samples {
    fn line(&self, label: &str, unit: &str) -> String {
        if self.0.is_empty() {
            return format!("{label}: none");
        }
        let mut v = self.0.clone();
        v.sort_by(|a, b| a.total_cmp(b));
        let n = v.len();
        let at = |q: f64| v[((n as f64 * q) as usize).min(n - 1)];
        format!("{label}: mean {:.2}, p50 {:.2}, p99 {:.2}, max {:.2} {unit} ({n})", v.iter().sum::<f64>() / n as f64, at(0.5), at(0.99), v[n - 1])
    }
}

/// What a client measured.
#[derive(Default)]
struct Report {
    me: u8,
    frames: u64,
    apply_ms: Samples,
    capture_ms: Samples,
    frame_kb: Samples,
    page_kb: Samples,
    /// Ticks behind the server's clock, sampled once a second.
    behind: Samples,
    rtt_ms: Samples,
    /// Between one frame's arrival and the next's.
    gap_ms: Samples,
    done: u32,
    refused: std::collections::BTreeMap<String, u32>,
    /// At the end, as this client's mirror shows it: per player (workers, soldiers, jobs).
    census: Vec<(u32, u32, usize)>,
    tick: u64,
    enemies: usize,
    /// The crossing asked for: what, where (from, to), water in between; and seconds into the
    /// match when it could first be walked (`None`: not by the end).
    crossing: Option<Crossing>,
    crossed_at: Option<f64>,
    /// Jobs left on this player's board at the end.
    jobs_left: usize,
    /// What's left at the end: the stock, and each open order's jobs (claimed, missed, a site).
    left: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
struct Crossing {
    kind: LineKind,
    from: IVec2,
    to: IVec2,
    water: i32,
}

/// Water near the keep that a short walk doesn't get round (in widening rings out to 250 blocks) and a crossing over it that the
/// game's planner accepts (as our client checks a line before giving it): across the water
/// along either axis, ends tried further and further inland until it does (a tunnel needs room
/// for its steps down).
fn find_crossing(app: &mut App, me: u8, kind: LineKind) -> Option<Crossing> {
    let k = app.world.resource::<PerPlayer<vs_game::keep::Keep>>()[PlayerId(me)].base;
    let c = IVec2::new(k.x, k.z);
    // Candidate lines: (a dry column on one bank, the axis, water columns, the first dry one past).
    let mut lines: Vec<(IVec2, IVec2, i32)> = Vec::new();
    {
        let nav = app.world.resource::<vs_game::navigation::Navigation>();
        let dry = |p: IVec2| nav.surface_at(p).is_some() && !nav.is_water(p);
        let mut tried = Vec::<IVec2>::new();
        'rings: for r in (8..250).step_by(4) {
            for i in -r..=r {
                for w in [c + IVec2::new(i, -r), c + IVec2::new(i, r), c + IVec2::new(-r, i), c + IVec2::new(r, i)] {
                    if !nav.is_water(w) || tried.iter().any(|t| (*t - w).abs().max_element() < 24) {
                        continue;
                    }
                    tried.push(w);
                    for a in [IVec2::X, IVec2::Y] {
                        // Back to the near bank, then over to three dry columns on the far one.
                        let Some(back) = (1..60).find(|&j| dry(w - a * j)) else { continue };
                        let near = w - a * back;
                        let Some(span) = (1..60).find(|&j| dry(near + a * j) && dry(near + a * (j + 1)) && dry(near + a * (j + 2))) else { continue };
                        lines.push((near, a, span - 1));
                    }
                    if lines.len() >= 24 {
                        break 'rings;
                    }
                }
            }
        }
    }
    for (near, a, water) in lines {
        // (Water a short walk gets round needs no crossing: try the next.)
        let already = Crossing { kind, from: near, to: near + a * (water + 1), water };
        if crossed(app, &already) {
            continue;
        }
        for margin in (2..=40).step_by(2) {
            let (from, to) = (near - a * (margin - 1), near + a * (water + margin));
            let action = Action::BuildLine { kind, from: from.to_array(), to: to.to_array(), height: None, material: None };
            if vs_game::actions::plan(&mut app.world, PlayerId(me), &action).problem.is_none() {
                return Some(Crossing { kind, from, to, water });
            }
        }
    }
    None
}

/// Can a worker walk from one end of the crossing to the other, by a short way (not round by
/// some other bridge)?
/// The lowest of some job sites (where the work stopped, for a bridge or wall).
fn lowest(sites: impl Iterator<Item = vs_core::glam::Vec3>) -> vs_core::glam::Vec3 {
    sites.min_by(|a, b| a.y.total_cmp(&b.y)).unwrap_or_default()
}

fn crossed(app: &App, x: &Crossing) -> bool {
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    let Some(from) = nav.surface_at(x.from) else { return false };
    let direct = (x.to - x.from).abs().max_element() as usize;
    nav.find_path(from.as_vec3() + vs_core::glam::Vec3::new(0.5, 0.0, 0.5), vs_game::navigation::Goal::Near { column: x.to, radius: 1, level: None })
        .is_some_and(|p| p.len() <= direct * 2 + 20)
}

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn say(ws: &mut Socket, msg: &ClientMsg) {
    ws.send(Message::Text(encode(msg).into())).await.unwrap();
}

/// The player's actions this far into the match (ticks since it started).
fn plan(me: u8, app: &mut App, since: u64, step: &mut u8, players: u8, crossing: Option<Crossing>) -> Vec<Action> {
    let k = app.world.resource::<PerPlayer<vs_game::keep::Keep>>()[PlayerId(me)].base;
    let c = IVec2::new(k.x, k.z);
    let rect = |a: IVec2, b: IVec2| Rect { min: a.to_array(), max: b.to_array() };
    let ground = |app: &mut App, at: IVec2| app.world.resource::<vs_game::navigation::Navigation>().surface_at(at).map_or(20, |s| s.y);
    let fps = vs_game::FIXED_HZ as u64;
    match *step {
        0 if since > 30 => {
            *step = 1;
            // (No training: the starting workers already fill the keep's room.)
            let g = ground(app, c + IVec2::new(14, 0));
            let at = |d: IVec2| vec![(c + d).to_array()];
            let mut a = vec![
                Action::Chop { area: rect(c - IVec2::splat(40), c + IVec2::splat(40)) },
                Action::Dig { area: rect(c + IVec2::new(10, -6), c + IVec2::new(20, 6)), floor: g - 3 },
                Action::Dig { area: rect(c + IVec2::new(-24, -6), c + IVec2::new(-12, 6)), floor: g - 2 },
                Action::BuildLine { kind: LineKind::Wall, from: (c + IVec2::new(-14, 16)).to_array(), to: (c + IVec2::new(14, 16)).to_array(), height: Some(3), material: Some(vs_game::materials::Material::StoneWall) },
                Action::BuildLine { kind: LineKind::Stairs, from: (c + IVec2::new(0, 11)).to_array(), to: (c + IVec2::new(0, 16)).to_array(), height: None, material: None },
                Action::Place { kind: vs_game::buildings::BuildingKind::House, tiles: at(IVec2::new(-10, -12)) },
                Action::Place { kind: vs_game::buildings::BuildingKind::House, tiles: at(IVec2::new(-4, -12)) },
                Action::Place { kind: vs_game::buildings::BuildingKind::House, tiles: at(IVec2::new(2, -12)) },
                Action::Place { kind: vs_game::buildings::BuildingKind::Farm, tiles: at(IVec2::new(10, -14)) },
            ];
            if let Some(x) = crossing {
                a.push(Action::BuildLine { kind: x.kind, from: x.from.to_array(), to: x.to.to_array(), height: None, material: None });
            }
            a
        }
        1 if since > 120 * fps => {
            *step = 2;
            // Every soldier marches on the next player's keep.
            let next = app.world.resource::<PerPlayer<vs_game::keep::Keep>>()[PlayerId((me + 1) % players)].base;
            let mut q = app.world.query::<(&vs_core::NetId, &vs_game::players::Owner, &vs_game::military::Soldier)>();
            let units: Vec<u32> = q.iter(&app.world).filter(|(_, o, _)| o.0 == PlayerId(me)).map(|(n, ..)| n.0).collect();
            if units.is_empty() { vec![] } else { vec![Action::Move { units, to: [next.x + 6, next.z] }] }
        }
        2 if since > 240 * fps => {
            *step = 3;
            vec![Action::CallWave]
        }
        _ => vec![],
    }
}

async fn client(url: String, host: Option<u8>, name: String, minutes: f64, workers: u8, map: u8) -> Report {
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    say(&mut ws, &ClientMsg::Hello { protocol: PROTOCOL, version: version(), frames: true }).await;
    let mut r = Report::default();
    let (mut app, mut replicator) = (None::<App>, None::<Replicator>);
    let (mut asked, mut joined, mut step, mut seq, mut players) = (false, false, 0u8, 0u32, 0u8);
    // When the first frame came, and its tick: the server's clock from then on.
    let mut clock: Option<(Instant, u64)> = None;
    let mut sampled = Instant::now();
    let mut last_frame: Option<Instant> = None;
    let mut checked = 0u64;
    loop {
        let Some(Ok(msg)) = ws.next().await else { panic!("{name}: connection closed") };
        match msg {
            Message::Binary(bytes) => {
                let Some(a) = app.as_mut() else { continue };
                let now = Instant::now();
                if let Some(prev) = last_frame {
                    let gap = (now - prev).as_secs_f64() * 1000.0;
                    r.gap_ms.0.push(gap);
                    if gap > SPIKE_MS {
                        println!("  [{:6.1} s {name}] {gap:.0} ms since the last frame", secs());
                    }
                }
                last_frame = Some(now);
                r.frame_kb.0.push(bytes.len() as f64 / 1024.0);
                let t = Instant::now();
                let f = Frame::decode(&bytes).unwrap();
                Mirror::apply(&mut a.world, &f).unwrap();
                r.apply_ms.0.push(t.elapsed().as_secs_f64() * 1000.0);
                // What the worker then does for the page.
                let t = Instant::now();
                let page = replicator.as_mut().unwrap().capture(&mut a.world).encode();
                r.capture_ms.0.push(t.elapsed().as_secs_f64() * 1000.0);
                r.page_kb.0.push(page.len() as f64 / 1024.0);
                r.frames += 1;
                let tick = a.world.resource::<vs_core::Time>().tick;
                let (start, first) = *clock.get_or_insert((Instant::now(), tick));
                if sampled.elapsed() >= Duration::from_secs(1) {
                    sampled = Instant::now();
                    // (The server's clock: TURN_TICKS every TURN_MS.)
                    let due = first as f64 + start.elapsed().as_secs_f64() * 1000.0 / vs_net_protocol::TURN_MS as f64 * vs_net_protocol::TURN_TICKS as f64;
                    r.behind.0.push((due - tick as f64).max(0.0));
                }
                if start.elapsed().as_secs_f64() >= minutes * 60.0 {
                    break;
                }
                let since = tick - first;
                if let Some(x) = r.crossing
                    && r.crossed_at.is_none()
                    && since >= checked + 150
                {
                    checked = since;
                    if crossed(a, &x) {
                        let at = since as f64 / vs_game::FIXED_HZ as f64;
                        r.crossed_at = Some(at);
                        println!("  [{:6.1} s {name}] the {:?} can be walked, {at:.0} s into the match", secs(), x.kind);
                    }
                }
                let cmds = plan(r.me, a, since, &mut step, players, r.crossing);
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
            }
            Message::Text(t) => match decode::<ServerMsg>(&t).unwrap() {
                ServerMsg::Lobbies(list) => match host {
                    Some(n) if !asked => {
                        asked = true;
                        say(&mut ws, &ClientMsg::CreateLobby { name: "load".into(), player: name.clone(), max_players: n, mode: MatchMode::Coop { waves: 10 }, private: false }).await;
                        say(&mut ws, &ClientMsg::LobbySettings { map, difficulty: 1, creative: false, pick_starts: false, custom_map: None, start: StartSettings { workers, soldiers: 8, goods_times: 5 } }).await;
                    }
                    None if !joined => match list.first() {
                        Some(l) => {
                            joined = true;
                            say(&mut ws, &ClientMsg::JoinLobby { code: l.code.clone(), player: name.clone() }).await;
                        }
                        None => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            say(&mut ws, &ClientMsg::ListLobbies).await;
                        }
                    },
                    _ => {}
                },
                ServerMsg::Lobby(view) => {
                    if let Some(n) = host
                        && view.players.len() >= n as usize
                        && !joined
                    {
                        joined = true;
                        say(&mut ws, &ClientMsg::StartGame).await;
                    }
                }
                ServerMsg::Start { config, player, players: n, .. } => {
                    (r.me, players) = (player, n);
                    let t = Instant::now();
                    let mut a = vs_game::build_app_as(&config.to_config().unwrap(), PlayerId(player));
                    replicator = Some(Replicator::new(&mut a.world));
                    println!("{name} is player {player} of {n}: world built in {:.1} s", t.elapsed().as_secs_f64());
                    let kind = if player % 2 == 0 { LineKind::Bridge } else { LineKind::Tunnel };
                    r.crossing = find_crossing(&mut a, player, kind);
                    match r.crossing {
                        Some(x) => println!("  {name}: a {:?} over {} blocks of water, {:?} to {:?}", x.kind, x.water, x.from, x.to),
                        None => println!("  {name}: no water near the keep that needs a crossing (and a {kind:?} the planner takes): no crossing"),
                    }
                    app = Some(a);
                }
                ServerMsg::Ping { seq, rtt_ms } => {
                    // (The first ping has nothing measured yet; after that, 0 is under a
                    // millisecond: the server rounds down.)
                    if seq > players as u32 {
                        r.rtt_ms.0.push(rtt_ms as f64);
                        if rtt_ms as f64 > SPIKE_MS {
                            println!("  [{:6.1} s {name}] round trip {rtt_ms} ms", secs());
                        }
                    }
                    say(&mut ws, &ClientMsg::Pong(seq)).await;
                }
                ServerMsg::Answers(list) => {
                    for a in list {
                        match a {
                            Answer::Done { .. } => r.done += 1,
                            Answer::Refused { reason, .. } => *r.refused.entry(reason.text).or_default() += 1,
                        }
                    }
                }
                ServerMsg::Refused(why) | ServerMsg::Notice(why) => panic!("{name}: {why}"),
                _ => {}
            },
            _ => {}
        }
    }
    let a = app.as_mut().unwrap();
    r.tick = a.world.resource::<vs_core::Time>().tick;
    r.enemies = a.world.query_filtered::<(), bevy_ecs::query::With<vs_game::enemy::Enemy>>().iter(&a.world).count();
    let jobs: Vec<usize> = a.world.resource::<PerPlayer<vs_game::workers::Jobs>>().0.iter().map(|j| j.board.len()).collect();
    r.jobs_left = jobs.get(r.me as usize).copied().unwrap_or(0);
    {
        let me = PlayerId(r.me);
        r.left.push(format!("stock {:?}", a.world.resource::<PerPlayer<vs_game::resources::Stockpile>>()[me].0));
        let orders = &a.world.resource::<PerPlayer<vs_game::orders::Orders>>()[me];
        let board = &a.world.resource::<PerPlayer<vs_game::workers::Jobs>>()[me].board;
        for o in &orders.list {
            let mine: Vec<_> = board.iter().filter(|(_, j)| j.group == o.id).map(|(_, j)| j).collect();
            if mine.is_empty() {
                continue;
            }
            let claimed = mine.iter().filter(|j| j.claimed_by.is_some()).count();
            let missed = mine.iter().filter(|j| j.misses > 0).count();
            let held = mine.iter().filter(|j| j.retry_at > r.tick).count();
            r.left.push(format!("{}: {} jobs, {claimed} claimed, {missed} missed (most {}), {held} held back; e.g. at {:?}", o.label, mine.len(), mine.iter().map(|j| j.misses).max().unwrap_or(0), lowest(mine.iter().map(|j| j.site))));
        }
    }
    for p in 0..players {
        let w = vs_game::players::count_owned::<vs_game::workers::Worker>(&mut a.world, PlayerId(p));
        let s = vs_game::players::count_owned::<vs_game::military::Soldier>(&mut a.world, PlayerId(p));
        r.census.push((w, s, jobs.get(p as usize).copied().unwrap_or(0)));
    }
    r
}

#[tokio::main(flavor = "multi_thread", worker_threads = 8)]
async fn main() {
    let _ = log::set_logger(&Logger).map(|_| log::set_max_level(log::LevelFilter::Info));
    let players: u8 = arg("--players", 4);
    let workers: u8 = arg("--workers", 30);
    let minutes: f64 = arg("--minutes", 5.0);
    let map: u8 = arg("--map", 0);
    vs_sim::navigation::set_path_threads(std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1)).clamp(1, 8));
    START.get_or_init(Instant::now);
    vs_core::profile::set_clock(|| START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let config = vs_sim::maps::GameConfig::default();
    tokio::spawn(vs_server::serve(listener, vs_server::Options::new((&config).into())));
    println!("server at {url}, turn every {} ms; {players} clients with {workers} workers each, {minutes} minutes of play on {}", vs_net_protocol::TURN_MS, vs_sim::maps::presets().get(map as usize).map_or("?", |p| p.name));

    let names = ["Ann", "Bea", "Cy", "Di", "Ed", "Flo", "Gus", "Hal"];
    let tasks: Vec<_> = (0..players as usize)
        .map(|i| {
            let host = (i == 0).then_some(players);
            let url = url.clone();
            let name = names[i % names.len()].to_string();
            tokio::spawn(async move {
                // (Guests after the host has opened the lobby.)
                if host.is_none() {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                client(url, host, name, minutes, workers, map).await
            })
        })
        .collect();
    let mut reports = Vec::new();
    for t in tasks {
        reports.push(t.await.unwrap());
    }
    reports.sort_by_key(|r| r.me);
    println!();
    for r in &reports {
        println!("player {} ({} frames, at tick {}):", r.me, r.frames, r.tick);
        println!("  {}", r.behind.line("behind the server's clock", "ticks"));
        println!("  {}", r.apply_ms.line("apply a frame", "ms"));
        println!("  {}", r.capture_ms.line("capture for the page", "ms"));
        println!("  {}", r.frame_kb.line("server frame", "KB"));
        println!("  {}", r.page_kb.line("page frame", "KB"));
        println!("  {}", r.rtt_ms.line("round trip (server's measure)", "ms"));
        println!("  {}", r.gap_ms.line("between frames", "ms"));
        println!("  actions: {} done, refused: {:?}; {} jobs left", r.done, r.refused, r.jobs_left);
        for l in &r.left {
            println!("    {l}");
        }
        match (r.crossing, r.crossed_at) {
            (Some(x), Some(at)) => println!("  the {:?} over {} blocks of water: walkable {at:.0} s into the match", x.kind, x.water),
            (Some(x), None) => println!("  the {:?} over {} blocks of water: NOT walkable by the end", x.kind, x.water),
            (None, _) => println!("  no crossing"),
        }
    }
    if let Some(r) = reports.first() {
        let census: Vec<String> = r.census.iter().enumerate().map(|(p, (w, s, j))| format!("p{p} {w} workers, {s} soldiers, {j} jobs")).collect();
        println!("\nat the end: {}; {} enemies", census.join("; "), r.enemies);
    }
}
