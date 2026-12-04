//! Multiplayer phase 2: several players in one world, each with their own keep, stock, workers
//! and buildings, and commands that only act for the player who gave them.

use crate::support::*;
use vs_core::glam::{IVec2, Vec2};
use vs_core::{App, NetId};
use vs_game::buildings::BuildingKind;
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::keep::Keep;
use vs_game::maps::{GameConfig, WorldSettings};
use vs_game::players::{Owner, PerPlayer, PlayerId};
use vs_game::resources::{Stockpile, WOOD};

fn match_of(players: u8) -> App {
    vs_game::build_app_with(&GameConfig { players, world: WorldSettings::for_players(players), creative: true, ..Default::default() })
}

fn send_as(app: &mut App, player: u8, c: PlayerCommand) {
    app.world.resource_mut::<CommandQueue>().push_as(PlayerId(player), c);
}

fn keeps(app: &App) -> Vec<Keep> {
    app.world.resource::<PerPlayer<Keep>>().0.clone()
}

#[test]
fn every_player_gets_a_keep_on_dry_ground_round_a_ring() {
    let mut app = match_of(4);
    let keeps = keeps(&app);
    assert_eq!(keeps.len(), 4);
    let at = |k: &Keep| Vec2::new(k.base.x as f32, k.base.z as f32);
    for (i, a) in keeps.iter().enumerate() {
        println!("keep {i} at {}", a.base);
        assert!(at(a).length() > 250.0, "keep {i} is out on the ring ({:.0} from the middle)", at(a).length());
        for b in &keeps[i + 1..] {
            assert!(at(a).distance(at(b)) > 300.0, "keeps far apart: {} and {}", a.base, b.base);
        }
    }
    // Each keep stands on its own flattened, dry patch, with its owner's cellar.
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    for k in &keeps {
        for d in [IVec2::new(6, 0), IVec2::new(-6, 0), IVec2::new(0, 6), IVec2::new(0, -6)] {
            let c = IVec2::new(k.base.x, k.base.z) + d;
            assert!(!nav.is_water(c) && nav.surface_at(c).is_some(), "dry ground beside the keep at {}", k.base);
        }
    }
    let mut q = app.world.query_filtered::<&Owner, bevy_ecs::query::With<vs_game::keep::KeepBuilding>>();
    let mut owners: Vec<u8> = q.iter(&app.world).map(|o| o.0.0).collect();
    owners.sort();
    assert_eq!(owners, [0, 1, 2, 3], "a cellar each");
    // Workers start at their own keep.
    let mut q = app.world.query::<(&Owner, &vs_physics::CharacterBody, &vs_game::workers::Worker)>();
    for (o, body, _) in q.iter(&app.world) {
        let k = &keeps[o.0.index()];
        assert!(Vec2::new(body.position.x - k.base.x as f32, body.position.z - k.base.z as f32).length() < 12.0, "player {}'s worker starts by their keep", o.0.0);
    }
    assert_eq!(app.world.resource::<PerPlayer<Stockpile>>().len(), 4);
}

#[test]
fn bigger_matches_get_bigger_maps() {
    let half = |n| match_of(n).world.resource::<vs_game::world::WorldBounds>().half_chunks;
    assert_eq!(half(1), WorldSettings::default().half_chunks);
    assert!(half(4) > half(2) && half(8) > half(4));
}

#[test]
fn commands_act_for_the_player_who_gave_them() {
    let mut app = match_of(2);
    run(&mut app, 0.5);
    let k1 = keeps(&app)[1].clone();
    let wood = |app: &App, p: u8| app.world.resource::<PerPlayer<Stockpile>>()[PlayerId(p)].0.get(WOOD);
    let (w0, w1) = (wood(&app, 0), wood(&app, 1));
    // Player 1 lays a farm by their keep: theirs, paid from their stock.
    send_as(&mut app, 1, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(k1.base.x + 8, k1.base.z + 8) });
    run(&mut app, 0.5);
    let farms = buildings(&mut app, BuildingKind::Farm);
    assert_eq!(farms.len(), 1, "farm placed");
    let farm: NetId = farms[0].0;
    assert_eq!(vs_game::players::owner_of(&mut app.world, farm), Some(PlayerId(1)));
    assert!(wood(&app, 1) < w1 && wood(&app, 0) == w0, "paid by player 1 only: {w0} -> {}, {w1} -> {}", wood(&app, 0), wood(&app, 1));
    // Player 0 can't take it down.
    send_as(&mut app, 0, PlayerCommand::DestroyBuilding { id: farm });
    run(&mut app, 5.0);
    assert_eq!(buildings(&mut app, BuildingKind::Farm).len(), 1, "someone else's farm stays");
    // Player 1's workers build it.
    run(&mut app, 90.0);
    assert!(complete(&mut app, farm), "player 1's workers built their farm");
}

