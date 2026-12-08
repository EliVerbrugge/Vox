//! The game as the documented feed's records tell it (`vs_sim::view`), on the drawing side:
//! what the local player sees, kept up to date from the match's `State` messages (watched in
//! single player and in multiplayer alike).
//!
//! Our client is moving onto these from the mirrored components, one panel at a time
//! (`docs/protocol-plan.md`, step 8d): what reads [`Records`] reads only what any client of the
//! protocol could. Until a game's first `State` arrives there are none ([`Records::player`] is
//! `None`), and readers fall back to the mirror.

use std::collections::{BTreeMap, BTreeSet};

use bevy_ecs::prelude::*;
use vs_sim::view::{Building, Order, Player, State, Thing, Unit};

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
    /// Bumped with every `State` taken in.
    pub version: u32,
}

impl Records {
    /// Take in a `State` from the match.
    pub fn apply(&mut self, s: &State) {
        if s.full {
            self.things.clear();
            self.ghosts.clear();
        }
        self.tick = s.tick;
        for t in s.spawned.iter().chain(&s.changed) {
            self.ghosts.remove(&t.id());
            self.things.insert(t.id(), t.clone());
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
