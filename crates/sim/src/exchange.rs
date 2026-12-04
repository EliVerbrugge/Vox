//! Goods between players: gifts, and trade offers ("my X for your Y"). An offer holds the goods
//! it gives out of the offerer's storage until it's accepted (they go to the other player, whose
//! side comes back), declined, cancelled or runs out (they go back). Everything happens through
//! commands, so every client agrees; offers are saved, so held goods survive a reload.

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin, Time};
use vs_economy::ResourceId;

use crate::commands::{Outcome, RefusalCode, refuse};
use crate::SimSet;
use crate::players::{PerPlayer, PlayerId};
use crate::resources::Stockpile;

/// How long an offer stands before it lapses (seconds).
pub const OFFER_SECS: u32 = 120;
/// Most offers a player can have open at once.
pub const MAX_OPEN_OFFERS: usize = 4;

/// An open trade offer: `from` gives `give` (already held back) for `want` from `to`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Offer {
    pub id: u32,
    pub from: PlayerId,
    pub to: PlayerId,
    pub give: (ResourceId, u32),
    pub want: (ResourceId, u32),
    /// The tick it lapses at.
    pub until: u64,
}

/// Every open offer, oldest first.
#[derive(Resource, Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Offers {
    pub next_id: u32,
    pub open: Vec<Offer>,
}

pub struct ExchangePlugin;

impl Plugin for ExchangePlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<Offers>();
        app.fixed.add_systems(lapse_offers.in_set(SimSet::Cleanup));
    }
}

/// A player in the game who can still take part (their keep stands).
fn active(world: &World, p: PlayerId) -> bool {
    world.resource::<PerPlayer<crate::keep::Keep>>().get(p).is_some_and(|k| !k.destroyed())
}

/// Take `n` of `r` from `player`'s storage (what they can spend, and physically there).
fn take(world: &mut World, player: PlayerId, r: ResourceId, n: u32) -> bool {
    if world.resource::<PerPlayer<Stockpile>>()[player].0.get(r) < n || !crate::trade::take_from_stores(world, player, r, n) {
        return false;
    }
    world.resource_mut::<PerPlayer<Stockpile>>()[player].0.take(r, n);
    true
}

/// Command handler: give `amount` of `resource` to player `to`, at once (into their keep).
pub fn gift(world: &mut World, from: PlayerId, to: PlayerId, resource: ResourceId, amount: u32) -> Outcome {
    if from == to || amount == 0 {
        return refuse(RefusalCode::Invalid, "Give something to someone else");
    }
    if !active(world, from) || !active(world, to) {
        return refuse(RefusalCode::NotFound, "They're out of the game");
    }
    if !take(world, from, resource, amount) {
        return not_enough(resource);
    }
    crate::storage::add_to_keep_of(world, to, resource, amount);
    Ok(())
}

fn not_enough(r: ResourceId) -> Outcome {
    refuse(RefusalCode::NotEnough, format!("Not enough {}", crate::resources::name(r).to_lowercase()))
}

/// Command handler: offer `give` for `want` to player `to`. The goods given are held back now.
pub fn offer(world: &mut World, from: PlayerId, to: PlayerId, give: (ResourceId, u32), want: (ResourceId, u32)) -> Outcome {
    let open = world.resource::<Offers>().open.iter().filter(|o| o.from == from).count();
    if from == to || give.1 == 0 || want.1 == 0 {
        return refuse(RefusalCode::Invalid, "Offer something for something, to someone else");
    }
    if open >= MAX_OPEN_OFFERS {
        return refuse(RefusalCode::NoRoom, format!("At most {MAX_OPEN_OFFERS} offers open at once"));
    }
    if !active(world, from) || !active(world, to) {
        return refuse(RefusalCode::NotFound, "They're out of the game");
    }
    if !take(world, from, give.0, give.1) {
        return not_enough(give.0);
    }
    let until = world.resource::<Time>().tick + (OFFER_SECS as f32 * crate::FIXED_HZ) as u64;
    let mut offers = world.resource_mut::<Offers>();
    let id = offers.next_id;
    offers.next_id += 1;
    offers.open.push(Offer { id, from, to, give, want, until });
    Ok(())
}

/// Command handler: the player an offer was made to takes it, if they have what it asks for.
pub fn accept(world: &mut World, player: PlayerId, id: u32) -> Outcome {
    let Some(o) = world.resource::<Offers>().open.iter().find(|o| o.id == id && o.to == player).cloned() else { return refuse(RefusalCode::NotFound, "That offer is gone") };
    if !active(world, o.from) {
        return refuse(RefusalCode::NotFound, "They're out of the game");
    }
    if !take(world, player, o.want.0, o.want.1) {
        return not_enough(o.want.0);
    }
    world.resource_mut::<Offers>().open.retain(|x| x.id != id);
    crate::storage::add_to_keep_of(world, player, o.give.0, o.give.1);
    crate::storage::add_to_keep_of(world, o.from, o.want.0, o.want.1);
    Ok(())
}

/// Command handler: the offerer withdraws an offer, or the player it was made to turns it down:
/// the held goods go back.
pub fn withdraw(world: &mut World, player: PlayerId, id: u32) -> Outcome {
    let Some(o) = world.resource::<Offers>().open.iter().find(|o| o.id == id && (o.from == player || o.to == player)).cloned() else { return refuse(RefusalCode::NotFound, "That offer is gone") };
    world.resource_mut::<Offers>().open.retain(|x| x.id != id);
    crate::storage::add_to_keep_of(world, o.from, o.give.0, o.give.1);
    Ok(())
}

/// Offers that ran out (or whose player is out of the game) give their goods back.
fn lapse_offers(world: &mut World) {
    let tick = world.resource::<Time>().tick;
    let out = |world: &World, p: PlayerId| !active(world, p);
    let lapsed: Vec<Offer> = world.resource::<Offers>().open.iter().filter(|o| tick >= o.until || out(world, o.from) || out(world, o.to)).cloned().collect();
    if lapsed.is_empty() {
        return;
    }
    world.resource_mut::<Offers>().open.retain(|o| !lapsed.iter().any(|l| l.id == o.id));
    for o in lapsed {
        crate::storage::add_to_keep_of(world, o.from, o.give.0, o.give.1);
    }
}
