//! Turret kinds and placement. The turret behaviour itself (targeting, projectiles, effects)
//! lives in `vs-combat`; this module decides what turrets exist and ties them to the voxel world.

use bevy_ecs::prelude::*;
use vs_combat::{Effect, TurretStats};
use vs_core::glam::IVec3;
use vs_core::{App, Plugin};
use vs_economy::Cost;
use vs_voxel::VoxelWorld;

use crate::SimSet;

use crate::resources::{IRON, STONE, WOOD};
use crate::world::Blocks;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TurretKind {
    /// Fast single-target bolts that slow.
    Frost,
    /// Slow, heavy shots that splash and poison.
    Blast,
    /// Very long range, very slow, heavy single shots.
    Sniper,
}

impl TurretKind {
    pub const ALL: [TurretKind; 3] = [TurretKind::Frost, TurretKind::Blast, TurretKind::Sniper];

    pub fn name(self) -> &'static str {
        match self {
            TurretKind::Frost => "Frost turret",
            TurretKind::Blast => "Blast turret",
            TurretKind::Sniper => "Sniper tower",
        }
    }

    pub fn cost(self) -> Cost {
        match self {
            TurretKind::Frost => Cost::of(&[(STONE, 10), (WOOD, 10)]),
            TurretKind::Blast => Cost::of(&[(STONE, 12), (WOOD, 10), (IRON, 3)]),
            TurretKind::Sniper => Cost::of(&[(STONE, 15), (WOOD, 10), (IRON, 4)]),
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
            TurretKind::Sniper => TurretStats {
                // More than twice the range of the others, a shot every 4.5 s.
                range: 36.0,
                fire_interval: 4.5,
                damage: 9.0,
                projectile_speed: 90.0,
                aoe_radius: 0.0,
                effects: Vec::new(),
            },
        }
    }

    /// Power the turret needs to fire (0 = none).
    pub fn power_need(self) -> f32 {
        match self {
            TurretKind::Frost | TurretKind::Sniper => 0.0,
            TurretKind::Blast => 3.0,
        }
    }

    pub fn color(self) -> [f32; 4] {
        match self {
            TurretKind::Frost => [0.55, 0.85, 1.0, 1.0],
            TurretKind::Blast => [1.0, 0.55, 0.25, 1.0],
            TurretKind::Sniper => [0.42, 0.52, 0.32, 1.0],
        }
    }
}

/// The pillar a turret stands on. If enemies break it, the turret is destroyed.
#[derive(Component, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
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
