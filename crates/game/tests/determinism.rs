//! The same command log must always produce the same simulation, whatever the frame rate.
//! The printed hash stream is compared against the browser (`?mode=hashcheck`).

use vs_game::determinism::{format_hashes, scripted_session};
use vs_game::maps::GameConfig;

const TICKS: u64 = 1800; // one minute at 30 Hz
const EVERY: u64 = 300;

#[test]
fn replays_are_identical() {
    let config = GameConfig::default();
    let a = scripted_session(&config, TICKS, EVERY, 1);
    let b = scripted_session(&config, TICKS, EVERY, 1);
    assert_eq!(a, b, "same commands, same state");
    println!("HASHES {}", format_hashes(&a));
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
