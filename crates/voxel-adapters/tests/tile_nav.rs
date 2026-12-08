//! The tile navigation graph: a column's top and one place beneath, ladders as ways from their
//! foot onto the ledges beside them.

use vs_core::glam::{IVec2, IVec3, UVec2};
use vs_nav::{FlowField, NavGraph, astar};
use vs_voxel::{BlockDef, BlockId, BlockRegistry, VoxelWorld};
use vs_voxel_adapters::{TileNavGraph, VoxelNavGraph};

const STONE: BlockId = BlockId(1);

/// 12×12 of ground at y 0 (standing at 1) with a 3-high wall along x = 6; stairs up to it.
fn world_with_wall(stairs: bool) -> (VoxelWorld, BlockRegistry) {
    let mut reg = BlockRegistry::new();
    assert_eq!(reg.register(BlockDef::solid("stone", [0.5; 3], 1)), STONE);
    let mut w = VoxelWorld::new();
    for z in 0..12 {
        for x in 0..12 {
            w.set(IVec3::new(x, 0, z), STONE);
        }
        for y in 1..=3 {
            w.set(IVec3::new(6, y, z), STONE);
        }
    }
    if stairs {
        for (x, h) in [(3, 1), (4, 2), (5, 3)] {
            for y in 1..=h {
                w.set(IVec3::new(x, y, 5), STONE);
            }
        }
    }
    (w, reg)
}

fn ladder_block(reg: &mut BlockRegistry) -> BlockId {
    reg.register(BlockDef { solid: false, opaque: false, climbable: true, ..BlockDef::solid("ladder", [0.5; 3], 1) })
}

fn graph(w: &VoxelWorld, reg: &BlockRegistry) -> TileNavGraph {
    TileNavGraph::build(w, reg, IVec2::ZERO, UVec2::new(12, 12), (0, 20))
}

fn path(g: &TileNavGraph, from: (i32, i32, i32), to: (i32, i32, i32)) -> Option<Vec<u32>> {
    let start = g.node_at(IVec2::new(from.0, from.2), from.1)?;
    let goal = g.node_at(IVec2::new(to.0, to.2), to.1)?;
    let view = g.walkers();
    let gp = view.position(goal);
    astar(&view, start, &|n| n == goal, &|n| (view.position(n) - gp).length(), 10_000)
}

fn ys(g: &TileNavGraph, x: i32, z: i32) -> Vec<i32> {
    g.surfaces(IVec2::new(x, z)).iter().map(|s| s.y).collect()
}

#[test]
fn a_wall_s_tile_is_its_top_and_stairs_lead_onto_it() {
    let (w, reg) = world_with_wall(false);
    let g = graph(&w, &reg);
    assert_eq!(ys(&g, 6, 3), vec![4]);
    assert_eq!(g.top_height(IVec2::new(2, 2)), Some(1));
    assert!(path(&g, (2, 1, 2), (6, 4, 8)).is_none(), "can't climb a 3-high wall");
    let (w, reg) = world_with_wall(true);
    let g = graph(&w, &reg);
    assert!(path(&g, (2, 1, 2), (6, 4, 8)).is_some(), "stairs lead onto the wall");
    assert!(path(&g, (2, 1, 2), (9, 1, 2)).is_some(), "over it and down the other side");
}

#[test]
fn diggers_tunnel_when_there_is_no_way_round() {
    let (w, reg) = world_with_wall(false);
    let g = graph(&w, &reg);
    let goal = g.node_at(IVec2::new(9, 5), 1).unwrap();
    let start = g.node_at(IVec2::new(2, 5), 1).unwrap();
    assert!(FlowField::compute(&g.diggers(), &[goal]).distance(start).is_finite(), "diggers get through");
    assert!(!FlowField::compute(&g.walkers(), &[goal]).distance(start).is_finite(), "walkers don't");
}

/// A deck three up over the ground: the tile is the deck, with the ground beneath (a bridge
/// over a river, a doorway under a wall). A third level beneath those is dropped.
#[test]
fn a_column_keeps_its_top_and_one_place_beneath() {
    let (mut w, reg) = world_with_wall(false);
    w.set(IVec3::new(2, 4, 2), STONE);
    let g = graph(&w, &reg);
    assert_eq!(ys(&g, 2, 2), vec![1, 5], "the floor beneath, the deck on top");
    assert_eq!(g.top_height(IVec2::new(2, 2)), Some(5));
    // A second deck above: three places, the lowest dropped.
    w.set(IVec3::new(2, 8, 2), STONE);
    let g = graph(&w, &reg);
    assert_eq!(ys(&g, 2, 2), vec![5, 9]);
    // Ids are fixed: two slots a column.
    assert_eq!(g.node_count(), 12 * 12 * 2);
    assert_eq!(g.node_index(IVec2::new(2, 2), 1), Some(((2 * 12 + 2) * 2 + 1) as u32));
}

