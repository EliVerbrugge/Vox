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
        g.update_columns(&w, &reg, &cols);
        let fresh = graph(&w, &reg);
        assert_eq!(g.node_count(), fresh.node_count());
        for z in 0..12 {
            for x in 0..12 {
                assert_eq!(g.surfaces(IVec2::new(x, z)), fresh.surfaces(IVec2::new(x, z)), "column ({x}, {z})");
            }
        }
        for n in 0..g.node_count() as u32 {
            assert_eq!(g.node_column(n), fresh.node_column(n));
        }
    }
}
