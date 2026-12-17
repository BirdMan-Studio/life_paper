mod directory;
mod editor;
mod generator;
mod matter;
mod structure;

pub use directory::{
    AiCommit, MAX_LEVEL_ID_LENGTH, MAX_TOTAL_WORLDS, MAX_WORLD_NAME_LENGTH, MAX_WORLDS_PER_USER,
    WorldDirectory, WorldDirectoryError, WorldInstance, WorldKind, WorldStatus,
};
pub use editor::{WorldGenerationError, WorldGeneratorEditor};
pub use generator::{
    BASIC_WORLD_SIZE_PX, BASIC_WORLD_WALL_THICKNESS_PX, BASIC_WORLD_WATER_RADIUS_PX,
    generate_basic_world,
};
pub(crate) use matter::MatterRecord;
pub use matter::{MatterHistory, MatterSource, MatterSync, WorldMatter};
pub use structure::{
    GroundGenerationConfig, GroundProperties, GroundTerrainProfile, MapPosition,
    NoiseChannelConfig, NoiseShape, TerrainArea, TerrainLayer, World, WorldDifficulty,
};
