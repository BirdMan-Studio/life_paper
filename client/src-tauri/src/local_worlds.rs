use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Mutex,
};
use tauri::Manager;

#[derive(Default)]
pub struct LocalGames(Mutex<HashMap<String, LocalGame>>);
impl LocalGames {
    pub fn stop(&self) {
        if let Ok(mut games) = self.0.lock() {
            // Notify both engines before waiting for either one.
            for game in games.values_mut() {
                drop(game.child.stdin.take());
            }
            games.clear();
        }
    }
}
#[tauri::command]
pub fn open_program_folder(
    app: tauri::AppHandle, mode: String, world_id: String, organism_id: String,
) -> Result<(), String> {
    let id = |s: &str| uuid::Uuid::parse_str(s).map(|v| v.to_string()).map_err(|_| "无效的存档标识");
    let root = directory(&app, &mode)?.join("data").join("worlds");
    let mut folder = root.clone();
    let mut expected = root.canonicalize().map_err(|e| e.to_string())?;
    for part in [id(&world_id)?, "organisms".into(), id(&organism_id)?] {
        folder.push(&part);
        expected.push(part);
    }
    if folder.canonicalize().ok().as_ref() != Some(&expected) || !folder.is_dir() {
        return Err("生物代码目录不存在或路径异常，请刷新文件列表后重试".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;

        // Pass a native directory path to the shell, not Explorer command-line switches.
        let native: PathBuf = folder.components().collect();
        let path: Vec<u16> = native.as_os_str().encode_wide().chain([0]).collect();
        let result = unsafe {
            ShellExecuteW(std::ptr::null_mut(), null(), path.as_ptr(), null(), null(), 1)
        } as isize;
        if result <= 32 {
            return Err(format!("打开代码目录失败（系统错误 {result}）：{}", native.display()));
        }
    }
    #[cfg(not(windows))]
    Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" })
        .arg(folder).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(windows)]
fn engine_job(child: &Child) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() { return Err(std::io::Error::last_os_error()); }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(handle, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), std::mem::size_of_val(&limits) as u32) == 0
            || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}
const WORLD_BUSY: &str = "该世界被其它客户端或服务端占用";

fn lock_file(path: &std::path::Path) -> Result<fs::File, String> {
    let file = fs::File::options().create(true).truncate(false).read(true).write(true)
        .open(path).map_err(|e| e.to_string())?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(WORLD_BUSY.into()),
        Err(fs::TryLockError::Error(error)) => Err(error.to_string()),
    }
}

struct LocalGame {
    // Serialize desktop launches before either process overwrites game-server.toml.
    _launcher: fs::File,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
    child: Child,
    connection: Value,
}
impl Drop for LocalGame {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn directory(app: &tauri::AppHandle, mode: &str) -> Result<PathBuf, String> {
    if !matches!(mode, "singleplayer" | "tutorial") {
        return Err("invalid local world mode".into());
    }
    let path = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("worlds")
        .join(mode);
    fs::create_dir_all(path.join("data/worlds")).map_err(|e| e.to_string())?;
    Ok(path)
}
#[tauri::command]
pub fn local_world_list(app: tauri::AppHandle, mode: String) -> Result<Value, String> {
    let path = directory(&app, &mode)?.join("data/worlds");
    read_saves(path, &mode)
}
fn read_saves(path: PathBuf, mode: &str) -> Result<Value, String> {
    let mut worlds = Vec::new();
    for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_dir() { continue; }
        let Ok(folder_id) = uuid::Uuid::parse_str(&entry.file_name().to_string_lossy()) else { continue };
        if entry.file_name() != std::ffi::OsString::from(folder_id.to_string()) { continue; }
        let path = entry.path().join("world.json");
        if !path.try_exists().map_err(|e|e.to_string())? { continue; }
        let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() > 128 * 1024 * 1024 {
            return Err("invalid or oversized local world save".into());
        }
        let value: Value = serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
            .map_err(|e| format!("invalid save {}: {e}", path.display()))?;
        let id = value["id"]
            .as_str()
            .filter(|id| uuid::Uuid::parse_str(id).is_ok())
            .ok_or("invalid local world id")?;
        if id != folder_id.to_string() { return Err("world folder ID mismatch".into()); }
        let tutorial = &value["world"]["tutorial"];
        worlds.push(json!({"id":id,"name":value["name"],"kind":value["kind"],"level_id":value["level_id"],"status":value["status"],"local_mode":mode,"tutorial_id":tutorial["definition"]["id"],"tutorial_completed":tutorial["completed"].as_bool().unwrap_or(false),"tutorial_definition":tutorial["definition"]}));
    }
    worlds.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(json!({"data":worlds}))
}

