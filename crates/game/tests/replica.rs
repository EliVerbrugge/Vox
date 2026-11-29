//! A mirror that only applies replicated frames ends up showing exactly what the simulation
//! has (the setup used when the simulation runs on a worker thread).

use vs_game::commands::CommandQueue;
use vs_game::replica::{Frame, Mirror, Replicator, fingerprint};
use vs_voxel::VoxelWorld;

fn check_same(sim: &mut vs_core::App, mirror: &mut vs_core::App, when: &str) {
    let (a, b) = (fingerprint(&mut sim.world), fingerprint(&mut mirror.world));
    let only_sim: Vec<_> = a.0.keys().filter(|k| !b.0.contains_key(k)).collect();
    let only_mirror: Vec<_> = b.0.keys().filter(|k| !a.0.contains_key(k)).collect();
    assert!(only_sim.is_empty() && only_mirror.is_empty(), "{when}: entities only in the simulation {only_sim:?}, only in the mirror {only_mirror:?}");
    let differ: Vec<_> = a.0.iter().filter(|(k, v)| b.0.get(k) != Some(v)).map(|(k, _)| k).collect();
    assert!(differ.is_empty(), "{when}: entities differ: {differ:?}");
    for ((ta, va), (tb, vb)) in a.1.iter().zip(&b.1) {
        assert_eq!((ta, va), (tb, vb), "{when}: resource {ta} differs");
    }
    let blocks = |app: &vs_core::App| app.world.resource::<VoxelWorld>().changes().collect::<Vec<_>>();
    assert!(blocks(sim) == blocks(mirror), "{when}: block changes differ");
}

#[test]
fn a_mirror_fed_frames_matches_the_simulation() {
    let config = vs_game::determinism::check_config();
    let mut sim = vs_game::build_app_with(&config);
    let mut replicator = Replicator::new(&mut sim.world);
    let mut mirror = vs_game::build_app_with(&config);
    let mut commands = vs_game::determinism::script(&mut sim);
    commands.reverse();
    let mut bytes_sent = 0usize;
    for t in 1..=6000u64 {
        while commands.last().is_some_and(|(at, _)| *at == t) {
            let (_, c) = commands.pop().unwrap();
            sim.world.resource_mut::<CommandQueue>().push(c);
        }
        sim.run_tick();
        // Frames go over as bytes, a few ticks at a time (as a worker posting messages would).
        if t % 3 == 0 {
            let bytes = replicator.capture(&mut sim.world).encode();
            bytes_sent += bytes.len();
            Mirror::apply(&mut mirror.world, &Frame::decode(&bytes).unwrap()).unwrap();
            // The mirror draws, previews and fills the HUD as usual.
            mirror.run_frame(1.0 / 60.0, 0.0);
        }
        if t % 1500 == 0 {
            check_same(&mut sim, &mut mirror, &format!("tick {t}"));
        }
    }
    let per_sec = bytes_sent as f64 / (6000.0 / vs_game::FIXED_HZ as f64);
    println!("replication: {:.1} KB/s", per_sec / 1024.0);
    assert!(per_sec < 2.0 * 1024.0 * 1024.0, "replication stays cheap ({per_sec:.0} bytes/s)");
}

#[test]
fn a_mirror_of_a_loaded_game_matches_too() {
    let mut first = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut first.world, vs_game::resources::STONE, 80);
    for _ in 0..1800 {
        first.run_tick();
    }
    let json = vs_game::save::to_json(&mut first.world);
    let mut sim = vs_game::save::load_json(&json).unwrap();
    let mut replicator = Replicator::new(&mut sim.world);
    let mut mirror = vs_game::save::load_json(&json).unwrap();
    for t in 1..=900u64 {
        sim.run_tick();
        if t % 2 == 0 {
            Mirror::apply(&mut mirror.world, &Frame::decode(&replicator.capture(&mut sim.world).encode()).unwrap()).unwrap();
        }
    }
    check_same(&mut sim, &mut mirror, "after loading");
}
