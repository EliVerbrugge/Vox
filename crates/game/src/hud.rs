use std::fmt::Write;

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};

use crate::FrameSet;
use crate::controls::{Controls, Tool, cost_text};
use crate::enemy::{Enemy, WavePhase, Waves};
use crate::keep::Keep;
use crate::menu::Menu;
use crate::players::{Mine, Owner, PlayerId};
use crate::resources::{ALL, Stockpile};
use crate::workers::{Jobs, Worker, train_cost};

/// Text and UI state for the platform layer to display. Plain data, so the game doesn't
/// depend on any UI technology.
#[derive(Resource, Default)]
pub struct HudState {
    /// X-ray on, cutting above this level.
    pub xray: Option<i32>,
    /// Units there's still room for (counting those being trained).
    pub room: u32,
    pub status: String,
    /// The status in brief for small screens: wave, enemies and the time of day.
    pub status_short: String,
    /// Keep hit points (current, max).
    pub keep_hp: (f32, f32),
    pub resources: Vec<ResourceView>,
    /// End-of-game summary rows, once the keep has fallen.
    pub game_over: Option<Vec<(String, String)>>,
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
    /// Workers are recalled to the keep.
    pub recalled: bool,
    pub building: Option<BuildingView>,
    /// Multiplayer: everyone in the game (empty when playing alone).
    pub players: Vec<PlayerView>,
    /// The last unit, building or keep clicked, with whose it is (a tag over it).
    pub tag: Option<TagView>,
    /// Trade offers the local player made or was made, oldest first.
    pub offers: Vec<OfferView>,
    /// The local player's dynamite charges: placed, and how many of them are lit.
    pub charges: (u32, u32),
    /// Work orders in priority order, for the job panel.
    pub orders: Vec<OrderView>,
    /// Workers no job has (they help wherever there's work).
    pub free_workers: u32,
    /// A keep upgrade in progress: the level it leads to, progress (0..1), seconds left.
    pub keep_upgrade: Option<(u8, f32, f32)>,
    /// Creative game: no enemies (the UI hides "Call wave").
    pub creative: bool,
    /// Building materials to pick from while the Wall or Block tool is active (else empty).
    pub materials: Vec<MaterialView>,
}

/// One swatch in the material picker. The UI picks it by tapping `Key::Ui(UI_MATERIAL + index)`.
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialView {
    pub index: u8,
    pub name: &'static str,
    /// sRGB colour of its sides.
    pub color: [f32; 3],
    /// E.g. "1 wood".
    pub cost: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderView {
    pub id: u32,
    pub label: String,
    pub remaining: u32,
    pub total: u32,
    pub workers: u32,
    /// Workers kept on it.
    pub reserved: u32,
    pub cap: Option<u32>,
    /// How many workers may work on it: its cap, or every worker if it has none.
    pub limit: u32,
    /// Every worker there is (to show "all" only when they really are all on it).
    pub all_workers: u32,
    /// Where its work is (for the eye button that looks there), if it has any left.
    pub focus: Option<[f32; 3]>,
    pub permanent: bool,
}

/// `Key::Ui` codes for menu actions that aren't tools (tools use their index).
pub const UI_TRAIN_WORKER: u8 = 200;
pub const UI_RECRUIT_SOLDIER: u8 = 201;
pub const UI_RECRUIT_ARCHER: u8 = 204;
/// Selected-building card buttons.
pub const UI_BUILDING_MOVE: u8 = 210;
pub const UI_BUILDING_DESTROY: u8 = 211;
pub const UI_BUILDING_CLOSE: u8 = 212;
pub const UI_KEEP_UPGRADE: u8 = 213;
pub const UI_BUILD_VEHICLE: u8 = 214;
pub const UI_BUILDING_REPAIR: u8 = 215;
pub const UI_BUILDING_REBUILD: u8 = 216;
/// Trading post buttons: `UI_TRADE + good * 2` sells good (in [`crate::trade::GOODS`] order), `+ 1` buys.
/// Blacksmith buttons: one fewer / one more smith.
pub const UI_SMITH_LESS: u8 = 182;
pub const UI_SMITH_MORE: u8 = 183;
/// Trading post: send a trade cart to market `UI_MARKET + index`.
pub const UI_MARKET: u8 = 184;
/// Upgrade the selected house or windmill.
pub const UI_BUILDING_UPGRADE: u8 = 190;
/// Route card: pick where the selected store's route goes; stop it; cycle a good's cap
/// (`UI_ROUTE_GOOD + index` in [`crate::resources::ALL`]).
pub const UI_ROUTE_NEW: u8 = 191;
pub const UI_ROUTE_STOP: u8 = 192;
pub const UI_ROUTE_GOOD: u8 = 193;
/// Town center card: train a worker, recruit a soldier there.
pub const UI_CENTER_TRAIN: u8 = 202;
pub const UI_CENTER_RECRUIT: u8 = 203;
pub const UI_CENTER_ARCHER: u8 = 205;
pub const UI_TRADE: u8 = 240;
/// Workshop buttons: `UI_UPGRADE + index` in [`crate::workshop::Upgrade::ALL`].
pub const UI_UPGRADE: u8 = 250;
/// Material picker swatches: `UI_MATERIAL + index` in [`crate::materials::Material::ALL`].
pub const UI_MATERIAL: u8 = 220;
/// The Detonate button.
pub const UI_DETONATE: u8 = 217;

/// One player in the players panel.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerView {
    /// Their player number.
    pub player: u8,
    pub name: String,
    pub color: [u8; 3],
    pub you: bool,
    /// Keep health, 0 to 1.
    pub keep: f32,
    /// Out of the game: their keep fell.
    pub fallen: bool,
    /// Dropped out of the match (they can come back).
    pub away: bool,
    /// Their alliance in a last-keep-standing match (`None`: alone).
    pub team: Option<u8>,
    pub workers: u32,
    pub soldiers: u32,
    /// The wave they are on.
    pub wave: u32,
}

