//! The scenarios. Each is a match set up as a lobby could, every player's script, and what must
//! come of it. Add one (or a step and an expectation to one) with every feature a player can
//! use, and list it in [`all`].

use vs_sim::actions::{LineKind, Rect, Resource};
use vs_sim::buildings::BuildingKind;
use vs_sim::maps::{MatchMode, StartSettings};
use vs_sim::materials::Material;
use vs_sim::rules::Role;

use crate::tasks::{CrossWater, crossed, scout};
use crate::{Scenario, mins, secs};

/// Every scenario, by name.
pub fn all() -> Vec<Scenario> {
    vec![smoke(), keep(), siege(), crossings(), horde(), stress()]
}

pub fn find(name: &str) -> Option<Scenario> {
    all().into_iter().find(|s| s.name == name)
}

/// One player, no waves: train a worker, fell trees and dig a pit by the keep. (The JavaScript
/// bot, `clients/2d/bot.mjs`, plays the same: keep the two alike.)
pub fn smoke() -> Scenario {
    Scenario::new("smoke", "one player trains a worker, fells trees and digs a pit by the keep (no waves)").creative().minutes(3.0, 3.0).each_player(|s, _| {
        s.at(secs(2.0), "train a worker", |v| {
            let workers = v.mine(Role::Worker).len() as i32;
            v.mark("workers at start", Rect { min: [0, 0], max: [0, 0] }, workers);
            v.train("worker");
        })
        .must_succeed()
        .at(secs(2.0), "fell trees", |v| {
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
        .expect("the whole map in sight", mins(1.0), |v| v.tiles.get(v.tiles.origin).is_some())
        .expect("a worker more", mins(1.0), |v| v.marked("workers at start").is_some_and(|(_, n)| v.mine(Role::Worker).len() as i32 > n))
        .expect("wood came in", mins(2.0), |v| v.marked("wood at start").is_some_and(|(_, w)| v.stock(Resource::Wood) as i32 >= w + 20))
        .expect("pit dug", mins(3.0), |v| v.marked("pit").is_some_and(|(r, floor)| v.dug(r, floor)));
    })
}

/// One player, no waves, the keep's own orders: a muster point where a new archer goes and
/// stands guard, and a pit dug sheer (no steps down into it).
pub fn keep() -> Scenario {
    Scenario::new("keep", "one player sets the keep's muster point and recruits an archer who goes there, and digs a pit without steps (no waves, under fog of war)").creative().fog().minutes(2.0, 2.0).each_player(|s, _| {
        s.at(secs(2.0), "set a muster point and recruit an archer", |v| {
            let at = v.from_keep(-9, 9);
            v.set_muster(Some(at));
            // (The newest unit so far: the recruit's id is higher.)
            let newest = v.records.units().filter(|u| u.owner == Some(v.me)).map(|u| u.id).max().unwrap_or(0);
            v.mark("muster", Rect { min: at, max: at }, newest as i32);
            v.train("archer");
        })
        .must_succeed()
        .at(secs(2.0), "dig a pit without steps", |v| {
            let pit = v.near_keep([10, -3], [14, 3]);
            let floor = v.ground(v.from_keep(12, 0)) - 3;
            v.dig_sheer(pit, floor);
            v.mark("pit", pit, floor);
        })
        .must_succeed()
        .expect("the far corner unseen", mins(0.5), |v| v.tiles.width > 0 && v.tiles.get(v.tiles.origin).is_none() && v.tiles.get(v.from_keep(6, 0)).is_some())
        .expect("the recruit stands at the muster point", mins(1.0), |v| {
            v.marked("muster").is_some_and(|(r, newest)| {
                v.records.units().any(|u| u.owner == Some(v.me) && u.id > newest as u32 && {
                    let (dx, dz) = (u.pos[0] - r.min[0] as f32 - 0.5, u.pos[2] - r.min[1] as f32 - 0.5);
                    dx * dx + dz * dz < 2.5 * 2.5
                })
            })
        })
        .expect("the pit dug sheer", mins(2.0), |v| v.marked("pit").is_some_and(|(r, floor)| v.dug_everywhere(r, floor)));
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

/// Many jobs at once and a crossing each (what `load_clients` was): four players in co-op with
/// 30 workers, 8 soldiers and plenty of goods, felling round the keep, two pits, three houses
/// and a farm; the soldiers scout round the keep while each player looks for water near it that
/// a walk doesn't get round and builds a crossing over it (a bridge for even players, a tunnel
/// for odd ones), waiting for the stone if it must. A stone wall with stairs up it at 90 s.
/// After two minutes the soldiers march across the map, after four they come home, and after six
/// everyone calls their wave.
pub fn crossings() -> Scenario {
    Scenario::new("crossings", "four players in co-op, many jobs at once and a bridge or tunnel each over water near the keep, soldiers scouting, then marching across the map and home, waves at six minutes")
        .players(4)
        .mode(MatchMode::Coop { waves: 10 })
        // (The soldiers scout: crossings are looked for where they've been.)
        .fog()
        .start(StartSettings { workers: 30, soldiers: 8, goods_times: 20 })
        .minutes(8.0, 3.0)
        .each_player(|s, me| {
            s.at(secs(1.0), "scout", |v| {
                let soldiers = v.mine(Role::Fighter);
                scout(v, &soldiers, 180);
            })
            .must_succeed()
            .at(secs(1.0), "fell trees", |v| {
                v.chop(v.around_keep(40));
            })
            .must_succeed()
            .at(secs(1.0), "dig two pits", |v| {
                let (east, west) = (v.near_keep([10, -6], [20, 6]), v.near_keep([-24, -6], [-12, 6]));
                let (fe, fw) = (v.ground(v.from_keep(15, 0)) - 3, v.ground(v.from_keep(-18, 0)) - 2);
                v.dig(east, fe);
                v.dig(west, fw);
            })
            .must_succeed()
            // (After the crossing has had first call on the stone.)
            .at(secs(90.0), "wall and stairs", |v| {
                let (a, b) = (v.from_keep(-14, 16), v.from_keep(14, 16));
                v.wall(a, b, 3, Material::StoneWall);
                let (s0, s1) = (v.from_keep(0, 11), v.from_keep(0, 16));
                v.line(LineKind::Stairs, s0, s1);
                v.mark("wall", Rect { min: a, max: b }, 3);
            })
            .must_succeed()
            .at(secs(1.0), "houses and a farm", |v| {
                for dx in [-10, -4, 2] {
                    let at = v.from_keep(dx, -12);
                    v.place(BuildingKind::House, at);
                }
                let at = v.from_keep(10, -14);
                v.place(BuildingKind::Farm, at);
            })
            .task(secs(2.0), "find water and cross it", CrossWater::new(if me % 2 == 0 { LineKind::Bridge } else { LineKind::Tunnel }))
            .at(mins(2.0), "march across the map", |v| {
                let units = v.mine(Role::Fighter);
                if !units.is_empty() {
                    let to = v.across_map();
                    v.march(units, to);
                }
            })
            .at(mins(4.0), "march home", |v| {
                let units = v.mine(Role::Fighter);
                if !units.is_empty() {
                    let home = v.from_keep(0, 8);
                    v.march(units, home);
                }
            })
            .at(mins(6.0), "call the wave", |v| {
                v.call_wave();
            })
            .must_succeed()
            .expect("a crossing planned", mins(3.0), |v| v.marked("crossing").is_some())
            .expect("two houses up", mins(1.0), |v| v.finished(BuildingKind::House) >= 2)
            .expect("wall up", mins(6.0), |v| v.marked("wall").is_some_and(|(r, _)| v.walled(r.min, r.max)))
            .expect("the crossing walkable", mins(8.0), crossed);
        })
}

/// The biggest game we aim to run well: eight players in co-op with 220 units each (200 workers
/// and 20 soldiers), all of them felling, digging and walling round their keeps, and waves of
/// hundreds: every player calls theirs at once, four times (60, 100, 140 and 180 enemies each,
/// so 480 to 1440 in all), the soldiers meeting them at home.
pub fn horde() -> Scenario {
    Scenario::new("horde", "eight players with 220 units each (200 workers), all at work, waves of hundreds called four times")
        .players(8)
        .mode(MatchMode::Coop { waves: 50 })
        .start(StartSettings { workers: vs_sim::bench::HORDE_WORKERS, soldiers: 20, goods_times: 20 })
        .enemies(vs_sim::bench::horde_enemies())
        .minutes(5.0, 1.5)
        .each_player(|s, _| {
            s.at(secs(1.0), "fell trees", |v| {
                v.chop(v.around_keep(60));
            })
            .must_succeed()
            .at(secs(1.0), "dig a pit", |v| {
                let pit = v.near_keep([10, -6], [20, 6]);
                let floor = v.ground(v.from_keep(15, 0)) - 3;
                v.dig(pit, floor);
            })
            .must_succeed()
            .at(secs(1.0), "build a wall", |v| {
                let (a, b) = (v.from_keep(-14, 16), v.from_keep(14, 16));
                v.wall(a, b, 2, Material::StoneWall);
            })
            .must_succeed();
            for (i, at) in [5.0, 80.0, 160.0, 240.0].into_iter().enumerate() {
                s.at(secs(at), &format!("call wave {}", i + 1), |v| {
                    v.call_wave();
                });
            }
            s.expect("enemies killed", mins(5.0), |v| v.records.player.as_ref().is_some_and(|p| p.stats.enemies_killed >= 30));
        })
}

/// A stress test well past the horde: eight players with 540 units each (500 workers and 40
/// soldiers), the same work round their keeps, and the horde's waves called four times. For
/// sizing servers (how many such games a machine runs), not a game we promise runs well.
pub fn stress() -> Scenario {
    Scenario::new("stress", "eight players with 540 units each (500 workers), at work all match, waves of hundreds called four times")
        .players(8)
        .mode(MatchMode::Coop { waves: 50 })
        .start(StartSettings { workers: vs_sim::bench::STRESS_WORKERS, soldiers: 40, goods_times: 20 })
        .enemies(vs_sim::bench::horde_enemies())
        .minutes(5.0, 1.0)
        .each_player(|s, _| {
            // Work for 500 hands for the whole match: the forest for 100 blocks round, four big
            // pits (some 6000 blocks to dig and carry home) and a walled square round the keep,
            // and a second round of pits halfway through.
            s.at(secs(1.0), "fell trees", |v| {
                v.chop(v.around_keep(100));
            })
            .must_succeed()
            .at(secs(1.0), "dig pits", |v| {
                for (dx, dz) in [(45, 0), (-45, 0), (0, 45), (0, -45)] {
                    let pit = v.near_keep([dx - 10, dz - 10], [dx + 10, dz + 10]);
                    let floor = v.ground(v.from_keep(dx, dz)) - 4;
                    v.dig(pit, floor);
                }
            })
            .must_succeed()
            .at(secs(1.0), "build walls", |v| {
                let c = [(-28, -28), (28, -28), (28, 28), (-28, 28)];
                for k in 0..4 {
                    let (a, b) = (c[k], c[(k + 1) % 4]);
                    v.wall(v.from_keep(a.0, a.1), v.from_keep(b.0, b.1), 3, Material::StoneWall);
                }
            })
            // (Not must_succeed: a side can be refused where the keep or water is in the way.)
            .at(secs(150.0), "dig more pits", |v| {
                for (dx, dz) in [(45, 45), (-45, 45), (45, -45), (-45, -45)] {
                    let pit = v.near_keep([dx - 10, dz - 10], [dx + 10, dz + 10]);
                    let floor = v.ground(v.from_keep(dx, dz)) - 4;
                    v.dig(pit, floor);
                }
            });
            for (i, at) in [5.0, 80.0, 160.0, 240.0].into_iter().enumerate() {
                s.at(secs(at), &format!("call wave {}", i + 1), |v| {
                    v.call_wave();
                });
            }
            s.expect("enemies killed", mins(5.0), |v| v.records.player.as_ref().is_some_and(|p| p.stats.enemies_killed >= 30));
        })
}
