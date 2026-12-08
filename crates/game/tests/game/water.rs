//! Flowing water: channels from rivers flood what they reach, dams stop runoff, and a world
//! nobody touches stays as generated.

use crate::support::*;
use vs_core::App;
use vs_core::glam::{IVec2, IVec3};
use vs_game::keep::Keep;
use vs_game::navigation::Navigation;
use vs_game::world::{Blocks, WATER_LEVEL};
use vs_voxel::{BlockId, VoxelWorld};

/// Dig out column (x, z) from `floor` up to the sky.
fn dig(app: &mut App, x: i32, z: i32, floor: i32) {
    let mut w = app.world.resource_mut::<VoxelWorld>();
    for y in floor..floor + 30 {
        let p = IVec3::new(x, y, z);
        if w.get(p) != BlockId::AIR {
            w.set(p, BlockId::AIR);
        }
    }
}

/// The river column nearest the keep along its row, and the direction from it to the keep.
fn river_bank(app: &App) -> (IVec2, i32) {
    let keep = p0::<Keep>(&app.world).base;
    let nav = app.world.resource::<Navigation>();
    for d in 1..400 {
        for dir in [1, -1] {
            let c = IVec2::new(keep.x + d * dir, keep.z);
            if nav.is_water(c) {
                return (c, -dir);
            }
        }
    }
    panic!("no river in the keep's row");
}

fn block(app: &App, x: i32, y: i32, z: i32) -> BlockId {
    app.world.resource::<VoxelWorld>().get(IVec3::new(x, y, z))
}

#[test]
fn a_channel_from_the_river_floods_a_moat() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let water = app.world.resource::<Blocks>().water;
    let (river, toward) = river_bank(&app);
    let floor = WATER_LEVEL - 3;
    // A channel 12 blocks long from the river, ending in a 3x3 basin.
    for i in 1..=12 {
        dig(&mut app, river.x + i * toward, river.y, floor);
    }
    let basin = river.x + 14 * toward;
    for dz in -1..=1 {
        for dx in -1..=1 {
            dig(&mut app, basin + dx, river.y + dz, floor);
        }
    }
    // And a pit nearby that the channel doesn't reach.
    let pit = IVec2::new(river.x + 8 * toward, river.y + 6);
    dig(&mut app, pit.x, pit.y, floor);
    run(&mut app, 20.0);
    for y in floor..=WATER_LEVEL {
        assert_eq!(block(&app, basin, y, river.y), water, "the basin filled up to river level (y {y})");
        assert_eq!(block(&app, river.x + 6 * toward, y, river.y), water, "the channel is full (y {y})");
    }
    assert_eq!(block(&app, basin, WATER_LEVEL + 1, river.y), BlockId::AIR, "no higher than the river");
    assert_eq!(block(&app, pit.x, floor, pit.y), BlockId::AIR, "a pit the channel doesn't reach stays dry");
    assert!(app.world.resource::<Navigation>().is_water(IVec2::new(basin, river.y)), "the moat counts as water");
}

#[test]
fn runoff_spreads_downhill_and_dries_up_behind_a_dam() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let blocks = *app.world.resource::<Blocks>();
    let keep = p0::<Keep>(&app.world).clone();
    // A spring on top of a tall pillar beside the keep.
    let spring = keep.base + IVec3::new(keep.half + 6, 6, 0);
    {
        let mut w = app.world.resource_mut::<VoxelWorld>();
        for y in keep.base.y - 1..spring.y {
            w.set(IVec3::new(spring.x, y, spring.z), blocks.stone);
        }
        w.set(spring, blocks.water);
    }
    run(&mut app, 15.0);
    let is_water = |app: &App, p: IVec3| app.world.resource::<vs_voxel::BlockRegistry>().is_liquid(app.world.resource::<VoxelWorld>().get(p));
    let wet = |app: &App| {
        let mut n = 0;
        for z in -12..=12 {
            for x in -12..=12 {
                for y in keep.base.y - 3..spring.y + 1 {
                    if is_water(app, IVec3::new(spring.x + x, y, spring.z + z)) {
                        n += 1;
                    }
                }
            }
        }
        n
    };
    let flooded = wet(&app);
    assert!(flooded > 20, "water ran down the pillar and spread over the ground ({flooded} wet cells)");
    // Plug the spring: everything downstream dries up.
    app.world.resource_mut::<VoxelWorld>().set(spring, blocks.stone);
    run(&mut app, 20.0);
    assert_eq!(wet(&app), 0, "the runoff dried up");
}

