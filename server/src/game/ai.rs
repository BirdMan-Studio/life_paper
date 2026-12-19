pub(super) mod compiler;
pub(super) mod layout;
mod watch;
use crate::{
    config::AiConfig,
    domain::{
        MapPosition, World, WorldInstance,
        organism::{AiRunMetrics, AiRunReport, OrganismInstance, program_storage},
    },
};
use hashlink::LinkedHashMap;
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Instant,
};
use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore, oneshot};

type Assignment = (super::ai_worker::Worker, OwnedSemaphorePermit);

#[derive(Default)]
struct Affinity {
    waiting: std::collections::VecDeque<(u32, oneshot::Sender<Assignment>)>,
    consecutive: usize,
}

impl Affinity {
    // Hand a warm worker directly to a matching ready job. Reserve at least
    // one in four completions for the FIFO, including new and edited programs.
    fn handoff(&mut self, assignment: Assignment) -> Option<Assignment> {
        self.waiting.retain(|(_, tx)| !tx.is_closed());
        if self.consecutive < 3 {
            let pid = assignment.0.pid();
            if let Some(index) = self.waiting.iter().position(|(id, _)| *id == pid) {
                let (_, tx) = self.waiting.remove(index).unwrap();
                match tx.send(assignment) {
                    Ok(()) => {
                        self.consecutive += 1;
                        return None;
                    }
                    Err(returned) => {
                        self.consecutive = 0;
                        return Some(returned);
                    }
                }
            }
        }
        self.consecutive = 0;
        Some(assignment)
    }
}

pub struct AiRuntime {
    pub config: AiConfig,
    prepare: Semaphore,
    gate: Arc<Semaphore>,
    affinity: StdMutex<Affinity>,
    idle: StdMutex<Vec<super::ai_worker::Worker>>,
    compilers: compiler::Pool,
    watches: Arc<watch::Watches>,
    snapshots: Arc<StdMutex<LinkedHashMap<PathBuf, CachedSnapshot>>>,
    running: Arc<StdMutex<HashSet<PathBuf>>>,
}

pub struct AiContext {
    spatial: Arc<std::sync::OnceLock<super::dynamics::OrganismSpatialIndex>>,
    pub payload: Value,
    world: Arc<World>,
    organism_id: uuid::Uuid,
    full_visibility: bool,
    elements: Arc<crate::domain::ElementRegistry>,
    terrains: Arc<crate::domain::TerrainRegistry>,
}

impl AiContext {
    pub fn new(
        metadata: &WorldInstance,
        world: Arc<World>,
        organism: &OrganismInstance,
        elements: Arc<crate::domain::ElementRegistry>,
        terrains: Arc<crate::domain::TerrainRegistry>,
        spatial: Arc<std::sync::OnceLock<super::dynamics::OrganismSpatialIndex>>,
    ) -> Self {
        let full_visibility = metadata.is_tutorial() || world.ai_full_visibility;
        let me = layout::dynamic_me(organism);
        let payload = json!({
            "me": me,
            "world": {
                "id": metadata.id, "name": metadata.name(), "level_id": metadata.level_id,
                "mode": if metadata.is_tutorial() { "tutorial" } else if full_visibility { "simple" } else { "normal" },
                "capabilities": { "full_map": full_visibility, "full_organisms": full_visibility }
            },
            "time": { "step": organism.ai.calls.saturating_add(1) },
            "tutorial": if metadata.is_tutorial() { json!({ "level_id": metadata.level_id }) } else { Value::Null },
            "memory": organism.ai.memory,
        });
        let mut context = Self {
            payload,
            world,
            organism_id: organism.id,
            full_visibility,
            elements,
            terrains,
            spatial,
        };
        if full_visibility {
            let tile = context.query("get_tile", &json!(organism.position));
            context.payload["world"]["_tiles"] = json!([tile["data"]]);
        }
        context
    }

    fn organism(&self) -> &OrganismInstance {
        &self.world.organisms[&self.organism_id]
    }

    pub fn component_command(
        &self,
        params: &Value,
    ) -> Result<crate::domain::organism_component::ComponentCommand, Value> {
        use crate::domain::organism_component::{
            ComponentAction, ComponentCommand, builtin_component_api,
        };
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            component_id: uuid::Uuid,
            method: String,
            rate_mg_per_tick: Option<f64>,
            rate_ml_per_tick: Option<f64>,
            material: Option<String>,
            angle_deg: Option<f64>,
            length_px: Option<f64>,
        }
        let error =
            |code: &str, message: &str| json!({"error": {"code": code, "message": message}});
        if params["method"] == "react" {
            let mut action = params.clone();
            let id = action.as_object_mut().and_then(|m| m.remove("component_id"))
                .and_then(|v| serde_json::from_value::<uuid::Uuid>(v).ok())
                .ok_or_else(|| error("BAD_REQUEST", "invalid component"))?;
            let state = self.organism().component_states.get(&id)
                .ok_or_else(|| error("FORBIDDEN", "unknown component"))?;
            let action = serde_json::from_value(action)
                .map_err(|_| error("BAD_REQUEST", "invalid reaction arguments"))?;
            super::reaction::plan(state, &action)
                .map_err(|msg| error("BAD_REQUEST", msg))?;
            return Ok(ComponentCommand { component_id: id, action });
        }
        let request: Request = serde_json::from_value(params.clone())
            .map_err(|_| error("BAD_REQUEST", "invalid component command parameters"))?;
        let part = self
            .organism()
            .composition
            .components
            .get(&request.component_id)
            .ok_or_else(|| error("FORBIDDEN", "component does not belong to this organism"))?;
        let state = &self.organism().component_states[&request.component_id];
        let api = state
            .properties
            .api
            .clone()
            .unwrap_or_else(|| builtin_component_api(part.component.as_str()));
        if request.method == "move_antenna" {
            if part.component.as_str() != "antenna_organ_1" || state.durability == 0 {
                return Err(error("FORBIDDEN", "requires a working antenna"));
            }
            let angle_deg = request.angle_deg.filter(|a| (-60.0..=60.0).contains(a))
                .ok_or_else(|| error("BAD_REQUEST","invalid angle"))?;
            let length_px = request.length_px.filter(|l| (2.0..=40.0).contains(l))
                .ok_or_else(|| error("BAD_REQUEST","invalid length"))?;
            return Ok(ComponentCommand { component_id: request.component_id,
                action: ComponentAction::MoveAntenna { angle_deg, length_px } });
        }
        let spec = match request.method.as_str() {
            "jet" | "jet_in_place" => api.jet.as_ref(),
            "absorb_air" | "absorb_matter" => api.absorption.as_ref(),
            _ => None,
        }
        .ok_or_else(|| {
            error(
                "BAD_REQUEST",
                "this component does not support the requested method",
            )
        })?;
        let is_air = request.method == "absorb_air";
        let rate_mg_per_tick = if is_air {
            if request.rate_mg_per_tick.is_some() {
                return Err(error("BAD_REQUEST", "absorb_air requires mL/tick"));
            }
            request.rate_ml_per_tick
        } else {
            if request.rate_ml_per_tick.is_some() {
                return Err(error("BAD_REQUEST", "this method requires mg/tick"));
            }
            request.rate_mg_per_tick
        }
        .ok_or_else(|| error("BAD_REQUEST", "missing rate"))?;
        let validation = if is_air {
            if rate_mg_per_tick.is_finite() && (0.0..=5.0).contains(&rate_mg_per_tick) {
                Ok(())
            } else {
                Err("air rate must be between 0 and 5 mL/tick")
            }
        } else {
            spec.validate(rate_mg_per_tick)
        };
        validation.map_err(|message| error("BAD_REQUEST", message))?;
        let angle_deg = request.angle_deg.unwrap_or(0.0);
        if !angle_deg.is_finite()
            || !(-5.0..=5.0).contains(&angle_deg)
            || (request.method != "jet" && request.angle_deg.is_some())
        {
            return Err(error(
                "BAD_REQUEST",
                "jet angle must be between -5 and 5 degrees",
            ));
        }
        let action = match request.method.as_str() {
            "jet" | "jet_in_place" => {
                let material = request
                    .material
                    .filter(|id| self.elements.contains(id))
                    .ok_or_else(|| {
                        error("BAD_REQUEST", "material must be a registered substance ID")
                    })?;
                if request.method == "jet_in_place" {
                    ComponentAction::JetInPlace {
                        material,
                        rate_mg_per_tick,
                    }
                } else {
                    ComponentAction::Jet {
                        material,
                        rate_mg_per_tick,
                        angle_deg,
                    }
                }
            }
            _ if request.material.is_some() => {
                return Err(error(
                    "BAD_REQUEST",
                    "absorption does not accept a material parameter",
                ));
            }
            "absorb_air" => ComponentAction::AbsorbAir {
                rate_ml_per_tick: rate_mg_per_tick,
            },
            _ => ComponentAction::AbsorbMatter { rate_mg_per_tick },
        };
        Ok(ComponentCommand {
            component_id: request.component_id,
            action,
        })
    }

    pub fn identify(&self, params: &Value, commands: &[crate::domain::organism_component::ComponentCommand]) -> Value {
        let Some(id) = params["component_id"].as_str().and_then(|s| uuid::Uuid::parse_str(s).ok()) else {
            return json!({"error":{"code":"BAD_REQUEST","message":"invalid component"}});
        };
        let pending = commands.iter().find(|c| c.component_id == id).and_then(|c| match c.action {
            crate::domain::organism_component::ComponentAction::MoveAntenna{angle_deg,length_px} => Some([angle_deg,length_px]),
            _ => None,
        });
        let index = self.spatial.get_or_init(|| super::dynamics::OrganismSpatialIndex::build(&self.world));
        let Ok(fields) = serde_json::from_value(params.clone()) else {
            return json!({"error":{"code":"BAD_REQUEST","message":"invalid antenna fields"}});
        };
        super::dynamics::sense(index, self.organism(), &self.world, &self.terrains, id, pending, fields)
            .unwrap_or_else(|| json!({"error":{"code":"FORBIDDEN","message":"requires a working antenna"}}))
    }

    pub fn query(&self, method: &str, params: &Value) -> Value {
        let bad = |message: &str| json!({"error": {"code": "BAD_REQUEST", "message": message}});
        match method {
            "get_tiles" => {
                let Some(points) = params["points"]
                    .as_array()
                    .filter(|points| (1..=256).contains(&points.len()))
                else {
                    return bad("get_tiles requires between 1 and 256 points");
                };
                let mut tiles = Vec::with_capacity(points.len());
                for point in points {
                    let tile = self.query("get_tile", point);
                    if tile.get("error").is_some() {
                        return tile;
                    }
                    tiles.push(tile["data"].clone());
                }
                json!({"data": tiles})
            }
            "get_tile" => {
                let Some(x) = params["x"].as_i64().and_then(|x| i32::try_from(x).ok()) else {
                    return bad("x must be a signed 32-bit integer");
                };
                let Some(y) = params["y"].as_i64().and_then(|y| i32::try_from(y).ok()) else {
                    return bad("y must be a signed 32-bit integer");
                };
                let position = MapPosition { x, y };
                if !self.full_visibility {
                    return json!({"error": {"code": "FORBIDDEN", "message": "this tile is outside your perception"}});
                }
                let properties = self.world.ground_properties(position);
                json!({"data": {"x": x, "y": y, "terrain": self.world.terrain_at(position),
                    "height": properties.height, "moisture": properties.moisture,
                    "nutrients": properties.nutrients, "temperature": properties.temperature,
                    "nutrient_tier": properties.nutrient_tier(), "temperature_tier": properties.temperature_tier(),
                    "matter_mg": self.world.matter.at(&self.world, position)}})
            }
            "get_organisms" => {
                let Some(offset) = params["offset"]
                    .as_u64()
                    .and_then(|x| usize::try_from(x).ok())
                else {
                    return bad("invalid offset");
                };
                let Some(limit) = params["limit"].as_u64().filter(|x| (1..=100).contains(x)) else {
                    return bad("limit must be between 1 and 100");
                };
                let organisms: Vec<_> = self.world.organisms.values()
                    .filter(|other| self.full_visibility || other.id == self.organism().id)
                    .skip(offset).take(limit as usize)
                    .map(|other| json!({"id": other.id, "name": other.name, "position": other.position, "rotation": f64::from(other.rotation_mdeg) / 1000.0}))
                    .collect();
                json!({"data": organisms})
            }
            _ => bad("unknown game.world method"),
        }
    }
}

