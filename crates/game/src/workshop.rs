//! The tinkerer's workshop: turret upgrades bought with gold. Each upgrade is one of three
//! tracks (damage, range, fire rate), five levels each, and improves every turret at once,
//! built or yet to be built. Levels 4 and 5 need forged metal bars (keep level 4).

use bevy_ecs::prelude::*;
use vs_combat::{Turret, TurretStats};
use vs_core::{App, NetId, Plugin};
use vs_economy::Cost;

use crate::SimSet;
use crate::buildings::{Building, BuildingKind};
use crate::resources::{BARS, GOLD, IRON, Stockpile};
use crate::turrets::{TurretKind, TurretMount};

/// An upgrade track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Upgrade {
    /// Heavier shot: +25% damage a level.
    Damage,
    /// Better sights: +10% range a level.
    Range,
    /// Oiled gears: fires 12% faster a level.
    FireRate,
}

impl Upgrade {
    pub const ALL: [Upgrade; 3] = [Upgrade::Damage, Upgrade::Range, Upgrade::FireRate];
    pub const MAX_LEVEL: u8 = 5;
    /// Levels above this need the keep at [`crate::keep::INDUSTRY_LEVEL`] (they cost bars).
    pub const IRON_LEVELS: u8 = 3;

    pub fn name(self) -> &'static str {
        match self {
            Upgrade::Damage => "Heavier shot",
            Upgrade::Range => "Better sights",
            Upgrade::FireRate => "Oiled gears",
        }
    }

    pub fn effect(self) -> &'static str {
        match self {
            Upgrade::Damage => "+25% damage",
            Upgrade::Range => "+10% range",
            Upgrade::FireRate => "fires 12% faster",
        }
    }

    /// What reaching `level` (1..=5) costs.
    pub fn cost(self, level: u8) -> Cost {
        match level {
            1 => Cost::of(&[(GOLD, 3)]),
            2 => Cost::of(&[(GOLD, 6), (IRON, 2)]),
            3 => Cost::of(&[(GOLD, 10), (IRON, 4)]),
            4 => Cost::of(&[(GOLD, 14), (BARS, 4)]),
            _ => Cost::of(&[(GOLD, 20), (BARS, 8)]),
        }
    }

    /// Keep level needed to buy `level`.
    pub fn keep_level(level: u8) -> u8 {
        if level > Self::IRON_LEVELS { crate::keep::INDUSTRY_LEVEL } else { 1 }
    }
}

/// Upgrade levels bought so far.
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TurretUpgrades {
    pub damage: u8,
    pub range: u8,
    pub fire_rate: u8,
}

impl TurretUpgrades {
    pub fn level(&self, u: Upgrade) -> u8 {
        match u {
            Upgrade::Damage => self.damage,
            Upgrade::Range => self.range,
            Upgrade::FireRate => self.fire_rate,
        }
    }

    fn level_mut(&mut self, u: Upgrade) -> &mut u8 {
        match u {
            Upgrade::Damage => &mut self.damage,
            Upgrade::Range => &mut self.range,
            Upgrade::FireRate => &mut self.fire_rate,
        }
    }

    /// A turret kind's stats with these upgrades.
    pub fn stats(&self, kind: TurretKind) -> TurretStats {
        let mut s = kind.stats();
        s.damage *= 1.0 + 0.25 * self.damage as f32;
        s.range *= 1.0 + 0.10 * self.range as f32;
        // (Repeated multiplication rather than powi, which may round differently per platform.)
        for _ in 0..self.fire_rate {
            s.fire_interval *= 0.88;
        }
        s
    }
}

pub struct WorkshopPlugin;

impl Plugin for WorkshopPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<TurretUpgrades>();
        app.fixed.add_systems(upgrade_turrets.in_set(SimSet::Cleanup));
    }
}

/// Keep every turret's stats in line with the upgrades (new turrets, and all of them after a
/// purchase).
fn upgrade_turrets(upgrades: Res<TurretUpgrades>, mut q: Query<(&mut Turret, &TurretMount)>) {
    let all = upgrades.is_changed();
    for (mut t, m) in &mut q {
        if !all && !t.is_added() {
            continue;
        }
        let want = upgrades.stats(m.kind);
        if t.stats != want {
            t.stats = want;
        }
    }
}

/// Command handler: buy the next level of `upgrade` at a finished workshop with this id.
pub fn research(world: &mut World, workshop: NetId, upgrade: Upgrade) {
    let ok = {
        let mut q = world.query::<(&NetId, &Building)>();
        q.iter(world).any(|(n, b)| *n == workshop && b.kind == BuildingKind::Workshop && b.complete)
    };
    let level = world.resource::<TurretUpgrades>().level(upgrade);
    if !ok || level >= Upgrade::MAX_LEVEL || world.resource::<crate::keep::Keep>().level < Upgrade::keep_level(level + 1) {
        return;
    }
    let cost = upgrade.cost(level + 1);
    if !world.resource::<Stockpile>().0.can_afford(&cost) || !cost.0.iter().all(|&(r, n)| crate::trade::take_from_stores(world, r, n)) {
        return;
    }
    {
        let mut stock = world.resource_mut::<Stockpile>();
        for &(r, n) in &cost.0 {
            stock.0.take(r, n);
        }
    }
    *world.resource_mut::<TurretUpgrades>().level_mut(upgrade) += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_stack_on_every_turret_kind() {
        let u = TurretUpgrades { damage: 2, range: 1, fire_rate: 3 };
        for k in TurretKind::ALL {
            let (base, up) = (k.stats(), u.stats(k));
            assert!((up.damage - base.damage * 1.5).abs() < 1e-4);
            assert!((up.range - base.range * 1.1).abs() < 1e-4);
            assert!(up.fire_interval < base.fire_interval * 0.7);
        }
    }
}
