//! The world as tiles: one record per column of the map (`docs/protocol-plan.md` §4), what the
//! protocol sends a client that doesn't want voxels (a 2D client, a bot) and what tile
//! navigation will run on (step 5).
//!
//! A [`Tile`] says where a unit stands in the column (its height), what it stands on, how deep
//! the water is, whether a tree grows there and what's in the way (a door, a ladder, crops),
//! plus at most one [`Passage`] beneath: the floor of a tunnel under a river, the water under a
//! bridge, a doorway under a wall top, a hollow under an overhang.
//!
//! The [`TileMap`] is derived from the voxels and costs nothing until it's first read: then it
//! is built for the whole map, and from there on it follows the world's edits (the columns
//! changed since the last read are worked out again on each read). No gameplay reads it, so it
//! doesn't touch determinism, and it isn't saved (it's rebuilt from the world).

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3};
use vs_core::{App, Plugin};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};

use crate::actions::Dir;
use crate::materials::Material;
use crate::world::{Blocks, WorldBounds};

/// The map is sent in square regions of this many tiles a side ([`Map::regions`]).
pub const REGION: i32 = 32;

/// Free cells a unit needs to stand (as the walking graph).
const STAND_HEADROOM: u32 = 2;

/// A column of the map, as a client sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Tile {
    /// The level a unit stands at, in blocks (the solid ground's top is just below it): the
    /// highest place in the column with room to stand. A wall's tile is the top of the wall.
    pub height: i16,
    /// What that ground is.
    pub ground: Ground,
    /// Water over the ground, in blocks (0: dry).
    pub water: u8,
    /// A tree grows here (its trunk stands on the ground; felling it clears the tile).
    pub tree: bool,
    pub feature: Feature,
    /// A second place to stand beneath the top one (see [`Passage`]).
    pub under: Option<Passage>,
}

/// A place to stand beneath a tile's top: a tunnel's floor, the water under a bridge, a
/// doorway under a wall, a hollow under an overhang.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Passage {
    /// The level a unit stands at, in blocks.
    pub height: i16,
    /// Free blocks above it, up to the ceiling (2 or more).
    pub headroom: u8,
    pub ground: Ground,
    /// Water over its floor, in blocks.
    pub water: u8,
    pub feature: Feature,
}

/// What a tile's ground is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Ground {
    Grass,
    Dirt,
    Sand,
    Gravel,
    Clay,
    Snow,
    /// Any natural rock (stone, slate, granite, sandstone, …).
    Stone,
    Ore(Ore),
    /// A wall, a floor or a step the players built, of this material.
    Built(Material),
    /// The keep.
    Keep,
    /// Part of a building (a roof, a turret's base, a lamp, …).
    Structure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Ore {
    Iron,
    Gold,
}

/// Something in the place a unit stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Feature {
    None,
    /// A door: friendly units walk through it, enemies have to break it.
    Door,
    /// The foot of a ladder up the face of the block lying this way.
    Ladder(Dir),
    /// A crop bed.
    Crops,
}

/// The whole map (or the part a client may see), sent once when a client starts watching the
/// tiles: square regions of [`REGION`] tiles a side, each a palette of the different tiles in it
/// and runs over the palette.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Map {
    /// The simulation tick it shows; [`TileChanges`] after it apply on top.
    pub tick: u64,
    /// The cells and their neighbours (how a client draws them is its own choice: see
    /// `docs/protocol/README.md`, "Drawing the map").
    pub lattice: LatticeInfo,
    /// The map's north-west tile (smallest x and z).
    pub origin: [i32; 2],
    /// Tiles east-west (x) and north-south (z).
    pub width: u32,
    pub depth: u32,
    /// Tiles a side of a region.
    pub region: u32,
    pub regions: Vec<Region>,
}

/// The map's lattice (`vs_core::lattice`): its name, and the steps from a cell to its
/// neighbours (`[dx, dz]`), in the order the game walks them.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LatticeInfo {
    /// "square8": square cells, each next to the eight round it.
    pub name: String,
    pub steps: Vec<[i32; 2]>,
}

impl LatticeInfo {
    pub fn of(l: &vs_core::lattice::Lattice) -> Self {
        Self { name: l.name.into(), steps: l.steps.iter().map(|d| d.to_array()).collect() }
    }
}