#[test]
fn a_multiplayer_game_saves_and_loads_every_player() {
    let mut app = match_of(2);
    run(&mut app, 0.5);
    let k1 = keeps(&app)[1].clone();
    send_as(&mut app, 1, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(k1.base.x + 8, k1.base.z + 8) });
    run(&mut app, 30.0);
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    assert_eq!(vs_game::players::count(&loaded.world), 2);
    assert_eq!(keeps(&loaded), keeps(&app), "both keeps");
    for p in [0, 1] {
        let stock = |a: &App| a.world.resource::<PerPlayer<Stockpile>>()[PlayerId(p)].0.clone();
        assert_eq!(stock(&loaded), stock(&app), "player {p}'s stock");
        let jobs = |a: &App| a.world.resource::<PerPlayer<vs_game::workers::Jobs>>()[PlayerId(p)].board.len();
        assert_eq!(jobs(&loaded), jobs(&app), "player {p}'s jobs");
    }
    let farm = buildings(&mut loaded, BuildingKind::Farm)[0].0;
    assert_eq!(vs_game::players::owner_of(&mut loaded.world, farm), Some(PlayerId(1)), "the farm is still player 1's");
    let workers = |a: &mut App, p: u8| vs_game::players::count_owned::<vs_game::workers::Worker>(&mut a.world, PlayerId(p));
    assert_eq!((workers(&mut loaded, 0), workers(&mut loaded, 1)), (workers(&mut app, 0), workers(&mut app, 1)), "everyone's workers");
    // And it plays on: the farm gets finished.
    run(&mut loaded, 90.0);
    assert!(complete(&mut loaded, farm));
}

/// A match with waves (not creative), `players` keeps, won the given way.
fn wave_match(players: u8, mode: vs_game::maps::MatchMode) -> App {
    vs_game::build_app_with(&GameConfig { players, world: WorldSettings::for_players(players), mode, ..Default::default() })
}

fn waves_of(app: &App, p: u8) -> vs_game::enemy::Waves {
    app.world.resource::<PerPlayer<vs_game::enemy::Waves>>()[PlayerId(p)].clone()
}

#[test]
fn each_player_has_their_own_waves_coming_at_their_own_keep() {
    use vs_game::enemy::{Enemy, WaveOf, WavePhase};
    let mut app = wave_match(2, vs_game::maps::MatchMode::LastKeepStanding);
    run(&mut app, 0.5);
    // Player 1 calls their wave early; player 0 is still building.
    send_as(&mut app, 1, PlayerCommand::CallWave);
    run(&mut app, 8.0);
    assert_eq!(waves_of(&app, 1).wave, 1);
    assert_eq!(waves_of(&app, 0).wave, 0);
    assert!(matches!(waves_of(&app, 0).phase, WavePhase::Intermission { .. }));
    let k = keeps(&app);
    let mut q = app.world.query::<(&WaveOf, &vs_physics::CharacterBody, &Enemy)>();
    let enemies: Vec<_> = q.iter(&app.world).map(|(w, b, _)| (w.0, b.position)).collect();
    assert!(!enemies.is_empty(), "player 1's wave came");
    let d = |p: Vec3Like, k: &Keep| Vec2::new(p.x - k.base.x as f32, p.z - k.base.z as f32).length();
    for (owner, pos) in &enemies {
        assert_eq!(*owner, PlayerId(1));
        // Out beyond player 1's keep, nearer it than player 0's.
        assert!(d(*pos, &k[1]) < d(*pos, &k[0]), "spawned on player 1's side: {pos}");
    }
    // They march on player 1's keep.
    let before: f32 = enemies.iter().map(|(_, p)| d(*p, &k[1])).sum::<f32>() / enemies.len() as f32;
    run(&mut app, 25.0);
    let mut q = app.world.query::<(&vs_physics::CharacterBody, &Enemy)>();
    let now: Vec<f32> = q.iter(&app.world).map(|(b, _)| d(b.position, &k[1])).collect();
    let after = now.iter().sum::<f32>() / now.len().max(1) as f32;
    assert!(after < before - 30.0, "closing in on player 1's keep: {before:.0} -> {after:.0} blocks");
}

type Vec3Like = vs_core::glam::Vec3;

#[test]
fn the_last_keep_standing_wins() {
    let mut app = wave_match(3, vs_game::maps::MatchMode::LastKeepStanding);
    run(&mut app, 0.5);
    let stats = |app: &App| app.world.resource::<PerPlayer<vs_game::stats::GameStats>>().0.clone();
    app.world.resource_mut::<PerPlayer<Keep>>()[PlayerId(1)].hp = 0.0;
    run(&mut app, 0.5);
    let s = stats(&app);
    assert!(s[1].over && !s[0].over && !s[2].over, "player 1 is out; the match goes on");
    assert_eq!(waves_of(&app, 1).phase, vs_game::enemy::WavePhase::GameOver, "no more waves for them");
    app.world.resource_mut::<PerPlayer<Keep>>()[PlayerId(0)].hp = 0.0;
    run(&mut app, 0.5);
    let s = stats(&app);
    assert!(s.iter().all(|s| s.over), "decided");
    assert_eq!(s.iter().map(|s| s.won).collect::<Vec<_>>(), [false, false, true], "player 2 wins");
}

