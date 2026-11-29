//! Old save games regenerate their world from settings, so older terrain generations must never
//! change. These fingerprints (a hash of every block) were recorded with the build that
//! introduced each generation; if one changes, existing saves would break.

/// Hash of every generated block.
fn fingerprint(cfg: &vs_game::maps::GameConfig) -> u64 {
    let mut app = vs_core::App::new(30.0);
    app.world.insert_resource(cfg.clone());
    app.add_plugin(vs_game::world::WorldPlugin::for_config(cfg));
    let world = app.world.resource::<vs_voxel::VoxelWorld>();
    let mut cps: Vec<_> = world.chunk_positions().collect();
    cps.sort_by_key(|c| (c.x, c.y, c.z));
    let mut h: u64 = 0xcbf29ce484222325;
    let mut idx = vec![0u16; 32 * 32 * 32];
    for cp in cps {
        let c = world.chunk(cp).unwrap();
        c.decode_indices(&mut idx);
        let pal = c.palette();
        for &i in &idx {
            h ^= pal[i as usize].0 as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}
#[test]
fn old_world_generations_never_change() {
    use vs_game::maps::{GameConfig, WorldSettings};
    assert_eq!(fingerprint(&GameConfig { world: WorldSettings::LEGACY, ..Default::default() }), 0x75df05caf215059f, "worlds from before 0.2.0");
    // 0.4.0's defaults, as a 0.4.0 save migrates to.
    let v040 = WorldSettings { half_chunks: 8, river_x: 58.0, river_amplitude: 26.0, river_wavelength: 320.0, terrain_features: 1, extra_rivers: 0, ..Default::default() };
    assert_eq!(fingerprint(&GameConfig { world: v040, ..Default::default() }), 0x0b4232715715b1e6, "0.4.0 worlds");
    // 0.4.0 Highlands (saves keep their painted map; rebuilt here as 0.4.0 drew it).
    use vs_voxel::biomes::Biome;
    let mut m = vs_game::maps::blank_map();
    let ring = |m: &mut vs_voxel::biomes::BiomeMap, inner: f32, outer: f32, b: Biome| {
        for z in 0..64 {
            for x in 0..64 {
                let (dx, dz) = (x as f32 + 0.5 - 32.0, z as f32 + 0.5 - 32.0);
                let d = (dx * dx + dz * dz).sqrt();
                if d >= inner && d < outer {
                    m.set(x, z, b);
                }
            }
        }
    };
    ring(&mut m, 13.0, 21.0, Biome::Hills);
    ring(&mut m, 21.0, 99.0, Biome::Mountains);
    for (x, z) in [(20, 44), (44, 22), (24, 18)] {
        m.paint(x, z, 3, Biome::Forest);
    }
    m.paint(42, 42, 2, Biome::Water);
    assert_eq!(fingerprint(&GameConfig { map: vs_game::maps::MapChoice::Painted(m), world: v040, ..Default::default() }), 0x918d43d865353f96, "0.4.0 painted worlds");
}

#[test]
fn generation_2_worlds_never_change() {
    use vs_game::maps::{GameConfig, WorldSettings};
    let world = WorldSettings { terrain_features: 2, ..Default::default() };
    assert_eq!(fingerprint(&GameConfig { world, ..Default::default() }), 0x955b2262879ae601, "terrain generation 2 (0.5.0 overhangs) changed: existing saves would break");
}

#[test]
fn generation_3_worlds_never_change() {
    use vs_game::maps::{GameConfig, WorldSettings};
    let world = WorldSettings { terrain_features: 3, ..Default::default() };
    assert_eq!(fingerprint(&GameConfig { world, ..Default::default() }), 0x9ee6ee58c52198e6, "terrain generation 3 (varied ground) changed: existing saves would break");
}

#[test]
fn current_world_generation_is_pinned() {
    use vs_game::maps::GameConfig;
    assert_eq!(GameConfig::default().world.terrain_features, 4);
    let fp = fingerprint(&GameConfig::default());
    assert_eq!(fp, CURRENT, "terrain generation 4 changed: once released, existing saves would break (fingerprint {fp:#x})");
}

/// Recorded for generation 4 (mesas, arches, lakes). Never change it once released.
const CURRENT: u64 = 0x93a69b5da77e8ae2;

#[test]
fn generation_4_has_mesas_caprock_overhangs_arches_and_lakes() {
    use vs_game::maps::GameConfig;
    let t = vs_game::world::WorldPlugin::for_config(&GameConfig::default()).terrain;
    let (mut ledge, mut arch, mut lake, mut mesa) = (0, 0, 0, 0);
    for z in (-384..384).step_by(2) {
        for x in (-384..384).step_by(2) {
            let c = t.column(x, z);
            if let Some((lo, _)) = c.band {
                if c.capped {
                    // Caprock hangs well clear of the ground below it.
                    assert!(lo > c.height + 2, "air under the caprock at ({x}, {z})");
                    ledge += 1;
                } else {
                    arch += 1;
                }
            }
            if c.river && c.river_distance == 0.0 { lake += 1 }
            if c.strata { mesa += 1 }
        }
    }
    let arches = t.arch_cache.as_ref().unwrap().values().flatten().count();
    assert!(mesa > 5_000 && ledge > 500 && arch > 100 && arches >= 8 && lake > 5_000, "mesa {mesa}, caprock {ledge}, arch columns {arch} ({arches} arches), lake {lake}");
}
