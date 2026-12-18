//! Big late-game structures (town centers, fortresses) and supply routes.

use crate::support::*;
use bevy_ecs::query::With;
use vs_core::glam::{IVec2, Vec3};
use vs_core::{App, NetId, Position};
use vs_game::buildings::BuildingKind;
use vs_game::commands::PlayerCommand;
use vs_game::resources::{BARS, FOOD, GOLD, IRON, STONE, WOOD};
use vs_game::storage::{Store, add_to_keep};
use vs_game::workers::Worker;

/// Spots in rings round the keep, nearest first, for big buildings to try.
fn ring_spots(from: i32, to: i32) -> Vec<IVec2> {
    let mut v: Vec<IVec2> = (-to..=to).flat_map(|z| (-to..=to).map(move |x| IVec2::new(x, z))).filter(|c| c.abs().max_element() >= from && (c.x + c.y) % 3 == 0).collect();
    v.sort_by_key(|c| (c.length_squared(), c.x, c.y));
    v
}

fn rich_app(keep_level: u8, creative: bool) -> App {
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { creative, ..Default::default() });
    for (r, n) in [(WOOD, 400), (STONE, 500), (IRON, 80), (GOLD, 40), (FOOD, 200), (BARS, 30)] {
        add_to_keep(&mut app.world, r, n);
    }
    p0_mut::<vs_game::keep::Keep>(&mut app.world).level = keep_level;
    run(&mut app, 0.5);
    app
}

fn position_of(app: &mut App, id: NetId) -> Vec3 {
    let mut q = app.world.query::<(&NetId, &Position)>();
    q.iter(&app.world).find(|(n, _)| **n == id).map(|(_, p)| p.0).unwrap()
}

#[test]
fn a_town_center_trains_units_holds_goods_and_shelters_workers() {
    let mut app = rich_app(vs_game::keep::LOGISTICS_LEVEL, true);
    let me = vs_game::players::PlayerId(0);
    let cap = vs_game::players::population::of(&mut app.world, me).cap;
    let center = place_somewhere(&mut app, BuildingKind::TownCenter, ring_spots(22, 40)).expect("town center placed");
    run(&mut app, 240.0);
    assert!(complete(&mut app, center), "town center built");
    assert_eq!(vs_game::players::population::of(&mut app.world, me).cap, cap + 10, "room for 10 more");
    app.world.resource_mut::<vs_game::controls::Controls>().selected_building = Some(center);
    run_with_frames(&mut app, 0.1);
    let labels: Vec<String> = app.world.resource::<vs_game::hud::HudState>().building.as_ref().expect("card").actions.iter().map(|b| b.label.clone()).collect();
    assert!(labels.iter().any(|l| l.starts_with(":worker: Train worker")) && labels.iter().any(|l| l == ":route: Ferry goods from here…"), "{labels:?}");
    let at = position_of(&mut app, center);

    // A worker trained there steps out of its doorway.
    let before: Vec<NetId> = app.world.query_filtered::<&NetId, With<Worker>>().iter(&app.world).copied().collect();
    send(&mut app, PlayerCommand::TrainAt { building: center });
    run(&mut app, 60.0);
    let mut q = app.world.query_filtered::<(&NetId, &Position), With<Worker>>();
    let new: Vec<Vec3> = q.iter(&app.world).filter(|(n, _)| !before.contains(n)).map(|(_, p)| p.0).collect();
    assert_eq!(new.len(), 1, "one worker trained");

    // It takes goods like any store.
    let mut q = app.world.query::<(&NetId, &Store)>();
    assert!(q.iter(&app.world).any(|(n, _)| *n == center), "a store");

    // Recalled workers near it shelter there rather than walk back to the keep.
    send(&mut app, PlayerCommand::SetRecall(true));
    run(&mut app, 40.0);
    let mut q = app.world.query::<(&Worker, &Position)>();
    let near_center = q.iter(&app.world).filter(|(w, p)| w.sheltered && Vec3::new(p.0.x - at.x, 0.0, p.0.z - at.z).length() < 6.0).count();
    assert!(near_center >= 1, "the trained worker sheltered in the town center");
}