#[test]
fn coop_players_win_together_after_n_waves() {
    use vs_game::enemy::{WavePhase, Waves};
    let mut app = wave_match(2, vs_game::maps::MatchMode::Coop { waves: 3 });
    run(&mut app, 0.5);
    let set = |app: &mut App, p: u8, wave: u32| app.world.resource_mut::<PerPlayer<Waves>>()[PlayerId(p)] = Waves { wave, phase: WavePhase::Intermission { remaining: 100.0 } };
    set(&mut app, 0, 3);
    set(&mut app, 1, 2);
    run(&mut app, 0.5);
    let won = |app: &App| app.world.resource::<PerPlayer<vs_game::stats::GameStats>>().0.iter().map(|s| (s.over, s.won)).collect::<Vec<_>>();
    assert_eq!(won(&app), [(false, false), (false, false)], "player 1 hasn't beaten wave 3 yet");
    set(&mut app, 1, 3);
    run(&mut app, 0.5);
    assert_eq!(won(&app), [(true, true), (true, true)], "both win");
}

#[test]
fn when_a_keep_falls_its_attackers_go_for_the_next_nearest() {
    let mut app = wave_match(2, vs_game::maps::MatchMode::Survival);
    run(&mut app, 3.0);
    let k = keeps(&app);
    // Follow the enemies' field from beside player 1's keep.
    let walk = |app: &mut App| {
        app.world.resource_mut::<vs_game::navigation::Navigation>().ensure_field();
        let nav = app.world.resource::<vs_game::navigation::Navigation>();
        let start = vs_core::glam::Vec3::new(k[1].base.x as f32 + 12.5, 0.0, k[1].base.z as f32 + 0.5);
        let mut at = vs_core::glam::Vec3::new(start.x, nav.ground(start.x, start.z).unwrap_or(0) as f32 + 1.0, start.z);
        for _ in 0..300 {
            match nav.flow_step(at) {
                Some(next) => at = next,
                None => break,
            }
        }
        at
    };
    let to = |p: vs_core::glam::Vec3, k: &Keep| Vec2::new(p.x - k.base.x as f32, p.z - k.base.z as f32).length();
    let end = walk(&mut app);
    assert!(to(end, &k[1]) < 6.0, "while it stands, enemies by player 1's keep go for it");
    app.world.resource_mut::<PerPlayer<Keep>>()[PlayerId(1)].hp = 0.0;
    // (The field is worked out again a slice per tick: a few seconds on this map.)
    run(&mut app, 12.0);
    let end = walk(&mut app);
    let (start_d, end_d) = (to(vs_core::glam::Vec3::new(k[1].base.x as f32, 0.0, k[1].base.z as f32), &k[0]), to(end, &k[0]));
    assert!(end_d < start_d - 150.0, "with it fallen, they head for player 0's keep: {start_d:.0} -> {end_d:.0} blocks from it");
}

/// Player 1 recruits soldiers and marches them to player 0's keep. In a last-keep-standing match
/// they fight player 0's workers and batter the keep; in co-op they leave it alone.
fn raid(mode: vs_game::maps::MatchMode) -> (App, f32) {
    raid_with(mode, Vec::new())
}

fn raid_with(mode: vs_game::maps::MatchMode, teams: Vec<u8>) -> (App, f32) {
    let players = teams.len().max(2) as u8;
    let mut app = vs_game::build_app_with(&GameConfig { players, world: WorldSettings::for_players(players), creative: true, mode, teams, ..Default::default() });
    run(&mut app, 0.5);
    for r in [vs_game::resources::IRON, vs_game::resources::FOOD] {
        vs_game::storage::add_to_keep_of(&mut app.world, PlayerId(1), r, 400);
    }
    for _ in 0..4 {
        send_as(&mut app, 1, PlayerCommand::RecruitSoldier);
    }
    run(&mut app, 5.0);
    let soldiers: Vec<NetId> = {
        let mut q = app.world.query_filtered::<(&NetId, &Owner), bevy_ecs::query::With<vs_game::military::Soldier>>();
        q.iter(&app.world).filter(|(_, o)| o.0 == PlayerId(1)).map(|(n, _)| *n).collect()
    };
    assert_eq!(soldiers.len(), 4, "recruited");
    // (They'd march there; here they start close, so the test doesn't depend on the map between.)
    let k0 = keeps(&app)[0].clone();
    let near = IVec2::new(k0.base.x + k0.half + 6, k0.base.z);
    let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(near).unwrap().as_vec3() + vs_core::glam::Vec3::new(0.5, 0.05, 0.5);
    {
        let mut q = app.world.query_filtered::<(&mut vs_physics::CharacterBody, &Owner), bevy_ecs::query::With<vs_game::military::Soldier>>();
        for (mut b, o) in q.iter_mut(&mut app.world) {
            if o.0 == PlayerId(1) {
                b.position = ground;
            }
        }
    }
    send_as(&mut app, 1, PlayerCommand::MoveUnits { units: soldiers, to: IVec2::new(k0.base.x + k0.half + 2, k0.base.z) });
    run(&mut app, 30.0);
    let hp = keeps(&app)[0].hp;
    (app, hp)
}

