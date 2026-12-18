use crate::domain::{
    MapPosition, World,
    terrain::{TerrainDefinition, TerrainId, TerrainRegistry},
    world::{GroundGenerationConfig, TerrainLayer},
};
use std::collections::HashMap;

// Only materialize visited pixels. Each page is 2 KiB, with at most 8 MiB
// of pixel indices per active world. Zero means not sampled yet.
const SIDE: usize = 32;
const LIMIT: usize = 4096;
const UNKNOWN: u16 = u16::MAX;
type Key = (i32, i32);
type Page = Box<[u16; SIDE * SIDE]>;

#[derive(Debug)]
struct Layout {
    default: TerrainId,
    layers: Vec<TerrainLayer>,
    ground: Option<GroundGenerationConfig>,
}

impl Layout {
    fn matches(&self, world: &World) -> bool {
        self.default == *world.default_terrain()
            && self.layers == world.terrain_layers()
            && self.ground.as_ref() == world.ground_config()
    }
}

/// Not part of a World snapshot, AI context, save file or replay.
/// The owning directory uses one immutable terrain registry for its lifetime.
#[derive(Debug, Default)]
pub(crate) struct TerrainPages {
    layout: Option<Layout>,
    slots: HashMap<Key, usize>,
    pages: Vec<(Key, Page)>,
    hot: usize,
    victim: usize,
}

impl TerrainPages {
    fn prepare(&mut self, world: &World) {
        if !self.layout.as_ref().is_some_and(|l| l.matches(world)) {
            *self = Self {
                layout: Some(Layout {
                    default: world.default_terrain().clone(),
                    layers: world.terrain_layers().to_vec(),
                    ground: world.ground_config().cloned(),
                }),
                ..Self::default()
            };
        }
    }

    fn select(&mut self, key: Key) -> usize {
        if let Some(&slot) = self.slots.get(&key) {
            return slot;
        }
        let slot = if self.pages.len() < LIMIT {
            self.pages.push((key, Box::new([0; SIDE * SIDE])));
            self.pages.len() - 1
        } else {
            // FIFO replacement reuses the allocation; no full-cache flush.
            let slot = self.victim;
            self.victim = (slot + 1) % LIMIT;
            let (old, cells) = &mut self.pages[slot];
            self.slots.remove(old);
            *old = key;
            cells.fill(0);
            slot
        };
        self.slots.insert(key, slot);
        slot
    }

    #[inline]
    fn cell(&mut self, x: i32, y: i32) -> &mut u16 {
        let key = (x.div_euclid(SIDE as i32), y.div_euclid(SIDE as i32));
        if self.pages.get(self.hot).is_none_or(|p| p.0 != key) {
            self.hot = self.select(key);
        }
        let offset = y.rem_euclid(SIDE as i32) as usize * SIDE + x.rem_euclid(SIDE as i32) as usize;
        &mut self.pages[self.hot].1[offset]
    }
}

pub(crate) struct TickTerrain<'a> {
    pub(super) registry: &'a TerrainRegistry,
    palette: Vec<&'a TerrainDefinition>,
    pages: Option<&'a mut TerrainPages>,
    local: HashMap<Key, Option<&'a TerrainDefinition>>,
}

impl<'a> TickTerrain<'a> {
    // Short-lived placement and AI queries never lock the commit cache.
    pub(super) fn new(registry: &'a TerrainRegistry) -> Self {
        Self {
            registry,
            palette: Vec::new(),
            pages: None,
            local: HashMap::new(),
        }
    }

    pub(crate) fn cached(
        registry: &'a TerrainRegistry,
        pages: &'a mut TerrainPages,
        world: &World,
    ) -> Self {
        if registry.len() >= UNKNOWN as usize {
            return Self::new(registry);
        }
        pages.prepare(world);
        let mut palette: Vec<_> = registry.iter().collect();
        palette.sort_unstable_by_key(|t| &t.id);
        Self {
            registry,
            palette,
            pages: Some(pages),
            local: HashMap::new(),
        }
    }

    #[inline]
    pub(super) fn get(&mut self, world: &World, x: i32, y: i32) -> Option<&'a TerrainDefinition> {
        let Some(pages) = &mut self.pages else {
            return *self.local.entry((x, y)).or_insert_with(|| {
                self.registry
                    .get(world.terrain_at(MapPosition { x, y }).as_str())
            });
        };
        let cell = pages.cell(x, y);
        if *cell == 0 {
            let id = world.terrain_at(MapPosition { x, y });
            *cell = self
                .palette
                .binary_search_by(|t| t.id.cmp(id))
                .map_or(UNKNOWN, |i| (i + 1) as u16);
        }
        self.palette.get(*cell as usize - 1).copied()
    }

    #[inline]
    pub(super) fn blocked(&mut self, world: &World, x: i32, y: i32) -> bool {
        self.get(world, x, y).is_none_or(|t| t.blocks_movement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{WorldGeneratorEditor, create_default_terrain_registry};

    #[test]
    fn cache_survives_ticks_but_not_layout_changes() {
        let registry = create_default_terrain_registry().unwrap();
        let mut editor = WorldGeneratorEditor::new(&registry, "grassland").unwrap();
        editor
            .fill_rectangle(MapPosition { x: -32, y: -1 }, 1, 1, "wall")
            .unwrap();
        let mut world = editor.build();
        let mut pages = TerrainPages::default();
        for tick in 0..2 {
            world.tick = tick;
            let mut terrain = TickTerrain::cached(&registry, &mut pages, &world);
            for x in [-33, -32, -1, 0, 31, 32] {
                assert_eq!(terrain.blocked(&world, x, -1), x == -32);
            }
            assert_eq!(pages.pages.len(), 4);
            assert_ne!(*pages.cell(-32, -1), 0);
        }
        let plain = WorldGeneratorEditor::new(&registry, "grassland")
            .unwrap()
            .build();
        let mut terrain = TickTerrain::cached(&registry, &mut pages, &plain);
        assert!(!terrain.blocked(&plain, -32, -1));
    }

    #[test]
    fn reused_slots_never_expose_old_pixels() {
        let mut pages = TerrainPages::default();
        for i in 0..LIMIT {
            *pages.cell((i * SIDE) as i32, 0) = 7;
        }
        assert_eq!(*pages.cell(-32, 0), 0);
        assert_eq!(*pages.cell(0, 0), 0);
        assert_eq!(pages.slots.len(), LIMIT);
    }
}