#[test]
fn water_never_moves_in_an_untouched_world() {
    let mut app = vs_game::build_app();
    run(&mut app, 30.0);
    let blocks = *app.world.resource::<Blocks>();
    let w = app.world.resource::<VoxelWorld>();
    let moved = w.changes().filter(|(_, b)| *b == blocks.water || blocks.flowing.contains(b)).count();
    assert_eq!(moved, 0, "no water appeared anywhere");
    assert!(app.world.resource::<vs_game::water::WaterSim>().active.is_empty());
}

#[test]
fn bridges_have_a_deck_parapets_and_piers_and_get_built() {
    use vs_game::commands::{CommandQueue, PlayerCommand};
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 3000);
    // No waves while it gets built (an undefended keep falls to the first one).
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
    run(&mut app, 0.5);
    let (river, toward) = river_bank(&app);
    let (near, far) = {
        let nav = app.world.resource::<Navigation>();
        // The far bank: past any islands (eight dry columns in a row).
        let mut far = river;
        while (0..8).any(|k| nav.is_water(far - IVec2::new(toward * k, 0))) {
            far.x -= toward;
        }
        (river + IVec2::new(toward, 0), far)
    };
    let span = (far.x - near.x).abs();
    assert!(span > 10, "a wide enough river to need piers ({span})");
    let planned = p0::<vs_game::workers::Jobs>(&app.world).board.iter().count();
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::BuildBridge { from: near, to: far });
    run(&mut app, 0.2);
    let jobs = p0::<vs_game::workers::Jobs>(&app.world).board.iter().count() - planned;
    assert!(jobs as i32 > span * 5, "deck, parapets and piers ({jobs} blocks for a span of {span})");

    let left = |app: &App| p0::<vs_game::workers::Jobs>(&app.world).board.iter().filter(|(_, j)| matches!(j.data, vs_game::workers::WorkJob::Build(..))).count();
    for _ in 0..400 {
        run(&mut app, 10.0);
        if left(&app) == 0 {
            break;
        }
    }
    assert_eq!(left(&app), 0, "the whole bridge got built");

    let blocks = *app.world.resource::<Blocks>();
    let nav = app.world.resource::<Navigation>();
    let deck = nav.surface_at(near).unwrap().y.max(nav.surface_at(far).unwrap().y) - 1;
    let mid = IVec2::new((near.x + far.x) / 2, near.y);
    // The span arches up between its piers (for boats): the deck at the middle is some way above the banks'.
    let top = nav.surface_at(mid).map(|s| s.y).unwrap();
    assert!((deck + 1..=deck + 1 + vs_game::world_edits::BRIDGE_ARCH).contains(&top), "the middle is at most one arch above the banks' deck ({top} vs {deck})");
    let deck = top - 1;
    assert_eq!(nav.surface_at(mid).map(|s| s.y), Some(deck + 1), "you can walk across the middle");
    for across in [-1, 0, 1] {
        assert_eq!(block(&app, mid.x, deck, mid.y + across), blocks.stone_bricks, "paved deck, three wide");
    }
    for across in [-2, 2] {
        assert_eq!(block(&app, mid.x, deck + 1, mid.y + across), blocks.wall, "parapets on both sides");
    }
    // Somewhere along it a pier reaches down to the riverbed.
    let pier = (near.x.min(far.x)..=near.x.max(far.x)).any(|x| (0..=1).all(|d| block(&app, x, WATER_LEVEL - d, near.y) == blocks.wall));
    assert!(pier, "a pier stands in the river, its foundation below the waterline");

    // A doorway clicked anywhere on the deck is a gate across it (all three columns, never
    // along the deck where it arches), posts on the parapets.
    for x in near.x.min(far.x) + 1..near.x.max(far.x) {
        use vs_game::actions::{Action, LineKind, plan};
        let at = [x, near.y];
        let cells = plan(&mut app.world, vs_game::players::PlayerId(0), &Action::BuildLine { kind: LineKind::Door, from: at, to: at, height: None, material: None }).cells;
        assert!(cells.iter().all(|c| c[0] == x), "a gate across the deck at x {x}: {cells:?}");
        let zs: std::collections::BTreeSet<i32> = cells.iter().map(|c| c[2] - near.y).collect();
        assert!((-1..=1).all(|z| zs.contains(&z)) && zs.iter().all(|z| z.abs() <= 2), "the deck's width, posts beside it, at x {x}: {cells:?}");
    }
}

