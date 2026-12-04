//! Neutrals: units of the rules' neutral side, out in the wilds (`rules::NeutralRules`). They
//! fight every player (not the waves): camps that guard their spot, and roamers that set out to
//! raid the nearest keep. Clearing a camp gives its goods to the player whose units are nearest
//! when its last guard falls (or, with nobody near, whose keep is).
//!
//! They're enemies to the rest of the simulation (`enemy::Enemy`, hostile: turrets and soldiers
//! fight them), without a wave of their own (`enemy::WaveOf`). Their health, speed and damage
//! are multiples of a first-wave enemy's, as the difficulty has it. None of this happens with
//! the standard rules (no camps, no roamers): their games are as before.

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Vec2, Vec3};
use vs_core::{App, NetId, Plugin, Time};

use crate::SimSet;
use crate::effects::Effects;
use crate::keep::Keep;
use crate::navigation::Navigation;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::rng::Rng;
use crate::rules::{Places, RuleBook};

/// The camps of this game, and how many groups of each roamer rule have set out.
#[derive(Resource, Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Camps {
    /// The camps have been placed (at the start of the game).
    pub placed: bool,
    pub list: Vec<Camp>,
    /// Groups sent so far, by roamer rule.
    pub roams: Vec<u32>,
}

/// One camp.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Camp {
    /// Its rule (`rules::NeutralRules::camps`).
    pub rule: u16,
    /// Its middle, at ground level.
    pub at: IVec3,
    /// Its guards have all fallen (and its reward has been given).
    pub cleared: bool,
}

/// A camp's guard: it attacks whoever comes within `alert` of its post (or of itself, near the
/// post), chases them as far as `leash` from it, then goes back.
#[derive(Component, Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Guard {
    pub camp: u16,
    pub post: Vec3,
    pub alert: f32,
    pub leash: f32,
}

/// Camps this close (blocks) are too close to each other.
const CAMP_SPACING: f32 = 40.0;
/// A player's unit this close to a camp when it's cleared gets them its reward.
const REWARD_REACH: f32 = 40.0;

pub struct NeutralsPlugin;

impl Plugin for NeutralsPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<Camps>();
        app.fixed.add_systems((place_camps, send_roamers).chain().in_set(SimSet::Act).after(crate::enemy::wave_director).before(crate::enemy::enemy_ai));
        app.fixed.add_systems(clear_camps.in_set(SimSet::Cleanup));
    }
}

/// Hit points of a neutral of kind `k`: a first-wave enemy's (the difficulty's), times its kind's.
fn health(settings: &crate::maps::EnemySettings, book: &RuleBook, k: crate::rules::Kind) -> f32 {
    settings.wave_hp(1) * book.kind(k).health
}

/// Where a unit can stand in column `c` (on land, out of the water), if anywhere.
fn ground(nav: &Navigation, c: IVec2) -> Option<Vec3> {
    if nav.is_water(c) {
        return None;
    }
    nav.surface_at(c).map(|p| Vec3::new(c.x as f32 + 0.5, p.y as f32 + 0.05, c.y as f32 + 0.5))
}

