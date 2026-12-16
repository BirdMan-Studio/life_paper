use super::structure::BiomeRules;
use super::{
    GroundGenerationConfig, MapPosition, TerrainArea, World, WorldGenerationError,
    WorldGeneratorEditor,
};
use super::{NoiseChannelConfig, NoiseShape};
use crate::domain::terrain::TerrainRegistry;

pub const BASIC_WORLD_SIZE_PX: u32 = 10_000;
pub const BASIC_WORLD_WATER_RADIUS_PX: u32 = 100;
pub const BASIC_WORLD_WALL_THICKNESS_PX: u32 = 1;
const LEGACY_HEIGHT_BIAS: i16 = -5;

fn temperature_channel() -> NoiseChannelConfig {
    NoiseChannelConfig {
        scale_x_px: 16000,
        scale_y_px: 16000,
        variation_percent: 40,
        ..Default::default()
    }
}

fn tuned_noise_channels() -> [NoiseChannelConfig; 4] {
    // Settings from the terrain-101 preview; the seed stays a separate world setting.
    let height = NoiseChannelConfig {
        scale_x_px: 8000,
        scale_y_px: 8000,
        variation_percent: 105,
        bias_percent: 14,
        shape: NoiseShape::Smooth,
        frequency_multiplier: 2.0,
        amplitude_multiplier: 0.2,
        octaves: 7,
    };
    let moisture = NoiseChannelConfig {
        scale_x_px: 8500,
        scale_y_px: 8500,
        variation_percent: 160,
        bias_percent: 18,
        shape: NoiseShape::Slope,
        frequency_multiplier: 4.0,
        amplitude_multiplier: 0.2,
        octaves: 2,
    };
    [height, moisture.clone(), moisture, temperature_channel()]
}

// Retain the old preset fingerprint when identifying bounded legacy normal worlds.
fn previous_noise_channels(share_moisture: bool, legacy_elevation: bool) -> [NoiseChannelConfig; 4] {
    let moisture = NoiseChannelConfig {
        scale_x_px: 24000,
        scale_y_px: 24000,
        bias_percent: 11,
        ..Default::default()
    };
    let nutrients = if share_moisture {
        NoiseChannelConfig { bias_percent: 8, ..moisture.clone() }
    } else {
        NoiseChannelConfig {
            scale_x_px: 4000,
            scale_y_px: 4000,
            variation_percent: 80,
            ..Default::default()
        }
    };
    [
        NoiseChannelConfig {
            scale_x_px: 4750,
            scale_y_px: 10750,
            variation_percent: 90,
            bias_percent: if legacy_elevation { LEGACY_HEIGHT_BIAS } else { 5 },
            shape: NoiseShape::Valleys,
            ..Default::default()
        },
        moisture,
        nutrients,
        temperature_channel(),
    ]
}

/// 创建基础世界：按高度和湿度分类，保留基础地图的水域与边框。
pub fn generate_basic_world(terrains: &TerrainRegistry) -> Result<World, WorldGenerationError> {
    generate_world(terrains, 0x4c_494645_50415045, None)
}

/// None preserves the base map overlays. Some(true) flattens the base with an
/// overlay; Some(false) leaves only the seeded terrain.
pub(super) fn generate_world(
    terrains: &TerrainRegistry,
    seed: u64,
    flat: Option<bool>,
) -> Result<World, WorldGenerationError> {
    let origin = MapPosition { x: 0, y: 0 };
    let center = MapPosition {
        x: (BASIC_WORLD_SIZE_PX / 2) as i32,
        y: (BASIC_WORLD_SIZE_PX / 2) as i32,
    };
    let mut editor = WorldGeneratorEditor::new(terrains, "wasteland")?;

    if flat == Some(true) {
        editor.fill_rectangle(
            origin,
            BASIC_WORLD_SIZE_PX,
            BASIC_WORLD_SIZE_PX,
            "grassland",
        )?;
    }
    if flat != Some(false) {
        editor
            .fill_circle(center, BASIC_WORLD_WATER_RADIUS_PX, "shallow_water")?
            .frame_rectangle(
                origin,
                BASIC_WORLD_SIZE_PX,
                BASIC_WORLD_SIZE_PX,
                BASIC_WORLD_WALL_THICKNESS_PX,
                "wall",
            )?;
    }

    let ground = GroundGenerationConfig {
        seed,
        noise_scale_px: 8000,
        variation_percent: 100,
        biome_rules: Some(BiomeRules::HeightMoistureWaterBandsV4),
        nutrients_share_moisture_noise: true,
        channels: Some(tuned_noise_channels()),
        area: (flat != Some(false)).then_some(TerrainArea::Rectangle {
            origin,
            size_x_px: BASIC_WORLD_SIZE_PX,
            size_y_px: BASIC_WORLD_SIZE_PX,
        }),
        ..GroundGenerationConfig::default()
    };
    Ok(editor.build().with_ground(ground))
}

