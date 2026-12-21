
use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};

use crate::FrameSet;
use crate::controls::{Controls, Tool, cost_text};
use crate::menu::Menu;
use crate::players::PlayerId;
use crate::resources::{ALL, Stockpile};
use crate::workers::train_cost;

/// Text and UI state for the platform layer to display. Plain data, so the game doesn't
/// depend on any UI technology. Icons go by name (`crates/web/icons.svg`); in a text,
/// `:name:` stands for one.
#[derive(Resource, Default)]
pub struct HudState {
    /// X-ray on, cutting above this level.
    pub xray: Option<i32>,
    /// Units there's still room for (counting those being trained).
    pub room: u32,
    /// The game at a glance: wave, enemies, units, jobs left.
    pub stats: Vec<ResourceView>,
    /// Day and time of day.
    pub clock: String,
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
/// Keep card: pick its muster point; clear it.
pub const UI_KEEP_MUSTER: u8 = 218;
pub const UI_KEEP_MUSTER_CLEAR: u8 = 219;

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
    /// A dig order: whether it leaves steps down into the pit (offers the toggle).
    pub steps: Option<bool>,
    pub at: Option<[f32; 2]>,
}

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<HudState>();
        app.frame.add_systems(update_hud.in_set(FrameSet::Draw));
    }
}

/// More of what the HUD reads (bundled: a system takes at most 16 parameters).
#[derive(bevy_ecs::system::SystemParam)]
struct HudExtra<'w> {
    /// The game's rules (costs, room).
    book: Res<'w, crate::rules::RuleBook>,
    registry: Res<'w, vs_voxel::BlockRegistry>,
    blocks: Res<'w, crate::world::Blocks>,
    time: Res<'w, vs_core::Time>,
    config: Res<'w, crate::maps::GameConfig>,
    markets: Res<'w, crate::markets::NeutralMarkets>,
    /// The game as the feed's records tell it: everything the HUD shows.
    records: Res<'w, crate::records::Records>,
}

/// "Blue player (you)": a player's name, with "(you)" for the local one.
fn owner_label(names: &dyn Fn(PlayerId) -> String, p: PlayerId, me: PlayerId) -> String {
    let name = names(p);
    if p == me { format!("{name} (you)") } else { name }
}

/// What a store holds, e.g. "120/200 wood" or "Wood 40 · stone 12 (100 each)".
fn store_text(held: &[crate::view::Amount], capacity: u32, single: bool) -> String {
    let total: u32 = held.iter().map(|(_, n)| n).sum();
    if single {
        return match held.iter().find(|(_, n)| *n > 0) {
            Some((r, _)) => format!("{total}/{capacity} {}", crate::resources::name(r.id()).to_lowercase()),
            None => format!("Empty · holds {capacity} of one resource"),
        };
    }
    let list: Vec<String> = held.iter().filter(|(_, n)| *n > 0).map(|(r, n)| format!("{} {n}", crate::resources::name(r.id()))).collect();
    if list.is_empty() { format!("Empty · {capacity} of each") } else { format!("{} ({capacity} each)", list.join(" · ")) }
}