#[test]
fn a_fortress_has_four_heavy_guns_that_go_with_it() {
    use vs_combat::Turret;
    use vs_game::turrets::{FortressGun, TurretKind, fortress_stats};
    let mut app = rich_app(vs_game::keep::INDUSTRY_LEVEL, true);
    let fort = place_somewhere(&mut app, BuildingKind::Fortress, ring_spots(14, 40)).expect("fortress placed");
    run(&mut app, 900.0);
    assert!(complete(&mut app, fort), "fortress built");
    let guns: Vec<(FortressGun, Turret)> = {
        let mut q = app.world.query::<(&FortressGun, &Turret)>();
        q.iter(&app.world).map(|(g, t)| (*g, t.clone())).collect()
    };
    assert_eq!(guns.len(), 4, "a gun on each tower");
    for kind in TurretKind::ALL.into_iter().filter(|k| *k != TurretKind::Naval) {
        let (_, t) = guns.iter().find(|(g, _)| g.kind == kind).expect("one of each kind");
        assert!(t.enabled, "no power needed");
        assert_eq!(t.stats, fortress_stats(kind.base_stats()));
        assert!(t.stats.damage > kind.base_stats().damage && t.stats.range > kind.base_stats().range, "heavier than the turret");
    }
    // Saved and loaded: the same guns.
    let json = vs_game::save::to_json(&mut app.world);
    let mut loaded = vs_game::save::load_json(&json).expect("loads");
    run(&mut loaded, 0.5);
    assert_eq!(loaded.world.query::<&FortressGun>().iter(&loaded.world).count(), 4);
    // Gone with the fortress.
    let e = {
        let mut q = app.world.query::<(bevy_ecs::entity::Entity, &NetId)>();
        q.iter(&app.world).find(|(_, n)| **n == fort).map(|(e, _)| e).unwrap()
    };
    app.world.despawn(e);
    run(&mut app, 0.5);
    assert_eq!(app.world.query::<&FortressGun>().iter(&app.world).count(), 0, "guns removed with the fortress");
}

#[test]
fn carts_ferry_the_chosen_goods_up_to_their_cap() {
    use vs_game::routes::NO_CAP;
    let mut app = rich_app(vs_game::keep::LOGISTICS_LEVEL, true);
    let depot = place_somewhere(&mut app, BuildingKind::CartDepot, ring_spots(8, 20)).expect("depot placed");
    // Pallets by the keep, and a row out east.
    let near = place_somewhere(&mut app, BuildingKind::Pallet, ring_spots(6, 12)).expect("near pallet");
    let far_spots: Vec<IVec2> = (0..40).map(|i| IVec2::new(30 + i % 8, -4 + i / 8 * 2)).collect();
    let far = place_somewhere(&mut app, BuildingKind::Pallet, far_spots.clone()).expect("far pallet");
    let far2 = place_somewhere(&mut app, BuildingKind::Pallet, far_spots).expect("second far pallet");
    run(&mut app, 90.0);
    assert!([depot, near, far, far2].iter().all(|id| complete(&mut app, *id)), "built");
    send(&mut app, PlayerCommand::BuildVehicle { at: depot });
    run(&mut app, 40.0);
    // Stone on the near pallet (the keep's cellar is near too).
    {
        let mut q = app.world.query::<(&NetId, &mut Store)>();
        if let Some((_, mut s)) = q.iter_mut(&mut app.world).find(|(n, _)| **n == near) {
            s.put(STONE, 200);
        }
    }
    send(&mut app, PlayerCommand::SetRoute { from: near, to: Some(far) });
    send(&mut app, PlayerCommand::SetRouteCap { from: near, resource: STONE, cap: 100 });
    // The card shows where the route goes and each good's cap.
    run(&mut app, 0.2);
    app.world.resource_mut::<vs_game::controls::Controls>().selected_building = Some(near);
    run_with_frames(&mut app, 0.1);
    let labels: Vec<String> = app.world.resource::<vs_game::hud::HudState>().building.as_ref().expect("card").actions.iter().map(|b| b.label.clone()).collect();
    assert!(labels.iter().any(|l| l == ":route: To Pallet: change") && labels.iter().any(|l| l.ends_with("Stone: up to 100")) && labels.iter().any(|l| l.ends_with("Wood: off")), "{labels:?}");
    run(&mut app, 240.0);
    let stone_at = |app: &mut App, ids: &[NetId]| {
        let mut q = app.world.query::<(&NetId, &Store)>();
        q.iter(&app.world).filter(|(n, _)| ids.contains(n)).map(|(_, s)| s.items.get(STONE)).sum::<u32>()
    };
    let got = stone_at(&mut app, &[far, far2]);
    assert!((60..=100).contains(&got), "the far end filled to its cap of 100, no more: {got}");
    run(&mut app, 120.0);
    let got = stone_at(&mut app, &[far, far2]);
    assert!((90..=100).contains(&got), "topped up to the cap: {got}");
    // No cap: as much as fits.
    send(&mut app, PlayerCommand::SetRouteCap { from: near, resource: STONE, cap: NO_CAP });
    run(&mut app, 240.0);
    assert!(stone_at(&mut app, &[far, far2]) > 100, "more once the cap is lifted");
    // Stopping the route.
    send(&mut app, PlayerCommand::SetRoute { from: near, to: None });
    run(&mut app, 0.5);
    assert!(app.world.query::<&vs_game::routes::Route>().iter(&app.world).next().is_none());
}

