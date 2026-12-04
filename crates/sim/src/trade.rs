//! Trading posts: travelling merchants buy and sell goods for gold at any finished trading
//! post, on the spot (no hauling). Every trade is for one gold (metal bars: a pack of them for
//! several). Selling the same good again
//! and again makes merchants want more of it per gold; buying it makes them give less. Prices
//! drift back to normal over time.

use bevy_ecs::prelude::*;
use vs_core::{App, NetId, Plugin, Position, Time};
use vs_economy::ResourceId;

use crate::SimSet;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::buildings::{Building, BuildingKind};
use crate::resources::{BARS, FOOD, GOLD, IRON, STONE, Stockpile, WOOD};
use crate::storage::Store;

/// Goods merchants deal in: how many they want and how many they give for one trade, at normal
/// prices, and the gold a trade is for.
pub const GOODS: [(ResourceId, u32, u32, u32); 5] = [(WOOD, 8, 5, 1), (STONE, 8, 5, 1), (FOOD, 5, 3, 1), (IRON, 3, 2, 1), (BARS, 5, 3, 15)];

/// Each recent trade in a good moves its price this many percent.
const STEP_PERCENT: u32 = 12;
/// Prices go no further than this many steps from normal.
const MAX_STEPS: u32 = 15;
/// One step of price pressure wears off every this many seconds, per good and side.
const RECOVER_SECS: u32 = 15;

/// Recent trading per good (in [`GOODS`] order): how much it's been sold and bought lately.
#[derive(Resource, Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Market {
    #[serde(with = "per_good")]
    pub sold: [u32; GOODS.len()],
    #[serde(with = "per_good")]
    pub bought: [u32; GOODS.len()],
}

/// A count per good, stored as a list: saves from before a good was added have fewer (the
/// missing ones are 0).
mod per_good {
    use super::GOODS;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &[u32; GOODS.len()], s: S) -> Result<S::Ok, S::Error> {
        v.as_slice().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u32; GOODS.len()], D::Error> {
        let list = Vec::<u32>::deserialize(d)?;
        let mut out = [0; GOODS.len()];
        for (o, v) in out.iter_mut().zip(list) {
            *o = v;
        }
        Ok(out)
    }
}

impl Market {
    /// Goods asked for a trade's gold when selling good `i` now.
    pub fn sell_amount(&self, i: usize) -> u32 {
        let base = GOODS[i].1;
        (base * (100 + STEP_PERCENT * self.sold[i])).div_ceil(100)
    }

    /// Goods given for a trade's gold when buying good `i` now (at least one).
    pub fn buy_amount(&self, i: usize) -> u32 {
        let base = GOODS[i].2;
        (base * 100 / (100 + STEP_PERCENT * self.bought[i])).max(1)
    }
}

pub struct TradePlugin;

impl Plugin for TradePlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<Market>();
        app.fixed.add_systems(recover_prices.in_set(SimSet::Cleanup));
    }
}

fn recover_prices(time: Res<Time>, mut market: ResMut<Market>) {
    let every = (RECOVER_SECS as f32 * crate::FIXED_HZ) as u64;
    if !time.tick.is_multiple_of(every) {
        return;
    }
    let m = &mut *market;
    for v in m.sold.iter_mut().chain(m.bought.iter_mut()) {
        *v = v.saturating_sub(1);
    }
}

/// Command handler: one trade of good `resource` for its gold (`buy`: gold for goods).
/// Needs a finished trading post with that id; refused if the goods (or gold) aren't there.
pub fn trade(world: &mut World, player: PlayerId, post: NetId, resource: ResourceId, buy: bool) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    let Some(i) = GOODS.iter().position(|g| g.0 == resource) else { return refuse(RefusalCode::Invalid, "The trading post doesn't deal in that") };
    let at = {
        let mut q = world.query::<(&NetId, &Building, &Position)>();
        q.iter(world).find(|(n, b, _)| **n == post && b.kind == BuildingKind::TradingPost && b.complete).map(|(.., p)| p.0)
    };
    let Some(at) = at else { return refuse(RefusalCode::Busy, "The trading post isn't finished") };
    let market = world.resource::<Market>().clone();
    let gold = GOODS[i].3;
    let (give, give_n, get, get_n) = if buy { (GOLD, gold, resource, market.buy_amount(i)) } else { (resource, market.sell_amount(i), GOLD, gold) };
    if world.resource::<PerPlayer<Stockpile>>()[player].0.get(give) < give_n || !take_from_stores(world, player, give, give_n) {
        return refuse(RefusalCode::NotEnough, format!("Not enough {}: needs {give_n}", crate::resources::name(give).to_lowercase()));
    }
    world.resource_mut::<PerPlayer<Stockpile>>()[player].0.take(give, give_n);
    // Into the stores nearest the post; what doesn't fit goes to the keep's cellar.
    let left = crate::storage::deposit_near(world, player, at, get, get_n);
    world.resource_mut::<PerPlayer<Stockpile>>()[player].0.add(get, get_n - left);
    if left > 0 {
        crate::storage::add_to_keep_of(world, player, get, left);
    }
    let mut m = world.resource_mut::<Market>();
    let side = if buy { &mut m.bought[i] } else { &mut m.sold[i] };
    *side = (*side + 1).min(MAX_STEPS);
    Ok(())
}

/// Take `n` of `r` out of storage: the keep's cellar first, then other stores in id order.
/// Takes nothing (and returns false) if there isn't that much.
pub(crate) fn take_from_stores(world: &mut World, player: PlayerId, r: ResourceId, n: u32) -> bool {
    let mut q = world.query::<(&mut Store, &NetId, Has<crate::keep::KeepBuilding>, &Owner)>();
    let mut stores: Vec<_> = q.iter_mut(world).filter(|(.., o)| o.0 == player).map(|(s, id, keep, _)| (s, id, keep)).collect();
    if stores.iter().map(|(s, ..)| s.items.get(r)).sum::<u32>() < n {
        return false;
    }
    stores.sort_by_key(|(_, id, keep)| (!*keep, **id));
    let mut left = n;
    for (mut s, ..) in stores {
        left -= s.take(r, left);
        if left == 0 {
            break;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_worsen_with_repeat_trades_and_never_give_nothing() {
        let mut m = Market::default();
        assert_eq!((m.sell_amount(0), m.buy_amount(0)), (8, 5));
        m.sold[0] = 5;
        m.bought[0] = 5;
        assert_eq!(m.sell_amount(0), 13); // 8 × 1.6, rounded up
        assert_eq!(m.buy_amount(0), 3); // 5 / 1.6, rounded down
        m.bought[3] = MAX_STEPS;
        assert_eq!(m.buy_amount(3), 1);
    }
}
