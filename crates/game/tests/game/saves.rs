//! Save-game compatibility: every file in `tests/saves/` (one per released format, plus the
//! pre-semver legacy format) must keep loading in every later build.

use crate::support::*;
use vs_core::{App, NetId};
use vs_core::glam::IVec2;
use vs_game::commands::{CommandQueue, PlayerCommand};
use vs_game::maps::{EnemySettings, GameConfig};
use vs_game::save::{self, Version};

fn fixtures() -> Vec<(String, String)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/saves");
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(e.path()).unwrap()))
        .collect();
    out.sort();
    out
}

#[test]
fn every_released_save_format_still_loads_and_plays() {
    let files = fixtures();
    assert!(files.iter().any(|(n, _)| n == "legacy-v1.json"));
    assert!(files.iter().any(|(n, _)| n == "0.1.0.json"));
    assert!(files.iter().any(|(n, _)| n == "0.2.0.json"));
    assert!(files.iter().any(|(n, _)| n == "0.3.0.json"));
    assert!(files.iter().any(|(n, _)| n == "0.4.0.json"));
    assert!(files.iter().any(|(n, _)| n == "0.5.0.json"));
    for (name, json) in files {
        let parsed = save::parse(&json).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(parsed.version, save::VERSION, "{name}: upgraded to the current version");
        let mut app = save::load(&parsed).unwrap_or_else(|e| panic!("{name}: {e}"));
        run(&mut app, 2.0);
        let again = save::to_json(&mut app.world);
        assert!(save::load_json(&again).is_ok(), "{name}: re-saves cleanly");
    }
}

#[test]
fn legacy_saves_keep_their_old_enemies() {
    let json = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/saves/legacy-v1.json")).unwrap();
    let app = save::load_json(&json).unwrap();
    assert_eq!(app.world.resource::<GameConfig>().enemies, EnemySettings::LEGACY);
}

#[test]
fn newer_formats_are_refused_but_patch_releases_load() {
    let json = save::to_json(&mut vs_game::build_app().world);
    let cur = Version::current();
    let with = |v: String| json.replacen(&format!("\"version\":\"{}\"", save::VERSION), &format!("\"version\":\"{v}\""), 1);
    let newer_minor = with(format!("{}.{}.0", cur.major, cur.minor + 1));
    let err = save::load_json(&newer_minor).err().expect("newer minor refused");
    assert!(err.contains("newer version"), "{err}");
    assert!(save::load_json(&with(format!("{}.{}.{}", cur.major + 1, 0, 0))).is_err());
    assert!(save::load_json(&with(format!("{}.{}.{}", cur.major, cur.minor, cur.patch + 9))).is_ok(), "patch releases share a format");
    assert!(save::load_json(&with("banana".into())).is_err());
}

#[test]
fn versions_parse_as_semver() {
    let v = |s| Version::parse(s);
    assert_eq!(v("0.1.0"), Some(Version { major: 0, minor: 1, patch: 0 }));
    assert_eq!(v("1.2.3-dev"), Some(Version { major: 1, minor: 2, patch: 3 }));
    assert!(v("1.2").is_none() && v("1.2.3.4").is_none() && v("a.b.c").is_none());
    assert!(v("0.1.9") < v("0.2.0") && v("0.10.0") > v("0.9.0"));
    let (a, b, c) = save::MIGRATIONS.last().unwrap().0;
    assert!(Version { major: a, minor: b, patch: c } <= Version::current(), "no migration beyond this build");
}