struct ProgramSnapshot {
    artifact: std::sync::OnceLock<Arc<compiler::Artifact>>,
    layout: StdMutex<Option<Arc<layout::Layout>>>,
    path: PathBuf,
    // Only a hint: never wait for a busy worker or use this as a cache key.
    preferred_pid: AtomicU32,
}

impl Drop for ProgramSnapshot {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            tracing::warn!(%error, "failed to remove AI program snapshot");
        }
    }
}

struct CachedSnapshot {
    stamp: watch::Stamp,
    version: String,
    snapshot: Arc<ProgramSnapshot>,
}

#[derive(Debug)]
pub struct AiBusy;
impl std::fmt::Display for AiBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AI workers are busy or this instance is already running")
    }
}
impl std::error::Error for AiBusy {}

struct RunningProgram {
    source: PathBuf,
    running: Arc<StdMutex<HashSet<PathBuf>>>,
}
impl Drop for RunningProgram {
    fn drop(&mut self) {
        self.running.lock().unwrap().remove(&self.source);
    }
}

pub struct AiOutput {
    pub report: AiRunReport,
    pub memory: Option<Map<String, Value>>,
}

impl AiOutput {
    pub(super) fn failed(error: String) -> Self {
        Self {
            report: AiRunReport {
                ok: false,
                error: Some(error),
                logs: String::new(),
                duration_ms: 0,
                metrics: Default::default(),
                commands: Vec::new(),
            },
            memory: None,
        }
    }
}

struct Prepared {
    _running: RunningProgram,
    snapshot: Arc<ProgramSnapshot>,
    call: super::ai_worker::Call,
}

