use std::fmt::Write;

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};

use crate::FrameSet;
use crate::controls::{Controls, Tool, cost_text};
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
    /// Every tool, in hotkey order, for build menus.
    pub tools: Vec<ToolView>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolView {
    /// Position in the tool list; the UI selects it by tapping `Key::Ui(index)`.
    pub index: u8,
    /// Number key shortcut, if any.
    pub hotkey: Option<u8>,
    pub icon: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    /// Cost or short description.
    pub detail: String,
    /// False if it can't be used right now (e.g. not enough resources).
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingView {
    pub text: String,
    pub allowed: bool,
    /// Offer deeper/shallower buttons (dig orders).
    pub adjustable: bool,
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
    power: Res<vs_power::PowerStats>,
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
    let _ = write!(h.resources, "Power {:.0}/{:.0}", power.supply, power.demand);
    if power.unmet > 0.0 {
        h.resources.push_str(" (short!)");
    }

    h.banner = match waves.phase {
        WavePhase::Intermission { remaining } => format!("Build phase · wave {} in {:.0}s (N to call it now)", waves.wave + 1, remaining.ceil()),
        WavePhase::GameOver => "The keep has fallen. Press Esc to restart.".into(),
        _ => String::new(),
    };

    h.tool = Tool::ALL.iter().position(|&t| t == controls.tool).unwrap_or(0);
    let train = cost_text(&train_cost());
    h.hint = format!("{} · T: train worker ({train}) · Space: build menu", controls.tool.hint());
    if let Tool::Building(k) = controls.tool {
        h.hint = format!("{} · {} · costs {}", k.description(), controls.tool.hint(), cost_text(&k.cost()));
    }
    h.select_rect = controls.select_rect.map(|(a, b)| [a.x, a.y, b.x, b.y]);
    h.menu = menu.open.then_some(*menu);

    let (wall_r, wall_n) = crate::workers::wall_cost();
    let per_block = format!("{wall_n} {} per block", crate::resources::name(wall_r).to_lowercase());
    h.tools = Tool::ALL
        .iter()
        .enumerate()
        .map(|(i, &t)| {
            let (detail, available) = match t {
                Tool::Select => ("Select and move workers".to_string(), true),
                Tool::Dig => ("Stone, iron and gold".into(), true),
                Tool::Chop => ("Wood".into(), true),
                Tool::Deconstruct => ("Refunds stone".into(), true),
                Tool::Wall | Tool::Stairs => (per_block.clone(), stock.0.get(wall_r) >= wall_n),
                Tool::Building(k) => (format!("{} · {}", cost_text(&k.cost()), k.description()), stock.0.can_afford(&k.cost())),
            };
            ToolView { index: i as u8, hotkey: Tool::hotkey(i), icon: t.icon(), name: t.name(), group: t.group(), detail, available }
        })
        .collect();
    h.pending = controls.pending.as_ref().map(|o| PendingView {
        text: o.summary.clone(),
        allowed: o.allowed,
        adjustable: o.dig.is_some(),
        at: controls.pending_screen.map(|p| [p.x, p.y]),
    });
}