/// A ladder up the 3-high wall: from its foot straight onto the wall top, and back down; too
/// short, and it leads nowhere.
#[test]
fn a_ladder_leads_from_its_foot_onto_the_wall_and_back() {
    let (mut w, mut reg) = world_with_wall(false);
    let ladder = ladder_block(&mut reg);
    let (foot, top) = ((5, 1, 4), (6, 4, 4));
    for y in 1..=3 {
        w.set(IVec3::new(5, y, 4), ladder);
    }
    let g = graph(&w, &reg);
    assert_eq!(ys(&g, 5, 4), vec![1], "rungs aren't places");
    let up = path(&g, foot, top).expect("up the ladder");
    assert_eq!(up.len(), 2, "the foot, then the top: {up:?}");
    let view = g.walkers();
    let mut out = Vec::new();
    view.neighbors(up[0], &mut out);
    let cost = out.iter().find(|(n, _)| *n == up[1]).unwrap().1;
    assert_eq!(cost, 1.5 * 2.0 + 1.25, "two blocks climbed and a step up off the top rung");
    assert!(path(&g, top, foot).is_some(), "and down again");
    assert!(path(&g, (1, 1, 1), (6, 4, 10)).is_some(), "from further off, and along the wall");
    w.set(IVec3::new(5, 3, 4), BlockId::AIR);
    w.set(IVec3::new(5, 2, 4), BlockId::AIR);
    assert!(path(&graph(&w, &reg), foot, top).is_none(), "one rung: no way up");
}

/// A tall ladder up a 14-high tower reaches the top in one edge, and a ledge halfway up.
#[test]
fn a_tall_ladder_reaches_the_top_and_a_ledge_halfway() {
    let (mut w, mut reg) = world_with_wall(false);
    let ladder = ladder_block(&mut reg);
    for y in 4..=14 {
        w.set(IVec3::new(6, y, 4), STONE);
    }
    for y in 1..=7 {
        w.set(IVec3::new(5, y, 5), STONE);
    }
    for y in 1..=14 {
        w.set(IVec3::new(5, y, 4), ladder);
    }
    let g = graph(&w, &reg);
    assert_eq!(path(&g, (5, 1, 4), (6, 15, 4)).map(|p| p.len()), Some(2), "foot to top");
    assert!(path(&g, (5, 1, 4), (5, 8, 5)).is_some(), "the ledge, from the ladder");
    assert!(path(&g, (5, 8, 5), (5, 1, 4)).is_some(), "the ladder, from the ledge");
    assert!(path(&g, (6, 15, 4), (2, 1, 2)).is_some(), "and all the way down");
}

/// Edits rewrite their columns in place (no ids move) and leave the graph a rebuild would make.
#[test]
fn edits_match_a_rebuild_and_move_no_ids() {
    let (mut w, mut reg) = world_with_wall(true);
    let ladder = ladder_block(&mut reg);
    let mut g = graph(&w, &reg);
    let batches: [&[(IVec3, BlockId)]; 4] = [
        &[(IVec3::new(6, 3, 2), BlockId::AIR)],
        &[(IVec3::new(0, 5, 0), STONE), (IVec3::new(11, 6, 11), STONE), (IVec3::new(4, 7, 4), STONE)],
        &[(IVec3::new(5, 1, 8), ladder), (IVec3::new(5, 2, 8), ladder), (IVec3::new(5, 3, 8), ladder)],
        &[(IVec3::new(4, 7, 4), BlockId::AIR), (IVec3::new(5, 3, 8), BlockId::AIR), (IVec3::new(6, 1, 9), BlockId::AIR)],
    ];
    for batch in batches {
        let cols: Vec<IVec2> = batch.iter().map(|(p, _)| IVec2::new(p.x, p.z)).collect();
        for &(p, b) in batch {
            w.set(p, b);
        }
        let splices = g.update_columns(&w, &reg, &cols);
        assert!(splices.iter().all(|s| s.old_len == s.new_len && s.old_len == 2), "{splices:?}");
        let fresh = graph(&w, &reg);
        for n in 0..g.node_count() as u32 {
            assert_eq!(g.surface(n), fresh.surface(n), "node {n}");
            assert_eq!(g.ladder_top(n), fresh.ladder_top(n), "node {n}'s ladder");
        }
    }
}