/// The end-of-game summary rows, from the player's own state.
pub fn summary(p: &crate::view::Player, workers_alive: u32) -> Vec<(String, String)> {
    let s = &p.stats;
    let mut rows = vec![
        ("Time survived".to_string(), format!("{}:{:02}", s.seconds / 60, s.seconds % 60)),
        ("Waves reached".to_string(), p.wave.number.to_string()),
        ("Enemies killed".to_string(), s.enemies_killed.to_string()),
        ("Workers trained".to_string(), s.workers_trained.to_string()),
        ("Workers lost".to_string(), s.workers_lost.to_string()),
        ("Workers remaining".to_string(), workers_alive.to_string()),
        ("Buildings built".to_string(), s.buildings_built.to_string()),
        ("Soldiers recruited".to_string(), s.soldiers_recruited.to_string()),
        ("Soldiers lost".to_string(), s.soldiers_lost.to_string()),
    ];
    for (r, name) in ALL {
        let n = s.gathered.iter().find(|(g, _)| g.id() == r).map_or(0, |(_, n)| *n);
        rows.push((format!("{name} gathered"), n.to_string()));
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn update_hud(mut hud: ResMut<HudState>, controls: Res<Controls>, menu: Res<Menu>, extra: HudExtra) {
    let _profile = vs_core::profile::scope("page: update_hud");
    use crate::view::{Stage, Thing, WavePhase as Phase};
    let r = &*extra.records;
    let me = crate::known::me(r);
    let Some(p) = r.player.as_ref() else {
        // (Nothing to show until the game's first records have come.)
        return;
    };
    let keep = crate::known::my_keep(r);
    let stock = crate::known::stockpile(r);
    let book = &*extra.book;
    let names = |q: PlayerId| r.players.iter().find(|s| s.player == q.0).map_or_else(|| format!("Player {}", q.0 + 1), |s| s.name.clone());
    let multiplayer = r.players.len() > 1;
    let census = r.count(book, me.0);
    let my_units: Vec<&crate::view::Unit> = r.units().filter(|u| u.owner == Some(me.0)).collect();

    let h = &mut *hud;
    h.stats.clear();
    let mut stat = |icon, name, value: String| h.stats.push(ResourceView { icon, name, value, warn: false });
    if !extra.config.creative {
        stat("wave", "Wave", p.wave.number.to_string());
        stat("enemy", "Enemies", census.enemies.to_string());
    }
    stat("worker", "Workers", census.workers.to_string());
    stat("soldier", "Soldiers", census.soldiers.to_string());
    stat("jobs", "Jobs left", r.jobs_left().to_string());
    h.clock = crate::daylight::clock_text(extra.time.tick);
    h.keep_hp = (p.keep.hp, p.keep.max_hp);

    h.resources.clear();
    for (res, name) in ALL {
        h.resources.push(ResourceView { icon: resource_icon(res), name, value: crate::known::stock(r, res).to_string(), warn: false });
    }
    h.resources.push(ResourceView { icon: "power", name: "Power (supply / demand)", value: format!("{}/{}", p.power.supply, p.power.demand), warn: p.power.short });
    let pop = crate::players::population::Population { units: p.population.units, queued: p.population.queued, cap: p.population.cap };
    h.resources.push(ResourceView {
        icon: "house",
        name: "Population (workers and soldiers; +N: being trained; the keep has room for 10, each house 5 more)",
        value: if pop.queued > 0 { format!("{}+{}/{}", pop.units, pop.queued, pop.cap) } else { format!("{}/{}", pop.units, pop.cap) },
        warn: !pop.has_room(),
    });
    h.game_over = p.over.then(|| summary(p, census.workers));

    h.banner = match (p.wave.phase, p.wave.seconds_left) {
        (Phase::Waiting, Some(secs)) => format!("Build phase · wave {} in {}:{:02} (N to call it now)", p.wave.number + 1, secs / 60, secs % 60),
        (Phase::Over, _) => "The keep has fallen.".into(),
        _ => String::new(),
    };
    h.creative = extra.config.creative;
    if h.creative {
        h.banner = "Creative · no enemies".into();
    }
    // Goods workers are holding with no room for them anywhere.
    let room_for = |res: vs_economy::ResourceId| {
        let in_keep = p.keep.space.iter().any(|(g, n)| g.id() == res && *n > 0);
        in_keep || r.buildings().any(|(b, ghost)| !ghost && b.owner == me.0 && b.space.iter().any(|(g, n)| g.id() == res && *n > 0))
    };
    let full: Vec<&str> = ALL.iter().filter(|(res, _)| my_units.iter().any(|u| u.carrying.is_some_and(|(g, _)| g.id() == *res)) && !room_for(*res)).map(|(_, name)| *name).collect();
    if !full.is_empty() {
        let msg = format!("No room for {}: build pallets (:pallet:)", full.join(", ").to_lowercase());
        h.banner = if h.banner.is_empty() { msg } else { format!("{msg} · {}", h.banner) };
    }
    h.recalled = p.recall;
    if p.recall {
        h.banner = format!("Workers are sheltering in the keep · R to send them out{}", if h.banner.is_empty() { String::new() } else { format!(" · {}", h.banner) });
    }

    // Multiplayer: the players panel, and the tag over whatever was clicked.
    h.players.clear();
    if multiplayer {
        for s in &r.players {
            let q = PlayerId(s.player);
            h.players.push(PlayerView {
                player: s.player,
                name: s.name.clone(),
                color: crate::players::color_rgb(q),
                you: q == me,
                keep: (s.hp / s.max_hp.max(1.0)).clamp(0.0, 1.0),
                fallen: s.fallen,
                away: s.away,
                team: s.team,
                workers: s.workers,
                soldiers: s.soldiers,
                wave: s.wave,
            });
        }
    }
    h.charges = r.things.values().fold((0, 0), |(n, lit), t| match t {
        Thing::Charge(c) if c.owner == me.0 => (n + 1, lit + u32::from(c.lit)),
        _ => (n, lit),
    });
    let goods = |(g, n): crate::view::Amount| format!("{n} {}", crate::resources::name(g.id()).to_lowercase());
    h.offers = p
        .offers
        .iter()
        .map(|o| OfferView {
            id: o.id,
            text: if o.to == me.0 {
                format!("{} offers {} for {}", names(PlayerId(o.from)), goods(o.give), goods(o.want))
            } else {
                format!("You offer {} {} for {}", names(PlayerId(o.to)), goods(o.give), goods(o.want))
            },
            incoming: o.to == me.0,
            secs_left: o.seconds_left,
        })
        .collect();
    h.tag = controls.inspected.as_ref().zip(controls.inspected_screen).map(|(i, at)| TagView {
        text: if multiplayer { format!("{} · {}", i.what, owner_label(&names, i.owner, me)) } else { i.what.clone() },
        color: crate::players::color_rgb(i.owner),
        at: [at.x, at.y],
    });

    h.tool = Tool::ALL.iter().position(|&t| t == controls.tool).unwrap_or(0);
    let train = cost_text(&train_cost());
    h.hint = format!("{} · T: train worker ({train}) · Space or hold right-click: build menu", controls.tool.hint());
    h.xray = controls.xray;
    if let Tool::Building(k) = controls.tool {
        h.hint = format!("{} · {} · costs {}", k.description(), controls.tool.hint(), cost_text(&book.cost(k)));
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
                MaterialView { index: i as u8, name: mat.name(), color: def.side_color.unwrap_or(def.color), cost: cost_text(&vs_economy::Cost::of(&[mat.cost()])), active: mat == m }
            })
            .collect();
    }
    h.select_rect = controls.select_rect.map(|(a, b)| [a.x, a.y, b.x, b.y]);
    h.menu = menu.open.then_some(*menu);
    h.keep_upgrade = p.keep.upgrading.map(|left| {
        let left = left as f32;
        (p.keep.level + 1, (1.0 - left / crate::keep::UPGRADE_SECS).clamp(0.0, 1.0), left)
    });
    // The job panel.
    let worker_count = census.workers;
    h.free_workers = p.free_workers;
    h.orders = r
        .orders
        .iter()
        .filter_map(|o| {
            let left = o.total.saturating_sub(o.done);
            // Standing orders only show while they have work.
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

    let building = |id: u32| match r.things.get(&id) {
        Some(Thing::Building(b)) => Some(b),
        _ => None,
    };
    h.building = controls.selected_building.and_then(|id| building(id.0)).map(|b| {
        use crate::buildings::BuildingKind as B;
        let ruined = b.stage == Stage::Ruin;
        let complete = b.stage == Stage::Done;
        let health = b.turret.map(|t| t.health);
        let repair = health.filter(|h| *h < 1.0).map(|h| {
            let cost = crate::turrets::repair_cost(h);
            (format!("Repair ({})", cost_text(&cost)), stock.0.can_afford(&cost))
        });
        let cost = book.stats(b.kind, book.find_structure(&b.structure)).cost.clone();
        let rebuild = ruined.then(|| (format!("Rebuild ({})", cost_text(&cost)), stock.0.can_afford(&cost)));
        let detail = if ruined {
            "Ruined: its pillar was broken".to_string()
        } else if !complete {
            "Under construction".to_string()
        } else if let Some(f) = b.smiths {
            let bars = b.store.iter().find(|(g, _)| g.id() == crate::resources::BARS).map_or(0, |(_, n)| *n);
            let more = if f.ordered { " (more on the way)" } else { "" };
            format!("Smiths {}/{} · iron and wood for {} bars{more} · {bars} :bars: here", f.assigned, crate::forge::MAX_SMITHS, f.ore)
        } else if let Some(t) = b.turret {
            let power = match b.powered {
                Some(false) => " · NO POWER",
                Some(true) => " · powered",
                None => "",
            };
            let health = health.map_or(String::new(), |h| format!("Health {:.0}% · ", h * 100.0));
            format!("{health}Range {:.0} · damage {:.1} every {:.1}s{power}", t.range, t.damage, t.interval)
        } else if let Some(capacity) = b.capacity {
            store_text(&b.store, capacity, b.single)
        } else if let Some(g) = b.growth {
            format!("Crops {g}% grown")
        } else if b.kind == B::Workshop {
            let u = &p.research;
            format!("All turrets: damage +{}% · range +{}% · fire rate level {}", 25 * u.damage as u32, 10 * u.range as u32, u.fire_rate)
        } else {
            b.kind.description().to_string()
        };
        let upgrades = crate::workshop::TurretUpgrades { damage: p.research.damage, range: p.research.range, fire_rate: p.research.fire_rate };
        BuildingView {
            name: b.kind.name().to_string(),
            owner: multiplayer.then_some(PlayerId(b.owner)).map(|q| (owner_label(&names, q, me), crate::players::color_rgb(q))),
            detail,
            can_move: b.kind.footprint() == vs_core::glam::IVec2::ONE && !ruined && b.kind != B::Turret(crate::turrets::TurretKind::Naval),
            repair,
            rebuild,
            actions: match b.kind {
                B::TradingPost if complete => {
                    let mut v = trade_buttons(&p.trades, &stock);
                    v.extend(market_buttons(&extra.markets, r, b.id, crate::known::centre(b), keep.level, &stock));
                    v
                }
                B::Workshop if complete => upgrade_buttons(&upgrades, &stock, keep.level),
                B::Blacksmith if complete => smith_buttons(b.smiths.map_or(0, |s| s.assigned)),
                B::House | B::Windmill if complete => building_upgrade_button(b, keep.level, &stock).into_iter().collect(),
                k if complete && crate::routes::can_route(k) => {
                    let mut v = Vec::new();
                    if k == B::TownCenter {
                        v.extend(center_buttons(&stock, pop.has_room()));
                    }
                    let dest = b.route.as_ref().and_then(|f| building(f.to)).map(|d| d.kind.name());
                    v.extend(route_buttons(b.route.as_ref(), dest, controls.routing.is_some_and(|id| id.0 == b.id)));
                    v
                }
                _ => Vec::new(),
            },
            can_destroy: true,
            upgrade: None,
            vehicle: match b.kind {
                B::CartDepot if complete => Some((format!("Build cart ({})", cost_text(&crate::transport::cart_cost())), stock.0.can_afford(&crate::transport::cart_cost()))),
                B::Dock if complete => Some((format!("Build boat ({})", cost_text(&crate::transport::boat_cost())), stock.0.can_afford(&crate::transport::boat_cost()))),
                _ => None,
            },
            moving: controls.moving.is_some_and(|id| id.0 == b.id),
            at: controls.selected_screen.map(|p| [p.x, p.y]),
        }
    });
    if controls.keep_selected {
        let cellar = if p.keep.capacity > 0 { format!(" · cellar: {}", store_text(&p.keep.store, p.keep.capacity, false)) } else { String::new() };
        let hp = format!("HP {:.0}/{:.0}{cellar}", p.keep.hp, p.keep.max_hp);
        let (detail, upgrade) = match (keep.upgrading, keep.next_upgrade()) {
            (Some(left), _) => {
                let done = 1.0 - left / crate::keep::UPGRADE_SECS;
                (format!("{hp} · upgrading to level {}… {:.0}s", keep.level + 1, left.ceil()), Some((format!("Upgrading… {:.0}%", done * 100.0), false)))
            }
            (None, Some((cost, unlocks))) => (format!("{hp} · {unlocks}"), Some((format!("Upgrade ({})", cost_text(&cost)), stock.0.can_afford(&cost)))),
            (None, None) => (format!("{hp} · fully upgraded"), None),
        };
        h.building = Some(BuildingView {
            name: format!("Keep · level {}", keep.level),
            owner: multiplayer.then(|| (owner_label(&names, me, me), crate::players::color_rgb(me))),
            detail,
            can_move: false,
            can_destroy: false,
            upgrade,
            vehicle: None,
            repair: None,
            rebuild: None,
            actions: muster_buttons(controls.mustering, keep.muster.is_some()),
            moving: false,
            at: controls.selected_screen.map(|p| [p.x, p.y]),
        });
    }
    if controls.mustering {
        h.hint = "Click where fighters trained at the keep should gather and stand guard · Esc or right-click to cancel".into();
    } else if controls.routing.is_some() {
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
                Tool::Building(k) if keep.level < k.keep_level() => (format!(":lock: Needs keep level {} · {}", k.keep_level(), k.description()), false),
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
        icon: "worker",
        name: "Train worker",
        group: "Units",
        detail: if pop.has_room() { format!("{} · T · Shift: 5", cost_text(&tc)) } else { "No room: build houses".to_string() },
        available: stock.0.can_afford(&tc) && pop.has_room(),
    });
    h.tools.push(ToolView {
        index: UI_RECRUIT_SOLDIER,
        hotkey: None,
        icon: "soldier",
        name: "Recruit soldier",
        group: "Units",
        detail: if pop.has_room() { format!("{} · Y · Shift: 5", cost_text(&rc)) } else { "No room: build houses".to_string() },
        available: stock.0.can_afford(&rc) && pop.has_room(),
    });
    let ac = crate::military::archer_cost();
    h.tools.push(ToolView {
        index: UI_RECRUIT_ARCHER,
        hotkey: None,
        icon: "archer",
        name: "Recruit archer",
        group: "Units",
        detail: if pop.has_room() { format!("{} · U · Shift: 5 · shoots from range, frail up close", cost_text(&ac)) } else { "No room: build houses".to_string() },
        available: stock.0.can_afford(&ac) && pop.has_room(),
    });
    h.pending = controls.pending.as_ref().map(|o| PendingView {
        text: o.summary.clone(),
        allowed: o.allowed,
        adjustable: o.dig.is_some() || o.wall.is_some(),
        steps: o.dig.filter(|d| !d.level).map(|d| d.steps),
        at: controls.pending_screen.map(|p| [p.x, p.y]),
    });
}

/// The keep card's muster point buttons.
fn muster_buttons(picking: bool, set: bool) -> Vec<CardButton> {
    if picking {
        return vec![CardButton { code: UI_KEEP_MUSTER, label: "Click where fighters should muster… (Esc cancels)".into(), title: "Soldiers and archers trained at the keep walk there and stand guard".into(), style: "wide", available: false }];
    }
    let title = "Soldiers and archers trained at the keep walk there and stand guard (or right-click the ground with the keep selected)";
    if !set {
        return vec![CardButton { code: UI_KEEP_MUSTER, label: ":flag: Set muster point".into(), title: title.into(), style: "wide", available: true }];
    }
    vec![
        CardButton { code: UI_KEEP_MUSTER, label: ":flag: Move muster point".into(), title: title.into(), style: "half", available: true },
        CardButton { code: UI_KEEP_MUSTER_CLEAR, label: "Clear it".into(), title: "New fighters stay by the keep".into(), style: "half", available: true },
    ]
}

/// A trading post's buttons: sell and buy for each good, at today's prices.
fn trade_buttons(trades: &[crate::view::Trade], stock: &Stockpile) -> Vec<CardButton> {
    let gold = crate::resources::GOLD;
    let mut v = Vec::new();
    for (i, &(r, _, _, _)) in crate::trade::GOODS.iter().enumerate() {
        let Some(t) = trades.iter().find(|t| t.good.id() == r) else { continue };
        let (icon, name) = (resource_icon(r), crate::resources::name(r).to_lowercase());
        let (sell, buy, g) = (t.sell, t.buy, t.gold);
        let a_gold = if g == 1 { "a gold".to_string() } else { format!("{g} gold") };
        v.push(CardButton {
            code: UI_TRADE + i as u8 * 2,
            label: format!("Sell {sell} :{icon}: {name} → {g} :gold:"),
            title: format!("Merchants want {sell} {name} for {a_gold} (more after each sale)"),
            style: "sell",
            available: stock.0.get(r) >= sell,
        });
        v.push(CardButton {
            code: UI_TRADE + i as u8 * 2 + 1,
            label: format!("Buy {buy} :{icon}: {name} ← {g} :gold:"),
            title: format!("Merchants give {buy} {name} for {a_gold} (fewer after each purchase)"),
            style: "buy",
            available: stock.0.get(gold) >= g,
        });
    }
    v
}

/// A trading post's trade-cart buttons: one per neutral market.
fn market_buttons(markets: &crate::markets::NeutralMarkets, records: &crate::records::Records, post: u32, at: vs_core::glam::Vec3, keep_level: u8, stock: &Stockpile) -> Vec<CardButton> {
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
            let mine: Vec<&crate::view::Vehicle> = records
                .things
                .values()
                .filter_map(|t| match t {
                    crate::view::Thing::Vehicle(v) if v.post == Some(post) && v.market == Some(i as u8) => Some(v),
                    _ => None,
                })
                .collect();
            let carts = if mine.is_empty() { String::new() } else { format!(" · {} :trade-cart:", mine.len()) };
            let road = if mine.iter().any(|t| t.blocked) { " · :warn: no road: bridge the river?" } else { "" };
            let label = if unlocked {
                format!(":trade-cart: {} · {:.0} away · {gold} :gold:/trip{carts}{road}", m.name, d)
            } else {
                format!(":trade-cart: {} · :lock: keep level {}", m.name, crate::keep::INDUSTRY_LEVEL)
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
        CardButton { code: UI_CENTER_TRAIN, label: format!(":worker: Train worker ({})", cost_text(&tc)), title: format!("A worker steps out of the doorway{why}"), style: "half", available: room && stock.0.can_afford(&tc) },
        CardButton { code: UI_CENTER_RECRUIT, label: format!(":soldier: Recruit soldier ({})", cost_text(&rc)), title: format!("A soldier steps out of the doorway{why}"), style: "half", available: room && stock.0.can_afford(&rc) },
        CardButton {
            code: UI_CENTER_ARCHER,
            label: format!(":archer: Recruit archer ({})", cost_text(&crate::military::archer_cost())),
            title: format!("An archer steps out of the doorway{why}"),
            style: "half",
            available: room && stock.0.can_afford(&crate::military::archer_cost()),
        },
    ]
}

/// A store's route buttons: start one, or where it goes (change, stop) and a cap per good.
fn route_buttons(route: Option<&crate::view::Ferry>, dest: Option<&str>, picking: bool) -> Vec<CardButton> {
    if picking {
        return vec![CardButton { code: UI_ROUTE_NEW, label: "Click the store to ferry goods to… (Esc cancels)".into(), title: "Any pallet, dock, camp or town center of yours".into(), style: "wide", available: false }];
    }
    let Some(route) = route else {
        return vec![CardButton {
            code: UI_ROUTE_NEW,
            label: ":route: Ferry goods from here…".into(),
            title: "Carts (boats, dock to dock) carry the goods you pick from the stores around here to the stores around another one".into(),
            style: "wide",
            available: true,
        }];
    };
    let mut v = vec![
        CardButton { code: UI_ROUTE_NEW, label: format!(":route: To {}: change", dest.unwrap_or("?")), title: "Pick another store to ferry to".into(), style: "half", available: true },
        CardButton { code: UI_ROUTE_STOP, label: "Stop route".into(), title: "Vehicles stop ferrying from here".into(), style: "half", available: true },
    ];
    for (i, (r, name)) in crate::resources::ALL.iter().enumerate() {
        let cap = route.caps.iter().find(|(g, _)| g.id() == *r).map_or(0, |(_, n)| *n);
        v.push(CardButton {
            code: UI_ROUTE_GOOD + i as u8,
            label: format!(":{}: {name}: {}", resource_icon(*r), crate::routes::cap_text(cap)),
            title: "Click to change how much of it to keep at the far end".into(),
            style: "half",
            available: true,
        });
    }
    v
}

/// The upgrade button on a house's or windmill's card.
fn building_upgrade_button(b: &crate::view::Building, keep_level: u8, stock: &Stockpile) -> Option<CardButton> {
    use crate::buildings::BuildingKind;
    let cost = b.kind.upgrade_cost()?;
    let (label, available) = if b.upgraded {
        ("Upgraded :check:".to_string(), false)
    } else if b.upgrading {
        ("Upgrading…".to_string(), false)
    } else if keep_level < BuildingKind::UPGRADE_LEVEL {
        (format!("Upgrade · :lock: keep level {}", BuildingKind::UPGRADE_LEVEL), false)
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
                (format!("{} {}/{} · :lock: keep level {}", u.name(), level + 1, Upgrade::MAX_LEVEL, Upgrade::keep_level(level + 1)), false)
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
        r if r == BARS => "bars",
        r if r == STONE => "stone",
        r if r == WOOD => "wood",
        r if r == IRON => "iron",
        r if r == GOLD => "gold",
        r if r == FOOD => "food",
        _ => "block",
    }
}