#[test]
fn in_a_versus_match_soldiers_attack_a_rival_keep() {
    let (app, hp) = raid(vs_game::maps::MatchMode::LastKeepStanding);
    let k = &keeps(&app)[0];
    assert!(hp < k.max_hp, "the rival keep took damage: {hp} / {}", k.max_hp);
}

#[test]
fn in_co_op_soldiers_leave_an_ally_alone() {
    let (app, hp) = raid(vs_game::maps::MatchMode::Coop { waves: 10 });
    assert_eq!(hp, keeps(&app)[0].max_hp, "an ally's keep is untouched");
}

#[test]
fn allies_leave_each_others_keeps_alone() {
    // (A third player, alone, so the allies still have someone to beat.)
    let (app, hp) = raid_with(vs_game::maps::MatchMode::LastKeepStanding, vec![1, 1, 0]);
    assert_eq!(hp, keeps(&app)[0].max_hp, "an ally's keep is untouched");
}

#[test]
fn an_alliance_wins_together_once_the_other_side_has_fallen() {
    use vs_game::maps::MatchMode;
    let config = GameConfig { players: 3, mode: MatchMode::LastKeepStanding, teams: vec![1, 0, 1], ..Default::default() };
    let app = vs_game::build_app_with(&GameConfig { world: WorldSettings::for_players(3), creative: true, ..config.clone() });
    let mut keeps = app.world.resource::<PerPlayer<Keep>>().clone();
    let waves = app.world.resource::<PerPlayer<vs_game::enemy::Waves>>().clone();
    assert_eq!(vs_game::stats::match_won(&config, &keeps, &waves), None, "two sides still standing");
    // Player 0 falls: their ally (player 2) still stands against player 1.
    keeps[PlayerId(0)].hp = 0.0;
    assert_eq!(vs_game::stats::match_won(&config, &keeps, &waves), None);
    // Player 1 falls: team 1 wins, including player 0 whose keep fell.
    keeps[PlayerId(1)].hp = 0.0;
    assert_eq!(vs_game::stats::match_won(&config, &keeps, &waves), Some(vec![PlayerId(0), PlayerId(2)]));
}

/// Everything of `r` the players have: in their stores, plus what open offers hold back.
fn total_held(app: &mut App, r: vs_economy::ResourceId) -> u32 {
    let players = app.world.resource::<PerPlayer<Keep>>().len();
    let stored: u32 = (0..players).map(|p| vs_game::storage::stored(&mut app.world, PlayerId(p as u8)).get(r)).sum();
    let held: u32 = app.world.resource::<vs_game::exchange::Offers>().open.iter().filter(|o| o.give.0 == r).map(|o| o.give.1).sum();
    stored + held
}

#[test]
fn gifts_and_trades_move_goods_between_players_and_never_make_or_lose_any() {
    use vs_game::resources::{FOOD, STONE};
    let mut app = match_of(3);
    run(&mut app, 0.5);
    let have = |app: &mut App, p: u8, r| vs_game::storage::stored(&mut app.world, PlayerId(p)).get(r);
    // A gift arrives at once.
    let (a, b) = (have(&mut app, 0, WOOD), have(&mut app, 1, WOOD));
    send_as(&mut app, 0, PlayerCommand::Gift { to: PlayerId(1), resource: WOOD, amount: 10 });
    run(&mut app, 0.1);
    assert_eq!((have(&mut app, 0, WOOD), have(&mut app, 1, WOOD)), (a - 10, b + 10), "the gift moved");
    // An offer holds its goods back; accepting swaps both sides.
    send_as(&mut app, 1, PlayerCommand::OfferTrade { to: PlayerId(2), give: (WOOD, 5), want: (STONE, 4) });
    run(&mut app, 0.1);
    let offer = app.world.resource::<vs_game::exchange::Offers>().open[0].clone();
    assert_eq!(have(&mut app, 1, WOOD), b + 5, "five held back");
    let (w2, s1) = (have(&mut app, 2, WOOD), have(&mut app, 1, STONE));
    send_as(&mut app, 0, PlayerCommand::AcceptTrade { offer: offer.id });
    run(&mut app, 0.1);
    assert_eq!(app.world.resource::<vs_game::exchange::Offers>().open.len(), 1, "only the player it was made to can take it");
    send_as(&mut app, 2, PlayerCommand::AcceptTrade { offer: offer.id });
    run(&mut app, 0.1);
    assert!(app.world.resource::<vs_game::exchange::Offers>().open.is_empty());
    assert_eq!((have(&mut app, 2, WOOD), have(&mut app, 1, STONE)), (w2 + 5, s1 + 4), "both sides swapped");
    // Nobody can offer what they don't have.
    send_as(&mut app, 0, PlayerCommand::OfferTrade { to: PlayerId(1), give: (FOOD, 100_000), want: (WOOD, 1) });
    run(&mut app, 0.1);
    assert!(app.world.resource::<vs_game::exchange::Offers>().open.is_empty());

    // Then a long jumble of gifts, offers, takes, refusals and lapses: the totals never change.
    let before = [WOOD, STONE, FOOD].map(|r| total_held(&mut app, r));
    let mut seed = 0x2545_f491_u32;
    let mut next = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    for _ in 0..200 {
        let (from, to) = (next(3) as u8, next(3) as u8);
        let r = [WOOD, STONE, FOOD][next(3) as usize];
        let open: Vec<u32> = app.world.resource::<vs_game::exchange::Offers>().open.iter().map(|o| o.id).collect();
        let pick = |n: u32| open.get(n as usize % open.len().max(1)).copied().unwrap_or(0);
        let c = match next(4) {
            0 => PlayerCommand::Gift { to: PlayerId(to), resource: r, amount: 1 + next(8) },
            1 => PlayerCommand::OfferTrade { to: PlayerId(to), give: (r, 1 + next(6)), want: ([WOOD, STONE, FOOD][next(3) as usize], 1 + next(6)) },
            2 => PlayerCommand::AcceptTrade { offer: pick(next(9)) },
            _ => PlayerCommand::WithdrawTrade { offer: pick(next(9)) },
        };
        send_as(&mut app, from, c);
        run(&mut app, 0.2);
    }
    // And whatever is still open lapses, giving its goods back.
    run(&mut app, vs_game::exchange::OFFER_SECS as f32 + 1.0);
    assert!(app.world.resource::<vs_game::exchange::Offers>().open.is_empty(), "lapsed");
    assert_eq!([WOOD, STONE, FOOD].map(|r| total_held(&mut app, r)), before, "nothing made or lost");
}