/// Where a column has at most two places to stand and no ladder, the tile graph has the
/// layered graph's places and the same ways between them.
#[test]
fn without_ladders_or_stacks_it_is_the_layered_graph() {
    let (mut w, reg) = world_with_wall(true);
    w.set(IVec3::new(2, 4, 2), STONE);
    w.set(IVec3::new(9, 2, 9), STONE);
    let (tiles, layers) = (graph(&w, &reg), VoxelNavGraph::build(&w, &reg, IVec2::ZERO, UVec2::new(12, 12), (0, 20)));
    let (tv, lv) = (tiles.diggers(), layers.diggers());
    for z in 0..12 {
        for x in 0..12 {
            let c = IVec2::new(x, z);
            assert_eq!(tiles.surfaces(c), layers.surfaces(c), "column {c}");
            for (k, s) in tiles.surfaces(c).iter().enumerate() {
                let (t, l) = (tiles.node_index(c, k).unwrap(), layers.node_index(c, k).unwrap());
                let (mut a, mut b) = (Vec::new(), Vec::new());
                tv.neighbors(t, &mut a);
                lv.neighbors(l, &mut b);
                let mut a: Vec<_> = a.into_iter().map(|(n, cost)| (tiles.node_cell(n), cost)).collect();
                let mut b: Vec<_> = b.into_iter().map(|(n, cost)| (layers.node_cell(n), cost)).collect();
                a.sort_by_key(|(p, _)| (p.x, p.y, p.z));
                b.sort_by_key(|(p, _)| (p.x, p.y, p.z));
                assert_eq!(a, b, "edges from {c} at {}", s.y);
            }
        }
    }
}

/// Every node's incoming edges, as `predecessors` gives them, are exactly the edges into it
/// that its neighbours give: over rough ground with walls, decks, ladders, water and drops,
/// for each kind of unit.
#[test]
fn predecessors_are_the_edges_neighbours_give() {
    let mut reg = BlockRegistry::new();
    assert_eq!(reg.register(BlockDef::solid("stone", [0.5; 3], 1)), STONE);
    let ladder = ladder_block(&mut reg);
    let water = reg.register(BlockDef { solid: false, opaque: false, liquid: true, ..BlockDef::solid("water", [0.2, 0.3, 0.8], 1) });
    let mut w = VoxelWorld::new();
    // (Fixed rolling ground, steps of one to three, and a cliff ten high along x = 9.)
    let h = |x: i32, z: i32| (x + z) / 3 + (x * z) % 3 + if x >= 9 { 10 } else { 0 };
    for z in 0..12 {
        for x in 0..12 {
            for y in 0..=h(x, z) {
                w.set(IVec3::new(x, y, z), STONE);
            }
        }
    }
    // A deck over a gap, a ladder up a cliff, a pond.
    for x in 3..7 {
        w.set(IVec3::new(x, 12, 6), STONE);
    }
    for y in 1..9 {
        w.set(IVec3::new(9, y, 2), ladder);
    }
    for (x, z) in [(1, 9), (2, 9), (1, 10), (2, 10)] {
        let top = h(x, z);
        w.set(IVec3::new(x, top, z), water);
        w.set(IVec3::new(x, top - 1, z), water);
    }
    let g = graph(&w, &reg);
    for view in [g.diggers(), g.walkers(), g.dry_walkers()] {
        let mut expected: Vec<Vec<(u32, f32)>> = vec![Vec::new(); view.node_count()];
        let mut out = Vec::new();
        for n in 0..view.node_count() as u32 {
            out.clear();
            view.neighbors(n, &mut out);
            for &(to, c) in &out {
                expected[to as usize].push((n, c));
            }
        }
        let mut edges = 0;
        for n in 0..view.node_count() as u32 {
            let mut got = Vec::new();
            view.predecessors(n, &mut got);
            let mut want = expected[n as usize].clone();
            got.sort_by(|a, b| a.partial_cmp(b).unwrap());
            want.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(got, want, "into node {n}");
            edges += got.len();
        }
        assert!(edges > 300, "a graph with plenty of edges ({edges})");
    }
}
