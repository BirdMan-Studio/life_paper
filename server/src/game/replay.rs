use crate::domain::world::MatterRecord;
use crate::domain::{MapPosition, World, organism::ContainerState, world::WorldMatter};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub const SEGMENT_TICKS: u64 = 100;
const VERSION: u32 = 3;

// Playback data only. Never serialize an AI runtime or program into a public frame.
#[derive(Serialize)]
struct ReplayFrame<'a> {
    schema_version: u32,
    world_id: Uuid,
    tick: u64,
    dt_ms: u32,
    committed_at: DateTime<Utc>,
    scene_ref: String,
    organisms: BTreeMap<Uuid, VisualOrganism<'a>>,
    #[serde(serialize_with = "WorldMatter::serialize_frame")]
    matter: &'a WorldMatter,
    // End-of-tick keyframe for independent segment playback.
    #[serde(skip_serializing_if = "Option::is_none")]
    matter_base_refs: Option<Vec<String>>,
    tutorial: Option<Progress<'a>>,
}

#[derive(Serialize)]
struct VisualOrganism<'a> {
    model_ref: String,
    model_id: Uuid,
    owner_user_id: i64,
    name: &'a str,
    position: &'a MapPosition,
    rotation_mdeg: i32,
    motion: Option<&'a super::dynamics::MotionState>,
    component_states: BTreeMap<Uuid, VisualComponent<'a>>,
}

#[derive(Serialize)]
struct VisualComponent<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    antenna: Option<[f64; 2]>,
    durability: u32,
    energy_mj: u64,
    container: &'a ContainerState,
}

#[derive(Serialize)]
struct Progress<'a> {
    fired_events: &'a BTreeSet<String>,
    completed: bool,
    saw_ejecta: bool,
}

#[derive(Deserialize, Serialize)]
struct ReplayManifest {
    schema_version: u32,
    recording_id: Uuid,
    world_id: Uuid,
    first_tick: u64,
    last_tick: u64,
    segment_ticks: u64,
    // Only this prefix of the current segment is published.
    committed_bytes: u64,
    #[serde(default)]
    event_end: BTreeMap<u64, u64>,
    #[serde(default)]
    definition_last_tick: BTreeMap<String, u64>,
    #[serde(default)]
    baseline_last_tick: BTreeMap<String, u64>,
}

// Stable sequence ranges keep old blocks reusable when a withdrawal expires.
// Each keyframe is independently readable without traversing earlier segments.
fn block_path(root: &Path, key: &str) -> io::Result<PathBuf> {
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::other("invalid matter block reference"));
    }
    Ok(root.join("baselines").join(format!("{key}.json.zst")))
}

fn store_base(
    root: &Path,
    rows: &[&MatterRecord],
    tick: u64,
    last: &mut BTreeMap<String, u64>,
) -> io::Result<Vec<String>> {
    let mut refs = Vec::new();
    if !rows.is_empty() {
        fs::create_dir_all(root.join("baselines"))?;
    }
    // Serialize typed events directly: do not materialize a JSON tree per mask byte.
    let bucket = |v: &&MatterRecord| v.original_sequence / 128;
    for group in rows.chunk_by(|a,b| bucket(a) == bucket(b)) {
        let bytes = serde_json::to_vec(group)?;
        let key = format!("{:x}", Sha256::digest(&bytes));
        let path = block_path(root, &key)?;
        if !path.try_exists()? {
            publish(&path, &zstd::stream::encode_all(bytes.as_slice(), 6)?)?;
        }
        last.insert(key.clone(), tick);
        refs.push(key);
    }
    Ok(refs)
}

fn expand_base(root: &Path, frame: &mut serde_json::Value) -> io::Result<()> {
    let Some(refs) = frame.as_object_mut().and_then(|o| o.remove("matter_base_refs")) else {
        return Ok(());
    };
    let mut rows = Vec::new();
    for key in serde_json::from_value::<Vec<String>>(refs)? {
        let bytes = zstd::decode_all(fs::File::open(block_path(root, &key)?)?)?;
        if format!("{:x}", Sha256::digest(&bytes)) != key {
            return Err(io::Error::other("corrupt matter block"));
        }
        rows.extend(serde_json::from_slice::<Vec<serde_json::Value>>(&bytes)?);
    }
    frame["matter_base"] = serde_json::Value::Array(rows);
    Ok(())
}