/// One region of the [`Map`]: its tiles row by row from its north-west corner (x first, then
/// z), as runs of `[palette index, count]`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Region {
    /// Its north-west tile.
    pub at: [i32; 2],
    /// Tiles east-west and north-south (`region` both ways, less at the map's edge).
    pub size: [u32; 2],
    /// The different tiles in it; `null` for tiles the player hasn't seen (fog of war).
    pub palette: Vec<Option<Tile>>,
    pub runs: Vec<[u32; 2]>,
}

impl Region {
    /// Its tiles, row by row (x first); `None` where unseen.
    pub fn tiles(&self) -> impl Iterator<Item = Option<Tile>> + '_ {
        self.runs.iter().flat_map(|&[i, n]| std::iter::repeat_n(self.palette[i as usize], n as usize))
    }
}

/// What a player watching the tiles is told after a turn: the tiles that changed, or, when
/// most of the map changed for them at once (the whole map coming into sight when their game
/// is over), the whole map again: far smaller than millions of changes.
#[derive(Debug, Clone, PartialEq)]
pub enum TileUpdate {
    Changes(TileChanges),
    Map(Box<Map>),
}

impl TileUpdate {
    pub fn is_empty(&self) -> bool {
        matches!(self, TileUpdate::Changes(c) if c.tiles.is_empty())
    }
}

/// More sight changes in a turn than this (or than a 256th of the map) and a player is sent the
/// whole map instead.
const SIGHT_CHANGES_MAX: usize = 4096;

/// What each player watching is told of this turn's tiles: `all` (from [`take_changes`]) as
/// they see it, or the whole map as they know it after big sight changes (`sight`, from
/// `vision::refresh`, per player).
pub fn updates(world: &mut World, all: &TileChanges, players: usize, sight: Option<&[Vec<crate::vision::Change>]>) -> Vec<TileUpdate> {
    // (A big map's whole is costly to make and to send: 4 million tiles on eight players' map,
    // a quarter of a second each. Only for a good part of it.)
    let area = world.resource::<TileMap>().grid.as_ref().map_or(0, |g| g.tiles.len());
    let whole_map_from = SIGHT_CHANGES_MAX.max(area / 256);
    (0..players)
        .map(|p| {
            let (p, mine) = (crate::players::PlayerId(p as u8), sight.and_then(|s| s.get(p)).map(|v| v.as_slice()));
            let changes = changes_for(world, all, p, mine);
            if changes.tiles.len() > whole_map_from {
                TileUpdate::Map(Box::new(map_seen(world, Some(p))))
            } else {
                TileUpdate::Changes(changes)
            }
        })
        .collect()
}

/// Tiles that changed, sent each turn something did to a client watching the tiles.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TileChanges {
    /// The simulation tick they show.
    pub tick: u64,
    pub tiles: Vec<TileChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TileChange {
    /// The tile, `[x, z]`.
    pub at: [i32; 2],
    pub tile: Tile,
}

/// Every tile of the map, once something has asked for them ([`map`], [`take_changes`]).
#[derive(Resource, Default)]
pub struct TileMap {
    grid: Option<Grid>,
}

struct Grid {
    origin: IVec2,
    width: i32,
    depth: i32,
    tiles: Vec<Tile>,
    /// Tiles that changed since the last [`take_changes`] (x, z).
    changed: std::collections::BTreeSet<(i32, i32)>,
    /// Per player (as many as have been told anything), a bit a tile: set where what they were
    /// told is out of date (never seen, or changed out of their sight), to tell them once it
    /// comes into sight. Unset: they know it as it is.
    stale: Vec<Vec<u64>>,
}

impl Grid {
    fn is_stale(&self, p: usize, i: usize) -> bool {
        self.stale.get(p).is_none_or(|s| s[i / 64] >> (i % 64) & 1 == 1)
    }

    fn set_stale(&mut self, p: usize, i: usize, on: bool) {
        if let Some(s) = self.stale.get_mut(p) {
            let bit = 1u64 << (i % 64);
            if on { s[i / 64] |= bit } else { s[i / 64] &= !bit }
        }
    }

    /// Player `p` was just told the tiles they've seen as they are now (a whole map): only
    /// those they haven't seen are stale.
    fn told_all(&mut self, p: usize, vision: &crate::vision::Vision) {
        if self.stale.len() <= p {
            self.stale.resize(p + 1, Vec::new());
        }
        let mut bits = vec![0u64; self.tiles.len().div_ceil(64)];
        for z in 0..self.depth {
            for x in 0..self.width {
                if vision.state(crate::players::PlayerId(p as u8), [self.origin.x + x, self.origin.y + z]) == crate::vision::UNSEEN {
                    let i = (z * self.width + x) as usize;
                    bits[i / 64] |= 1 << (i % 64);
                }
            }
        }
        self.stale[p] = bits;
    }
}