impl AiRuntime {
    pub fn new(config: AiConfig) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !config.python.trim().is_empty(),
            "ai.python cannot be empty"
        );
        anyhow::ensure!(
            (50..=60_000).contains(&config.timeout_ms),
            "ai.timeout_ms must be 50..60000"
        );
        anyhow::ensure!(
            (1..=4096).contains(&config.max_queries),
            "ai.max_queries must be 1..4096"
        );
        anyhow::ensure!(
            (1..=Semaphore::MAX_PERMITS).contains(&config.workers),
            "ai.workers must be a positive supported concurrency"
        );
        anyhow::ensure!(
            (1..=10_000).contains(&config.cache_entries),
            "ai.cache_entries must be 1..10000"
        );
        anyhow::ensure!((1..=8).contains(&config.batch_size), "ai.batch_size must be 1..8");
        Ok(Self {
            compilers: compiler::Pool::new(config.workers),
            prepare: Semaphore::new(config.workers.min(6)),
            gate: Arc::new(Semaphore::new(config.workers)),
            affinity: StdMutex::default(),
            config,
            idle: StdMutex::new(Vec::new()),
            watches: Arc::default(),
            snapshots: Arc::new(StdMutex::new(LinkedHashMap::new())),
            running: Arc::new(StdMutex::new(HashSet::new())),
        })
    }

    pub async fn warm_up(&self) -> anyhow::Result<()> {
        if !self.config.enabled {
            return Ok(());
        }
        while self.idle.lock().unwrap().len() < self.config.workers {
            let worker = super::ai_worker::Worker::start(&self.config).await?;
            self.idle.lock().unwrap().push(worker);
        }
        Ok(())
    }

    pub async fn shutdown(&self) {
        self.compilers.shutdown().await;
        let workers = std::mem::take(&mut *self.idle.lock().unwrap());
        for mut worker in workers {
            worker.stop().await;
        }
    }

    async fn snapshot(
        &self,
        source: &Path,
        storage_lock: Arc<RwLock<()>>,
    ) -> anyhow::Result<(Arc<ProgramSnapshot>, String, bool)> {
        let guard = storage_lock.clone().read_owned().await;
        // Check the shared directory generation before any file operation.
        if let Some(entry) = self.snapshots.lock().unwrap().to_back(source)
            && entry.stamp.clean()
        {
            return Ok((entry.snapshot.clone(), entry.version.clone(), true));
        }
        // Concurrent snapshots are read-only. Creating a missing default program
        // requires exclusive access, with no read-to-write lock upgrade.
        let guard = if tokio::fs::try_exists(source.join(program_storage::ENTRY_FILE)).await? {
            guard
        } else {
            drop(guard);
            let writer = storage_lock.write_owned().await;
            let root = source.to_owned();
            tokio::task::spawn_blocking(move || {
                program_storage::ensure_entry(&root)?;
                Ok::<_, std::io::Error>(writer.downgrade())
            })
            .await??
        };
        let source = source.to_path_buf();
        let watches = self.watches.clone();
        let cache = self.snapshots.clone();
        let limit = self.config.cache_entries;
        let shared = self.config.shared_compile;
        let (snapshot, version, hit, sources) = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            // Arm before scanning: a concurrent external edit also invalidates
            // the new stamp, rather than being lost between scan and publication.
            let stamp = watches.arm(&source);
            let (version, image) = program_storage::read_image(&source)?;
            if let Some(entry) = cache.lock().unwrap().to_back(&source)
                && entry.version == version
            {
                entry.stamp = stamp;
                return Ok::<_, std::io::Error>((entry.snapshot.clone(), version, true, None));
            }
            let path = std::env::temp_dir().join(format!("life-paper-ai-{}", uuid::Uuid::new_v4()));
            let path = std::path::absolute(path)?;
            let sources = if shared {
                image
                    .as_ref()
                    .and_then(program_storage::ProgramImage::python_sources)
            } else {
                None
            };
            match image {
                Some(files) => files.write(&path)?,
                None => program_storage::clone_program(&source, &path)?,
            }
            let snapshot = Arc::new(ProgramSnapshot {
                artifact: Default::default(),
                layout: StdMutex::default(),
                path,
                preferred_pid: AtomicU32::new(0),
            });
            let mut entries = cache.lock().unwrap();
            let replaced = entries.insert(
                source,
                CachedSnapshot {
                    stamp,
                    version: version.clone(),
                    snapshot: snapshot.clone(),
                },
            );
            let evicted = (entries.len() > limit).then(|| entries.pop_front());
            // Snapshot destruction removes a directory. Keep it outside both locks.
            drop(entries);
            drop(_guard);
            drop((replaced, evicted));
            Ok((snapshot, version, false, sources))
        })
        .await??;
        // No storage locks or execution permits are held while compiling.
        // RunningProgram serializes preparations for this instance.
        if let Some(files) = sources
            && let Some(code) = self
                .compilers
                .compile(&self.config, &snapshot.path, files)
                .await
        {
            let _ = snapshot.artifact.set(code);
        }
        Ok((snapshot, version, hit))
    }

    #[cfg(test)]
    async fn run(
        &self,
        source: &Path,
        storage_lock: Arc<RwLock<()>>,
        context: AiContext,
    ) -> anyhow::Result<AiOutput> {
        self.run_with_capacity(source, storage_lock, context, false)
            .await
    }

    pub async fn run_scheduled(
        &self,
        source: &Path,
        storage_lock: Arc<RwLock<()>>,
        context: AiContext,
    ) -> anyhow::Result<AiOutput> {
        self.run_with_capacity(source, storage_lock, context, true)
            .await
    }

    async fn acquire_worker(
        &self,
        preferred: u32,
        immediate: Option<OwnedSemaphorePermit>,
    ) -> anyhow::Result<(Option<super::ai_worker::Worker>, OwnedSemaphorePermit)> {
        let permit = if let Some(permit) = immediate {
            permit
        } else if preferred == 0 || self.gate.available_permits() != 0 {
            self.gate.clone().acquire_owned().await?
        } else {
            let (tx, mut rx) = oneshot::channel();
            {
                let mut affinity = self.affinity.lock().unwrap();
                affinity.waiting.retain(|(_, tx)| !tx.is_closed());
                affinity.waiting.push_back((preferred, tx));
            }
            tokio::select! {
                biased;
                assignment = &mut rx => {
                    let (worker, permit) = assignment?;
                    return Ok((Some(worker), permit));
                }
                permit = self.gate.clone().acquire_owned() => {
                    // A concurrent release can race the FIFO wake. Keep the
                    // warm assignment and return the spare permit in that case.
                    rx.close();
                    if let Ok((worker, reserved)) = rx.try_recv() {
                        return Ok((Some(worker), reserved));
                    }
                    permit?
                }
            }
        };
        let mut pool = self.idle.lock().unwrap();
        let worker = match pool.iter().position(|w| w.pid() == preferred) {
            Some(index) => Some(pool.swap_remove(index)),
            None => pool.pop(),
        };
        Ok((worker, permit))
    }

    async fn run_with_capacity(
        &self,
        source: &Path,
        storage_lock: Arc<RwLock<()>>,
        context: AiContext,
        wait: bool,
    ) -> anyhow::Result<AiOutput> {
        let immediate = if wait {
            None
        } else {
            Some(self.gate.clone().try_acquire_owned().map_err(|_| AiBusy)?)
        };
        let job = self
            .prepare_call(source.to_owned(), storage_lock, context)
            .await?;
        let mut outputs = self.dispatch(std::slice::from_ref(&job), immediate).await?;
        Ok(outputs.pop().expect("one result per call"))
    }

    async fn prepare_call(
        &self,
        source: PathBuf,
        storage_lock: Arc<RwLock<()>>,
        context: AiContext,
    ) -> anyhow::Result<Prepared> {
        anyhow::ensure!(self.config.enabled, "AI execution is disabled");
        let started = Instant::now();
        if !self.running.lock().unwrap().insert(source.clone()) {
            return Err(AiBusy.into());
        }
        let running = RunningProgram {
            source: source.clone(),
            running: self.running.clone(),
        };
        let _preparation = self.prepare.acquire().await?;
        let snapshot_started = Instant::now();
        let (snapshot, version, hit) = self.snapshot(&source, storage_lock).await?;
        let metrics = AiRunMetrics {
            code_version: version,
            snapshot_cache_hit: hit,
            snapshot_us: snapshot_started.elapsed().as_micros() as u64,
            ..Default::default()
        };
        Ok(Prepared {
            _running: running,
            call: super::ai_worker::Call {
                artifact: snapshot.artifact.get().cloned(),
                layout: layout::Layout::current(&snapshot.layout, context.organism()),
                context: Arc::new(context),
                program: snapshot.path.clone(),
                metrics,
                started,
            },
            snapshot,
        })
    }

    // Jobs are already grouped by world, tick and owner. A missing program
    // fails only its own slot; later outputs retain their original positions.
    pub(super) async fn run_batch(
        &self,
        requests: Vec<(PathBuf, AiContext)>,
        storage_lock: Arc<RwLock<()>>,
    ) -> Vec<AiOutput> {
        let mut results: Vec<Option<AiOutput>> = (0..requests.len()).map(|_| None).collect();
        let mut positions = Vec::new();
        let mut ready = Vec::new();
        let tasks = requests
            .into_iter()
            .map(|(source, context)| self.prepare_call(source, storage_lock.clone(), context));
        for (index, job) in futures_util::future::join_all(tasks)
            .await
            .into_iter()
            .enumerate()
        {
            match job {
                Ok(job) => {
                    positions.push(index);
                    ready.push(job);
                }
                Err(error) => results[index] = Some(AiOutput::failed(error.to_string())),
            }
        }
        let mut offset = 0;
        while offset < ready.len() {
            // A dead worker only consumes the failing item. Its unstarted
            // suffix obtains a fresh permit and can run on a different worker.
            let outputs = self
                .dispatch(&ready[offset..], None)
                .await
                .unwrap_or_else(|error| vec![AiOutput::failed(error.to_string())]);
            for output in outputs {
                results[positions[offset]] = Some(output);
                offset += 1;
            }
        }
        results
            .into_iter()
            .map(|r| r.expect("missing AI batch slot"))
            .collect()
    }

    async fn dispatch(
        &self,
        jobs: &[Prepared],
        immediate: Option<OwnedSemaphorePermit>,
    ) -> anyhow::Result<Vec<AiOutput>> {
        let owner = jobs[0].call.context.organism().owner_user_id;
        anyhow::ensure!(
            jobs.iter()
                .all(|job| job.call.context.organism().owner_user_id == owner),
            "AI batch must not mix owners"
        );
        let preferred = jobs[0].snapshot.preferred_pid.load(Ordering::Relaxed);
        let (mut idle, permit) = self.acquire_worker(preferred, immediate).await?;
        if idle.as_mut().is_some_and(|worker| !worker.is_alive()) {
            idle = None;
        }
        let reused = idle.is_some();
        let startup = Instant::now();
        let mut worker = match idle {
            Some(worker) => worker,
            None => super::ai_worker::Worker::start(&self.config).await?,
        };
        let pid = worker.pid();
        let mut calls = Vec::with_capacity(jobs.len());
        for (index, job) in jobs.iter().enumerate() {
            let mut call = job.call.clone();
            call.metrics.worker_pid = pid;
            call.metrics.worker_reused = reused || index > 0;
            if !call.metrics.worker_reused {
                call.metrics.startup_us = startup.elapsed().as_micros() as u64;
            }
            calls.push(call);
        }
        let (mut outputs, reusable) = worker.execute(calls, &self.config).await;
        if reusable {
            for job in jobs {
                job.snapshot.preferred_pid.store(pid, Ordering::Relaxed);
            }
            let unused = self.affinity.lock().unwrap().handoff((worker, permit));
            if let Some((worker, _permit)) = unused {
                self.idle.lock().unwrap().push(worker);
            }
        } else {
            worker.stop().await;
            let index = outputs.len() - 1;
            let report = &mut outputs[index].report;
            if report.metrics.worker_pid == 0 {
                report.metrics = jobs[index].call.metrics.clone();
                report.metrics.worker_pid = pid;
                report.metrics.worker_reused = reused || index > 0;
                report.metrics.total_us = jobs[index].call.started.elapsed().as_micros() as u64;
                report.duration_ms = report.metrics.total_us / 1000;
            }
        }
        Ok(outputs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use crate::domain::{
        BiologicalOrganism, OrganismProgramId, WorldDirectory, create_default_component_registry,
        create_default_terrain_registry,
    };
    use uuid::Uuid;

    struct Fixture {
        root: PathBuf,
        worlds: Arc<WorldDirectory>,
        metadata: Arc<WorldInstance>,
        id: Uuid,
    }
    impl Fixture {
        fn new(tutorial: bool, full: bool) -> Self {
            Self::with_components(tutorial, full, &[])
        }
        fn with_components(tutorial: bool, full: bool, extra: &[&str]) -> Self {
            let root = std::env::temp_dir().join(format!("life-ai-test-{}", Uuid::new_v4()));
            let worlds = Arc::new(
                WorldDirectory::new_with_storage(
                    Arc::new(create_default_terrain_registry().unwrap()),
                    root.join("worlds"),
                )
                .unwrap(),
            );
            let metadata = if tutorial {
                worlds.get_or_create_tutorial(7).unwrap()
            } else {
                worlds
                    .create_player_world_with_ai_visibility(7, "test", "test", full)
                    .unwrap()
            };
            let components = create_default_component_registry().unwrap();
            let mut model = BiologicalOrganism::new(OrganismProgramId::new());
            let body = model.add_component("small_body_1", &components).unwrap();
            for component in extra {
                let part = model.add_component(*component, &components).unwrap();
                model.connect(body, part, &components).unwrap();
            }
            let organism =
                OrganismInstance::from_model(model.id, 7, "测试生物".into(), model, &components)
                    .unwrap();
            let id = organism.id;
            worlds.add_organism(metadata.id, organism).unwrap();
            std::fs::create_dir(root.join("program")).unwrap();
            Self {
                root,
                worlds,
                metadata,
                id,
            }
        }
        fn context(&self) -> AiContext {
            let world = self.worlds.read_world(self.metadata.id, 7).unwrap();
            let organism = world.organisms[&self.id].clone();
            AiContext::new(
                &self.metadata,
                world,
                &organism,
                Arc::new(crate::domain::create_default_element_registry().unwrap()),
                self.worlds.terrains(),
                Default::default(),
            )
        }
        async fn execute(&self, code: &str, timeout_ms: u64, max_queries: usize) -> AiOutput {
            std::fs::write(self.root.join("program/main.py"), code).unwrap();
            let mut runtime = AiRuntime::new(AiConfig {
                enabled: true,
                timeout_ms: 5000,
                max_queries,
                workers: 1,
                python: std::env::var("LIFE_PAPER_TEST_PYTHON").unwrap_or_else(|_| "python".into()),
                ..Default::default()
            })
            .unwrap();
            // Test execution deadlines independently of interpreter startup under load.
            runtime.warm_up().await.unwrap();
            runtime.config.timeout_ms = timeout_ms;
            let output = runtime
                .run(
                    &self.root.join("program"),
                    Arc::new(RwLock::new(())),
                    self.context(),
                )
                .await
                .unwrap();
            runtime.shutdown().await;
            output
        }
        fn commit(&self, expected: u64, output: AiOutput) -> bool {
            self.worlds
                .commit_ai(
                    self.metadata.id,
                    self.id,
                    7,
                    expected,
                    output.report,
                    output.memory,
                )
                .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[tokio::test]
    async fn antenna_senses_from_requested_tip() {
        let f = Fixture::with_components(false, false, &["antenna_organ_1"]);
        let output = f.execute(r#"def main(game):
    part = next(p for p in game.me.components.values() if p.component == 'antenna_organ_1')
    assert part.durability == 5
    part.移动(-60, 40)
    info = part.识别()
    assert 670 < len(info['tiles']) < 750
    assert 'matter_mg' in info and 'organisms' in info
    lean = part.identify(tiles=False, organisms=False)
    assert lean == {k: info[k] for k in ('tip', 'matter_mg')}
    assert part.识别(matter=False, tiles=False, organisms=False) == {'tip': info['tip']}
    assert part.identify(matter=False, tiles=False)['organisms'] == info['organisms']
    part.move(60, 2)
    assert info['tip'] != part.identify()['tip']
    try:
        part.move(61, 2)
        assert False
    except ValueError:
        pass
"#, 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.report.commands.len(), 1);
    }

    #[tokio::test]
    async fn restricted_default_program_runs_without_prefetched_tiles() {
        let f = Fixture::new(false, false);
        assert!(f.context().payload["world"].get("_tiles").is_none());
        let output = f.execute(include_str!("../../python/main.py"), 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.memory.unwrap()["calls"], 1);
    }

    #[tokio::test]
    async fn python_entry_queries_real_terrain_and_memory_survives_restart() {
        let f = Fixture::new(true, false);
        let code = include_str!("../../python/main.py");
        let output = f.execute(code, 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert!(output.report.logs.contains("测试生物 wall 1"));
        assert_eq!(output.memory.as_ref().unwrap()["calls"], 1);
        assert!(f.commit(0, output));
        let output = f.execute(code, 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.memory.as_ref().unwrap()["calls"], 2);
        assert!(f.commit(1, output));
        let restored = WorldDirectory::new_with_storage(
            Arc::new(create_default_terrain_registry().unwrap()),
            f.root.join("worlds"),
        )
        .unwrap();
        let organisms = restored.list_organisms(f.metadata.id, 7).unwrap();
        assert_eq!(organisms[0].ai.memory["calls"], 2);
        assert_eq!(organisms[0].ai.calls, 2);
    }

    #[test]
    fn query_permissions_are_checked_by_server_and_other_ai_state_is_private() {
        let f = Fixture::new(false, false);
        let context = f.context();
        assert_eq!(
            context.query("get_tile", &json!({"x": 1, "y": 0}))["error"]["code"],
            "FORBIDDEN"
        );
        assert_eq!(
            context.query("get_tile", &json!({"x": 0, "y": 0}))["error"]["code"],
            "FORBIDDEN"
        );
        assert_eq!(
            context.query("get_tiles", &json!({"points": [{"x": 0, "y": 0}]}))["error"]["code"],
            "FORBIDDEN"
        );
        assert!(
            context
                .query("get_tile", &json!({"x": i64::MAX, "y": 0}))
                .get("error")
                .is_some()
        );
        let others = context.query("get_organisms", &json!({"offset": 0, "limit": 100}));
        assert_eq!(others["data"].as_array().unwrap().len(), 1);
        assert!(others["data"][0].get("ai").is_none());
        assert!(others["data"][0].get("component_states").is_none());
        let full = Fixture::new(false, true);
        assert_eq!(full.context().payload["world"]["mode"], "simple");
        assert!(
            full.context()
                .query("get_tile", &json!({"x": 10, "y": 10}))
                .get("data")
                .is_some()
        );
        let restored = WorldDirectory::new_with_storage(
            Arc::new(create_default_terrain_registry().unwrap()),
            full.root.join("worlds"),
        )
        .unwrap();
        assert!(
            restored
                .read_world(full.metadata.id, 7)
                .unwrap()
                .ai_full_visibility
        );
    }

    #[tokio::test]
    async fn sdk_is_read_only_and_inaccessible_tiles_raise_permission_error() {
        let f = Fixture::new(false, false);
        let output = f.execute("def main(game):\n    try:\n        game.me.position.x = 42\n    except AttributeError:\n        pass\n    else:\n        raise AssertionError('mutable me')\n    try:\n        game.world.get_tile(1, 0)\n    except PermissionError:\n        game.memory['restricted'] = True\n    assert game.tutorial is None\n    assert game.time.step == 1\n    assert len(game.me.components) == 1\n    assert game.world.get_organisms()[0].id == game.me.id\n", 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.memory.unwrap()["restricted"], true);
    }

    #[tokio::test]
    async fn errors_do_not_commit_partial_memory_and_old_results_cannot_overwrite_newer_state() {
        let f = Fixture::new(true, false);
        assert!(
            f.commit(
                0,
                f.execute("def main(game):\n    game.memory['value'] = 7\n", 5000, 256)
                    .await
            )
        );
        let output = f.execute("def main(game):\n    game.memory['value'] = 99\n    print('before failure')\n    raise ValueError('test error')\n", 5000, 256).await;
        assert!(!output.report.ok);
        assert!(output.report.logs.contains("before failure"));
        assert!(output.report.error.as_ref().unwrap().contains("test error"));
        assert!(output.memory.is_none());
        assert!(f.commit(1, output));
        assert_eq!(f.context().payload["memory"]["value"], 7);
        let stale = f
            .execute(
                "def main(game):\n    game.memory['value'] = 88\n",
                5000,
                256,
            )
            .await;
        assert!(!f.commit(0, stale));
        assert_eq!(f.context().payload["memory"]["value"], 7);
    }

    #[tokio::test]
    async fn stops_infinite_loops_and_rejects_query_budget_overruns() {
        let f = Fixture::new(true, false);
        let output = f
            .execute("def main(game):\n    while True:\n        pass\n", 500, 256)
            .await;
        assert!(!output.report.ok);
        assert_eq!(
            output.report.error.as_deref(),
            Some("AI execution timed out")
        );
        assert!(output.report.duration_ms < 5000);
        let output = f
            .execute(
                "def main(game):\n    for index in range(3):\n        game.world.get_tile(index + 1, 0)\n",
                5000,
                2,
            )
            .await;
        assert!(!output.report.ok);
        assert!(
            output
                .report
                .error
                .unwrap()
                .contains("query budget exceeded")
        );
    }

    #[tokio::test]
    async fn imports_helpers_from_the_instance_and_reloads_after_edits() {
        let f = Fixture::new(true, false);
        std::fs::write(f.root.join("program/brain.py"), "VALUE = 7\n").unwrap();
        let code = "import brain\ndef main(game):\n    game.memory['value'] = brain.VALUE\n";
        let output = f.execute(code, 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.memory.unwrap()["value"], 7);
        std::fs::write(f.root.join("program/brain.py"), "VALUE = 8\n").unwrap();
        let output = f.execute(code, 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.memory.unwrap()["value"], 8);
        assert!(!f.root.join("program/__pycache__").exists());
    }

    #[tokio::test]
    async fn validates_entry_memory_and_limits_logs() {
        let f = Fixture::new(true, false);
        for code in [
            "pass\n",
            "def main():\n    pass\n",
            "async def main(game):\n    pass\n",
            "def main(game):\n    game.memory['bad'] = float('nan')\n",
            "def main(game):\n    game.memory['huge'] = 'x' * 20000\n",
        ] {
            let output = f.execute(code, 5000, 256).await;
            assert!(!output.report.ok, "{code}");
            assert!(output.memory.is_none());
        }
        let output = f
            .execute("def main(game):\n    print('x' * 1000000)\n", 5000, 256)
            .await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.report.logs.len(), 16384);
    }

    #[tokio::test]
    async fn failed_save_keeps_ai_memory_and_report_unchanged() {
        let f = Fixture::new(true, false);
        let output = f
            .execute("def main(game):\n    game.memory['value'] = 7\n", 5000, 256)
            .await;
        assert!(output.report.ok);
        let before = f.worlds.read_world(f.metadata.id, 7).unwrap();
        std::fs::remove_dir_all(f.root.join("worlds")).unwrap();
        std::fs::write(f.root.join("worlds"), b"blocked").unwrap();
        assert!(
            f.worlds
                .commit_ai(f.metadata.id, f.id, 7, 0, output.report, output.memory)
                .is_err()
        );
        assert_eq!(f.worlds.read_world(f.metadata.id, 7).unwrap(), before);
    }

    #[tokio::test]
    async fn identical_sources_keep_instance_paths_resources_and_scratch_separate() {
        let first = Fixture::new(true, false);
        let second = Fixture::new(true, false);
        let runtime = test_runtime(5000, 256, 8);
        for (fixture, value) in [(&first, "one"), (&second, "two"), (&first, "one")] {
            let root = fixture.root.join("program");
            std::fs::write(root.join("data.txt"), value).unwrap();
            std::fs::write(root.join("main.py"), r#"
from pathlib import Path
count = 0
def main(game):
    global count
    count += 1
    def nested():
        return nested.__code__.co_filename
    assert count == 1 and nested() == __file__ == main.__code__.co_filename
    assert not Path('previous').exists()
    Path('previous').write_text('private')
    game.memory['value'] = Path(__file__).with_name('data.txt').read_text()
"#).unwrap();
            let result = run_fixture(&runtime, fixture).await;
            assert!(result.report.ok, "{:?}", result.report);
            assert_eq!(result.memory.unwrap()["value"], value);
        }
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn snapshot_generation_rechecks_siblings_after_edits_and_replacements() {
        let f = Fixture::new(true, false);
        let a = f.root.join("program");
        let b = f.root.join("second");
        std::fs::create_dir(&b).unwrap();
        for root in [&a, &b] {
            std::fs::write(root.join("main.py"), "def main(game): pass").unwrap();
            std::fs::create_dir(root.join("lib")).unwrap();
            std::fs::write(root.join("lib/data"), "abc").unwrap();
        }
        let runtime = test_runtime(5000, 256, 8);
        let lock = Arc::new(RwLock::new(()));
        let (_, first, _) = runtime.snapshot(&a, lock.clone()).await.unwrap();
        runtime.snapshot(&b, lock.clone()).await.unwrap();
        #[cfg(windows)]
        {
            // NTFS may publish the directory's initial last-write timestamp
            // during the first metadata scan. Revalidate such a generation.
            let clean = || runtime.snapshots.lock().unwrap().get(&a).unwrap().stamp.clean();
            for _ in 0..4 {
                if clean() { break; }
                runtime.snapshot(&a, lock.clone()).await.unwrap();
            }
            assert!(clean());
        }
        assert!(runtime.snapshot(&a, lock.clone()).await.unwrap().2);
        std::fs::write(a.join("lib/data"), "def").unwrap();
        std::fs::write(b.join("lib/data"), "ghi").unwrap();
        let (next, version, hit) = runtime.snapshot(&a, lock.clone()).await.unwrap();
        assert!(!hit);
        assert_ne!(first, version);
        assert_eq!(std::fs::read(next.path.join("lib/data")).unwrap(), b"def");
        assert!(!runtime.snapshot(&b, lock.clone()).await.unwrap().2);
        std::fs::rename(&a, f.root.join("old")).unwrap();
        std::fs::rename(&b, &a).unwrap();
        let (next, _, hit) = runtime.snapshot(&a, lock).await.unwrap();
        assert!(!hit);
        assert_eq!(std::fs::read(next.path.join("lib/data")).unwrap(), b"ghi");
    }

    #[tokio::test]
    async fn layout_hits_keep_live_state_and_invalidate_structure() {
        let f = Fixture::new(true, false);
        let mut runtime = test_runtime(5000, 256, 4);
        runtime.config.shared_compile = false;
        let path = f.root.join("program");
        std::fs::write(
            path.join("main.py"),
            r#"
def main(game):
    key = game.me.composition.root_body
    part = game.me.components[key]
    state = game.me.component_states[key]
    assert part.properties.max_durability == state.properties.max_durability
    assert part.energy_mj == state.energy_mj and not hasattr(game.me, 'ai')
    game.memory['energy'] = part.energy_mj
    game.memory['capacity'] = part.container.gas_capacity_ul
    game.memory['angle'] = part.placement.rotation_mdeg
    game.memory['maximum'] = state.properties.max_durability
"#,
        )
        .unwrap();
        let cold = run_fixture(&runtime, &f).await;
        assert!(cold.report.ok, "{:?}", cold.report.error);
        assert!(!cold.report.metrics.layout_cache_hit);
        assert!(!cold.report.metrics.shared_code_hit);
        let mut world = (*f.worlds.read_world(f.metadata.id, 7).unwrap()).clone();
        let lock = Arc::new(RwLock::new(()));
        for (i, hit) in [true, false, false, false, true].into_iter().enumerate() {
            let o = world.organisms.get_mut(&f.id).unwrap();
            let key = o.composition.root_body.unwrap();
            let state = o.component_states.get_mut(&key).unwrap();
            state.energy_mj = i as u64;
            if i == 1 {
                state.container.gas_capacity_ul += 5;
            }
            if i == 2 {
                state.properties.max_durability += 3;
            }
            let part = o.composition.components.get_mut(&key).unwrap();
            if i == 3 {
                part.placement.rotation_mdeg += 30;
            }
            let expected = (
                state.container.gas_capacity_ul,
                state.properties.max_durability,
                part.placement.rotation_mdeg,
            );
            let mut context = f.context();
            context.world = Arc::new(world.clone());
            context.payload["me"] = layout::dynamic_me(context.organism());
            let output = runtime.run(&path, lock.clone(), context).await.unwrap();
            assert!(output.report.ok, "{:?}", output.report.error);
            assert_eq!(output.report.metrics.layout_cache_hit, hit);
            let memory = output.memory.unwrap();
            assert_eq!(memory["energy"], i);
            assert_eq!(memory["capacity"], expected.0);
            assert_eq!(memory["maximum"], expected.1);
            assert_eq!(memory["angle"], expected.2);
        }
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn new_worker_reuses_compiled_entry_and_helper_with_fresh_globals() {
        let f = Fixture::new(true, false);
        let runtime = test_runtime(5000, 256, 8);
        let path = f.root.join("program");
        std::fs::write(path.join("brain.py"), "value = 9").unwrap();
        std::fs::write(
            path.join("main.py"),
            r#"
import brain
def main(game):
    assert main.__code__.co_filename == __file__
    assert brain.value == 9
    brain.value += 1
    game.memory['value'] = brain.value
"#,
        )
        .unwrap();
        let first = run_fixture(&runtime, &f).await;
        assert!(first.report.ok, "{:?}", first.report.error);
        assert!(first.report.metrics.shared_code_hit);
        let mut old = runtime.idle.lock().unwrap().pop().unwrap();
        let next = run_fixture(&runtime, &f).await;
        assert!(next.report.ok, "{:?}", next.report.error);
        assert_ne!(old.pid(), next.report.metrics.worker_pid);
        assert!(!next.report.metrics.code_cache_hit);
        assert!(next.report.metrics.shared_code_hit);
        assert!(!next.report.metrics.layout_cache_hit);
        let warm = run_fixture(&runtime, &f).await;
        assert!(warm.report.ok);
        assert!(warm.report.metrics.code_cache_hit);
        assert!(!warm.report.metrics.shared_code_hit);
        assert!(warm.report.metrics.layout_cache_hit);
        old.stop().await;
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn pooled_calls_cache_code_but_reset_modules_and_invalidate_same_size_edits() {
        let f = Fixture::new(true, false);
        let other = Fixture::new(true, false);
        let runtime = test_runtime(5000, 256, 1);
        let code = "import brain\ncount = 0\ndef main(game):\n    global count\n    count += 1\n    brain.count += 1\n    assert count == brain.count == 1\n    game.memory['value'] = brain.VALUE\n    game.memory['calls'] = game.memory.get('calls', 0) + 1\n";
        for fixture in [&f, &other] {
            std::fs::write(fixture.root.join("program/main.py"), code).unwrap();
            std::fs::write(
                fixture.root.join("program/brain.py"),
                "count = 0\nVALUE = 7\n",
            )
            .unwrap();
        }
        let cold = run_fixture(&runtime, &f).await;
        assert!(cold.report.ok, "{:?}", cold.report);
        let cold_metrics = cold.report.metrics.clone();
        assert!(!cold_metrics.code_cache_hit);
        assert!(f.commit(0, cold));
        let warm = run_fixture(&runtime, &f).await;
        assert!(warm.report.ok, "{:?}", warm.report);
        assert_eq!(warm.memory.as_ref().unwrap()["calls"], 2);
        assert!(warm.report.metrics.snapshot_cache_hit);
        assert!(warm.report.metrics.code_cache_hit);
        assert!(warm.report.metrics.worker_reused);
        assert_eq!(cold_metrics.worker_pid, warm.report.metrics.worker_pid);
        eprintln!(
            "AI cold total={}us startup={}us; warm total={}us snapshot={}us load={}us execution={}us",
            cold_metrics.total_us,
            cold_metrics.startup_us,
            warm.report.metrics.total_us,
            warm.report.metrics.snapshot_us,
            warm.report.metrics.load_us,
            warm.report.metrics.execution_us
        );
        let isolated = run_fixture(&runtime, &other).await;
        assert!(isolated.report.ok, "{:?}", isolated.report);
        assert_eq!(isolated.memory.unwrap()["calls"], 1);
        let evicted = run_fixture(&runtime, &f).await;
        assert!(evicted.report.ok, "{:?}", evicted.report);
        assert!(!evicted.report.metrics.snapshot_cache_hit);
        assert!(!evicted.report.metrics.code_cache_hit);
        std::fs::write(f.root.join("program/brain.py"), "count = 0\nVALUE = 8\n").unwrap();
        let edited = run_fixture(&runtime, &f).await;
        assert!(edited.report.ok, "{:?}", edited.report);
        assert_eq!(edited.memory.unwrap()["value"], 8);
        assert_ne!(
            cold_metrics.code_version,
            edited.report.metrics.code_version
        );
        assert!(!edited.report.metrics.snapshot_cache_hit);
        assert!(!edited.report.metrics.code_cache_hit);
        runtime.shutdown().await;
    }

    #[test]
    fn large_ai_pool_and_cache_limits() {
        let runtime = AiRuntime::new(AiConfig { workers: 32, ..Default::default() }).unwrap();
        assert_eq!(runtime.gate.available_permits(), 32);
        assert_eq!(runtime.config.cache_entries, 10_000);
        assert!(runtime.snapshots.lock().unwrap().is_empty());
        for (workers, cache_entries) in [(0, 8), (1, 0), (1, 10_001)] {
            assert!(AiRuntime::new(AiConfig {
                workers, cache_entries, ..Default::default()
            }).is_err());
        }
    }

    fn test_runtime(timeout_ms: u64, max_queries: usize, cache_entries: usize) -> AiRuntime {
        AiRuntime::new(AiConfig {
            enabled: true,
            python: std::env::var("LIFE_PAPER_TEST_PYTHON").unwrap_or_else(|_| "python".into()),
            timeout_ms,
            max_queries,
            cache_entries,
            workers: 2,
            ..Default::default()
        })
        .unwrap()
    }

    async fn run_fixture(runtime: &AiRuntime, f: &Fixture) -> AiOutput {
        runtime
            .run(
                &f.root.join("program"),
                Arc::new(RwLock::new(())),
                f.context(),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn batch_queries_preserve_order_cache_duplicates_and_enforce_budget() {
        let f = Fixture::new(true, false);
        let runtime = test_runtime(5000, 2, 8);
        std::fs::write(f.root.join("program/main.py"), "def main(game):\n    tiles = game.world.get_tiles([(2, 0), (0, 0), (1, 0), (2, 0)])\n    assert [tile.x for tile in tiles] == [2, 0, 1, 2]\n    for _ in range(10):\n        assert game.world.get_tile(2, 0).x == 2\n    assert game.world.get_tiles([(1, 0)])[0].x == 1\n").unwrap();
        let output = run_fixture(&runtime, &f).await;
        assert!(output.report.ok, "{:?}", output.report);
        std::fs::write(
            f.root.join("program/main.py"),
            "def main(game):\n    game.world.get_tiles([(1, 0), (2, 0), (3, 0)])\n",
        )
        .unwrap();
        let output = run_fixture(&runtime, &f).await;
        assert!(!output.report.ok);
        assert!(
            output
                .report
                .error
                .unwrap()
                .contains("query budget exceeded")
        );
        let normal = Fixture::new(false, false);
        let context = normal.context();
        let denied = context.query(
            "get_tiles",
            &json!({"points": [{"x": 0, "y": 0}, {"x": 1, "y": 0}]}),
        );
        assert_eq!(denied["error"]["code"], "FORBIDDEN");
        assert!(denied.get("data").is_none());
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn worker_is_replaced_after_timeout_and_packages_reload() {
        let f = Fixture::new(true, false);
        let runtime = test_runtime(1000, 256, 8);
        std::fs::write(
            f.root.join("program/main.py"),
            "def main(game):\n    while True: pass\n",
        )
        .unwrap();
        let timed_out = run_fixture(&runtime, &f).await;
        assert!(!timed_out.report.ok);
        assert!(timed_out.report.error.unwrap().contains("timed out"));
        std::fs::create_dir(f.root.join("program/pkg")).unwrap();
        std::fs::write(
            f.root.join("program/pkg/__init__.py"),
            "from .helper import VALUE\n",
        )
        .unwrap();
        std::fs::write(f.root.join("program/pkg/helper.py"), "VALUE = 9\n").unwrap();
        std::fs::create_dir(f.root.join("program/namespace")).unwrap();
        std::fs::write(f.root.join("program/namespace/helper.py"), "VALUE = 4\n").unwrap();
        std::fs::write(f.root.join("program/main.py"), "import pkg\nimport namespace.helper\ndef main(game):\n    assert pkg.VALUE == 9\n    assert namespace.helper.VALUE == 4\n").unwrap();
        let output = run_fixture(&runtime, &f).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert!(!output.report.metrics.worker_reused);
        assert_ne!(
            timed_out.report.metrics.worker_pid,
            output.report.metrics.worker_pid
        );
        let output = run_fixture(&runtime, &f).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert!(output.report.metrics.code_cache_hit);
        runtime.shutdown().await;
    }

    fn batch_requests(f: &Fixture, programs: &[&str]) -> Vec<(PathBuf, AiContext)> {
        programs
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let path = f.root.join(format!("instance-{index}"));
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("main.py"), source).unwrap();
                (path, f.context())
            })
            .collect()
    }

    #[tokio::test]
    async fn batch_keeps_memory_errors_and_query_budgets_per_program() {
        let f = Fixture::new(true, true);
        let runtime = test_runtime(5000, 1, 8);
        let jobs = batch_requests(
            &f,
            &[
                "def main(game):\n    game.world.get_tile(9, 9)\n    game.memory['a'] = 1",
                "def main(game):\n    game.memory['leak'] = True\n    raise ValueError('only me')",
                "def main(game):\n    assert not game.memory\n    game.world.get_tile(2, 3)\n    game.memory['b'] = 2",
            ],
        );
        let results = runtime.run_batch(jobs, Arc::new(RwLock::new(()))).await;
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].memory.as_ref().unwrap()["a"], 1);
        assert!(
            results[1]
                .report
                .error
                .as_ref()
                .unwrap()
                .contains("only me")
        );
        assert!(results[1].memory.is_none());
        assert_eq!(results[2].memory.as_ref().unwrap()["b"], 2);
        assert!(
            results
                .iter()
                .all(|r| r.report.metrics.worker_pid == results[0].report.metrics.worker_pid)
        );
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn batch_timeout_restarts_only_the_unstarted_suffix() {
        let f = Fixture::new(true, false);
        let mut runtime = test_runtime(5000, 2, 8);
        runtime.warm_up().await.unwrap();
        runtime.config.timeout_ms = 400;
        let jobs = batch_requests(
            &f,
            &[
                "import time\ndef main(game):\n    time.sleep(.23)\n    game.memory['value'] = 1",
                "import time\ndef main(game):\n    time.sleep(.23)\n    game.memory['value'] = 2",
                "def main(game):\n    while True: pass",
                "def main(game):\n    game.memory['value'] = 4",
            ],
        );
        let results = runtime.run_batch(jobs, Arc::new(RwLock::new(()))).await;
        assert_eq!(results.len(), 4);
        for i in [0, 1, 3] {
            assert_eq!(results[i].memory.as_ref().unwrap()["value"], i + 1);
        }
        assert_eq!(
            results[2].report.error.as_deref(),
            Some("AI execution timed out")
        );
        assert_eq!(
            results[1].report.metrics.worker_pid,
            results[2].report.metrics.worker_pid
        );
        assert_ne!(
            results[2].report.metrics.worker_pid,
            results[3].report.metrics.worker_pid
        );
        assert!(runtime.running.lock().unwrap().is_empty());
        assert_eq!(runtime.gate.available_permits(), 2);
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn affinity_handoffs_preserve_capacity_and_yield_to_fifo() {
        let runtime = Arc::new(test_runtime(5000, 256, 8));
        runtime.warm_up().await.unwrap();
        let mut worker = runtime.idle.lock().unwrap().pop().unwrap();
        let pid = worker.pid();
        let other = runtime.gate.clone().acquire_owned().await.unwrap();
        let mut permit = runtime.gate.clone().acquire_owned().await.unwrap();
        for turn in 0..4 {
            let pool = runtime.clone();
            let task = tokio::spawn(async move { pool.acquire_worker(pid, None).await.unwrap() });
            tokio::time::timeout(Duration::from_secs(2), async {
                while runtime.affinity.lock().unwrap().waiting.is_empty() {
                    tokio::task::yield_now().await;
                }
            }).await.unwrap();
            let unused = runtime.affinity.lock().unwrap().handoff((worker, permit));
            assert_eq!(unused.is_some(), turn == 3);
            if let Some((returned, slot)) = unused {
                runtime.idle.lock().unwrap().push(returned);
                drop(slot);
            }
            let (assigned, slot) = tokio::time::timeout(Duration::from_secs(2), task)
                .await.unwrap().unwrap();
            worker = assigned.unwrap();
            permit = slot;
            assert_eq!(worker.pid(), pid);
            assert_eq!(runtime.gate.available_permits(), 0);
        }
        drop((other, permit));
        assert_eq!(runtime.gate.available_permits(), 2);
        worker.stop().await;
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn scheduled_snapshot_can_finish_while_workers_are_busy() {
        let f = Fixture::new(true, false);
        let source = f.root.join("program");
        std::fs::write(source.join("main.py"), "def main(game): pass").unwrap();
        let runtime = Arc::new(test_runtime(5000, 256, 8));
        let storage = Arc::new(RwLock::new(()));
        let reader = storage.read().await;
        let all_workers = runtime
            .gate
            .acquire_many(runtime.config.workers as u32)
            .await
            .unwrap();
        let task = {
            let pool = runtime.clone();
            let lock = storage.clone();
            let path = source.clone();
            let context = f.context();
            tokio::spawn(async move { pool.run_scheduled(&path, lock, context).await })
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            while !runtime.snapshots.lock().unwrap().contains_key(&source) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!task.is_finished());
        drop(reader);
        // A queued decision must not retain storage access while waiting for Python.
        let writer = tokio::time::timeout(Duration::from_secs(3), storage.write())
            .await
            .unwrap();
        drop(writer);
        task.abort();
        assert!(task.await.err().unwrap().is_cancelled());
        drop(all_workers);
        assert!(runtime.running.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pool_limits_concurrency_and_releases_cancelled_instances() {
        let f = Fixture::new(true, false);
        let other = Fixture::new(true, false);
        let runtime = Arc::new(test_runtime(5000, 256, 8));
        runtime.warm_up().await.unwrap();
        for fixture in [&f, &other] {
            std::fs::write(
                fixture.root.join("program/main.py"),
                "import time\ndef main(game):\n    time.sleep(0.1)\n",
            )
            .unwrap();
        }
        let lock = Arc::new(RwLock::new(()));
        let guard = lock.clone().write_owned().await;
        let start = |fixture: &Fixture| {
            let runtime = runtime.clone();
            let source = fixture.root.join("program");
            let context = fixture.context();
            let lock = lock.clone();
            tokio::spawn(async move { runtime.run(&source, lock, context).await })
        };
        let first = start(&f);
        tokio::time::timeout(Duration::from_secs(2), async {
            while runtime.running.lock().unwrap().len() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let duplicate = runtime
            .run(&f.root.join("program"), lock.clone(), f.context())
            .await
            .err()
            .unwrap();
        assert!(duplicate.is::<AiBusy>());
        let second = start(&other);
        tokio::time::timeout(Duration::from_secs(2), async {
            while runtime.running.lock().unwrap().len() != 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let full = runtime
            .run(&f.root.join("program"), lock.clone(), f.context())
            .await
            .err()
            .unwrap();
        assert!(full.is::<AiBusy>());
        first.abort();
        assert!(first.await.err().unwrap().is_cancelled());
        assert!(
            !runtime
                .running
                .lock()
                .unwrap()
                .contains(&f.root.join("program"))
        );
        let replacement = start(&f);
        drop(guard);
        let a = replacement.await.unwrap().unwrap();
        let b = second.await.unwrap().unwrap();
        assert!(a.report.ok, "{:?}", a.report);
        assert!(b.report.ok, "{:?}", b.report);
        assert_ne!(a.report.metrics.worker_pid, b.report.metrics.worker_pid);
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn python_reaction_validates_mass_and_records_fraction() {
        let f = Fixture::with_components(true, false, &["reaction_structure_1"]);
        let code = r#"def main(game):
    part = next(p for p in game.me.components.values() if p.component == 'reaction_structure_1')
    try:
        part.react({'water': 18}, {'oxygen': 16})
        raise AssertionError('accepted unbalanced recipe')
    except ValueError:
        pass
    assert part.react({'monosaccharide':30, 'oxygen':32}, {'water':18, 'carbon_dioxide':44}, 0.5) == 0.5
"#;
        let output = f.execute(code, 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.report.commands.len(), 1);
        assert!(matches!(output.report.commands[0].action,
            crate::domain::organism_component::ComponentAction::React { fraction: 0.5, .. }));
    }

    #[tokio::test]
    async fn component_controls_preserve_requested_rates_and_commit_independent_outputs() {
        use crate::domain::organism_component::ComponentAction;
        let f = Fixture::with_components(
            true,
            false,
            &["jet_organ_1", "absorption_organ_1", "photosensor_organ_1"],
        );
        let code = "def main(game):\n    parts = {part.component: part for part in game.me.components.values()}\n    jet = parts['jet_organ_1']\n    absorber = parts['absorption_organ_1']\n    assert not hasattr(parts['small_body_1'], 'jet')\n    assert jet.jet('water', 31) == 31\n    assert absorber.absorb_air(2.5) == 2.5\n    assert absorber.absorb_matter(13.25) == 13.25\n    assert jet.durability == 50\n    assert game.me.components[jet.id] is jet\n    try:\n        jet.durability = 0\n        raise AssertionError('state must remain read-only')\n    except AttributeError:\n        pass\n    try:\n        parts['photosensor_organ_1'].get_vision()\n        raise AssertionError('vision is not simulated yet')\n    except NotImplementedError:\n        pass\n    game.memory['controlled'] = True\n";
        let output = f.execute(code, 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.report.commands.len(), 2);
        assert!(
            matches!(&output.report.commands[0].action, ComponentAction::Jet { material, rate_mg_per_tick, angle_deg } if material == "water" && *rate_mg_per_tick == 31.0 && *angle_deg == 0.0)
        );
        assert_eq!(
            output.report.commands[1].action,
            ComponentAction::AbsorbMatter {
                rate_mg_per_tick: 13.25
            }
        );
        let commands = output.report.commands.clone();
        assert!(f.commit(0, output));
        let world = f.worlds.read_world(f.metadata.id, 7).unwrap();
        let organism = &world.organisms[&f.id];
        assert_eq!(organism.ai.pending_commands, commands);
        let motion = organism.motion.as_ref().unwrap();
        assert_eq!(
            motion.velocity_x.hypot(motion.velocity_y),
            0.0,
            "empty water inventory must not generate thrust"
        );
        assert!(
            organism
                .component_states
                .values()
                .all(|state| state.energy_mj <= state.properties.energy_capacity_mj)
        );
        let restored = WorldDirectory::new_with_storage(
            Arc::new(create_default_terrain_registry().unwrap()),
            f.root.join("worlds"),
        )
        .unwrap();
        assert_eq!(
            restored.list_organisms(f.metadata.id, 7).unwrap()[0]
                .ai
                .pending_commands,
            commands
        );
        let failed = f.execute("def main(game):\n    jet = next(part for part in game.me.components.values() if part.component == 'jet_organ_1')\n    jet.jet('water', 200)\n    game.memory['controlled'] = False\n    raise RuntimeError('abort')\n", 5000, 256).await;
        assert!(!failed.report.ok);
        assert!(failed.report.commands.is_empty());
        assert!(f.commit(1, failed));
        let current = f.context();
        assert_eq!(current.organism().ai.pending_commands, commands);
        assert_eq!(current.organism().ai.memory["controlled"], true);
        let output = f.execute("def main(game):\n    pass\n", 5000, 256).await;
        assert!(f.commit(2, output));
        assert!(f.context().organism().ai.pending_commands.is_empty());
    }

    #[tokio::test]
    async fn python_in_place_jet_validates_and_overwrites_normal_jet() {
        use crate::domain::organism_component::ComponentAction;
        let f = Fixture::with_components(true, false, &["jet_organ_1"]);
        let output = f.execute("def main(game):\n    jet = next(p for p in game.me.components.values() if p.component == 'jet_organ_1')\n    assert not hasattr(next(p for p in game.me.components.values() if p.component == 'small_body_1'), 'jet_in_place')\n    for material, rate in [('unknown', 20), ('water', -1), ('water', 201), ('water', True), ('water', float('nan')), (None, 20)]:\n        try:\n            jet.jet_in_place(material, rate)\n        except (TypeError, ValueError):\n            pass\n        else:\n            raise AssertionError('invalid discharge accepted')\n    jet.jet('water', 200)\n    assert jet.jet_in_place('water', 31) == 31\n", 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.report.commands.len(), 1);
        assert!(
            matches!(&output.report.commands[0].action, ComponentAction::JetInPlace { material, rate_mg_per_tick: 31.0 } if material == "water")
        );
        let saved = serde_json::to_value(&output.report.commands).unwrap();
        let restored: Vec<crate::domain::organism_component::ComponentCommand> =
            serde_json::from_value(saved).unwrap();
        assert_eq!(restored, output.report.commands);
        let context = f.context();
        let id = output.report.commands[0].component_id;
        assert!(context.component_command(&json!({"component_id": id, "method": "jet_in_place", "material": "water", "rate_mg_per_tick": 20, "angle_deg": 0})).is_err());
        let output = f.execute("def main(game):\n    jet = next(p for p in game.me.components.values() if p.component == 'jet_organ_1')\n    jet.jet_in_place('water', 100)\n    jet.jet('water', 0)\n", 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.report.commands.len(), 1);
        assert!(matches!(
            output.report.commands[0].action,
            ComponentAction::Jet {
                rate_mg_per_tick: 0.0,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn python_jet_records_deflection_and_rejects_invalid_angles() {
        use crate::domain::organism_component::ComponentAction;
        let f = Fixture::with_components(true, false, &["jet_organ_1"]);
        let output = f.execute("def main(game):\n    jet = next(p for p in game.me.components.values() if p.component == 'jet_organ_1')\n    for angle in [True, float('nan'), '3', 5.1, -5.1]:\n        try:\n            jet.jet('water', 31, angle=angle)\n        except (TypeError, ValueError):\n            pass\n        else:\n            raise AssertionError('invalid angle accepted')\n    assert jet.jet('water', 31, angle=2.6) == 31\n", 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert!(matches!(
            output.report.commands[0].action,
            ComponentAction::Jet { angle_deg: 2.6, .. }
        ));
    }

    #[test]
    fn component_recording_validates_parameters_but_defers_durability_to_the_game_loop() {
        let f = Fixture::with_components(true, false, &["jet_organ_1", "absorption_organ_1"]);
        let mut context = f.context();
        let absorber = context
            .organism()
            .composition
            .components
            .values()
            .find(|p| p.component.as_str() == "absorption_organ_1")
            .unwrap()
            .id;
        for rate in [0.0, 0.5, 2.7, 5.0] {
            assert!(context.component_command(&json!({"component_id": absorber, "method": "absorb_air", "rate_ml_per_tick": rate})).is_ok());
        }
        for rate in [-1.0, 5.1] {
            assert!(context.component_command(&json!({"component_id": absorber, "method": "absorb_air", "rate_ml_per_tick": rate})).is_err());
        }
        assert!(context.component_command(&json!({"component_id": absorber, "method": "absorb_air", "rate_mg_per_tick": 2})).is_err());
        let id = context
            .organism()
            .composition
            .components
            .values()
            .find(|part| part.component.as_str() == "jet_organ_1")
            .unwrap()
            .id;
        let valid = json!({"component_id": id, "method": "jet", "material": "water", "rate_mg_per_tick": 31});
        assert!(context.component_command(&valid).is_ok());
        for angle in [-5.0, -2.4, 0.0, 5.0] {
            let mut request = valid.clone();
            request["angle_deg"] = json!(angle);
            assert!(context.component_command(&request).is_ok());
        }
        for angle in [-5.1, 5.1] {
            let mut request = valid.clone();
            request["angle_deg"] = json!(angle);
            assert!(context.component_command(&request).is_err());
        }
        for (field, value) in [
            ("component_id", json!(Uuid::new_v4())),
            ("method", json!("absorb_air")),
            ("material", json!("unknown_substance")),
            ("rate_mg_per_tick", json!(-1)),
            ("rate_mg_per_tick", json!(201)),
            ("rate_mg_per_tick", json!(true)),
            ("forged", json!(true)),
        ] {
            let mut request = valid.clone();
            request[field] = value;
            assert!(context.component_command(&request).is_err(), "{request}");
        }
        let organism_id = context.organism_id;
        Arc::make_mut(&mut context.world)
            .organisms.get_mut(&organism_id).unwrap()
            .component_states
            .get_mut(&id)
            .unwrap()
            .durability = 0;
        assert!(context.component_command(&valid).is_ok());
    }

    #[tokio::test]
    async fn latest_component_output_overwrites_the_rate_and_material_including_zero() {
        use crate::domain::organism_component::ComponentAction;
        let f = Fixture::with_components(true, false, &["jet_organ_1"]);
        // Resolve the legacy origin-on-wall spawn before checking zero thrust.
        let initial = f.metadata.world().unwrap();
        assert!(
            f.worlds
                .commit_tick(f.metadata.id, &initial, vec![])
                .unwrap()
        );
        let before = f.context().organism().clone();
        let output = f.execute("def main(game):\n    jet = next(part for part in game.me.components.values() if part.component == 'jet_organ_1')\n    jet.jet('water', 31)\n    jet.jet('oxygen', 0)\n", 5000, 256).await;
        assert!(output.report.ok, "{:?}", output.report);
        assert_eq!(output.report.commands.len(), 1);
        assert_eq!(
            output.report.commands[0].action,
            ComponentAction::Jet {
                material: "oxygen".into(),
                rate_mg_per_tick: 0.0,
                angle_deg: 0.0,
            }
        );
        let commands = output.report.commands.clone();
        assert!(f.commit(0, output));
        let after = f.context().organism().clone();
        assert_eq!(after.ai.pending_commands, commands);
        let root = before.composition.root_body.unwrap();
        for (id, state) in &before.component_states {
            let expected = if *id == root {
                state.energy_mj.saturating_sub(5)
            } else {
                state.energy_mj
            };
            assert_eq!(after.component_states[id].energy_mj, expected);
        }
        assert_eq!(before.position, after.position);
        assert_eq!(before.rotation_mdeg, after.rotation_mdeg);
    }

    #[tokio::test]
    async fn disabled_runtime_rejects_calls_before_starting_python() {
        let f = Fixture::new(true, false);
        let runtime = AiRuntime::new(AiConfig::default()).unwrap();
        let error = runtime
            .run(
                &f.root.join("program"),
                Arc::new(RwLock::new(())),
                f.context(),
            )
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("disabled"));
        assert!(!f.root.join("program/main.py").exists());
    }
}
