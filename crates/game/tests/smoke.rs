//! Headless run of the full game: catches ECS access conflicts and logic panics without a
//! browser or GPU.

use vs_game::base::Base;
use vs_game::enemy::{Enemy, Waves};
use vs_physics::CharacterBody;

#[test]
fn first_wave_spawns_and_advances_on_base() {
    let mut app = vs_game::build_app();
    let dt = 1.0 / 60.0;

    // First intermission is 20 s; run until enemies are on the field.
    for _ in 0..(60 * 24) {
        app.update(dt);
    }
    assert_eq!(app.world.resource::<Waves>().wave, 1);

    let base = app.world.resource::<Base>().center();
    let dist = |app: &mut vs_core::App| -> (usize, f32) {
        let mut q = app.world.query_filtered::<&CharacterBody, bevy_ecs::query::With<Enemy>>();
        let d: Vec<f32> = q.iter(&app.world).map(|b| (b.position - base).length()).collect();
        (d.len(), d.iter().sum::<f32>() / d.len().max(1) as f32)
    };
    let (count, before) = dist(&mut app);
    assert!(count > 0, "enemies should have spawned");

    for _ in 0..(60 * 5) {
        app.update(dt);
    }
    let (_, after) = dist(&mut app);
    assert!(after < before - 5.0, "enemies should close in on the base: {before} -> {after}");
}
