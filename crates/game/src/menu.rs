//! The pause menu (Esc): resume or restart. Opening it pauses the simulation.

use bevy_ecs::prelude::*;
use vs_core::{App, Input, Key, Plugin, SimControl};

use crate::FrameSet;
use crate::controls::{Controls, Tool};

#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Menu {
    pub open: bool,
    /// Showing the "are you sure?" step for restarting.
    pub confirm_restart: bool,
}

/// Buttons the UI can press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Resume,
    Restart,
    RestartYes,
    RestartNo,
}

impl MenuAction {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "resume" => Self::Resume,
            "restart" => Self::Restart,
            "restart-yes" => Self::RestartYes,
            "restart-no" => Self::RestartNo,
            _ => return None,
        })
    }
}

/// Apply a menu button press (called by the platform layer).
pub fn apply(world: &mut World, action: MenuAction) {
    let mut menu = *world.resource::<Menu>();
    match action {
        MenuAction::Resume => menu = Menu::default(),
        MenuAction::Restart => menu.confirm_restart = true,
        MenuAction::RestartNo => menu.confirm_restart = false,
        MenuAction::RestartYes => {
            world.resource_mut::<SimControl>().restart_requested = true;
            menu = Menu::default();
        }
    }
    *world.resource_mut::<Menu>() = menu;
    world.resource_mut::<SimControl>().paused = menu.open;
}

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<Menu>();
        // Before the tool controls, so Esc opens the menu only when there's nothing to cancel.
        app.frame.add_systems(toggle_menu.in_set(FrameSet::Controls).before(crate::controls::tool_input));
    }
}

fn toggle_menu(
    input: Res<Input>,
    controls: Res<Controls>,
    records: Res<crate::records::Records>,
    mut menu: ResMut<Menu>,
    mut sim: ResMut<SimControl>,
) {
    let _profile = vs_core::profile::scope("page: toggle_menu");
    if !input.key_pressed(Key::Escape) || records.player.as_ref().is_some_and(|p| p.over) {
        return;
    }
    if menu.open {
        *menu = Menu::default();
    } else if controls.pending.is_none() && controls.drag.is_none() && controls.tool == Tool::Select && controls.selection.is_empty() {
        menu.open = true;
    }
    sim.paused = menu.open;
}
