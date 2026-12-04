//! Dynamite: charges placed against the ground or a wall, then set off together. A charge is
//! made by workers: placing one is an order for its iron and wood to be carried there, and it
//! can go off once they're in (armed). After a short
//! fuse each blows a ball of blocks out of the world (not the keep, nor anything unbreakable)
//! and hurts everyone near it, friend or foe, and any keep it's next to.

use bevy_ecs::prelude::*;
use vs_combat::Health;
use vs_core::glam::{IVec3, Vec3};
use vs_core::{App, NetId, Plugin, Position, Time};
use vs_economy::Cost;
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};

use crate::SimSet;
use crate::effects::Effects;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::resources::{IRON, WOOD};

/// A placed charge. `fuse`: seconds until it goes off, once lit.
#[derive(Component, Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Charge {
    /// The cell it sits in.
    pub at: IVec3,
    pub fuse: Option<f32>,
    /// Its iron and wood have been brought: it can be set off.
    pub armed: bool,
}

/// What a charge costs.
pub fn charge_cost() -> Cost {
    Cost::of(&[(IRON, 2), (WOOD, 4)])
}
/// Most charges a player can have placed at once.
pub const MAX_CHARGES: usize = 16;
/// Seconds from lighting to the bang.
pub const FUSE_SECS: f32 = 3.0;
/// Blocks within this distance of a charge are blown away.
pub const BLAST_RADIUS: f32 = 5.2;
/// Units within this distance are hurt, most at the middle.
pub const HURT_RADIUS: f32 = 7.0;
/// Damage at the middle of the blast (units; keeps take it as it is).
pub const BLAST_DAMAGE: f32 = 40.0;

pub struct DynamitePlugin;

impl Plugin for DynamitePlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems(burn_fuses.in_set(SimSet::Act));
    }
}

/// Command handler: plan a charge in the empty cell `at` (against something solid), if
/// affordable: workers bring its iron and wood (an order like any other), then it's armed.
pub fn place(world: &mut World, player: PlayerId, at: IVec3) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    let placed = {
        let mut q = world.query::<(&Charge, &Owner)>();
        if q.iter(world).filter(|(_, o)| o.0 == player).count() >= MAX_CHARGES {
            return refuse(RefusalCode::NoRoom, format!("At most {MAX_CHARGES} charges at once: detonate some first"));
        }
        if q.iter(world).any(|(c, _)| c.at == at) {
            return refuse(RefusalCode::Busy, "A charge is already there");
        }
        let (vw, reg) = (world.resource::<VoxelWorld>(), world.resource::<BlockRegistry>());
        let empty = |p: IVec3| {
            let b = vw.get(p);
            !reg.is_solid(b) && !reg.is_liquid(b)
        };
        let against = [IVec3::NEG_Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y].iter().any(|&d| reg.is_solid(vw.get(at + d)));
        empty(at) && against
    };
    if !placed {
        return refuse(RefusalCode::Blocked, "Charges go in an empty cell, against something solid");
    }
    let cost = charge_cost();
    crate::storage::afford(world, player, &cost)?;
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    // (The goods are set aside now and carried to the spot.)
    if !crate::storage::request(world, player, &cost, at, 1, crate::storage::DemandAction::ArmCharge(id.0)) {
        return refuse(RefusalCode::NotEnough, "Not enough goods for a charge");
    }
    spawn_charge(world, player, id, Charge { at, fuse: None, armed: false });
    Ok(())
}

/// Its goods arrived: the charge with this id can be set off.
pub fn arm(world: &mut World, id: NetId) {
    let mut q = world.query::<(&mut Charge, &NetId)>();
    if let Some((mut c, _)) = q.iter_mut(world).find(|(_, n)| **n == id) {
        c.armed = true;
    }
}

/// A charge in the world (placed, or restored from a save game).
pub(crate) fn spawn_charge(world: &mut World, owner: PlayerId, id: NetId, charge: Charge) {
    world.spawn((charge, id, Owner(owner), Position(charge.at.as_vec3() + Vec3::splat(0.5))));
}

/// Command handler: light every armed charge the player has.
pub fn detonate(world: &mut World, player: PlayerId) {
    let mut q = world.query::<(&mut Charge, &Owner)>();
    for (mut c, o) in q.iter_mut(world) {
        if o.0 == player && c.armed && c.fuse.is_none() {
            c.fuse = Some(FUSE_SECS);
        }
    }
}

/// Lit fuses burn down; charges whose fuse is out go off, in NetId order.
#[allow(clippy::type_complexity)]
fn burn_fuses(
    mut commands: Commands,
    time: Res<Time>,
    mut world: ResMut<VoxelWorld>,
    reg: Res<BlockRegistry>,
    mut damage: ResMut<crate::enemy::BlockDamage>,
    mut keeps: ResMut<PerPlayer<crate::keep::Keep>>,
    mut fx: ResMut<Effects>,
    mut charges: Query<(Entity, &mut Charge, &NetId)>,
    mut units: Query<(&Position, &mut Health)>,
) {
    let dt = time.fixed_dt;
    let mut bangs: Vec<(NetId, Entity, IVec3)> = Vec::new();
    for (e, mut c, id) in &mut charges {
        if let Some(f) = c.fuse.as_mut() {
            *f -= dt;
            if *f <= 0.0 {
                bangs.push((*id, e, c.at));
            }
        }
    }
    bangs.sort_by_key(|(id, ..)| *id);
    for (_, e, at) in bangs {
        commands.entity(e).despawn();
        let middle = at.as_vec3() + Vec3::splat(0.5);
        // The ball of blocks, in a fixed order.
        let r = BLAST_RADIUS.ceil() as i32;
        for y in -r..=r {
            for z in -r..=r {
                for x in -r..=r {
                    let d = IVec3::new(x, y, z);
                    if d.as_vec3().length() > BLAST_RADIUS {
                        continue;
                    }
                    let p = at + d;
                    let b = world.get(p);
                    if b == BlockId::AIR || reg.is_liquid(b) || reg.get(b).hardness == 0 {
                        continue;
                    }
                    world.set(p, BlockId::AIR);
                    damage.clear(p);
                }
            }
        }
        // Everyone close by, friend or foe, hurt by how close they were.
        for (pos, mut h) in &mut units {
            let d = pos.0.distance(middle);
            if d < HURT_RADIUS {
                h.damage(BLAST_DAMAGE * (1.0 - d / HURT_RADIUS));
            }
        }
        for (_, k) in keeps.iter_mut() {
            let d = k.distance_xz(middle);
            if d < HURT_RADIUS && (middle.y - k.base.y as f32).abs() < k.height as f32 + 4.0 {
                k.hp = (k.hp - BLAST_DAMAGE * (1.0 - d / HURT_RADIUS)).max(0.0);
            }
        }
        for i in 0..6 {
            let off = Vec3::new([1.0, -1.0, 0.0, 0.0, 0.6, -0.6][i], 0.4 + 0.3 * i as f32, [0.0, 0.0, 1.0, -1.0, 0.6, -0.6][i]);
            fx.poof(middle + off, [1.0, 0.55 + 0.07 * i as f32, 0.2, 1.0]);
        }
        fx.poof(middle + Vec3::Y, [0.35, 0.33, 0.32, 1.0]);
    }
}
