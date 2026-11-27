//! Turret kinds and placement. The turret behaviour itself (targeting, projectiles, effects)
//! lives in `vs-combat`; this module decides what turrets exist and ties them to the voxel world.

use bevy_ecs::prelude::*;
use vs_combat::{Effect, Turret, TurretStats};
use vs_core::glam::{IVec2, IVec3, Vec3};
use vs_core::{App, Plugin, Position};
use vs_economy::Cost;
use vs_voxel::VoxelWorld;

use crate::SimSet;
use crate::keep::Keep;
use crate::nav::Navigation;
use crate::resources::{IRON, STONE, Stockpile, WOOD};
use crate::world::Blocks;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TurretKind {
    /// Fast single-target bolts that slow.
    Frost,
    /// Slow, heavy shots that splash and poison.
    Blast,
}

impl TurretKind {
    pub const ALL: [TurretKind; 2] = [TurretKind::Frost, TurretKind::Blast];

    pub fn name(self) -> &'static str {
        match self {
            TurretKind::Frost => "Frost turret",
            TurretKind::Blast => "Blast turret",
        }
    }

    pub fn cost(self) -> Cost {
        match self {
            TurretKind::Frost => Cost::of(&[(STONE, 10), (WOOD, 10)]),
            TurretKind::Blast => Cost::of(&[(STONE, 15), (WOOD, 10), (IRON, 3)]),
        }
    }

    pub fn stats(self) -> TurretStats {
        match self {
            TurretKind::Frost => TurretStats {
                range: 14.0,
                fire_interval: 0.6,
                damage: 1.0,
                projectile_speed: 40.0,
                aoe_radius: 0.0,
                effects: vec![Effect::Slow { factor: 0.45, secs: 2.0 }],
            },
            TurretKind::Blast => TurretStats {
                range: 18.0,
                fire_interval: 2.2,
                damage: 2.0,
                projectile_speed: 22.0,
                aoe_radius: 3.0,
                effects: vec![Effect::Poison { dps: 0.6, secs: 3.0 }],
            },
        }
    }

    pub fn color(self) -> [f32; 4] {
        match self {
            TurretKind::Frost => [0.55, 0.85, 1.0, 1.0],
            TurretKind::Blast => [1.0, 0.55, 0.25, 1.0],
        }
    }
}

/// The pillar a turret stands on. If enemies break it, the turret is destroyed.
#[derive(Component, Debug, Clone, Copy)]
pub struct TurretMount {
    pub kind: TurretKind,
    pub blocks: [IVec3; 2],
}

pub struct TurretsPlugin;

impl Plugin for TurretsPlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems(destroy_unmounted.in_set(SimSet::Cleanup));
    }
}

/// Place a turret on top of `column` if affordable and the spot is free.
pub fn place(world: &mut World, kind: TurretKind, column: IVec2) {
    let Some(surface) = world.resource::<Navigation>().surface_at(column) else { return };
    let keep = world.resource::<Keep>();
    if keep.distance_xz(surface.as_vec3() + Vec3::splat(0.5)) < 1.0 {
        return;
    }
    let blocks = [surface, surface + IVec3::Y];
    let base = world.resource::<Blocks>().turret_base;
    {
        let vw = world.resource::<VoxelWorld>();
        if blocks.iter().any(|&p| !vw.get(p).is_air()) {
            return;
        }
    }
    if !world.resource_mut::<Stockpile>().0.spend(&kind.cost()) {
        return;
    }
    let mut vw = world.resource_mut::<VoxelWorld>();
    for p in blocks {
        vw.set(p, base);
    }
    let head = surface.as_vec3() + Vec3::new(0.5, 2.5, 0.5);
    world.spawn((Turret::new(kind.stats()), TurretMount { kind, blocks }, Position(head)));
}

fn destroy_unmounted(
    mut commands: Commands,
    world: Res<VoxelWorld>,
    blocks: Res<Blocks>,
    q: Query<(Entity, &TurretMount)>,
) {
    for (e, m) in &q {
        if m.blocks.iter().any(|&p| world.get(p) != blocks.turret_base) {
            commands.entity(e).despawn();
        }
    }
}
