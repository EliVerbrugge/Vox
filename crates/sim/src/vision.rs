//! Fog of war: what each player can see (`docs/protocol-plan.md` §4). Every tile is, for each
//! player, unseen, explored (seen before) or visible (seen now): visible within sight of their
//! units, buildings and keep, and their allies'. A player whose game is over sees everything.
//!
//! It filters what each player is told: the documented feeds (`view`, `tiles`); no gameplay
//! reads it. It costs nothing
//! until it's first used, then it's worked out again every [`EVERY`] ticks, when asked
//! ([`refresh`]).
//!
//! A mirror keeps its player's sight as a [`Fog`] (from the records), for drawing.

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, Vec3};

use crate::players::{Owner, PerPlayer, PlayerId};

pub const UNSEEN: u8 = 0;
pub const EXPLORED: u8 = 1;
pub const VISIBLE: u8 = 2;
/// Ticks between workings-out (a third of a second).
pub const EVERY: u64 = 10;
/// How far the keep sees, blocks.
pub const KEEP_SIGHT: f32 = 16.0;

/// Every player's view of the map, once something has asked for it.
#[derive(Resource, Default)]
pub struct Vision {
    grid: Option<Grid>,
}

struct Grid {
    origin: IVec2,
    width: i32,
    depth: i32,
    /// Per player, a state per tile (row by row).
    players: Vec<Vec<u8>>,
    /// Per player, the tiles visible now (indices), to dim to explored next time.
    visible: Vec<Vec<u32>>,
    /// The tick it was last worked out.
    at: u64,
}

/// A tile of a player's view that changed: the tile and its state now.
pub type Change = ([i32; 2], u8);

/// The local player's sight, on the drawing side (a mirror; written from the records' sight):
/// a state per tile, row by row. Absent: no fog (everything is seen).
#[derive(Resource, Debug, Clone, Default, PartialEq)]
pub struct Fog {
    pub origin: IVec2,
    pub width: i32,
    pub depth: i32,
    pub tiles: Vec<u8>,
    /// Bumped on every change (for redrawing what depends on it).
    pub version: u32,
}

impl Fog {
    /// The state of tile `[x, z]` (off the map: unseen).
    pub fn state(&self, at: [i32; 2]) -> u8 {
        let (x, z) = (at[0] - self.origin.x, at[1] - self.origin.y);
        if (0..self.width).contains(&x) && (0..self.depth).contains(&z) { self.tiles[(z * self.width + x) as usize] } else { UNSEEN }
    }

    pub fn sees(&self, at: [i32; 2]) -> bool {
        self.state(at) == VISIBLE
    }

    /// Take in a player's whole sight (`view::SightMap`): runs of `[state, count]` row by row
    /// from `origin`, the map's north-west corner.
    pub fn set(&mut self, origin: [i32; 2], width: u32, depth: u32, runs: &[[u32; 2]]) {
        self.origin = IVec2::from(origin);
        (self.width, self.depth) = (width as i32, depth as i32);
        self.tiles = runs.iter().flat_map(|&[s, n]| std::iter::repeat_n(s as u8, n as usize)).collect();
        self.tiles.resize((self.width * self.depth).max(0) as usize, UNSEEN);
        self.version = self.version.wrapping_add(1);
    }

    /// Take in tiles whose sight changed.
    pub fn change(&mut self, list: impl IntoIterator<Item = Change>) {
        for (at, st) in list {
            let (x, z) = (at[0] - self.origin.x, at[1] - self.origin.y);
            if (0..self.width).contains(&x) && (0..self.depth).contains(&z) {
                self.tiles[(z * self.width + x) as usize] = st;
            }
        }
        self.version = self.version.wrapping_add(1);
    }
}

impl Vision {
    /// Player `p`'s state of tile `[x, z]` (off the map, or not worked out yet: unseen).
    pub fn state(&self, p: PlayerId, at: [i32; 2]) -> u8 {
        let Some(g) = &self.grid else { return UNSEEN };
        g.index(at).and_then(|i| g.players.get(p.index()).map(|v| v[i])).unwrap_or(UNSEEN)
    }

    pub fn sees(&self, p: PlayerId, at: [i32; 2]) -> bool {
        self.state(p, at) == VISIBLE
    }