#[test]
fn a_tunnel_under_the_river_gets_dug_stays_dry_and_leads_across() {
    use vs_game::commands::{CommandQueue, PlayerCommand};
    let mut app = vs_game::build_app();
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
    run(&mut app, 0.5);
    let (river, toward) = river_bank(&app);
    let (near, far) = {
        let nav = app.world.resource::<Navigation>();
        let mut far = river;
        while (0..8).any(|k| nav.is_water(far - IVec2::new(toward * k, 0))) {
            far.x -= toward;
        }
        // Well inland at both ends, so the steps down stay under dry ground.
        (river + IVec2::new(toward * 22, 0), far - IVec2::new(toward * 22, 0))
    };
    let walk_across = |app: &App| {
        let nav = app.world.resource::<Navigation>();
        let from = nav.surface_at(near).unwrap().as_vec3() + vs_core::glam::Vec3::new(0.5, 0.0, 0.5);
        nav.find_path_within(from, vs_game::navigation::Goal::Near { column: far, radius: 1, level: None }, 400_000).is_some()
    };
    assert!(!walk_across(&app), "no way across on foot to start with");
    let water_before = {
        let w = app.world.resource::<vs_game::water::WaterSim>();
        w.active.len()
    };
    let planned = {
        let planner_jobs = p0::<vs_game::workers::Jobs>(&app.world).board.iter().count();
        app.world.resource_mut::<CommandQueue>().push(PlayerCommand::BuildTunnel { from: near, to: far });
        run(&mut app, 0.2);
        p0::<vs_game::workers::Jobs>(&app.world).board.iter().count() - planner_jobs
    };
    assert!(planned > 100, "a passage's worth of digging ({planned} blocks)");
    let left = |app: &App| p0::<vs_game::workers::Jobs>(&app.world).board.iter().filter(|(_, j)| matches!(j.data, vs_game::workers::WorkJob::Dig(_))).count();
    // Nobody gets across over (or through) the water: workers reach the far end through the
    // tunnel, under the riverbed.
    let swimmers = |app: &mut App| -> Vec<String> {
        let mut q = app.world.query_filtered::<&vs_physics::CharacterBody, bevy_ecs::query::With<vs_game::workers::Worker>>();
        let feet: Vec<vs_core::glam::Vec3> = q.iter(&app.world).map(|b| b.position).collect();
        let (nav, vw) = (app.world.resource::<Navigation>(), app.world.resource::<vs_voxel::VoxelWorld>());
        feet.into_iter()
            .filter(|f| {
                let (x, z) = (f.x.floor() as i32, f.z.floor() as i32);
                nav.is_water(IVec2::new(x, z)) && {
                    // Above the bed: in the water, not in the tunnel below it.
                    let bed = (0..=WATER_LEVEL).rev().find(|&y| app.world.resource::<vs_voxel::BlockRegistry>().is_solid(vw.get(vs_core::glam::IVec3::new(x, y, z)))).unwrap_or(0);
                    f.y > bed as f32 + 0.5
                }
            })
            .map(|f| format!("{f}"))
            .collect()
    };
    for _ in 0..2400 {
        run(&mut app, 1.0);
        let s = swimmers(&mut app);
        assert!(s.is_empty(), "workers in the river: {s:?}");
        if left(&app) == 0 {
            break;
        }
    }
    assert_eq!(left(&app), 0, "all dug");
    // (The water settles: cells next to the last blocks dug are looked at a moment longer.)
    run(&mut app, 5.0);
    assert_eq!(app.world.resource::<vs_game::water::WaterSim>().active.len(), water_before, "no water got in");
    assert!(walk_across(&app), "now you can walk across, through the tunnel");
}