/// An open trade offer, as the local player sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct OfferView {
    pub id: u32,
    /// "Bob offers 20 wood for 10 stone", or "You offer Bob …".
    pub text: String,
    /// Made to the local player (they can accept or decline); otherwise theirs (they can cancel).
    pub incoming: bool,
    /// Seconds left before it lapses.
    pub secs_left: u32,
}

/// "Worker · Blue player" over the thing clicked.
#[derive(Debug, Clone, PartialEq)]
pub struct TagView {
    pub text: String,
    pub color: [u8; 3],
    pub at: [f32; 2],
}

/// The selected building's card.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildingView {
    pub name: String,
    /// Whose it is, in a match: name and colour.
    pub owner: Option<(String, [u8; 3])>,
    pub detail: String,
    pub can_move: bool,
    pub can_destroy: bool,
    /// Keep only: the upgrade button label, and whether it can be pressed now.
    pub upgrade: Option<(String, bool)>,
    /// Cart depots and docks: the build cart/boat button label, and whether it can be pressed.
    pub vehicle: Option<(String, bool)>,
    /// Turrets: the repair button label (when damaged), and whether it can be pressed.
    pub repair: Option<(String, bool)>,
    /// Ruined turrets: the rebuild button label, and whether it can be pressed.
    pub rebuild: Option<(String, bool)>,
    /// Extra buttons: trades at a trading post, upgrades at a workshop.
    pub actions: Vec<CardButton>,
    /// Moving mode: waiting for the player to click the new spot.
    pub moving: bool,
    /// Screen position (CSS pixels); `None` if off-screen.
    pub at: Option<[f32; 2]>,
}

