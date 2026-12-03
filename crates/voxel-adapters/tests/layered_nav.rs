use vs_core::glam::{IVec2, IVec3, UVec2};
use vs_nav::{FlowField, NavGraph, astar};
use vs_voxel::{BlockDef, BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelNavGraph;

fn world_with_wall(stairs: bool) -> (VoxelWorld, BlockRegistry) {
    let mut reg = BlockRegistry::new();
    let stone = reg.register(BlockDef::solid("stone", [0.5; 3], 1));
    let mut w = VoxelWorld::new();
    for z in 0..12 {
        for x in 0..12 {
            w.set(IVec3::new(x, 0, z), stone);
        }
        // A 3-high wall along x = 6.
        for y in 1..=3 {
            w.set(IVec3::new(6, y, z), stone);
        }
    }
    if stairs {
        for (x, h) in [(3, 1), (4, 2), (5, 3)] {
            for y in 1..=h {
                w.set(IVec3::new(x, y, 5), stone);
            }
        }
    }
    (w, reg)
}

fn graph(w: &VoxelWorld, reg: &BlockRegistry) -> VoxelNavGraph {
    VoxelNavGraph::build(w, reg, IVec2::ZERO, UVec2::new(12, 12), (0, 20))
}

fn path(g: &VoxelNavGraph, from: (i32, i32, i32), to: (i32, i32, i32)) -> Option<Vec<u32>> {
    let start = g.node_at(IVec2::new(from.0, from.2), from.1)?;
    let goal = g.node_at(IVec2::new(to.0, to.2), to.1)?;
    let view = g.walkers();
    let gp = view.position(goal);
    astar(&view, start, &|n| n == goal, &|n| (view.position(n) - gp).length(), 10_000)
}

#[test]
fn wall_tops_are_surfaces() {
    let (w, reg) = world_with_wall(false);
    let g = graph(&w, &reg);
    let ys: Vec<i32> = g.surfaces(IVec2::new(6, 3)).iter().map(|s| s.y).collect();
    assert_eq!(ys, vec![4], "the wall column's only surface is its top");
    assert_eq!(g.top_height(IVec2::new(2, 2)), Some(1));
}

#[test]
fn stairs_make_the_wall_walkable() {
    let (w, reg) = world_with_wall(false);
    let g = graph(&w, &reg);
    assert!(path(&g, (2, 1, 2), (6, 4, 8)).is_none(), "can't climb a 3-high wall");
    assert!(path(&g, (2, 1, 2), (9, 1, 2)).is_none(), "and can't get past it");

    let (w, reg) = world_with_wall(true);
    let g = graph(&w, &reg);
    let up = path(&g, (2, 1, 2), (6, 4, 8)).expect("stairs lead onto the wall");
    assert!(up.len() > 4);
    assert!(path(&g, (2, 1, 2), (9, 1, 2)).is_some(), "over the wall and down the other side");
}

#[test]
fn diggers_tunnel_when_there_is_no_way_round() {
    let (w, reg) = world_with_wall(false);
    let g = graph(&w, &reg);
    let goal = g.node_at(IVec2::new(9, 5), 1).unwrap();
    let f = FlowField::compute(&g.diggers(), &[goal]);
    let start = g.node_at(IVec2::new(2, 5), 1).unwrap();
    assert!(f.distance(start).is_finite(), "diggers can reach the far side");
    let walk = FlowField::compute(&g.walkers(), &[goal]);
    assert!(!walk.distance(start).is_finite(), "walkers cannot");
}

#[test]
fn edits_update_columns() {
    let (mut w, reg) = world_with_wall(false);
    let mut g = graph(&w, &reg);
    w.set(IVec3::new(6, 3, 5), vs_voxel::BlockId::AIR);
    w.set(IVec3::new(6, 2, 5), vs_voxel::BlockId::AIR);
    g.update_columns(&w, &reg, &[IVec2::new(6, 5)]);
    assert!(path(&g, (2, 1, 5), (9, 1, 5)).is_some(), "a 1-high stub is left: step up, step down");
    let ys: Vec<i32> = g.surfaces(IVec2::new(6, 5)).iter().map(|s| s.y).collect();
    assert_eq!(ys, vec![2]);
}

/// Edits that add and remove levels in several columns (first, last, neighbours) leave the same
/// graph as building from scratch.
#[test]
fn update_columns_matches_rebuild() {
    let (mut w, reg) = world_with_wall(true);
    let stone = w.get(IVec3::new(0, 0, 0));
    let mut g = graph(&w, &reg);
    let row: Vec<(IVec3, bool)> = (0..12).map(|x| (IVec3::new(x, 8, 7), true)).chain((0..12).step_by(3).map(|x| (IVec3::new(x, 8, 7), false))).collect();
    let edits: [&[(IVec3, bool)]; 5] = [
        // Same surface count: just lower a wall column.
        &[(IVec3::new(6, 3, 2), false)],
        // Slabs in the air add a level; first and last column of the map.
        &[(IVec3::new(0, 5, 0), true), (IVec3::new(11, 6, 11), true), (IVec3::new(4, 7, 4), true), (IVec3::new(5, 7, 4), true)],
        // Remove one again, add another, dig through the wall.
        &[(IVec3::new(4, 7, 4), false), (IVec3::new(9, 4, 0), true), (IVec3::new(6, 1, 8), false)],
        &[(IVec3::new(0, 5, 0), false), (IVec3::new(11, 6, 11), false)],
        // Many columns at once (the bulk path), some set and cleared again in the same batch.
        &row,
    ];
    for batch in edits {
        let mut cols = Vec::new();
        for &(p, solid) in batch {
            w.set(p, if solid { stone } else { vs_voxel::BlockId::AIR });
            cols.push(IVec2::new(p.x, p.z));
        }
        // Every node outside the edited columns, before.
        let before: Vec<(u32, IVec2, i32)> = (0..g.node_count() as u32).filter(|&n| g.is_node(n) && !cols.contains(&g.node_column(n))).map(|n| (n, g.node_column(n), g.surface(n).y)).collect();
        let splices = g.update_columns(&w, &reg, &cols);
        let fresh = graph(&w, &reg);
        for z in 0..12 {
            for x in 0..12 {
                assert_eq!(g.surfaces(IVec2::new(x, z)), fresh.surfaces(IVec2::new(x, z)), "column ({x}, {z})");
            }
        }
        // Every node knows its column; ids name surfaces of that column.
        for n in (0..g.node_count() as u32).filter(|&n| g.is_node(n)) {
            let c = g.node_column(n);
            assert!(g.surfaces(c).contains(&g.surface(n)), "node {n} is one of column {c}'s surfaces");
        }
        // Columns that kept to their slots moved nobody else's ids.
        if splices.iter().all(|s| s.old_len == s.new_len) {
            for (n, c, y) in before {
                assert_eq!((g.node_column(n), g.surface(n).y), (c, y), "node {n} stayed put");
            }
        }
    }
}

/// Building from chunk bit masks gives exactly the graph scanning block by block does: random
/// rock, water and doors, over an area that doesn't line up with chunks, several graphs at once.
#[test]
fn one_pass_build_matches_scanning_each_column() {
    let mut reg = BlockRegistry::new();
    let stone = reg.register(BlockDef::solid("stone", [0.5; 3], 1));
    let water = reg.register(BlockDef::liquid("water", [0.2; 3]));
    let door = reg.register(BlockDef::solid("door", [0.4; 3], 1));
    let leaves = reg.register(BlockDef { solid: false, ..BlockDef::solid("leaves", [0.3; 3], 1) });
    let ladder = reg.register(BlockDef { solid: false, opaque: false, climbable: true, ..BlockDef::solid("ladder", [0.5; 3], 1) });
    let mut w = VoxelWorld::new();
    let mut seed = 0x1234_5678u32;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for z in -40..45 {
        for x in -37..50 {
            let ground = 20 + (rnd() % 12) as i32;
            for y in 0..ground {
                w.set(IVec3::new(x, y, z), stone);
            }
            for _ in 0..4 {
                let y = (rnd() % 70) as i32;
                let b = [stone, water, door, leaves, ladder, vs_voxel::BlockId::AIR][(rnd() % 6) as usize];
                w.set(IVec3::new(x, y, z), b);
            }
        }
    }
    let (origin, size, y_range) = (IVec2::new(-35, -38), UVec2::new(80, 77), (3, 61));
    let fast = VoxelNavGraph::build_several(&w, &reg, origin, size, y_range, &[&[door], &[]]);
    for (g, passable) in fast.iter().zip([&[door][..], &[]]) {
        // The reference: an empty graph whose every column is then re-scanned block by block.
        let mut slow = VoxelNavGraph::build_with(&VoxelWorld::new(), &reg, origin, size, y_range, passable);
        let all: Vec<IVec2> = (0..size.y as i32).flat_map(|z| (0..size.x as i32).map(move |x| origin + IVec2::new(x, z))).collect();
        slow.update_columns(&w, &reg, &all);
        // (Slot counts differ: the re-scanned one grew its columns. The surfaces are the same.)
        for &c in &all {
            assert_eq!(g.surfaces(c), slow.surfaces(c), "column {c}");
        }
        for n in (0..g.walkers().node_count() as u32).filter(|&n| g.is_node(n)) {
            assert!(g.surfaces(g.node_column(n)).contains(&g.surface(n)));
        }
    }
}

/// A ladder against the 3-high wall: walkers climb from its foot onto the wall top and back
/// down; without it there's no way up (the wall is too high to step onto).
#[test]
fn ladders_lead_up_onto_a_wall_and_down_again() {
    let (mut w, mut reg) = world_with_wall(false);
    let ladder = reg.register(BlockDef { solid: false, opaque: false, climbable: true, ..BlockDef::solid("ladder", [0.5; 3], 1) });
    let foot = (5, 1, 4);
    let top = (6, 4, 4);
    assert!(path(&graph(&w, &reg), foot, top).is_none(), "no way up without a ladder");
    for y in 1..=3 {
        w.set(IVec3::new(5, y, 4), ladder);
    }
    let g = graph(&w, &reg);
    let up = path(&g, foot, top).expect("up the ladder");
    assert_eq!(up.len(), 4, "foot, two rungs, the top: {up:?}");
    assert_eq!(g.top_height(IVec2::new(5, 4)), Some(1), "rungs aren't ground");
    assert!(path(&g, top, foot).is_some(), "and down again");
    // From further out on the ground too, and on along the wall top.
    assert!(path(&g, (1, 1, 1), (6, 4, 10)).is_some());
    // A ladder too short for the wall leads nowhere.
    w.set(IVec3::new(5, 3, 4), vs_voxel::BlockId::AIR);
    assert!(path(&graph(&w, &reg), foot, top).is_none(), "two rungs short of the top: no way up");
}

/// A ladder as high as you like (here up a 14-high tower), rung by rung; units can step off
/// onto a ledge halfway, and a rung can be stood on (a builder adding the next one).
#[test]
fn a_tall_ladder_goes_up_rung_by_rung_with_a_ledge_halfway() {
    let (mut w, mut reg) = world_with_wall(false);
    let stone = vs_voxel::BlockId(1);
    let ladder = reg.register(BlockDef { solid: false, opaque: false, climbable: true, ..BlockDef::solid("ladder", [0.5; 3], 1) });
    for y in 4..=14 {
        w.set(IVec3::new(6, y, 4), stone);
    }
    // A pillar beside the ladder, 7 high (a ledge to step off onto).
    for y in 1..=7 {
        w.set(IVec3::new(5, y, 5), stone);
    }
    for y in 1..=14 {
        w.set(IVec3::new(5, y, 4), ladder);
    }
    let g = graph(&w, &reg);
    let up = path(&g, (5, 1, 4), (6, 15, 4)).expect("up the tower");
    assert_eq!(up.len(), 15, "foot, 13 rungs, the top: {up:?}");
    assert!(g.node_at(IVec2::new(5, 4), 9).is_some_and(|n| g.surface(n).rung), "rung 9 is a place to be");
    // Off onto the pillar's top (8) from the rung beside it, and back.
    assert!(path(&g, (5, 1, 4), (5, 8, 5)).is_some(), "the ledge, from the ladder");
    assert!(path(&g, (5, 8, 5), (5, 1, 4)).is_some(), "the ladder, from the ledge");
    assert!(path(&g, (6, 15, 4), (2, 1, 2)).is_some(), "and all the way down again");
}
