//! Trading posts: travelling merchants buy and sell goods for gold at any finished trading
//! post, on the spot (no hauling). Every trade is for one gold. Selling the same good again
//! and again makes merchants want more of it per gold; buying it makes them give less. Prices
//! drift back to normal over time.

use bevy_ecs::prelude::*;
use vs_core::{App, NetId, Plugin, Position, Time};
use vs_economy::ResourceId;

use crate::SimSet;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::buildings::{Building, BuildingKind};
use crate::resources::{FOOD, GOLD, IRON, STONE, Stockpile, WOOD};
use crate::storage::Store;

/// Goods merchants deal in: how many they want for one gold, and how many they give for one,
/// at normal prices.
pub const GOODS: [(ResourceId, u32, u32); 4] = [(WOOD, 8, 5), (STONE, 8, 5), (FOOD, 5, 3), (IRON, 3, 2)];

/// Each recent trade in a good moves its price this many percent.
const STEP_PERCENT: u32 = 12;
/// Prices go no further than this many steps from normal.
const MAX_STEPS: u32 = 15;
/// One step of price pressure wears off every this many seconds, per good and side.
const RECOVER_SECS: u32 = 15;

/// Recent trading per good (in [`GOODS`] order): how much it's been sold and bought lately.
#[derive(Resource, Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Market {
    pub sold: [u32; GOODS.len()],
    pub bought: [u32; GOODS.len()],
}

impl Market {
    /// Goods asked for one gold when selling good `i` now.
    pub fn sell_amount(&self, i: usize) -> u32 {
        let base = GOODS[i].1;
        (base * (100 + STEP_PERCENT * self.sold[i])).div_ceil(100)
    }

    /// Goods given for one gold when buying good `i` now (at least one).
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

/// Command handler: one trade of good `resource` for one gold (`buy`: gold for goods).
/// Needs a finished trading post with that id; refused if the goods (or gold) aren't there.
pub fn trade(world: &mut World, player: PlayerId, post: NetId, resource: ResourceId, buy: bool) {
    let Some(i) = GOODS.iter().position(|g| g.0 == resource) else { return };
    let at = {
        let mut q = world.query::<(&NetId, &Building, &Position)>();
        q.iter(world).find(|(n, b, _)| **n == post && b.kind == BuildingKind::TradingPost && b.complete).map(|(.., p)| p.0)
    };
    let Some(at) = at else { return };
    let market = world.resource::<Market>().clone();
    let (give, give_n, get, get_n) = if buy { (GOLD, 1, resource, market.buy_amount(i)) } else { (resource, market.sell_amount(i), GOLD, 1) };
    if world.resource::<PerPlayer<Stockpile>>()[player].0.get(give) < give_n || !take_from_stores(world, player, give, give_n) {
        return;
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
