//! The world as tiles (`vs_sim::tiles`): one record per column, derived from the voxels and kept
//! up to date with edits.

#[allow(unused_imports)]
use crate::support::*;
use vs_core::App;
use vs_core::glam::{IVec2, IVec3};
use vs_game::build_app;
use vs_game::materials::Material;
use vs_game::tiles::{Feature, Ground, Tile};
use vs_game::world::Blocks;

/// A flat spot beside player 0's keep: its column and standing height.
fn beside_keep(app: &mut App, dx: i32, dz: i32) -> (IVec2, i32) {
    let c = app.world.resource::<vs_game::players::PerPlayer<vs_game::keep::Keep>>()[vs_game::players::PlayerId(0)].center();
    let at = IVec2::new(c.x as i32 + dx, c.z as i32 + dz);
    let h = app.world.resource::<vs_game::navigation::Navigation>().surface_at(at).expect("ground").y;
    (at, h)
}

fn tile(app: &mut App, at: IVec2) -> Tile {
    vs_game::tiles::tile_at(&mut app.world, at.to_array()).expect("on the map")
}

fn set(app: &mut App, at: IVec2, y: i32, b: vs_voxel::BlockId) {
    app.world.resource_mut::<vs_voxel::VoxelWorld>().set(IVec3::new(at.x, y, at.y), b);
}

/// Everywhere but under trees (whose trunks the walking graph stands on, and the tiles don't),
/// a tile's height is the top of the walking graph's column: the protocol and the units agree.
#[test]
fn tiles_stand_where_the_walking_graph_does_except_under_trees() {
    let mut app = build_app();
    let map = vs_game::tiles::map(&mut app.world);
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    let (mut checked, mut differ) = (0, Vec::new());
    for r in &map.regions {
        for (i, t) in r.tiles().enumerate() {
            let t = t.expect("the whole map, unfogged");
            let at = IVec2::new(r.at[0] + i as i32 % r.size[0] as i32, r.at[1] + i as i32 / r.size[0] as i32);
            if t.tree {
                continue;
            }
            checked += 1;
            if nav.graph.top_height(at) != Some(t.height as i32) {
                differ.push((at, t.height, nav.graph.top_height(at)));
            }
        }
    }
    assert!(checked > 1_000_000, "{checked} tiles checked");
    assert!(differ.is_empty(), "{} of {checked} tiles differ, e.g. {:?}", differ.len(), &differ[..differ.len().min(5)]);
}

/// Digging a block out lowers its tile; building a wall raises its tile to the wall's top. The
/// next read lists just the tiles that changed.
#[test]
fn edits_change_their_tiles_and_are_listed_once() {
    let mut app = build_app();
    let (pit, h) = beside_keep(&mut app, 10, 0);
    let (wall, hw) = beside_keep(&mut app, 10, 3);
    assert_eq!(tile(&mut app, pit).height as i32, h);
    assert!(vs_game::tiles::take_changes(&mut app.world).tiles.is_empty(), "nothing changed yet");
    let b = *app.world.resource::<Blocks>();
    set(&mut app, pit, h - 1, vs_voxel::BlockId::AIR);
    for y in hw..hw + 3 {
        set(&mut app, wall, y, b.wall);
    }
    let changes = vs_game::tiles::take_changes(&mut app.world).tiles;
    let at: Vec<[i32; 2]> = changes.iter().map(|c| c.at).collect();
    assert_eq!(at.len(), 2, "{changes:?}");
    assert!(at.contains(&pit.to_array()) && at.contains(&wall.to_array()), "{changes:?}");
    assert_eq!(tile(&mut app, pit).height as i32, h - 1, "dug down a block");
    let w = tile(&mut app, wall);
    assert_eq!((w.height as i32, w.ground), (hw + 3, Ground::Built(Material::StoneWall)), "on top of the wall");
    assert!(vs_game::tiles::take_changes(&mut app.world).tiles.is_empty(), "listed once");
}

/// One place to stand beneath the top: the floor under a deck (with water on it, like a
/// bridge), a doorway under a wall; and the tiles of a ladder's foot, a tree and crops.
#[test]
fn decks_and_doorways_have_a_passage_beneath() {
    let mut app = build_app();
    let b = *app.world.resource::<Blocks>();
    // A plank deck three blocks up, over a block of water.
    let (deck, h) = beside_keep(&mut app, 10, -4);
    set(&mut app, deck, h + 3, b.planks);
    set(&mut app, deck, h, b.water);
    let t = tile(&mut app, deck);
    assert_eq!((t.height as i32, t.ground), (h + 4, Ground::Built(Material::Planks)));
    let under = t.under.expect("the floor under the deck");
    assert_eq!((under.height as i32, under.headroom, under.water), (h, 3, 1), "{under:?}");
    // A doorway: a door two high, wall above.
    let (door, h) = beside_keep(&mut app, 12, -4);
    for (y, blk) in [(h, b.door), (h + 1, b.door), (h + 2, b.wall)] {
        set(&mut app, door, y, blk);
    }
    let t = tile(&mut app, door);
    assert_eq!(t.height as i32, h + 3, "the wall top");
    let under = t.under.expect("the doorway");
    assert_eq!((under.height as i32, under.headroom, under.feature), (h, 2, Feature::Door), "{under:?}");
    // A ladder fixed to the block east of it, a tree trunk, a crop bed.
    let (ladder, h) = beside_keep(&mut app, 14, -4);
    set(&mut app, ladder, h, b.ladders[0]);
    assert_eq!(tile(&mut app, ladder).feature, Feature::Ladder(vs_game::actions::Dir::E));
    let (tree, h) = beside_keep(&mut app, 16, -4);
    set(&mut app, tree, h, b.log);
    set(&mut app, tree, h + 1, b.log);
    let t = tile(&mut app, tree);
    assert!(t.tree && t.height as i32 == h && t.under.is_none(), "a tree on the ground: {t:?}");
    let (crops, h) = beside_keep(&mut app, 18, -4);
    set(&mut app, crops, h, b.crop_bed);
    assert_eq!(tile(&mut app, crops).feature, Feature::Crops);
}

/// The map in regions holds every tile once, as they are; and what it costs as JSON.
#[test]
fn the_map_s_regions_hold_every_tile() {
    let mut app = build_app();
    let map = vs_game::tiles::map(&mut app.world);
    let tiles: usize = map.regions.iter().map(|r| r.tiles().count()).sum();
    assert_eq!(tiles, (map.width * map.depth) as usize);
    for r in &map.regions {
        assert_eq!(r.tiles().count() as u32, r.size[0] * r.size[1]);
    }
    let r = &map.regions[map.regions.len() / 2 + map.width as usize / 64];
    for (i, t) in r.tiles().enumerate().step_by(37) {
        let at = [r.at[0] + i as i32 % r.size[0] as i32, r.at[1] + i as i32 / r.size[0] as i32];
        assert_eq!(t, vs_game::tiles::tile_at(&mut app.world, at), "{at:?}");
    }
    let json = serde_json::to_string(&map).unwrap();
    let palette: usize = map.regions.iter().map(|r| r.palette.len()).sum();
    println!("map {}×{}: {} regions, {:.1} tiles per palette, {:.1} runs per region, {:.1} MB as JSON", map.width, map.depth, map.regions.len(), palette as f64 / map.regions.len() as f64, map.regions.iter().map(|r| r.runs.len()).sum::<usize>() as f64 / map.regions.len() as f64, json.len() as f64 / 1e6);
}
