//! Real server, real WebSockets, two headless game clients in lockstep.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use vs_core::glam::IVec2;
use vs_game::commands::{CommandQueue, DesignationKind, PlayerCommand};
use vs_net_protocol::{ClientMsg, Lockstep, PROTOCOL, ServerMsg, decode, encode, version};

async fn start_server(players: u8, turn_ms: u64) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = (&vs_game::maps::GameConfig::default()).into();
    tokio::spawn(vs_server::serve(listener, vs_server::Options { players, turn_ms, config, static_dir: None }));
    format!("ws://{addr}/ws")
}

#[derive(Default)]
struct Report {
    hashes: Vec<(u64, u64)>,
    desyncs: usize,
    /// (when, next turn to run), sampled as the client goes.
    progress: Vec<(Instant, u32)>,
    /// Workers each player had at the end.
    workers: Vec<u32>,
}

/// Play until `turns` turns have run. `script`: commands to issue at given turns. `nap`: stop
/// reading for a while at this turn (a throttled background tab).
async fn client(url: String, turns: u32, script: Vec<(u32, PlayerCommand)>, nap: Option<(u32, Duration)>, report: Arc<Mutex<Report>>) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.expect("connect");
    ws.send(Message::Text(encode(&ClientMsg::Hello { protocol: PROTOCOL, version: version() }).into())).await.unwrap();
    let mut app = None;
    let mut lock = Lockstep::default();
    let mut script = script.into_iter().peekable();
    let mut napped = false;
    while let Some(Ok(msg)) = ws.next().await {
        let Message::Text(text) = msg else { continue };
        match decode::<ServerMsg>(&text).unwrap() {
            ServerMsg::Start { config, turn_ticks, .. } => {
                app = Some(vs_game::build_app_with(&config.to_config().unwrap()));
                lock = Lockstep::new(turn_ticks);
            }
            ServerMsg::Turn { n, cmds } => lock.push_turn(n, cmds),
            ServerMsg::Desync { .. } => report.lock().unwrap().desyncs += 1,
            ServerMsg::Refused(why) => panic!("refused: {why}"),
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
            // Give the server a moment to compare the last hashes.
            tokio::time::sleep(Duration::from_millis(200)).await;
            break;
        }
    }
}

fn script() -> Vec<(u32, PlayerCommand)> {
    vec![
        (5, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(30, 30) }),
        (20, PlayerCommand::BuildWall { from: IVec2::new(-6, -4), to: IVec2::new(-6, 4), height: 3, material: vs_game::materials::Material::StoneWall }),
        (60, PlayerCommand::TrainWorker),
        (100, PlayerCommand::CallWave),
        (300, PlayerCommand::PlaceBuilding { kind: vs_game::buildings::BuildingKind::Pallet, column: IVec2::new(6, 6) }),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_clients_stay_in_lockstep() {
    let url = start_server(2, 3).await;
    let (a, b) = (Arc::new(Mutex::new(Report::default())), Arc::new(Mutex::new(Report::default())));
    const TURNS: u32 = 900; // one minute of game time
    // Player 0 gives the orders; player 1 trains two workers. Both must end in the same state.
    let ta = tokio::spawn(client(url.clone(), TURNS, script(), None, a.clone()));
    let tb = tokio::spawn(client(url, TURNS, vec![(150, PlayerCommand::TrainWorker), (160, PlayerCommand::TrainWorker)], None, b.clone()));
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
    // Each client plays as its own player (6 workers each to start): player 0 trained one,
    // player 1 two, and both games agree.
    assert_eq!(a.workers, [7, 8], "each trained their own workers");
    assert_eq!(a.workers, b.workers);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_client_does_not_stall_the_other() {
    let url = start_server(2, 5).await;
    let (a, b) = (Arc::new(Mutex::new(Report::default())), Arc::new(Mutex::new(Report::default())));
    let nap = Duration::from_millis(1500);
    let ta = tokio::spawn(client(url.clone(), 700, script(), None, a.clone()));
    // Player 2's tab goes to sleep for 1.5 s at turn 100, then catches up.
    let tb = tokio::spawn(client(url, 700, vec![], Some((100, nap)), b.clone()));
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

#[tokio::test]
async fn wrong_versions_are_refused() {
    let url = start_server(2, 50).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    ws.send(Message::Text(encode(&ClientMsg::Hello { protocol: PROTOCOL, version: "0.0.1".into() }).into())).await.unwrap();
    let Some(Ok(Message::Text(t))) = ws.next().await else { panic!("no reply") };
    assert!(matches!(decode::<ServerMsg>(&t).unwrap(), ServerMsg::Refused(_)));
}
