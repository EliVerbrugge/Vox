use std::fmt::Write;

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};

use crate::FrameSet;
use crate::controls::{Controls, Tool};
use crate::enemy::{Enemy, WavePhase, Waves};
use crate::keep::Keep;
use crate::menu::Menu;
use crate::resources::{ALL, Stockpile};
use crate::workers::{Jobs, Worker, train_cost};

/// Text and UI state for the platform layer to display. Plain data, so the game doesn't
/// depend on any UI technology.
#[derive(Resource, Default)]
pub struct HudState {
    pub status: String,
    pub resources: String,
    pub banner: String,
    pub hint: String,
    /// Index of the active tool in [`Tool::ALL`].
    pub tool: usize,
    /// Selection rectangle in CSS pixels (min, max).
    pub select_rect: Option<[f32; 4]>,
    /// Order awaiting approval: its text, whether it can be confirmed, and where to show the
    /// bubble (CSS pixels; `None` = off-screen).
    pub pending: Option<PendingView>,
    /// The pause menu, when open.
    pub menu: Option<Menu>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingView {
    pub text: String,
    pub allowed: bool,
    pub at: Option<[f32; 2]>,
}

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<HudState>();
        app.frame.add_systems(update_hud.in_set(FrameSet::Draw));
    }
}

#[allow(clippy::too_many_arguments)]
fn update_hud(
    mut hud: ResMut<HudState>,
    waves: Res<Waves>,
    keep: Res<Keep>,
    stock: Res<Stockpile>,
    jobs: Res<Jobs>,
    controls: Res<Controls>,
    menu: Res<Menu>,
    workers: Query<(), With<Worker>>,
    enemies: Query<(), With<Enemy>>,
) {
    let h = &mut *hud;
    h.status.clear();
    let _ = write!(
        h.status,
        "Wave {} · Enemies {} · Keep {:.0}/{:.0} · Workers {} · Jobs {}",
        waves.wave,
        enemies.iter().count(),
        keep.hp,
        keep.max_hp,
        workers.iter().count(),
        jobs.board.len()
    );

    h.resources.clear();
    for (r, name) in ALL {
        let _ = write!(h.resources, "{name} {}   ", stock.0.get(r));
    }

    h.banner = match waves.phase {
        WavePhase::Intermission { remaining } => format!("Build phase · wave {} in {:.0}s (N to call it now)", waves.wave + 1, remaining.ceil()),
        WavePhase::GameOver => "The keep has fallen. Press Esc to restart.".into(),
        _ => String::new(),
    };

    h.tool = Tool::ALL.iter().position(|&t| t == controls.tool).unwrap_or(0);
    let wood = train_cost().0.first().map_or(0, |c| c.1);
    h.hint = format!("{} · T: train worker ({wood} wood) · WASD pan · Q/E rotate · wheel zoom", controls.tool.hint());
    if let Tool::Turret(k) = controls.tool {
        let cost: Vec<String> = k.cost().0.iter().map(|(r, n)| format!("{n} {}", crate::resources::name(*r))).collect();
        h.hint = format!("{} · costs {} · {}", controls.tool.hint(), cost.join(", "), h.hint);
    }
    h.select_rect = controls.select_rect.map(|(a, b)| [a.x, a.y, b.x, b.y]);
    h.menu = menu.open.then_some(*menu);
    h.pending = controls.pending.as_ref().map(|o| PendingView {
        text: o.summary.clone(),
        allowed: o.allowed,
        at: controls.pending_screen.map(|p| [p.x, p.y]),
    });
}
