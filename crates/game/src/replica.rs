//! Running the simulation somewhere else (a worker thread) while this side draws.
//!
//! The simulating side keeps a [`Replicator`]: after each tick (or batch of ticks) it captures
//! what changed as a [`Frame`] — entities whose replicated components changed, resources that
//! changed, block edits, projectiles and effects. The drawing side holds a *mirror*: an app
//! built from the same config (so world generation, trees and the block registry match) whose
//! simulation schedule never runs. [`Mirror::apply`] brings it up to date with each frame, so
//! drawing, the HUD, the minimap and the controls keep reading the same components and
//! resources as before.
//!
//! Only what presentation and input need crosses over. Simulation-only state (worker paths,
//! timers, flow fields, the RNG) stays with the simulation and is `#[serde(skip)]`ped.

use std::collections::BTreeMap;

use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use vs_core::glam::{IVec3, Vec3};
use vs_core::{NetId, Time};
use vs_voxel::{BlockId, VoxelWorld};

use crate::effects::{Effects, FxEvent};

/// What changed in the simulation since the last frame.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    /// The simulation's tick after these changes.
    pub tick: u64,
    /// Block changes, in order.
    pub edits: Vec<(IVec3, u16)>,
    /// Entities (by `NetId`) whose replicated components changed: an encoded record each.
    pub entities: Vec<(u32, Vec<u8>)>,
    pub despawned: Vec<u32>,
    /// Resources that changed: tag and encoded value.
    pub resources: Vec<(u8, Vec<u8>)>,
    /// Every projectile in flight: position and blast radius (they live a moment, so all of
    /// them are sent each frame).
    pub projectiles: Vec<(Vec3, f32)>,
    pub effects: Vec<FxEvent>,
}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("frames always encode")
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        postcard::from_bytes(bytes).map_err(|e| format!("bad frame: {e}"))
    }

    /// Nothing changed (worth skipping the message).
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty() && self.entities.is_empty() && self.despawned.is_empty() && self.resources.is_empty() && self.projectiles.is_empty() && self.effects.is_empty()
    }
}

/// Declares which components make up an entity record (optional components and marker
/// components) and generates capturing and applying them.
macro_rules! entity_records {
    (components { $($f:ident: $t:ty,)* } markers { $($m:ident: $mt:path,)* }) => {
        /// An entity's replicated components, borrowed (for encoding).
        #[derive(Serialize)]
        struct EntityRef<'a> {
            $($f: Option<&'a $t>,)*
            $($m: bool,)*
        }

        /// An entity's replicated components (decoded). Same layout as [`EntityRef`].
        #[derive(Deserialize)]
        struct EntityRecord {
            $($f: Option<$t>,)*
            $($m: bool,)*
        }

        fn encode_entity(e: EntityRef<'_>) -> Vec<u8> {
            postcard::to_allocvec(&e).expect("entities always encode")
        }

        fn capture_entity(world: &World, e: Entity) -> Vec<u8> {
            let r = world.entity(e);
            encode_entity(EntityRef { $($f: r.get::<$t>(),)* $($m: r.contains::<$mt>(),)* })
        }

        fn apply_entity(world: &mut World, e: Entity, rec: EntityRecord) {
            let mut em = world.entity_mut(e);
            $(
                match rec.$f {
                    Some(c) => {
                        em.insert(c);
                    }
                    None => {
                        em.remove::<$t>();
                    }
                }
            )*
            $(
                if rec.$m {
                    em.insert($mt);
                } else {
                    em.remove::<$mt>();
                }
            )*
        }
    };
}

entity_records! {
    components {
        position: vs_core::Position,
        body: vs_physics::CharacterBody,
        health: vs_combat::Health,
        status: vs_combat::Status,
        turret: vs_combat::Turret,
        power_node: vs_power::PowerNode,
        powered: vs_power::Powered,
        building: crate::buildings::Building,
        farm: crate::buildings::Farm,
        enemy: crate::enemy::Enemy,
        soldier: crate::military::Soldier,
        store: crate::storage::Store,
        demand: crate::storage::Demand,
        dock: crate::transport::Dock,
        cart: crate::transport::Cart,
        boat: crate::transport::Boat,
        mount: crate::turrets::TurretMount,
        worker: crate::workers::Worker,
    }
    markers {
        hostile: vs_combat::Hostile,
        windmill: crate::buildings::Windmill,
        keep_building: crate::keep::KeepBuilding,
        friendly: crate::military::Friendly,
        selectable: crate::military::Selectable,
        depot: crate::transport::Depot,
    }
}

/// Declares the replicated resources (tag, type) and generates capturing and applying them.
macro_rules! replicated_resources {
    ($($tag:literal => $t:ty,)*) => {
        fn capture_resources(world: &World, last: &mut BTreeMap<u8, Vec<u8>>, out: &mut Vec<(u8, Vec<u8>)>) {
            $(
                let bytes = postcard::to_allocvec(world.resource::<$t>()).expect("resources always encode");
                if last.get(&$tag) != Some(&bytes) {
                    last.insert($tag, bytes.clone());
                    out.push(($tag, bytes));
                }
            )*
        }

        fn apply_resource(world: &mut World, tag: u8, bytes: &[u8]) -> Result<(), String> {
            match tag {
                $(
                    $tag => {
                        let v: $t = postcard::from_bytes(bytes).map_err(|e| format!("bad resource {}: {e}", $tag))?;
                        world.insert_resource(v);
                    }
                )*
                _ => return Err(format!("unknown resource {tag}")),
            }
            Ok(())
        }
    };
}

