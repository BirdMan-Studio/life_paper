use super::*;
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::{
    fs::OpenOptions,
    io::{Seek, SeekFrom},
};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

#[cfg(test)]
const PERIOD: u64 = 10_000;
#[cfg(test)]
const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Journal {
    #[serde(skip)]
    root: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    segments: Vec<Segment>,
    #[serde(default)]
    unified: bool,
    #[serde(default)]
    active: Option<Manifest>,
    tick_start_cursor: u64,
    checkpoint: Option<(u64, u64)>, // tick, sequence
}

// Storage location is not part of simulated state.
impl PartialEq for Journal {
    fn eq(&self, other: &Self) -> bool {
        self.segments == other.segments
            && self.checkpoint == other.checkpoint
            && self.tick_start_cursor == other.tick_start_cursor
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Segment {
    first_tick: u64,
    first: u64,
    last: u64,
    bytes: u64,
}
impl Segment {
    fn path(&self, root: &Path) -> PathBuf {
        root.join("history").join(format!("{:020}.log", self.first))
    }
}

#[derive(Serialize, Deserialize)]
struct Batch<T> {
    tick: u64,
    first_sequence: u64,
    events: T,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "inconsistent matter journal")
}
#[cfg(test)]
fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let data = serde_json::to_vec(value)?;
    let mut frame = format!("{:x} ", Sha256::digest(&data)).into_bytes();
    frame.extend(data);
    frame.push(b'\n');
    Ok(frame)
}
fn decode<T: serde::de::DeserializeOwned>(frame: &[u8]) -> io::Result<T> {
    let frame = frame.strip_suffix(b"\n").ok_or_else(invalid)?;
    let body = frame.get(65..).ok_or_else(invalid)?;
    if frame[64] != b' ' || frame[..64] != *format!("{:x}", Sha256::digest(body)).as_bytes() {
        return Err(invalid());
    }
    Ok(serde_json::from_slice(body)?)
}
impl Journal {
    fn last(&self) -> u64 {
        self.segments.last().map_or(0, |s| s.last)
    }
    // Fixture writer for legacy, pre-unification files only.
    #[cfg(test)]
    fn append(&mut self, events: &[MatterRecord]) -> io::Result<()> {
        let tick = events[0].tick;
        let first = self.last() + 1;
        let data = encode(&Batch {
            tick,
            first_sequence: first,
            events,
        })?;
        if self.segments.last().is_none_or(|s| {
            (tick.saturating_sub(1) / PERIOD != s.first_tick.saturating_sub(1) / PERIOD)
                || s.bytes + data.len() as u64 > MAX_BYTES
        }) {
            self.segments.push(Segment {
                first_tick: tick,
                first,
                last: first - 1,
                bytes: 0,
            });
        }
        let s = self.segments.last_mut().unwrap();
        let mut file = OpenOptions::new()
            .write(true)
            .create(s.bytes == 0)
            .truncate(false)
            .open(s.path(&self.root))?;
        // A failed snapshot may have left an uncommitted suffix. Never overwrite a committed byte.
        if file.metadata()?.len() < s.bytes {
            return Err(invalid());
        }
        file.set_len(s.bytes)?;
        file.seek(SeekFrom::Start(s.bytes))?;
        file.write_all(&data)?;
        file.sync_all()?;
        s.bytes += data.len() as u64;
        s.last += events.len() as u64;
        Ok(())
    }
    fn checkpoint_path(&self, tick: u64) -> PathBuf {
        self.root
            .join("checkpoints")
            .join(format!("{tick:020}.bin"))
    }