/// Place every camp the rules ask for, once, when the game starts, with its guards.
#[allow(clippy::too_many_arguments)]
fn place_camps(
    mut commands: Commands,
    mut camps: ResMut<Camps>,
    book: Res<RuleBook>,
    config: Res<crate::maps::GameConfig>,
    nav: Res<Navigation>,
    keeps: Res<PerPlayer<Keep>>,
    bounds: Res<crate::world::WorldBounds>,
    mut rng: ResMut<Rng>,
    mut ids: ResMut<vs_core::NetIds>,
) {
    if camps.placed {
        return;
    }
    camps.placed = true;
    camps.roams = vec![0; book.neutrals.roamers.len()];
    if config.creative || book.neutrals.camps.is_empty() {
        return;
    }
    let (lo, hi) = (bounds.min_block(), bounds.max_block());
    for (r, rule) in book.neutrals.camps.iter().enumerate() {
        let spots: Vec<IVec2> = match &rule.places {
            Places::At(at) => at.iter().map(|&[x, z]| IVec2::new(x, z)).collect(),
            Places::Spread { count, from_keeps } => {
                let mut found = Vec::new();
                // Tries spread over the map: open land, far enough from the keeps and the other
                // camps. (Fewer camps if the map hasn't room.)
                for _ in 0..(*count as usize * 200) {
                    if found.len() >= *count as usize {
                        break;
                    }
                    let c = IVec2::new(rng.range((lo.x + 16) as f32, (hi.x - 16) as f32) as i32, rng.range((lo.z + 16) as f32, (hi.z - 16) as f32) as i32);
                    let far_from_keeps = keeps.iter().all(|(_, k)| k.distance_xz(Vec3::new(c.x as f32, 0.0, c.y as f32)) >= *from_keeps);
                    let apart = camps.list.iter().map(|camp| IVec2::new(camp.at.x, camp.at.z)).chain(found.iter().copied()).all(|o| o.as_vec2().distance(c.as_vec2()) >= CAMP_SPACING);
                    if far_from_keeps && apart && ground(&nav, c).is_some() {
                        found.push(c);
                    }
                }
                found
            }
        };
        for c in spots {
            let Some(middle) = ground(&nav, c) else { continue };
            let camp = camps.list.len() as u16;
            camps.list.push(Camp { rule: r as u16, at: IVec3::new(c.x, middle.y.floor() as i32, c.y), cleared: false });
            let members: Vec<(&String, u32)> = rule.units.iter().map(|(id, n)| (id, *n)).collect();
            let mut nth = 0u32;
            for (id, n) in members {
                let Some(k) = book.find(id) else { continue };
                for _ in 0..n {
                    // On a ring round the middle, each where there's ground.
                    let a = nth as f32 * 2.399;
                    nth += 1;
                    let off = Vec2::new(vs_core::dmath::cos(a), vs_core::dmath::sin(a)) * (2.0 + (nth % 3) as f32);
                    let col = (Vec2::new(middle.x, middle.z) + off).floor().as_ivec2();
                    let pos = ground(&nav, col).unwrap_or(middle);
                    let hp = health(&config.enemies, &book, k);
                    let guard = Guard { camp, post: pos, alert: rule.alert, leash: rule.leash };
                    commands.spawn((crate::enemy::enemy_body(ids.allocate(), pos, vs_combat::Health::new(hp), crate::enemy::enemy_looks(&book, k), k, book.kind(k).half), guard));
                }
            }
        }
    }
    log::info!("{} neutral camps", camps.list.len());
}

/// Send each roamer rule's next group when it's due: from a camp still standing (picked at
/// random), else from a corner of the map, off to raid the nearest keep.
#[allow(clippy::too_many_arguments)]
fn send_roamers(
    mut commands: Commands,
    time: Res<Time>,
    mut camps: ResMut<Camps>,
    book: Res<RuleBook>,
    config: Res<crate::maps::GameConfig>,
    mut nav: ResMut<Navigation>,
    bounds: Res<crate::world::WorldBounds>,
    mut rng: ResMut<Rng>,
    mut ids: ResMut<vs_core::NetIds>,
    mut fx: ResMut<Effects>,
) {
    if config.creative || book.neutrals.roamers.is_empty() {
        return;
    }
    let now = time.tick as f32 * time.fixed_dt;
    for (r, rule) in book.neutrals.roamers.iter().enumerate() {
        let sent = camps.roams.get(r).copied().unwrap_or(0);
        if now < rule.start + rule.interval * sent as f32 {
            continue;
        }
        if let Some(n) = camps.roams.get_mut(r) {
            *n += 1;
        }
        let standing: Vec<IVec3> = camps.list.iter().filter(|c| !c.cleared).map(|c| c.at).collect();
        let from = if standing.is_empty() {
            crate::enemy::spawn_corners(&bounds)[(rng.next_u32() % 4) as usize]
        } else {
            let c = standing[(rng.next_u32() as usize) % standing.len()];
            Vec2::new(c.x as f32 + 0.5, c.z as f32 + 0.5)
        };
        nav.ensure_field();
        for (id, n) in &rule.units {
            let Some(k) = book.find(id) else { continue };
            for _ in 0..*n {
                // Somewhere near the start the raiders can get to a keep from.
                let spot = (0..24).map(|i| from + Vec2::new(rng.range(-3.0 - i as f32, 3.0 + i as f32), rng.range(-3.0 - i as f32, 3.0 + i as f32))).find_map(|p| nav.enemy_spawn(p.floor().as_ivec2()));
                let Some(pos) = spot else { continue };
                let hp = health(&config.enemies, &book, k);
                commands.spawn(crate::enemy::enemy_body(ids.allocate(), pos, vs_combat::Health::new(hp), crate::enemy::enemy_looks(&book, k), k, book.kind(k).half));
                fx.poof(pos + Vec3::Y * 0.8, [0.5, 0.45, 0.35, 1.0]);
            }
        }
    }
}

