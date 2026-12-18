//! Headless runs of the full game, driven only through player commands. Catches ECS access
//! conflicts and logic bugs without a browser or GPU.

use crate::support::*;
use bevy_ecs::query::With;
use vs_core::App;
use vs_core::glam::IVec2;
use vs_game::commands::{DesignationKind, PlayerCommand};
use vs_game::enemy::{Enemy, Waves};
use vs_game::keep::Keep;
use vs_game::resources::{STONE, Stockpile, WOOD};
use vs_game::buildings::BuildingKind;
use vs_game::turrets::TurretKind;
use vs_game::world::Blocks;
use vs_physics::CharacterBody;
use vs_voxel::VoxelWorld;

#[test]
fn workers_gather_and_build() {
    let mut app = vs_game::build_app();
    run(&mut app, 1.0);
    let stock = |app: &App, r| p0::<Stockpile>(&app.world).0.get(r);
    let (wood0, stone0) = (stock(&app, WOOD), stock(&app, STONE));

    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(23, 23) });
    run(&mut app, 60.0);
    let wood1 = stock(&app, WOOD);
    assert!(wood1 > wood0, "workers should deliver wood: {wood0} -> {wood1}");

    // A short wall near the keep (clear of it), built from stockpiled stone.
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(8, -3), to: IVec2::new(8, 3), height: 2, material: vs_game::materials::Material::StoneWall });
    run(&mut app, 60.0);
    let wall = app.world.resource::<Blocks>().wall;
    let world = app.world.resource::<VoxelWorld>();
    let built = (-3..=3)
        .flat_map(|z| (0..80).map(move |y| vs_core::glam::IVec3::new(8, y, z)))
        .filter(|&p| world.get(p) == wall)
        .count();
    assert!(built >= 7, "wall blocks built: {built}");
    assert!(stock(&app, STONE) < stone0 + 50, "stone was spent");

    // Take it down again: blocks disappear and the stone comes back.
    let stone_before = stock(&app, STONE);
    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Deconstruct, min: IVec2::new(8, -3), max: IVec2::new(8, 3) });
    run(&mut app, 60.0);
    let world = app.world.resource::<VoxelWorld>();
    let left = (-3..=3)
        .flat_map(|z| (0..80).map(move |y| vs_core::glam::IVec3::new(8, y, z)))
        .filter(|&p| world.get(p) == wall)
        .count();
    assert_eq!(left, 0, "wall fully deconstructed");
    // (Three blocks in four give their stone back.)
    let back = stock(&app, STONE).saturating_sub(stone_before);
    assert!(back * 100 >= built as u32 * 55, "deconstruction refunds about three quarters of the stone: {back} of {built}");
}

#[test]
fn digging_levels_an_area_and_leaves_a_ramp() {
    use vs_game::navigation::{Goal, Navigation};
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let (lo, hi) = (IVec2::new(7, -3), IVec2::new(12, 3));
    let ground = app.world.resource::<Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    let floor = ground - 3;
    send(&mut app, PlayerCommand::DigArea { min: lo, max: hi, floor, steps: true });
    run(&mut app, 240.0);

    let nav = app.world.resource::<Navigation>();
    let mut level = 0;
    let mut ramp = 0;
    for z in lo.y..=hi.y {
        for x in lo.x..=hi.x {
            let h = nav.surface_at(IVec2::new(x, z)).unwrap().y;
            assert!(h >= floor, "never deeper than asked ({x},{z}) = {h}");
            if h == floor {
                level += 1;
            } else {
                ramp += 1;
            }
        }
    }
    assert!(level >= 30, "most of the pit is level at the floor: {level} columns");
    assert!(ramp > 0 && ramp <= 7, "one edge keeps ramp steps: {ramp} columns");

    let pit = vs_core::glam::Vec3::new(11.5, floor as f32, 2.5);
    let out = nav.find_path(pit, Goal::Near { column: IVec2::new(16, 0), radius: 0, level: None });
    assert!(out.is_some(), "a worker can walk out of the pit");
}

