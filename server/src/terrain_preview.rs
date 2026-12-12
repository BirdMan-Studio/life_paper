pub fn export() -> anyhow::Result<serde_json::Value> {
    use crate::domain::world::{NoiseShape, World, generate_basic_world};
    use crate::domain::{GroundGenerationConfig, MapPosition, create_default_terrain_registry};
    use serde_json::json;

    let terrains = create_default_terrain_registry()?;
    let world = generate_basic_world(&terrains)?;
    let defaults = world.ground_config().expect("basic world has ground");
    let mut generator = serde_json::to_value(defaults)?;
    // Keep seeds exact when JavaScript reads the export.
    generator["seed"] = json!(defaults.seed.to_string());
    let positions = [(-37, 91), (0, 0), (123, 456), (5000, 5000), (9012, 8212), (9012, 8237), (9999, 9999)];
    let mut octave_channels = defaults.channels.clone().expect("basic world has channels");
    for (channel, (frequency, amplitude, count)) in octave_channels.iter_mut().zip([
        (2.0, 0.5, 3), (4.0, 0.2, 2), (3.0, 1.0, 2), (1.5, 1.25, 3),
    ]) {
        channel.frequency_multiplier = frequency;
        channel.amplitude_multiplier = amplitude;
        channel.octaves = count;
    }
    let moisture = &mut octave_channels[1];
    moisture.scale_x_px = 8500;
    moisture.scale_y_px = 8500;
    moisture.variation_percent = 160;
    moisture.bias_percent = 18;
    moisture.shape = NoiseShape::Slope;
    octave_channels[2].shape = NoiseShape::Slope;
    octave_channels[3].shape = NoiseShape::DirectionalSlope;
    let sample = |world: &World, x, y| {
        let p = world.ground_properties(MapPosition { x, y });
        [p.height, p.moisture, p.nutrients, p.temperature]
    };
    let seeds: Vec<_> = [defaults.seed, 101, 247, 999].into_iter().map(|seed| {
        let legacy = GroundGenerationConfig { seed, ..Default::default() };
        let tables = legacy.perlin_permutations();
        let legacy = world.clone().with_ground(legacy);
        let samples: Vec<_> = positions.into_iter().map(|(x, y)| {
            json!({"x": x, "y": y, "values": sample(&legacy, x, y)})
        }).collect();
        let mut shaped_samples = Vec::new();
        for shape in [
            NoiseShape::Smooth, NoiseShape::Valleys, NoiseShape::Ridges,
            NoiseShape::Slope, NoiseShape::DirectionalSlope,
        ] {
            let mut config = defaults.clone();
            config.seed = seed;
            config.channels.as_mut().expect("basic world has channels")[0].shape = shape;
            let shaped = world.clone().with_ground(config);
            for (x, y) in positions {
                shaped_samples.push(json!({"shape": shape, "x": x, "y": y, "values": sample(&shaped, x, y)}));
            }
        }
        let layered = world.clone().with_ground(GroundGenerationConfig {
            seed,
            channels: Some(octave_channels.clone()),
            ..defaults.clone()
        });
        let octave_samples: Vec<_> = positions.into_iter().map(|(x, y)| {
            json!({"x": x, "y": y, "values": sample(&layered, x, y)})
        }).collect();
        json!({"seed": seed.to_string(), "perlin_permutations": tables, "samples": samples,
            "shaped_samples": shaped_samples, "octave_samples": octave_samples})
    }).collect();

    Ok(json!({
        "generator": generator,
        "default_terrain": world.default_terrain(),
        "terrain_layers": world.terrain_layers(),
        "octave_channels": octave_channels,
        "seeds": seeds,
    }))
}
