//! The scenarios. Each is a match set up as a lobby could, every player's script, and what must
//! come of it. Add one (or a step and an expectation to one) with every feature a player can
//! use, and list it in [`all`].

use vs_sim::actions::{Rect, Resource};
use vs_sim::maps::{MatchMode, StartSettings};
use vs_sim::materials::Material;
use vs_sim::rules::Role;

use crate::{Scenario, mins, secs};

/// Every scenario, by name.
pub fn all() -> Vec<Scenario> {
    vec![smoke(), siege()]
}

pub fn find(name: &str) -> Option<Scenario> {
    all().into_iter().find(|s| s.name == name)
}

/// One player, no waves: fell trees and dig a pit by the keep.
pub fn smoke() -> Scenario {
    Scenario::new("smoke", "one player fells trees and digs a pit by the keep (no waves)").creative().minutes(3.0, 3.0).each_player(|s, _| {
        s.at(secs(2.0), "fell trees", |v| {
            let wood = v.stock(Resource::Wood) as i32;
            v.mark("wood at start", Rect { min: [0, 0], max: [0, 0] }, wood);
            v.chop(v.around_keep(25));
        })
        .must_succeed()
        .at(secs(2.0), "dig a pit", |v| {
            let pit = v.near_keep([10, -3], [14, 3]);
            let floor = v.ground(v.from_keep(12, 0)) - 2;
            v.dig(pit, floor);
            v.mark("pit", pit, floor);
        })
        .must_succeed()
        .expect("wood came in", mins(2.0), |v| v.marked("wood at start").is_some_and(|(_, w)| v.stock(Resource::Wood) as i32 >= w + 20))
        .expect("pit dug", mins(3.0), |v| v.marked("pit").is_some_and(|(r, floor)| v.dug(r, floor)));
    })
}

/// The server's heavy load (what `profile_match` was): four players with many workers felling,
/// digging two pits and building a wall each, the waves called at once, and every soldier
/// marching across the map after a minute.
pub fn siege() -> Scenario {
    Scenario::new("siege", "four players under load: felling, two pits and a wall each, waves called at once, soldiers march across the map after a minute")
        .players(4)
        .mode(MatchMode::LastKeepStanding)
        .start(StartSettings { workers: 30, soldiers: 12, goods_times: 20 })
        .minutes(4.0, 1.5)
        .each_player(|s, _| {
            s.at(secs(1.0), "fell trees", |v| {
                v.chop(v.around_keep(60));
            })
            .must_succeed()
            .at(secs(1.0), "dig two pits", |v| {
                let (east, west) = (v.near_keep([10, -6], [20, 6]), v.near_keep([-24, -6], [-12, 6]));
                let (fe, fw) = (v.ground(v.from_keep(15, 0)) - 3, v.ground(v.from_keep(-18, 0)) - 2);
                v.dig(east, fe);
                v.dig(west, fw);
                v.mark("east pit", east, fe);
            })
            .must_succeed()
            .at(secs(1.0), "build a wall", |v| {
                let (a, b) = (v.from_keep(-14, 16), v.from_keep(14, 16));
                v.wall(a, b, 2, Material::StoneWall);
                v.mark("wall", Rect { min: a, max: b }, 2);
            })
            .must_succeed()
            .at(secs(1.0), "call the wave", |v| {
                v.call_wave();
            })
            .at(secs(60.0), "march across the map", |v| {
                let units = v.mine(Role::Fighter);
                if !units.is_empty() {
                    let to = v.across_map();
                    v.march(units, to);
                }
            })
            .must_succeed()
            .expect("soldiers left home", secs(90.0), |v| {
                let home = v.keep_centre();
                v.records.units().any(|u| u.owner == Some(v.me) && v.book.find(&u.kind).is_some_and(|k| v.book.kind(k).role == Role::Fighter) && {
                    let (dx, dz) = (u.pos[0] - home[0] as f32, u.pos[2] - home[1] as f32);
                    dx * dx + dz * dz > 60.0 * 60.0
                })
            })
            .expect("east pit dug", mins(4.0), |v| v.marked("east pit").is_some_and(|(r, floor)| v.dug(r, floor)))
            .expect("wall up", mins(4.0), |v| v.marked("wall").is_some_and(|(r, _)| v.walled(r.min, r.max)));
        })
}
