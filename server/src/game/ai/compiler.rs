//! Bytecode is private to this runtime. Only a separate compile-only interpreter
//! may produce it; workers and player files never supply serialized code.
use crate::config::AiConfig;
use std::{
    path::Path,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Semaphore,
};

const MAX_BYTES: usize = 64 * 1024 * 1024;
type Sources = Vec<(String, String)>;

pub(in crate::game) struct Artifact {
    pub data: String,
    used: Arc<AtomicUsize>,
}

impl Drop for Artifact {
    fn drop(&mut self) {
        self.used.fetch_sub(self.data.len(), Ordering::Relaxed);
    }
}

struct Compiler {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Compiler {
    fn start(config: &AiConfig) -> std::io::Result<Self> {
        let mut command = Command::new(&config.python);
        command
            .args([
                "-I",
                "-S",
                "-u",
                "-X",
                "utf8",
                "-c",
                include_str!("../../../python/compiler.py"),
            ])
            .current_dir(std::env::temp_dir())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let mut child = command.spawn()?;
        Ok(Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        })
    }

    async fn compile(&mut self, root: &Path, files: Sources) -> anyhow::Result<String> {
        let mut request = serde_json::to_vec(&(root, files))?;
        request.push(b'\n');
        self.input.write_all(&request).await?;
        self.input.flush().await?;
        let mut line = String::new();
        self.output.read_line(&mut line).await?;
        anyhow::ensure!(
            line.ends_with('\n') && line.len() <= 132 * 1024,
            "bad compiler reply"
        );
        line.truncate(line.trim_end().len());
        Ok(line)
    }
}

pub(super) struct Pool {
    slots: Semaphore,
    idle: Mutex<Vec<Compiler>>,
    used: Arc<AtomicUsize>,
}

impl Pool {
    pub(super) fn new(workers: usize) -> Self {
        Self {
            slots: Semaphore::new(workers.min(3)),
            idle: Mutex::default(),
            used: Arc::default(),
        }
    }

    pub(super) async fn shutdown(&self) {
        let compilers = std::mem::take(&mut *self.idle.lock().unwrap());
        for mut compiler in compilers {
            let _ = compiler.child.kill().await;
        }
    }

    pub(super) async fn compile(
        &self,
        config: &AiConfig,
        root: &Path,
        files: Sources,
    ) -> Option<Arc<Artifact>> {
        let _slot = self.slots.acquire().await.ok()?;
        if self.used.load(Ordering::Relaxed) >= MAX_BYTES {
            return None;
        }
        let idle = self.idle.lock().unwrap().pop();
        let mut compiler = match idle {
            Some(c) => c,
            None => Compiler::start(config).ok()?,
        };
        // On timeout/cancellation discard both child and protocol state.
        let data = tokio::time::timeout(
            Duration::from_millis(config.timeout_ms),
            compiler.compile(root, files),
        )
        .await
        .ok()?
        .ok()?;
        self.idle.lock().unwrap().push(compiler);
        if data.is_empty() {
            return None;
        }
        self.used
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used + data.len() <= MAX_BYTES).then_some(used + data.len())
            })
            .ok()?;
        Some(Arc::new(Artifact {
            data,
            used: self.used.clone(),
        }))
    }
}
