//! Flowing water: channels from rivers flood what they reach, dams stop runoff, and a world
//! nobody touches stays as generated.

use vs_core::App;
use vs_core::glam::{IVec2, IVec3};
use vs_game::keep::Keep;
use vs_game::nav::Navigation;
use vs_game::world::{Blocks, WATER_LEVEL};
use vs_voxel::{BlockId, VoxelWorld};

fn run(app: &mut App, seconds: f32) {
    for _ in 0..(seconds * 60.0) as usize {
        app.update(1.0 / 60.0);
    }
}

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
    let keep = app.world.resource::<Keep>().base;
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
    let keep = app.world.resource::<Keep>().clone();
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
