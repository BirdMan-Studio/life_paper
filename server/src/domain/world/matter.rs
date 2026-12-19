mod active;
mod journal;
use super::{GroundProperties, MapPosition, TerrainArea, World};
use crate::domain::element::ElementId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

pub type MatterAmounts = BTreeMap<ElementId, f64>;
const RETENTION_PER_TICK: f64 = 0.999;
const MAX_RADIUS_PX: u32 = 64;
pub const RESTORED_EPSILON_MG: f64 = 0.000001;
const EJECTA_DAMPING: f64 = 0.8;
const EJECTA_DIFFUSION: f64 = 2.0;
const EJECTA_RETENTION: f64 = 0.9;
const EJECTA_STOP_SPEED: f64 = 0.01;

/// A uniformly mixed, moving disk of ejected solids/liquids, separate from static stock.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct EjectaCloud {
    pub id: Uuid,
    pub source: MatterSource,
    pub x: f64,
    pub y: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub radius_px: f64,
    pub amounts_mg: MatterAmounts,
}

impl EjectaCloud {
    fn center(&self) -> MapPosition {
        MapPosition {
            x: self.x.floor() as i32,
            y: self.y.floor() as i32,
        }
    }

    fn radius(&self) -> u32 {
        self.radius_px.ceil() as u32
    }

    fn contains(&self, position: MapPosition) -> bool {
        (TerrainArea::Circle {
            center: self.center(),
            radius_px: self.radius(),
        })
        .contains(position)
    }

    fn cell_count(&self) -> usize {
        static COUNTS: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
        COUNTS.get_or_init(|| {
            (0..=MAX_RADIUS_PX)
                .map(|radius| cells(MapPosition::default(), radius).unwrap().len())
                .collect()
        })[self.radius() as usize]
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MatterSource {
    pub organism_id: Uuid,
    pub component_id: Uuid,
}

/// One spatial operation, rather than a stored copy of every affected cell.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LaunchState {
    pub id: Uuid,
    pub position: [f64; 2],
    pub velocity: [f64; 2],
}

const RECOVERY: u64 = 10_000;

// Row-major offsets within the bounding square. Adjacent equal cells share a run.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct LegacyRun {
    start: u32,
    end: u32,
    #[serde(flatten)]
    value: Debit,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Debit {
    natural: MatterAmounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    deposits: Vec<(u64, MatterAmounts)>,
}

fn offset(center: MapPosition, r: u32, p: MapPosition) -> u32 {
    let x = i64::from(p.x) - i64::from(center.x) + i64::from(r);
    let y = i64::from(p.y) - i64::from(center.y) + i64::from(r);
    (y * (2 * i64::from(r) + 1) + x) as u32
}

fn add_scaled(to: &mut MatterAmounts, from: &MatterAmounts, factor: f64) {
    for (id, amount) in from {
        *to.entry(id.clone()).or_default() += amount * factor;
    }
}
#[derive(Default)]
struct Stock {
    natural: MatterAmounts,
    deposits: BTreeMap<u64, MatterAmounts>,
}
impl Stock {
    fn totals(&self) -> MatterAmounts {
        let mut total = self.natural.clone();
        for batch in self.deposits.values() {
            add_scaled(&mut total, batch, 1.0);
        }
        total
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MatterRecord {
    #[serde(default)]
    pub original_sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<LaunchState>,
    pub tick: u64,
    pub center: MapPosition,
    pub radius_px: u32,
    pub cell_count: u32,
    pub absorbed_mg: MatterAmounts,
    pub added_mg: MatterAmounts,
    // Only old saves have a proportional withdrawal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removed_fraction: Option<f64>,
    #[serde(
        default,
        deserialize_with = "spatial::read_debits",
        skip_serializing_if = "spatial::Debits::is_empty"
    )]
    debits: spatial::Debits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<MatterSource>,
    #[serde(default)]
    pub expires_at_tick: Option<u64>,
    #[serde(default)]
    pub updated_at_sequence: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gas_absorbed_ul: BTreeMap<ElementId, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gas_added_ul: BTreeMap<ElementId, u64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(from = "SavedWorldMatter")]
pub struct WorldMatter {
    pub tick: u64,
    pub records: Vec<MatterRecord>,
    pub ejecta: Vec<EjectaCloud>,
    #[serde(skip)]
    active_records: Vec<usize>,
    #[serde(skip)]
    spatial: spatial::Index,
    #[serde(skip)]
    clouds: spatial::Clouds,
    #[serde(skip)]
    buckets: Option<active::Active>,
    #[serde(skip)]
    journal: Option<journal::Journal>,
    #[serde(skip)]
    committed_len: usize,
    #[serde(default)]
    cursor: u64,
}

#[derive(Deserialize)]
struct SavedWorldMatter {
    #[serde(default)]
    journal: Option<journal::Journal>,
    #[serde(default)]
    cursor: u64,
    tick: u64,
    records: Vec<MatterRecord>,
    #[serde(default)]
    ejecta: Vec<EjectaCloud>,
}

impl From<SavedWorldMatter> for WorldMatter {
    fn from(saved: SavedWorldMatter) -> Self {
        let mut result = Self {
            tick: saved.tick,
            records: saved.records,
            clouds: spatial::Clouds::build(&saved.ejecta),
            ejecta: saved.ejecta,
            active_records: Vec::new(),
            spatial: spatial::Index::default(),
            buckets: None,
            journal: saved.journal,
            cursor: saved.cursor,
            committed_len: 0,
        };
        for (i, record) in result.records.iter_mut().enumerate() {
            if record.original_sequence == 0 {
                record.original_sequence = i as u64 + 1;
            }
        }
        result.cursor = result.cursor.max(result.records.len() as u64);
        // Legacy histories have no deadlines. A shared conservative deadline preserves overlaps.
        if result.records.iter().any(|r| r.expires_at_tick.is_none()) {
            let last = result.records.iter().map(|r| r.tick).max().unwrap_or(0);
            let excess = result
                .records
                .iter()
                .flat_map(|r| r.added_mg.values())
                .sum();
            let deadline = last.saturating_add(recovery_ticks(excess));
            let revision = result.records.len() as u64;
            for record in &mut result.records {
                record.expires_at_tick = Some(deadline);
                record.updated_at_sequence = revision;
            }
        }
        result.active_records = result
            .records
            .iter()
            .enumerate()
            .filter(|(_, r)| r.expires_at_tick.is_some_and(|end| end > result.tick))
            .map(|(index, _)| index)
            .collect();
        result.rebuild_spatial();
        result
    }
}

fn recovery_ticks(excess_mg: f64) -> u64 {
    // Every deficit recovers in <= RECOVERY ticks. Total deposits bound every cell's excess.
    let decay = if excess_mg > RESTORED_EPSILON_MG {
        ((RESTORED_EPSILON_MG / excess_mg).ln() / RETENTION_PER_TICK.ln()).ceil() as u64
    } else {
        0
    };
    decay.max(RECOVERY).saturating_add(1)
}

fn overlaps(a: &MatterRecord, b: &MatterRecord) -> bool {
    let dx = i128::from(a.center.x) - i128::from(b.center.x);
    let dy = i128::from(a.center.y) - i128::from(b.center.y);
    let radius = i128::from(a.radius_px) + i128::from(b.radius_px);
    dx * dx + dy * dy <= radius * radius
}

#[derive(Clone, Debug)]
pub struct AreaMatter {
    pub cell_count: u32,
    pub total_mg: MatterAmounts,
    pub average_mg_per_cell: MatterAmounts,
}

#[derive(Debug, Serialize)]
pub struct MatterSync {
    pub tick: u64,
    pub cursor: u64,
    pub reset: bool,
    pub center: MapPosition,
    pub radius_px: u32,
    pub restored_epsilon_mg: f64,
    pub retention_per_tick: f64,
    pub replenishment_per_tick: f64,
    pub withdrawal_recovery_ticks: u64,
    pub records: Vec<MatterUpdate>,
    /// Full regional snapshot on every response, including incremental record requests.
    pub ejecta: Vec<EjectaCloud>,
}

#[derive(Debug, Serialize)]
pub struct MatterUpdate {
    pub sequence: u64,
    #[serde(flatten)]
    pub record: MatterRecord,
}

#[derive(Debug, Serialize)]
pub struct MatterHistory {
    pub tick: u64,
    pub cursor: u64,
    pub has_more: bool,
    pub records: Vec<MatterUpdate>,
}

fn intersects_region(record: &MatterRecord, center: MapPosition, radius_px: u32) -> bool {
    let dx = i128::from(record.center.x) - i128::from(center.x);
    let dy = i128::from(record.center.y) - i128::from(center.y);
    let radius = i128::from(record.radius_px) + i128::from(radius_px);
    dx * dx + dy * dy <= radius * radius
}

pub fn grass_capacity_mg(properties: GroundProperties) -> f64 {
    use super::structure::NutrientTier;
    match properties.nutrient_tier() {
        NutrientTier::Poor => 0.4,
        NutrientTier::Medium => 1.0,
        NutrientTier::Rich => 2.0,
    }
}

fn baseline(world: &World, position: MapPosition) -> MatterAmounts {
    if world.terrain_at(position).as_str() != "grassland" {
        return BTreeMap::new();
    }
    grass_stock(grass_capacity_mg(world.ground_properties(position)))
}

fn grass_stock(capacity: f64) -> MatterAmounts {
    [
        ("monosaccharide", 0.1),
        ("polysaccharide", 0.3),
        ("cellulose", 0.6),
    ]
    .into_iter()
    .map(|(id, fraction)| (ElementId::new(id).unwrap(), capacity * fraction))
    .collect()
}

fn cells(center: MapPosition, radius_px: u32) -> Result<Vec<MapPosition>, &'static str> {
    if radius_px > MAX_RADIUS_PX {
        return Err("matter query radius exceeds 64 pixels");
    }
    let area = TerrainArea::Circle { center, radius_px };
    let radius = i64::from(radius_px);
    let mut result = Vec::new();
    for y in i64::from(center.y) - radius..=i64::from(center.y) + radius {
        for x in i64::from(center.x) - radius..=i64::from(center.x) + radius {
            if let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) {
                let position = MapPosition { x, y };
                if area.contains(position) {
                    result.push(position);
                }
            }
        }
    }
    Ok(result)
}