fn publish(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    fs::File::create_new(&tmp)
        .and_then(|mut file| {
            file.write_all(data)?;
            file.sync_all()
        })
        .and_then(|_| fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
}

// Immutable, content-addressed definitions let older frames keep their original
// terrain and model even after a configuration change or server restart.
fn definition(
    dir: &Path,
    value: serde_json::Value,
    seen: &mut HashSet<String>,
) -> io::Result<String> {
    let data = serde_json::to_vec(&value)?;
    let key = format!("{:x}", Sha256::digest(&data));
    let path = dir.join(format!("{key}.json"));
    if seen.insert(key.clone()) && !path.try_exists()? {
        publish(&path, &data)?;
    }
    Ok(key)
}

pub fn recording_path(storage_dir: &Path, world_id: Uuid) -> PathBuf {
    storage_dir.join(world_id.to_string()).join("replay")
}

use std::{
    sync::{
        Arc, RwLock,
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread,
    time::Duration,
};
const SWEEP: Duration = Duration::from_secs(60);
// Bounded lock stripes: readers can share a world, while a sweep, append
// or world deletion must wait until its readers have loaded all definitions.
struct ReplayLocks([RwLock<()>; 64]);

impl ReplayLocks {
    fn for_world(&self, id: Uuid) -> &RwLock<()> {
        &self.0[id.as_bytes()[15] as usize % self.0.len()]
    }
}

pub struct Recorder {
    tx: Option<SyncSender<()>>,
    worker: Option<thread::JoinHandle<()>>,
    disk: Arc<ReplayLocks>,
}

impl Recorder {
    pub fn start(storage: PathBuf) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        let disk = Arc::new(ReplayLocks(std::array::from_fn(|_| RwLock::new(()))));
        let guard = disk.clone();
        let worker = thread::Builder::new()
            .name("replay-cleanup".into())
            .spawn(move || {
                loop {
                    if let Err(error) = sweep(&storage, &guard) {
                        tracing::warn!(%error,"replay sweep failed");
                    }
                    if !matches!(rx.recv_timeout(SWEEP), Err(RecvTimeoutError::Timeout)) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            tx: Some(tx),
            worker: Some(worker),
            disk,
        })
    }
    pub fn read_guard(&self, id: Uuid) -> std::sync::RwLockReadGuard<'_, ()> {
        self.disk.for_world(id).read().unwrap()
    }
    pub fn write_guard(&self, id: Uuid) -> std::sync::RwLockWriteGuard<'_, ()> {
        self.disk.for_world(id).write().unwrap()
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}

// A standard Zstd skippable frame with a four-byte application tag.
// Existing readers transparently skip it; published segment paths never change.
const COLD: &[u8; 12] = b"\x50\x2a\x4d\x18\x04\x00\x00\x00LP01";

fn cool_segment(path: &Path, start: u64) -> io::Result<bool> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut header = [0; COLD.len()];
    file.read_exact(&mut header)?;
    if &header == COLD {
        return Ok(false);
    }
    file.rewind()?;
    let plain = zstd::decode_all(file)?;
    if !plain.ends_with(b"\n") {
        return Err(io::Error::other("incomplete replay segment"));
    }
    let mut prev = 0;
    for line in plain.split_inclusive(|b| *b == b'\n') {
        let stamp: Stamp = serde_json::from_slice(line)?;
        if stamp.tick <= prev || stamp.tick < start || stamp.tick - start >= SEGMENT_TICKS {
            return Err(io::Error::other("invalid segment tick order"));
        }
        prev = stamp.tick;
    }
    let mut encoded = COLD.to_vec();
    let mut encoder = zstd::Encoder::new(&mut encoded, 5)?;
    encoder.include_checksum(true)?;
    encoder.write_all(&plain)?;
    encoder.finish()?;
    if zstd::decode_all(encoded.as_slice())? != plain {
        return Err(io::Error::other("replay round trip mismatch"));
    }
    publish(path, &encoded)?;
    Ok(true)
}

// Only segments strictly before the current append target are immutable.
// Hold a read lease during conversion: playback can proceed concurrently;
// release between files so a writer or world deletion can make progress.
fn cool_segments(root: &Path, id: Uuid, disk: &ReplayLocks) -> io::Result<usize> {
    let index: ReplayManifest = {
        let _guard = disk.for_world(id).read().unwrap();
        let data = match fs::read(root.join("manifest.json")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            result => result?,
        };
        serde_json::from_slice(&data)?
    };
    if index.schema_version != VERSION || index.world_id != id || index.segment_ticks != SEGMENT_TICKS {
        return Err(io::Error::other("invalid replay for compaction"));
    }
    let mut count = 0;
    for &start in index.event_end.keys() {
        let end = start.saturating_add(SEGMENT_TICKS - 1);
        if end < index.first_tick || end >= index.last_tick {
            continue;
        }
        let _guard = disk.for_world(id).read().unwrap();
        let path = root.join("segments").join(format!("{start}-{end}.jsonl.zst"));
        count += usize::from(cool_segment(&path, start)?);
    }
    Ok(count)
}