#[test]
fn a_shift_click_on_train_trains_five() {
    use vs_core::input::{Input, Key};
    let mut app = rich_app(0, false);
    let me = vs_game::players::PlayerId(0);
    let before = vs_game::players::population::of(&mut app.world, me);
    // One press of "Train worker" with Shift held.
    run_with_frames(&mut app, 0.1);
    app.world.resource_mut::<Input>().press_key(Key::Shift);
    app.world.resource_mut::<Input>().tap_key(Key::Ui(vs_game::hud::UI_TRAIN_WORKER));
    run_with_frames(&mut app, 0.2);
    app.world.resource_mut::<Input>().release_key(Key::Shift);
    let after = vs_game::players::population::of(&mut app.world, me);
    // Five, or as many as there's room for.
    let room = before.cap - before.units - before.queued;
    assert_eq!(after.units + after.queued, before.units + before.queued + room.min(5), "{before:?} → {after:?}");
    assert!(room >= 2, "the test needs room for more than one ({before:?})");
}

/// Two houses ordered one after the other: the second queues behind the first in the job panel,
/// and workers finish the first before the second (not both at once, half done).
#[test]
fn like_buildings_are_built_one_by_one() {
    let mut app = rich_app(vs_game::keep::LOGISTICS_LEVEL, false);
    let first = place_somewhere(&mut app, BuildingKind::House, ring_spots(14, 30)).expect("first house");
    let second = place_somewhere(&mut app, BuildingKind::House, ring_spots(30, 46)).expect("second house");
    {
        let orders = &app.world.resource::<vs_game::players::PerPlayer<vs_game::orders::Orders>>()[vs_game::players::PlayerId(0)];
        let houses: Vec<usize> = orders.list.iter().enumerate().filter(|(_, o)| o.label == "House").map(|(i, _)| i).collect();
        assert_eq!(houses.len(), 2);
        assert_eq!(houses[1], houses[0] + 1, "side by side in the panel");
        assert_eq!(orders.list[houses[1]].reserved, 0, "the second keeps no workers of its own");
    }
    // The first is finished while the second has barely started (or not at all).
    let mut first_done_at = None;
    for t in 0..600 {
        run(&mut app, 1.0);
        if first_done_at.is_none() && complete(&mut app, first) {
            first_done_at = Some(t);
            assert!(!complete(&mut app, second), "the first house is finished first");
        }
        if complete(&mut app, second) {
            break;
        }
    }
    assert!(first_done_at.is_some() && complete(&mut app, second), "both get built");
}