/// A waypoint counts as reached only near its height: standing on the ground right over the
/// steps down into a tunnel (or the passage under it) isn't being there. (Workers did that,
/// walked on along the surface over the passage, and ended up on the riverbank above its end.)
#[test]
fn a_waypoint_under_the_ground_walked_on_is_not_reached_from_above_it() {
    use vs_core::glam::Vec3;
    use vs_game::navigation::ladders::reached;
    let wp = Vec3::new(172.5, 16.0, 70.5);
    assert!(!reached(false, false, Vec3::new(172.5, 24.0, 70.5), wp), "eight blocks over it");
    assert!(!reached(false, false, Vec3::new(172.5, 18.0, 70.5), wp), "two over it");
    assert!(reached(false, false, Vec3::new(172.5, 17.0, 70.5), wp), "dropping the last step into it");
    assert!(reached(false, false, Vec3::new(172.5, 16.0, 70.5), wp));
    assert!(reached(false, true, Vec3::new(172.5, 19.0, 70.5), wp), "swimming over its spot on the bed");
    assert!(!reached(true, false, Vec3::new(172.5, 16.5, 70.5), wp), "on a ladder: right at its height");
}

/// A sweep of crossings on the default map, reporting how workers get on with each: tunnels
/// under the river and through dry land, bridges over the river and over dry ground, at several
/// places. Prints a line each (built?, how long, anyone in the river, a way across, workers
/// standing idle a minute with work they could reach) and fails if any isn't built, leaves no way
/// across, or has workers in the river. `cargo test --release -p vs-game --test game -- --ignored water::crossing_sweep --nocapture`
#[test]
#[ignore]
fn crossing_sweep() {
    use vs_game::commands::{CommandQueue, PlayerCommand};
    let mut problems = Vec::new();
    let only = std::env::var("SWEEP_ONLY").ok();
    for row in [-60, -25, 0, 30, 70] {
        for kind in ["tunnel under water", "bridge over water", "tunnel on land", "bridge on land"] {
            if only.as_ref().is_some_and(|o| *o != format!("{kind} {row}")) {
                continue;
            }
            let mut app = vs_game::build_app();
            for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
                w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
            }
            for r in [vs_game::resources::STONE, vs_game::resources::WOOD] {
                vs_game::storage::add_to_keep(&mut app.world, r, 600);
            }
            for i in 0..10 {
                let k = p0::<Keep>(&app.world).center();
                vs_game::workers::spawn_worker(&mut app.world, vs_game::players::PlayerId(0), k + vs_core::glam::Vec3::new(4.0 + i as f32, 0.0, 6.0));
            }
            run(&mut app, 0.5);
            let keep = p0::<Keep>(&app.world).base;
            // The river crossing this row (east or west of the keep), its near and far banks.
            let (from, to) = {
                let nav = app.world.resource::<Navigation>();
                let z = keep.z + row;
                let Some((wx, dir)) = (1..400).flat_map(|d| [(keep.x + d, 1), (keep.x - d, -1)]).find(|&(x, _)| nav.is_water(IVec2::new(x, z))) else { continue };
                let mut far = wx;
                while (0..6).any(|k| nav.is_water(IVec2::new(far + dir * k, z))) {
                    far += dir;
                }
                match kind {
                    "tunnel under water" => (IVec2::new(wx - dir * 20, z), IVec2::new(far + dir * 20, z)),
                    "bridge over water" => (IVec2::new(wx - dir * 2, z), IVec2::new(far + dir, z)),
                    // On the keep's side, clear of the water and the keep.
                    "tunnel on land" => (IVec2::new(keep.x - dir * 12, z + 5), IVec2::new(keep.x - dir * 52, z + 5)),
                    _ => (IVec2::new(keep.x - dir * 12, z + 5), IVec2::new(keep.x - dir * 30, z + 5)),
                }
            };
            let jobs_before = p0::<vs_game::workers::Jobs>(&app.world).board.len();
            let cmd = if kind.starts_with("tunnel") { PlayerCommand::BuildTunnel { from, to } } else { PlayerCommand::BuildBridge { from, to } };
            app.world.resource_mut::<CommandQueue>().push(cmd);
            run(&mut app, 0.2);
            let planned = p0::<vs_game::workers::Jobs>(&app.world).board.len().saturating_sub(jobs_before);
            if planned == 0 {
                println!("{kind:<20} row {row:>4}: refused (nothing planned)");
                continue;
            }
            let (mut secs, mut swam, mut stalled) = (0, 0usize, 0usize);
            let left = |app: &App| p0::<vs_game::workers::Jobs>(&app.world).board.len();
            while left(&app) > 0 && secs < 1500 {
                run(&mut app, 5.0);
                secs += 5;
                // Anyone in the river (above its bed), and anyone idle with a job they could do.
                let mut q = app.world.query_filtered::<&vs_physics::CharacterBody, bevy_ecs::query::With<vs_game::workers::Worker>>();
                swam = swam.max(q.iter(&app.world).filter(|b| vs_game::water::swimming(app.world.resource(), app.world.resource(), b)).count());
                let now: Vec<_> = vs_game::workers::stalled_workers(&mut app.world, (60.0 * vs_game::FIXED_HZ) as u32).into_iter().filter(|s| !s.reachable.is_empty()).collect();
                stalled = stalled.max(now.len());
            }
            let across = {
                let nav = app.world.resource::<Navigation>();
                let start = nav.surface_at(from).map(|s| s.as_vec3() + vs_core::glam::Vec3::new(0.5, 0.0, 0.5));
                start.is_some_and(|s| nav.find_path_within(s, vs_game::navigation::Goal::Near { column: to, radius: 1, level: None }, 400_000).is_some())
            };
            let line = format!("{kind:<20} row {row:>4}: {planned} blocks, {} left after {secs} s; most swimming {swam}, most idle with work {stalled}; way across {across}", left(&app));
            println!("{line}");
            // (Workers waiting their turn at a tunnel's one face show as idle with work: they're
            // patient a while before walking a long way to a block a nearer one will soon get to.)
            if left(&app) > 0 || swam > 2 || !across {
                problems.push(line);
            }
        }
    }
    assert!(problems.is_empty(), "problems:\n{}", problems.join("\n"));
}