#[tauri::command]
pub fn local_tutorial_catalog(app: tauri::AppHandle, source: String, entries: Option<Value>) -> Result<Value, String> {
    cache_catalog(directory(&app, "tutorial")?.join("catalog.json"), source, entries)
}

fn cache_catalog(path: PathBuf, source: String, entries: Option<Value>) -> Result<Value, String> {
    if let Some(entries) = entries {
        if !entries.as_array().is_some_and(|items| items.len() <= 1024) { return Err("invalid tutorial catalog".into()); }
        let data = serde_json::to_vec(&json!({"source":source,"data":entries})).map_err(|e| e.to_string())?;
        if data.len() > 16 * 1024 * 1024 { return Err("tutorial catalog too large".into()); }
        let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        fs::write(&temporary, data).map_err(|e| e.to_string())?;
        if let Err(error) = fs::rename(&temporary, &path) { let _ = fs::remove_file(temporary); return Err(error.to_string()); }
    }
    match fs::read(&path) {
        Ok(data) => {
            let cached: Value = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
            Ok(json!({"data":if cached["source"] == source { cached["data"].clone() } else { json!([]) }}))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({"data":[]})),
        Err(error) => Err(error.to_string()),
    }
}
fn executable(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let name = if cfg!(windows) {
        "game-server.exe"
    } else {
        "game-server"
    };
    let mut candidates = Vec::new();
    if let Ok(path) = std::env::current_exe() {
        if let Some(parent) = path.parent() {
            candidates.push(parent.join(name));
        }
    }
    if let Ok(path) = app.path().resource_dir() {
        candidates.push(path.join(name));
    }
    if cfg!(debug_assertions) {
        candidates.push(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/debug")
                .join(name),
        );
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .ok_or("找不到本地游戏引擎 game-server，请构建并将它放在客户端程序旁".into())
}
#[tauri::command]
pub fn local_world_start(
    app: tauri::AppHandle,
    games: tauri::State<'_, LocalGames>,
    mode: String,
) -> Result<Value, String> {
    let path = directory(&app, &mode)?;
    let mut games = games.0.lock().map_err(|e| e.to_string())?;
    if let Some(game) = games.get_mut(&mode) {
        if game.child.try_wait().map_err(|e| e.to_string())?.is_none() {
            return Ok(game.connection.clone());
        }
    }
    games.remove(&mode);
    let launcher = lock_file(&path.join(".launcher.lock"))?;
    // Fast feedback when an independently started server already owns the data.
    // The engine itself takes the authoritative lock before loading any save.
    drop(lock_file(&path.join("data/worlds/.server.lock"))?);
    let executable = executable(&app)?;
    let socket = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = socket.local_addr().map_err(|e| e.to_string())?.port();
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    // Python scripts run locally. Allow opening single-player saves without AI.
    let ai_enabled = mode == "tutorial" || (mode == "singleplayer"
        && std::env::var("LIFE_PAPER_SINGLEPLAYER_AI").as_deref() != Ok("0"));
    let mut interpreter = PathBuf::from("python");
    if ai_enabled {
        if cfg!(windows) {
            let bundled = app.path().resource_dir().map_err(|e| e.to_string())?
                .join("runtime/python/python.exe");
            if bundled.is_file() || !cfg!(debug_assertions) {
                interpreter = bundled;
            }
        }
        let mut python = Command::new(&interpreter);
        python.args(["-I", "-X", "utf8", "-c", "import json, math, importlib.abc, tempfile, threading"])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        { use std::os::windows::process::CommandExt; python.creation_flags(0x08000000); }
        if !python.status().is_ok_and(|status| status.success()) {
            return Err(if interpreter.is_absolute() {
                "内置 Python 运行时缺失或损坏，请修复游戏安装".into()
            } else {
                "本地生物 AI 需要可用的 Python 3 运行时".into()
            });
        }
    }
    let python = serde_json::to_string(&interpreter).map_err(|e| e.to_string())?;
    let config = format!("server_id = \"local-{mode}\"\nhost = \"127.0.0.1\"\nport = {port}\ndata_dir = \"data\"\n[auth]\nmode = \"local\"\ntoken = {token:?}\n[ai]\nenabled = {ai_enabled}\npython = {python}\n");
    let config_path = path.join("game-server.toml");
    fs::write(&config_path, config).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    drop(socket);
    let mut command = Command::new(executable);
    command
        .current_dir(&path)
        .env("LIFE_PAPER_GAME_CONFIG", &config_path)
        .env("LIFE_PAPER_DESKTOP_PIPE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let child = command.spawn().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let job = match engine_job(&child) { Ok(job) => job, Err(err) => {
        let mut child_ref = child;
        let _ = child_ref.kill();
        let _ = child_ref.wait();
        return Err(err.to_string());
    }};
    let connection = json!({"api_url":format!("http://127.0.0.1:{port}/api/v1"),"token":token,"server_id":format!("local-{mode}")});
    games.insert(
        mode,
        LocalGame {
            _launcher: launcher,
            #[cfg(windows)]
            _job: job,
            child,
            connection: connection.clone(),
        },
    );
    Ok(connection)
}