/// A ladder up the side of a wall ten blocks high: workers build it rung by rung from the
/// bottom (standing on the rungs below), a worker sent onto the wall climbs it there, workers
/// carry stone up it to build on the wall top, and the way down works too.
#[test]
fn workers_build_a_tall_ladder_climb_it_and_carry_goods_up_it() {
    use vs_game::resources::{STONE, WOOD};
    let mut app = rich_app(vs_game::keep::LOGISTICS_LEVEL, false);
    add_to_keep(&mut app.world, WOOD, 30);
    add_to_keep(&mut app.world, STONE, 10);
    // A wall ten blocks high along x = 16, z -3..=3.
    let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(IVec2::new(15, 0)).unwrap().y;
    let stone = app.world.resource::<vs_game::world::Blocks>().stone;
    {
        let mut vw = app.world.resource_mut::<vs_voxel::VoxelWorld>();
        for z in -3..=3 {
            for y in ground - 1..ground + 10 {
                vw.set(vs_core::glam::IVec3::new(16, y, z), stone);
            }
            for x in 13..=15 {
                for y in ground..ground + 13 {
                    vw.set(vs_core::glam::IVec3::new(x, y, z), vs_voxel::BlockId::AIR);
                }
            }
        }
    }
    run(&mut app, 0.2);
    let top = IVec2::new(16, 0);
    let wall_top = app.world.resource::<vs_game::navigation::Navigation>().surface_at(top).unwrap().y;
    assert_eq!(wall_top, ground + 10);
    let worker = |app: &mut App| app.world.query_filtered::<&vs_core::NetId, bevy_ecs::query::With<vs_game::workers::Worker>>().iter(&app.world).copied().min().unwrap();
    let w = worker(&mut app);
    let feet_of = |app: &mut App, id: vs_core::NetId| {
        let mut q = app.world.query::<(&vs_core::NetId, &vs_physics::CharacterBody)>();
        q.iter(&app.world).find(|(n, _)| **n == id).map(|(_, b)| b.position).unwrap()
    };
    // No way up yet.
    send(&mut app, PlayerCommand::MoveUnits { units: vec![w], to: top });
    run(&mut app, 15.0);
    assert!(feet_of(&mut app, w).y < wall_top as f32 - 1.0, "can't get onto the wall without a ladder");
    // The ladder: a click on the wall's face, halfway up (it reaches down to the ground and up
    // to the top from there).
    let (vw, reg) = (app.world.resource::<vs_voxel::VoxelWorld>(), app.world.resource::<vs_voxel::BlockRegistry>());
    let at = vs_core::glam::IVec3::new(15, ground + 5, 0);
    assert_eq!(vs_game::navigation::ladders::plan(vw, reg, at, IVec2::X).map(|c| c.len()), Ok(10), "ground to top");
    send(&mut app, PlayerCommand::BuildLadder { at, toward: IVec2::X });
    let rungs = |app: &App| app.world.resource::<vs_game::navigation::ladders::Ladders>().0.len();
    for _ in 0..150 {
        run(&mut app, 1.0);
        if rungs(&app) == 10 {
            break;
        }
    }
    assert_eq!(rungs(&app), 10, "all ten rungs built");
    // Up it, onto the wall.
    send(&mut app, PlayerCommand::MoveUnits { units: vec![w], to: top });
    run(&mut app, 20.0);
    let f = feet_of(&mut app, w);
    assert!((f.y - wall_top as f32).abs() < 0.6 && f.x.floor() as i32 == 16, "on the wall top: {f}");
    // Stone carried up the ladder: a block on the wall top, three along.
    let block = vs_core::glam::IVec3::new(16, wall_top, 3);
    send(&mut app, PlayerCommand::BuildWall { from: IVec2::new(16, 3), to: IVec2::new(16, 3), height: 1, material: vs_game::materials::Material::StoneWall });
    let built = |app: &App| app.world.resource::<vs_voxel::VoxelWorld>().get(block) != vs_voxel::BlockId::AIR;
    for _ in 0..120 {
        run(&mut app, 1.0);
        if built(&app) {
            break;
        }
    }
    assert!(built(&app), "stone carried up and built on the wall top");
    // And down again.
    send(&mut app, PlayerCommand::MoveUnits { units: vec![w], to: IVec2::new(13, 0) });
    run(&mut app, 20.0);
    let f = feet_of(&mut app, w);
    assert!((f.y - ground as f32).abs() < 0.6, "back down: {f}");
}

/// A tall ladder far from storage: the builder takes a load of wood, and when it runs low the
/// others bring it more (up the ladder to it) rather than it walking back for every rung.
#[test]
fn workers_bring_a_far_builder_its_goods() {
    use vs_core::glam::IVec3;
    let mut app = rich_app(vs_game::keep::LOGISTICS_LEVEL, false);
    let nav = app.world.resource::<vs_game::navigation::Navigation>();
    // A tower 14 high, 45 blocks out (on level ground cleared round it).
    let (tx, tz) = (45, 0);
    let ground = nav.surface_at(IVec2::new(tx - 1, tz)).unwrap().y;
    let stone = app.world.resource::<vs_game::world::Blocks>().stone;
    {
        let mut vw = app.world.resource_mut::<vs_voxel::VoxelWorld>();
        for z in tz - 4..=tz + 4 {
            for x in tx - 6..=tx + 1 {
                for y in ground - 3..ground {
                    vw.set(IVec3::new(x, y, z), stone);
                }
                for y in ground..ground + 20 {
                    vw.set(IVec3::new(x, y, z), if x == tx && (z - tz).abs() <= 1 && y < ground + 14 { stone } else { vs_voxel::BlockId::AIR });
                }
            }
        }
    }
    run(&mut app, 0.5);
    send(&mut app, PlayerCommand::BuildLadder { at: IVec3::new(tx - 1, ground + 3, tz), toward: IVec2::X });
    let rungs = |app: &App| app.world.resource::<vs_game::navigation::ladders::Ladders>().0.len();
    let (mut brought, mut taken) = (false, false);
    for _ in 0..240 {
        run(&mut app, 1.0);
        for (_, j) in p0::<vs_game::workers::Jobs>(&app.world).board.iter() {
            if matches!(j.data, vs_game::workers::WorkJob::Bring(..)) {
                brought = true;
                taken |= j.claimed_by.is_some();
            }
        }
        if rungs(&app) == 14 {
            break;
        }
    }
    assert_eq!(rungs(&app), 14, "all fourteen rungs");
    assert!(brought && taken, "goods were brought to the builder (asked {brought}, taken {taken})");
}