    /// Does player `p` see anything of the area from `min` to `max` (tiles, both included)?
    pub fn sees_area(&self, p: PlayerId, min: [i32; 2], max: [i32; 2]) -> bool {
        (min[1]..=max[1]).any(|z| (min[0]..=max[0]).any(|x| self.sees(p, [x, z])))
    }

    /// Player `p`'s whole view, as runs of `[state, count]` row by row from the map's
    /// north-west corner (for a client starting to watch).
    pub fn runs(&self, p: PlayerId) -> Vec<[u32; 2]> {
        let Some(v) = self.grid.as_ref().and_then(|g| g.players.get(p.index())) else { return Vec::new() };
        let mut out: Vec<[u32; 2]> = Vec::new();
        for &s in v {
            match out.last_mut() {
                Some(r) if r[0] == s as u32 => r[1] += 1,
                _ => out.push([s as u32, 1]),
            }
        }
        out
    }
}

impl Grid {
    fn index(&self, at: [i32; 2]) -> Option<usize> {
        let (x, z) = (at[0] - self.origin.x, at[1] - self.origin.y);
        ((0..self.width).contains(&x) && (0..self.depth).contains(&z)).then(|| (z * self.width + x) as usize)
    }
}

/// A disc of radius `r` round a tile, row by row from `-ceil(r)` to `ceil(r)`: how far each
/// row reaches either side (the tiles with `dx² + dz² <= r²`; -1: none).
fn disc_rows(r: f32) -> Vec<i32> {
    let ri = r.ceil() as i32;
    (-ri..=ri).map(|dz| (0..=ri).rev().find(|&dx| ((dx * dx + dz * dz) as f32) <= r * r).unwrap_or(-1)).collect()
}

/// Work everyone's sight out if it never has been (a first watcher's start).
pub fn ensure(world: &mut World) {
    if world.resource::<Vision>().grid.is_none() {
        refresh(world);
    }
}

