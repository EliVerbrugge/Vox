//! The keep: the player's heart. Workers deliver resources to it; if it falls, the game is lost.
//! It can be upgraded; each level unlocks more of the game (level 2: electricity, level 3:
//! logistics, level 4: industry and commerce).

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec3, Vec3};
use vs_core::{App, Plugin, Position, Time};
use vs_economy::Cost;
use vs_voxel::{BlockRegistry, VoxelWorld};

use crate::SimSet;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::resources::{GOLD, IRON, STONE, WOOD};
use crate::storage::{Demand, DemandAction, Store};
use crate::world::{Blocks, WorldBounds};

/// Highest keep level.
pub const MAX_LEVEL: u8 = 4;
/// Keep level that unlocks windmills and powered turrets.
pub const ELECTRICITY_LEVEL: u8 = 2;
/// Keep level that unlocks cart depots, docks and boats.
pub const LOGISTICS_LEVEL: u8 = 3;
/// Keep level that unlocks the blacksmith (metal bars), blast turrets and trade carts.
pub const INDUSTRY_LEVEL: u8 = 4;
pub const UPGRADE_SECS: f32 = 45.0;
const UPGRADE_HP: f32 = 100.0;

/// A player's keep (in `PerPlayer<Keep>`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Keep {
    /// Centre column, lowest keep block.
    pub base: IVec3,
    /// Footprint is `(2 * half + 1)` blocks square.
    pub half: i32,
    pub height: i32,
    pub hp: f32,
    pub max_hp: f32,
    /// 1 at the start; upgrades raise it.
    pub level: u8,
    /// Seconds left on an upgrade in progress.
    pub upgrading: Option<f32>,
    /// Where fighters trained here go and stand guard (`None`: they stay by the keep).
    #[serde(default)]
    pub muster: Option<vs_core::glam::IVec2>,
}

/// What upgrading the keep to `level` costs, and what it unlocks (`None` past the top level).
pub fn upgrade_to(level: u8) -> Option<(Cost, &'static str)> {
    match level {
        2 => Some((Cost::of(&[(STONE, 40), (WOOD, 30), (IRON, 8)]), "Unlocks electricity and trade: windmills, powered turrets (frost, sniper), trading posts and the tinkerer's workshop")),
        3 => Some((Cost::of(&[(STONE, 60), (WOOD, 60), (IRON, 12), (GOLD, 4)]), "Unlocks logistics: cart depots, docks and boats")),
        4 => Some((Cost::of(&[(STONE, 80), (WOOD, 80), (IRON, 20), (GOLD, 10)]), "Unlocks industry and commerce: the blacksmith (metal bars), blast turrets, more turret upgrades, and trade carts to the markets")),
        _ => None,
    }
}

impl Keep {
    pub fn center(&self) -> Vec3 {
        self.base.as_vec3() + Vec3::new(0.5, self.height as f32 * 0.5, 0.5)
    }

    /// Horizontal distance from `p` to the keep's footprint (0 inside).
    pub fn distance_xz(&self, p: Vec3) -> f32 {
        let lo = (self.base - IVec3::new(self.half, 0, self.half)).as_vec3();
        let hi = (self.base + IVec3::new(self.half + 1, 0, self.half + 1)).as_vec3();
        let dx = (lo.x - p.x).max(p.x - hi.x).max(0.0);
        let dz = (lo.z - p.z).max(p.z - hi.z).max(0.0);
        (dx * dx + dz * dz).sqrt()
    }

    /// Where a unit leaving the keep appears: on a square ring just outside the footprint (never
    /// on the roof), in direction `angle` (radians). The y is the keep's floor; callers put it on
    /// the ground.
    pub fn spawn_point(&self, angle: f32) -> Vec3 {
        let (c, s) = (vs_core::dmath::cos(angle), vs_core::dmath::sin(angle));
        let r = self.half as f32 + 2.0;
        let scale = r / c.abs().max(s.abs()).max(1e-3);
        self.base.as_vec3() + Vec3::new(0.5 + c * scale, 0.0, 0.5 + s * scale)
    }

    pub fn destroyed(&self) -> bool {
        self.hp <= 0.0
    }

    /// Height of the corner towers above the walls.
    fn tower(&self) -> i32 {
        if self.half >= 2 { 2 } else { 1 }
    }

