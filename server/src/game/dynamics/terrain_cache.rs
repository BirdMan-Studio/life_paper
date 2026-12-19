use crate::domain::{
    MapPosition, World,
    terrain::{TerrainDefinition, TerrainId, TerrainRegistry},
    world::{GroundGenerationConfig, TerrainLayer},
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
};

// Only materialize visited pixels. The FIFO holds 8 MiB of pixel indices.
// Each reader may briefly pin 64 more 2 KiB pages. Zero means not sampled yet.
const SIDE: usize = 32;
const LIMIT: usize = 4096;
const UNKNOWN: u16 = u16::MAX;
type Key = (i32, i32);
type Page = Arc<[AtomicU16; SIDE * SIDE]>;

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
    pool: Mutex<PagePool>,
}

#[derive(Debug, Default)]
struct PagePool {
    slots: HashMap<Key, usize>,
    pages: Vec<(Key, Page)>,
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
}

impl PagePool {
    fn page(&mut self, key: Key) -> Page {
        if let Some(&slot) = self.slots.get(&key) {
            return self.pages[slot].1.clone();
        }
        let slot = if self.pages.len() < LIMIT {
            self.pages
                .push((key, Arc::new([const { AtomicU16::new(0) }; SIDE * SIDE])));
            self.pages.len() - 1
        } else {
            let slot = self.victim;
            self.victim = (slot + 1) % LIMIT;
            let (old, cells) = &mut self.pages[slot];
            self.slots.remove(old);
            *old = key;
            // Readers of an evicted page may still be scanning its old coordinates.
            if let Some(unique) = Arc::get_mut(cells) {
                for cell in unique {
                    *cell.get_mut() = 0;
                }
            } else {
                *cells = Arc::new([const { AtomicU16::new(0) }; SIDE * SIDE]);
            }
            slot
        };
        self.slots.insert(key, slot);
        self.pages[slot].1.clone()
    }
}

pub(crate) struct TickTerrain<'a> {
    pub(super) registry: &'a TerrainRegistry,
    palette: Vec<&'a TerrainDefinition>,
    pages: Option<&'a TerrainPages>,
    front: [Option<(Key, Page)>; 64],
    local: HashMap<Key, Option<&'a TerrainDefinition>>,
}

impl<'a> TickTerrain<'a> {
    // Short-lived placement and AI queries never lock the commit cache.
    pub(super) fn new(registry: &'a TerrainRegistry) -> Self {
        Self {
            registry,
            palette: Vec::new(),
            pages: None,
            front: [const { None }; 64],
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
        Self::shared(registry, pages)
    }

    pub(super) fn fork(&self) -> TickTerrain<'a> {
        match self.pages {
            Some(pages) => Self::shared(self.registry, pages),
            None => Self::new(self.registry),
        }
    }

    fn shared(registry: &'a TerrainRegistry, pages: &'a TerrainPages) -> Self {
        let mut palette: Vec<_> = registry.iter().collect();
        palette.sort_unstable_by_key(|t| &t.id);
        Self {
            registry,
            palette,
            pages: Some(pages),
            front: [const { None }; 64],
            local: HashMap::new(),
        }
    }

    #[inline]
    pub(super) fn get(&mut self, world: &World, x: i32, y: i32) -> Option<&'a TerrainDefinition> {
        let Some(pages) = self.pages else {
            return *self.local.entry((x, y)).or_insert_with(|| {
                self.registry
                    .get(world.terrain_at(MapPosition { x, y }).as_str())
            });
        };
        let key = (x.div_euclid(SIDE as i32), y.div_euclid(SIDE as i32));
        let slot = (key.0 as usize & 7) | ((key.1 as usize & 7) << 3);
        let entry = &mut self.front[slot];
        if entry.as_ref().is_none_or(|(cached, _)| *cached != key) {
            *entry = Some((key, pages.pool.lock().unwrap().page(key)));
        }
        let offset = y.rem_euclid(SIDE as i32) as usize * SIDE + x.rem_euclid(SIDE as i32) as usize;
        let cell = &entry.as_ref().unwrap().1[offset];
        // A cell is the entire value, not a pointer. Racing misses compute
        // the same palette index from the same immutable world.
        let mut index = cell.load(Ordering::Relaxed);
        if index == 0 {
            let id = world.terrain_at(MapPosition { x, y });
            index = self
                .palette
                .binary_search_by(|t| t.id.cmp(id))
                .map_or(UNKNOWN, |i| (i + 1) as u16);
            cell.store(index, Ordering::Relaxed);
        }
        self.palette.get(index as usize - 1).copied()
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
            let mut pool = pages.pool.lock().unwrap();
            assert_eq!(pool.pages.len(), 4);
            assert_ne!(pool.page((-1, -1))[31 * SIDE].load(Ordering::Relaxed), 0);
        }
        let plain = WorldGeneratorEditor::new(&registry, "grassland")
            .unwrap()
            .build();
        let mut terrain = TickTerrain::cached(&registry, &mut pages, &plain);
        assert!(!terrain.blocked(&plain, -32, -1));
    }

    #[test]
    fn reused_slots_never_expose_old_pixels() {
        let mut pool = PagePool::default();
        let pinned = pool.page((0, 0));
        for i in 0..LIMIT {
            pool.page((i as i32, 0))[0].store(7, Ordering::Relaxed);
        }
        assert_eq!(pool.page((-1, 0))[0].load(Ordering::Relaxed), 0);
        assert_eq!(pinned[0].load(Ordering::Relaxed), 7);
        assert_eq!(pool.page((0, 0))[0].load(Ordering::Relaxed), 0);
        assert_eq!(pool.slots.len(), LIMIT);
    }
}