/// Work every player's view out again if it's due (or has never been): what they see now from
/// where their units, buildings and keep are, and their allies'. The tiles that changed, per
/// player (`None`: nothing new since last time).
pub fn refresh(world: &mut World) -> Option<Vec<Vec<Change>>> {
    let tick = world.resource::<vs_core::Time>().tick;
    if world.resource::<Vision>().grid.as_ref().is_some_and(|g| tick < g.at + EVERY) {
        return None;
    }
    // (No fog: everyone sees everything from the start, and nothing ever changes.)
    let fog = world.resource::<crate::maps::GameConfig>().fog;
    if !fog && world.resource::<Vision>().grid.is_some() {
        return None;
    }
    let players = world.resource::<PerPlayer<crate::keep::Keep>>().0.len();
    // Where each player sees from: (centre, radius).
    let mut sources: Vec<Vec<(Vec3, f32)>> = vec![Vec::new(); players];
    {
        let mut q = world.query::<(&vs_core::Position, &Owner, Option<&crate::workers::Worker>, Option<&crate::military::Soldier>)>();
        let mut buildings = world.query::<(&crate::buildings::Building, &Owner)>();
        let book = world.resource::<crate::rules::RuleBook>();
        for (pos, o, w, s) in q.iter(world) {
            let kind = w.map(|w| w.kind).or(s.map(|s| s.kind));
            if let (Some(k), Some(list)) = (kind, sources.get_mut(o.0.index())) {
                list.push((pos.0, book.kind(k).sight));
            }
        }
        for (b, o) in buildings.iter(world) {
            if let Some(list) = sources.get_mut(o.0.index()) {
                list.push((b.center(), b.stats(&book).sight));
            }
        }
        for (p, k) in world.resource::<PerPlayer<crate::keep::Keep>>().iter() {
            if !k.destroyed() {
                sources[p.index()].push((k.center(), KEEP_SIGHT));
            }
        }
    }
    let config = world.resource::<crate::maps::GameConfig>().clone();
    let team = |p: usize| crate::military::team_of(&config, PlayerId(p as u8));
    // Who sees everything.
    let sees_all: Vec<bool> = world.resource::<PerPlayer<crate::stats::GameStats>>().0.iter().map(|s| s.over || !fog).collect();
    let bounds = *world.resource::<crate::world::WorldBounds>();
    let mut vision = world.resource_mut::<Vision>();
    let g = vision.grid.get_or_insert_with(|| {
        let (lo, hi) = (bounds.min_block(), bounds.max_block());
        let (width, depth) = (hi.x - lo.x + 1, hi.z - lo.z + 1);
        Grid { origin: IVec2::new(lo.x, lo.z), width, depth, players: vec![vec![UNSEEN; (width * depth) as usize]; players], visible: vec![Vec::new(); players], at: 0 }
    });
    g.at = tick;
    let mut changes: Vec<Vec<Change>> = vec![Vec::new(); players];
    // What each side sees (allies see the same: worked out once, not once for each of them;
    // in co-op that's everyone).
    let mut by_team: std::collections::BTreeMap<vs_combat::Team, Vec<u32>> = std::collections::BTreeMap::new();
    let tile = |g: &Grid, i: u32| [g.origin.x + i as i32 % g.width, g.origin.y + i as i32 / g.width];
    #[allow(clippy::needless_range_loop)] // (each player's view, its sources and its changes)
    for p in 0..players {
        // (Once someone sees everything, nothing changes for them.)
        let all = (g.width * g.depth) as usize;
        if sees_all.get(p).copied().unwrap_or(false) && g.visible[p].len() == all {
            continue;
        }
        // What they saw dims; what they see now (theirs and their allies' sight) lights up.
        let before = std::mem::take(&mut g.visible[p]);
        for &i in &before {
            g.players[p][i as usize] = EXPLORED;
        }
        let mut now: Vec<u32> = Vec::new();
        if sees_all.get(p).copied().unwrap_or(false) {
            now.extend(0..(g.width * g.depth) as u32);
        } else if let Some(seen) = by_team.get(&team(p)) {
            now.clone_from(seen);
        } else {
            // Tiles in sight marked on the map, then read off it in order. (A list of every
            // source's tiles, sorted and made unique, was most of the time: a big colony's
            // sources overlap, half a million tiles for a few tens of thousands seen.)
            // (Each source's disc a row at a time: thousands of workers, a few hundred tiles
            // each.)
            let mut seen = vec![false; all];
            let mut spans: Vec<(u32, Vec<i32>)> = Vec::new();
            for q in (0..players).filter(|&q| q == p || team(q) == team(p)) {
                for &(c, r) in &sources[q] {
                    let (cx, cz, ri) = (c.x.floor() as i32, c.z.floor() as i32, r.ceil() as i32);
                    let half = match spans.iter().position(|(k, _)| *k == r.to_bits()) {
                        Some(i) => &spans[i].1,
                        None => {
                            spans.push((r.to_bits(), disc_rows(r)));
                            &spans.last().expect("just pushed").1
                        }
                    };
                    for (dz, &w) in (-ri..=ri).zip(half) {
                        let z = cz + dz - g.origin.y;
                        if w < 0 || !(0..g.depth).contains(&z) {
                            continue;
                        }
                        let (x0, x1) = ((cx - w - g.origin.x).max(0), (cx + w - g.origin.x).min(g.width - 1));
                        if x0 <= x1 {
                            let row = (z * g.width) as usize;
                            seen[row + x0 as usize..=row + x1 as usize].fill(true);
                        }
                    }
                }
            }
            now.extend(seen.iter().enumerate().filter(|(_, s)| **s).map(|(i, _)| i as u32));
        }
        if !sees_all.get(p).copied().unwrap_or(false) {
            by_team.entry(team(p)).or_insert_with(|| now.clone());
        }
        for &i in &now {
            g.players[p][i as usize] = VISIBLE;
        }
        // What changed: newly seen, and no longer seen.
        let (mut a, mut b) = (0, 0);
        while a < before.len() || b < now.len() {
            match (before.get(a), now.get(b)) {
                (Some(&x), Some(&y)) if x == y => {
                    a += 1;
                    b += 1;
                }
                (Some(&x), Some(&y)) if x < y => {
                    changes[p].push((tile(g, x), EXPLORED));
                    a += 1;
                }
                (Some(&x), None) => {
                    changes[p].push((tile(g, x), EXPLORED));
                    a += 1;
                }
                (_, Some(&y)) => {
                    changes[p].push((tile(g, y), VISIBLE));
                    b += 1;
                }
                (None, None) => unreachable!(),
            }
        }
        changes[p].sort_unstable_by_key(|(t, _)| (t[1], t[0]));
        g.visible[p] = now;
    }
    Some(changes)
}
