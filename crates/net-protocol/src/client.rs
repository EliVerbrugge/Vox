//! A client's model of the match, kept up to date from the feeds: the records ([`Records`],
//! from `State` messages) and the map ([`Tiles`], from `Map` and `Tiles`). What it holds is what
//! the protocol tells a player, nothing more: any client could keep the same.
//!
//! Our page keeps its [`Records`] (`vs_game::records`) and reads more of the HUD from them as it
//! moves off the mirror (`docs/protocol-plan.md`, step 8d); the headless client (`crates/bot`)
//! plays from both. Until a game's first `State` arrives there are no records
//! ([`Records::player`] is `None`).

use std::collections::{BTreeMap, BTreeSet};

use bevy_ecs::prelude::*;
use vs_sim::tiles::{Map, Tile, TileChanges};
use vs_sim::view::{Building, JobSite, Order, Player, PlayerSummary, State, Thing, Unit};

/// What the records say (see the module docs).
#[derive(Resource, Debug, Default, Clone)]
pub struct Records {
    /// The tick of the last `State` taken in.
    pub tick: u64,
    /// Everything with an id the player knows of: in sight, theirs, or (buildings) last seen.
    pub things: BTreeMap<u32, Thing>,
    /// Of those, buildings out of sight now (ghosts: as they were last seen).
    pub ghosts: BTreeSet<u32>,
    /// The player's own state (stock, population, keep, wave, …).
    pub player: Option<Player>,
    /// The player's job panel, highest priority first.
    pub orders: Vec<Order>,
    /// Every player in the match, as everyone knows them.
    pub players: Vec<PlayerSummary>,
    /// The jobs on the player's board, by id.
    pub jobs: BTreeMap<u32, JobSite>,
    /// Bumped with every `State` taken in.
    pub version: u32,
}

impl Records {
    /// Take in a `State` from the match.
    pub fn apply(&mut self, s: &State) {
        if s.full {
            self.things.clear();
            self.ghosts.clear();
            self.jobs.clear();
        }
        for id in &s.jobs_done {
            self.jobs.remove(id);
        }
        for j in &s.jobs {
            self.jobs.insert(j.id, *j);
        }
        if let Some(p) = &s.players {
            self.players = p.clone();
        }
        self.tick = s.tick;
        for t in s.spawned.iter().chain(&s.changed) {
            self.ghosts.remove(&t.id());
            self.things.insert(t.id(), t.clone());
        }
        for &vs_sim::view::Moved(id, pos) in &s.moved {
            if let Some(t) = self.things.get_mut(&id) {
                t.move_to(pos);
            }
        }
        for id in &s.gone {
            self.things.remove(id);
            self.ghosts.remove(id);
        }
        // Out of sight: a building stays where it was last seen; anything else is forgotten.
        for id in &s.hidden {
            if matches!(self.things.get(id), Some(Thing::Building(_))) {
                self.ghosts.insert(*id);
            } else {
                self.things.remove(id);
            }
        }
        if let Some(p) = &s.player {
            self.player = Some(p.clone());
        }
        if let Some(o) = &s.orders {
            self.orders = o.clone();
        }
        self.version = self.version.wrapping_add(1);
    }

    pub fn units(&self) -> impl Iterator<Item = &Unit> {
        self.things.values().filter_map(|t| if let Thing::Unit(u) = t { Some(u) } else { None })
    }

    /// Buildings, each with whether it's a ghost (out of sight, as last seen).
    pub fn buildings(&self) -> impl Iterator<Item = (&Building, bool)> {
        self.things.values().filter_map(|t| if let Thing::Building(b) = t { Some((b, self.ghosts.contains(&b.id))) } else { None })
    }

    /// Player `me`'s units of a role, by the rules (`role`), and the enemies in sight.
    pub fn count(&self, book: &vs_sim::rules::RuleBook, me: u8) -> Census {
        let mut c = Census::default();
        for u in self.units() {
            match u.owner {
                None => c.enemies += 1,
                Some(o) if o == me => match book.find(&u.kind).map(|k| book.kind(k).role) {
                    Some(vs_sim::rules::Role::Worker) => c.workers += 1,
                    Some(vs_sim::rules::Role::Fighter) => c.soldiers += 1,
                    None => {}
                },
                Some(_) => {}
            }
        }
        c
    }

    /// Jobs waiting on the player's orders (not yet done).
    pub fn jobs_left(&self) -> u32 {
        self.orders.iter().map(|o| o.total.saturating_sub(o.done)).sum()
    }
}

/// A player's units counted by role, and the enemies they see.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Census {
    pub workers: u32,
    pub soldiers: u32,
    pub enemies: u32,
}

/// The map as the player knows it: every tile they have seen, as they last saw it.
#[derive(Debug, Default, Clone)]
pub struct Tiles {
    /// The tick of the last `Map` or `Tiles` taken in.
    pub tick: u64,
    /// The north-west tile (smallest x and z), and tiles east-west and north-south.
    pub origin: [i32; 2],
    pub width: u32,
    pub depth: u32,
    /// The lattice's steps to a cell's neighbours (`[dx, dz]`), in the order the game walks them.
    pub steps: Vec<[i32; 2]>,
    /// Row by row (x first); `None`: never seen.
    tiles: Vec<Option<Tile>>,
    /// Bumped with every `Map` or `Tiles` taken in.
    pub version: u32,
}

impl Tiles {
    /// Start over from the whole map.
    pub fn apply_map(&mut self, m: &Map) {
        self.tick = m.tick;
        self.origin = m.origin;
        (self.width, self.depth) = (m.width, m.depth);
        self.steps = m.lattice.steps.clone();
        self.tiles = vec![None; m.width as usize * m.depth as usize];
        for r in &m.regions {
            for (i, t) in r.tiles().enumerate() {
                let (dx, dz) = (i as i32 % r.size[0] as i32, i as i32 / r.size[0] as i32);
                if let Some(slot) = self.index(r.at[0] + dx, r.at[1] + dz) {
                    self.tiles[slot] = t;
                }
            }
        }
        self.version = self.version.wrapping_add(1);
    }

    /// Take in the tiles that changed.
    pub fn apply(&mut self, c: &TileChanges) {
        self.tick = c.tick;
        for t in &c.tiles {
            if let Some(slot) = self.index(t.at[0], t.at[1]) {
                self.tiles[slot] = Some(t.tile);
            }
        }
        self.version = self.version.wrapping_add(1);
    }

    /// The tile `[x, z]` as last seen (`None`: off the map, or never seen).
    pub fn get(&self, at: [i32; 2]) -> Option<Tile> {
        self.index(at[0], at[1]).and_then(|i| self.tiles[i])
    }

    /// Has a map come yet?
    pub fn loaded(&self) -> bool {
        !self.tiles.is_empty()
    }

    fn index(&self, x: i32, z: i32) -> Option<usize> {
        let (lx, lz) = (x - self.origin[0], z - self.origin[1]);
        ((0..self.width as i32).contains(&lx) && (0..self.depth as i32).contains(&lz)).then(|| (lz * self.width as i32 + lx) as usize)
    }
}
