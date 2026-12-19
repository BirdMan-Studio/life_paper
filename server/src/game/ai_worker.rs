use super::ai::{AiContext, AiOutput};
use crate::{
    config::AiConfig,
    domain::organism::{AiRunMetrics, AiRunReport},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, PipeReader, PipeWriter, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::process::{Child, Command};

pub(super) struct Worker {
    child: Child,
    pipes: Option<Pipes>,
    _workspace: WorkerWorkspace,
}

#[derive(Clone)]
pub(super) struct Call {
    pub context: Arc<AiContext>,
    pub artifact: Option<Arc<super::ai::compiler::Artifact>>,
    pub layout: Arc<super::ai::layout::Layout>,
    pub program: PathBuf,
    pub metrics: AiRunMetrics,
    pub started: Instant,
}

struct Pipes {
    // Mirror the Python LRU in request order. A protocol error discards the
    // entire worker, including this directory of known versions.
    known: hashlink::LinkedHashMap<PathBuf, uuid::Uuid>,
    limit: usize,
    input: PipeWriter,
    output: BufReader<PipeReader>,
}

struct WorkerWorkspace(PathBuf);
impl Drop for WorkerWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Worker {
    pub async fn start(config: &AiConfig) -> anyhow::Result<Self> {
        let (stdin, input) = std::io::pipe()?;
        let (output, stdout) = std::io::pipe()?;
        let mut command = Command::new(&config.python);
        command
            .args([
                "-I",
                "-u",
                "-X",
                "utf8",
                "-c",
                include_str!("../../python/worker.py"),
            ])
            .current_dir(std::env::temp_dir())
            .env_clear()
            .stdin(stdin)
            .stdout(stdout)
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let workspace = WorkerWorkspace(
            std::env::temp_dir().join(format!("life-paper-ai-worker-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&workspace.0)?;
        let child = command.spawn()?;
        drop(command); // Do not retain the child ends: exit must produce EOF.
        let init = json!({"sdk": include_str!("../../python/life_game.py"),
            "cache_entries": config.cache_entries, "workspace": workspace.0});
        let limit = config.cache_entries;
        let handshake = tokio::task::spawn_blocking(move || {
            let mut pipes = Pipes {
                known: Default::default(),
                limit,
                input,
                output: BufReader::new(output),
            };
            pipes.send(&init)?;
            let (ready, _) = pipes.receive()?;
            anyhow::ensure!(ready["type"] == "ready", "invalid AI worker handshake");
            Ok::<_, anyhow::Error>(pipes)
        });
        let pipes = tokio::time::timeout(
            std::time::Duration::from_millis(config.timeout_ms),
            handshake,
        )
        .await???;
        Ok(Self {
            child,
            pipes: Some(pipes),
            _workspace: workspace,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id().unwrap_or_default()
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub async fn stop(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }

    // One pipe task and one request frame per batch. Results stream back
    // individually. The async owner alone authorizes starting the next item,
    // so a timeout can never cause an already executed suffix to be replayed.
    pub async fn execute(&mut self, calls: Vec<Call>, config: &AiConfig) -> (Vec<AiOutput>, bool) {
        let count = calls.len();
        let mut pipes = self.pipes.take().expect("worker already executing");
        let max_queries = config.max_queries;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::task::spawn_blocking(move || -> anyhow::Result<Pipes> {
            let mut started = Instant::now();
            let ids = pipes.submit(&calls)?;
            for (i, (call, id)) in calls.into_iter().zip(ids).enumerate() {
                if i != 0 {
                    started = Instant::now();
                    pipes.input.write_all(b"next\n")?;
                }
                let mut metrics = call.metrics;
                let (mut output, reusable) =
                    pipes.exchange(&call.context, &id, max_queries, &mut metrics)?;
                metrics.roundtrip_us = started.elapsed().as_micros() as u64;
                metrics.total_us = call.started.elapsed().as_micros() as u64;
                output.report.duration_ms = metrics.total_us / 1000;
                output.report.metrics = metrics;
                let (resume, ack) = tokio::sync::oneshot::channel::<()>();
                if tx.send((output, reusable, resume)).is_err() || !reusable {
                    break;
                }
                if i + 1 < count && ack.blocking_recv().is_err() {
                    break;
                }
            }
            Ok(pipes)
        });
        let mut completed = Vec::with_capacity(count);
        let limit = Duration::from_millis(config.timeout_ms);
        while completed.len() < count {
            match tokio::time::timeout(limit, rx.recv()).await {
                Ok(Some((output, reusable, resume))) => {
                    completed.push(output);
                    if !reusable {
                        return (completed, false);
                    }
                    let _ = resume.send(());
                }
                Ok(None) => break,
                Err(_) => {
                    completed.push(AiOutput::failed("AI execution timed out".into()));
                    return (completed, false);
                }
            }
        }
        match task.await {
            Ok(Ok(pipes)) if completed.len() == count => {
                self.pipes = Some(pipes);
                (completed, true)
            }
            result => {
                let reason = match result {
                    Ok(Err(e)) => e.to_string(),
                    Err(e) => e.to_string(),
                    _ => "AI worker exited before batch completion".into(),
                };
                if completed.len() < count {
                    completed.push(AiOutput::failed(reason));
                }
                (completed, false)
            }
        }
    }
}

impl Pipes {
    fn send(&mut self, message: &impl serde::Serialize) -> anyhow::Result<()> {
        let mut bytes = serde_json::to_vec(message)?;
        bytes.push(b'\n');
        self.input.write_all(&bytes)?;
        Ok(())
    }

    fn receive(&mut self) -> anyhow::Result<(Value, usize)> {
        let mut line = Vec::new();
        loop {
            let buffer = self.output.fill_buf()?;
            anyhow::ensure!(!buffer.is_empty(), "AI worker exited without a result");
            let end = buffer.iter().position(|byte| *byte == b'\n');
            let length = end.map_or(buffer.len(), |index| index + 1);
            anyhow::ensure!(
                line.len() + length <= 128 * 1024,
                "AI protocol message too large"
            );
            line.extend_from_slice(&buffer[..length]);
            self.output.consume(length);
            if end.is_some() {
                break;
            }
        }
        Ok((serde_json::from_slice(&line)?, line.len()))
    }

    fn submit(&mut self, calls: &[Call]) -> anyhow::Result<Vec<String>> {
        #[derive(serde::Serialize)]
        struct Request<'a> {
            call_id: &'a str,
            context: &'a Value,
            #[serde(skip_serializing_if = "Option::is_none")]
            layout: Option<&'a super::ai::layout::Layout>,
            #[serde(skip_serializing_if = "Option::is_none")]
            artifact: Option<&'a str>,
            program: &'a Path,
            version: &'a str,
        }
        let ids: Vec<_> = calls
            .iter()
            .map(|_| uuid::Uuid::new_v4().to_string())
            .collect();
        let requests: Vec<_> = calls
            .iter()
            .zip(&ids)
            .map(|(call, id)| {
                let known = self.known.to_back(&call.program).copied();
                let changed = known != Some(call.layout.id);
                if changed {
                    self.known.insert(call.program.clone(), call.layout.id);
                    if self.known.len() > self.limit {
                        self.known.pop_front();
                    }
                }
                Request {
                    call_id: id,
                    context: &call.context.payload,
                    program: &call.program,
                    version: &call.metrics.code_version,
                    layout: changed.then_some(call.layout.as_ref()),
                    artifact: if known.is_none() {
                        call.artifact.as_ref().map(|a| a.data.as_str())
                    } else {
                        None
                    },
                }
            })
            .collect();
        self.send(&requests)?;
        Ok(ids)
    }

    fn exchange(
        &mut self,
        context: &AiContext,
        call_id: &str,
        max_queries: usize,
        metrics: &mut AiRunMetrics,
    ) -> anyhow::Result<(AiOutput, bool)> {
        let mut queries = 0usize;
        let mut commands = Vec::new();
        let mut received = 0;
        loop {
            let (message, size) = self.receive()?;
            received += size;
            anyhow::ensure!(
                received <= 1024 * 1024,
                "AI protocol output budget exceeded"
            );
            anyhow::ensure!(message["call_id"] == call_id, "stale AI worker message");
            match message["type"].as_str() {
                Some("query") => {
                    let method = message["method"].as_str().unwrap_or("");
                    let cost = if method == "get_tiles" {
                        message["params"]["points"]
                            .as_array()
                            .map_or(1, |points| points.len().max(1))
                    } else {
                        1
                    };
                    queries = queries.saturating_add(cost);
                    anyhow::ensure!(queries <= max_queries, "AI world query budget exceeded");
                    let started = Instant::now();
                    let response = if method == "component_command" {
                        match context.component_command(&message["params"]) {
                            Ok(command) => {
                                // Each actuator has one output per call; the last setting wins.
                                commands.retain(|previous: &crate::domain::organism_component::ComponentCommand| previous.component_id != command.component_id);
                                let response = json!({"data": command});
                                commands.push(command);
                                response
                            }
                            Err(error) => error,
                        }
                    } else if method == "identify" {
                        context.identify(&message["params"], &commands)
                    } else if method == "component_vision" {
                        json!({"error": {"code": "NOT_IMPLEMENTED", "message": "vision requires the world lighting and occlusion simulation"}})
                    } else {
                        context.query(method, &message["params"])
                    };
                    metrics.query_us += started.elapsed().as_micros() as u64;
                    self.send(&response)?;
                }
                Some("result") => {
                    let ok = message["ok"]
                        .as_bool()
                        .ok_or_else(|| anyhow::anyhow!("invalid AI result"))?;
                    let memory = if ok {
                        let memory = message["memory"]
                            .as_object()
                            .ok_or_else(|| anyhow::anyhow!("invalid AI memory"))?
                            .clone();
                        anyhow::ensure!(
                            serde_json::to_vec(&memory)?.len() <= 16384,
                            "AI memory exceeds 16 KiB"
                        );
                        Some(memory)
                    } else {
                        None
                    };
                    metrics.layout_cache_hit =
                        message["layout_cache_hit"].as_bool().unwrap_or(false);
                    metrics.shared_code_hit = message["shared_code_hit"].as_bool().unwrap_or(false);
                    metrics.code_cache_hit = message["code_cache_hit"].as_bool().unwrap_or(false);
                    metrics.load_us = message["load_us"].as_u64().unwrap_or_default();
                    metrics.execution_us = message["execution_us"].as_u64().unwrap_or_default();
                    return Ok((
                        AiOutput {
                            report: AiRunReport {
                                ok,
                                logs: message["logs"]
                                    .as_str()
                                    .unwrap_or("")
                                    .chars()
                                    .take(16384)
                                    .collect(),
                                error: if ok {
                                    None
                                } else {
                                    Some(
                                        message["error"]
                                            .as_str()
                                            .unwrap_or("AI execution failed")
                                            .chars()
                                            .take(8192)
                                            .collect(),
                                    )
                                },
                                duration_ms: 0,
                                commands: if ok { commands } else { Vec::new() },
                                metrics: Default::default(),
                            },
                            memory,
                        },
                        message["reusable"].as_bool().unwrap_or(false),
                    ));
                }
                _ => anyhow::bail!("invalid AI protocol message"),
            }
        }
    }
}
