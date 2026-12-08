//! What the records say, in the game's own terms: the shapes, keeps and boards that drawing,
//! the HUD and the controls (and the planner they share with the simulation) work with, made
//! from [`Records`] alone.

#![allow(clippy::disallowed_methods)] // presentation only: not simulation state

use vs_core::Aabb;
use vs_core::glam::{IVec2, IVec3, Quat, Vec3};

use crate::keep::Keep;
use crate::navigation::Navigation;
use crate::players::PlayerId;
use crate::records::Records;
use crate::rules::{RuleBook, UnitStats};
use crate::view::{Building, PlayerSummary, Pos, Unit};

/// The local player, by the records (player 0 until they've come).
pub fn me(r: &Records) -> PlayerId {
    PlayerId(r.player.as_ref().map_or(0, |p| p.player))
}

pub fn vec(p: Pos) -> Vec3 {
    Vec3::from_array(p)
}

/// A unit's kind under the game's rules.
pub fn stats<'a>(book: &'a RuleBook, u: &Unit) -> Option<&'a UnitStats> {
    book.find(&u.kind).map(|k| book.kind(k))
}

/// A unit's body (its position is its feet).
pub fn body(book: &RuleBook, u: &Unit) -> Aabb {
    let half = stats(book, u).map_or(Vec3::new(0.3, 0.45, 0.3), |s| s.half);
    let c = vec(u.pos) + Vec3::Y * half.y;
    Aabb::new(c - half, c + half)
}

/// A direction given in degrees (records' `aim`, `heading`) as a turn about the vertical.
pub fn yaw(degrees: i16) -> Quat {
    Quat::from_rotation_y((degrees as f32).to_radians())
}

/// That direction as a unit vector on the ground.
pub fn heading(degrees: i16) -> Vec3 {
    let a = (degrees as f32).to_radians();
    Vec3::new(a.cos(), 0.0, -a.sin())
}

/// A building's tiles, lowest and highest corner.
pub fn footprint(b: &Building) -> (IVec2, IVec2) {
    (IVec2::from_array(b.area.min), IVec2::from_array(b.area.max))
}

/// The middle of a building at its floor.
pub fn centre(b: &Building) -> Vec3 {
    let (lo, hi) = footprint(b);
    Vec3::new((lo.x + hi.x + 1) as f32 * 0.5, b.floor as f32, (lo.y + hi.y + 1) as f32 * 0.5)
}

/// A building's box, from its tiles and the ground over them (as high as the highest surface
/// there, at least a block above its floor).
pub fn building_box(nav: &Navigation, b: &Building) -> Aabb {
    let (lo, hi) = footprint(b);
    let mut top = b.floor + 1;
    for z in lo.y..=hi.y {
        for x in lo.x..=hi.x {
            if let Some(s) = nav.surface_at(IVec2::new(x, z)) {
                top = top.max(s.y);
            }
        }
    }
    Aabb::new(Vec3::new(lo.x as f32, b.floor as f32, lo.y as f32), Vec3::new(hi.x as f32 + 1.0, top as f32 + 1.0, hi.y as f32 + 1.0))
}

/// A player's keep as the game describes keeps (for the planner and the keep's card). Their
/// own player state adds the level and upgrade.
pub fn keep(s: &PlayerSummary, own: Option<&crate::view::Keep>) -> Keep {
    let (lo, hi) = (IVec2::from_array(s.keep.min), IVec2::from_array(s.keep.max));
    Keep {
        base: IVec3::new((lo.x + hi.x) / 2, s.floor, (lo.y + hi.y) / 2),
        half: (hi.x - lo.x) / 2,
        height: s.height,
        hp: s.hp,
        max_hp: s.max_hp,
        level: own.map_or(1, |k| k.level),
        upgrading: own.and_then(|k| k.upgrading).map(|s| s as f32),
        muster: own.and_then(|k| k.muster).map(IVec2::from_array),
    }
}

/// Every player's keep, in player order.
pub fn keeps(r: &Records) -> Vec<Keep> {
    let me = me(r);
    r.players.iter().map(|s| keep(s, r.player.as_ref().filter(|_| s.player == me.0).map(|p| &p.keep))).collect()
}

/// The local player's keep (a default one until the records have come).
pub fn my_keep(r: &Records) -> Keep {
    let me = me(r);
    r.players.iter().find(|s| s.player == me.0).map(|s| keep(s, r.player.as_ref().map(|p| &p.keep)))
        .unwrap_or(Keep { base: IVec3::ZERO, half: 3, height: 6, hp: 1.0, max_hp: 1.0, level: 1, upgrading: None, muster: None })
}

/// The player's job board as far as planning goes: the cells its jobs hold.
pub fn jobs(r: &Records) -> crate::workers::Jobs {
    use crate::view::JobKind as K;
    crate::workers::Jobs::reserving(r.jobs.values().filter(|j| matches!(j.kind, K::Dig | K::Build | K::Construct | K::Harvest)).map(|j| IVec3::from_array(j.at)))
}

/// The local player's stock of a resource.
pub fn stock(r: &Records, res: vs_economy::ResourceId) -> u32 {
    r.player.as_ref().and_then(|p| p.stock.iter().find(|(x, _)| x.id() == res)).map_or(0, |(_, n)| *n)
}

/// The local player's stock, as the game's stockpile (for costs and what can be afforded;
/// nothing of what they've produced).
pub fn stockpile(r: &Records) -> crate::resources::Stockpile {
    let mut s = crate::resources::Stockpile::default();
    for (res, n) in r.player.iter().flat_map(|p| &p.stock) {
        s.0.add(res.id(), *n);
    }
    s
}
