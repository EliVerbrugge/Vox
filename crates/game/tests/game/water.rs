//! Flowing water: channels from rivers flood what they reach, dams stop runoff, and a world
//! nobody touches stays as generated.

use crate::support::*;
use vs_core::App;
use vs_core::glam::{IVec2, IVec3};
use vs_game::keep::Keep;
use vs_game::nav::Navigation;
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
    assert!((deck + 1..=deck + 1 + vs_game::workers::BRIDGE_ARCH).contains(&top), "the middle is at most one arch above the banks' deck ({top} vs {deck})");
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
        nav.find_path_within(from, vs_game::nav::Goal::Near { column: far, radius: 1, level: None }, 400_000).is_some()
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
    assert_eq!(app.world.resource::<vs_game::water::WaterSim>().active.len(), water_before, "no water got in");
    assert!(walk_across(&app), "now you can walk across, through the tunnel");
}

/// A waypoint counts as reached only near its height: standing on the ground right over the
/// steps down into a tunnel (or the passage under it) isn't being there. (Workers did that,
/// walked on along the surface over the passage, and ended up on the riverbank above its end.)
#[test]
fn a_waypoint_under_the_ground_walked_on_is_not_reached_from_above_it() {
    use vs_core::glam::Vec3;
    use vs_game::ladders::reached;
    let wp = Vec3::new(172.5, 16.0, 70.5);
    assert!(!reached(false, false, Vec3::new(172.5, 24.0, 70.5), wp), "eight blocks over it");
    assert!(!reached(false, false, Vec3::new(172.5, 18.0, 70.5), wp), "two over it");
    assert!(reached(false, false, Vec3::new(172.5, 17.0, 70.5), wp), "dropping the last step into it");
    assert!(reached(false, false, Vec3::new(172.5, 16.0, 70.5), wp));
    assert!(reached(false, true, Vec3::new(172.5, 19.0, 70.5), wp), "swimming over its spot on the bed");
    assert!(!reached(true, false, Vec3::new(172.5, 16.5, 70.5), wp), "on a ladder: right at its height");
}