#[test]
fn on_a_map_of_islands_every_player_starts_on_enough_land_with_iron_gold_and_wood() {
    use vs_game::world::{MIN_START_LAND, START_RESOURCE_RADIUS};
    let archipelago = vs_game::maps::presets().into_iter().find(|p| p.name == "Archipelago").expect("the Archipelago template").map;
    for players in [2u8, 4] {
        let config = GameConfig { map: archipelago.clone(), players, world: WorldSettings::for_players(players), creative: true, mode: vs_game::maps::MatchMode::LastKeepStanding, ..Default::default() };
        let mut app = vs_game::build_app_with(&config);
        let keeps = keeps(&app);
        let nav = app.world.resource::<vs_game::navigation::Navigation>();
        for (i, k) in keeps.iter().enumerate() {
            let at = IVec2::new(k.base.x, k.base.z);
            // Land that can be walked to round the keep, counted in 4×4 cells.
            let mut seen = std::collections::BTreeSet::from([(0, 0)]);
            let mut todo = vec![(0, 0)];
            while let Some((x, z)) = todo.pop() {
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let n: (i32, i32) = (x + dx, z + dz);
                    let c = at + IVec2::new(n.0 * 4, n.1 * 4);
                    if n.0 * n.0 + n.1 * n.1 <= 16 * 16 && !seen.contains(&n) && nav.surface_at(c).is_some() && !nav.is_water(c) {
                        seen.insert(n);
                        todo.push(n);
                    }
                }
            }
            assert!(seen.len() >= MIN_START_LAND * 3 / 4, "{players} players: keep {i} at {at} has {} cells of land round it", seen.len());
        }
        let deposits = app.world.resource::<vs_game::world::OreDeposits>().0.clone();
        let trees = app.world.resource::<vs_game::world::Forest>().trees.clone();
        for (i, k) in keeps.iter().enumerate() {
            let near = |p: vs_core::glam::IVec3, r: i32| (p.x - k.base.x).abs() <= r && (p.z - k.base.z).abs() <= r;
            let iron = deposits.iter().filter(|d| !d.gold && near(d.center, START_RESOURCE_RADIUS)).count();
            let gold = deposits.iter().filter(|d| d.gold && near(d.center, START_RESOURCE_RADIUS)).count();
            let wood = trees.iter().filter(|t| near(t.base, 48)).count();
            println!("{players} players, keep {i}: {iron} iron, {gold} gold, {wood} trees");
            assert!(iron >= 1 && gold >= 1, "{players} players: keep {i} has iron and gold close by ({iron}, {gold})");
            assert!(wood >= 30, "{players} players: keep {i} has woods ({wood} trees)");
        }
        // And the keeps are apart (not two on one small island).
        for (i, a) in keeps.iter().enumerate() {
            for b in &keeps[i + 1..] {
                let d = a.base.as_vec3().distance(b.base.as_vec3());
                assert!(d > 120.0, "{players} players: keeps {} and {} are {d:.0} apart", a.base, b.base);
            }
        }
        let _ = &mut app;
    }
}

