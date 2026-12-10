//! The local runner: the match in this process (`LocalMatch`, every seat played by a simulated
//! player), in the server's turns but as fast as it runs. Deterministic: the tests use it, and
//! profiling (it measures every turn as the server's are measured).

use std::collections::BTreeMap;
use std::time::Instant;

use vs_net_protocol::host::LocalMatch;
use vs_net_protocol::{ClientMsg, Feed, ServerMsg};

use crate::report::{Costs, Report, Samples};
use crate::{Options, Scenario, View};

pub fn run(s: &Scenario, o: &Options) -> Result<Report, String> {
    let players = o.players.unwrap_or(s.players).max(1);
    let minutes = o.minutes.unwrap_or(if o.short { s.short_minutes } else { s.minutes });
    // The match as a lobby would set it up, keeps dealt from the scenario's seed.
    let mut wire = s.setup.config(&(&vs_sim::maps::GameConfig::default()).into(), players);
    wire.start_seed = s.seed | 1;
    if let Some(e) = s.enemies {
        wire.enemies = e;
    }
    let config = wire.to_config()?;
    let wall = Instant::now();
    profile_clock();
    let mut m = LocalMatch::new(vs_sim::build_app_with(&config));
    let mut views: Vec<View> = (0..players).map(|p| View::new(p, players, config.clone())).collect();
    let mut scripts: Vec<_> = (0..players).map(|p| s.script_for(p)).collect();
    for p in 0..players {
        // (Every player watches the blocks, as our own client does.)
        m.send_as(p, ClientMsg::Watch(Feed::Blocks));
        m.send_as(p, ClientMsg::Watch(Feed::State));
        m.send_as(p, ClientMsg::Watch(Feed::Tiles));
    }
    let turn = vs_net_protocol::TURN_TICKS;
    let until = (minutes * 60.0 * vs_sim::FIXED_HZ as f64) as u64;
    let start = m.tick();
    let (mut turn_ms, mut tick_ms, mut blocks_kb, mut records_kb) = <(Samples, Samples, Samples, Samples)>::default();
    let mut systems: BTreeMap<&'static str, (f64, f64, u32)> = BTreeMap::new();
    let mut census = Vec::new();
    let mut parts: BTreeMap<String, (f64, u64)> = BTreeMap::new();
    let quarter = (until / 4).max(1);
    let _ = vs_core::profile::take();
    loop {
        let played = m.tick() - start;
        let (mut biggest_records, mut biggest_blocks) = (0, 0);
        for p in 0..players {
            let v = &mut views[p as usize];
            for msg in m.poll_as(p) {
                if o.profile {
                    match &msg {
                        ServerMsg::State(_) => {
                            let json = as_sent(&msg, "wire: records JSON", "wire: records deflate");
                            biggest_records = biggest_records.max(json.len());
                            crate::report::count_parts(&json, &mut parts);
                        }
                        ServerMsg::Blocks(_) => biggest_blocks = biggest_blocks.max(as_sent(&msg, "wire: blocks JSON", "wire: blocks deflate").len()),
                        _ => {}
                    }
                }
                v.take(msg);
            }
            v.saw_tick(m.tick());
            scripts[p as usize].update(v);
            for msg in v.flush() {
                m.send_as(p, msg);
            }
        }
        if o.profile && played > 0 {
            records_kb.push(biggest_records as f64 / 1024.0);
            blocks_kb.push(biggest_blocks as f64 / 1024.0);
        }
        if played > 0 && played % quarter < turn as u64 {
            census.push(format!("{:>4.0} s: {}", crate::report::secs(played), m.sim().census()));
        }
        if played >= until || (o.stop_when_settled && scripts.iter().all(|s| s.settled(until))) {
            break;
        }
        let t = Instant::now();
        let before = m.tick();
        m.run_timed(turn, &mut tick_ms);
        // A match that's over stands still: nothing more to play.
        if m.tick() == before {
            census.push(format!("{:>4.0} s: the match is over", crate::report::secs(before - start)));
            break;
        }
        turn_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        for (name, st) in vs_core::profile::take() {
            let e = systems.entry(name).or_default();
            e.0 += st.total_ms;
            e.1 = e.1.max(st.max_ms);
            e.2 += st.count;
        }
        if o.progress && (m.tick() - start) % (vs_sim::FIXED_HZ as u64 * 30) < turn as u64 {
            eprintln!("  {:.0} s of {:.0}", crate::report::secs(m.tick() - start), minutes * 60.0);
        }
    }
    let played = m.tick() - start;
    let wall = wall.elapsed().as_secs_f64();
    let mut rows: Vec<_> = systems.into_iter().map(|(name, (total, max, count))| (name.to_string(), total / (wall * 1000.0) * 100.0, total, count, max)).collect();
    rows.sort_by(|a, b| b.2.total_cmp(&a.2));
    let costs = Costs {
        turn_ms: turn_ms.stat(),
        turn_clock_ms: vs_net_protocol::TURN_MS,
        tick_ms: tick_ms.stat(),
        blocks_kb: blocks_kb.stat(),
        records_kb: records_kb.stat(),
        records_parts: crate::report::sorted_parts(parts),
        systems: if o.profile { rows } else { Vec::new() },
        ..Default::default()
    };
    let per_player = (0..players).map(|p| crate::player_report(&views[p as usize], &scripts[p as usize], until)).collect();
    Ok(Report { scenario: s.name.into(), runner: "local".into(), players, played: crate::report::secs(played), wall, costs, census, per_player })
}

/// The profiler's clock (once per process): ms since the first run.
fn profile_clock() {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now);
    vs_core::profile::set_clock(|| START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0));
    // (`VS_PROFILE_FINE=1`: also the scopes run once a unit a tick, which slow the run down.)
    vs_core::profile::set_fine(std::env::var_os("VS_PROFILE_FINE").is_some_and(|v| v == "1"));
}

/// What the server does with a message for a client that asks for compression (as ours do):
/// encode it, and deflate it if it's big enough (a compressor kept for the next, as the
/// server keeps one per connection). Timed as `json` and `deflate` (the server
/// does this for each player, outside the match's own profile); returns the JSON.
fn as_sent(msg: &ServerMsg, json: &'static str, deflate: &'static str) -> String {
    let t = Instant::now();
    let text = vs_net_protocol::encode(msg);
    vs_core::profile::record(json, t.elapsed().as_secs_f64() * 1000.0);
    if text.len() >= vs_net_protocol::COMPRESS_FROM {
        let t = Instant::now();
        thread_local! { static DEFLATER: std::cell::RefCell<vs_net_protocol::Deflater> = Default::default(); }
        std::hint::black_box(DEFLATER.with(|d| d.borrow_mut().deflate(&text)));
        vs_core::profile::record(deflate, t.elapsed().as_secs_f64() * 1000.0);
    }
    text
}
