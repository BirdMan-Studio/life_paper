use crate::domain::terrain::TerrainId;
use noise::core::perlin::perlin_2d;
use noise::permutationtable::{NoiseHasher, PermutationTable};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct MapPosition {
    pub x: i32,
    pub y: i32,
}

/// 连续的地层属性。使用百分比整数便于存档、网络传输和后续规则调整。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct GroundProperties {
    pub height: u8,
    pub moisture: u8,
    pub nutrients: u8,
    pub temperature: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NutrientTier {
    Poor,
    Medium,
    Rich,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TemperatureTier {
    Cold,
    Warm,
    Hot,
}

impl GroundProperties {
    pub fn nutrient_tier(self) -> NutrientTier {
        match self.nutrients {
            0..=20 => NutrientTier::Poor,
            21..=80 => NutrientTier::Medium,
            _ => NutrientTier::Rich,
        }
    }

    pub fn temperature_tier(self) -> TemperatureTier {
        match self.temperature {
            0..=20 => TemperatureTier::Cold,
            21..=80 => TemperatureTier::Warm,
            _ => TemperatureTier::Hot,
        }
    }
}

/// 地层分类所需的地形 ID。规则数据随世界保存，因此更换注册表或调参不会改变旧世界。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GroundTerrainProfile {
    pub cliff: TerrainId,
    pub valley: TerrainId,
    pub swamp: TerrainId,
    pub pond: TerrainId,
    pub grassland: TerrainId,
    pub wetland: TerrainId,
    pub wall: TerrainId,
}