#[test]
fn players_can_pick_where_they_start_or_have_the_sites_dealt_at_random() {
    use vs_game::world::{PICK_REACH, WorldPlugin, keep_sites_for};
    // (A middling map: every candidate start is weighed, which takes a while on a big one.)
    let world = WorldSettings { half_chunks: 12, river_x: 87.0, river_amplitude: 39.0, river_wavelength: 480.0, spawn_radius: 160.0, extra_rivers: 2, ..Default::default() };
    let base = GameConfig { players: 3, world, mode: vs_game::maps::MatchMode::LastKeepStanding, ..Default::default() };
    let terrain = |c: &GameConfig| WorldPlugin::for_config(c).terrain;
    let plain = keep_sites_for(&terrain(&base), &base);
    // Two players pick spots near opposite edges; the third leaves it to the game.
    let half = (base.world.half_chunks * 32) as i32;
    let picks = [[-half + 110, 0], [half - 110, 40]];
    let chose = GameConfig { starts: vec![Some(picks[0]), Some(picks[1]), None], ..base.clone() };
    let sites = keep_sites_for(&terrain(&chose), &chose);
    for (i, p) in picks.iter().enumerate() {
        let d = sites[i].as_vec2().distance(vs_core::glam::Vec2::new(p[0] as f32, p[1] as f32));
        // (Within reach of the pick, or the nearest good ground if the pick was in water.)
        assert!(d <= PICK_REACH * 3.0, "player {i} starts near their pick ({} for {p:?}, {d:.0} away)", sites[i]);
        assert!(sites[i].as_vec2().distance(vs_core::glam::Vec2::new(p[0] as f32, p[1] as f32)) < plain.iter().map(|s| s.as_vec2().distance(vs_core::glam::Vec2::new(p[0] as f32, p[1] as f32))).fold(f32::MAX, f32::min) + PICK_REACH, "nearer the pick than any default site");
    }
    for i in 0..2 {
        assert!(sites[2].as_vec2().distance(sites[i].as_vec2()) > 150.0, "the third is placed well away from the picks: {sites:?}");
    }
    // The built world puts the keeps there.
    let app = vs_game::build_app_with(&GameConfig { creative: true, ..chose.clone() });
    for (k, s) in keeps(&app).iter().zip(&sites) {
        assert!(IVec2::new(k.base.x, k.base.z).as_vec2().distance(s.as_vec2()) <= 34.0, "keep at {} for site {s}", k.base);
    }
    // Dealt at random: the same sites in another order.
    let dealt = GameConfig { start_seed: 7, ..base.clone() };
    let mut shuffled = keep_sites_for(&terrain(&dealt), &dealt);
    assert_ne!(shuffled, plain, "a different deal");
    shuffled.sort_by_key(|c| (c.x, c.y));
    let mut sorted = plain.clone();
    sorted.sort_by_key(|c| (c.x, c.y));
    assert_eq!(shuffled, sorted, "the same sites");
}

/// Player 1's four soldiers, recruited and standing `off` from player 0's keep.
fn raiders(app: &mut App, off: IVec2) -> Vec<NetId> {
    for r in [vs_game::resources::IRON, vs_game::resources::FOOD] {
        vs_game::storage::add_to_keep_of(&mut app.world, PlayerId(1), r, 400);
    }
    for _ in 0..4 {
        send_as(app, 1, PlayerCommand::RecruitSoldier);
    }
    run(app, 5.0);
    let k0 = keeps(app)[0].clone();
    let at = IVec2::new(k0.base.x, k0.base.z) + off;
    let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(at).unwrap().as_vec3() + vs_core::glam::Vec3::new(0.5, 0.05, 0.5);
    let mut q = app.world.query_filtered::<(&NetId, &mut vs_physics::CharacterBody, &Owner), bevy_ecs::query::With<vs_game::military::Soldier>>();
    let mut out = Vec::new();
    for (n, mut b, o) in q.iter_mut(&mut app.world) {
        if o.0 == PlayerId(1) {
            b.position = ground;
            out.push(*n);
        }
    }
    assert_eq!(out.len(), 4, "recruited");
    out
}

/// In a versus match soldiers wreck a rival's buildings, not just its keep.
#[test]
fn soldiers_wreck_a_rival_building() {
    let mut app = vs_game::build_app_with(&GameConfig { players: 2, world: WorldSettings::for_players(2), creative: true, mode: vs_game::maps::MatchMode::LastKeepStanding, ..Default::default() });
    run(&mut app, 0.5);
    let k0 = keeps(&app)[0].clone();
    let around = (8..24).flat_map(|d| [IVec2::new(d, 0), IVec2::new(-d, 0), IVec2::new(0, d), IVec2::new(0, -d)]).map(|o| IVec2::new(k0.base.x, k0.base.z) + o);
    let house = place_somewhere(&mut app, BuildingKind::House, around).expect("a house for player 0");
    for _ in 0..120 {
        run(&mut app, 1.0);
        if buildings(&mut app, BuildingKind::House).iter().any(|(n, b)| *n == house && b.complete) {
            break;
        }
    }
    let (_, b) = buildings(&mut app, BuildingKind::House).into_iter().find(|(n, _)| *n == house).expect("still there");
    assert!(b.complete, "the house got built");
    let off = IVec2::new(b.origin.x - k0.base.x, b.origin.z - k0.base.z);
    let off = off + off.signum() * 5;
    let soldiers = raiders(&mut app, off);
    send_as(&mut app, 1, PlayerCommand::MoveUnits { units: soldiers, to: IVec2::new(b.origin.x, b.origin.z) + off.signum() * 3 });
    for _ in 0..90 {
        run(&mut app, 1.0);
        if !buildings(&mut app, BuildingKind::House).iter().any(|(n, _)| *n == house) {
            return;
        }
    }
    panic!("the rival house still stands");
}

