//! Flowing water.
//!
//! Generated water (rivers, lakes, waterfalls) is *source* water: it never drains. Water
//! moves only where the world has been changed, so an untouched map stays exactly as it was
//! generated:
//!
//! - **At or below river level** ([`WATER_LEVEL`]), dug-out space touching source water
//!   floods and becomes source water too. Dig a channel from a river to fill a moat; tunnel
//!   under a river and the tunnel floods.
//! - **Above river level**, water runs off: it falls straight down, and where it rests on
//!   something it spreads sideways, one level shallower per block (up to 7 blocks out).
//!   Water that loses its supply (a dam was built) dries up again.
//!
//! The simulation is deterministic: only cells next to a change are looked at, in a fixed
//! order, every [`STEP_SECONDS`].

use std::collections::BTreeSet;

use bevy_ecs::prelude::*;
use vs_core::glam::IVec3;
use vs_core::{App, Plugin, Time};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};

use crate::SimSet;
use crate::world::{Blocks, WATER_LEVEL, WorldBounds};

/// Seconds between water updates (so water spreads about 4 blocks a second).
pub const STEP_SECONDS: f32 = 0.25;
/// Cells looked at per update at most; the rest wait for the next one.
const BUDGET: usize = 4096;
/// Level of source water; flowing water is 1 (a trickle) to 7.
pub const SOURCE: u8 = 8;

/// Cells to look at in the next water update.
#[derive(Resource, Debug, Default)]
pub struct WaterSim {
    pub active: BTreeSet<(i32, i32, i32)>,
    /// Goes up whenever water appears, goes, or has a block next to it changed (for
    /// anything that caches routes over water).
    pub revision: u32,
    /// The first tick's edits are world generation (or a save being loaded, whose cells to
    /// update are restored with it): those don't start any flow.
    started: bool,
}

pub struct WaterPlugin;

impl Plugin for WaterPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<WaterSim>();
        // Before navigation drains the block edits.
        app.fixed.add_systems(flow.in_set(SimSet::Cleanup).before(crate::navigation::update_navigation));
    }
}

const SIDES: [IVec3; 4] = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];
const AROUND: [IVec3; 6] = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y, IVec3::NEG_Y];

/// Water levels of blocks: `Some(0)` air, `Some(1..=8)` water, `None` anything else (water
/// can't go there).
struct Levels<'a> {
    world: &'a VoxelWorld,
    registry: &'a BlockRegistry,
    blocks: &'a Blocks,
}

impl Levels<'_> {
    fn level(&self, p: IVec3) -> Option<u8> {
        let b = self.world.get(p);
        if b.is_air() {
            Some(0)
        } else if b == self.blocks.water {
            Some(SOURCE)
        } else {
            self.blocks.flowing.iter().position(|&f| f == b).map(|i| i as u8 + 1)
        }
    }

    fn solid(&self, p: IVec3) -> bool {
        self.registry.is_solid(self.world.get(p))
    }

    /// Water at `p` rests on something, so it can spread sideways (falling water doesn't).
    fn resting(&self, p: IVec3) -> bool {
        let below = p - IVec3::Y;
        self.solid(below) || self.level(below) == Some(SOURCE)
    }

    /// The level cell `p` should have, or `None` if it isn't air or flowing water.
    fn desired(&self, p: IVec3) -> Option<u8> {
        let here = self.level(p)?;
        if here == SOURCE {
            return None;
        }
        let above = self.level(p + IVec3::Y).unwrap_or(0);
        let mut want = if above > 0 { SOURCE - 1 } else { 0 };
        let mut sources = 0;
        for d in SIDES {
            let n = p + d;
            match self.level(n) {
                Some(l) if l >= 2 && self.resting(n) => {
                    if l == SOURCE {
                        sources += 1;
                    }
                    want = want.max(if l == SOURCE { SOURCE - 1 } else { l - 1 });
                }
                _ => {}
            }
        }
        // Below river level, water touching the river is the river.
        if p.y <= WATER_LEVEL && (sources > 0 || above == SOURCE) {
            want = SOURCE;
        }
        // Between two sources, on firm ground: a source too (channels stay full).
        if sources >= 2 && self.resting(p) {
            want = SOURCE;
        }
        Some(want)
    }
}

fn block_for(level: u8, blocks: &Blocks) -> BlockId {
    match level {
        0 => BlockId::AIR,
        SOURCE => blocks.water,
        l => blocks.flowing[l as usize - 1],
    }
}

fn flow(
    time: Res<Time>,
    mut sim: ResMut<WaterSim>,
    mut world: ResMut<VoxelWorld>,
    registry: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    bounds: Res<WorldBounds>,
) {
    let _profile = vs_core::profile::scope("flow");
    let sim = &mut *sim;
    // Cells next to anything that changed since last tick get a look.
    if sim.started {
        let mut touched = false;
        for e in world.pending_edits() {
            sim.active.insert((e.x, e.y, e.z));
            touched |= registry.is_liquid(world.get(*e));
            for d in AROUND {
                let n = *e + d;
                sim.active.insert((n.x, n.y, n.z));
                touched |= registry.is_liquid(world.get(n));
            }
        }
        if touched {
            sim.revision = sim.revision.wrapping_add(1);
        }
    }
    sim.started = true;
    let every = ((STEP_SECONDS / time.fixed_dt).round() as u64).max(1);
    if time.tick % every != 0 || sim.active.is_empty() {
        return;
    }

    let (lo, hi) = (bounds.min_block(), bounds.max_block());
    let inside = |p: IVec3| p.cmpge(lo).all() && p.cmple(hi).all() && p.y > lo.y;
    // Work out every change first, then apply them together, so water moves one block per
    // update whatever order the cells come in.
    let mut changes = Vec::new();
    {
        let levels = Levels { world: &world, registry: &registry, blocks: &blocks };
        for _ in 0..BUDGET {
            let Some((x, y, z)) = sim.active.pop_first() else { break };
            let p = IVec3::new(x, y, z);
            if !inside(p) {
                continue;
            }
            if let Some(want) = levels.desired(p)
                && Some(want) != levels.level(p)
            {
                changes.push((p, want));
            }
        }
    }
    if !changes.is_empty() {
        sim.revision = sim.revision.wrapping_add(1);
    }
    for (p, level) in changes {
        world.set(p, block_for(level, &blocks));
        sim.active.insert((p.x, p.y, p.z));
        for d in AROUND {
            let n = p + d;
            sim.active.insert((n.x, n.y, n.z));
        }
    }
}

/// Speed in deep water, as a fraction of walking speed.
pub const SWIM_SPEED: f32 = 0.45;
/// Upward push in water (more than gravity: swimmers float up to the surface).
const SWIM_LIFT: f32 = 36.0;

/// Is this unit in deep water (its middle under water)?
pub fn swimming(world: &VoxelWorld, registry: &BlockRegistry, body: &vs_physics::CharacterBody) -> bool {
    registry.is_liquid(world.get(body.aabb().center().floor().as_ivec3()))
}

/// Buoyancy, after gravity has been applied: swimmers float up and bob at the surface.
pub fn float(body: &mut vs_physics::CharacterBody, dt: f32) {
    body.velocity.y = (body.velocity.y + SWIM_LIFT * dt).min(2.0);
}