// Detect a competing server winning the race between the probe and spawn.
#[tauri::command]
pub fn local_world_check(
    app: tauri::AppHandle,
    games: tauri::State<'_, LocalGames>,
    mode: String,
) -> Result<(), String> {
    let mut games = games.0.lock().map_err(|e| e.to_string())?;
    let game = games.get_mut(&mode).ok_or("本地游戏引擎未启动")?;
    if game.child.try_wait().map_err(|e| e.to_string())?.is_some() {
        games.remove(&mode);
        let path = directory(&app, &mode)?;
        drop(lock_file(&path.join("data/worlds/.server.lock"))?);
        return Err("本地游戏引擎启动失败".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_catalog_reads_only_save_metadata_and_keeps_modes_separate() {
        let root = std::env::temp_dir().join(format!("life-local-{}", uuid::Uuid::new_v4()));
        for mode in ["singleplayer", "tutorial"] {
            let path = root.join(mode);
            fs::create_dir_all(&path).unwrap();
            let id = uuid::Uuid::new_v4();
            let folder = path.join(id.to_string());
            fs::create_dir(&folder).unwrap();
            fs::write(path.join("legacy.json"), "ignored").unwrap();
            fs::write(folder.join("world.json"), serde_json::to_vec(&json!({"id":id,"name":mode,"world":{"secret":"not-in-catalog"},"status":"paused"})).unwrap()).unwrap();
            fs::write(path.join("unfinished.tmp"), "invalid").unwrap();
            let result = read_saves(path, mode).unwrap();
            assert_eq!(result["data"].as_array().unwrap().len(), 1);
            assert_eq!(result["data"][0]["local_mode"], mode);
            assert_eq!(result["data"][0]["name"], mode);
            assert!(!result.to_string().contains("not-in-catalog"));
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn tutorial_cache_and_saved_completion_are_available_without_an_engine() {
        let root = std::env::temp_dir().join(format!("life-tutorial-cache-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("saves")).unwrap();
        let cache = root.join("catalog.json");
        let entries = json!([{"id":"downloaded","title":"Downloaded"}]);
        assert_eq!(cache_catalog(cache.clone(), "center-a".into(), Some(entries.clone())).unwrap()["data"], entries);
        assert_eq!(cache_catalog(cache.clone(), "center-a".into(), None).unwrap()["data"], entries);
        assert_eq!(cache_catalog(cache.clone(), "center-b".into(), None).unwrap()["data"], json!([]));
        assert_eq!(cache_catalog(cache.clone(), "center-a".into(), Some(json!([]))).unwrap()["data"], json!([]));
        assert!(cache_catalog(cache, "center-a".into(), Some(json!({}))).is_err());
        let id = uuid::Uuid::new_v4();
        let folder = root.join("saves").join(id.to_string());
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("world.json"), serde_json::to_vec(&json!({"id":id,"world":{"tutorial":{"definition":{"id":"downloaded","title":"Downloaded"},"completed":true}}})).unwrap()).unwrap();
        let saved = read_saves(root.join("saves"), "tutorial").unwrap();
        assert_eq!(saved["data"][0]["tutorial_id"], "downloaded");
        assert_eq!(saved["data"][0]["tutorial_completed"], true);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_saves_report_an_error_instead_of_becoming_empty_worlds() {
        let root = std::env::temp_dir().join(format!("life-local-bad-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let folder = root.join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("world.json"), "{}").unwrap();
        assert!(read_saves(root.clone(), "singleplayer").is_err());
        fs::write(folder.join("world.json"), "{").unwrap();
        assert!(read_saves(root.clone(), "singleplayer").is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