/// Soldiers break through a rival's wall round its keep to get at it.
#[test]
fn soldiers_break_through_a_rival_wall_to_its_keep() {
    let mut app = vs_game::build_app_with(&GameConfig { players: 2, world: WorldSettings::for_players(2), creative: true, mode: vs_game::maps::MatchMode::LastKeepStanding, ..Default::default() });
    run(&mut app, 0.5);
    let k0 = keeps(&app)[0].clone();
    // A ring of stone wall three high, four blocks out from the keep.
    let r = k0.half + 4;
    let bricks = app.world.resource::<vs_game::world::Blocks>().stone_bricks;
    let ground = |app: &App, c: IVec2| app.world.resource::<vs_game::navigation::Navigation>().surface_at(c).unwrap().y;
    let ring: Vec<IVec2> = (-r..=r).flat_map(|i| [IVec2::new(i, -r), IVec2::new(i, r), IVec2::new(-r, i), IVec2::new(r, i)]).map(|o| IVec2::new(k0.base.x, k0.base.z) + o).collect();
    let heights: Vec<i32> = ring.iter().map(|&c| ground(&app, c)).collect();
    {
        let mut vw = app.world.resource_mut::<vs_voxel::VoxelWorld>();
        for (c, y) in ring.iter().zip(heights) {
            for dy in 0..3 {
                vw.set(vs_core::glam::IVec3::new(c.x, y + dy, c.y), bricks);
            }
        }
    }
    run(&mut app, 0.5);
    let soldiers = raiders(&mut app, IVec2::new(r + 6, 0));
    send_as(&mut app, 1, PlayerCommand::MoveUnits { units: soldiers, to: IVec2::new(k0.base.x + k0.half + 2, k0.base.z) });
    run(&mut app, 60.0);
    let hp = keeps(&app)[0].hp;
    assert!(hp < k0.max_hp, "through the wall and at the keep: {hp} / {}", k0.max_hp);
}

/// Archers: recruited with wood and food, they shoot a rival's keep from range (without
/// walking up to its wall), and a save keeps them archers.
#[test]
fn archers_shoot_from_range_and_stay_archers_in_a_save() {
    let mut app = vs_game::build_app_with(&GameConfig { players: 2, world: WorldSettings::for_players(2), creative: true, mode: vs_game::maps::MatchMode::LastKeepStanding, ..Default::default() });
    run(&mut app, 0.5);
    for r in [WOOD, vs_game::resources::FOOD] {
        vs_game::storage::add_to_keep_of(&mut app.world, PlayerId(1), r, 400);
    }
    for _ in 0..3 {
        send_as(&mut app, 1, PlayerCommand::RecruitArcher { at: None });
    }
    run(&mut app, 5.0);
    let archers = |app: &mut App| {
        let mut q = app.world.query::<(&NetId, &vs_game::military::Soldier, &mut vs_physics::CharacterBody, &Owner)>();
        q.iter_mut(&mut app.world).filter(|(_, s, _, o)| o.0 == PlayerId(1) && s.archer).map(|(n, ..)| *n).collect::<Vec<_>>()
    };
    let ids = archers(&mut app);
    assert_eq!(ids.len(), 3, "three archers recruited");
    let k0 = keeps(&app)[0].clone();
    // Ten blocks out from the keep's wall, ordered to stay there.
    let spot = IVec2::new(k0.base.x + k0.half + 10, k0.base.z);
    let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(spot).unwrap().as_vec3() + vs_core::glam::Vec3::new(0.5, 0.05, 0.5);
    {
        let mut q = app.world.query::<(&vs_game::military::Soldier, &mut vs_physics::CharacterBody, &Owner)>();
        for (s, mut b, o) in q.iter_mut(&mut app.world) {
            if o.0 == PlayerId(1) && s.archer {
                b.position = ground;
            }
        }
    }
    run(&mut app, 20.0);
    let hp = keeps(&app)[0].hp;
    assert!(hp < k0.max_hp, "arrows hit the keep: {hp} / {}", k0.max_hp);
    let mut q = app.world.query::<(&vs_game::military::Soldier, &vs_physics::CharacterBody)>();
    for (s, b) in q.iter(&app.world).filter(|(s, _)| s.archer) {
        let d = k0.distance_xz(b.position);
        assert!(d > 3.0, "shooting from range, not at the wall ({d:.1} blocks; engaged {})", s.engaged);
    }
    // Saved and loaded: still archers, with an archer's health.
    let json = vs_game::save::to_json(&mut app.world);
    let mut back = vs_game::save::load_json(&json).expect("loads");
    let mut q = back.world.query::<(&vs_game::military::Soldier, &vs_combat::Health)>();
    let loaded: Vec<f32> = q.iter(&back.world).filter(|(s, _)| s.archer).map(|(_, h)| h.max).collect();
    assert_eq!(loaded, vec![vs_game::military::ARCHER_HP; 3]);
}