/// A camp whose guards have all fallen is cleared: its reward goes to the player whose unit is
/// nearest (within [`REWARD_REACH`]), else to whoever's keep is nearest.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn clear_camps(
    mut camps: ResMut<Camps>,
    book: Res<RuleBook>,
    guards: Query<(&Guard, &vs_combat::Health)>,
    units: Query<(&vs_core::Position, &Owner, &NetId), Or<(With<crate::workers::Worker>, With<crate::military::Soldier>)>>,
    keeps: Res<PerPlayer<Keep>>,
    mut stocks: ResMut<PerPlayer<crate::resources::Stockpile>>,
    mut cellars: Query<(&mut crate::storage::Store, &Owner), With<crate::keep::KeepBuilding>>,
    mut fx: ResMut<Effects>,
) {
    if !camps.placed {
        return;
    }
    for i in 0..camps.list.len() {
        if camps.list[i].cleared || guards.iter().any(|(g, h)| g.camp as usize == i && !h.dead()) {
            continue;
        }
        let camp = camps.list[i].clone();
        camps.list[i].cleared = true;
        let at = camp.at.as_vec3() + Vec3::splat(0.5);
        let nearest_unit = units
            .iter()
            .map(|(p, o, id)| (p.0.distance(at), o.0, *id))
            .filter(|(d, ..)| *d <= REWARD_REACH)
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)))
            .map(|(_, p, _)| p);
        let player = nearest_unit.unwrap_or_else(|| {
            keeps.iter().filter(|(_, k)| !k.destroyed()).min_by(|(pa, a), (pb, b)| a.distance_xz(at).total_cmp(&b.distance_xz(at)).then(pa.cmp(pb))).map_or(PlayerId(0), |(p, _)| p)
        });
        let Some(rule) = book.neutrals.camps.get(camp.rule as usize) else { continue };
        for &(r, n) in &rule.reward {
            if let Some((mut s, _)) = cellars.iter_mut().find(|(_, o)| o.0 == player) {
                s.items.add(r.id(), n);
            }
            if let Some(stock) = stocks.get_mut(player) {
                stock.0.add(r.id(), n);
            }
        }
        fx.poof(at + Vec3::Y * 1.5, [1.0, 0.85, 0.3, 1.0]);
        log::info!("camp {i} cleared: its reward goes to player {}", player.0);
    }
}

/// Where a guard heads: at whoever is nearest within `alert` of its post or of itself (and
/// within its leash), else back to its post if it has wandered. `None`: nowhere (it's home).
pub(crate) fn guard_heading(g: &Guard, here: Vec3, friendlies: impl Iterator<Item = (Vec3, NetId)>) -> Option<Vec3> {
    let flat = |a: Vec3, b: Vec3| Vec2::new(a.x - b.x, a.z - b.z).length();
    let target = friendlies
        .filter(|(p, _)| flat(*p, g.post) <= g.leash && (flat(*p, g.post) <= g.alert || flat(*p, here) <= g.alert))
        .min_by(|a, b| flat(a.0, here).total_cmp(&flat(b.0, here)).then(a.1.cmp(&b.1)))
        .map(|(p, _)| p);
    target.or_else(|| (flat(here, g.post) > 1.5).then_some(g.post))
}