fn sweep(storage: &Path, disk: &ReplayLocks) -> io::Result<()> {
    let cutoff = Utc::now() - chrono::Duration::days(1);
    for item in fs::read_dir(storage)? {
        let item = item?;
        if !item.file_type()?.is_dir() {
            continue;
        }
        let Ok(id) = Uuid::parse_str(&item.file_name().to_string_lossy()) else {
            continue;
        };
        let root = recording_path(storage, id);
        let _lock = disk.for_world(id).write().unwrap();
        if let Err(error) = recover(&root, id) {
            tracing::warn!(%id,%error,"pending replay recovery failed");
            continue;
        }
        if root.join("manifest.json").is_file()
            && let Err(error) = expire(&root, id, cutoff)
        {
            tracing::warn!(%id,%error,"replay expiration failed");
            continue;
        }
        drop(_lock);
        if let Err(error) = cool_segments(&root, id, disk) {
            tracing::warn!(%id,%error,"replay compaction failed");
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Stamp {
    tick: u64,
    committed_at: DateTime<Utc>,
}

// Advance the visible boundary before unlinking complete segments. A partial
// first segment stays intact so byte offsets and in-flight readers remain valid.
fn expire(root: &Path, id: Uuid, cutoff: DateTime<Utc>) -> io::Result<()> {
    use std::io::{BufRead, BufReader, Read};
    let path = root.join("manifest.json");
    let mut index: ReplayManifest = serde_json::from_slice(&fs::read(&path)?)?;
    if index.schema_version != VERSION
        || index.world_id != id
        || index.first_tick == 0
        || index.segment_ticks != SEGMENT_TICKS
    {
        return Err(io::Error::other("invalid replay index"));
    }
    let mut segments = BTreeMap::new();
    for file in fs::read_dir(root.join("segments"))? {
        let file = file?;
        let name = file.file_name();
        let Some(start) = name
            .to_string_lossy()
            .split('-')
            .next()
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        let end = start.saturating_add(SEGMENT_TICKS - 1);
        if name == std::ffi::OsString::from(format!("{start}-{end}.jsonl.zst"))
            && start <= index.last_tick
        {
            segments.insert(end, file.path());
        }
    }
    let mut first = None;
    for (&end, file) in segments.range(index.first_tick..) {
        let limit = if end >= index.last_tick {
            index.committed_bytes
        } else {
            u64::MAX
        };
        for line in BufReader::new(zstd::Decoder::new(fs::File::open(file)?.take(limit))?).lines() {
            let stamp: Stamp = serde_json::from_str(&line?)?;
            if stamp.tick >= index.first_tick && stamp.committed_at >= cutoff {
                first = Some(stamp.tick);
                break;
            }
        }
        if first.is_some() {
            break;
        }
    }
    let Some(first) = first else {
        // Require the last committed segment before expiring a whole recording.
        if segments
            .last_key_value()
            .is_some_and(|(end, _)| *end >= index.last_tick)
        {
            fs::remove_dir_all(root)?;
        }
        return Ok(());
    };
    if first != index.first_tick {
        index.first_tick = first;
        index
            .event_end
            .retain(|start, _| start.saturating_add(SEGMENT_TICKS - 1) >= first);
        let mut obsolete = Vec::new();
        index.definition_last_tick.retain(|hash, last| {
            if *last >= first {
                return true;
            }
            if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                obsolete.push(hash.clone());
            }
            false
        });
        let mut old_blocks = Vec::new();
        index.baseline_last_tick.retain(|hash, last| {
            if *last < first - (first - 1) % SEGMENT_TICKS {
                old_blocks.push(hash.clone());
                return false;
            }
            true
        });
        publish(&path, &serde_json::to_vec_pretty(&index)?)?;
        for hash in old_blocks {
            fs::remove_file(block_path(root, &hash)?)?;
        }
        for hash in obsolete {
            fs::remove_file(root.join("definitions").join(format!("{hash}.json")))?;
        }
    }
    for (_, file) in segments.range(..first) {
        fs::remove_file(file)?;
    }
    Ok(())
}

#[cfg(test)]
pub fn record(storage_dir: &Path, world_id: Uuid, world: &World) -> io::Result<()> {
    record_at(storage_dir, world_id, world, Utc::now())
}
#[cfg(test)]
fn record_at(
    storage_dir: &Path,
    world_id: Uuid,
    world: &World,
    at: DateTime<Utc>,
) -> io::Result<()> {
    stage_at(storage_dir, world_id, world, at)?;
    finish(&recording_path(storage_dir, world_id))
}

fn finish(root: &Path) -> io::Result<()> {
    fs::rename(root.join("pending.json"), root.join("manifest.json"))
}

// The snapshot rename commits both the active state and the staged frame.
// A crash either leaves an invisible suffix or a manifest ready to publish.
pub(crate) fn recover(root: &Path, id: Uuid) -> io::Result<()> {
    let pending = root.join("pending.json");
    if !pending.try_exists()? {
        return Ok(());
    }
    let index: ReplayManifest = serde_json::from_slice(&fs::read(&pending)?)?;
    if index.world_id != id {
        return Err(io::Error::other("pending world mismatch"));
    }
    #[derive(Deserialize)]
    struct Header {
        world: Tick,
    }
    #[derive(Deserialize)]
    struct Tick {
        tick: u64,
    }
    let saved: Header =
        serde_json::from_slice(&fs::read(root.parent().unwrap().join("world.json"))?)?;
    if saved.world.tick == index.last_tick {
        finish(root)
    } else if saved.world.tick < index.last_tick {
        fs::remove_file(pending)
    } else {
        Err(io::Error::other("stale pending recording"))
    }
}

pub(crate) fn stage(storage: &Path, id: Uuid, world: &World) -> io::Result<()> {
    recover(&recording_path(storage, id), id)?;
    stage_at(storage, id, world, Utc::now())
}
pub(crate) fn publish_frame(storage: &Path, id: Uuid) {
    if let Err(error) = finish(&recording_path(storage, id)) {
        tracing::error!(%error,%id,"committed replay pending recovery");
    }
}

fn stage_at(
    storage_dir: &Path,
    world_id: Uuid,
    world: &World,
    at: DateTime<Utc>,
) -> io::Result<()> {
    let tick = world.tick;
    if tick == 0 {
        return Err(io::Error::other("replay starts after the first tick"));
    }
    let root = recording_path(storage_dir, world_id);
    let segments = root.join("segments");
    let defs = root.join("definitions");
    fs::create_dir_all(&segments)?;
    fs::create_dir_all(&defs)?;
    let index = root.join("manifest.json");
    let mut manifest: ReplayManifest = match fs::read(&index) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => ReplayManifest {
            schema_version: VERSION,
            recording_id: world_id,
            world_id,
            definition_last_tick: BTreeMap::new(),
            baseline_last_tick: BTreeMap::new(),
            first_tick: tick,
            last_tick: 0,
            segment_ticks: SEGMENT_TICKS,
            committed_bytes: 0,
            event_end: BTreeMap::new(),
        },
        Err(e) => return Err(e),
    };
    if manifest.schema_version != VERSION
        || manifest.world_id != world_id
        || manifest.segment_ticks != SEGMENT_TICKS
    {
        return Err(io::Error::other("incompatible replay manifest"));
    }
    if tick == manifest.last_tick {
        return publish(&root.join("pending.json"), &serde_json::to_vec(&manifest)?);
    }
    if tick < manifest.last_tick {
        return Err(io::Error::other("replay tick moved backwards"));
    }
    let mut seen = HashSet::new();
    let scene_ref = definition(
        &defs,
        json!({
            "default_terrain":world.default_terrain(),"terrain_layers":world.terrain_layers(),
            "ground":world.ground_config(),"spawn_point":world.spawn_point,
            "tutorial_definition":world.tutorial.as_ref().map(|t|&t.definition)
        }),
        &mut seen,
    )?;
    let mut organisms = BTreeMap::new();
    for (id, o) in &world.organisms {
        let m = &o.composition;
        let properties: BTreeMap<_, _> = o
            .component_states
            .iter()
            .map(|(id, s)| (id, &s.properties))
            .collect();
        let model_ref = definition(
            &defs,
            json!({
                "schema_version":m.schema_version,"root_body":m.root_body,"components":m.components,
                "connections":m.connections,"properties":properties
            }),
            &mut seen,
        )?;
        let component_states = o
            .component_states
            .iter()
            .map(|(id, s)| {
                (
                    *id,
                    VisualComponent {
                        antenna: s.antenna,
                        durability: s.durability,
                        energy_mj: s.energy_mj,
                        container: &s.container,
                    },
                )
            })
            .collect();
        organisms.insert(
            *id,
            VisualOrganism {
                model_ref,
                model_id: o.model_id,
                owner_user_id: o.owner_user_id,
                name: &o.name,
                position: &o.position,
                rotation_mdeg: o.rotation_mdeg,
                motion: o.motion.as_ref(),
                component_states,
            },
        );
    }
    let frame = ReplayFrame {
        schema_version: VERSION,
        world_id,
        tick,
        dt_ms: 1000,
        committed_at: at,
        scene_ref,
        organisms,
        matter: &world.matter,
        matter_base_refs: if (tick - 1) % SEGMENT_TICKS == 0
            || manifest.last_tick + 1 != tick
            || manifest.event_end.is_empty()
        {
            world.matter.replay_base().map(|records| {
                store_base(&root, &records, tick, &mut manifest.baseline_last_tick)
            }).transpose()?
        } else {
            None
        },
        tutorial: world.tutorial.as_ref().map(|t| Progress {
            fired_events: &t.fired_events,
            completed: t.completed,
            saw_ejecta: t.saw_ejecta,
        }),
    };
    let mut line = serde_json::to_vec(&frame)?;
    line.push(b'\n');
    let line = zstd::stream::encode_all(line.as_slice(), 3)?;
    let start = ((tick - 1) / SEGMENT_TICKS) * SEGMENT_TICKS + 1;
    let end = start.saturating_add(SEGMENT_TICKS - 1);
    let path = segments.join(format!("{start}-{end}.jsonl.zst"));
    let offset = if manifest.last_tick >= start {
        manifest.committed_bytes
    } else {
        0
    };
    let mut file = fs::OpenOptions::new()
        .create(offset == 0)
        .write(true)
        .truncate(false)
        .open(path)?;
    let len = file.metadata()?.len();
    if len < offset {
        return Err(io::Error::other("truncated replay segment"));
    }
    // Discard an unfinished append left before the manifest rename.
    if len > offset {
        file.set_len(offset)?;
    }
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(&line)?;
    file.sync_data()?;
    for key in seen {
        manifest.definition_last_tick.insert(key, tick);
    }
    manifest.last_tick = tick;
    manifest.committed_bytes = offset + line.len() as u64;
    manifest
        .event_end
        .insert(start, world.matter.event_cursor());
    publish(
        &root.join("pending.json"),
        &serde_json::to_vec_pretty(&manifest)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{organism::OrganismInstance, world::MatterSource, *};
    use serde_json::Value;

    #[test]
    fn replay_reads_exclude_cleanup_until_last_reader_leaves() {
        let locks = ReplayLocks(std::array::from_fn(|_| RwLock::new(())));
        let id = Uuid::new_v4();
        let first = locks.for_world(id).read().unwrap();
        let second = locks.for_world(id).try_read().unwrap();
        assert!(locks.for_world(id).try_write().is_err());
        drop(first);
        assert!(locks.for_world(id).try_write().is_err());
        drop(second);
        assert!(locks.for_world(id).try_write().is_ok());
    }

    #[test]
    fn baseline_blocks_reuse_and_integrity() {
        let root = std::env::temp_dir().join(format!("blocks-{}", Uuid::new_v4()));
        let mut last = BTreeMap::new();
        let mut m = WorldMatter::default();
        for _ in 0..3 {
            m.deposit(MapPosition::default(), 0, [(ElementId::new("water").unwrap(), 1.)].into(), None).unwrap();
        }
        m.records[1].original_sequence = 130;
        m.records[2].original_sequence = 131;
        let mut rows = vec![&m.records[0], &m.records[1]];
        let a = store_base(&root, &rows, 1, &mut last).unwrap();
        rows.push(&m.records[2]);
        let b = store_base(&root, &rows, 101, &mut last).unwrap();
        assert_eq!(last.len(), 3);
        assert_eq!(a[0], b[0]);
        assert_ne!(a[1], b[1]);
        assert_eq!(last[&a[0]], 101);
        let mut frame = json!({"matter_base_refs":b});
        expand_base(&root, &mut frame).unwrap();
        assert_eq!(frame["matter_base"],json!(rows));
        fs::copy(block_path(&root,&a[0]).unwrap(),block_path(&root,&a[1]).unwrap()).unwrap();
        assert!(expand_base(&root,&mut json!({"matter_base_refs":a})).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stamps_reach_frame_delta_baseline_sync_and_history() {
        let base = std::env::temp_dir().join(format!("stamp-replay-{}", Uuid::new_v4()));
        let id = Uuid::new_v4();
        let dir = base.join(id.to_string());
        let root = recording_path(&base, id);
        let mut w = generate_basic_world(&create_default_terrain_registry().unwrap()).unwrap();
        let p = MapPosition { x: -16, y: 0 };
        let mut m = WorldMatter::default();
        m.tick = 99;
        m.deposit(p, 5, [(ElementId::new("water").unwrap(), 81.)].into(), None).unwrap();
        for tick in 99..=101 {
            w.tick = tick;
            if tick == 100 {
                for x in [-19, -16, -13] {
                    m.absorb(&w, MapPosition { x, y: 0 }, 0, 100., None).unwrap();
                }
                m.absorb(&w, p, 5, 1., None).unwrap();
            }
            w.matter = m;
            w.matter.stage_active(&dir.join("matter")).unwrap();
            stage_at(&base, id, &w, Utc::now()).unwrap();
            fs::write(dir.join("world.json"), json!({"world":{"tick":tick}}).to_string()).unwrap();
            recover(&root, id).unwrap();
            m = std::mem::take(&mut w.matter);
            m.finish_frame();
            if tick < 101 { m.advance_tick(); }
        }
        let delta = playback(&base, id, 7, 100).unwrap();
        let key = playback(&base, id, 7, 101).unwrap();
        let event = &delta["matter"]["events"][3];
        assert!(event["debits"]["stamp_v1"]["cropped"].is_array());
        assert_eq!(delta["matter"]["withdrawal_recovery_ticks"], 10000);
        assert_eq!(event, &key["matter_base"][4]);
        let history = m.history(4, 1).unwrap();
        let sync = m.sync(p, 5, Some(4)).unwrap();
        assert_eq!(*event, json!(history.records[0].record));
        assert_eq!(*event, json!(sync.records[0].record));
        let loaded: WorldMatter = serde_json::from_value(json!({
            "tick":101,"records":key["matter_base"]
        })).unwrap();
        for x in -21..=-11 {
            let pos = MapPosition { x, y: 0 };
            assert_eq!(m.at(&w, pos), loaded.at(&w, pos));
        }
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn unified_events_follow_frame_commit_recovery_and_retention() {
        let base = std::env::temp_dir().join(format!("unified-replay-{}", Uuid::new_v4()));
        let id = Uuid::new_v4();
        let dir = base.join(id.to_string());
        let root = recording_path(&base, id);
        let mut w = generate_basic_world(&create_default_terrain_registry().unwrap()).unwrap();
        let cutoff = Utc::now();
        let save = |tick: u64| {
            fs::write(
                dir.join("world.json"),
                json!({"world":{"tick":tick}}).to_string(),
            )
            .unwrap()
        };
        for tick in 99..=101 {
            w.tick = tick;
            w.matter.tick = tick;
            w.matter
                .deposit(
                    MapPosition::default(),
                    1,
                    [(ElementId::new("water").unwrap(), 1.0)].into(),
                    None,
                )
                .unwrap();
            w.matter.stage_active(&dir.join("matter")).unwrap();
            if tick == 99 {
                save(98);
                stage_at(&base, id, &w, cutoff).unwrap();
                recover(&root, id).unwrap();
                assert!(playback(&base, id, 7, 99).unwrap().is_null());
            }
            stage_at(
                &base,
                id,
                &w,
                cutoff + chrono::Duration::seconds(tick as i64 - 100),
            )
            .unwrap();
            save(tick);
            recover(&root, id).unwrap();
            w.matter.finish_frame();
        }
        let disk = ReplayLocks(std::array::from_fn(|_| RwLock::new(())));
        let hot = root.join("segments/101-200.jsonl.zst");
        let before = fs::read(&hot).unwrap();
        let first = playback(&base, id, 7, 99).unwrap();
        assert_eq!(cool_segments(&root, id, &disk).unwrap(), 1);
        assert_eq!(cool_segments(&root, id, &disk).unwrap(), 0);
        assert_eq!(fs::read(hot).unwrap(), before);
        assert_eq!(playback(&base, id, 7, 99).unwrap(), first);
        assert!(!dir.join("matter/history").exists());
        assert_eq!(w.matter.history(0, 10).unwrap().records.len(), 3);
        assert_eq!(
            playback(&base, id, 7, 101).unwrap()["matter_base"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        expire(&root, id, cutoff).unwrap();
        let page = w.matter.history(0, 1).unwrap();
        assert_eq!(
            (page.records[0].sequence, page.cursor, page.has_more),
            (2, 2, true)
        );
        assert_eq!(w.matter.history(2, 10).unwrap().records[0].sequence, 3);
        assert_eq!(fs::read_dir(root.join("baselines")).unwrap().count(), 2);
        expire(&root, id, cutoff + chrono::Duration::milliseconds(1)).unwrap();
        assert_eq!(fs::read_dir(root.join("baselines")).unwrap().count(), 1);
        assert_eq!(playback(&base, id, 7, 101).unwrap()["matter_base"].as_array().unwrap().len(), 3);
        expire(&root, id, cutoff + chrono::Duration::seconds(5)).unwrap();
        let page = w.matter.history(0, 10).unwrap();
        assert!(page.records.is_empty() && !page.has_more);
        assert_eq!(page.cursor, 3);
        assert_eq!(
            w.matter
                .sync(MapPosition::default(), 1, None)
                .unwrap()
                .records
                .len(),
            3
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rolling_window_and_worker_shutdown() {
        let base = std::env::temp_dir().join(format!("replay-worker-{}", Uuid::new_v4()));
        let id = Uuid::new_v4();
        let root = recording_path(&base, id);
        fs::create_dir_all(base.join(id.to_string())).unwrap();
        fs::write(base.join(id.to_string()).join("world.json"), "{}").unwrap();
        let mut w = generate_basic_world(&create_default_terrain_registry().unwrap()).unwrap();
        let cutoff = Utc::now() - chrono::Duration::days(1);
        w.tick = 99;
        w.tutorial = Some(crate::tutorial::TutorialRuntime::new(json!({"events":[]})));
        record_at(&base, id, &w, cutoff - chrono::Duration::seconds(1)).unwrap();
        w.tick = 100;
        w.tutorial = None;
        record_at(&base, id, &w, cutoff).unwrap();
        expire(&root, id, cutoff).unwrap();
        assert_eq!(playback(&base, id, 7, 99).unwrap()["first"], 100);
        assert_eq!(fs::read_dir(root.join("definitions")).unwrap().count(), 1);
        let writer = Recorder::start(base.clone()).unwrap();
        for tick in 101..104 {
            w.tick = tick;
            let _guard = writer.write_guard(id);
            record(&base, id, &w).unwrap();
        }
        let deleted = Uuid::new_v4();

        drop(writer);
        assert!(!base.join(deleted.to_string()).exists());
        assert_eq!(playback(&base, id, 7, 0).unwrap()["tick"], 103);
        expire(&root, id, cutoff + chrono::Duration::seconds(1)).unwrap();
        assert!(!root.join("segments/1-100.jsonl.zst").exists());
        assert_eq!(playback(&base, id, 7, 1).unwrap()["first"], 101);
        expire(&root, id, Utc::now() + chrono::Duration::hours(1)).unwrap();
        assert!(!root.exists());
        assert!(base.join(id.to_string()).join("world.json").exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn playback_separates_shared_definitions_and_private_state() {
        let base = std::env::temp_dir().join(format!("replay-test-{}", Uuid::new_v4()));
        let id = Uuid::new_v4();
        let root = recording_path(&base, id);
        let mut w = generate_basic_world(&create_default_terrain_registry().unwrap()).unwrap();
        let registry = create_default_component_registry().unwrap();
        let mut model = BiologicalOrganism::new(OrganismProgramId::new());
        let body = model.add_component("small_body_1", &registry).unwrap();
        for _ in 0..2 {
            let mut o =
                OrganismInstance::from_model(model.id, 7, "demo".into(), model.clone(), &registry)
                    .unwrap();
            o.ai.memory.insert("private_key".into(), json!("hidden"));
            w.organisms.insert(o.id, o);
        }
        w.tutorial = Some(crate::tutorial::TutorialRuntime::new(json!({"events":[]})));
        let mass = BTreeMap::from([(ElementId::new("water").unwrap(), 20.)]);
        w.matter
            .deposit(MapPosition::default(), 1, mass.clone(), None)
            .unwrap();
        w.matter
            .eject(
                [0., 1.],
                [2., 3.],
                mass,
                MatterSource {
                    organism_id: *w.organisms.keys().next().unwrap(),
                    component_id: body,
                },
            )
            .unwrap();
        w.tick = 99;
        record(&base, id, &w).unwrap();
        let path = root.join("segments/1-100.jsonl.zst");
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"partial")
            .unwrap();
        w.tick = 100;
        w.tutorial.as_mut().unwrap().completed = true;
        w.organisms.values_mut().next().unwrap().position.x = 42;
        record(&base, id, &w).unwrap();
        record(&base, id, &w).unwrap();
        let raw = String::from_utf8(zstd::decode_all(fs::File::open(path).unwrap()).unwrap()).unwrap();
        for key in [
            "private_key",
            "program_id",
            "terrain_layers",
            "tutorial_definition",
            "composition",
            "active_records",
        ] {
            assert!(!raw.contains(key), "{key}");
        }
        let frames: Vec<Value> = raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1]["tutorial"]["completed"], true);
        assert_eq!(frames[1]["matter"], json!(w.matter));
        assert_eq!(
            frames[1]["organisms"][w.organisms.keys().next().unwrap().to_string()]["position"]["x"],
            42
        );
        assert_eq!(fs::read_dir(root.join("definitions")).unwrap().count(), 2);
        w.tick = 102;
        w.tutorial = None;
        record(&base, id, &w).unwrap();
        assert_eq!(fs::read_dir(root.join("segments")).unwrap().count(), 2);
        assert_eq!(fs::read_dir(root.join("definitions")).unwrap().count(), 3);
        let index: ReplayManifest =
            serde_json::from_slice(&fs::read(root.join("manifest.json")).unwrap()).unwrap();
        assert_eq!((index.first_tick, index.last_tick), (99, 102));
        let latest = playback(&base, id, 7, 0).unwrap();
        assert_eq!(latest["tick"], 102);
        let batch = playback_batch(&base, id, 7, 99, 12).unwrap();
        assert_eq!(batch["frames"].as_array().unwrap().len(), 4);
        assert_eq!(batch["frames"][2], json!({"tick":101,"missing":true}));
        assert_eq!(batch["frames"][3]["organisms"], latest["organisms"]);
        assert_eq!(batch["models"].as_object().unwrap().len(), 1);
        assert_eq!(batch["scenes"].as_object().unwrap().len(), 2);
        assert_eq!(
            playback_batch(&base, id, 8, 99, 12).unwrap()["models"],
            json!({})
        );
        assert_eq!(
            playback(&base, id, 7, 101).unwrap(),
            json!({"first":99,"last":102,"tick":101,"missing":true})
        );
        assert_eq!(latest["models"].as_object().unwrap().len(), 1);
        assert_eq!(latest["organisms"].as_array().unwrap().len(), 2);
        assert_eq!(
            playback(&base, id, 7, 99).unwrap()["tutorial"]["completed"],
            false
        );
        assert_eq!(playback(&base, id, 8, 100).unwrap()["organisms"], json!([]));
        fs::remove_dir_all(base).unwrap();
    }
}

// Skip entire segments using their final global event cursor. Only committed,
// retained frames participate, even if an expired prefix still exists on disk.
pub(crate) fn matter_events(
    root: &Path,
    after: u64,
    through: u64,
    limit: usize,
) -> io::Result<Vec<MatterRecord>> {
    use std::io::{BufRead, BufReader, Read};
    #[derive(Deserialize)]
    struct Row {
        tick: u64,
        matter: Option<Events>,
    }
    #[derive(Deserialize)]
    struct Events {
        #[serde(default)]
        events: Vec<MatterRecord>,
    }
    let mut out = Vec::new();
    let manifest = match fs::read(root.join("manifest.json")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        result => result?,
    };
    let index: ReplayManifest = serde_json::from_slice(&manifest)?;
    if index.schema_version != VERSION || index.segment_ticks != SEGMENT_TICKS {
        return Err(io::Error::other("invalid replay index"));
    }
    let mut last = after;
    for (&start, &end_seq) in &index.event_end {
        let end = start.saturating_add(SEGMENT_TICKS - 1);
        if end_seq <= last || end < index.first_tick {
            continue;
        }
        let bytes = if end >= index.last_tick {
            index.committed_bytes
        } else {
            u64::MAX
        };
        let file = fs::File::open(root.join("segments").join(format!("{start}-{end}.jsonl.zst")))?;
        for line in BufReader::new(zstd::Decoder::new(file.take(bytes))?).lines() {
            let row: Row = serde_json::from_str(&line?)?;
            if row.tick < index.first_tick || row.tick > index.last_tick {
                continue;
            }
            if let Some(matter) = row.matter {
                for event in matter.events {
                    let seq = event.original_sequence;
                    if seq <= after {
                        continue;
                    }
                    if seq > through {
                        return Ok(out);
                    }
                    if seq <= last || seq > end_seq {
                        return Err(io::Error::other("invalid replay event order"));
                    }
                    last = seq;
                    out.push(event);
                    if out.len() == limit {
                        return Ok(out);
                    }
                }
            }
        }
    }
    Ok(out)
}

// Keep the original single-frame response for existing clients.
pub fn playback(
    storage: &Path,
    id: Uuid,
    user: i64,
    requested: u64,
) -> io::Result<serde_json::Value> {
    let mut batch = playback_batch(storage, id, user, requested, 1)?;
    if batch.is_null() {
        return Ok(batch);
    }
    let mut frame = batch["frames"][0].take();
    frame["first"] = batch["first"].take();
    frame["last"] = batch["last"].take();
    if let Some(scene) = frame["scene"].as_str().map(str::to_owned) {
        frame["ground"] = batch["scenes"][scene].take();
        frame["models"] = batch["models"].take();
    }
    Ok(frame)
}

pub fn playback_batch(
    storage: &Path,
    id: Uuid,
    user: i64,
    requested: u64,
    count: u64,
) -> io::Result<serde_json::Value> {
    use serde_json::Value;
    use std::io::{BufRead, BufReader, Read};
    let root = recording_path(storage, id);
    let data = match fs::read(root.join("manifest.json")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Value::Null),
        other => other?,
    };
    let index: ReplayManifest = serde_json::from_slice(&data)?;
    if index.world_id != id || index.schema_version != VERSION || index.first_tick > index.last_tick
    {
        return Err(io::Error::other("invalid recording"));
    }
    let target = if requested == 0 {
        index.last_tick
    } else {
        requested.clamp(index.first_tick, index.last_tick)
    };
    let start = (target - 1) / SEGMENT_TICKS * SEGMENT_TICKS + 1;
    let definition = |key: &Value| -> io::Result<Value> {
        let hash = key
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| io::Error::other("invalid definition"))?;
        Ok(serde_json::from_slice(&fs::read(
            root.join("definitions").join(format!("{hash}.json")),
        )?)?)
    };
    let stop = target
        .saturating_add(count.clamp(1, 24) - 1)
        .min(index.last_tick);
    let mut frames: Vec<Value> = (target..=stop)
        .map(|tick| json!({"tick":tick,"missing":true}))
        .collect();
    let mut scenes = BTreeMap::new();
    let mut models = BTreeMap::new();
    for start in (start..=stop).step_by(SEGMENT_TICKS as usize) {
        let end = start.saturating_add(SEGMENT_TICKS - 1);
        let path = root.join("segments").join(format!("{start}-{end}.jsonl.zst"));
        let file = match fs::File::open(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            other => other?,
        };
        let limit = if end >= index.last_tick {
            index.committed_bytes
        } else {
            u64::MAX
        };
        let mut reader = BufReader::new(zstd::Decoder::new(file.take(limit))?);
        let mut line = String::new();
        while reader.read_line(&mut line)? != 0 {
            if !line.ends_with('\n') {
                break;
            }
            #[derive(Deserialize)]
            struct Header {
                tick: u64,
            }
            let tick = serde_json::from_str::<Header>(&line)?.tick;
            if tick < target {
                line.clear();
                continue;
            }
            if tick > stop {
                break;
            }
            let mut frame: Value = serde_json::from_str(&line)?;
            expand_base(&root, &mut frame)?;
            let key = frame["scene_ref"]
                .as_str()
                .ok_or_else(|| io::Error::other("missing scene"))?;
            if !scenes.contains_key(key) {
                let scene = definition(&frame["scene_ref"])?;
                let config: Option<crate::domain::GroundGenerationConfig> =
                    serde_json::from_value(scene["ground"].clone())?;
                let permutations = config
                    .as_ref()
                    .map(|g| g.perlin_permutations())
                    .unwrap_or_default();
                scenes.insert(key.to_owned(),json!({"generator":config,"perlin_permutations":permutations,"default_terrain":scene["default_terrain"],"terrain_layers":scene["terrain_layers"]}));
            }
            let mut organisms = Vec::new();
            for (key, o) in frame["organisms"]
                .as_object_mut()
                .ok_or_else(|| io::Error::other("missing organisms"))?
            {
                if o["owner_user_id"].as_i64() != Some(user) {
                    continue;
                }
                let hash = o["model_ref"].as_str().unwrap_or_default().to_owned();
                if !models.contains_key(&hash) {
                    models.insert(hash, definition(&o["model_ref"])?);
                }
                o["id"] = json!(key);
                organisms.push(o.take());
            }
            frames[(tick - target) as usize] = json!({"tick":tick,"dt_ms":frame["dt_ms"],"scene":frame["scene_ref"],"organisms":organisms,"tutorial":frame["tutorial"],"matter":frame["matter"],"matter_base":frame["matter_base"]});
            if tick == stop {
                break;
            }
            line.clear();
        }
    }
    let mut response = json!({"first":index.first_tick,"last":index.last_tick});
    response["frames"] = Value::Array(frames);
    response["models"] = Value::Object(models.into_iter().collect());
    response["scenes"] = Value::Object(scenes.into_iter().collect());
    Ok(response)
}