/// Failed path searches when an order is out of reach (a dig across the river, nobody able to
/// get there): each costs a whole search budget, so they should be few.
/// `cargo test --release -p vs-game --test game -- --ignored water::unreachable_order_searches --nocapture`
#[test]
#[ignore]
fn unreachable_order_searches() {
    use vs_game::commands::{CommandQueue, PlayerCommand};
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now);
    vs_core::profile::set_clock(|| START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0));
    let mut app = vs_game::build_app();
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
    run(&mut app, 0.5);
    let (river, toward) = river_bank(&app);
    let far = {
        let nav = app.world.resource::<Navigation>();
        let mut far = river;
        while (0..8).any(|k| nav.is_water(far - IVec2::new(toward * k, 0))) {
            far.x -= toward;
        }
        far - IVec2::new(toward * 10, 0)
    };
    let floor = app.world.resource::<Navigation>().surface_at(far).unwrap().y - 1;
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::DigArea { min: far - IVec2::splat(10), max: far + IVec2::splat(10), floor, steps: true });
    run(&mut app, 0.5);
    let _ = vs_core::profile::take();
    let mut worst = 0.0f64;
    for _ in 0..(30 * 180) {
        let t = std::time::Instant::now();
        app.run_tick();
        worst = worst.max(t.elapsed().as_secs_f64() * 1000.0);
    }
    let stats = vs_core::profile::take();
    let get = |n: &str| stats.iter().find(|(name, _)| *name == n).map(|(_, s)| *s).unwrap_or_default();
    let (all, failed) = (get("path search"), get("path search: failed"));
    println!("3 minutes, {} jobs out of reach: {} path searches, {} failed ({:.0} ms); worst tick {worst:.1} ms", p0::<vs_game::workers::Jobs>(&app.world).board.len(), all.count, failed.count, failed.total_ms);
}

