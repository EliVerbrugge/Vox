//! How many workers and soldiers there may be: the keep has room for [`KEEP_ROOM`], and each
//! finished house for [`HOUSE_ROOM`] more. Training and recruiting stop at the cap (units
//! already waiting to be trained count too).

use bevy_ecs::prelude::*;

use crate::buildings::{Building, BuildingKind};
use crate::players::{Owner, PlayerId};
use crate::storage::{Demand, DemandAction};

/// Units the keep has room for.
pub const KEEP_ROOM: u32 = 10;
/// Units each finished house adds room for.
pub const HOUSE_ROOM: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Population {
    /// Workers and soldiers there are.
    pub units: u32,
    /// Waiting to be trained or recruited (their goods are on the way).
    pub queued: u32,
    pub cap: u32,
}

impl Population {
    /// Room for one more (counting those on the way)?
    pub fn has_room(&self) -> bool {
        self.units + self.queued < self.cap
    }
}

/// The cap with this many finished houses.
pub fn cap(houses: usize) -> u32 {
    KEEP_ROOM + HOUSE_ROOM * houses as u32
}

/// Counts from what a system can see (the HUD uses this).
pub fn count<'a>(units: usize, buildings: impl Iterator<Item = &'a Building>, demands: impl Iterator<Item = &'a Demand>) -> Population {
    // An upgraded house counts twice.
    // An upgraded house counts twice, a town center as two houses.
    let houses = buildings
        .filter(|b| b.complete)
        .map(|b| match b.kind {
            BuildingKind::House => 1 + usize::from(b.upgraded),
            BuildingKind::TownCenter => 2,
            _ => 0,
        })
        .sum();
    let queued = demands.filter(|d| matches!(d.action, DemandAction::TrainWorker | DemandAction::RecruitSoldier | DemandAction::TrainAt(_) | DemandAction::RecruitAt(_) | DemandAction::RecruitArcher(_) | DemandAction::Train { .. })).count();
    Population { units: units as u32, queued: queued as u32, cap: cap(houses) }
}

/// The population of a game right now.
pub fn of(world: &mut World, player: PlayerId) -> Population {
    let units = world.query_filtered::<&Owner, Or<(With<crate::workers::Worker>, With<crate::military::Soldier>)>>().iter(world).filter(|o| o.0 == player).count();
    let mut b = world.query::<(&Building, &Owner)>();
    let mut d = world.query::<(&Demand, &Owner)>();
    count(units, b.iter(world).filter(|(_, o)| o.0 == player).map(|(b, _)| b), d.iter(world).filter(|(_, o)| o.0 == player).map(|(d, _)| d))
}

/// Room for one more unit (refused when the houses are full).
pub fn room(world: &mut World, player: PlayerId) -> crate::commands::Outcome {
    let pop = of(world, player);
    if pop.has_room() {
        Ok(())
    } else {
        crate::commands::refuse(crate::commands::RefusalCode::NoRoom, format!("No room for anyone else ({} of {}): build houses", pop.units + pop.queued, pop.cap))
    }
}