/// An extra button on a building's card (a trade, an upgrade).
#[derive(Debug, Clone, PartialEq)]
pub struct CardButton {
    /// Tapped as `Key::Ui(code)`.
    pub code: u8,
    pub label: String,
    /// Tooltip.
    pub title: String,
    /// How to show it: "sell", "buy" (half width) or "wide" (full width).
    pub style: &'static str,
    /// False if it can't be pressed now (not affordable, maxed out).
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolView {
    /// The UI picks it by tapping `Key::Ui(index)`: a tool's position in the list, or one of
    /// the `UI_*` action codes.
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
pub struct ResourceView {
    pub icon: &'static str,
    pub name: &'static str,
    pub value: String,
    /// Draw attention to it (e.g. power shortage).
    pub warn: bool,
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
/// More of what the HUD reads (bundled: a system takes at most 16 parameters).
#[derive(bevy_ecs::system::SystemParam)]
struct HudExtra<'w, 's> {
    power: Res<'w, vs_power::PowerStats>,
    /// The game's rules (costs, room).
    book: Res<'w, crate::rules::RuleBook>,
    demands: Query<'w, 's, (&'static crate::storage::Demand, Option<&'static Owner>)>,
    damage: Res<'w, crate::enemy::BlockDamage>,
    registry: Res<'w, vs_voxel::BlockRegistry>,
    blocks: Res<'w, crate::world::Blocks>,
    time: Res<'w, vs_core::Time>,
    config: Res<'w, crate::maps::GameConfig>,
    market: Res<'w, crate::trade::Market>,
    upgrades: Mine<'w, crate::workshop::TurretUpgrades>,
    forges: Query<'w, 's, (&'static vs_core::NetId, &'static crate::forge::Forge)>,
    markets: Res<'w, crate::markets::NeutralMarkets>,
    traders: Query<'w, 's, &'static crate::markets::Trader>,
    /// The game as the feed's records tell it, once they've come (see `records`).
    records: Option<Res<'w, crate::records::Records>>,
    routes: Query<'w, 's, (&'static crate::routes::Route, &'static vs_core::NetId)>,
    names: Res<'w, crate::players::PlayerNames>,
    presence: Res<'w, crate::players::PlayerPresence>,
    keeps: Res<'w, crate::players::PerPlayer<Keep>>,
    all_waves: Res<'w, crate::players::PerPlayer<Waves>>,
    offers: Res<'w, crate::exchange::Offers>,
    charges: Query<'w, 's, (&'static crate::dynamite::Charge, &'static Owner)>,
}

/// "Blue player (you)": a player's name, with "(you)" for the local one.
fn owner_label(names: &crate::players::PlayerNames, p: PlayerId, me: PlayerId) -> String {
    let name = names.display(p);
    if p == me { format!("{name} (you)") } else { name }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_hud(
    mut hud: ResMut<HudState>,
    waves: crate::players::Mine<Waves>,
    keep: Mine<Keep>,
    stock: Mine<Stockpile>,
    jobs: Mine<Jobs>,
    controls: Res<Controls>,
    menu: Res<Menu>,
    extra: HudExtra,
    orders: Mine<crate::workers::WorkerOrders>,
    stats: Mine<crate::stats::GameStats>,
    priorities: Mine<crate::orders::Orders>,
    buildings: Query<(
        &crate::buildings::Building,
        &vs_core::NetId,
        Option<&vs_combat::Turret>,
        Option<&crate::buildings::Farm>,
        Option<&vs_power::Powered>,
        Option<&crate::storage::Store>,
        Option<&crate::turrets::TurretMount>,
        Has<crate::turrets::Ruin>,
        Option<&Owner>,
    )>,
    all_workers: Query<(&Worker, Option<&Owner>)>,
    all_stores: Query<(&crate::storage::Store, Has<crate::keep::KeepBuilding>, Option<&Owner>)>,
    all_soldiers: Query<Option<&Owner>, With<crate::military::Soldier>>,
    all_enemies: Query<Option<&crate::enemy::WaveOf>, With<Enemy>>,
) {
    // The local player's share: their units, stores and houses, the enemies of their waves.
    let me = waves.player();
    let mine = |o: Option<&Owner>| o.map_or(PlayerId(0), |o| o.0) == me;
    let workers: Vec<&Worker> = all_workers.iter().filter(|(_, o)| mine(*o)).map(|(w, _)| w).collect();
    let stores: Vec<(&crate::storage::Store, bool)> = all_stores.iter().filter(|(.., o)| mine(*o)).map(|(s, k, _)| (s, k)).collect();
    let soldiers = all_soldiers.iter().filter(|o| mine(*o)).count();
    let enemies = all_enemies.iter().filter(|w| w.map_or(PlayerId(0), |w| w.0) == me).count();
    // The status line and the keep: from the records once they've come (any client could
    // show them so), else from the mirror.
    let line = match extra.records.as_deref().and_then(|r| r.player.as_ref().map(|p| (r, p))) {
        Some((r, p)) => {
            let c = r.count(&extra.book, me.0);
            (p.wave.number, c.enemies as usize, c.workers as usize, c.soldiers as usize, r.jobs_left() as usize, (p.keep.hp, p.keep.max_hp))
        }
        None => (waves.wave, enemies, workers.len(), soldiers, jobs.board.len(), (keep.hp, keep.max_hp)),
    };
    let (wave, enemies, worker_count, soldiers, jobs_left, keep_hp) = line;
    let h = &mut *hud;
    h.status.clear();
    let _ = write!(h.status, "Wave {wave} · Enemies {enemies} · Workers {worker_count} · Soldiers {soldiers} · Jobs {jobs_left}");
    let _ = write!(h.status, " · {}", crate::daylight::clock_text(extra.time.tick));
    h.status_short = format!("Wave {wave} · Enemies {enemies} · {}", crate::daylight::clock_text(extra.time.tick).replacen("Day ", "D", 1));
    h.keep_hp = keep_hp;

    // The resources panel: from the records once they've come, else from the mirror.
    let from_records = extra.records.as_deref().and_then(|r| r.player.as_ref());
    h.resources.clear();
    for (r, name) in ALL {
        let value = match from_records {
            Some(p) => p.stock.iter().find(|(x, _)| x.id() == r).map_or(0, |(_, n)| *n),
            None => stock.0.get(r),
        };
        h.resources.push(ResourceView { icon: resource_icon(r), name, value: value.to_string(), warn: false });
    }
    let (supply, demand, short) = match from_records {
        Some(p) => (p.power.supply as f32, p.power.demand as f32, p.power.short),
        // (Each player's own grid.)
        None => {
            let g = extra.power.of(me.0 as u32);
            (g.supply, g.demand, g.unmet > 0.0)
        }
    };
    h.resources.push(ResourceView { icon: "⚡", name: "Power (supply / demand)", value: format!("{supply:.0}/{demand:.0}"), warn: short });
    let pop = match from_records {
        Some(p) => crate::players::population::Population { units: p.population.units, queued: p.population.queued, cap: p.population.cap },
        None => crate::players::population::count(
            workers.len() + soldiers,
            buildings.iter().filter(|(.., o)| mine(*o)).map(|(b, ..)| b),
            extra.demands.iter().filter(|(_, o)| mine(*o)).map(|(d, _)| d),
            &extra.book,
        ),
    };
    h.resources.push(ResourceView {
        icon: "🏠",
        name: "Population (workers and soldiers; +N: being trained; the keep has room for 10, each house 5 more)",
        // Units there are; those still being trained show apart until they exist (they do
        // count toward the cap, so the warning includes them).
        value: if pop.queued > 0 { format!("{}+{}/{}", pop.units, pop.queued, pop.cap) } else { format!("{}/{}", pop.units, pop.cap) },
        warn: !pop.has_room(),
    });
    h.game_over = stats.over.then(|| crate::stats::summary(&stats, &waves, &stock, workers.len()));

    h.banner = match waves.phase {
        WavePhase::Intermission { remaining } => {
            let secs = remaining.ceil() as u32;
            format!("Build phase · wave {} in {}:{:02} (N to call it now)", waves.wave + 1, secs / 60, secs % 60)
        }
        WavePhase::GameOver => "The keep has fallen.".into(),
        _ => String::new(),
    };
    h.creative = extra.config.creative;
    if h.creative {
        h.banner = "Creative · no enemies".into();
    }
    // Goods workers are holding with no room for them anywhere.
    let full: Vec<&str> = crate::resources::ALL
        .iter()
        .filter(|(r, _)| workers.iter().any(|w| w.carrying.is_some_and(|c| c.0 == *r)) && stores.iter().all(|(s, _)| s.space_for(*r) == 0))
        .map(|(_, name)| *name)
        .collect();
    if !full.is_empty() {
        let msg = format!("No room for {}: build pallets (📦)", full.join(", ").to_lowercase());
        h.banner = if h.banner.is_empty() { msg } else { format!("{msg} · {}", h.banner) };
    }
    h.recalled = orders.recall;
    if orders.recall {
        h.banner = format!("Workers are sheltering in the keep · R to send them out{}", if h.banner.is_empty() { String::new() } else { format!(" · {}", h.banner) });
    }

    // Multiplayer: the players panel, and the tag over whatever was clicked.
    h.players.clear();
    if extra.keeps.len() > 1 {
        for (p, k) in extra.keeps.iter() {
            let owned = |o: Option<&Owner>| o.map_or(PlayerId(0), |o| o.0) == p;
            h.players.push(PlayerView {
                player: p.0,
                name: extra.names.display(p),
                color: crate::players::color_rgb(p),
                you: p == me,
                keep: (k.hp / k.max_hp.max(1.0)).clamp(0.0, 1.0),
                fallen: k.destroyed() || extra.all_waves.get(p).is_some_and(|w| w.phase == WavePhase::GameOver),
                away: !extra.presence.here(p),
                team: (extra.config.mode == crate::maps::MatchMode::LastKeepStanding).then(|| extra.config.teams.get(p.index()).copied().unwrap_or(0)).filter(|t| *t > 0),
                workers: all_workers.iter().filter(|(_, o)| owned(*o)).count() as u32,
                soldiers: all_soldiers.iter().filter(|o| owned(*o)).count() as u32,
                wave: extra.all_waves.get(p).map_or(0, |w| w.wave),
            });
        }
    }
    let mine_charges = extra.charges.iter().filter(|(_, o)| o.0 == me);
    h.charges = mine_charges.fold((0, 0), |(n, lit), (c, _)| (n + 1, lit + u32::from(c.fuse.is_some())));
    let goods = |(r, n): (vs_economy::ResourceId, u32)| format!("{n} {}", crate::resources::name(r).to_lowercase());
    h.offers = extra
        .offers
        .open
        .iter()
        .filter(|o| o.from == me || o.to == me)
        .map(|o| OfferView {
            id: o.id,
            text: if o.to == me {
                format!("{} offers {} for {}", extra.names.display(o.from), goods(o.give), goods(o.want))
            } else {
                format!("You offer {} {} for {}", extra.names.display(o.to), goods(o.give), goods(o.want))
            },
            incoming: o.to == me,
            secs_left: (o.until.saturating_sub(extra.time.tick) as f32 / crate::FIXED_HZ) as u32,
        })
        .collect();
    h.tag = controls.inspected.as_ref().zip(controls.inspected_screen).map(|(i, at)| TagView {
        text: if extra.keeps.len() > 1 { format!("{} · {}", i.what, owner_label(&extra.names, i.owner, me)) } else { i.what.clone() },
        color: crate::players::color_rgb(i.owner),
        at: [at.x, at.y],
    });

    h.tool = Tool::ALL.iter().position(|&t| t == controls.tool).unwrap_or(0);
    let train = cost_text(&train_cost());
    h.hint = format!("{} · T: train worker ({train}) · Space: build menu", controls.tool.hint());
    h.xray = controls.xray;
    if let Tool::Building(k) = controls.tool {
        h.hint = format!("{} · {} · costs {}", k.description(), controls.tool.hint(), cost_text(&extra.book.cost(k)));
    }
    h.materials.clear();
    if controls.tool.lays_blocks() {
        let m = controls.material;
        h.hint = format!("{} · {} ({})", controls.tool.hint(), m.name(), cost_text(&vs_economy::Cost::of(&[m.cost()])));
        h.materials = crate::materials::Material::ALL
            .iter()
            .enumerate()
            .map(|(i, &mat)| {
                let def = extra.registry.get(mat.block(&extra.blocks));
                MaterialView {
                    index: i as u8,
                    name: mat.name(),
                    color: def.side_color.unwrap_or(def.color),
                    cost: cost_text(&vs_economy::Cost::of(&[mat.cost()])),
                    active: mat == m,
                }
            })
            .collect();
    }
    h.select_rect = controls.select_rect.map(|(a, b)| [a.x, a.y, b.x, b.y]);
    h.menu = menu.open.then_some(*menu);
    {
        let mut remaining: std::collections::BTreeMap<u32, (u32, u32)> = std::collections::BTreeMap::new();
        // Where each order's work is: the middle of its remaining job sites.
        let mut sites: std::collections::BTreeMap<u32, (vs_core::glam::Vec3, u32)> = std::collections::BTreeMap::new();
        for (_, j) in jobs.board.iter() {
            let e = remaining.entry(j.group).or_default();
            e.0 += 1;
            e.1 += j.claimed_by.is_some() as u32;
            let s = sites.entry(j.group).or_default();
            s.0 += j.site;
            s.1 += 1;
        }
        h.keep_upgrade = keep.upgrading.map(|left| (keep.level + 1, (1.0 - left / crate::keep::UPGRADE_SECS).clamp(0.0, 1.0), left));
        // The job panel: from the records once they've come, else from the mirror.
        if let Some((r, p)) = extra.records.as_deref().and_then(|r| r.player.as_ref().map(|p| (r, p))) {
            let worker_count = worker_count as u32;
            h.free_workers = p.free_workers;
            h.orders = r
                .orders
                .iter()
                .filter_map(|o| {
                    let left = o.total.saturating_sub(o.done);
                    (left > 0 || !o.permanent).then(|| OrderView {
                        id: o.order,
                        label: o.label.clone(),
                        remaining: left,
                        total: o.total,
                        workers: o.busy,
                        cap: o.max,
                        reserved: o.workers,
                        limit: o.max.unwrap_or(worker_count).min(worker_count),
                        all_workers: worker_count,
                        permanent: o.permanent,
                        focus: o.focus.map(|f| [f[0] + 0.5, f[1], f[2] + 0.5]),
                    })
                })
                .collect();
        } else {
            let worker_count = workers.len() as u32;
            h.free_workers = priorities.free();
            h.orders = priorities
                .list
                .iter()
                .filter_map(|o| {
                    let (left, busy) = remaining.get(&o.id).copied().unwrap_or((0, 0));
                    // Standing orders only show while they have work.
                    (left > 0 || !o.permanent).then(|| OrderView {
                        id: o.id,
                        label: o.label.clone(),
                        remaining: left,
                        total: o.total.max(left),
                        workers: busy,
                        cap: o.cap,
                        reserved: o.reserved,
                        limit: o.cap.unwrap_or(worker_count).min(worker_count),
                        all_workers: worker_count,
                        permanent: o.permanent,
                        focus: sites.get(&o.id).map(|(sum, n)| (*sum / *n as f32).to_array()),
                    })
                })
                .collect();
        }
    }
    h.building = controls.selected_building.and_then(|id| buildings.iter().find(|(_, n, ..)| **n == id)).map(|(b, id, turret, farm, powered, store, mount, ruined, owner)| {
        let health = mount.map(|m| crate::turrets::health(m, &extra.damage, &extra.registry, &extra.blocks));
        let repair = health.filter(|h| *h < 1.0).map(|h| {
            let cost = crate::turrets::repair_cost(h);
            (format!("Repair ({})", cost_text(&cost)), stock.0.can_afford(&cost))
        });
        let rebuild = ruined.then(|| (format!("Rebuild ({})", cost_text(&b.cost(&extra.book))), stock.0.can_afford(&b.cost(&extra.book))));
        let detail = if ruined {
            "Ruined: its pillar was broken".to_string()
        } else if !b.complete {
            "Under construction".to_string()
        } else if let Some((_, f)) = extra.forges.iter().find(|(n, _)| *n == id) {
            let bars = store.map_or(0, |s| s.items.get(crate::resources::BARS));
            let more = if f.ordered { " (more on the way)" } else { "" };
            format!("Smiths {}/{} · iron and wood for {} bars{more} · {bars} 🔩 here", f.assigned, crate::forge::MAX_SMITHS, f.ore)
        } else if let Some(t) = turret {
            let power = match powered {
                Some(p) if !p.0 => " · NO POWER",
                Some(_) => " · powered",
                None => "",
            };
            let health = health.map_or(String::new(), |h| format!("Health {:.0}% · ", h * 100.0));
            format!("{health}Range {:.0} · damage {:.1} every {:.1}s{power}", t.stats.range, t.stats.damage, t.stats.fire_interval)
        } else if let Some(s) = store {
            store_text(s)
        } else if let Some(f) = farm {
            format!("Crops {:.0}% grown", f.growth * 100.0)
        } else if b.kind == crate::buildings::BuildingKind::Workshop {
            let u = &extra.upgrades;
            format!("All turrets: damage +{}% · range +{}% · fire rate level {}", 25 * u.damage as u32, 10 * u.range as u32, u.fire_rate)
        } else {
            b.kind.description().to_string()
        };
        BuildingView {
            name: b.kind.name().to_string(),
            owner: (extra.keeps.len() > 1).then(|| owner.map_or(PlayerId(0), |o| o.0)).map(|p| (owner_label(&extra.names, p, me), crate::players::color_rgb(p))),
            detail,
            can_move: b.kind.footprint() == vs_core::glam::IVec2::ONE && !ruined && b.kind != crate::buildings::BuildingKind::Turret(crate::turrets::TurretKind::Naval),
            repair,
            rebuild,
            actions: match b.kind {
                crate::buildings::BuildingKind::TradingPost if b.complete => {
                    let mut v = trade_buttons(&extra.market, &stock);
                    v.extend(market_buttons(&extra.markets, &extra.traders, *id, b.center(), keep.level, &stock));
                    v
                }
                crate::buildings::BuildingKind::Workshop if b.complete => upgrade_buttons(&extra.upgrades, &stock, keep.level),
                crate::buildings::BuildingKind::Blacksmith if b.complete => smith_buttons(extra.forges.iter().find(|(n, _)| *n == id).map_or(0, |(_, f)| f.assigned)),
                crate::buildings::BuildingKind::House | crate::buildings::BuildingKind::Windmill if b.complete && !ruined => building_upgrade_button(b, keep.level, &stock).into_iter().collect(),
                k if b.complete && crate::routes::can_route(k) => {
                    let mut v = Vec::new();
                    if k == crate::buildings::BuildingKind::TownCenter {
                        v.extend(center_buttons(&stock, pop.has_room()));
                    }
                    let route = extra.routes.iter().find(|(_, n)| *n == id).map(|(r, _)| r);
                    let dest = route.and_then(|r| buildings.iter().find(|(_, n, ..)| **n == r.to)).map(|(d, ..)| d.kind.name());
                    v.extend(route_buttons(route, dest, controls.routing == Some(*id)));
                    v
                }
                _ => Vec::new(),
            },
            can_destroy: true,
            upgrade: None,
            vehicle: match b.kind {
                crate::buildings::BuildingKind::CartDepot if b.complete => Some((format!("Build cart ({})", cost_text(&crate::transport::cart_cost())), stock.0.can_afford(&crate::transport::cart_cost()))),
                crate::buildings::BuildingKind::Dock if b.complete => Some((format!("Build boat ({})", cost_text(&crate::transport::boat_cost())), stock.0.can_afford(&crate::transport::boat_cost()))),
                _ => None,
            },
            moving: controls.moving == Some(*id),
            at: controls.selected_screen.map(|p| [p.x, p.y]),
        }
    });
    if controls.keep_selected {
        let cellar = stores.iter().find(|(_, k)| *k).map_or(String::new(), |(s, _)| format!(" · cellar: {}", store_text(s)));
        let hp = format!("HP {:.0}/{:.0}{cellar}", keep.hp, keep.max_hp);
        let (detail, upgrade) = match (keep.upgrading, keep.next_upgrade()) {
            (Some(left), _) => {
                let done = 1.0 - left / crate::keep::UPGRADE_SECS;
                (format!("{hp} · upgrading to level {}… {:.0}s", keep.level + 1, left.ceil()), Some((format!("Upgrading… {:.0}%", done * 100.0), false)))
            }
            (None, Some((cost, unlocks))) => {
                (format!("{hp} · {unlocks}"), Some((format!("Upgrade ({})", cost_text(&cost)), stock.0.can_afford(&cost))))
            }
            (None, None) => (format!("{hp} · fully upgraded"), None),
        };
        h.building = Some(BuildingView {
            name: format!("Keep · level {}", keep.level),
            owner: (extra.keeps.len() > 1).then(|| (owner_label(&extra.names, me, me), crate::players::color_rgb(me))),
            detail,
            can_move: false,
            can_destroy: false,
            upgrade,
            vehicle: None,
            repair: None,
            rebuild: None,
            actions: Vec::new(),
            moving: false,
            at: controls.selected_screen.map(|p| [p.x, p.y]),
        });
    }
    if controls.routing.is_some() {
        h.hint = "Click the pallet, dock, camp or town center to ferry goods to · Esc or right-click to cancel".into();
    } else if controls.moving.is_some() {
        h.hint = "Click where to move it · Esc or right-click to cancel".into();
    } else if controls.defending {
        h.hint = "Click the spot to defend · Esc or right-click to cancel".into();
    } else if controls.selected_soldiers > 0 {
        h.hint = format!("{} soldier(s) selected · Right-click: move · G: defend a spot", controls.selected_soldiers);
    }

    let (wall_r, wall_n) = crate::workers::wall_cost();
    let per_block = format!("{wall_n} {} per block", crate::resources::name(wall_r).to_lowercase());
    h.tools = Tool::ALL
        .iter()
        .enumerate()
        .map(|(i, &t)| {
            let (detail, available) = match t {
                Tool::Select => ("Select and move workers".to_string(), true),
                Tool::Dig => ("Stone, iron and gold".into(), true),
                Tool::Tunnel => ("Free · yields stone".into(), true),
                Tool::Dynamite => (format!("{} per charge", cost_text(&crate::dynamite::charge_cost())), stock.0.can_afford(&crate::dynamite::charge_cost())),
                Tool::Ladder => ("1 wood per rung · up the side of a wall or cliff, as high as it goes".into(), stock.0.get(crate::resources::WOOD) >= 1),
                Tool::Level => ("Dig and fill to one height · earth is free".into(), true),
                Tool::Chop => ("Wood".into(), true),
                Tool::Deconstruct => ("Refunds stone".into(), true),
                Tool::Wall | Tool::Block | Tool::Shape(_) => ("1 stone or wood per block · pick the material when it's chosen".into(), true),
                Tool::Stairs | Tool::Door => (per_block.clone(), stock.0.get(wall_r) >= wall_n),
                Tool::Bridge => (format!("{per_block}, three in ten free"), stock.0.get(wall_r) >= wall_n),
                Tool::Building(k) if keep.level < k.keep_level() => (format!("🔒 Needs keep level {} · {}", k.keep_level(), k.description()), false),
                Tool::Building(k) => (format!("{} · {}", cost_text(&extra.book.cost(k)), k.description()), stock.0.can_afford(&extra.book.cost(k))),
            };
            ToolView { index: i as u8, hotkey: Tool::hotkey(i), icon: t.icon(), name: t.name(), group: t.group(), detail, available }
        })
        .collect();
    let (tc, rc) = (train_cost(), crate::military::recruit_cost());
    h.room = pop.cap.saturating_sub(pop.units + pop.queued);
    h.tools.push(ToolView {
        index: UI_TRAIN_WORKER,
        hotkey: None,
        icon: "👷",
        name: "Train worker",
        group: "Units",
        detail: if pop.has_room() { format!("{} · T · Shift: 5", cost_text(&tc)) } else { "No room: build houses".to_string() },
        available: stock.0.can_afford(&tc) && pop.has_room(),
    });
    h.tools.push(ToolView {
        index: UI_RECRUIT_SOLDIER,
        hotkey: None,
        icon: "🗡️",
        name: "Recruit soldier",
        group: "Units",
        detail: if pop.has_room() { format!("{} · Y · Shift: 5", cost_text(&rc)) } else { "No room: build houses".to_string() },
        available: stock.0.can_afford(&rc) && pop.has_room(),
    });
    let ac = crate::military::archer_cost();
    h.tools.push(ToolView {
        index: UI_RECRUIT_ARCHER,
        hotkey: None,
        icon: "🏹",
        name: "Recruit archer",
        group: "Units",
        detail: if pop.has_room() { format!("{} · U · Shift: 5 · shoots from range, frail up close", cost_text(&ac)) } else { "No room: build houses".to_string() },
        available: stock.0.can_afford(&ac) && pop.has_room(),
    });
    h.pending = controls.pending.as_ref().map(|o| PendingView {
        text: o.summary.clone(),
        allowed: o.allowed,
        adjustable: o.dig.is_some() || o.wall.is_some(),
        at: controls.pending_screen.map(|p| [p.x, p.y]),
    });
}

/// A trading post's buttons: sell and buy for each good, at today's prices.
fn trade_buttons(market: &crate::trade::Market, stock: &Stockpile) -> Vec<CardButton> {
    let gold = crate::resources::GOLD;
    let mut v = Vec::new();
    for (i, &(r, _, _, g)) in crate::trade::GOODS.iter().enumerate() {
        let (icon, name) = (resource_icon(r), crate::resources::name(r).to_lowercase());
        let (sell, buy) = (market.sell_amount(i), market.buy_amount(i));
        let a_gold = if g == 1 { "a gold".to_string() } else { format!("{g} gold") };
        v.push(CardButton {
            code: UI_TRADE + i as u8 * 2,
            label: format!("Sell {sell} {icon} {name} → {g} 🪙"),
            title: format!("Merchants want {sell} {name} for {a_gold} (more after each sale)"),
            style: "sell",
            available: stock.0.get(r) >= sell,
        });
        v.push(CardButton {
            code: UI_TRADE + i as u8 * 2 + 1,
            label: format!("Buy {buy} {icon} {name} ← {g} 🪙"),
            title: format!("Merchants give {buy} {name} for {a_gold} (fewer after each purchase)"),
            style: "buy",
            available: stock.0.get(gold) >= g,
        });
    }
    v
}

/// A trading post's trade-cart buttons: one per neutral market.
fn market_buttons(markets: &crate::markets::NeutralMarkets, traders: &Query<&crate::markets::Trader>, post: vs_core::NetId, at: vs_core::glam::Vec3, keep_level: u8, stock: &Stockpile) -> Vec<CardButton> {
    use crate::markets::{distance, trade_cart_cost, trip_gold};
    let cost = trade_cart_cost();
    let unlocked = keep_level >= crate::keep::INDUSTRY_LEVEL;
    markets
        .0
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let d = distance(at, m);
            let gold = trip_gold(d);
            let mine: Vec<_> = traders.iter().filter(|t| t.post == post && t.market as usize == i).collect();
            let carts = if mine.is_empty() { String::new() } else { format!(" · {} 🛒", mine.len()) };
            let road = if mine.iter().any(|t| t.blocked) { " · ⚠ no road: bridge the river?" } else { "" };
            let label = if unlocked {
                format!("🛒 {} · {:.0} away · {gold} 🪙/trip{carts}{road}", m.name, d)
            } else {
                format!("🛒 {} · 🔒 keep level {}", m.name, crate::keep::INDUSTRY_LEVEL)
            };
            CardButton {
                code: UI_MARKET + i as u8,
                label,
                title: format!("Send a trade cart ({}): it goes to {} and back for ever, bringing {gold} gold a trip. Carts can't wade: rivers need a bridge", cost_text(&cost), m.name),
                style: "wide",
                available: unlocked && stock.0.can_afford(&cost),
            }
        })
        .collect()
}

/// A blacksmith's buttons: one smith fewer or more.
fn smith_buttons(assigned: u8) -> Vec<CardButton> {
    use crate::forge::{BAR_IRON, BAR_WOOD, FORGE_SECS, MAX_SMITHS};
    let title = format!("Each smith forges a bar from {BAR_IRON} iron and {BAR_WOOD} wood every {FORGE_SECS:.0} s");
    vec![
        CardButton { code: UI_SMITH_LESS, label: "− Smith".into(), title: title.clone(), style: "sell", available: assigned > 0 },
        CardButton { code: UI_SMITH_MORE, label: "+ Smith".into(), title, style: "buy", available: assigned < MAX_SMITHS },
    ]
}

/// A town center's buttons: train a worker, recruit a soldier (five with Shift held).
fn center_buttons(stock: &Stockpile, room: bool) -> Vec<CardButton> {
    let (tc, rc) = (train_cost(), crate::military::recruit_cost());
    let why = if room { " · Shift-click: 5" } else { " · no room: build houses" };
    vec![
        CardButton { code: UI_CENTER_TRAIN, label: format!("👷 Train worker ({})", cost_text(&tc)), title: format!("A worker steps out of the doorway{why}"), style: "half", available: room && stock.0.can_afford(&tc) },
        CardButton { code: UI_CENTER_RECRUIT, label: format!("🗡️ Recruit soldier ({})", cost_text(&rc)), title: format!("A soldier steps out of the doorway{why}"), style: "half", available: room && stock.0.can_afford(&rc) },
        CardButton {
            code: UI_CENTER_ARCHER,
            label: format!("🏹 Recruit archer ({})", cost_text(&crate::military::archer_cost())),
            title: format!("An archer steps out of the doorway{why}"),
            style: "half",
            available: room && stock.0.can_afford(&crate::military::archer_cost()),
        },
    ]
}

/// A store's route buttons: start one, or where it goes (change, stop) and a cap per good.
fn route_buttons(route: Option<&crate::routes::Route>, dest: Option<&str>, picking: bool) -> Vec<CardButton> {
    if picking {
        return vec![CardButton { code: UI_ROUTE_NEW, label: "Click the store to ferry goods to… (Esc cancels)".into(), title: "Any pallet, dock, camp or town center of yours".into(), style: "wide", available: false }];
    }
    let Some(route) = route else {
        return vec![CardButton {
            code: UI_ROUTE_NEW,
            label: "➜ Ferry goods from here…".into(),
            title: "Carts (boats, dock to dock) carry the goods you pick from the stores around here to the stores around another one".into(),
            style: "wide",
            available: true,
        }];
    };
    let mut v = vec![
        CardButton { code: UI_ROUTE_NEW, label: format!("➜ To {}: change", dest.unwrap_or("?")), title: "Pick another store to ferry to".into(), style: "half", available: true },
        CardButton { code: UI_ROUTE_STOP, label: "Stop route".into(), title: "Vehicles stop ferrying from here".into(), style: "half", available: true },
    ];
    for (i, (r, name)) in crate::resources::ALL.iter().enumerate() {
        let cap = route.cap(*r);
        v.push(CardButton {
            code: UI_ROUTE_GOOD + i as u8,
            label: format!("{} {name}: {}", resource_icon(*r), crate::routes::cap_text(cap)),
            title: "Click to change how much of it to keep at the far end".into(),
            style: "half",
            available: true,
        });
    }
    v
}

/// The upgrade button on a house's or windmill's card.
fn building_upgrade_button(b: &crate::buildings::Building, keep_level: u8, stock: &Stockpile) -> Option<CardButton> {
    use crate::buildings::BuildingKind;
    let cost = b.kind.upgrade_cost()?;
    let (label, available) = if b.upgraded {
        ("Upgraded ✓".to_string(), false)
    } else if b.upgrading {
        ("Upgrading…".to_string(), false)
    } else if keep_level < BuildingKind::UPGRADE_LEVEL {
        (format!("Upgrade · 🔒 keep level {}", BuildingKind::UPGRADE_LEVEL), false)
    } else {
        (format!("Upgrade ({})", cost_text(&cost)), stock.0.can_afford(&cost))
    };
    Some(CardButton { code: UI_BUILDING_UPGRADE, label, title: b.kind.upgrade_effect().to_string(), style: "wide", available })
}

/// A workshop's buttons: the next level of each upgrade track.
fn upgrade_buttons(upgrades: &crate::workshop::TurretUpgrades, stock: &Stockpile, keep_level: u8) -> Vec<CardButton> {
    use crate::workshop::Upgrade;
    Upgrade::ALL
        .iter()
        .enumerate()
        .map(|(i, &u)| {
            let level = upgrades.level(u);
            let (label, available) = if level >= Upgrade::MAX_LEVEL {
                (format!("{} {level}/{} · done", u.name(), Upgrade::MAX_LEVEL), false)
            } else if keep_level < Upgrade::keep_level(level + 1) {
                (format!("{} {}/{} · 🔒 keep level {}", u.name(), level + 1, Upgrade::MAX_LEVEL, Upgrade::keep_level(level + 1)), false)
            } else {
                let cost = u.cost(level + 1);
                (format!("{} {}/{} · {}", u.name(), level + 1, Upgrade::MAX_LEVEL, cost_text(&cost)), stock.0.can_afford(&cost))
            };
            CardButton { code: UI_UPGRADE + i as u8, label, title: format!("Every turret: {} per level", u.effect()), style: "wide", available }
        })
        .collect()
}

pub fn resource_icon(r: vs_economy::ResourceId) -> &'static str {
    use crate::resources::{BARS, FOOD, GOLD, IRON, STONE, WOOD};
    match r {
        r if r == BARS => "🔩",
        r if r == STONE => "🪨",
        r if r == WOOD => "🪵",
        r if r == IRON => "⛓️",
        r if r == GOLD => "🪙",
        r if r == FOOD => "🌾",
        _ => "•",
    }
}

/// What a store holds, e.g. "120/200 wood" or "Wood 40 · stone 12 (100 each)".
fn store_text(s: &crate::storage::Store) -> String {
    if s.single {
        return match s.resource() {
            Some(r) => format!("{}/{} {}", s.total(), s.capacity, crate::resources::name(r).to_lowercase()),
            None => format!("Empty · holds {} of one resource", s.capacity),
        };
    }
    let held: Vec<String> = crate::resources::ALL
        .iter()
        .filter(|(r, _)| s.items.get(*r) > 0)
        .map(|(r, name)| format!("{name} {}", s.items.get(*r)))
        .collect();
    if held.is_empty() { format!("Empty · {} of each", s.capacity) } else { format!("{} ({} each)", held.join(" · "), s.capacity) }
}
