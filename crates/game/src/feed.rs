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