/// Upgrade only the bounded, overlay-free worlds made by the old normal preset.
pub(super) fn upgrade_normal_world(world: World, terrains: &TerrainRegistry) -> World {
    let Some(ground) = world.ground_config() else {
        return world;
    };
    if !world.terrain_layers().is_empty()
        || world.default_terrain().as_str() != "wasteland"
        || ground.area
            != Some(TerrainArea::Rectangle {
                origin: MapPosition::default(),
                size_x_px: BASIC_WORLD_SIZE_PX,
                size_y_px: BASIC_WORLD_SIZE_PX,
            })
    {
        return world;
    }
    let mut unbounded = ground.clone();
    unbounded.area = None;
    if generate_world(terrains, ground.seed, Some(false))
        .ok()
        .and_then(|preset| preset.ground_config().cloned())
        .is_some_and(|mut expected| {
            if expected == unbounded {
                return true;
            }
            let legacy_elevation = unbounded.biome_rules.is_none();
            expected.biome_rules = unbounded.biome_rules;
            expected.elevation_biomes = legacy_elevation;
            expected.nutrients_share_moisture_noise = unbounded.nutrients_share_moisture_noise;
            expected.channels = Some(previous_noise_channels(
                unbounded.nutrients_share_moisture_noise,
                legacy_elevation,
            ));
            expected == unbounded
        })
    {
        world.with_ground(unbounded)
    } else {
        world
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_worlds_keep_seed_and_apply_only_requested_overlays() {
        let terrains = crate::domain::create_default_terrain_registry().unwrap();
        let flat = generate_world(&terrains, 42, Some(true)).unwrap();
        let normal = generate_world(&terrains, 42, Some(false)).unwrap();
        assert_eq!(flat.ground_config().unwrap().seed, 42);
        assert_eq!(normal.ground_config().unwrap().seed, 42);
        assert_eq!(
            flat.terrain_at(MapPosition { x: 100, y: 100 }).as_str(),
            "grassland"
        );
        assert_eq!(
            flat.terrain_at(MapPosition { x: 5000, y: 5000 }).as_str(),
            "shallow_water"
        );
        assert!(normal.terrain_layers().is_empty());
        assert!(normal.ground_config().unwrap().area.is_none());
        for position in [
            MapPosition {
                x: -100_000,
                y: -20_000,
            },
            MapPosition {
                x: 100_000,
                y: 500_000,
            },
        ] {
            assert_ne!(normal.terrain_at(position).as_str(), "wasteland");
        }
        let mut bounded_config = normal.ground_config().unwrap().clone();
        bounded_config.area = flat.ground_config().unwrap().area.clone();
        let upgraded = upgrade_normal_world(normal.clone().with_ground(bounded_config), &terrains);
        assert_eq!(upgraded, normal);

        let mut old = normal.ground_config().unwrap().clone();
        old.biome_rules = None;
        old.elevation_biomes = true;
        old.nutrients_share_moisture_noise = false;
        old.channels = Some(previous_noise_channels(false, true));
        let old_normal = normal.with_ground(old.clone());
        old.area = flat.ground_config().unwrap().area.clone();
        let upgraded = upgrade_normal_world(old_normal.clone().with_ground(old), &terrains);
        assert_eq!(upgraded, old_normal, "only remove the old bound, not its classification");
    }
    use crate::domain::create_default_terrain_registry;

    #[test]
    fn generates_compact_basic_world_with_expected_terrain() {
        let terrains = create_default_terrain_registry().unwrap();
        let world = generate_basic_world(&terrains).unwrap();

        assert_eq!(world.terrain_layers().len(), 2);
        assert_eq!(
            world.terrain_at(MapPosition { x: -1, y: 5 }).as_str(),
            "wasteland"
        );
        assert_eq!(
            world.terrain_at(MapPosition { x: 0, y: 5 }).as_str(),
            "wall"
        );
        let position = MapPosition { x: 1, y: 1 };
        assert_eq!(
            world.terrain_at(position),
            world
                .ground_config()
                .unwrap()
                .classify(world.ground_properties(position))
        );
        assert_eq!(
            world
                .terrain_at(MapPosition { x: 5_000, y: 5_000 })
                .as_str(),
            "shallow_water"
        );
        let bank = MapPosition { x: 5_101, y: 5_000 };
        assert_eq!(
            world.terrain_at(bank),
            world
                .ground_config()
                .unwrap()
                .classify(world.ground_properties(bank))
        );
        assert_eq!(
            world
                .terrain_at(MapPosition { x: 9_999, y: 9_999 })
                .as_str(),
            "wall"
        );

        let first = world.ground_properties(MapPosition { x: 123, y: 456 });
        assert_eq!(
            first,
            world.ground_properties(MapPosition { x: 123, y: 456 })
        );
        assert!(world.ground_config().is_some());
    }

    #[test]
    fn large_biomes_remain_visible_outside_the_water_layer() {
        let terrains = create_default_terrain_registry().unwrap();
        let world = generate_basic_world(&terrains).unwrap();
        let mut categories = std::collections::BTreeSet::new();
        let (mut sampled, mut grass, mut blocked) = (0, 0, 0);
        for y in (200..9_800).step_by(200) {
            for x in (200..9_800).step_by(200) {
                let position = MapPosition { x, y };
                if (x - 5_000_i32).pow(2) + (y - 5_000_i32).pow(2) <= 100 * 100 {
                    continue;
                }
                let expected = world
                    .ground_config()
                    .unwrap()
                    .classify(world.ground_properties(position));
                assert_eq!(world.terrain_at(position), expected);
                categories.insert(expected.as_str().to_owned());
                sampled += 1;
                grass += usize::from(expected.as_str() == "grassland");
                blocked += usize::from(terrains.get(expected.as_str()).unwrap().blocks_movement);
            }
        }
        assert!(
            categories.len() >= 3,
            "large biomes must retain terrain variation"
        );
        assert!(
            grass * 100 / sampled >= 40,
            "open worlds need ample grassland"
        );
        assert!(
            blocked * 100 < sampled * 10,
            "open worlds need few obstacles"
        );
    }

    #[test]
    fn ground_sampling_survives_save_and_load() {
        let terrains = create_default_terrain_registry().unwrap();
        let world = generate_basic_world(&terrains).unwrap();
        let save = serde_json::to_value(&world).unwrap();
        assert_eq!(
            save["ground"],
            serde_json::to_value(world.ground_config().unwrap()).unwrap()
        );
        let restored: World = serde_json::from_value(save).unwrap();

        let position = MapPosition { x: 2345, y: 6789 };
        assert_eq!(
            restored.ground_properties(position),
            world.ground_properties(position)
        );
        assert_eq!(restored.terrain_at(position), world.terrain_at(position));
    }

    #[test]
    fn noise_channels_are_independent_and_old_configs_keep_legacy_sampling() {
        let terrains = create_default_terrain_registry().unwrap();
        let world = generate_basic_world(&terrains).unwrap();
        let position = MapPosition { x: 2345, y: 6789 };
        let original = world.ground_properties(position);
        for index in 0..4 {
            let mut config = world.ground_config().unwrap().clone();
            let channel = &mut config.channels.as_mut().unwrap()[index];
            channel.variation_percent = 0;
            channel.bias_percent = 20;
            let changed = world
                .clone()
                .with_ground(config)
                .ground_properties(position);
            let before = [
                original.height,
                original.moisture,
                original.nutrients,
                original.temperature,
            ];
            let after = [
                changed.height,
                changed.moisture,
                changed.nutrients,
                changed.temperature,
            ];
            for other in 0..4 {
                assert_eq!(
                    after[other],
                    if other == index { 70 } else { before[other] }
                );
            }
        }
        let mut old = serde_json::to_value(world.ground_config().unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("channels");
        old.as_object_mut().unwrap().remove("elevation_biomes");
        old.as_object_mut().unwrap().remove("biome_rules");
        let restored: GroundGenerationConfig = serde_json::from_value(old).unwrap();
        assert!(restored.channels.is_none());
        assert!(!restored.elevation_biomes);
        assert!(restored.biome_rules.is_none());
    }

    #[test]
    fn nutrients_share_moisture_pattern_but_keep_their_own_bias() {
        let terrains = create_default_terrain_registry().unwrap();
        let world = generate_world(&terrains, 101, Some(false)).unwrap();
        let defaults = world.ground_config().unwrap();
        let mut identical = defaults.clone();
        let channels = identical.channels.as_mut().unwrap();
        channels[2] = channels[1].clone();
        let matched = world.clone().with_ground(identical.clone());
        let mut biased = identical.clone();
        biased.channels.as_mut().unwrap()[2].bias_percent -= 3;
        let biased = world.clone().with_ground(biased);

        let mut saved = serde_json::to_value(identical).unwrap();
        saved.as_object_mut().unwrap().remove("nutrients_share_moisture_noise");
        let legacy = world.clone().with_ground(serde_json::from_value(saved).unwrap());
        let mut legacy_differs = false;
        for (x, y) in [(0, 0), (5000, 5000), (-200, 1000), (12300, 3500)] {
            let pos = MapPosition { x, y };
            let same = matched.ground_properties(pos);
            assert_eq!(same.moisture, same.nutrients);
            let original = world.ground_properties(pos);
            assert_eq!(original, same);
            let smaller = biased.ground_properties(pos);
            assert_eq!(smaller.moisture, same.moisture);
            if (3..100).contains(&same.moisture) {
                assert_eq!(smaller.nutrients, same.moisture - 3);
            }
            let old = legacy.ground_properties(pos);
            assert_eq!(old.moisture, same.moisture);
            legacy_differs |= old.moisture != old.nutrients;
        }
        assert!(legacy_differs, "old saves still use the independent seed +3 pattern");
    }

    #[test]
    fn omitted_octave_parameters_keep_the_single_layer_noise() {
        let terrains = create_default_terrain_registry().unwrap();
        let world = generate_basic_world(&terrains).unwrap();
        let mut defaults = world.ground_config().unwrap().clone();
        for channel in defaults.channels.as_mut().unwrap() {
            channel.frequency_multiplier = 1.0;
            channel.amplitude_multiplier = 1.0;
            channel.octaves = 1;
        }
        let world = world.with_ground(defaults.clone());
        let mut old = serde_json::to_value(&defaults).unwrap();
        for channel in old["channels"].as_array_mut().unwrap() {
            let fields = channel.as_object_mut().unwrap();
            for key in ["frequency_multiplier", "amplitude_multiplier", "octaves"] {
                fields.remove(key);
            }
        }
        let restored: GroundGenerationConfig = serde_json::from_value(old).unwrap();
        assert_eq!(restored, defaults);
        let mut config = restored;
        let channel = &mut config.channels.as_mut().unwrap()[0];
        channel.frequency_multiplier = 2.25;
        channel.amplitude_multiplier = 0.6;
        let unchanged = world.clone().with_ground(config.clone());
        config.channels.as_mut().unwrap()[0].octaves = 3;
        let layered = world.clone().with_ground(config);
        let mut differs = false;
        for (x, y) in [(0, 0), (1650, 2347), (-753, 1021), (8499, 4334)] {
            let point = MapPosition { x, y };
            let original = world.ground_properties(point);
            assert_eq!(unchanged.ground_properties(point), original);
            let detailed = layered.ground_properties(point);
            differs |= detailed.height != original.height;
            assert_eq!(detailed.moisture, original.moisture);
        }
        assert!(differs, "multiple weighted frequencies should alter height");
    }

    #[test]
    fn slope_survives_crossing_the_perlin_clamp_boundary() {
        let terrains = create_default_terrain_registry().unwrap();
        let world = generate_world(&terrains, 101, Some(false)).unwrap();
        let mut config = world.ground_config().unwrap().clone();
        config.channels.as_mut().unwrap()[1] = NoiseChannelConfig {
            scale_x_px: 8500,
            scale_y_px: 8500,
            variation_percent: 160,
            bias_percent: 18,
            shape: NoiseShape::Slope,
            frequency_multiplier: 4.0,
            amplitude_multiplier: 0.2,
            octaves: 2,
        };
        let world = world.with_ground(config);
        let humidity = |y| world.ground_properties(MapPosition { x: 9012, y }).moisture;
        // With clamped noise these adjacent overview samples were 79 and 68.
        assert_eq!([humidity(8212), humidity(8237)], [88, 85]);
    }

    #[test]
    fn height_moisture_thresholds_and_matter_baseline() {
        use super::super::GroundProperties;
        let terrains = create_default_terrain_registry().unwrap();
        let world = generate_world(&terrains, 42, Some(false)).unwrap();
        let config = world.ground_config().unwrap();
        assert_eq!(config.biome_rules, Some(BiomeRules::HeightMoistureWaterBandsV4));
        for (height, moisture, expected) in [
            (0, 60, "valley"),
            (30, 60, "valley"),
            (30, 61, "swamp"),
            (30, 70, "swamp"),
            (30, 71, "swamp"),
            (30, 80, "swamp"),
            (30, 81, "pond"),
            (30, 94, "pond"),
            (30, 95, "pond"),
            (30, 98, "pond"),
            (30, 99, "pond"),
            (30, 100, "pond"),
            (31, 60, "grassland"),
            (31, 61, "wetland"),
            (31, 80, "wetland"),
            (31, 81, "pond"),
            (95, 94, "pond"),
            (95, 95, "pond"),
            (95, 98, "pond"),
            (95, 99, "pond"),
            (95, 100, "pond"),
            (95, 60, "grassland"),
            (96, 0, "wall"),
            (96, 81, "wall"),
            (96, 98, "wall"),
            (99, 100, "wall"),
            (100, 100, "wall"),
        ] {
            let properties = GroundProperties {
                height,
                moisture,
                nutrients: 80,
                temperature: 100,
            };
            assert_eq!(config.classify(properties).as_str(), expected);
            let mut fixed = config.clone();
            for (channel, value) in fixed
                .channels
                .as_mut()
                .unwrap()
                .iter_mut()
                .zip([height, moisture, 80, 100])
            {
                channel.variation_percent = 0;
                channel.bias_percent = i16::from(value) - 50;
            }
            let tile_world = world.clone().with_ground(fixed);
            let point = MapPosition { x: -120, y: 460 };
            assert_eq!(tile_world.terrain_at(point).as_str(), expected);
            let amount: f64 = tile_world.matter.at(&tile_world, point).values().sum();
            assert_eq!(amount, if expected == "grassland" { 1.0 } else { 0.0 });
        }
    }

    #[test]
    fn previous_height_moisture_save_keeps_its_old_classification() {
        use super::super::GroundProperties;
        let config = GroundGenerationConfig {
            biome_rules: Some(BiomeRules::HeightMoisture),
            ..Default::default()
        };
        let restored: GroundGenerationConfig =
            serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
        for (height, moisture, expected) in [(30, 70, "valley"), (30, 90, "swamp"), (31, 90, "wetland")] {
            assert_eq!(
                restored.classify(GroundProperties { height, moisture, ..Default::default() }).as_str(),
                expected
            );
        }
    }

    #[test]
    fn old_water_band_saves_keep_their_pond_limit() {
        use super::super::GroundProperties;
        for (rule, samples) in [
            ("height_moisture_water_bands", [(30, 94, "pond"), (30, 95, "swamp"), (95, 98, "wetland")]),
            ("height_moisture_water_bands_v2", [(30, 71, "swamp"), (30, 98, "pond"), (95, 99, "wetland")]),
            ("height_moisture_water_bands_v3", [(30, 71, "valley"), (30, 99, "valley"), (95, 99, "pond")]),
        ] {
            let mut saved = serde_json::to_value(GroundGenerationConfig::default()).unwrap();
            saved["biome_rules"] = serde_json::json!(rule);
            let config: GroundGenerationConfig = serde_json::from_value(saved).unwrap();
            for (height, moisture, expected) in samples {
                assert_eq!(
                    config.classify(GroundProperties { height, moisture, ..Default::default() }).as_str(),
                    expected
                );
            }
        }
    }

    #[test]
    fn elevation_and_moisture_jointly_classify_rivers_and_mountains() {
        let config = GroundGenerationConfig {
            elevation_biomes: true,
            ..Default::default()
        };
        let classify = |height, moisture| {
            config
                .classify(super::super::GroundProperties {
                    height,
                    moisture,
                    ..Default::default()
                })
                .as_str()
        };
        assert_eq!(classify(2, 65), "pond");
        assert_eq!(classify(2, 25), "valley");
        assert_eq!(classify(8, 75), "swamp");
        assert_eq!(classify(90, 30), "cliff");
        assert_eq!(classify(90, 80), "wall");
        assert_eq!(classify(40, 80), "wetland");
        assert_eq!(classify(40, 60), "grassland");
    }
}