#[test]
fn enemy_settings_shape_the_waves() {
    let enemies = EnemySettings { first_wave: 3, health: 11.0, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    field_ready(&mut app);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    run(&mut app, 3.0);
    let mut q = app.world.query_filtered::<&vs_combat::Health, bevy_ecs::query::With<vs_game::enemy::Enemy>>();
    let hp: Vec<f32> = q.iter(&app.world).map(|h| h.max).collect();
    assert_eq!(hp, vec![11.0; 3]);
    assert_eq!(enemies.wave_size(3), 3 + 2 * enemies.per_wave);
    // Saved with the game.
    let back = save::load_json(&save::to_json(&mut app.world)).unwrap();
    assert_eq!(back.world.resource::<GameConfig>().enemies, enemies);
}

#[test]
fn the_keeps_muster_point_is_saved_with_the_game() {
    let mut app = vs_game::build_app();
    run(&mut app, 0.5);
    let k = p0::<vs_game::keep::Keep>(&app.world).base;
    let at = IVec2::new(k.x - 9, k.z + 9);
    send(&mut app, PlayerCommand::SetMuster { at: Some(at) });
    run(&mut app, 0.1);
    assert_eq!(p0::<vs_game::keep::Keep>(&app.world).muster, Some(at));
    let back = save::load_json(&save::to_json(&mut app.world)).unwrap();
    assert_eq!(p0::<vs_game::keep::Keep>(&back.world).muster, Some(at), "the muster point came back");
}

/// Run with `cargo tg -- --ignored saves::write_fixture` after a format change (minor bump)
/// to add the new version's fixture. Commit it; never regenerate an existing one.
#[test]
#[ignore]
fn write_fixture_for_this_version() {
    let path = format!("{}/tests/saves/{}.json", env!("CARGO_MANIFEST_DIR"), save::VERSION);
    assert!(!std::path::Path::new(&path).exists(), "{path} exists; fixtures are never regenerated");
    // (Played by rules other than the standard ones, with kinds of their own and a unit of one,
    // so later builds must keep reading them.)
    let mut rules = vs_game::rules::Rules::preset("wilds").expect("a preset");
    // (Houses of another size, and one placed.)
    rules.structures.iter_mut().find(|s| s.id == "house").expect("houses are resizable").footprint = Some([5, 5]);
    // (And a structure kind of the rules' own, one of which is placed.)
    let longhouse = vs_game::rules::Rules::preset("outposts").expect("a preset").structures.into_iter().find(|s| s.id == "longhouse").expect("outposts has longhouses");
    rules.structures.push(longhouse);
    let mut app = vs_game::build_app_with(&vs_game::maps::GameConfig { rules, ..Default::default() });
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 80);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::IRON, 4);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::Train { kind: "spearman".into(), at: None });
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::WOOD, 40);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::PlaceBuilding { kind: vs_game::buildings::BuildingKind::House, column: IVec2::new(0, 13) });
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::WOOD, 40);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 10);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::PlaceStructure { id: "longhouse".into(), column: IVec2::new(0, -13) });
    run(&mut app, 0.5);
    let ground = app.world.resource::<vs_game::navigation::Navigation>().surface_at(IVec2::new(9, 0)).unwrap().y;
    {
        let mut q = app.world.resource_mut::<CommandQueue>();
        q.push(PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(10, 0), floor: ground - 2, steps: true });
        q.push(PlayerCommand::BuildWall { from: IVec2::new(-8, -4), to: IVec2::new(-8, 4), height: 3, material: vs_game::materials::Material::StoneWall });
        q.push(PlayerCommand::CallWave);
    }
    run(&mut app, 40.0);
    std::fs::write(&path, save::to_json(&mut app.world)).unwrap();
}