/// A farm's order cancelled partway (or before it's begun): the blueprint goes, and its spot
/// takes another building.
#[test]
fn a_cancelled_farm_frees_its_spot() {
    let mut app = rich_app(vs_game::keep::LOGISTICS_LEVEL, false);
    let keep = p0::<vs_game::keep::Keep>(&app.world).base;
    let spots: Vec<IVec2> = (10..40).map(|d| IVec2::new(keep.x + d, keep.z + 6)).collect();
    let farm = place_somewhere(&mut app, BuildingKind::Farm, spots).expect("a farm");
    let at = buildings(&mut app, BuildingKind::Farm).into_iter().find(|(n, _)| *n == farm).unwrap().1.origin;
    run(&mut app, 6.0);
    let order = p0::<vs_game::orders::Orders>(&app.world).list.iter().find(|o| o.label.contains("Farm") || o.label.contains("materials")).map(|o| o.id);
    send(&mut app, PlayerCommand::CancelOrder { order: order.expect("the farm's order") });
    run(&mut app, 2.0);
    assert!(buildings(&mut app, BuildingKind::Farm).is_empty(), "the blueprint is gone");
    // What was built of it is cleared away.
    run(&mut app, 60.0);
    let column = IVec2::new(at.x + 1, at.z + 1);
    if let Err(why) = vs_game::world_edits::with_planner(&mut app.world, vs_game::players::PlayerId(0), |p| vs_game::buildings::plan(BuildingKind::Farm, column, p, &[]).map(|_| ())) {
        panic!("can't place it again: {why}");
    }
    let again = place_somewhere(&mut app, BuildingKind::Farm, [column]);
    assert!(again.is_some(), "and another goes in its place");
}

/// Deconstruct over buildings: a blueprint is cancelled; the keep in the area is left alone.
/// And nothing is built close round a keep.
#[test]
fn deconstruct_cancels_blueprints_and_leaves_the_keep_and_its_surroundings_stay_clear() {
    use vs_game::commands::DesignationKind;
    let mut app = rich_app(vs_game::keep::LOGISTICS_LEVEL, false);
    let keep = p0::<vs_game::keep::Keep>(&app.world).clone();
    let c = IVec2::new(keep.base.x, keep.base.z);
    // Too close: 2 blocks out from the keep's wall.
    assert!(place_somewhere(&mut app, BuildingKind::House, [c + IVec2::new(keep.half + 3, 0)]).is_none(), "not within 4 blocks of the keep");
    let spots: Vec<IVec2> = (8..30).map(|d| c + IVec2::new(d, 0)).collect();
    let house = place_somewhere(&mut app, BuildingKind::House, spots).expect("a house further out");
    let at = buildings(&mut app, BuildingKind::House).into_iter().find(|(n, _)| *n == house).unwrap().1.origin;
    send(&mut app, PlayerCommand::Designate { kind: DesignationKind::Deconstruct, min: c - IVec2::splat(keep.half + 1), max: IVec2::new(at.x + 5, at.z + 5) });
    run(&mut app, 2.0);
    assert!(buildings(&mut app, BuildingKind::House).is_empty(), "the blueprint is cancelled");
    let jobs = p0::<vs_game::workers::Jobs>(&app.world);
    let in_keep = jobs.board.iter().filter(|(_, j)| matches!(j.data, vs_game::workers::WorkJob::Dig(p) if keep.distance_xz(p.as_vec3() + Vec3::splat(0.5)) < 0.5)).count();
    assert_eq!(in_keep, 0, "nothing of the keep gets taken down");
}