#[test]
fn stairs_let_workers_walk_on_walls() {
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, STONE, 60);
    run(&mut app, 0.5);

    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(6, -3), to: IVec2::new(6, 3), height: 3, material: vs_game::materials::Material::StoneWall });
    send(&mut app, PlayerCommand::BuildStairs { from: IVec2::new(10, 0), to: IVec2::new(6, 0) });
    run(&mut app, 90.0);
    assert_eq!(p0::<vs_game::workers::Jobs>(&app.world).board.len(), 0, "wall and stairs finished");

    let wall_top = app.world.resource::<vs_game::navigation::Navigation>().surface_at(IVec2::new(6, 2)).unwrap().y;
    let worker = {
        let mut q = app.world.query_filtered::<bevy_ecs::entity::Entity, With<vs_game::workers::Worker>>();
        q.iter(&app.world).next().unwrap()
    };
    let id = *app.world.get::<vs_core::NetId>(worker).unwrap();
    send(&mut app, PlayerCommand::MoveUnits { units: vec![id], to: IVec2::new(6, 2) });
    run(&mut app, 25.0);
    let body = app.world.get::<CharacterBody>(worker).unwrap();
    assert!(
        (body.position.y - wall_top as f32).abs() < 0.3 && (body.position.x - 6.5).abs() < 1.6,
        "worker should stand on the wall top (y {wall_top}), is at {:?}",
        body.position
    );
}

#[test]
fn waves_attack_and_turrets_fight() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::Turret(TurretKind::Bolt), column: IVec2::new(5, 5) });
    send(&mut app, PlayerCommand::CallWave);
    run(&mut app, 8.0);
    assert_eq!(p0::<Waves>(&app.world).wave, 1);

    let keep = p0::<Keep>(&app.world).center();
    let mean_dist = |app: &mut App| -> (usize, f32) {
        let mut q = app.world.query_filtered::<&CharacterBody, With<Enemy>>();
        let d: Vec<f32> = q.iter(&app.world).map(|b| (b.position - keep).length()).collect();
        (d.len(), d.iter().sum::<f32>() / d.len().max(1) as f32)
    };
    let (count, before) = mean_dist(&mut app);
    assert!(count > 0, "enemies should have spawned");
    run(&mut app, 10.0);
    let (_, after) = mean_dist(&mut app);
    assert!(after < before - 5.0, "enemies close in on the keep: {before} -> {after}");

    // Let the wave arrive; the turret and workers' fate don't matter, only that nothing panics
    // and the simulation keeps progressing.
    run(&mut app, 60.0);
}

/// When one worker is left finishing a layer, the others start the next where it's clear
/// instead of standing about waiting.
#[test]
fn diggers_do_not_queue_up_behind_the_last_block_of_a_layer() {
    let mut app = vs_game::build_app();
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
    run(&mut app, 0.5);
    let (lo, hi) = (IVec2::new(7, -8), IVec2::new(18, 8));
    let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    send(&mut app, PlayerCommand::DigArea { min: lo, max: hi, floor: ground - 4, steps: true });
    run(&mut app, 3.0);
    for _ in 0..40 {
        run(&mut app, 3.0);
        let mut wq = app.world.query::<&vs_game::workers::Worker>();
        let idle = wq.iter(&app.world).filter(|w| w.task == vs_game::workers::Task::Idle).count();
        let jobs = app.world.resource::<vs_game::players::PerPlayer<vs_game::workers::Jobs>>();
        let free = jobs[vs_game::players::PlayerId(0)].board.iter().filter(|(_, j)| j.claimed_by.is_none()).count();
        assert!(free < 30 || idle <= 2, "{idle} workers idle with {free} blocks still to dig");
    }
}

