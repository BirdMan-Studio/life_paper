use super::*;
use std::{collections::BTreeSet, sync::Arc};

pub(super) type Key = (i64, i64);
const SIZE: i64 = 1000;
pub(super) fn key(p: MapPosition) -> Key {
    (
        i64::from(p.x).div_euclid(SIZE),
        i64::from(p.y).div_euclid(SIZE),
    )
}
fn nearby(p: MapPosition, r: u32) -> impl Iterator<Item = Key> {
    let d = i64::from(r) + i64::from(MAX_RADIUS_PX);
    let range =
        move |v: i32| (i64::from(v) - d).div_euclid(SIZE)..=(i64::from(v) + d).div_euclid(SIZE);
    range(p.x).flat_map(move |x| range(p.y).map(move |y| (x, y)))
}

#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Active {
    pub(super) buckets: BTreeMap<Key, Arc<Vec<MatterRecord>>>,
    pub(super) dirty: BTreeSet<Key>,
    expiry: BTreeSet<(u64, Key)>,
    deadlines: BTreeMap<Key, u64>,
}
impl Active {
    pub(super) fn reschedule(&mut self, k: Key) {
        if let Some(old) = self.deadlines.remove(&k) {
            self.expiry.remove(&(old, k));
        }
        if let Some(end) = self
            .buckets
            .get(&k)
            .and_then(|b| b.iter().filter_map(|r| r.expires_at_tick).min())
        {
            self.expiry.insert((end, k));
            self.deadlines.insert(k, end);
        }
    }
    pub(super) fn expire(&mut self, tick: u64) {
        while let Some(&(end, k)) = self.expiry.first() {
            if end > tick {
                break;
            }
            let b = Arc::make_mut(self.buckets.get_mut(&k).unwrap());
            b.retain(|r| r.expires_at_tick.is_some_and(|t| t > tick));
            if b.is_empty() {
                self.buckets.remove(&k);
            }
            self.dirty.insert(k);
            self.reschedule(k);
        }
    }
    pub(super) fn region(&self, p: MapPosition, r: u32) -> Vec<&MatterRecord> {
        let mut records: Vec<_> = nearby(p, r)
            .filter_map(|k| self.buckets.get(&k))
            .flat_map(|b| b.iter())
            .filter(|a| intersects_region(a, p, r))
            .collect();
        records.sort_unstable_by_key(|a| a.original_sequence);
        records
    }
    pub(super) fn push(&mut self, record: &MatterRecord) {
        let k = key(record.center);
        Arc::make_mut(self.buckets.entry(k).or_default()).push(record.clone());
        self.dirty.insert(k);
        let end = record.expires_at_tick.unwrap();
        if self.deadlines.get(&k).is_none_or(|&old| end < old) {
            if let Some(old) = self.deadlines.insert(k, end) {
                self.expiry.remove(&(old, k));
            }
            self.expiry.insert((end, k));
        }
    }
}