impl Grid {
    fn index(&self, x: i32, z: i32) -> Option<usize> {
        let (lx, lz) = (x - self.origin.x, z - self.origin.y);
        ((0..self.width).contains(&lx) && (0..self.depth).contains(&lz)).then(|| (lz * self.width + lx) as usize)
    }
}

impl TileMap {
    /// The tile at `[x, z]`, if the map has been built and the tile is on it.
    pub fn get(&self, at: [i32; 2]) -> Option<Tile> {
        let g = self.grid.as_ref()?;
        g.index(at[0], at[1]).map(|i| g.tiles[i])
    }
}

/// Installs the (empty) [`TileMap`]; it's built when first read.
pub struct TilesPlugin;

impl Plugin for TilesPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<TileMap>();
    }
}

/// What each kind of block means to a tile.
#[derive(Clone, Copy)]
struct Kind {
    /// Something to stand on, that a unit can't stand in. Doors and tree trunks aren't (a
    /// door's tile is its floor; a trunk is the tile's tree), nor are foliage, ladders, crop
    /// beds or water.
    solid: bool,
    liquid: bool,
    log: bool,
    ground: Ground,
    feature: Feature,
    ladder: bool,
}

struct Reader<'a> {
    world: &'a VoxelWorld,
    reg: &'a BlockRegistry,
    blocks: &'a Blocks,
    kinds: Vec<Kind>,
    min_y: i32,
    max_y: i32,
    column: Vec<BlockId>,
}

impl<'a> Reader<'a> {
    fn new(world: &'a VoxelWorld, reg: &'a BlockRegistry, blocks: &'a Blocks, bounds: &WorldBounds) -> Self {
        let kinds = (0..reg.len()).map(|i| kind(BlockId(i as u16), reg, blocks)).collect();
        Self { world, reg, blocks, kinds, min_y: bounds.min_block().y, max_y: bounds.max_block().y, column: Vec::new() }
    }

    fn kind(&self, b: BlockId) -> Kind {
        self.kinds[b.0 as usize]
    }

    /// The tile of column (x, z).
    fn tile(&mut self, x: i32, z: i32) -> Tile {
        let mut column = std::mem::take(&mut self.column);
        self.world.column(x, z, self.min_y, self.max_y, &mut column);
        let solid = |i: usize| column.get(i).is_some_and(|&b| self.kind(b).solid);
        // The two highest places to stand, from the top down: a free cell on solid ground with
        // room above it (open sky above the column counts as room).
        let mut found: [Option<(usize, u32)>; 2] = [None; 2];
        let mut free = u32::MAX / 2;
        for i in (1..column.len()).rev() {
            if solid(i) {
                free = 0;
                continue;
            }
            free += 1;
            if solid(i - 1) && free >= STAND_HEADROOM {
                if found[0].is_none() {
                    found[0] = Some((i, free));
                } else {
                    found[1] = Some((i, free));
                    break;
                }
            }
        }
        let tile = match found[0] {
            Some((i, _)) => {
                let (ground, water, feature) = self.level(&column, x, z, i);
                let under = found[1].map(|(j, headroom)| {
                    let (ground, water, feature) = self.level(&column, x, z, j);
                    Passage { height: (self.min_y + j as i32) as i16, headroom: headroom.min(255) as u8, ground, water, feature }
                });
                Tile { height: (self.min_y + i as i32) as i16, ground, water, tree: self.kind(column[i]).log, feature, under }
            }
            // (Solid to the sky, or nothing at all: off the generated world.)
            None => Tile { height: self.min_y as i16, ground: Ground::Stone, water: 0, tree: false, feature: Feature::None, under: None },
        };
        self.column = column;
        tile
    }

    /// The ground, water depth and feature of the place to stand at cell `i` of the column.
    fn level(&self, column: &[BlockId], x: i32, z: i32, i: usize) -> (Ground, u8, Feature) {
        let ground = self.kind(column[i - 1]).ground;
        let water = column[i..].iter().take_while(|&&b| self.kind(b).liquid).count().min(255) as u8;
        let here = self.kind(column[i]);
        let feature = if here.ladder {
            let p = IVec3::new(x, self.min_y + i as i32, z);
            crate::navigation::ladders::facing(self.world, self.reg, self.blocks, p).and_then(Dir::of).map_or(Feature::None, Feature::Ladder)
        } else {
            here.feature
        };
        (ground, water, feature)
    }
}