/// A lobby's start settings: so many workers and soldiers each, and the goods so many times over.
#[test]
fn every_player_starts_with_the_lobby_s_units_and_goods() {
    let start = vs_game::maps::StartSettings { workers: 10, soldiers: 4, goods_times: 5 };
    let mut app = vs_game::build_app_with(&GameConfig { players: 2, world: WorldSettings::for_players(2), start, ..Default::default() });
    run(&mut app, 0.5);
    for p in 0..2u8 {
        let mut q = app.world.query::<(&Owner, bevy_ecs::query::Has<vs_game::workers::Worker>, bevy_ecs::query::Has<vs_game::military::Soldier>)>();
        let (w, s) = q.iter(&app.world).filter(|(o, ..)| o.0 == PlayerId(p)).fold((0, 0), |(w, s), (_, iw, is)| (w + iw as u32, s + is as u32));
        assert_eq!((w, s), (10, 4), "player {p}'s units");
        assert_eq!(app.world.resource::<PerPlayer<Stockpile>>()[PlayerId(p)].0.get(WOOD), 200, "five times the 40 wood");
    }
}

/// Versus: a tower's shots at a rival behind the rival's own wall (taller than the line of
/// fire) hit the wall, breaking it block by block, rather than passing through.
#[test]
fn towers_shoot_through_rival_walls_only_by_breaking_them() {
    use vs_core::glam::{IVec3, Vec3};
    let mut app = vs_game::build_app_with(&GameConfig { players: 2, world: WorldSettings::for_players(2), creative: true, mode: vs_game::maps::MatchMode::LastKeepStanding, ..Default::default() });
    run(&mut app, 0.5);
    let k1 = keeps(&app)[1].clone();
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    let ground = |c: IVec2| nav.surface_at(c).unwrap();
    // Player 1's soldier 8 blocks out from their keep, their wall 3 further on, player 0's
    // sniper tower 12 beyond that.
    let base = IVec2::new(k1.base.x, k1.base.z);
    let (at_soldier, at_wall, at_tower) = (base + IVec2::new(k1.half + 8, 0), base + IVec2::new(k1.half + 11, 0), base + IVec2::new(k1.half + 23, 0));
    let (gs, gw, gt) = (ground(at_soldier), ground(at_wall), ground(at_tower));
    let bricks = app.world.resource::<vs_game::world::Blocks>().stone_bricks;
    let wall: Vec<IVec3> = (-2..=2).flat_map(|dz| (-2..10).map(move |dy| IVec3::new(at_wall.x, gw.y + dy, at_wall.y + dz))).collect();
    {
        let mut vw = app.world.resource_mut::<vs_voxel::VoxelWorld>();
        for &p in &wall {
            vw.set(p, bricks);
        }
    }
    let id = app.world.resource_mut::<vs_core::NetIds>().allocate();
    vs_game::military::spawn_recruit(&mut app.world, PlayerId(1));
    {
        let mut q = app.world.query::<(&mut vs_physics::CharacterBody, &Owner, &mut vs_game::military::Soldier)>();
        for (mut b, o, mut s) in q.iter_mut(&mut app.world) {
            if o.0 == PlayerId(1) {
                b.position = gs.as_vec3() + Vec3::new(0.5, 0.05, 0.5);
                s.guard = Some(b.position);
            }
        }
    }
    let config = app.world.resource::<GameConfig>().clone();
    app.world.spawn((vs_combat::Turret::new(vs_game::turrets::TurretKind::Sniper.base_stats()), vs_core::Position(gt.as_vec3() + Vec3::new(0.5, 2.5, 0.5)), vs_game::military::team_of(&config, PlayerId(0)), id));
    run(&mut app, 8.0);
    let hp = {
        let mut q = app.world.query::<(&vs_combat::Health, &Owner, &vs_game::military::Soldier)>();
        q.iter(&app.world).find(|(_, o, _)| o.0 == PlayerId(1)).map(|(h, ..)| h.hp).unwrap()
    };
    let struck = |app: &App| {
        let (vw, damage) = (app.world.resource::<vs_voxel::VoxelWorld>(), app.world.resource::<vs_game::enemy::BlockDamage>());
        (wall.iter().filter(|&&p| damage.hits(p) > 0).count(), wall.iter().filter(|&&p| vw.get(p) != bricks).count())
    };
    let (hit, broken) = struck(&app);
    assert!(hit + broken > 0, "the wall took the shots");
    assert_eq!(hp, vs_game::military::SOLDIER_HP, "and the soldier behind it none");
    // Kept at, the wall breaks.
    run(&mut app, 60.0);
    assert!(struck(&app).1 > 0, "a block of it broken");
}
