//! The blacksmith (keep level 4): workers assigned to it forge metal bars from iron, burning
//! wood in the forge.
//!
//! The player sets how many smiths work there (0 to [`MAX_SMITHS`], buttons on its card). While
//! it has smiths it orders iron and wood a batch at a time (workers carry them over like any
//! other demand), and posts one forging job per smith into its own order, with that many workers
//! reserved on it. Each job turns one bar's worth of iron and wood into a bar, kept in the
//! blacksmith's own store (counted in the stockpile, fetched from there when bars are spent;
//! carts take them home).

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec3, Vec3};
use vs_core::{App, NetId, Plugin, Time};
use vs_economy::Cost;

use crate::SimSet;
use crate::buildings::{Building, BuildingKind};
use crate::orders::Orders;
use crate::players::{Owner, PerPlayer};
use crate::resources::{BARS, IRON, WOOD};
use crate::storage::{DemandAction, Store};
use crate::workers::{Jobs, WorkJob};

/// Iron and wood that go into one bar.
pub const BAR_IRON: u32 = 2;
pub const BAR_WOOD: u32 = 1;
/// Bars' worth of iron and wood ordered at a time.
pub const BATCH: u32 = 5;
/// Seconds of a smith's work per bar.
pub const FORGE_SECS: f32 = 8.0;
pub const MAX_SMITHS: u8 = 3;
/// Bars the blacksmith keeps before its smiths stop (carts and spending take them away).
pub const FORGE_CAPACITY: u32 = 60;
/// The forge looks for work this often (ticks).
const CHECK_EVERY: u64 = 10;

/// A finished blacksmith.
#[derive(Component, Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Forge {
    /// Smiths the player wants working here.
    pub assigned: u8,
    /// Bars' worth of iron and wood on hand.
    pub ore: u32,
    /// A batch of iron and wood has been ordered and is on its way.
    pub ordered: bool,
    /// The order its forging jobs go into (0 until it first has work).
    pub order: u32,
}

/// What a batch of bars needs brought to the forge.
pub fn batch_cost() -> Cost {
    Cost::of(&[(IRON, BATCH * BAR_IRON), (WOOD, BATCH * BAR_WOOD)])
}

/// The blacksmith's own store: bars only.
pub fn forge_store(half_extent: f32) -> Store {
    Store::multi(crate::buildings::resource_mask(&[BARS]), FORGE_CAPACITY, half_extent)
}

/// Where a smith stands: the open floor in the middle of the footprint.
pub fn anvil(origin: IVec3) -> IVec3 {
    origin + IVec3::new(1, 0, 1)
}

pub struct ForgePlugin;

impl Plugin for ForgePlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems(run_forges.in_set(SimSet::Act).before(crate::workers::worker_ai));
    }
}

/// Command handler: `count` smiths at the blacksmith with this id (at most [`MAX_SMITHS`]).
pub fn set_smiths(world: &mut World, building: NetId, count: u8) -> crate::commands::Outcome {
    let mut q = world.query::<(&NetId, &mut Forge)>();
    let Some((_, mut f)) = q.iter_mut(world).find(|(n, _)| **n == building) else { return crate::commands::refuse(crate::commands::RefusalCode::Invalid, "Smiths work at a blacksmith") };
    f.assigned = count.min(MAX_SMITHS);
    Ok(())
}

/// Command handler: one more (`delta` > 0) or one fewer smith at the blacksmith with this id.
pub fn adjust_smiths(world: &mut World, building: NetId, delta: i8) -> crate::commands::Outcome {
    let mut q = world.query::<(&NetId, &mut Forge)>();
    let Some((_, mut f)) = q.iter_mut(world).find(|(n, _)| **n == building) else { return crate::commands::refuse(crate::commands::RefusalCode::Invalid, "Smiths work at a blacksmith") };
    f.assigned = (f.assigned as i16 + delta as i16).clamp(0, MAX_SMITHS as i16) as u8;
    Ok(())
}

/// A batch of iron and wood reached the blacksmith with this id.
pub fn batch_delivered(world: &mut World, building: NetId) {
    let mut q = world.query::<(&NetId, &mut Forge)>();
    if let Some((_, mut f)) = q.iter_mut(world).find(|(n, _)| **n == building) {
        f.ore += BATCH;
        f.ordered = false;
    }
}

fn run_forges(
    time: Res<Time>,
    mut commands: Commands,
    mut all_jobs: ResMut<PerPlayer<Jobs>>,
    mut all_orders: ResMut<PerPlayer<Orders>>,
    mut forges: Query<(&Building, &mut Forge, &Store, &NetId, &Owner)>,
) {
    if !time.tick.is_multiple_of(CHECK_EVERY) {
        return;
    }
    for (b, mut f, store, id, owner) in &mut forges {
        let player = owner.0;
        let (Some(jobs), Some(orders)) = (all_jobs.get_mut(player), all_orders.get_mut(player)) else { continue };
        if !b.complete || b.kind != BuildingKind::Blacksmith {
            continue;
        }
        let origin = b.origin;
        // Order the next batch while the last one is still being worked (one batch ahead).
        if f.assigned > 0 && !f.ordered && f.ore < BATCH {
            f.ordered = true;
            let (id, site, radius) = (*id, origin + IVec3::new(1, 0, 1), b.kind.footprint().max_element() / 2 + 1);
            commands.queue(move |world: &mut World| {
                // Not affordable yet: try again on a later check.
                if !crate::storage::request(world, player, &batch_cost(), site, radius, DemandAction::Smelt(id.0)) {
                    let mut q = world.query::<(&NetId, &mut Forge)>();
                    if let Some((_, mut f)) = q.iter_mut(world).find(|(n, _)| **n == id) {
                        f.ordered = false;
                    }
                }
            });
        }
        // One forging job per smith while there's iron for it and room for the bars.
        let room = store.space_for(BARS) > 0;
        let want = if room { (f.assigned as u32).min(f.ore) } else { 0 };
        let mine = |j: &WorkJob| *j == WorkJob::Smith(origin);
        let posted = jobs.board.iter().filter(|(_, j)| mine(&j.data)).count() as u32;
        if posted > want {
            // Fewer smiths now: drop the jobs nobody has started.
            let mut extra = posted - want;
            jobs.board.retain_jobs(|j| {
                if extra > 0 && mine(&j.data) && j.claimed_by.is_none() {
                    extra -= 1;
                    return false;
                }
                true
            });
        } else if posted < want {
            if f.order == 0 || orders.get(f.order).is_none() {
                let order = if f.order == 0 { orders.create("Forge bars", 0) } else { f.order };
                orders.ensure(order, "Forge bars", 0);
                f.order = order;
            }
            for _ in posted..want {
                jobs.board.post_in(f.order, WorkJob::Smith(origin), anvil(origin).as_vec3() + Vec3::splat(0.5));
            }
        }
        // Keep its smiths reserved on it.
        if f.order != 0 && orders.get(f.order).is_some_and(|o| o.reserved != f.assigned as u32) {
            orders.assign(f.order, f.assigned as u32);
        }
    }
}
