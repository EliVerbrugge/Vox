//! The records for a game this app runs itself (a test, or the page's own fallback,
//! `?worker=0`): what a mirror is told by the feed, worked out here, so the HUD, drawing and
//! controls read [`Records`] either way.

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin, Time};

use crate::records::Records;

pub struct FeedPlugin;

/// This app's records come from a feed (a server's, or a worker's): it doesn't work them out.
#[derive(Resource)]
pub struct FromFeed;

impl Plugin for FeedPlugin {
    fn build(&self, app: &mut App) {
        app.world.insert_resource(Records::default());
        app.frame.add_systems(local_records.before(crate::FrameSet::Controls));
    }
}

/// The local player's records, brought up to date whenever the game moved on (a mirror's come
/// from the feed instead).
fn local_records(world: &mut World, mut viewer: Local<Option<(vs_sim::view::Viewer, u64)>>) {
    let _profile = vs_core::profile::scope("page: local_records");
    if world.contains_resource::<crate::replica::MirrorApp>() || world.contains_resource::<FromFeed>() {
        return;
    }
    let me = world.get_resource::<crate::players::LocalPlayer>().map_or(crate::players::PlayerId(0), |p| p.0);
    let tick = world.resource::<Time>().tick;
    match viewer.as_mut() {
        None => {
            let full = vs_sim::view::full(world, me);
            let mut r = Records::default();
            r.apply(&full);
            world.insert_resource(r);
            *viewer = Some((vs_sim::view::Viewer::new(world), tick));
        }
        Some((v, last)) if *last != tick => {
            *last = tick;
            let states = v.update(world, &[], None);
            if let Some(s) = states.get(me.index()) {
                world.get_resource_or_insert_with(Records::default).apply(s);
            }
        }
        Some(_) => {}
    }
}

/// A `State` from the feed, into a mirror: the records, and what drawing takes from them
/// directly: the player's sight (`vision::Fog`), the effects to play (arrows, puffs) and the
/// shots in flight (drawn as projectiles).
pub fn take_state(world: &mut World, state: &vs_sim::view::State) {
    world.insert_resource(FromFeed);
    world.resource_mut::<Time>().tick = world.resource::<Time>().tick.max(state.tick);
    world.get_resource_or_insert_with(Records::default).apply(state);
    if let Some(map) = &state.sight {
        // (No runs: no fog of war worked out, everything is seen.)
        if map.runs.is_empty() {
            world.remove_resource::<crate::vision::Fog>();
        } else {
            world.get_resource_or_insert_with(crate::vision::Fog::default).set(map.origin, map.width, map.depth, &map.runs);
        }
    }
    if !state.sight_changes.is_empty()
        && let Some(mut fog) = world.get_resource_mut::<crate::vision::Fog>()
    {
        fog.change(state.sight_changes.iter().map(|(at, sight)| (at, sight.state())));
    }
    let v = |p: vs_sim::view::Pos| vs_core::glam::Vec3::from(p);
    let mut fx = world.resource_mut::<crate::effects::Effects>();
    for e in &state.events {
        match *e {
            vs_sim::view::Event::Arrow { from, to } => fx.arrow(v(from), v(to)),
            vs_sim::view::Event::Poof { at, color } => fx.poof(v(at), color.map(|c| c as f32 / 255.0)),
            _ => {}
        }
    }
    if let Some(shots) = &state.shots {
        // Projectiles: replace the lot.
        let mut q = world.query_filtered::<Entity, With<vs_combat::Projectile>>();
        let old: Vec<Entity> = q.iter(world).collect();
        for e in old {
            world.despawn(e);
        }
        for s in shots {
            let at = v(s.at);
            let p = vs_combat::Projectile { team: None, origin: at, target: Entity::PLACEHOLDER, target_pos: at, speed: 0.0, damage: 0.0, aoe_radius: s.blast, effects: Vec::new() };
            world.spawn((p, vs_core::Position(at)));
        }
    }
}

/// `Blocks` from the feed, into a mirror's world.
pub fn take_blocks(world: &mut World, blocks: &vs_sim::view::Blocks) {
    world.resource_mut::<Time>().tick = world.resource::<Time>().tick.max(blocks.tick);
    crate::replica::apply_blocks(world, blocks);
}