    /// What the next upgrade costs, what it unlocks (None at the top level).
    pub fn next_upgrade(&self) -> Option<(Cost, &'static str)> {
        upgrade_to(self.level + 1)
    }

    /// The keep's blocks for its current level (base structure plus upgrades).
    pub fn blocks(&self, b: &Blocks) -> Vec<(IVec3, vs_voxel::BlockId)> {
        let mut out = Vec::new();
        let (h, t) = (self.half, self.tower());
        for y in 0..self.height {
            for z in -h..=h {
                for x in -h..=h {
                    out.push((IVec3::new(x, y, z), b.keep));
                }
            }
        }
        // Corner towers, and battlements along the walls on bigger keeps.
        for (x, z) in [(-h, -h), (h, -h), (-h, h), (h, h)] {
            for dy in 0..t {
                out.push((IVec3::new(x, self.height + dy, z), b.keep));
            }
        }
        if h >= 2 {
            for i in -h + 1..h {
                if i.rem_euclid(2) == 0 {
                    for (x, z) in [(i, -h), (i, h), (-h, i), (h, i)] {
                        out.push((IVec3::new(x, self.height, z), b.keep));
                    }
                }
            }
        }
        if self.level >= ELECTRICITY_LEVEL {
            // A copper spire: the keep now draws power.
            for dy in 0..3 {
                out.push((IVec3::new(0, self.height + dy, 0), b.copper));
            }
            for (x, z) in [(-h, -h), (h, -h), (-h, h), (h, h)] {
                out.push((IVec3::new(x, self.height + t, z), b.copper));
            }
        }
        if self.level >= LOGISTICS_LEVEL {
            // Plank lookout posts over the middle of each wall: the keep runs the supply lines.
            for (x, z) in [(0, -h), (0, h), (-h, 0), (h, 0)] {
                for dy in 1..3 {
                    out.push((IVec3::new(x, self.height + dy, z), b.planks));
                }
            }
        }
        if self.level >= INDUSTRY_LEVEL {
            // A smokestack of dark brick on one corner tower: the keep runs the forges.
            for dy in 1..4 {
                out.push((IVec3::new(h, self.height + t + dy, h), b.dark_bricks));
            }
        }
        out.into_iter().map(|(p, id)| (self.base + p, id)).collect()
    }
}


/// Marks the drop-off entity that represents the keep.
#[derive(Component, Debug, serde::Serialize, serde::Deserialize)]
pub struct KeepBuilding;

pub struct KeepPlugin;

impl Plugin for KeepPlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems(finish_upgrades.in_set(SimSet::Act));
        // A mirror's world already has the keep (and its `Keep` comes with that world).
        if app.world.contains_resource::<crate::replica::MirrorApp>() {
            return;
        }
        let settings = app.world.resource::<crate::maps::GameConfig>().world;
        let bounds = *app.world.resource::<WorldBounds>();
        let blocks = *app.world.resource::<Blocks>();
        let sites = app.world.get_resource::<crate::world::KeepSites>().map_or(vec![vs_core::glam::IVec2::ZERO], |s| s.0.clone());
        let mut keeps = Vec::new();
        for (i, site) in sites.into_iter().enumerate() {
        let player = PlayerId(i as u8);
        let surface = {
            let reg = app.world.resource::<BlockRegistry>();
            let world = app.world.resource::<VoxelWorld>();
            world.top_where(site.x, site.y, bounds.min_block().y, bounds.max_block().y, |b| reg.is_solid(b)).unwrap_or(0)
        };
        let keep = Keep {
            base: IVec3::new(site.x, surface + 1, site.y),
            half: settings.keep_half,
            height: settings.keep_height,
            hp: settings.keep_hp,
            max_hp: settings.keep_hp,
            level: 1,
            upgrading: None,
            muster: None,
        };

        let mut world = app.world.resource_mut::<VoxelWorld>();
        for (p, id) in keep.blocks(&blocks) {
            world.set(p, id);
        }
        // Make sure the ground right around the keep is solid and level for workers.
        for z in -keep.half - 2..=keep.half + 2 {
            for x in -keep.half - 2..=keep.half + 2 {
                let p = IVec3::new(site.x + x, surface, site.y + z);
                let id = world.get(p);
                if id.is_air() || id == blocks.water {
                    world.set(p, blocks.dirt);
                }
            }
        }
        world.take_edits();

        let id = app.world.resource_mut::<vs_core::NetIds>().allocate();
        // The keep's cellar starts with the game's starting goods.
        let mut cellar = Store::multi(u32::MAX, crate::storage::CELLAR_CAPACITY, keep.half as f32 + 0.5);
        cellar.items = app.world.resource::<PerPlayer<crate::resources::Stockpile>>()[player].0.clone();
        app.world.spawn((KeepBuilding, id, cellar, Position(keep.center()), Owner(player)));
        keeps.push(keep);
        }
        app.world.insert_resource(PerPlayer(keeps));
    }
}