impl Default for GroundTerrainProfile {
    fn default() -> Self {
        Self {
            cliff: TerrainId::new("cliff").expect("built-in terrain id"),
            valley: TerrainId::new("valley").expect("built-in terrain id"),
            swamp: TerrainId::new("swamp").expect("built-in terrain id"),
            pond: TerrainId::new("pond").expect("built-in terrain id"),
            grassland: TerrainId::new("grassland").expect("built-in terrain id"),
            wetland: TerrainId::new("wetland").expect("built-in terrain id"),
            wall: TerrainId::new("wall").expect("built-in terrain id"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoiseShape {
    #[default]
    Smooth,
    Valleys,
    Ridges,
    Slope,
    DirectionalSlope,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct NoiseChannelConfig {
    pub scale_x_px: u32,
    pub scale_y_px: u32,
    pub variation_percent: u8,
    pub bias_percent: i16,
    pub shape: NoiseShape,
    #[serde(default = "unit_multiplier")]
    pub frequency_multiplier: f64,
    #[serde(default = "unit_multiplier")]
    pub amplitude_multiplier: f64,
    #[serde(default = "one_octave")]
    pub octaves: u8,
}

fn unit_multiplier() -> f64 {
    1.0
}

fn one_octave() -> u8 {
    1
}

impl Default for NoiseChannelConfig {
    fn default() -> Self {
        Self {
            scale_x_px: 384,
            scale_y_px: 384,
            variation_percent: 100,
            bias_percent: 0,
            shape: NoiseShape::Smooth,
            frequency_multiplier: unit_multiplier(),
            amplitude_multiplier: unit_multiplier(),
            octaves: one_octave(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BiomeRules {
    HeightMoisture,
    HeightMoistureWaterBands,
    HeightMoistureWaterBandsV2,
    HeightMoistureWaterBandsV3,
    HeightMoistureWaterBandsV4,
}

/// 地层生成参数，随世界存档保存。
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct GroundGenerationConfig {
    pub seed: u64,
    pub noise_scale_px: u32,
    pub variation_percent: u8,
    pub profile: GroundTerrainProfile,
    pub area: Option<TerrainArea>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<[NoiseChannelConfig; 4]>,
    #[serde(default)]
    pub elevation_biomes: bool,
    /// Omitted in older saves, which keep their original classification and matter baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub biome_rules: Option<BiomeRules>,
    #[serde(default)]
    pub nutrients_share_moisture_noise: bool,
}

impl Default for GroundGenerationConfig {
    fn default() -> Self {
        Self {
            seed: 0,
            noise_scale_px: 384,
            variation_percent: 100,
            profile: GroundTerrainProfile::default(),
            area: None,
            channels: None,
            elevation_biomes: false,
            biome_rules: None,
            nutrients_share_moisture_noise: false,
        }
    }
}

impl GroundGenerationConfig {
    fn noise_source(&self, index: usize) -> usize {
        if index == 2 && self.nutrients_share_moisture_noise { 1 } else { index }
    }

    pub fn perlin_permutations(&self) -> Vec<Vec<u8>> {
        (1..=4)
            .map(|channel| {
                let table = PermutationTable::new(self.seed.wrapping_add(channel) as u32);
                (0..256).map(|index| table.hash(&[index]) as u8).collect()
            })
            .collect()
    }

    pub fn classify(&self, properties: GroundProperties) -> &TerrainId {
        let h = properties.height;
        let m = properties.moisture;
        if self.biome_rules == Some(BiomeRules::HeightMoistureWaterBandsV3) {
            return match (h, m) {
                (96.., _) => &self.profile.wall,
                (0..=30, 61..=70) => &self.profile.swamp,
                (0..=30, 81..=98) => &self.profile.pond,
                (0..=30, _) => &self.profile.valley,
                (_, 0..=60) => &self.profile.grassland,
                (_, 61..=80) => &self.profile.wetland,
                _ => &self.profile.pond,
            };
        }
        let pond_max = match self.biome_rules {
            Some(BiomeRules::HeightMoistureWaterBands) => Some(94),
            Some(BiomeRules::HeightMoistureWaterBandsV2) => Some(98),
            Some(BiomeRules::HeightMoistureWaterBandsV4) => Some(100),
            _ => None,
        };
        if let Some(pond_max) = pond_max {
            return match (h, m) {
                (96.., _) => &self.profile.wall,
                (_, 81..) if m <= pond_max => &self.profile.pond,
                (0..=30, 0..=60) => &self.profile.valley,
                (0..=30, _) => &self.profile.swamp,
                (_, 0..=60) => &self.profile.grassland,
                _ => &self.profile.wetland,
            };
        }
        if self.biome_rules == Some(BiomeRules::HeightMoisture) {
            return match (h, m) {
                (0..=30, 0..=70) => &self.profile.valley,
                (0..=30, 71..=90) => &self.profile.swamp,
                (0..=30, _) => &self.profile.pond,
                (31..=95, 0..=60) => &self.profile.grassland,
                (31..=95, _) => &self.profile.wetland,
                _ => &self.profile.wall,
            };
        }
        if self.elevation_biomes {
            return if h <= 4 {
                if m >= 45 {
                    &self.profile.pond
                } else {
                    &self.profile.valley
                }
            } else if h <= 12 {
                if m >= 68 {
                    &self.profile.swamp
                } else {
                    &self.profile.valley
                }
            } else if h >= 85 {
                if m >= 70 {
                    &self.profile.wall
                } else {
                    &self.profile.cliff
                }
            } else if m >= 75 {
                &self.profile.wetland
            } else {
                &self.profile.grassland
            };
        }
        if h <= 10 {
            if m <= 90 {
                &self.profile.cliff
            } else {
                &self.profile.pond
            }
        } else if h <= 30 {
            if m <= 70 {
                &self.profile.valley
            } else if m <= 90 {
                &self.profile.swamp
            } else {
                &self.profile.pond
            }
        } else if h <= 95 {
            if m <= 70 {
                &self.profile.grassland
            } else {
                &self.profile.wetland
            }
        } else {
            &self.profile.wall
        }
    }
}

// Same 2D lattice and interpolation as noise-rs 0.9, without the final clamp.
// Taking a derivative after clamping would turn out-of-range peaks into flat plateaus.
fn unclamped_perlin_2d([x, y]: [f64; 2], table: &PermutationTable) -> f64 {
    let (ix, iy) = (x.floor(), y.floor());
    let (dx, dy) = (x - ix, y - iy);
    let (ix, iy) = ((ix as i64 & 255) as isize, (iy as i64 & 255) as isize);
    let dot = |ox: isize, oy: isize| {
        let hash = table.hash(&[ix + ox, iy + oy]);
        let (x, y) = (dx - ox as f64, dy - oy as f64);
        (if hash & 1 == 0 { x } else { -x }) + (if hash & 2 == 0 { y } else { -y })
    };
    let fade = |t: f64| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let mix = |a: f64, b: f64, t: f64| b * t + a * (1.0 - t);
    let (fx, fy) = (fade(dx), fade(dy));
    mix(mix(dot(0, 0), dot(0, 1), fy), mix(dot(1, 0), dot(1, 1), fy), fx)
        * (2.0 / std::f64::consts::SQRT_2)
}

#[derive(Clone, Debug, Serialize)]
#[serde(transparent)]
struct GroundSampler {
    config: GroundGenerationConfig,
    #[serde(skip)]
    tables: [PermutationTable; 4],
}

impl GroundSampler {
    fn new(config: GroundGenerationConfig) -> Self {
        let tables = std::array::from_fn(|index| {
            PermutationTable::new(config.seed.wrapping_add(index as u64 + 1) as u32)
        });
        Self { config, tables }
    }

    fn sample(&self, position: MapPosition, index: usize) -> u8 {
        let config = &self.config;
        let settings = config.channels.as_ref().map(|channels| &channels[index]);
        let source = config.noise_source(index);
        let channel = (source + 1) as f64;
        let scale_x = f64::from(
            settings
                .map_or(config.noise_scale_px, |s| s.scale_x_px)
                .max(1),
        );
        let scale_y = f64::from(
            settings
                .map_or(config.noise_scale_px, |s| s.scale_y_px)
                .max(1),
        );
        let x = f64::from(position.x) / scale_x;
        let y = f64::from(position.y) / scale_y;
        let blended = |axis: Option<usize>| {
            const STEP: f64 = 1.0 / 32.0;
            let noise = |frequency| {
                let point = [x * frequency + channel * 17.13, y * frequency - channel * 9.71];
                let table = &self.tables[source];
                if let Some(axis) = axis {
                    let (mut plus, mut minus) = (point, point);
                    plus[axis] += STEP;
                    minus[axis] -= STEP;
                    (unclamped_perlin_2d(plus, table) - unclamped_perlin_2d(minus, table))
                        / (2.0 * STEP)
                } else {
                    perlin_2d(point.into(), table)
                }
            };
            let mut raw = noise(1.0);
            if let Some(s) = settings.filter(|s| s.octaves > 1 && s.amplitude_multiplier > 0.0) {
                let frequency_step = s.frequency_multiplier.clamp(0.25, 4.0);
                let amplitude_step = s.amplitude_multiplier.clamp(0.0, 2.0);
                let (mut frequency, mut weight, mut total_weight) = (1.0, 1.0, 1.0);
                for _ in 1..s.octaves.min(8) {
                    frequency *= frequency_step;
                    weight *= amplitude_step;
                    // Chain rule for derivatives of the scaled layers. Normalize by
                    // the effective weights so high frequencies do not saturate.
                    let effective_weight = if axis.is_some() { weight * frequency } else { weight };
                    raw += noise(frequency) * effective_weight;
                    total_weight += effective_weight;
                }
                raw /= total_weight;
            }
            raw
        };
        let value = match settings.map_or(NoiseShape::Smooth, |s| s.shape) {
            NoiseShape::Smooth => blended(None),
            NoiseShape::Valleys => blended(None).abs() * 2.0 - 1.0,
            NoiseShape::Ridges => 1.0 - blended(None).abs() * 2.0,
            NoiseShape::Slope => (blended(Some(0)).hypot(blended(Some(1))) / 3.0).min(1.0) * 2.0 - 1.0,
            NoiseShape::DirectionalSlope => (blended(Some(0)) / 2.5).clamp(-1.0, 1.0),
        };
        let rounded = ((value + 1.0) * 50.0).round().clamp(0.0, 100.0) as i32;
        let variation =
            i32::from(settings.map_or(config.variation_percent, |s| s.variation_percent));
        let bias = i32::from(settings.map_or(0, |s| s.bias_percent));
        (50 + (rounded - 50) * variation / 100 + bias).clamp(0, 100) as u8
    }
}

impl PartialEq for GroundSampler {
    fn eq(&self, other: &Self) -> bool {
        self.config == other.config
    }
}

impl<'de> Deserialize<'de> for GroundSampler {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        GroundGenerationConfig::deserialize(deserializer).map(Self::new)
    }
}

/// 一个紧凑的地基覆盖区域，不按像素展开存储。
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum TerrainArea {
    Rectangle {
        origin: MapPosition,
        size_x_px: u32,
        size_y_px: u32,
    },
    Circle {
        center: MapPosition,
        radius_px: u32,
    },
    RectangleFrame {
        origin: MapPosition,
        size_x_px: u32,
        size_y_px: u32,
        thickness_px: u32,
    },
}

impl TerrainArea {
    pub fn contains(&self, position: MapPosition) -> bool {
        match *self {
            Self::Rectangle {
                origin,
                size_x_px,
                size_y_px,
            } => rectangle_contains(origin, size_x_px, size_y_px, position),
            Self::Circle { center, radius_px } => {
                let delta_x = i128::from(position.x) - i128::from(center.x);
                let delta_y = i128::from(position.y) - i128::from(center.y);
                let radius = i128::from(radius_px);
                delta_x * delta_x + delta_y * delta_y <= radius * radius
            }
            Self::RectangleFrame {
                origin,
                size_x_px,
                size_y_px,
                thickness_px,
            } => {
                if !rectangle_contains(origin, size_x_px, size_y_px, position) {
                    return false;
                }

                let local_x = i64::from(position.x) - i64::from(origin.x);
                let local_y = i64::from(position.y) - i64::from(origin.y);
                let far_x = i64::from(size_x_px) - 1 - local_x;
                let far_y = i64::from(size_y_px) - 1 - local_y;
                let thickness = i64::from(thickness_px);
                local_x < thickness || local_y < thickness || far_x < thickness || far_y < thickness
            }
        }
    }
}

fn rectangle_contains(
    origin: MapPosition,
    size_x_px: u32,
    size_y_px: u32,
    position: MapPosition,
) -> bool {
    let local_x = i64::from(position.x) - i64::from(origin.x);
    let local_y = i64::from(position.y) - i64::from(origin.y);
    local_x >= 0 && local_y >= 0 && local_x < i64::from(size_x_px) && local_y < i64::from(size_y_px)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TerrainLayer {
    pub terrain: TerrainId,
    pub area: TerrainArea,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorldDifficulty {
    #[default]
    VacationResort,
}

/// 一个逻辑上无限的世界。
///
/// 未被任何区域覆盖的坐标使用 `default_terrain`。区域按写入顺序覆盖，后写入者优先。
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct World {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_point: Option<MapPosition>,
    /// Number of successfully committed simulation ticks.
    #[serde(default)]
    pub tick: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tutorial: Option<crate::tutorial::TutorialRuntime>,
    #[serde(default, serialize_with = "super::WorldMatter::serialize_snapshot")]
    pub matter: super::WorldMatter,
    #[serde(default)]
    pub ai_full_visibility: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_difficulty: Option<WorldDifficulty>,
    #[serde(default)]
    pub organisms:
        std::collections::BTreeMap<uuid::Uuid, crate::domain::organism::OrganismInstance>,
    default_terrain: TerrainId,
    terrain_layers: Vec<TerrainLayer>,
    #[serde(default)]
    ground: Option<GroundSampler>,
}

impl World {
    pub(crate) fn new(default_terrain: TerrainId, terrain_layers: Vec<TerrainLayer>) -> Self {
        Self {
            tick: 0,
            spawn_point: None,
            tutorial: None,
            matter: Default::default(),
            ai_full_visibility: false,
            world_difficulty: None,
            default_terrain,
            organisms: Default::default(),
            terrain_layers,
            ground: None,
        }
    }

    pub(crate) fn with_ground(mut self, ground: GroundGenerationConfig) -> Self {
        self.ground = Some(GroundSampler::new(ground));
        self
    }

    pub fn terrain_at(&self, position: MapPosition) -> &TerrainId {
        self.classify_at(position, None)
    }

    pub(crate) fn terrain_sample(&self, position: MapPosition) -> (&TerrainId, GroundProperties) {
        let properties = self.ground_properties(position);
        (self.classify_at(position, Some(properties)), properties)
    }

    fn classify_at(&self, position: MapPosition, sampled: Option<GroundProperties>) -> &TerrainId {
        if let Some(terrain) = self
            .terrain_layers
            .iter()
            .rev()
            .find(|layer| layer.area.contains(position))
            .map(|layer| &layer.terrain)
        {
            return terrain;
        }
        if let Some(ground) = &self.ground {
            if ground
                .config
                .area
                .as_ref()
                .is_some_and(|area| !area.contains(position))
            {
                return &self.default_terrain;
            }
            return ground.config.classify(sampled.unwrap_or_else(|| GroundProperties {
                height: ground.sample(position, 0),
                moisture: ground.sample(position, 1),
                ..GroundProperties::default()
            }));
        }
        &self.default_terrain
    }

    pub fn ground_properties(&self, position: MapPosition) -> GroundProperties {
        let Some(ground) = &self.ground else {
            return GroundProperties::default();
        };
        GroundProperties {
            height: ground.sample(position, 0),
            moisture: ground.sample(position, 1),
            nutrients: ground.sample(position, 2),
            temperature: ground.sample(position, 3),
        }
    }

    pub fn ground_config(&self) -> Option<&GroundGenerationConfig> {
        self.ground.as_ref().map(|ground| &ground.config)
    }

    pub fn default_terrain(&self) -> &TerrainId {
        &self.default_terrain
    }

    pub fn terrain_layers(&self) -> &[TerrainLayer] {
        &self.terrain_layers
    }
}

impl PartialEq for World {
    fn eq(&self, other: &Self) -> bool {
        self.spawn_point == other.spawn_point
            && self.tutorial == other.tutorial
            && self.matter == other.matter
            && self.ai_full_visibility == other.ai_full_visibility
            && self.world_difficulty == other.world_difficulty
            && self.organisms == other.organisms
            && self.default_terrain == other.default_terrain
            && self.terrain_layers == other.terrain_layers
            && self.ground == other.ground
    }
}