fn kind(b: BlockId, reg: &BlockRegistry, blocks: &Blocks) -> Kind {
    let log = blocks.is_log(b);
    let ground = match b {
        b if b == blocks.grass => Ground::Grass,
        b if b == blocks.dirt => Ground::Dirt,
        b if b == blocks.sand => Ground::Sand,
        b if b == blocks.gravel => Ground::Gravel,
        b if b == blocks.clay => Ground::Clay,
        b if b == blocks.snow => Ground::Snow,
        b if b == blocks.iron_ore => Ground::Ore(Ore::Iron),
        b if b == blocks.gold_ore => Ground::Ore(Ore::Gold),
        b if b == blocks.keep || b == blocks.copper => Ground::Keep,
        b => match Material::ALL.into_iter().find(|m| m.block(blocks) == b) {
            Some(m) => Ground::Built(m),
            None if blocks.is_player_built(b) => Ground::Structure,
            None => Ground::Stone,
        },
    };
    let feature = match b {
        b if b == blocks.door => Feature::Door,
        b if b == blocks.crop_bed => Feature::Crops,
        _ => Feature::None,
    };
    Kind { solid: reg.is_solid(b) && b != blocks.door && !log, liquid: reg.is_liquid(b), log, ground, feature, ladder: blocks.is_ladder(b) }
}

/// Build the tile map if nobody has asked for it yet, else bring the columns edited since the
/// last read up to date (marking the tiles that changed).
fn refresh(world: &mut World) {
    world.resource_scope(|world, mut map: Mut<TileMap>| {
        world.resource_scope(|world, mut vw: Mut<VoxelWorld>| {
            let (reg, blocks, bounds) = (world.resource::<BlockRegistry>(), world.resource::<Blocks>(), world.resource::<WorldBounds>());
            match &mut map.grid {
                None => {
                    let _profile = vs_core::profile::scope("tile map: build");
                    vw.track_columns();
                    let (lo, hi) = (bounds.min_block(), bounds.max_block());
                    let (width, depth) = (hi.x - lo.x + 1, hi.z - lo.z + 1);
                    let mut read = Reader::new(&vw, reg, blocks, bounds);
                    let mut tiles = Vec::with_capacity((width * depth) as usize);
                    for z in lo.z..=hi.z {
                        for x in lo.x..=hi.x {
                            tiles.push(read.tile(x, z));
                        }
                    }
                    map.grid = Some(Grid { origin: IVec2::new(lo.x, lo.z), width, depth, tiles, changed: Default::default(), stale: Vec::new() });
                }
                Some(grid) => {
                    let columns = vw.take_edited_columns();
                    if columns.is_empty() {
                        return;
                    }
                    let _profile = vs_core::profile::scope("tile map: edits");
                    let mut read = Reader::new(&vw, reg, blocks, bounds);
                    for (x, z) in columns {
                        let Some(i) = grid.index(x, z) else { continue };
                        let tile = read.tile(x, z);
                        if grid.tiles[i] != tile {
                            grid.tiles[i] = tile;
                            grid.changed.insert((x, z));
                        }
                    }
                }
            }
        });
    });
}

/// The whole map as it is now, in regions (building the tile map if it isn't yet). The next
/// [`take_changes`] may repeat tiles already in it (others may be watching too); tiles are
/// absolute, so applying one again does no harm.
pub fn map(world: &mut World) -> Map {
    map_seen(world, None)
}

/// [`map`] as player `p` knows it: the tiles they've seen (explored or in sight; the rest
/// unseen, `None`).
pub fn map_for(world: &mut World, p: crate::players::PlayerId) -> Map {
    crate::vision::ensure(world);
    map_seen(world, Some(p))
}