/// Command handler: order the next keep upgrade if affordable. The goods are brought to the
/// keep (instantly from its own cellar); the upgrade starts when they're all there.
/// Command handler: fighters trained at the keep go to `at` and stand guard there (`None`:
/// they stay by the keep).
pub fn set_muster(world: &mut World, player: PlayerId, at: Option<vs_core::glam::IVec2>) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    if let Some(c) = at
        && world.resource::<crate::navigation::Navigation>().surface_at(c).is_none()
    {
        return refuse(RefusalCode::Blocked, "Nowhere to stand there");
    }
    world.resource_mut::<PerPlayer<Keep>>()[player].muster = at;
    Ok(())
}

/// A fighter just trained at `player`'s keep goes to its muster point, if it has one.
pub fn send_to_muster(world: &mut World, player: PlayerId, unit: vs_core::NetId) {
    if let Some(at) = world.resource::<PerPlayer<Keep>>()[player].muster {
        // (A muster point that's since been dug away or flooded: it stays by the keep.)
        let _ = crate::military::order_defend(world, player, &[unit], at);
    }
}

pub fn upgrade(world: &mut World, player: PlayerId) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    let Some(keep) = world.resource::<PerPlayer<Keep>>().get(player) else { return refuse(RefusalCode::NotFound, "No such player") };
    if keep.destroyed() {
        return refuse(RefusalCode::NotFound, "Your keep has fallen");
    }
    if keep.upgrading.is_some() {
        return refuse(RefusalCode::Busy, "The keep is already being upgraded");
    }
    let Some((cost, _)) = keep.next_upgrade() else { return refuse(RefusalCode::Busy, "The keep is fully upgraded") };
    let pending = {
        let mut q = world.query::<(&Demand, &Owner)>();
        q.iter(world).any(|(d, o)| d.action == DemandAction::UpgradeKeep && o.0 == player)
    };
    if pending {
        return refuse(RefusalCode::Busy, "The upgrade's goods are on their way");
    }
    let (site, radius) = crate::storage::keep_site(world, player);
    crate::storage::request_or_refuse(world, player, &cost, site, radius, DemandAction::UpgradeKeep)
}

/// The upgrade's goods have arrived: start building it.
pub fn start_upgrade(world: &mut World, player: PlayerId) {
    let mut keeps = world.resource_mut::<PerPlayer<Keep>>();
    let Some(keep) = keeps.get_mut(player) else { return };
    if keep.upgrading.is_none() && keep.next_upgrade().is_some() {
        keep.upgrading = Some(UPGRADE_SECS);
    }
}

fn finish_upgrades(time: Res<Time>, blocks: Res<Blocks>, mut keeps: ResMut<PerPlayer<Keep>>, mut world: ResMut<VoxelWorld>) {
    for (_, keep) in keeps.iter_mut() {
        finish_upgrade(&time, &blocks, keep, &mut world);
    }
}

fn finish_upgrade(time: &Time, blocks: &Blocks, keep: &mut Keep, world: &mut VoxelWorld) {
    let Some(left) = keep.upgrading else { return };
    let left = left - time.fixed_dt;
    if left > 0.0 {
        keep.upgrading = Some(left);
        return;
    }
    keep.upgrading = None;
    keep.level = (keep.level + 1).min(MAX_LEVEL);
    keep.max_hp += UPGRADE_HP;
    keep.hp += UPGRADE_HP;
    for (p, id) in keep.blocks(blocks) {
        if world.get(p) != id {
            world.set(p, id);
        }
    }
    log::info!("Keep upgraded to level {}", keep.level);
}