#[test]
fn shaped_runs_leave_the_gaps_that_make_pillars_arches_battlements_and_windows() {
    use vs_game::materials::{Material, Shape};
    let mut app = vs_game::build_app();
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
    vs_game::storage::add_to_keep(&mut app.world, STONE, 500);
    run(&mut app, 1.0);
    // A run of eight columns for each shape, 12 blocks apart.
    for (n, shape) in [Shape::Pillars, Shape::Arches, Shape::Battlements, Shape::Windows].into_iter().enumerate() {
        let z = -20 + n as i32 * 10;
        send(&mut app, PlayerCommand::BuildShaped { from: IVec2::new(8, z), to: IVec2::new(15, z), height: 4, material: Material::StoneWall, shape });
    }
    run(&mut app, 600.0);
    let wall = app.world.resource::<Blocks>().wall;
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    let world = app.world.resource::<VoxelWorld>();
    // Count a shape's blocks along its run (any height above the ground).
    let count = |z: i32| -> Vec<usize> {
        (8..=15)
            .map(|x| {
                let base = nav.surface_at(IVec2::new(x, z)).map_or(0, |s| s.y);
                (base - 8..base + 8).filter(|&y| world.get(vs_core::glam::IVec3::new(x, y, z)) == wall).count()
            })
            .collect()
    };
    let (pillars, arches, battle, windows) = (count(-20), count(-10), count(0), count(10));
    assert!(pillars.iter().enumerate().all(|(i, &n)| if i % 2 == 0 { n >= 3 } else { n == 0 }), "a column every other block: {pillars:?}");
    assert!(arches[0] >= 4 && arches[4] >= 4 && arches[1] == 2 && arches[2] == 1, "pillars with a lintel between: {arches:?}");
    assert!(battle[0] == 4 && battle[1] == 3, "gaps along the top: {battle:?}");
    assert!(windows[0] == 4 && windows[1] == 3, "a window every third block: {windows:?}");
}

/// A small, deep pit with a crowd of workers: everyone who can reach a block keeps digging, the
/// pit goes all the way down, and nobody ends up stuck at the bottom.
#[test]
fn a_deep_narrow_pit_gets_dug_to_the_bottom_by_a_crowd() {
    let mut app = vs_game::build_app();
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
    let keep = p0::<vs_game::keep::Keep>(&app.world).base.as_vec3();
    for i in 0..14 {
        vs_game::workers::spawn_worker(&mut app.world, vs_game::players::PlayerId(0), keep + vs_core::glam::Vec3::new(6.0 + (i % 4) as f32, 1.0, (i / 4) as f32 - 2.0));
    }
    run(&mut app, 0.5);
    let (lo, hi) = (IVec2::new(10, -2), IVec2::new(14, 2));
    let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(IVec2::new(12, 0)).unwrap().y;
    let floor = ground - 12;
    send(&mut app, PlayerCommand::DigArea { min: lo, max: hi, floor, steps: true });
    run(&mut app, 0.2);
    let digs = |app: &App| p0::<vs_game::workers::Jobs>(&app.world).board.iter().filter(|(_, j)| matches!(j.data, vs_game::workers::WorkJob::Dig(_))).count();
    let planned = digs(&app);
    assert!(planned >= 200, "a deep pit's worth of digging ({planned})");
    // It never stalls: every minute, some of it gets dug.
    let mut last = planned;
    for minute in 0..20 {
        run(&mut app, 60.0);
        let now = digs(&app);
        if now == 0 {
            break;
        }
        assert!(now < last, "minute {minute}: stuck at {now} blocks left");
        last = now;
    }
    assert_eq!(digs(&app), 0, "dug to the bottom");
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    let deepest = (lo.y..=hi.y).flat_map(|z| (lo.x..=hi.x).map(move |x| IVec2::new(x, z))).filter_map(|c| nav.surface_at(c)).map(|s| s.y).min().unwrap();
    assert!(deepest <= floor + 1, "the floor reached ({deepest}, wanted {floor})");
    let _ = nav;
    // Nobody is trapped down there: every worker can walk back to the keep.
    let bodies: Vec<vs_core::glam::Vec3> = app.world.query::<(&vs_game::workers::Worker, &vs_physics::CharacterBody)>().iter(&app.world).map(|(_, b)| b.position).collect();
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    for p in bodies {
        let path = nav.find_path(p, vs_game::navigation::Goal::Near { column: IVec2::new(keep.x as i32, keep.z as i32), radius: 6, level: None });
        assert!(path.is_some(), "a worker at {p} can't get out");
    }
}

/// A pit deeper than its rim is long can't have steps down to its floor: it's refused (nothing
/// posted), and one that fits is taken.
#[test]
fn a_pit_too_deep_for_steps_is_refused() {
    use vs_game::commands::{CommandQueue, PlayerCommand};
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(IVec2::new(12, 0)).unwrap().y;
    let jobs = |app: &App| p0::<vs_game::workers::Jobs>(&app.world).board.iter().count();
    let before = jobs(&app);
    // 3x3: a rim of 8 columns, so at most 8 deep. 14 deep: refused.
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::DigArea { min: IVec2::new(12, -1), max: IVec2::new(14, 1), floor: ground - 14, steps: true });
    run(&mut app, 0.2);
    assert_eq!(jobs(&app), before, "too deep for steps: nothing posted");
    // 7 deep fits.
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::DigArea { min: IVec2::new(12, -1), max: IVec2::new(14, 1), floor: ground - 7, steps: true });
    run(&mut app, 0.2);
    assert!(jobs(&app) > before, "a pit that fits is dug");
}