    // Read only committed bytes, including when a newer tick is being staged.
    fn visit(
        &self,
        after: u64,
        end: u64,
        mut visit: impl FnMut(MatterRecord) -> io::Result<()>,
    ) -> io::Result<()> {
        if after == end {
            return Ok(());
        }
        let mut next = after + 1;
        for s in self
            .segments
            .iter()
            .filter(|s| s.last > after && s.first <= end)
        {
            let file = File::open(s.path(&self.root))?;
            let mut reader = BufReader::new(file.take(s.bytes));
            let mut expected = s.first;
            let mut line = Vec::new();
            while expected <= s.last {
                line.clear();
                reader.read_until(b'\n', &mut line)?;
                let batch: Batch<Vec<MatterRecord>> = decode(&line)?;
                if batch.first_sequence != expected || batch.events.is_empty() {
                    return Err(invalid());
                }
                for event in batch.events {
                    if event.tick != batch.tick
                        || event.original_sequence != expected
                        || expected > s.last
                    {
                        return Err(invalid());
                    }
                    if expected > after {
                        if expected != next {
                            return Err(invalid());
                        }
                        visit(event)?;
                        if next == end {
                            return Ok(());
                        }
                        next += 1;
                    }
                    expected += 1;
                }
            }
        }
        if next <= end {
            return Err(invalid());
        }
        Ok(())
    }
    pub(super) fn history(
        &self,
        tick: u64,
        cursor: u64,
        after: u64,
        limit: u32,
    ) -> io::Result<MatterHistory> {
        let mut records = Vec::new();
        let legacy_end = self.last().min(after.saturating_add(limit as u64));
        if after < legacy_end {
            self.visit(after, legacy_end, |record| {
                records.push(MatterUpdate {
                    sequence: record.original_sequence,
                    record,
                });
                Ok(())
            })?;
        }
        let start = after.max(legacy_end);
        if self.unified && start < cursor && records.len() < limit as usize {
            let replay = self.root.with_file_name("replay");
            for record in crate::game::replay::matter_events(
                &replay,
                start,
                cursor,
                limit as usize - records.len(),
            )? {
                records.push(MatterUpdate {
                    sequence: record.original_sequence,
                    record,
                });
            }
        }
        let mut end = records.last().map_or(after, |r| r.sequence);
        if records.len() < limit as usize {
            end = cursor;
        }
        Ok(MatterHistory {
            tick,
            cursor: end,
            has_more: end < cursor,
            records,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    entries: Vec<BucketFile>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct BucketFile {
    key: active::Key,
    version: Uuid,
    earliest: u64,
    latest: u64,
    digest: String,
}
impl BucketFile {
    fn path(&self, root: &Path) -> PathBuf {
        root.join("active")
            .join(format!("{}_{}", self.key.0, self.key.1))
            .join(format!("{}.dat", self.version))
    }
}
fn bounds(records: &[MatterRecord]) -> io::Result<(u64, u64)> {
    if records.is_empty() {
        return Err(invalid());
    }
    let mut range = (u64::MAX, 0);
    for record in records {
        let end = record.expires_at_tick.ok_or_else(invalid)?;
        range = (range.0.min(end), range.1.max(end));
    }
    Ok(range)
}
impl Manifest {
    fn load(&self, root: &Path, tick: u64, cursor: u64) -> io::Result<active::Active> {
        if self.version != 1 {
            return Err(invalid());
        }
        let mut active = active::Active::default();
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.entries {
            let k = entry.key;
            if entry.latest <= tick {
                active.dirty.insert(k);
                continue;
            }
            let path = entry.path(root);
            let bytes = fs::read(&path)
                .map_err(|e| io::Error::new(e.kind(), format!("active bucket {k:?}: {e}")))?;
            if format!("{:x}", Sha256::digest(&bytes)) != entry.digest {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("checksum mismatch for active bucket {k:?}"),
                ));
            }
            let mut records: Vec<MatterRecord> = serde_json::from_slice(&bytes)?;
            if bounds(&records)? != (entry.earliest, entry.latest)
                || active.buckets.contains_key(&k)
            {
                return Err(invalid());
            }
            let mut last = 0;
            for r in &records {
                if active::key(r.center) != k
                    || r.radius_px > MAX_RADIUS_PX
                    || r.cell_count == 0
                    || r.tick > tick
                    || r.original_sequence <= last
                    || r.original_sequence > cursor
                    || r.updated_at_sequence > cursor
                    || !seen.insert(r.original_sequence)
                {
                    return Err(invalid());
                }
                last = r.original_sequence;
            }
            if entry.earliest <= tick {
                records.retain(|r| r.expires_at_tick.is_some_and(|end| end > tick));
                active.dirty.insert(k);
            }
            active.buckets.insert(k, records.into());
            active.reschedule(k);
        }
        Ok(active)
    }
    fn flush(&mut self, root: &Path, active: &mut active::Active) -> io::Result<()> {
        if active.dirty.is_empty() {
            return Ok(());
        }
        self.entries.retain(|f| !active.dirty.contains(&f.key));
        for &key in &active.dirty {
            let Some(bucket) = active.buckets.get(&key) else {
                continue;
            };
            let bytes = serde_json::to_vec(bucket.as_ref())?;
            let (earliest, latest) = bounds(bucket)?;
            let entry = BucketFile {
                key,
                earliest,
                latest,
                version: Uuid::new_v4(),
                digest: format!("{:x}", Sha256::digest(&bytes)),
            };
            let path = entry.path(root);
            fs::create_dir_all(path.parent().unwrap())?;
            let mut file = File::create_new(path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            self.entries.push(entry);
        }
        self.entries.sort_unstable_by_key(|e| e.key);
        active.dirty.clear();
        Ok(())
    }
}

impl WorldMatter {
    // Readers hold their own in-memory bucket Arcs. No frame references a bucket file.
    pub(in crate::domain::world) fn retire_replaced(&self, previous: &Self) {
        let Some(old) = previous.journal.as_ref().and_then(|j| j.active.as_ref()) else {
            return;
        };
        let Some(journal) = &self.journal else { return };
        let Some(current) = &journal.active else {
            return;
        };
        for entry in &old.entries {
            if current
                .entries
                .binary_search_by_key(&entry.key, |e| e.key)
                .is_ok_and(|i| current.entries[i].version == entry.version)
            {
                continue;
            }
            let path = entry.path(&journal.root);
            if let Err(error) = fs::remove_file(&path) {
                tracing::warn!(%error,"obsolete matter bucket retained");
            }
        }
    }

    pub(in crate::domain::world) fn serialize_snapshot<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        if let Some(journal) = &self.journal {
            #[derive(Serialize)]
            struct Snapshot<'a> {
                tick: u64,
                cursor: u64,
                journal: &'a Journal,
                records: &'a [MatterRecord],
                ejecta: &'a [EjectaCloud],
            }
            Snapshot {
                tick: self.tick,
                cursor: self.cursor,
                journal,
                records: &[],
                ejecta: &self.ejecta,
            }
            .serialize(serializer)
        } else {
            self.serialize(serializer)
        }
    }

    pub(crate) fn event_cursor(&self) -> u64 {
        self.cursor
    }

    pub(crate) fn replay_base(&self) -> Option<Vec<&MatterRecord>> {
        let mut records: Vec<_> = self
            .buckets
            .as_ref()?
            .buckets
            .values()
            .flat_map(|b| b.iter())
            .collect();
        records.sort_unstable_by_key(|r| r.original_sequence);
        Some(records)
    }

    // Staged events are kept until the frame is durably written, never in world.json.
    pub(crate) fn finish_frame(&mut self) {
        self.records = Vec::new();
    }

    pub(crate) fn serialize_frame<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let Some(journal) = &self.journal else {
            return self.serialize(serializer);
        };
        #[derive(Serialize)]
        struct Frame<'a> {
            tick: u64,
            after: u64,
            cursor: u64,
            retention_per_tick: f64,
            withdrawal_recovery_ticks: u64,
            restored_epsilon_mg: f64,
            events: &'a [MatterRecord],
            ejecta: &'a [EjectaCloud],
        }
        Frame {
            tick: self.tick,
            after: journal.tick_start_cursor,
            cursor: self.cursor,
            retention_per_tick: super::RETENTION_PER_TICK,
            withdrawal_recovery_ticks: super::RECOVERY,
            restored_epsilon_mg: super::RESTORED_EPSILON_MG,
            events: &self.records,
            ejecta: &self.ejecta,
        }
        .serialize(serializer)
    }

    fn compact(&mut self) {
        self.records
            .retain(|r| r.expires_at_tick.is_some_and(|t| t > self.tick));
        self.active_records = (0..self.records.len()).collect();
        self.rebuild_spatial();
        self.committed_len = self.records.len();
    }

    // Called on the unpublished next world. world.json is the sole commit point.
    pub(crate) fn stage_active(&mut self, root: &Path) -> io::Result<()> {
        let mut journal = self.journal.take().unwrap_or_default();
        journal.root = root.to_owned();
        journal.unified = true;
        fs::create_dir_all(root.join("active"))?;
        journal.tick_start_cursor = self
            .cursor
            .checked_sub((self.records.len() - self.committed_len) as u64)
            .ok_or_else(invalid)?;
        if journal.last() > journal.tick_start_cursor {
            return Err(invalid());
        }
        // Inline and checkpoint worlds enter the bucket format once, at the next commit.
        if self.buckets.is_none() {
            let mut active = active::Active::default();
            for r in self
                .records
                .iter()
                .cloned()
                .filter(|r| r.expires_at_tick.is_some_and(|end| end > self.tick))
            {
                let k = active::key(r.center);
                std::sync::Arc::make_mut(active.buckets.entry(k).or_default()).push(r);
                active.dirty.insert(k);
            }
            for k in active.dirty.clone() {
                active.reschedule(k);
            }
            self.buckets = Some(active);
        }
        self.records.drain(..self.committed_len);
        self.active_records = Vec::new();
        self.committed_len = 0;
        let manifest = journal.active.get_or_insert_with(|| Manifest {
            version: 1,
            entries: vec![],
        });
        manifest.flush(root, self.buckets.as_mut().unwrap())?;
        journal.checkpoint = None;
        self.journal = Some(journal);
        Ok(())
    }

    pub(in crate::domain::world) fn restore_history(&mut self, root: &Path) -> io::Result<()> {
        let Some(mut journal) = self.journal.take() else {
            return Ok(());
        };
        journal.root = root.to_owned();
        let (tick, cursor) = (self.tick, self.cursor);
        if !self.records.is_empty()
            || journal.last() > cursor
            || (!journal.unified && journal.last() != cursor)
            || (journal.unified && journal.active.is_none())
        {
            return Err(invalid());
        }
        if let Some(manifest) = &journal.active {
            self.buckets = Some(manifest.load(root, tick, cursor)?);
            self.rebuild_spatial();
            self.journal = Some(journal);
            return Ok(());
        }
        // Only old, pre-bucket saves require replay from a checkpoint.
        let mut last = 0;
        for s in &journal.segments {
            if s.first != last + 1
                || s.last < s.first
                || fs::metadata(s.path(root))?.len() < s.bytes
            {
                return Err(invalid());
            }
            last = s.last;
        }
        self.cursor = 0;
        self.tick = 0;
        if let Some((at, seq)) = journal.checkpoint {
            let cp: Batch<Vec<MatterRecord>> = decode(&fs::read(journal.checkpoint_path(at))?)?;
            if cp.tick != at || cp.first_sequence != seq || at > tick || seq > cursor {
                return Err(invalid());
            }
            self.tick = at;
            self.cursor = seq;
            self.records = cp.events;
            self.compact();
        }
        journal.visit(self.cursor, cursor, |record| {
            if record.tick < self.tick || record.tick > tick {
                return Err(invalid());
            }
            self.tick = record.tick;
            // Gas and ejecta launches are history only. Moving clouds are already in the snapshot.
            if record.expires_at_tick.is_some_and(|end| end > record.tick) {
                self.push(record);
            } else {
                self.cursor += 1;
            }
            Ok(())
        })?;
        self.tick = tick;
        self.compact();
        self.journal = Some(journal);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Build old journal fixtures to verify readers remain compatible without
    // making production worlds write two histories.
    impl WorldMatter {
        fn stage_history(&mut self, root: &Path) -> io::Result<()> {
            let mut legacy = self.journal.clone().unwrap_or_default();
            legacy.root = root.to_owned();
            fs::create_dir_all(root.join("history"))?;
            for events in self.records[self.committed_len..].chunk_by(|a, b| a.tick == b.tick) {
                legacy.append(events)?;
            }
            self.stage_active(root)?;
            self.finish_frame();
            let j = self.journal.as_mut().unwrap();
            j.segments = legacy.segments;
            j.unified = false;
            Ok(())
        }
    }
    struct Store(PathBuf);
    impl Store {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("matter-journal-{}", Uuid::new_v4())))
        }
        fn restart(&self, m: &WorldMatter) -> io::Result<WorldMatter> {
            #[derive(Serialize)]
            struct Disk<'a>(
                #[serde(serialize_with = "WorldMatter::serialize_snapshot")] &'a WorldMatter,
            );
            let value = serde_json::to_value(Disk(m))?;
            assert_eq!(value["records"], serde_json::json!([]));
            let mut loaded: WorldMatter = serde_json::from_value(value)?;
            loaded.restore_history(&self.0)?;
            Ok(loaded)
        }
    }
    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn mass() -> MatterAmounts {
        [(ElementId::new("water").unwrap(), 2.0)].into()
    }
    fn deposit(m: &mut WorldMatter) {
        m.deposit(MapPosition::default(), 1, mass(), None).unwrap();
    }
    fn entries(m: &WorldMatter) -> &[BucketFile] {
        &m.journal.as_ref().unwrap().active.as_ref().unwrap().entries
    }

    #[test]
    fn negative_boundary_chain_and_dirty_only_writes() {
        let store = Store::new();
        let mut m = WorldMatter::default();
        m.advance_tick();
        let p = |x| MapPosition { x, y: -1 };
        for x in [-3, -1, 2000] {
            m.deposit(p(x), 1, mass(), None).unwrap();
        }
        m.stage_history(&store.0).unwrap();
        assert_eq!(
            entries(&m).iter().map(|e| e.key).collect::<Vec<_>>(),
            [(-1, -1), (2, -1)]
        );
        let old = m.clone();
        m.advance_tick();
        m.stage_history(&store.0).unwrap();
        assert_eq!(entries(&old), entries(&m));
        m.advance_tick();
        m.deposit(p(1), 1, mass(), None).unwrap();
        m.stage_history(&store.0).unwrap();
        assert_eq!(entries(&old)[0].version, entries(&m)[0].version);
        assert_eq!(entries(&old)[1], entries(&m)[2]);
        assert!(std::sync::Arc::ptr_eq(
            &old.buckets.as_ref().unwrap().buckets[&(2, -1)],
            &m.buckets.as_ref().unwrap().buckets[&(2, -1)]
        ));
        let restored = store.restart(&m).unwrap();
        let ids = |x, r| {
            restored
                .sync(p(x), r, Some(3))
                .unwrap()
                .records
                .into_iter()
                .map(|u| u.sequence)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0, 0), [4]);
        assert_eq!(ids(0, 5), [4]);
        assert_eq!(store.restart(&old).unwrap(), old);
        m.retire_replaced(&old);
        assert!(entries(&old)[0].path(&store.0).exists());
        assert_eq!(store.restart(&m).unwrap(), m);
    }

    #[test]
    fn startup_uses_only_active_files_and_expiry_removes_last_bucket() {
        let store = Store::new();
        let mut m = WorldMatter::default();
        m.advance_tick();
        deposit(&mut m);
        m.stage_history(&store.0).unwrap();
        fs::rename(store.0.join("history"), store.0.join("offline")).unwrap();
        let mut restored = store.restart(&m).unwrap();
        assert_eq!(restored, m);
        assert!(restored.history(0, 1).is_err());
        restored.tick = entries(&m)[0].latest - 1;
        restored.advance_tick();
        restored.stage_history(&store.0).unwrap();
        assert!(entries(&restored).is_empty());
        assert_eq!(store.restart(&restored).unwrap(), restored);
        fs::write(entries(&m)[0].path(&store.0), b"broken").unwrap();
        assert!(store.restart(&m).is_err());
    }

    #[test]
    fn legacy_checkpoint_replays_tail_once_then_switches_to_active() {
        let store = Store::new();
        let mut m = WorldMatter::default();
        m.advance_tick();
        deposit(&mut m);
        m.stage_history(&store.0).unwrap();
        let cp = encode(&Batch {
            tick: 1,
            first_sequence: 1,
            events: m.nearby_records(MapPosition::default(), 1),
        })
        .unwrap();
        m.advance_tick();
        deposit(&mut m);
        m.stage_history(&store.0).unwrap();
        let expected = m
            .nearby_records(MapPosition::default(), 1)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let j = m.journal.as_mut().unwrap();
        j.active = None;
        j.checkpoint = Some((1, 1));
        fs::create_dir_all(store.0.join("checkpoints")).unwrap();
        fs::write(j.checkpoint_path(1), cp).unwrap();
        let mut migrated = store.restart(&m).unwrap();
        assert_eq!(migrated.records, expected);
        migrated.advance_tick();
        migrated.stage_history(&store.0).unwrap();
        assert_eq!(migrated.history(0, 10).unwrap().records.len(), 2);
        assert!(migrated.journal.as_ref().unwrap().checkpoint.is_none());
        assert_eq!(store.restart(&migrated).unwrap(), migrated);
    }
    #[test]
    fn tick_batches_survive_rotation_buckets_and_pagination() {
        let store = Store::new();
        let mut m = WorldMatter::default();
        m.tick = PERIOD;
        deposit(&mut m);
        m.eject(
            [1.25, 2.5],
            [3., 4.],
            mass(),
            MatterSource {
                organism_id: Uuid::new_v4(),
                component_id: Uuid::new_v4(),
            },
        )
        .unwrap();
        m.stage_history(&store.0).unwrap();
        assert_eq!(m.nearby_records(MapPosition::default(), 0).len(), 1);
        let path = m.journal.as_ref().unwrap().segments[0].path(&store.0);
        let bytes = fs::read(&path).unwrap();
        let frame: Batch<Vec<MatterRecord>> = decode(&bytes).unwrap();
        assert_eq!(frame.events.len(), 2);
        assert_eq!(frame.events[1].launch.as_ref().unwrap().id, m.ejecta[0].id);
        m.advance_tick();
        deposit(&mut m);
        m.stage_history(&store.0).unwrap();
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(m.journal.as_ref().unwrap().segments.len(), 2);
        let loaded = store.restart(&m).unwrap();
        #[derive(Serialize)]
        struct Frame<'a>(#[serde(serialize_with = "WorldMatter::serialize_frame")] &'a WorldMatter);
        let frame = serde_json::to_value(Frame(&loaded)).unwrap();
        assert_eq!(frame["after"], 2);
        assert_eq!(frame["cursor"], 3);
        assert!(frame.get("records").is_none());
        assert_eq!(loaded, m);
        let page = loaded.history(1, 2).unwrap();
        assert_eq!(page.cursor, 3);
        assert_eq!(page.records[0].sequence, 2);
        let sync = loaded.sync(MapPosition::default(), 1, Some(2)).unwrap();
        assert_eq!(
            sync.records.iter().map(|u| u.sequence).collect::<Vec<_>>(),
            [3]
        );
    }

    #[test]
    fn failed_snapshot_leaves_invisible_tail_and_retry_replaces_it() {
        let store = Store::new();
        let mut m = WorldMatter::default();
        m.advance_tick();
        deposit(&mut m);
        m.stage_history(&store.0).unwrap();
        let mut abandoned = m.clone();
        abandoned.advance_tick();
        deposit(&mut abandoned);
        deposit(&mut abandoned);
        abandoned.stage_history(&store.0).unwrap();
        let mut retry = store.restart(&m).unwrap();
        assert_eq!(retry.history(0, 10).unwrap().records.len(), 1);
        retry.advance_tick();
        deposit(&mut retry);
        retry.stage_history(&store.0).unwrap();
        assert_eq!(store.restart(&retry).unwrap(), retry);
        assert_eq!(m.history(0, 10).unwrap().cursor, 1);
        let seg = &retry.journal.as_ref().unwrap().segments[0];
        let path = seg.path(&store.0);
        assert_eq!(fs::metadata(&path).unwrap().len(), seg.bytes);
        let mut data = fs::read(&path).unwrap();
        data[1] ^= 1;
        fs::write(path, data).unwrap();
        let restored = store.restart(&retry).unwrap();
        assert_eq!(restored, retry);
        assert!(restored.history(0, 10).is_err());
    }

    #[test]
    fn legacy_inline_history_migrates_once_and_expired_events_stay_on_disk() {
        let store = Store::new();
        let mut m = WorldMatter::default();
        deposit(&mut m);
        m.tick = m.records[0].expires_at_tick.unwrap();
        let mut old = serde_json::to_value(m).unwrap();
        old.as_object_mut().unwrap().remove("cursor");
        old["records"][0]
            .as_object_mut()
            .unwrap()
            .remove("original_sequence");
        let mut m: WorldMatter = serde_json::from_value(old).unwrap();
        m.advance_tick();
        deposit(&mut m);
        m.stage_history(&store.0).unwrap();
        let mut m = store.restart(&m).unwrap();
        assert_eq!(m.nearby_records(MapPosition::default(), 0).len(), 1);
        assert_eq!(
            m.nearby_records(MapPosition::default(), 0)[0].original_sequence,
            2
        );
        m.advance_tick();
        m.stage_history(&store.0).unwrap();
        assert_eq!(m.history(0, 10).unwrap().records.len(), 2);
        assert_eq!(store.restart(&m).unwrap(), m);
    }
}
