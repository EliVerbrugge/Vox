//! Supply routes: the player picks which goods (each with a cap) vehicles ferry from one store
//! area to another, e.g. stone from the pallets by the keep to pallets by a bridge being built.
//!
//! A route starts at a store (a pallet, dock, camp or town center) and ends at another. Each end
//! is an *area*: every store of the player within [`AREA_RADIUS`] of it, so a row of pallets
//! counts as one end. Per good the route has a cap: vehicles keep bringing it until the far end
//! holds that much (or is full). Between two docks boats run the route (they're much faster);
//! otherwise carts do. Vehicles serve routes first and fall back to their own idle chores.

use bevy_ecs::prelude::*;
use vs_core::glam::Vec3;
use vs_core::{NetId, Position};
use vs_economy::ResourceId;

use crate::commands::{Outcome, RefusalCode, refuse};
use crate::buildings::{Building, BuildingKind};
use crate::players::{Owner, PlayerId};
use crate::resources::ALL;
use crate::storage::Store;

/// Stores within this distance (blocks, horizontally) of a route's end belong to that end.
pub const AREA_RADIUS: f32 = 6.0;
/// The caps a good cycles through on the route card: off, three amounts, then no limit.
pub const CAP_STEPS: [u32; 5] = [0, 50, 100, 200, NO_CAP];
/// "As much as fits."
pub const NO_CAP: u32 = u32::MAX;

/// A route from the store it's on (the source) to the store `to`. `caps[i]` is the cap for
/// `resources::ALL[i]` (0: not carried).
#[derive(Component, Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Route {
    pub to: NetId,
    pub caps: Vec<u32>,
}

impl Route {
    pub fn new(to: NetId) -> Self {
        Self { to, caps: vec![0; ALL.len()] }
    }

    /// The cap for `r` (0: not carried).
    pub fn cap(&self, r: ResourceId) -> u32 {
        ALL.iter().position(|(id, _)| *id == r).and_then(|i| self.caps.get(i).copied()).unwrap_or(0)
    }

    /// Goods it carries, with their caps.
    pub fn goods(&self) -> impl Iterator<Item = (ResourceId, u32)> + '_ {
        ALL.iter().zip(&self.caps).filter(|(_, c)| **c > 0).map(|((r, _), c)| (*r, *c))
    }

    /// The next cap after `cap` on the card (wrapping round to off).
    pub fn next_cap(cap: u32) -> u32 {
        let i = CAP_STEPS.iter().position(|c| *c == cap).unwrap_or(0);
        CAP_STEPS[(i + 1) % CAP_STEPS.len()]
    }
}

/// Short text for a cap ("off", "≤ 100", "all").
pub fn cap_text(cap: u32) -> String {
    match cap {
        0 => "off".into(),
        NO_CAP => "as much as fits".into(),
        n => format!("up to {n}"),
    }
}

/// Buildings a route can start or end at.
pub fn can_route(kind: BuildingKind) -> bool {
    matches!(kind, BuildingKind::Pallet | BuildingKind::Dock | BuildingKind::LumberCamp | BuildingKind::MiningCamp | BuildingKind::TownCenter)
}

/// Is `p` in the area around a route end at `end`?
pub fn in_area(end: Vec3, p: Vec3) -> bool {
    let d = Vec3::new(p.x - end.x, 0.0, p.z - end.z);
    d.length() <= AREA_RADIUS
}

/// A finished, owned store building that routes can use: (position, is a dock).
fn endpoint(world: &mut World, player: PlayerId, id: NetId) -> Option<(Vec3, bool)> {
    let mut q = world.query::<(&NetId, &Building, &Owner, &Position, Option<&crate::transport::Dock>, Has<Store>)>();
    q.iter(world)
        .find(|(n, b, o, _, _, store)| **n == id && o.0 == player && b.complete && *store && can_route(b.kind))
        .map(|(_, _, _, p, dock, _)| (p.0, dock.is_some()))
}

/// Command handler: start (or re-aim) the route from store `from` to store `to`, or stop it
/// (`to: None`). Re-aiming keeps the goods and caps.
pub fn set_route(world: &mut World, player: PlayerId, from: NetId, to: Option<NetId>) -> Outcome {
    let Some(e) = find_entity(world, from) else { return refuse(RefusalCode::NotFound, "That store isn't there any more") };
    if endpoint(world, player, from).is_none() {
        return refuse(RefusalCode::Invalid, "Routes run from one of your finished stores");
    }
    let Some(to) = to else {
        world.entity_mut(e).remove::<Route>();
        return Ok(());
    };
    if to == from {
        return refuse(RefusalCode::Invalid, "A route goes to another store");
    }
    if endpoint(world, player, to).is_none() {
        return refuse(RefusalCode::Invalid, "Routes run to one of your finished stores");
    }
    match world.get_mut::<Route>(e) {
        Some(mut r) => r.to = to,
        None => {
            world.entity_mut(e).insert(Route::new(to));
        }
    }
    Ok(())
}

/// Command handler: set how much of `resource` the route from `from` keeps at its far end.
pub fn set_cap(world: &mut World, player: PlayerId, from: NetId, resource: ResourceId, cap: u32) -> Outcome {
    let Some(e) = find_entity(world, from) else { return refuse(RefusalCode::NotFound, "That store isn't there any more") };
    if world.get::<Owner>(e).is_none_or(|o| o.0 != player) {
        return refuse(RefusalCode::NotYours, "That isn't yours");
    }
    let Some(i) = ALL.iter().position(|(r, _)| *r == resource) else { return refuse(RefusalCode::Invalid, "No such goods") };
    let Some(mut route) = world.get_mut::<Route>(e) else { return refuse(RefusalCode::NotFound, "No route runs from there") };
    route.caps.resize(ALL.len(), 0);
    route.caps[i] = cap;
    Ok(())
}

fn find_entity(world: &mut World, id: NetId) -> Option<Entity> {
    let mut q = world.query::<(Entity, &NetId)>();
    q.iter(world).find(|(_, n)| **n == id).map(|(e, _)| e)
}

/// Routes are gone when either end is: drop the ones whose far end no longer exists.
pub fn drop_broken_routes(mut commands: Commands, routes: Query<(Entity, &Route)>, stores: Query<&NetId, With<Store>>) {
    for (e, r) in &routes {
        if !stores.iter().any(|n| *n == r.to) {
            commands.entity(e).remove::<Route>();
        }
    }
}