fn relax(amounts: &mut MatterAmounts, target: &MatterAmounts, ticks: u64) {
    let retention = RETENTION_PER_TICK.powf(ticks as f64);
    // Sparse entries represent zero stock; only at() initializes the baseline.
    for id in target.keys() {
        amounts.entry(id.clone()).or_insert(0.0);
    }
    for (id, mass) in amounts.iter_mut() {
        let default = target.get(id).copied().unwrap_or(0.0);
        *mass = if *mass < default {
            (*mass + default * ticks as f64 / RECOVERY as f64).min(default)
        } else {
            default + (*mass - default) * retention
        };
        if ticks > 0 && *mass >= default && *mass - default <= RESTORED_EPSILON_MG {
            *mass = default;
        }
    }
    amounts.retain(|_, mass| *mass > 0.0);
}

impl WorldMatter {
    fn nearby_records(&self, center: MapPosition, radius: u32) -> Vec<&MatterRecord> {
        if let Some(active) = &self.buckets {
            return active.region(center, radius);
        }
        self.active_records
            .iter()
            .map(|&i| &self.records[i])
            .filter(|r| intersects_region(r, center, radius))
            .collect()
    }

    pub fn sync(
        &self,
        center: MapPosition,
        radius_px: u32,
        since: Option<u64>,
    ) -> Result<MatterSync, &'static str> {
        if radius_px > MAX_RADIUS_PX {
            return Err("matter query radius exceeds 64 pixels");
        }
        if since.is_some_and(|cursor| cursor > self.cursor) {
            return Err("matter cursor exceeds history length");
        }
        let records = self
            .nearby_records(center, radius_px)
            .into_iter()
            .filter_map(|record| {
                if record.expires_at_tick.is_some_and(|end| end > self.tick)
                    && since.is_none_or(|cursor| record.updated_at_sequence > cursor)
                {
                    Some(MatterUpdate {
                        sequence: record.original_sequence,
                        record: record.clone(),
                    })
                } else {
                    None
                }
            })
            .collect();
        Ok(MatterSync {
            tick: self.tick,
            cursor: self.cursor,
            reset: since.is_none(),
            center,
            radius_px,
            restored_epsilon_mg: RESTORED_EPSILON_MG,
            retention_per_tick: RETENTION_PER_TICK,
            replenishment_per_tick: 1.0 / RECOVERY as f64,
            withdrawal_recovery_ticks: RECOVERY,
            records,
            ejecta: self
                .clouds
                .region(center, radius_px)
                .into_iter()
                .map(|i| &self.ejecta[i])
                .filter(|cloud| {
                    let dx = i128::from(cloud.center().x) - i128::from(center.x);
                    let dy = i128::from(cloud.center().y) - i128::from(center.y);
                    let radius = i128::from(cloud.radius()) + i128::from(radius_px);
                    dx * dx + dy * dy <= radius * radius
                })
                .cloned()
                .collect(),
        })
    }

    pub fn history(&self, after: u64, limit: u32) -> Result<MatterHistory, &'static str> {
        if after > self.cursor || !(1..=200).contains(&limit) {
            return Err("invalid matter history cursor or limit");
        }
        if let Some(journal) = &self.journal {
            return journal
                .history(self.tick, self.cursor, after, limit)
                .map_err(|_| "matter history unavailable");
        }
        if self.cursor != self.records.len() as u64 {
            return Err("history unavailable in playback");
        }
        let end = (after as usize + limit as usize).min(self.records.len());
        Ok(MatterHistory {
            tick: self.tick,
            cursor: end as u64,
            has_more: end < self.records.len(),
            records: self.records[after as usize..end]
                .iter()
                .enumerate()
                .map(|(offset, record)| MatterUpdate {
                    sequence: after + offset as u64 + 1,
                    record: record.clone(),
                })
                .collect(),
        })
    }

    pub fn advance_tick(&mut self) {
        self.tick = self.tick.saturating_add(1);
        let retention = (-EJECTA_DAMPING).exp();
        // Clouds evolve independently. Keep stable compaction and index
        // publication after the barrier so sample order is unchanged.
        let step = |cloud: &mut EjectaCloud| {
            // Integrate exponential drag over one simulated second, then diffuse.
            cloud.x += cloud.velocity_x * (1.0 - retention) / EJECTA_DAMPING;
            cloud.y += cloud.velocity_y * (1.0 - retention) / EJECTA_DAMPING;
            let limit = f64::from(i32::MAX) - f64::from(MAX_RADIUS_PX) - 1.0;
            cloud.x = cloud.x.clamp(-limit, limit);
            cloud.y = cloud.y.clamp(-limit, limit);
            cloud.velocity_x *= retention;
            cloud.velocity_y *= retention;
            if cloud.velocity_x.hypot(cloud.velocity_y) < EJECTA_STOP_SPEED {
                cloud.velocity_x = 0.0;
                cloud.velocity_y = 0.0;
            }
            cloud.radius_px = (cloud.radius_px.powi(2) + 4.0 * EJECTA_DIFFUSION)
                .sqrt()
                .min(f64::from(MAX_RADIUS_PX));
            cloud.amounts_mg.retain(|_, mass| {
                *mass *= EJECTA_RETENTION;
                *mass > RESTORED_EPSILON_MG
            });
        };
        crate::simulation_jobs::for_each(self.ejecta.chunks_mut(1024), |batch| {
            batch.iter_mut().for_each(step);
        });
        self.ejecta.retain(|cloud| !cloud.amounts_mg.is_empty());
        self.clouds = spatial::Clouds::build(&self.ejecta);
        self.spatial.expire(self.tick);
        if let Some(active) = &mut self.buckets {
            active.expire(self.tick);
            return;
        }
        self.active_records.retain(|&index| {
            self.records[index]
                .expires_at_tick
                .is_some_and(|end| end > self.tick)
        });
    }

    fn push(&mut self, mut record: MatterRecord) {
        if record.removed_fraction.is_some() {
            return self.replay_legacy(record);
        }
        self.cursor += 1;
        record.original_sequence = self.cursor;
        record.updated_at_sequence = self.cursor;
        let mut end = self.tick;
        if !record.added_mg.is_empty() {
            end = self
                .tick
                .saturating_add(recovery_ticks(record.added_mg.values().sum()));
        }
        for d in record.debits.values() {
            if !d.natural.is_empty() {
                end = end.max(self.tick.saturating_add(RECOVERY));
            }
            for (expiry, _) in &d.deposits {
                end = end.max(*expiry);
            }
        }
        record.expires_at_tick = Some(end);
        if end > self.tick {
            self.spatial.insert(&record);
            if let Some(active) = &mut self.buckets {
                active.push(&record);
            } else {
                self.active_records.push(self.records.len());
            }
        }
        self.records.push(record);
    }

    // Used only to reconstruct the pre-ledger tail of an old checkpoint.
    fn replay_legacy(&mut self, mut record: MatterRecord) {
        self.active_records.retain(|&index| {
            self.records[index]
                .expires_at_tick
                .is_some_and(|end| end > self.tick)
        });
        let mut group = Vec::new();
        let mut remaining = self.active_records.clone();
        // Connected overlap groups expire together; removing an older proportional
        // withdrawal alone would change the stock used by a later withdrawal.
        loop {
            let before = remaining.len();
            remaining.retain(|&index| {
                if overlaps(&record, &self.records[index])
                    || group
                        .iter()
                        .any(|&other| overlaps(&self.records[other], &self.records[index]))
                {
                    group.push(index);
                    false
                } else {
                    true
                }
            });
            if before == remaining.len() {
                break;
            }
        }
        let excess: f64 = record.added_mg.values().sum::<f64>()
            + group
                .iter()
                .flat_map(|&index| self.records[index].added_mg.values())
                .sum::<f64>();
        let deadline = self.tick.saturating_add(recovery_ticks(excess));
        self.cursor += 1;
        let revision = self.cursor;
        record.original_sequence = revision;
        for index in group {
            self.records[index].expires_at_tick = Some(deadline);
            self.records[index].updated_at_sequence = revision;
        }
        record.expires_at_tick = Some(deadline);
        record.updated_at_sequence = revision;
        self.active_records.push(self.records.len());
        self.records.push(record);
        self.rebuild_spatial();
    }

    fn stock(&self, world: &World, position: MapPosition) -> Stock {
        self.stock_from(baseline(world, position), self.stock_entries(position))
    }

    fn stock_from(
        &self,
        target: MatterAmounts,
        records: Vec<(&MatterRecord, Option<&Debit>)>,
    ) -> Stock {
        if records.is_empty() {
            return Stock {
                natural: target,
                ..Default::default()
            };
        }
        let mut stock = Stock {
            natural: target.clone(),
            ..Default::default()
        };
        // Old percentages cannot be converted without the original local stock.
        // Treat their remaining contribution as the initial stock until they expire.
        let mut last = None;
        let mut legacy_end = 0;
        for &(record, _) in &records {
            let Some(fraction) = record.removed_fraction else {
                break;
            };
            let Some(end) = record.expires_at_tick.filter(|&t| t > self.tick) else {
                continue;
            };
            relax(
                &mut stock.natural,
                &target,
                record.tick.saturating_sub(last.unwrap_or(0)),
            );
            for mass in stock.natural.values_mut() {
                *mass *= 1.0 - fraction;
            }
            add_scaled(
                &mut stock.natural,
                &record.added_mg,
                1.0 / f64::from(record.cell_count),
            );
            last = Some(record.tick);
            legacy_end = legacy_end.max(end);
        }
        if let Some(tick) = last {
            relax(&mut stock.natural, &target, self.tick.saturating_sub(tick));
            for (id, mass) in &mut stock.natural {
                let cap = target.get(id).copied().unwrap_or_default();
                if *mass > cap {
                    stock
                        .deposits
                        .entry(legacy_end)
                        .or_default()
                        .insert(id.clone(), *mass - cap);
                    *mass = cap;
                }
            }
        }
        for (record, debit) in records {
            let Some(end) = record.expires_at_tick.filter(|&t| t > self.tick) else {
                continue;
            };
            if record.removed_fraction.is_some() {
                continue;
            }
            let age = self.tick.saturating_sub(record.tick);
            if !record.added_mg.is_empty() {
                add_scaled(
                    stock.deposits.entry(end).or_default(),
                    &record.added_mg,
                    RETENTION_PER_TICK.powf(age as f64) / f64::from(record.cell_count),
                );
            }
            let Some(debit) = debit else {
                continue;
            };
            if age < RECOVERY {
                add_scaled(
                    &mut stock.natural,
                    &debit.natural,
                    -((RECOVERY - age) as f64 / RECOVERY as f64),
                );
            }
            for (expiry, amounts) in &debit.deposits {
                if *expiry > self.tick {
                    add_scaled(
                        stock.deposits.entry(*expiry).or_default(),
                        amounts,
                        -RETENTION_PER_TICK.powf(age as f64),
                    );
                }
            }
        }
        stock.natural.retain(|_, m| *m > 0.0);
        stock.deposits.retain(|_, a| {
            a.retain(|_, m| *m > 0.0);
            !a.is_empty()
        });
        stock
    }

    pub fn at(&self, world: &World, position: MapPosition) -> MatterAmounts {
        let mut amounts = self.stock(world, position).totals();
        self.add_clouds(position, &mut amounts);
        amounts
    }

    fn add_clouds(&self, position: MapPosition, amounts: &mut MatterAmounts) {
        for &i in self.clouds.at(position) {
            let cloud = &self.ejecta[i];
            if cloud.contains(position) {
                let count = cloud.cell_count() as f64;
                for (id, mass) in &cloud.amounts_mg {
                    *amounts.entry(id.clone()).or_default() += mass / count;
                }
            }
        }
    }

    pub fn area(
        &self,
        world: &World,
        center: MapPosition,
        radius_px: u32,
    ) -> Result<AreaMatter, &'static str> {
        let positions = cells(center, radius_px)?;
        let cell_count = positions.len() as u32;
        let samples = positions
            .iter()
            .map(|&p| {
                let (terrain, g) = world.terrain_sample(p);
                (p, terrain.as_str() == "grassland", g)
            })
            .collect::<Vec<_>>();
        let total_mg = self.sum_samples(&samples);
        let average_mg_per_cell = total_mg
            .iter()
            .map(|(id, amount)| (id.clone(), amount / f64::from(cell_count)))
            .collect();
        Ok(AreaMatter {
            cell_count,
            total_mg,
            average_mg_per_cell,
        })
    }

    // Preserve the caller's exact footprint and floating-point accumulation order.
    pub(crate) fn sum_samples(
        &self,
        samples: &[(MapPosition, bool, GroundProperties)],
    ) -> MatterAmounts {
        let mut batch = spatial::Batch::new(self);
        let mut totals = MatterAmounts::new();
        let unit = grass_stock(1.);
        for &(p, grass, g) in samples {
            let records = batch.entries(p);
            if records.is_empty() && self.clouds.at(p).is_empty() {
                if grass {
                    add_scaled(&mut totals, &unit, grass_capacity_mg(g));
                }
                continue;
            }
            let target = if grass {
                grass_stock(grass_capacity_mg(g))
            } else {
                MatterAmounts::new()
            };
            let mut amounts = self.stock_from(target, records).totals();
            self.add_clouds(p, &mut amounts);
            for (id, amount) in amounts {
                *totals.entry(id).or_default() += amount;
            }
        }
        totals
    }

    pub fn absorb(
        &mut self,
        world: &World,
        center: MapPosition,
        radius_px: u32,
        requested_mg: f64,
        source: Option<MatterSource>,
    ) -> Result<MatterAmounts, &'static str> {
        if !requested_mg.is_finite() || requested_mg < 0.0 {
            return Err("invalid absorption mass");
        }
        self.absorb_with_limit(world, center, radius_px, source, |_| requested_mg)
    }

    // Keep the world exclusively borrowed between measuring stock and committing.
    pub(crate) fn absorb_with_limit(
        &mut self,
        world: &World,
        center: MapPosition,
        radius_px: u32,
        source: Option<MatterSource>,
        limit: impl FnOnce(f64) -> f64,
    ) -> Result<MatterAmounts, &'static str> {
        let positions = cells(center, radius_px)?;
        let mut totals = MatterAmounts::new();
        let mut samples = Vec::with_capacity(positions.len());
        let mut query = spatial::Batch::new(self);
        let mut overlaps = BTreeMap::<usize, usize>::new();
        for &position in &positions {
            let stock = self.stock_from(baseline(world, position), query.entries(position));
            add_scaled(&mut totals, &stock.natural, 1.0);
            for batch in stock.deposits.values() {
                add_scaled(&mut totals, batch, 1.0);
            }
            for &i in self.clouds.at(position) {
                let cloud = &self.ejecta[i];
                if cloud.contains(position) {
                    *overlaps.entry(i).or_default() += 1;
                    let count = cloud.cell_count() as f64;
                    for (id, amount) in &cloud.amounts_mg {
                        *totals.entry(id.clone()).or_default() += amount / count;
                    }
                }
            }
            samples.push(stock);
        }
        let total: f64 = totals.values().sum();
        let requested_mg = limit(total);
        if !requested_mg.is_finite() || requested_mg < 0.0 {
            return Err("invalid absorption mass");
        }
        if total <= 0.0 || requested_mg == 0.0 {
            return Ok(BTreeMap::new());
        }
        let fraction = (requested_mg / total).min(1.0);
        let mut debits = self.spatial.encode(center, radius_px, &positions, samples);
        for d in debits.new_values_mut() {
            for mass in d.natural.values_mut() {
                *mass *= fraction;
            }
            for (_, batch) in &mut d.deposits {
                for mass in batch.values_mut() {
                    *mass *= fraction;
                }
            }
        }
        let absorbed_mg: MatterAmounts = totals
            .into_iter()
            .map(|(id, mass)| (id, mass * fraction))
            .collect();
        // Static records affect static stock only. Withdraw the same fraction of
        // each cloud's overlapping cells separately to avoid replaying it twice.
        let mut removed_any = false;
        for (i, overlap) in overlaps {
            let cloud = &mut self.ejecta[i];
            let removed = fraction * overlap as f64 / cloud.cell_count() as f64;
            for mass in cloud.amounts_mg.values_mut() {
                *mass *= 1.0 - removed;
            }
            cloud.amounts_mg.retain(|_, mass| *mass > 0.0);
            removed_any |= cloud.amounts_mg.is_empty();
        }
        if removed_any {
            self.ejecta.retain(|cloud| !cloud.amounts_mg.is_empty());
            self.clouds = spatial::Clouds::build(&self.ejecta);
        }
        self.push(MatterRecord {
            original_sequence: 0,
            launch: None,
            tick: self.tick,
            center,
            radius_px,
            cell_count: positions.len() as u32,
            absorbed_mg: absorbed_mg.clone(),
            added_mg: BTreeMap::new(),
            removed_fraction: None,
            debits,
            source,
            expires_at_tick: None,
            updated_at_sequence: 0,
            gas_absorbed_ul: BTreeMap::new(),
            gas_added_ul: BTreeMap::new(),
        });
        Ok(absorbed_mg)
    }

    pub fn eject(
        &mut self,
        position: [f64; 2],
        velocity: [f64; 2],
        amounts_mg: MatterAmounts,
        source: MatterSource,
    ) -> Result<(), &'static str> {
        if position
            .iter()
            .chain(velocity.iter())
            .any(|value| !value.is_finite())
            || position
                .iter()
                .any(|value| value.abs() > f64::from(i32::MAX) - 2048.0)
            || amounts_mg.is_empty()
            || amounts_mg
                .values()
                .any(|mass| !mass.is_finite() || *mass <= 0.0)
            || !amounts_mg.values().sum::<f64>().is_finite()
        {
            return Err("invalid ejecta state");
        }
        let cloud = EjectaCloud {
            id: Uuid::new_v4(),
            source: source.clone(),
            x: position[0],
            y: position[1],
            velocity_x: velocity[0],
            velocity_y: velocity[1],
            radius_px: 0.0,
            amounts_mg,
        };
        // The launch is history only; inventory is carried by the moving cloud.
        self.cursor += 1;
        self.records.push(MatterRecord {
            original_sequence: self.cursor,
            launch: Some(LaunchState {
                id: cloud.id,
                position,
                velocity,
            }),
            tick: self.tick,
            center: cloud.center(),
            radius_px: 0,
            cell_count: 1,
            absorbed_mg: BTreeMap::new(),
            added_mg: cloud.amounts_mg.clone(),
            removed_fraction: None,
            debits: Default::default(),
            source: Some(source),
            expires_at_tick: Some(self.tick),
            updated_at_sequence: self.cursor,
            gas_absorbed_ul: BTreeMap::new(),
            gas_added_ul: BTreeMap::new(),
        });
        self.clouds.insert(self.ejecta.len(), &cloud);
        self.ejecta.push(cloud);
        Ok(())
    }

    /// Spread deposited solids/liquids uniformly over the covered cells.
    pub fn deposit(
        &mut self,
        center: MapPosition,
        radius_px: u32,
        amounts: MatterAmounts,
        source: Option<MatterSource>,
    ) -> Result<(), &'static str> {
        if amounts.is_empty()
            || amounts.values().any(|m| !m.is_finite() || *m <= 0.0)
            || !amounts.values().sum::<f64>().is_finite()
        {
            return Err("invalid deposited mass");
        }
        let cell_count = cells(center, radius_px)?.len() as u32;
        self.push(MatterRecord {
            original_sequence: 0,
            launch: None,
            tick: self.tick,
            center,
            radius_px,
            cell_count,
            absorbed_mg: BTreeMap::new(),
            added_mg: amounts,
            removed_fraction: None,
            debits: Default::default(),
            source,
            expires_at_tick: None,
            updated_at_sequence: 0,
            gas_absorbed_ul: BTreeMap::new(),
            gas_added_ul: BTreeMap::new(),
        });
        Ok(())
    }

    pub fn record_gas_exchange(
        &mut self,
        position: MapPosition,
        source: MatterSource,
        absorbed_ul: BTreeMap<ElementId, u64>,
        added_ul: BTreeMap<ElementId, u64>,
    ) {
        if absorbed_ul
            .values()
            .chain(added_ul.values())
            .all(|&amount| amount == 0)
        {
            return;
        }
        self.cursor += 1;
        self.records.push(MatterRecord {
            original_sequence: self.cursor,
            launch: None,
            tick: self.tick,
            center: position,
            radius_px: 0,
            cell_count: 1,
            absorbed_mg: BTreeMap::new(),
            added_mg: BTreeMap::new(),
            removed_fraction: None,
            debits: Default::default(),
            source: Some(source),
            expires_at_tick: Some(self.tick),
            updated_at_sequence: self.cursor,
            gas_absorbed_ul: absorbed_ul,
            gas_added_ul: added_ul,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{WorldGeneratorEditor, create_default_terrain_registry};

    fn flat(terrain: &str) -> World {
        WorldGeneratorEditor::new(&create_default_terrain_registry().unwrap(), terrain)
            .unwrap()
            .build()
    }
    fn total(amounts: &MatterAmounts) -> f64 {
        amounts.values().sum()
    }
    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    fn source() -> MatterSource {
        MatterSource {
            organism_id: Uuid::new_v4(),
            component_id: Uuid::new_v4(),
        }
    }

    #[test]
    fn batch_and_cloud_index_match_full_scan_after_motion_absorption_and_reload() {
        let world = flat("grassland");
        let mut matter = WorldMatter::default();
        let p = MapPosition { x: -16, y: 16 };
        let mass = || [(ElementId::new("water").unwrap(), 5.)].into();
        matter.deposit(p, 4, mass(), None).unwrap();
        matter.absorb(&world, p, 2, 1., None).unwrap();
        for (x, v) in [(-17., 1.), (-14., -2.), (-40., 23.), (10000., 0.)] {
            matter.eject([x, 16.], [v, 0.], mass(), source()).unwrap();
        }
        for step in 0..8 {
            if step == 3 {
                matter = serde_json::from_slice(&serde_json::to_vec(&matter).unwrap()).unwrap();
            }
            let mut expected = MatterAmounts::new();
            for point in cells(p, 15).unwrap() {
                let mut at = matter.stock(&world, point).totals();
                for cloud in &matter.ejecta {
                    if cloud.contains(point) {
                        for (id, m) in &cloud.amounts_mg {
                            *at.entry(id.clone()).or_default() += m / cloud.cell_count() as f64;
                        }
                    }
                }
                assert_eq!(matter.at(&world, point), at);
                for (k, m) in at {
                    *expected.entry(k).or_default() += m;
                }
            }
            assert_eq!(matter.area(&world, p, 15).unwrap().total_mg, expected);
            assert_eq!(
                matter.sync(p, 15, None).unwrap().ejecta.len(),
                matter
                    .ejecta
                    .iter()
                    .filter(|c| {
                        let a = c.center();
                        (a.x - p.x).pow(2) + (a.y - p.y).pow(2) <= (15 + c.radius() as i32).pow(2)
                    })
                    .count()
            );
            if step == 4 {
                let before = matter.area(&world, p, 15).unwrap().total_mg;
                // Absorption sums separate batches; area queries sum totals per cell.
                let taken = matter.absorb(&world, p, 15, 1e8, None).unwrap();
                assert_eq!(taken.len(), before.len());
                for (id, mass) in before {
                    close(taken[&id], mass);
                }
                assert_eq!(matter.ejecta.len(), 1);
                assert_eq!(
                    matter
                        .sync(MapPosition { x: 10000, y: 16 }, 2, None)
                        .unwrap()
                        .ejecta
                        .len(),
                    1
                );
            }
            matter.advance_tick();
        }
    }

    #[test]
    fn ejecta_accepts_fast_finite_velocity_only() {
        let mut matter = WorldMatter::default();
        let mass = || [(ElementId::new("water").unwrap(), 1.0)].into();
        for speed in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                matter
                    .eject([0.0; 2], [speed, 0.0], mass(), source())
                    .is_err()
            );
        }
        matter
            .eject([0.0; 2], [20000.0, -20000.0], mass(), source())
            .unwrap();
        assert_eq!(matter.records.len(), 1);
        assert_eq!(matter.ejecta[0].velocity_x, 20000.0);
        matter.advance_tick();
        assert!(matter.ejecta[0].x > 10000.0 && matter.ejecta[0].y < -10000.0);
    }

    #[test]
    fn batched_clouds_preserve_order_and_match_individual_steps() {
        let mut matter = WorldMatter::default();
        let water = ElementId::new("water").unwrap();
        for i in 0..2051 {
            matter.eject(
                [i as f64 - 1000.0, 0.0],
                [i as f64 % 40.0, -1.0],
                [(water.clone(), if i % 7 == 0 { 1e-7 } else { 10.0 })].into(),
                source(),
            ).unwrap();
        }
        let mut expected = Vec::new();
        for chunk in matter.ejecta.chunks(512) {
            let mut single = WorldMatter::default();
            single.ejecta = chunk.to_vec();
            single.advance_tick();
            expected.extend(single.ejecta);
        }
        matter.advance_tick();
        assert_eq!(matter.ejecta, expected);
    }

    #[test]
    fn ejecta_drifts_slows_diffuses_and_disappears_without_static_duplicates() {
        let world = flat("shallow_water");
        let water = ElementId::new("water").unwrap();
        let mut matter = WorldMatter::default();
        matter
            .eject(
                [0.0, 0.0],
                [40.0, 0.0],
                [(water.clone(), 100.0)].into(),
                source(),
            )
            .unwrap();
        close(matter.at(&world, MapPosition::default())[&water], 100.0);
        assert!(matter.active_records.is_empty());
        assert_eq!(
            matter.history(0, 100).unwrap().records[0].record.added_mg[&water],
            100.0
        );
        matter.advance_tick();
        let cloud = &matter.ejecta[0];
        assert!(cloud.x > 20.0 && cloud.x < 40.0);
        assert!(cloud.velocity_x > 0.0 && cloud.velocity_x < 40.0);
        assert!(cloud.radius_px > 0.0);
        assert!(matter.at(&world, MapPosition::default()).is_empty());
        let sum: f64 = cells(cloud.center(), cloud.radius())
            .unwrap()
            .into_iter()
            .map(|position| total(&matter.at(&world, position)))
            .sum();
        close(sum, 90.0);
        let mut restored: WorldMatter =
            serde_json::from_value(serde_json::to_value(&matter).unwrap()).unwrap();
        assert_eq!(restored, matter);
        for _ in 0..12 {
            matter.advance_tick();
            restored.advance_tick();
        }
        assert_eq!(restored, matter);
        assert_eq!(matter.ejecta[0].velocity_x, 0.0);
        let stopped_x = matter.ejecta[0].x;
        matter.advance_tick();
        assert_eq!(matter.ejecta[0].x, stopped_x);
        for _ in 0..200 {
            matter.advance_tick();
        }
        assert!(matter.ejecta.is_empty());
        assert!(
            matter
                .area(&world, MapPosition { x: 50, y: 0 }, 64)
                .unwrap()
                .total_mg
                .is_empty()
        );
        assert_eq!(matter.records.len(), 1);
    }

    #[test]
    fn absorption_shares_static_and_moving_stock_without_creating_mass() {
        let world = flat("shallow_water");
        let water = ElementId::new("water").unwrap();
        let mut matter = WorldMatter::default();
        let center = MapPosition::default();
        matter
            .deposit(center, 0, [(water.clone(), 100.0)].into(), None)
            .unwrap();
        matter
            .eject(
                [0.0, 0.0],
                [0.0, 0.0],
                [(water.clone(), 100.0)].into(),
                source(),
            )
            .unwrap();
        close(
            matter.absorb(&world, center, 0, 50.0, None).unwrap()[&water],
            50.0,
        );
        close(matter.ejecta[0].amounts_mg[&water], 75.0);
        close(matter.at(&world, center)[&water], 150.0);
        matter.advance_tick();
        let before = matter.area(&world, center, 5).unwrap().total_mg[&water];
        close(
            matter.absorb(&world, center, 0, 10.0, None).unwrap()[&water],
            10.0,
        );
        close(
            before - matter.area(&world, center, 5).unwrap().total_mg[&water],
            10.0,
        );
        let restored: WorldMatter =
            serde_json::from_value(serde_json::to_value(&matter).unwrap()).unwrap();
        assert_eq!(restored, matter);
        close(
            matter.absorb(&world, center, 5, 1000.0, None).unwrap()[&water],
            before - 10.0,
        );
        assert!(matter.ejecta.is_empty());
        assert!(matter.area(&world, center, 5).unwrap().total_mg.is_empty());
    }

    #[test]
    fn ejecta_sync_is_a_snapshot_even_without_new_history_and_legacy_saves_load() {
        let mut matter: WorldMatter =
            serde_json::from_value(serde_json::json!({ "tick": 0, "records": [] })).unwrap();
        assert!(matter.ejecta.is_empty());
        let water = ElementId::new("water").unwrap();
        matter
            .eject([0.0, 0.0], [40.0, 0.0], [(water, 100.0)].into(), source())
            .unwrap();
        let first = matter.sync(MapPosition::default(), 0, None).unwrap();
        assert_eq!(first.ejecta.len(), 1);
        matter.advance_tick();
        let left = matter
            .sync(MapPosition::default(), 0, Some(first.cursor))
            .unwrap();
        assert!(left.ejecta.is_empty());
        let entered = matter
            .sync(matter.ejecta[0].center(), 0, Some(first.cursor))
            .unwrap();
        assert_eq!(entered.ejecta.len(), 1);
        assert_eq!(entered.cursor, first.cursor);
        assert!(entered.records.is_empty());
        assert_eq!(entered.ejecta[0].id, first.ejecta[0].id);
    }

    #[test]
    fn fertility_boundaries_and_default_composition() {
        for (nutrients, capacity) in [
            (0, 0.4),
            (20, 0.4),
            (21, 1.0),
            (80, 1.0),
            (81, 2.0),
            (100, 2.0),
        ] {
            assert_eq!(
                grass_capacity_mg(GroundProperties {
                    nutrients,
                    ..Default::default()
                }),
                capacity
            );
        }
        let world = flat("grassland");
        let area = world
            .matter
            .area(&world, MapPosition::default(), 5)
            .unwrap();
        assert_eq!(area.cell_count, 81);
        close(total(&area.total_mg), 32.4);
        close(total(&area.average_mg_per_cell), 0.4);
        close(
            area.average_mg_per_cell[&ElementId::new("cellulose").unwrap()],
            0.24,
        );
        let empty = flat("wasteland");
        assert!(empty.matter.at(&empty, MapPosition::default()).is_empty());
    }

    #[test]
    fn depleted_grass_recovers_fixed_capacity_fraction_and_stops_at_full() {
        let world = flat("grassland");
        let mut matter = WorldMatter::default();
        close(
            total(
                &matter
                    .absorb(&world, MapPosition::default(), 0, 0.4, None)
                    .unwrap(),
            ),
            0.4,
        );
        matter.advance_tick();
        close(total(&matter.at(&world, MapPosition::default())), 0.00004);
        matter.tick = 5000;
        close(total(&matter.at(&world, MapPosition::default())), 0.2);
        matter.tick = 10000;
        close(total(&matter.at(&world, MapPosition::default())), 0.4);
        matter.tick = 20000;
        close(total(&matter.at(&world, MapPosition::default())), 0.4);
    }

    #[test]
    fn depleted_cell_stays_empty_during_overlapping_absorption_in_the_same_tick() {
        let world = flat("grassland");
        let center = MapPosition::default();
        let mut matter = WorldMatter::default();
        close(
            total(&matter.absorb(&world, center, 0, 0.4, None).unwrap()),
            0.4,
        );
        assert!(matter.at(&world, center).is_empty());
        close(
            total(&matter.absorb(&world, center, 1, 1.0, None).unwrap()),
            1.0,
        );
        assert!(matter.at(&world, center).is_empty());
        close(
            total(&matter.area(&world, center, 1).unwrap().total_mg),
            0.6,
        );
        close(
            total(&matter.absorb(&world, center, 1, 100.0, None).unwrap()),
            0.6,
        );
        assert!(matter.area(&world, center, 1).unwrap().total_mg.is_empty());
        assert!(
            matter
                .absorb(&world, center, 1, 1.0, None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn deposit_on_depleted_cell_restores_nutrients_only_for_elapsed_ticks() {
        let world = flat("grassland");
        let center = MapPosition::default();
        let water = ElementId::new("water").unwrap();
        let mut matter = WorldMatter::default();
        matter.absorb(&world, center, 0, 0.4, None).unwrap();
        matter
            .deposit(center, 0, [(water.clone(), 1.0)].into(), None)
            .unwrap();
        assert_eq!(matter.at(&world, center), [(water.clone(), 1.0)].into());
        let mut restored: WorldMatter =
            serde_json::from_slice(&serde_json::to_vec(&matter).unwrap()).unwrap();
        assert_eq!(restored.at(&world, center), matter.at(&world, center));
        restored.advance_tick();
        let amounts = restored.at(&world, center);
        close(amounts[&water], 0.999);
        for (id, mass) in baseline(&world, center) {
            close(amounts[&id], mass * 0.0001);
        }
        close(total(&amounts), 0.99904);
    }

    #[test]
    fn excess_decays_exponentially_until_the_restoration_threshold() {
        let world = flat("wasteland");
        let mut matter = WorldMatter::default();
        matter
            .deposit(
                MapPosition::default(),
                0,
                [(ElementId::new("water").unwrap(), 10.0)].into(),
                None,
            )
            .unwrap();
        matter.advance_tick();
        close(total(&matter.at(&world, MapPosition::default())), 9.99);
        matter.tick = 10000;
        let remaining = total(&matter.at(&world, MapPosition::default()));
        close(remaining, 10.0 * 0.999_f64.powi(10000));
        assert!(remaining > 0.0);
        assert!(matter.at(&world, MapPosition { x: 1, y: 0 }).is_empty());
        matter.tick = matter.records[0].expires_at_tick.unwrap();
        assert!(matter.at(&world, MapPosition::default()).is_empty());
        matter.advance_tick();
        assert!(matter.active_records.is_empty());
        assert_eq!(matter.records.len(), 1);
    }

    #[test]
    fn overlapping_records_conserve_mass_and_survive_serialization() {
        let world = flat("grassland");
        let mut matter = WorldMatter::default();
        let first = MapPosition::default();
        let second = MapPosition { x: 2, y: 0 };
        let positions: Vec<_> = cells(first, 7).unwrap();
        let before: f64 = positions
            .iter()
            .map(|&p| total(&matter.at(&world, p)))
            .sum();
        close(
            total(&matter.absorb(&world, first, 5, 10.0, None).unwrap()),
            10.0,
        );
        close(
            total(&matter.absorb(&world, second, 5, 10.0, None).unwrap()),
            10.0,
        );
        let after: f64 = positions
            .iter()
            .map(|&p| total(&matter.at(&world, p)))
            .sum();
        close(before - after, 20.0);
        let restored: WorldMatter =
            serde_json::from_slice(&serde_json::to_vec(&matter).unwrap()).unwrap();
        assert_eq!(restored, matter);
        for position in positions {
            assert_eq!(restored.at(&world, position), matter.at(&world, position));
        }
        let mut value = serde_json::to_value(&world).unwrap();
        value.as_object_mut().unwrap().remove("matter");
        let legacy: World = serde_json::from_value(value).unwrap();
        assert_eq!(legacy, world);
        assert!(matter.absorb(&world, first, 5, f64::NAN, None).is_err());
        assert!(matter.area(&world, first, 65).is_err());
    }

    #[test]
    fn restored_history_is_retained_but_no_longer_queried_after_restart() {
        let world = flat("grassland");
        let center = MapPosition::default();
        let mut matter = WorldMatter::default();
        let source = MatterSource {
            organism_id: Uuid::new_v4(),
            component_id: Uuid::new_v4(),
        };
        matter
            .absorb(&world, center, 0, 0.4, Some(source.clone()))
            .unwrap();
        let deadline = matter.records[0].expires_at_tick.unwrap();
        matter.tick = deadline - 1;
        matter.advance_tick();
        assert!(matter.active_records.is_empty());
        assert_eq!(matter.at(&world, center), baseline(&world, center));
        assert_eq!(matter.records[0].source, Some(source));
        let saved = serde_json::to_value(&matter).unwrap();
        assert!(saved.get("active_records").is_none());
        let mut restored: WorldMatter = serde_json::from_value(saved).unwrap();
        assert_eq!(restored, matter);
        restored.absorb(&world, center, 0, 0.2, None).unwrap();
        close(total(&restored.at(&world, center)), 0.2);
        assert_eq!(restored.active_records, vec![1]);
        assert_eq!(restored.records.len(), 2);
    }

    #[test]
    fn overlap_chains_leave_earlier_records_unchanged() {
        let world = flat("grassland");
        let mut matter = WorldMatter::default();
        let first = MapPosition::default();
        let second = MapPosition { x: 2, y: 0 };
        let third = MapPosition { x: 4, y: 0 };
        matter.absorb(&world, first, 1, 1.0, None).unwrap();
        let initial = matter.sync(first, 5, None).unwrap();
        assert!(initial.reset);
        assert_eq!(initial.records.len(), 1);
        let old_deadline = matter.records[0].expires_at_tick.unwrap();
        matter.tick = 900;
        matter.absorb(&world, second, 1, 1.0, None).unwrap();
        matter.tick = 950;
        matter.absorb(&world, third, 1, 1.0, None).unwrap();
        let deadline = matter.records[2].expires_at_tick.unwrap();
        assert_eq!(old_deadline, 10000);
        assert_eq!(deadline, 10950);
        assert_eq!(matter.records[0], initial.records[0].record);
        let delta = matter.sync(first, 5, Some(initial.cursor)).unwrap();
        assert!(!delta.reset);
        assert_eq!(
            delta.records.iter().map(|u| u.sequence).collect::<Vec<_>>(),
            [2, 3]
        );
        assert!(
            matter
                .sync(first, 5, Some(delta.cursor))
                .unwrap()
                .records
                .is_empty()
        );
        matter.tick = old_deadline;
        assert!(total(&matter.at(&world, third)) < 0.4);
        matter.tick = deadline;
        matter.advance_tick();
        assert!(matter.active_records.is_empty());
        for position in cells(first, 6).unwrap() {
            assert_eq!(matter.at(&world, position), baseline(&world, position));
        }
    }

    #[test]
    fn distant_records_expire_independently_and_history_is_paginated() {
        let world = flat("grassland");
        let mut matter = WorldMatter::default();
        let first = MapPosition::default();
        matter.absorb(&world, first, 0, 1.0, None).unwrap();
        matter.tick = 900;
        matter
            .absorb(&world, MapPosition { x: 10, y: 0 }, 0, 1.0, None)
            .unwrap();
        matter.tick = matter.records[0].expires_at_tick.unwrap();
        matter.advance_tick();
        assert_eq!(matter.active_records, vec![1]);
        assert!(matter.sync(first, 0, None).unwrap().records.is_empty());
        let page = matter.history(0, 1).unwrap();
        assert!(page.has_more);
        assert_eq!(page.records[0].sequence, 1);
        let page = matter.history(page.cursor, 1).unwrap();
        assert!(!page.has_more);
        assert_eq!(page.records[0].sequence, 2);
        assert!(matter.history(3, 1).is_err());
        assert!(matter.history(0, 201).is_err());
        assert!(matter.sync(first, 65, None).is_err());
        assert!(matter.sync(first, 0, Some(3)).is_err());
    }

    #[test]
    fn legacy_records_migrate_and_gas_history_never_enters_the_active_index() {
        let world = flat("grassland");
        let center = MapPosition::default();
        let mut original = WorldMatter::default();
        original.absorb(&world, center, 0, 1.0, None).unwrap();
        let mut saved = serde_json::to_value(&original).unwrap();
        for record in saved["records"].as_array_mut().unwrap() {
            for key in [
                "expires_at_tick",
                "updated_at_sequence",
                "source",
                "gas_absorbed_ul",
                "gas_added_ul",
            ] {
                record.as_object_mut().unwrap().remove(key);
            }
        }
        let mut restored: WorldMatter = serde_json::from_value(saved).unwrap();
        assert_eq!(restored.at(&world, center), original.at(&world, center));
        restored.record_gas_exchange(
            center,
            MatterSource {
                organism_id: Uuid::new_v4(),
                component_id: Uuid::new_v4(),
            },
            [(ElementId::new("oxygen").unwrap(), 100)].into(),
            BTreeMap::new(),
        );
        assert_eq!(restored.at(&world, center), original.at(&world, center));
        assert_eq!(restored.active_records, vec![0]);
        assert_eq!(restored.history(0, 100).unwrap().records.len(), 2);
        assert_eq!(restored.sync(center, 0, None).unwrap().records.len(), 1);
    }

    #[test]
    fn mixed_independent_debits_survive_restart_until_recovery() {
        let world = flat("grassland");
        let center = MapPosition::default();
        let mut matter = WorldMatter::default();
        matter.absorb(&world, center, 2, 10.0, None).unwrap();
        matter.tick = 700;
        matter
            .deposit(
                MapPosition { x: 2, y: 0 },
                1,
                [
                    (ElementId::new("water").unwrap(), 3.0),
                    (ElementId::new("cellulose").unwrap(), 20.0),
                ]
                .into(),
                None,
            )
            .unwrap();
        matter.tick = 900;
        matter
            .absorb(&world, MapPosition { x: 1, y: 0 }, 2, 7.0, None)
            .unwrap();
        for tick in [900, 1001, 10000, 10901, 30000] {
            matter.tick = tick;
            matter.advance_tick();
            let restored: WorldMatter =
                serde_json::from_slice(&serde_json::to_vec(&matter).unwrap()).unwrap();
            for position in cells(center, 4).unwrap() {
                let amounts = matter.at(&world, position);
                assert_eq!(restored.at(&world, position), amounts);
                if tick >= 10901 {
                    for (id, mass) in baseline(&world, position) {
                        assert!(amounts[&id] >= mass - 1e-12);
                    }
                }
            }
        }
        assert!(matter.active_records.is_empty());
        assert_eq!(matter.records.len(), 3);
    }

    #[test]
    fn each_natural_withdrawal_recovers_its_own_mass() {
        let world = flat("grassland");
        let p = MapPosition::default();
        let mut m = WorldMatter::default();
        m.absorb(&world, p, 0, 0.4, None).unwrap();
        let a = m.records[0].clone();
        m.tick = 5000;
        m.absorb(&world, p, 0, 0.1, None).unwrap();
        assert_eq!(a, m.records[0]);
        for (tick, expected) in [(5000, 0.1), (7500, 0.225), (10000, 0.35), (15000, 0.4)] {
            m.tick = tick;
            close(total(&m.at(&world, p)), expected);
        }
    }
    #[test]
    fn consumed_deposit_does_not_regrow_or_reduce_later_deposits() {
        let world = flat("wasteland");
        let p = MapPosition::default();
        let water = ElementId::new("water").unwrap();
        let mut m = WorldMatter::default();
        m.deposit(p, 0, [(water.clone(), 10.)].into(), None)
            .unwrap();
        m.tick = 100;
        m.absorb(&world, p, 0, 20., None).unwrap();
        m.tick = 1200;
        close(total(&m.at(&world, p)), 0.);
        m.deposit(p, 0, [(water, 5.)].into(), None).unwrap();
        close(total(&m.at(&world, p)), 5.);
    }

    #[test]
    fn old_fraction_is_read_but_new_debits_never_extend_it() {
        let world = flat("grassland");
        let p = MapPosition::default();
        let mut m = WorldMatter::default();
        m.absorb(&world, p, 0, 0.2, None).unwrap();
        let mut saved = serde_json::to_value(m).unwrap();
        let r = &mut saved["records"][0];
        assert!(r.get("removed_fraction").is_none());
        r.as_object_mut().unwrap().remove("debits");
        r["removed_fraction"] = serde_json::json!(0.5);
        let mut migrated: WorldMatter = serde_json::from_value(saved).unwrap();
        migrated.tick = 2500;
        close(total(&migrated.at(&world, p)), 0.3);
        let previous = migrated.records[0].clone();
        migrated.absorb(&world, p, 0, 0.2, None).unwrap();
        assert_eq!(migrated.records[0], previous);
        migrated.tick = 10000;
        close(total(&migrated.at(&world, p)), 0.35);
    }

    #[test]
    fn identical_cells_share_one_value_without_filling_a_depleted_hole() {
        let world = flat("grassland");
        let p = MapPosition::default();
        let mut m = WorldMatter::default();
        m.absorb(&world, p, 0, 0.4, None).unwrap();
        m.absorb(&world, p, 5, 16., None).unwrap();
        assert_eq!(m.records[1].debits.values().count(), 1);
        m.tick = 5000;
        close(total(&m.at(&world, p)), 0.2);
        close(total(&m.at(&world, MapPosition { x: 1, y: 0 })), 0.3);
    }
}

// Fine tiles index stock only; journal buckets remain the persistence and sync unit.
mod spatial {
    //! Fine-grained, derived lookup for stock reads. The durable ledger remains authoritative.
    //! An event owns its cuts by value: retiring the cutter must not change a later withdrawal.
    use super::*;
    use std::{collections::BTreeSet, sync::Arc};

    type Tile = (i32, i32);
    const SIDE: i32 = 16;
    fn tile(p: MapPosition) -> Tile {
        (p.x.div_euclid(SIDE), p.y.div_euclid(SIDE))
    }

    #[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
    pub(super) struct Disk {
        p: MapPosition,
        r: u32,
    }
    impl Disk {
        fn contains(self, p: MapPosition) -> bool {
            let x = self.p.x.abs_diff(p.x);
            let y = self.p.y.abs_diff(p.y);
            x <= self.r && y <= self.r && x * x + y * y <= self.r * self.r
        }
        fn tiles(self) -> impl Iterator<Item = Tile> {
            let r = self.r as i32;
            let range = move |x: i32| {
                x.saturating_sub(r).div_euclid(SIDE)..=x.saturating_add(r).div_euclid(SIDE)
            };
            range(self.p.x).flat_map(move |x| range(self.p.y).map(move |y| (x, y)))
        }
    }

    #[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
    pub(super) struct Mask {
        origin: MapPosition,
        width: u32,
        height: u32,
        bits: Box<[u8]>,
        run: usize,
    }
    impl Mask {
        fn new(run: usize, points: Vec<MapPosition>) -> Self {
            let x = points.iter().map(|p| p.x).min().unwrap();
            let y = points.iter().map(|p| p.y).min().unwrap();
            let width = points.iter().map(|p| p.x.abs_diff(x)).max().unwrap() + 1;
            let height = points.iter().map(|p| p.y.abs_diff(y)).max().unwrap() + 1;
            let mut bits = vec![0u8; (width * height).div_ceil(8) as usize];
            for p in points {
                let i = p.y.abs_diff(y) * width + p.x.abs_diff(x);
                bits[(i / 8) as usize] |= 1 << (i % 8);
            }
            Self {
                origin: MapPosition { x, y },
                width,
                height,
                bits: bits.into_boxed_slice(),
                run,
            }
        }
        fn contains(&self, p: MapPosition) -> bool {
            let x = p.x.wrapping_sub(self.origin.x) as u32;
            let y = p.y.wrapping_sub(self.origin.y) as u32;
            if x >= self.width || y >= self.height {
                return false;
            }
            let i = y * self.width + x;
            self.bits[(i / 8) as usize] & (1 << (i % 8)) != 0
        }
    }

    // A, A∩B, A−B and, with a third disk, the four possible B/C membership classes.
    // Entries refer to the event-local palette. No links to other frames or buckets.
    #[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub(super) enum Coverage {
        Disk(Option<usize>),
        Geometry {
            cuts: Vec<Disk>,
            runs: [Option<usize>; 4],
        },
        Cropped(Vec<Mask>),
    }
    fn class(cuts: &[Disk], p: MapPosition) -> usize {
        cuts.iter()
            .enumerate()
            .fold(0, |v, (i, c)| v | ((c.contains(p) as usize) << i))
    }
    // The old array remains readable. A versioned object cannot be mistaken for
    // a missing debit by an old server. Both replay paths and live sync use this type.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(untagged)]
    pub(super) enum Debits {
        Legacy(Vec<LegacyRun>),
        Stamp {
            stamp_v1: Coverage,
            values: Vec<Debit>,
        },
    }
    pub(super) fn read_debits<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Debits, D::Error> {
        let debits = Debits::deserialize(de)?;
        if let Debits::Stamp { stamp_v1, values } = &debits {
            let bound = 2 * MAX_RADIUS_PX + 1;
            let valid = match stamp_v1 {
                Coverage::Disk(i) => *i == Some(0) && values.len() == 1,
                Coverage::Geometry { cuts, runs } => {
                    (1..=2).contains(&cuts.len())
                        && cuts.iter().all(|c| c.r <= MAX_RADIUS_PX)
                        && runs.iter().flatten().all(|&i| i < values.len())
                }
                Coverage::Cropped(masks) => {
                    masks.len() == values.len()
                        && masks.iter().enumerate().all(|(i, m)| {
                            m.run == i
                                && (1..=bound).contains(&m.width)
                                && (1..=bound).contains(&m.height)
                                && m.bits.len() == (m.width * m.height).div_ceil(8) as usize
                        })
                }
            };
            if !valid || values.is_empty() {
                return Err(serde::de::Error::custom("invalid matter stamp"));
            }
        }
        Ok(debits)
    }
    impl Default for Debits {
        fn default() -> Self {
            Self::Legacy(vec![])
        }
    }
    impl Debits {
        pub(super) fn is_empty(&self) -> bool {
            matches!(self, Self::Legacy(v) if v.is_empty())
        }
        pub(super) fn values(&self) -> impl Iterator<Item = &Debit> {
            let (old, new): (&[LegacyRun], &[Debit]) = match self {
                Self::Legacy(v) => (v, &[]),
                Self::Stamp { values, .. } => (&[], values),
            };
            old.iter().map(|r| &r.value).chain(new)
        }
        pub(super) fn new_values_mut(&mut self) -> &mut [Debit] {
            match self {
                Self::Stamp { values, .. } => values,
                Self::Legacy(_) => &mut [],
            }
        }
        fn at(&self, r: &MatterRecord, p: MapPosition) -> Option<&Debit> {
            match self {
                Self::Legacy(v) => {
                    let k = offset(r.center, r.radius_px, p);
                    let i = v.partition_point(|d| d.end < k);
                    v.get(i).filter(|d| d.start <= k).map(|d| &d.value)
                }
                Self::Stamp { stamp_v1, values } => values.get(stamp_v1.run(p)?),
            }
        }
        #[cfg(test)]
        fn shape(&self) -> &Coverage {
            let Self::Stamp { stamp_v1, .. } = self else {
                panic!("expected stamp")
            };
            stamp_v1
        }
    }

    impl Index {
        pub(super) fn encode(
            &self,
            center: MapPosition,
            radius_px: u32,
            positions: &[MapPosition],
            samples: Vec<Stock>,
        ) -> Debits {
            // Assign one value per distinct combination of actual masses and deposit
            // deadlines. The empty class is explicit, never a debit of zero stock.
            let mut ids = BTreeMap::new();
            let mut values = vec![];
            let mut groups: Vec<Vec<MapPosition>> = vec![];
            let mut mapping = Vec::with_capacity(positions.len());
            for (&p, stock) in positions.iter().zip(&samples) {
                if stock.natural.is_empty() && stock.deposits.is_empty() {
                    mapping.push(None);
                    continue;
                }
                let mut key: Vec<_> = stock
                    .natural
                    .iter()
                    .map(|(id, m)| (None, id, m.to_bits()))
                    .collect();
                for (end, batch) in &stock.deposits {
                    key.extend(batch.iter().map(|(id, m)| (Some(*end), id, m.to_bits())));
                }
                let i = *ids.entry(key).or_insert_with(|| {
                    let i = values.len();
                    values.push(Debit {
                        natural: stock.natural.clone(),
                        deposits: stock
                            .deposits
                            .iter()
                            .map(|(&t, b)| (t, b.clone()))
                            .collect(),
                    });
                    groups.push(vec![]);
                    i
                });
                groups[i].push(p);
                mapping.push(Some(i));
            }
            if values.is_empty() {
                return Debits::default();
            }
            let stamp_v1 = if groups[0].len() == positions.len() {
                Coverage::Disk(Some(0))
            } else {
                let cuts = self.cutters(Disk {
                    p: center,
                    r: radius_px,
                });
                let mut classes = [None; 4];
                let exact = positions
                    .iter()
                    .zip(mapping)
                    .all(|(&p, run)| *classes[class(&cuts, p)].get_or_insert(run) == run);
                if exact {
                    Coverage::Geometry {
                        cuts,
                        runs: classes.map(Option::flatten),
                    }
                } else {
                    Coverage::Cropped(
                        groups
                            .into_iter()
                            .enumerate()
                            .map(|(i, p)| Mask::new(i, p))
                            .collect(),
                    )
                }
            };
            Debits::Stamp { stamp_v1, values }
        }
    }
    impl Coverage {
        fn run(&self, p: MapPosition) -> Option<usize> {
            match self {
                Self::Disk(i) => *i,
                Self::Geometry { cuts, runs } => runs[class(cuts, p)],
                Self::Cropped(ms) => ms.iter().find(|m| m.contains(p)).map(|m| m.run),
            }
        }
    }
    #[derive(Debug, PartialEq)]
    struct Stamp {
        disk: Disk,
        seq: u64,
        end: u64,
    }

    #[derive(Clone, Default, Debug, PartialEq)]
    struct Bucket {
        stamps: Vec<Arc<Stamp>>,
        next: u64,
    }

    #[derive(Clone, Default, Debug, PartialEq)]
    pub(super) struct Index {
        tiles: BTreeMap<Tile, Arc<Bucket>>,
        expiry: BTreeSet<(u64, Tile)>,
        fallback: bool,
    }
    impl Index {
        fn cutters(&self, disk: Disk) -> Vec<Disk> {
            let mut cuts = vec![];
            {
                // Cutter choice only affects compression, never correctness. Verify every
                // in-circle point before accepting a geometry table, including empty holes.
                'find: for k in disk.tiles() {
                    let Some(b) = self.tiles.get(&k) else {
                        continue;
                    };
                    for s in b.stamps.iter().rev() {
                        let c = s.disk;
                        if c != disk
                            && !cuts.contains(&c)
                            && (Disk {
                                p: c.p,
                                r: c.r + disk.r,
                            })
                            .contains(disk.p)
                        {
                            cuts.push(c);
                            if cuts.len() == 2 {
                                break 'find;
                            }
                        }
                    }
                }
            }

            cuts
        }
        pub(super) fn insert(&mut self, r: &MatterRecord) {
            let Some(end) = r.expires_at_tick else { return };
            if self.fallback {
                return;
            }
            if r.radius_px > MAX_RADIUS_PX {
                self.fallback = true;
                return;
            }
            let disk = Disk {
                p: r.center,
                r: r.radius_px,
            };
            let stamp = Arc::new(Stamp {
                disk,
                seq: r.original_sequence,
                end,
            });
            for k in disk.tiles() {
                let b = Arc::make_mut(self.tiles.entry(k).or_default());
                if b.stamps.is_empty() || end < b.next {
                    self.expiry.remove(&(b.next, k));
                    b.next = end;
                    self.expiry.insert((end, k));
                }
                b.stamps.push(stamp.clone());
            }
        }
        pub(super) fn expire(&mut self, tick: u64) {
            while let Some(&(end, k)) = self.expiry.first() {
                if end > tick {
                    break;
                }
                self.expiry.pop_first();
                let b = Arc::make_mut(self.tiles.get_mut(&k).unwrap());
                b.stamps.retain(|s| s.end > tick);
                if let Some(next) = b.stamps.iter().map(|s| s.end).min() {
                    b.next = next;
                    self.expiry.insert((next, k));
                } else {
                    self.tiles.remove(&k);
                }
            }
        }
    }

    // Index bounds into every covered tile, then check the exact circle.
    #[derive(Clone, Default, Debug, PartialEq)]
    pub(super) struct Clouds(BTreeMap<Tile, Vec<usize>>);
    impl Clouds {
        pub(super) fn build(clouds: &[EjectaCloud]) -> Self {
            let mut result = Self::default();
            for (i, c) in clouds.iter().enumerate() {
                result.insert(i, c)
            }
            result
        }
        pub(super) fn insert(&mut self, i: usize, c: &EjectaCloud) {
            let disk = Disk {
                p: c.center(),
                r: c.radius().min(MAX_RADIUS_PX),
            };
            for k in disk.tiles() {
                self.0.entry(k).or_default().push(i)
            }
        }
        pub(super) fn at(&self, p: MapPosition) -> &[usize] {
            self.0.get(&tile(p)).map(Vec::as_slice).unwrap_or_default()
        }
        pub(super) fn region(&self, p: MapPosition, r: u32) -> BTreeSet<usize> {
            (Disk { p, r })
                .tiles()
                .filter_map(|k| self.0.get(&k))
                .flatten()
                .copied()
                .collect()
        }
    }

    // Resolve the ledger references once per visited tile, not once per point.
    pub(super) struct Batch<'a> {
        matter: &'a WorldMatter,
        tiles: BTreeMap<Tile, Vec<(Disk, &'a MatterRecord)>>,
    }
    impl<'a> Batch<'a> {
        pub(super) fn new(matter: &'a WorldMatter) -> Self {
            Self {
                matter,
                tiles: BTreeMap::new(),
            }
        }
        pub(super) fn entries(
            &mut self,
            p: MapPosition,
        ) -> Vec<(&'a MatterRecord, Option<&'a Debit>)> {
            let m = self.matter;
            if m.spatial.fallback {
                return m.stock_entries(p);
            }
            let k = tile(p);
            self.tiles
                .entry(k)
                .or_insert_with(|| {
                    let Some(bucket) = m.spatial.tiles.get(&k) else {
                        return vec![];
                    };
                    bucket
                        .stamps
                        .iter()
                        .map(|s| (s.disk, m.resolve(s)))
                        .collect()
                })
                .iter()
                .filter(|(disk, _)| disk.contains(p))
                .map(|&(_, r)| (r, r.debits.at(r, p)))
                .collect()
        }
    }

    impl WorldMatter {
        fn resolve(&self, s: &Stamp) -> &MatterRecord {
            let records = if let Some(active) = &self.buckets {
                active.buckets[&active::key(s.disk.p)].as_slice()
            } else {
                &self.records
            };
            let i = records
                .binary_search_by_key(&s.seq, |r| r.original_sequence)
                .expect("active stamp has a ledger record");
            &records[i]
        }
        pub(super) fn rebuild_spatial(&mut self) {
            let mut index = Index::default();
            let mut records: Vec<_> = if let Some(active) = &self.buckets {
                active.buckets.values().flat_map(|b| b.iter()).collect()
            } else {
                self.active_records
                    .iter()
                    .map(|&i| &self.records[i])
                    .collect()
            };
            if self.buckets.is_none()
                && !self
                    .records
                    .windows(2)
                    .all(|w| w[0].original_sequence < w[1].original_sequence)
            {
                index.fallback = true;
            }
            records.sort_unstable_by_key(|r| r.original_sequence);
            for r in records {
                index.insert(r)
            }
            self.spatial = index;
        }

        pub(super) fn stock_entries(&self, p: MapPosition) -> Vec<(&MatterRecord, Option<&Debit>)> {
            if self.spatial.fallback {
                return self
                    .nearby_records(p, 0)
                    .into_iter()
                    .map(|r| (r, r.debits.at(r, p)))
                    .collect();
            }
            let Some(b) = self.spatial.tiles.get(&tile(p)) else {
                return vec![];
            };
            b.stamps
                .iter()
                .filter(|s| s.disk.contains(p))
                .map(|s| {
                    let r = self.resolve(s);
                    (r, r.debits.at(r, p))
                })
                .collect()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::domain::{WorldGeneratorEditor, create_default_terrain_registry};

        fn world() -> World {
            WorldGeneratorEditor::new(&create_default_terrain_registry().unwrap(), "grassland")
                .unwrap()
                .build()
        }

        fn check(m: &WorldMatter, w: &World, p: MapPosition, r: u32) {
            assert!(!m.spatial.fallback);
            let mut old = m.clone();
            old.spatial.fallback = true;
            for point in cells(p, r).unwrap() {
                assert_eq!(m.at(w, point), old.at(w, point), "{point:?}");
            }
        }

        #[test]
        fn simple_cut_survives_cutter_expiry_and_index_rebuild() {
            let w = world();
            let mut m = WorldMatter::default();
            let p = MapPosition { x: -1, y: -16 };
            m.absorb(&w, p, 2, 3., None).unwrap();
            m.advance_tick();
            let q = MapPosition { x: 1, y: -16 };
            m.absorb(&w, q, 3, 5., None).unwrap();
            assert!(matches!(
                m.records[0].debits.shape(),
                Coverage::Disk(Some(0))
            ));
            assert!(matches!(
                m.records[1].debits.shape(),
                Coverage::Geometry { .. }
            ));
            check(&m, &w, q, 6);
            let before = m.clone();
            m.tick = RECOVERY - 1;
            m.advance_tick();
            assert_eq!(m.spatial.tiles[&tile(q)].stamps.len(), 1);
            assert_eq!(before.spatial.tiles[&tile(q)].stamps.len(), 2);
            check(&m, &w, q, 6);
            let mut rebuilt = m.clone();
            rebuilt.rebuild_spatial();
            for z in cells(q, 6).unwrap() {
                assert_eq!(m.at(&w, z), rebuilt.at(&w, z))
            }
            m.advance_tick();
            assert!(m.spatial.tiles.is_empty() && m.spatial.expiry.is_empty());
        }

        #[test]
        fn complex_holes_use_cropped_masks_and_do_not_pay_twice() {
            let w = world();
            let mut m = WorldMatter::default();
            let p = MapPosition { x: -16, y: 16 };
            for x in [-19, -16, -13] {
                m.absorb(&w, MapPosition { x, y: 16 }, 0, 100., None)
                    .unwrap();
            }
            m.absorb(&w, p, 5, 1., None).unwrap();
            let last = m.records.last().unwrap().debits.shape();
            let Coverage::Cropped(masks) = last else {
                panic!("expected irregular coverage")
            };
            assert!(!masks.is_empty());
            assert!(last.run(p).is_none());
            assert!(last.run(MapPosition { x: -15, y: 16 }).is_some());
            check(&m, &w, p, 8);
            let one = Mask::new(0, vec![p]);
            assert_eq!((one.width, one.height, one.bits.len()), (1, 1, 1));
            assert!(one.contains(p) && !one.contains(MapPosition { x: -15, y: 16 }));
        }

        #[test]
        fn mixed_batches_negative_tiles_and_restart_match_ledger() {
            let w = world();
            let mut m = WorldMatter::default();
            let mut old = WorldMatter::default();
            old.spatial.fallback = true;
            let center = MapPosition { x: -1000, y: -16 };
            for k in 0..40 {
                let p = MapPosition {
                    x: center.x + (k * 7) % 13 - 6,
                    y: center.y + (k * 11) % 17 - 8,
                };
                if k % 5 == 0 {
                    for v in [&mut m, &mut old] {
                        v.deposit(p, 3, [(ElementId::new("water").unwrap(), 4.)].into(), None)
                            .unwrap();
                    }
                }
                assert_eq!(
                    m.absorb(&w, p, 5, 7., None).unwrap(),
                    old.absorb(&w, p, 5, 7., None).unwrap()
                );
                m.advance_tick();
                old.advance_tick();
            }
            // Without an index there are no cutter hints: the same cells may
            // be encoded as masks instead of geometry. Compare their contents.
            assert_eq!(m.records.len(), old.records.len());
            for (a, b) in m.records.iter().zip(&old.records) {
                for p in cells(a.center, a.radius_px).unwrap() {
                    assert_eq!(a.debits.at(a, p), b.debits.at(b, p));
                }
            }
            check(&m, &w, center, 16);
            let data = serde_json::to_value(&m).unwrap();
            assert!(data.get("spatial").is_none());
            let loaded: WorldMatter = serde_json::from_value(data).unwrap();
            assert_eq!(loaded.records, m.records);
            check(&loaded, &w, center, 16);
        }

        #[test]
        fn legacy_run_and_new_stamps_coexist_and_reject_bad_indices() {
            let w = world();
            let mut m = WorldMatter::default();
            let p = MapPosition::default();
            m.absorb(&w, p, 0, 0.2, None).unwrap();
            let mut data = serde_json::to_value(&m).unwrap();
            let debits = &mut data["records"][0]["debits"];
            assert_eq!(debits["stamp_v1"]["disk"], 0);
            let mut legacy = debits["values"][0].clone();
            legacy["start"] = 0.into();
            legacy["end"] = 0.into();
            *debits = serde_json::json!([legacy]);
            let mut loaded: WorldMatter = serde_json::from_value(data).unwrap();
            assert_eq!(loaded.at(&w, p), m.at(&w, p));
            loaded.absorb(&w, p, 1, 0.3, None).unwrap();
            let mut data = serde_json::to_value(&loaded).unwrap();
            assert!(data["records"][0]["debits"].is_array());
            assert!(data["records"][1]["debits"]["stamp_v1"]["geometry"].is_object());
            data["records"][1]["debits"]["stamp_v1"]["geometry"]["runs"][0] = 999.into();
            assert!(serde_json::from_value::<WorldMatter>(data).is_err());
        }

        #[test]
        fn max_radius_across_tiles_at_world_edge() {
            let w = world();
            let mut m = WorldMatter::default();
            let p = MapPosition {
                x: i32::MAX,
                y: i32::MIN,
            };
            m.deposit(
                p,
                MAX_RADIUS_PX,
                [(ElementId::new("water").unwrap(), 4.)].into(),
                None,
            )
            .unwrap();
            for dx in [0, 1, 15, 16, 32, 63, 64, 65] {
                let q = MapPosition {
                    x: p.x - dx,
                    y: p.y,
                };
                assert_eq!(m.stock_entries(q).len(), usize::from(dx <= 64));
            }
            check(
                &m,
                &w,
                MapPosition {
                    x: p.x - 64,
                    y: p.y,
                },
                2,
            );
        }
    }
}
