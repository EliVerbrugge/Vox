//! The game's resource types and the shared stockpile.

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};
use vs_economy::{ResourceId, Stock};

pub const STONE: ResourceId = ResourceId(0);
pub const WOOD: ResourceId = ResourceId(1);
pub const IRON: ResourceId = ResourceId(2);
pub const GOLD: ResourceId = ResourceId(3);
pub const FOOD: ResourceId = ResourceId(4);

pub const ALL: [(ResourceId, &str); 5] = [(STONE, "Stone"), (WOOD, "Wood"), (IRON, "Iron"), (GOLD, "Gold"), (FOOD, "Food")];

pub fn name(r: ResourceId) -> &'static str {
    ALL.iter().find(|(id, _)| *id == r).map_or("?", |(_, n)| n)
}

/// Resources delivered to drop-off buildings.
#[derive(Resource, Debug, Default)]
pub struct Stockpile(pub Stock);

pub struct ResourcesPlugin;

impl Plugin for ResourcesPlugin {
    fn build(&self, app: &mut App) {
        let mut stock = Stock::default();
        stock.add(STONE, 30);
        stock.add(WOOD, 40);
        stock.add(FOOD, 40);
        app.world.insert_resource(Stockpile(stock));
    }
}
