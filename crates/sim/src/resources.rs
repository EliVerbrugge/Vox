//! The game's resource types and the shared stockpile.

use vs_core::{App, Plugin};
use vs_economy::{ResourceId, Stock};

pub const STONE: ResourceId = ResourceId(0);
pub const WOOD: ResourceId = ResourceId(1);
pub const IRON: ResourceId = ResourceId(2);
pub const GOLD: ResourceId = ResourceId(3);
pub const FOOD: ResourceId = ResourceId(4);
/// Metal bars, forged from iron at a blacksmith (keep level 4).
pub const BARS: ResourceId = ResourceId(5);

/// Every resource. (New ones go last: saves list amounts in this order.)
pub const ALL: [(ResourceId, &str); 6] = [(STONE, "Stone"), (WOOD, "Wood"), (IRON, "Iron"), (GOLD, "Gold"), (FOOD, "Food"), (BARS, "Bars")];

pub fn name(r: ResourceId) -> &'static str {
    ALL.iter().find(|(id, _)| *id == r).map_or("?", |(_, n)| n)
}

/// A player's resources (in `PerPlayer<Stockpile>`): what can be spent, and everything produced.
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Stockpile(pub Stock, pub Produced);

/// Everything ever delivered (for end-of-game stats).
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Produced(Stock);

impl Produced {
    pub fn get(&self, r: ResourceId) -> u32 {
        self.0.get(r)
    }
}

impl Stockpile {
    /// Saved amounts (stock, produced) per resource, in [`ALL`] order.
    pub fn amounts(&self) -> (Vec<u32>, Vec<u32>) {
        (ALL.iter().map(|(r, _)| self.0.get(*r)).collect(), ALL.iter().map(|(r, _)| self.1.get(*r)).collect())
    }

    /// Restore amounts saved by [`Stockpile::amounts`].
    pub fn restore(stock: &[u32], produced: &[u32]) -> Self {
        let (mut s, mut p) = (Stock::default(), Stock::default());
        for (i, (r, _)) in ALL.iter().enumerate() {
            s.add(*r, stock.get(i).copied().unwrap_or(0));
            p.add(*r, produced.get(i).copied().unwrap_or(0));
        }
        Self(s, Produced(p))
    }

    /// Goods gathered (dug, chopped, harvested): counts toward the end-of-game totals.
    pub fn record_gathered(&mut self, r: ResourceId, n: u32) {
        self.1.0.add(r, n);
    }

    /// Goods arrive straight into the stock (tests, old saves): counts as produced too.
    pub fn deposit(&mut self, r: ResourceId, n: u32) {
        self.0.add(r, n);
        self.1.0.add(r, n);
    }
}

pub struct ResourcesPlugin;

impl Plugin for ResourcesPlugin {
    fn build(&self, app: &mut App) {
        let times = app.world.get_resource::<crate::maps::GameConfig>().map_or(1, |c| c.start.goods_times.max(1) as u32);
        let mut stock = Stock::default();
        stock.add(STONE, 30 * times);
        stock.add(WOOD, 40 * times);
        stock.add(FOOD, 40 * times);
        let n = crate::players::count(&app.world);
        app.world.insert_resource(crate::players::PerPlayer((0..n).map(|_| Stockpile(stock.clone(), Produced::default())).collect()));
    }
}