/// Long runs of busy games, checking every few seconds for workers standing idle while there's
/// work they could start and walk to. Prints what it finds (and saves the state the first
/// time) rather than failing on the first, to see the whole picture.
/// `cargo test --release -p vs-game --test game -- --ignored smoke::find_idle_workers --nocapture`
#[test]
#[ignore]
fn find_idle_workers() {
    type Setup = fn(&mut App);
    let scenarios: [(&str, Setup); 3] = [
        ("busy", |app| vs_game::bench::busy(app)),
        ("many orders", |app| {
            vs_game::bench::busy(app);
            vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::WOOD, 400);
            vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 400);
            let g = |app: &App, c: IVec2| app.world.resource::<vs_game::navigation::Navigation>().surface_at(c).map_or(20, |s| s.y);
            let (a, b) = (g(app, IVec2::new(30, 20)), g(app, IVec2::new(-30, -24)));
            for c in [
                PlayerCommand::DigArea { min: IVec2::new(26, 16), max: IVec2::new(34, 24), floor: a - 6, steps: true },
                PlayerCommand::DigArea { min: IVec2::new(-34, -28), max: IVec2::new(-26, -20), floor: b - 4, steps: true },
                PlayerCommand::BuildWall { from: IVec2::new(-20, 30), to: IVec2::new(20, 30), height: 3, material: vs_game::materials::Material::StoneWall },
                PlayerCommand::BuildStairs { from: IVec2::new(0, 26), to: IVec2::new(0, 29) },
            ] {
                app.world.resource_mut::<vs_game::commands::CommandQueue>().push(c);
            }
            for k in 0..4 {
                let _ = place_somewhere(app, vs_game::buildings::BuildingKind::House, (0..40).map(|i| IVec2::new(-40 + i * 3, 40 + k * 8)));
            }
        }),
        ("recall and back", |app| vs_game::bench::busy(app)),
    ];
    for (name, setup) in scenarios {
        let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { creative: true, ..Default::default() });
        run(&mut app, 1.0);
        setup(&mut app);
        let mut found = 0;
        // Each worker's (task, place, load, work left) and how many checks in a row it's been
        // the same: frozen in a task without getting anywhere.
        let mut last: std::collections::BTreeMap<u64, (String, u32)> = std::collections::BTreeMap::new();
        let mut frozen_reported = 0;
        for second in (0..360).step_by(5) {
            run(&mut app, 5.0);
            let state = vs_game::workers::debug_state(&mut app.world);
            let jobs_left = state["players"][0]["jobs"].as_array().map_or(0, |a| a.len());
            for w in state["workers"].as_array().unwrap() {
                let id = w["id"].as_u64().unwrap();
                let at = w["at"].as_array().unwrap().iter().map(|v| format!("{:.0}", v.as_f64().unwrap())).collect::<Vec<_>>().join(",");
                let key = format!("{} @{} carrying {} left {:.1}", w["task"], at, w["carrying"], w["work_left"].as_f64().unwrap_or(0.0));
                let e = last.entry(id).or_insert((String::new(), 0));
                if e.0 == key { e.1 += 1 } else { *e = (key.clone(), 0) }
                if e.1 == 6 && jobs_left > 0 && !key.starts_with("\"Idle") && frozen_reported < 10 {
                    frozen_reported += 1;
                    println!("{name} t={second}s: worker {id} frozen 30 s: {key} (path {} stuck {} blocked {} dead ends {})", w["path_len"], w["stuck"], w["blocked"], w["dead_ends"]);
                }
            }
            if name == "recall and back" && (second == 60 || second == 90) {
                app.world.resource_mut::<vs_game::commands::CommandQueue>().push(PlayerCommand::SetRecall(second == 60));
            }
            let idle = vs_game::workers::stalled_workers(&mut app.world, (10.0 * vs_game::FIXED_HZ) as u32);
            if !idle.is_empty() {
                println!("{name} t={second}s: {} idle with free jobs about, e.g. {:?}", idle.len(), idle[0]);
            }
            let stalls: Vec<_> = idle.into_iter().filter(|s| !s.reachable.is_empty()).collect();
            if !stalls.is_empty() {
                if found == 0 {
                    let state = vs_game::workers::debug_state(&mut app.world);
                    let path = std::env::temp_dir().join(format!("vs-stall-{}.json", name.replace(' ', "-")));
                    std::fs::write(&path, serde_json::to_string_pretty(&state).unwrap()).unwrap();
                    println!("{name}: state saved to {}", path.display());
                }
                found += 1;
                println!("{name} t={second}s: {} stalled, e.g. {:?}", stalls.len(), stalls[0]);
            }
        }
        let jobs = p0::<vs_game::workers::Jobs>(&app.world).board.len();
        println!("{name}: {found} checks with stalls; {jobs} jobs left");
    }
}

