//! The same command log must always produce the same simulation, whatever the frame rate.
//! The ten-minute standard check is compared against the committed golden hash stream, which
//! the browser (`?mode=hashcheck`) and the headless `hashcheck` binary compare against too.

use vs_game::determinism::{CHECK_EVERY, CHECK_TICKS, check_config, compare, format_hashes, golden, scripted_session};
use vs_game::maps::GameConfig;

const TICKS: u64 = 1800; // one minute at 30 Hz
const EVERY: u64 = 300;

#[test]
fn replays_are_identical() {
    let config = GameConfig::default();
    let a = scripted_session(&config, TICKS, EVERY, 1);
    let b = scripted_session(&config, TICKS, EVERY, 1);
    assert_eq!(a, b, "same commands, same state");
}

#[test]
fn presentation_does_not_affect_the_simulation() {
    let config = GameConfig::default();
    let every_tick = scripted_session(&config, TICKS, EVERY, 1);
    let rarely = scripted_session(&config, TICKS, EVERY, 7);
    let never = scripted_session(&config, TICKS, EVERY, 0);
    assert_eq!(every_tick, rarely);
    assert_eq!(every_tick, never);
}

#[test]
fn the_script_actually_changes_the_world() {
    let h = scripted_session(&GameConfig::default(), TICKS, EVERY, 0);
    let unique: std::collections::BTreeSet<_> = h.iter().collect();
    assert_eq!(unique.len(), h.len(), "every snapshot differs (the sim is doing something)");
}

#[test]
fn ten_minutes_match_the_golden_hashes() {
    let start = std::time::Instant::now();
    let hashes = scripted_session(&check_config(), CHECK_TICKS, CHECK_EVERY, 0);
    let line = format_hashes(&hashes);
    let unique: std::collections::BTreeSet<_> = hashes.iter().collect();
    assert_eq!(unique.len(), hashes.len(), "the world keeps changing for all ten minutes");
    println!("HASHES {line}\n({:.1}s for {CHECK_TICKS} ticks)", start.elapsed().as_secs_f32());
    if std::env::var_os("UPDATE_GOLDEN_HASHES").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../sim/src/golden_hashes.txt");
        let text = format!("# regenerate: UPDATE_GOLDEN_HASHES=1 cargo tg determinism\n{}\n", line.replace(' ', "\n"));
        std::fs::write(path, text).unwrap();
        return;
    }
    if let Err(e) = compare(&hashes, &golden()) {
        panic!("{e}\nIf the simulation changed on purpose, regenerate with UPDATE_GOLDEN_HASHES=1.");
    }
}

/// Path searches in batches spread over threads (as the server does) give exactly the same game
/// as one after another (as the browser does).
#[test]
fn path_searches_on_several_threads_change_nothing() {
    let run = |threads: usize| {
        vs_game::navigation::set_path_threads(threads);
        let h = scripted_session(&check_config(), 3 * 1800, CHECK_EVERY, 0);
        vs_game::navigation::set_path_threads(1);
        h
    };
    let one = run(1);
    assert_eq!(one, run(6), "six threads, the same game");
}