replicated_resources! {
    0 => crate::keep::Keep,
    1 => crate::enemy::Waves,
    2 => crate::resources::Stockpile,
    3 => crate::workers::Jobs,
    4 => crate::orders::Orders,
    5 => crate::workers::WorkerOrders,
    6 => crate::stats::GameStats,
    7 => vs_power::PowerStats,
}

/// The simulating side's memory of what it last sent.
#[derive(Default)]
pub struct Replicator {
    entities: BTreeMap<u32, Vec<u8>>,
    resources: BTreeMap<u8, Vec<u8>>,
}

impl Replicator {
    /// Start replicating `world`: from now on its block edits are logged. The first frame then
    /// sends every entity and resource (the mirror is built the same way, so this mostly
    /// confirms what it already has).
    pub fn new(world: &mut World) -> Self {
        world.resource_mut::<VoxelWorld>().start_replica_log();
        Self::default()
    }

    /// Everything that changed since the last call.
    pub fn capture(&mut self, world: &mut World) -> Frame {
        let mut frame = Frame { tick: world.resource::<Time>().tick, ..Default::default() };
        frame.edits = world.resource_mut::<VoxelWorld>().take_replica_log().into_iter().map(|(p, b)| (p, b.0)).collect();

        let mut q = world.query::<(Entity, &NetId)>();
        let mut alive: Vec<(u32, Entity)> = q.iter(world).map(|(e, id)| (id.0, e)).collect();
        alive.sort_unstable_by_key(|(id, _)| *id);
        let mut seen = BTreeMap::new();
        for &(id, e) in &alive {
            let bytes = capture_entity(world, e);
            if self.entities.get(&id) != Some(&bytes) {
                frame.entities.push((id, bytes.clone()));
            }
            seen.insert(id, bytes);
        }
        frame.despawned = self.entities.keys().filter(|id| !seen.contains_key(id)).copied().collect();
        self.entities = seen;

        capture_resources(world, &mut self.resources, &mut frame.resources);

        let mut q = world.query::<(&vs_combat::Projectile, &vs_core::Position)>();
        frame.projectiles = q.iter(world).map(|(p, pos)| (pos.0, p.aoe_radius)).collect();
        frame.effects = world.resource_mut::<Effects>().drain_events();
        frame
    }
}

/// The drawing side's map from the simulation's units to its own entities.
#[derive(Resource, Default)]
pub struct Mirror {
    entities: BTreeMap<u32, Entity>,
    started: bool,
}

impl Mirror {
    /// Apply a frame to a mirror world (one whose simulation schedule never runs).
    pub fn apply(world: &mut World, frame: &Frame) -> Result<(), String> {
        let mut mirror = world.remove_resource::<Mirror>().unwrap_or_default();
        if !mirror.started {
            // The mirror was built like the simulation: its entities already have the same
            // NetIds.
            let mut q = world.query::<(Entity, &NetId)>();
            mirror.entities = q.iter(world).map(|(e, id)| (id.0, e)).collect();
            mirror.started = true;
        }
        let result = Self::apply_inner(world, &mut mirror, frame);
        world.insert_resource(mirror);
        result
    }

    fn apply_inner(world: &mut World, mirror: &mut Mirror, frame: &Frame) -> Result<(), String> {
        world.resource_mut::<Time>().tick = frame.tick;
        if !frame.edits.is_empty() {
            let mut vw = world.resource_mut::<VoxelWorld>();
            for &(p, b) in &frame.edits {
                vw.set(p, BlockId(b));
            }
            crate::nav::mirror_edits(world);
        }
        for &id in &frame.despawned {
            if let Some(e) = mirror.entities.remove(&id) {
                world.despawn(e);
            }
        }
        for (id, bytes) in &frame.entities {
            let rec: EntityRecord = postcard::from_bytes(bytes).map_err(|e| format!("bad entity {id}: {e}"))?;
            let e = *mirror.entities.entry(*id).or_insert_with(|| world.spawn(NetId(*id)).id());
            apply_entity(world, e, rec);
        }
        for (tag, bytes) in &frame.resources {
            apply_resource(world, *tag, bytes)?;
            if *tag == 3 {
                world.resource_scope(|world, mut jobs: Mut<crate::workers::Jobs>| jobs.rebuild_reserved(world.resource::<crate::world::Forest>()));
            }
        }
        // Projectiles: replace the lot.
        let mut q = world.query_filtered::<Entity, With<vs_combat::Projectile>>();
        let old: Vec<Entity> = q.iter(world).collect();
        for e in old {
            world.despawn(e);
        }
        for &(pos, aoe_radius) in &frame.projectiles {
            let p = vs_combat::Projectile { target: Entity::PLACEHOLDER, target_pos: pos, speed: 0.0, damage: 0.0, aoe_radius, effects: Vec::new() };
            world.spawn((p, vs_core::Position(pos)));
        }
        world.resource_mut::<Effects>().replay(&frame.effects);
        Ok(())
    }
}

/// Every replicated entity record and resource, encoded (for checking that a mirror matches
/// its simulation).
pub fn fingerprint(world: &mut World) -> (BTreeMap<u32, Vec<u8>>, Vec<(u8, Vec<u8>)>) {
    let mut q = world.query::<(Entity, &NetId)>();
    let ids: Vec<(u32, Entity)> = q.iter(world).map(|(e, id)| (id.0, e)).collect();
    let entities = ids.into_iter().map(|(id, e)| (id, capture_entity(world, e))).collect();
    let mut resources = Vec::new();
    capture_resources(world, &mut BTreeMap::new(), &mut resources);
    (entities, resources)
}