/// Replays a "Capture state" file from the pause menu: loads the game it holds and plays on,
/// reporting stalls (what it was captured for).
/// `CAPTURE=path/to/voxel-siege-state-tickN.json cargo test --release -p vs-game --test game -- --ignored smoke::replay_capture --nocapture`
#[test]
#[ignore]
fn replay_capture() {
    let Ok(path) = std::env::var("CAPTURE") else {
        println!("set CAPTURE to a captured state file");
        return;
    };
    let file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read the capture")).expect("JSON");
    println!("captured stalls: {}", serde_json::to_string_pretty(&file["state"]["stalls"]).unwrap());
    let mut app = vs_game::save::load_json(&file["save"].to_string()).expect("the save in it loads");
    for second in (0..180).step_by(5) {
        run(&mut app, 5.0);
        for s in vs_game::workers::stalled_workers(&mut app.world, (10.0 * vs_game::FIXED_HZ) as u32) {
            println!("t={second}s: {s:?}");
        }
    }
}





/// Every icon the game, its texts and the page name is in the page's icon sheet.
#[test]
fn every_icon_is_in_the_sheet() {
    let sheet = include_str!("../../../web/icons.svg");
    let mut named: Vec<String> = vs_game::controls::Tool::ALL.iter().map(|t| t.icon().to_string()).collect();
    named.extend(vs_game::tech::tiers(&vs_game::rules::RuleBook::default()).iter().flat_map(|t| &t.unlocks).map(|u| u.icon.to_string()));
    named.extend(vs_game::resources::ALL.iter().map(|(r, _)| vs_game::hud::resource_icon(*r).to_string()));
    let is_name = |n: &&str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
    // What stands between `open` and `close` in a source, where it can be an icon's name.
    let mut scan = |source: &str, open: &str, close: char| {
        let found = source.split(open).skip(1).filter_map(|s| s.split(close).next()).filter(is_name).map(str::to_string).collect::<Vec<_>>();
        named.extend(found);
    };
    let hud = include_str!("../../src/hud.rs");
    scan(hud, "icon: \"", '"');
    scan(hud, "stat(\"", '"');
    scan(include_str!("../../../web/src/lib.rs"), "icon(\"", '"');
    scan(include_str!("../../../web/index.html"), "#i-", '"');
    for source in [hud, include_str!("../../src/daylight.rs"), include_str!("../../../web/src/lib.rs")] {
        // `:name:` in string literals (a path's `::` leaves nothing between the colons).
        for line in source.lines().filter(|l| l.contains('"') && !l.trim_start().starts_with("//")) {
            let parts: Vec<&str> = line.split(':').collect();
            for w in parts.windows(3).filter(|w| is_name(&w[1])) {
                // (Not a path, `a::name::b`, or an action, `order:cancel:3`.)
                if !w[0].is_empty() && !w[2].is_empty() && !w[0].ends_with(|c: char| c.is_alphanumeric()) {
                    named.push(w[1].to_string());
                }
            }
        }
    }
    let missing: std::collections::BTreeSet<&String> = named.iter().filter(|n| !sheet.contains(&format!("id=\"i-{n}\""))).collect();
    assert!(named.len() > 80 && missing.is_empty(), "{} icons named; not in the sheet: {missing:?}", named.len());
}