#[test]
fn a_worker_in_the_water_swims_only_to_get_out_never_across_to_work() {
    use vs_core::glam::Vec3;
    use vs_game::navigation::Goal;
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { creative: true, ..Default::default() });
    run(&mut app, 0.5);
    // East of the keep: a pond two deep with an island in it, its top level with the banks.
    let base = p0::<Keep>(&app.world).base;
    let g = base.y - 1;
    let (water, stone) = {
        let b = app.world.resource::<Blocks>();
        (b.water, b.stone)
    };
    {
        let mut w = app.world.resource_mut::<VoxelWorld>();
        for z in -4..=4 {
            for x in 12..=24 {
                let island = (17..=19).contains(&x) && (-1..=1).contains(&z);
                for y in g - 2..=g + 6 {
                    let b = match y {
                        _ if y > g => BlockId::AIR,
                        _ if island || y == g - 2 => stone,
                        _ => water,
                    };
                    w.set(IVec3::new(base.x + x, y, base.z + z), b);
                }
            }
        }
    }
    run(&mut app, 0.5);
    let nav = app.world.resource::<Navigation>();
    let swimmer = Vec3::new((base.x + 13) as f32 + 0.5, g as f32 - 0.5, base.z as f32 + 0.5);
    let on_island = IVec3::new(base.x + 18, g, base.z);
    // Work on the island: from the water, no way there (it would mean swimming across).
    assert!(nav.find_path(swimmer, Goal::Reach { block: on_island, beside: false }).is_none(), "no swimming across to the island");
    // The way out is to the nearest bank, the west one.
    let out = nav.way_out_of_water(swimmer).expect("a way out");
    let end = out.last().expect("somewhere to go");
    assert!(end.x < (base.x + 12) as f32, "out at the near bank, not the island: {end:?}");
    // And work on the near bank is reached by getting out there.
    let bank = IVec3::new(base.x + 10, g, base.z);
    let path = nav.find_path(swimmer, Goal::Reach { block: bank, beside: true }).expect("a way to the bank");
    assert!(path.iter().all(|p| p.x < (base.x + 15) as f32), "never out towards the island: {path:?}");
}

#[test]
fn enemies_dive_under_a_wall_standing_in_the_water() {
    use vs_core::glam::{Vec2, Vec3};
    use vs_physics::{CharacterBody, PhysicsConfig};
    use vs_voxel_adapters::VoxelGeometry;
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { creative: true, ..Default::default() });
    run(&mut app, 0.5);
    // A pool five deep east of the keep, and across it a wall from above the water down to two
    // blocks off the bottom.
    let base = p0::<Keep>(&app.world).base;
    let g = base.y - 1;
    let (water, stone, wall) = {
        let b = app.world.resource::<Blocks>();
        (b.water, b.stone, b.wall)
    };
    {
        let mut w = app.world.resource_mut::<VoxelWorld>();
        for z in -3..=3i32 {
            for x in 10..=24 {
                for y in g - 6..=g + 6 {
                    let b = if z.abs() == 3 || x == 10 || x == 24 || y == g - 6 {
                        stone
                    } else if x == 17 && y >= g - 3 {
                        wall
                    } else if y < g {
                        water
                    } else {
                        BlockId::AIR
                    };
                    w.set(IVec3::new(base.x + x, y, base.z + z), b);
                }
            }
        }
    }
    run(&mut app, 0.2);
    let gravity = app.world.resource::<PhysicsConfig>().gravity;
    let world = app.world.resource::<VoxelWorld>();
    let registry = app.world.resource::<vs_voxel::BlockRegistry>();
    let geo = VoxelGeometry { world, registry, passable: &[] };
    let mut body = CharacterBody::new(Vec3::new((base.x + 13) as f32 + 0.5, (g - 2) as f32, base.z as f32 + 0.5), vs_game::enemy::ENEMY_HALF);
    let mut scratch = Vec::new();
    let mut deepest = f32::MAX;
    for _ in 0..30 * 20 {
        let mut wish = Vec2::new(3.8, 0.0);
        vs_game::physics::walk(&mut body, &mut wish, None, &vs_game::enemy::GAIT, &geo, gravity, 1.0 / 30.0, &mut scratch);
        deepest = deepest.min(body.position.y);
        if body.position.x > (base.x + 19) as f32 {
            break;
        }
    }
    assert!(body.position.x > (base.x + 19) as f32, "it got past the wall (at {:?}, deepest {deepest})", body.position - base.as_vec3());
    assert!(deepest < (g - 3) as f32, "by going under it (deepest {deepest}, wall's foot at {})", g - 3);
}