#[test]
fn enemies_smash_turrets_in_their_way() {
    use vs_game::buildings::{Building, BuildingKind};
    use vs_game::turrets::TurretKind;
    // Unkillable enemies, so the turret can't win.
    let enemies = EnemySettings { health: 500.0, first_wave: 12, ..Default::default() };
    let mut app = vs_game::build_app_with(&GameConfig { enemies, ..Default::default() });
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 50);
    run(&mut app, 0.5);
    for column in [IVec2::new(7, 0), IVec2::new(-7, 0), IVec2::new(0, 7), IVec2::new(0, -7), IVec2::new(7, 7), IVec2::new(-7, -7)] {
        app.world.resource_mut::<CommandQueue>().push(PlayerCommand::PlaceBuilding { kind: BuildingKind::Turret(TurretKind::Bolt), column });
        run(&mut app, 0.2);
        let mut q = app.world.query::<&Building>();
        if q.iter(&app.world).count() > 0 {
            break;
        }
    }
    run(&mut app, 30.0);
    let turrets = |app: &mut App| {
        let mut q = app.world.query::<&vs_game::turrets::TurretMount>();
        q.iter(&app.world).count()
    };
    let mut q = app.world.query::<&Building>();
    assert!(q.iter(&app.world).any(|b| b.complete), "turret built");
    assert_eq!(turrets(&mut app), 1);
    app.world.resource_mut::<CommandQueue>().push(PlayerCommand::CallWave);
    // Enemies walk in from the map corners first (~500 blocks).
    run(&mut app, 320.0);
    assert_eq!(turrets(&mut app), 0, "enemies broke the turret's pillar");
}

#[test]
fn saves_from_before_0_2_keep_their_small_world() {
    use vs_game::maps::WorldSettings;
    for name in ["legacy-v1.json", "0.1.0.json"] {
        let json = std::fs::read_to_string(format!("{}/tests/saves/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let app = save::load_json(&json).unwrap();
        assert_eq!(app.world.resource::<GameConfig>().world, WorldSettings::LEGACY, "{name}");
        assert_eq!(app.world.resource::<vs_game::world::WorldBounds>().half_chunks, 4, "{name}");
        let keep = p0::<vs_game::keep::Keep>(&app.world);
        assert_eq!((keep.half, keep.level), (1, vs_game::keep::ELECTRICITY_LEVEL), "{name}: small keep, electricity kept");
    }
}

#[test]
fn commands_and_configs_survive_the_wire() {
    use vs_game::commands::DesignationKind;
    use vs_game::maps::ConfigWire;
    let cmds = vec![
        PlayerCommand::MoveUnits { units: vec![NetId(2), NetId(3)], to: IVec2::new(-4, 7) },
        PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-1, -2), max: IVec2::new(3, 4) },
        PlayerCommand::PlaceBuilding { kind: vs_game::buildings::BuildingKind::Turret(vs_game::turrets::TurretKind::Sniper), column: IVec2::new(5, 5) },
        PlayerCommand::UpgradeKeep,
    ];
    let json = serde_json::to_string(&cmds).unwrap();
    assert_eq!(serde_json::from_str::<Vec<PlayerCommand>>(&json).unwrap(), cmds);
    for p in vs_game::maps::presets() {
        let config = GameConfig { map: p.map, ..Default::default() };
        let wire: ConfigWire = (&config).into();
        let back: ConfigWire = serde_json::from_str(&serde_json::to_string(&wire).unwrap()).unwrap();
        assert_eq!(back, wire);
        let rebuilt: ConfigWire = (&back.to_config().unwrap()).into();
        assert_eq!(rebuilt, wire, "{}", p.name);
    }
}

/// Saves store block ids: every released block keeps its id. New blocks go after these.
#[test]
fn released_block_ids_never_move() {
    let app = vs_game::build_app();
    let reg = app.world.resource::<vs_voxel::BlockRegistry>();
    let mut released = vec!["air", "grass", "dirt", "stone", "sand", "iron ore", "gold ore", "log", "stone wall", "keep", "turret base", "planks", "beam", "crop bed", "door", "water", "leaves", "copper"];
    released.extend(["flowing water"; 7]);
    released.extend(["gravel", "clay", "snow", "slate", "granite", "mossy stone", "sandstone", "stone bricks", "cobblestone", "stone tiles", "dark bricks", "sandstone bricks", "mossy bricks", "dark planks", "birch planks", "log wall", "roof tiles", "pallet", "lamp"]);
    // 0.6.0
    released.extend(["red rock", "ochre rock"]);
    for (i, name) in released.iter().enumerate() {
        assert_eq!(reg.get(vs_voxel::BlockId(i as u16)).name, *name, "block id {i}");
    }
}