fn map_seen(world: &mut World, seen_by: Option<crate::players::PlayerId>) -> Map {
    refresh(world);
    if let Some(p) = seen_by {
        world.resource_scope(|world, mut tm: Mut<TileMap>| {
            let vision = world.resource::<crate::vision::Vision>();
            if let Some(g) = tm.grid.as_mut() {
                g.told_all(p.index(), vision);
            }
        });
    }
    let tick = world.resource::<vs_core::Time>().tick;
    let tm = world.resource::<TileMap>();
    let vision = world.resource::<crate::vision::Vision>();
    let g = tm.grid.as_ref().expect("refresh builds the map");
    let mut regions = Vec::new();
    for rz in (0..g.depth).step_by(REGION as usize) {
        for rx in (0..g.width).step_by(REGION as usize) {
            let (w, d) = (REGION.min(g.width - rx), REGION.min(g.depth - rz));
            let mut palette: Vec<Option<Tile>> = Vec::new();
            let mut runs: Vec<[u32; 2]> = Vec::new();
            for z in rz..rz + d {
                for x in rx..rx + w {
                    let at = [g.origin.x + x, g.origin.y + z];
                    let t = match seen_by {
                        Some(p) if vision.state(p, at) == crate::vision::UNSEEN => None,
                        _ => Some(g.tiles[(z * g.width + x) as usize]),
                    };
                    let i = match palette.iter().position(|p| *p == t) {
                        Some(i) => i,
                        None => {
                            palette.push(t);
                            palette.len() - 1
                        }
                    } as u32;
                    match runs.last_mut() {
                        Some(r) if r[0] == i => r[1] += 1,
                        _ => runs.push([i, 1]),
                    }
                }
            }
            regions.push(Region { at: [g.origin.x + rx, g.origin.y + rz], size: [w as u32, d as u32], palette, runs });
        }
    }
    Map { tick, lattice: LatticeInfo::of(&vs_core::lattice::Lattice::SQUARE8), origin: [g.origin.x, g.origin.y], width: g.width as u32, depth: g.depth as u32, region: REGION as u32, regions }
}

/// The tiles that changed since the last call (or since [`map`]), in x, then z order. Nothing
/// until the map has been asked for: before that, nobody is watching.
pub fn take_changes(world: &mut World) -> TileChanges {
    let tick = world.resource::<vs_core::Time>().tick;
    if world.resource::<TileMap>().grid.is_none() {
        return TileChanges { tick, tiles: Vec::new() };
    }
    refresh(world);
    let mut tm = world.resource_mut::<TileMap>();
    let g = tm.grid.as_mut().expect("built");
    let changed = std::mem::take(&mut g.changed);
    let tiles = changed.into_iter().filter_map(|(x, z)| g.index(x, z).map(|i| TileChange { at: [x, z], tile: g.tiles[i] })).collect();
    TileChanges { tick, tiles }
}

/// The tile at `[x, z]` as it is now (building the tile map if it isn't yet).
pub fn tile_at(world: &mut World, at: [i32; 2]) -> Option<Tile> {
    refresh(world);
    world.resource::<TileMap>().get(at)
}

/// Of the tiles that changed (`all`, from [`take_changes`]), what player `p` is told: those in
/// their sight, and each tile that has just come into sight (`sight`, from `vision::refresh`)
/// that they haven't seen before or that changed out of their sight, as it is now. (A tile out
/// of sight keeps, for them, how it was when last seen. Units walking bring thousands of tiles
/// into sight a turn, nearly all as they were: those aren't sent again.)
pub fn changes_for(world: &mut World, all: &TileChanges, p: crate::players::PlayerId, sight: Option<&[crate::vision::Change]>) -> TileChanges {
    world.resource_scope(|world, mut tm: Mut<TileMap>| {
        let vision = world.resource::<crate::vision::Vision>();
        let Some(g) = tm.grid.as_mut() else { return TileChanges { tick: all.tick, tiles: Vec::new() } };
        let mut tiles = Vec::new();
        for c in &all.tiles {
            let Some(i) = g.index(c.at[0], c.at[1]) else { continue };
            if vision.sees(p, c.at) {
                tiles.push(*c);
            } else {
                g.set_stale(p.index(), i, true);
            }
        }
        // Come into sight: those they don't know as they are.
        for (at, _) in sight.unwrap_or_default().iter().filter(|(_, st)| *st == crate::vision::VISIBLE) {
            let Some(i) = g.index(at[0], at[1]) else { continue };
            if g.is_stale(p.index(), i) {
                g.set_stale(p.index(), i, false);
                tiles.push(TileChange { at: *at, tile: g.tiles[i] });
            }
        }
        // (In x, then z order, each tile once: a changed tile's change and its coming into
        // sight are the same tile now. The sort is stable, so the change, first, is kept.)
        tiles.sort_by_key(|c| (c.at[0], c.at[1]));
        tiles.dedup_by_key(|c| c.at);
        TileChanges { tick: all.tick, tiles }
    })
}
