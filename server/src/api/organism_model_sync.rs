use super::*;
use crate::domain::organism::program_storage::{MAX_ACCOUNT_STORAGE_BYTES, checked_path};
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path as FsPath};

type Tree = BTreeMap<String, Option<String>>;

#[derive(Serialize)]
pub(super) struct Manifest {
    files: Tree,
    time: u64,
    version: String,
}

fn conflict() -> ApiError {
    ApiError::Conflict("AI 文件版本不一致，请重新确认".into())
}

fn invalid() -> ApiError {
    ApiError::BadRequest("AI 文件清单或文件内容无效".into())
}

fn scan(root: &FsPath) -> Result<Manifest, ApiError> {
    let mut files = Tree::new();
    let mut dirs = vec![String::new()];
    let mut total = 0;
    let mut time = 0;
    while let Some(name) = dirs.pop() {
        let path = checked_path(root, &name, true).map_err(fs_error)?;
        let meta = fs::metadata(&path).map_err(fs_error)?;
        time = time.max(
            meta.modified()
                .map_err(fs_error)?
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        );
        if meta.is_dir() {
            if !name.is_empty() {
                files.insert(name.clone(), None);
            }
            for entry in fs::read_dir(path).map_err(fs_error)? {
                let child = entry
                    .map_err(fs_error)?
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid())?;
                if child.contains('\\') {
                    return Err(invalid());
                }
                dirs.push(if name.is_empty() {
                    child
                } else {
                    format!("{name}/{child}")
                });
                if files.len() + dirs.len() > 1024 {
                    return Err(ApiError::StorageQuotaExceeded);
                }
            }
        } else if meta.is_file() {
            let mut hash = Sha256::new();
            total += io::copy(&mut fs::File::open(path).map_err(fs_error)?, &mut hash)
                .map_err(fs_error)?;
            if total > MAX_ACCOUNT_STORAGE_BYTES {
                return Err(ApiError::StorageQuotaExceeded);
            }
            files.insert(name, Some(format!("{:x}", hash.finalize())));
        } else {
            return Err(invalid());
        }
    }
    let version = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&files).map_err(|_| invalid())?)
    );
    Ok(Manifest {
        files,
        time,
        version,
    })
}

#[derive(Deserialize)]
struct Plan {
    version: String,
    files: Tree,
    uploads: Vec<(String, usize)>,
}

// Wire format: one JSON line followed by the raw changed blobs in upload order.
fn commit(
    root: &FsPath,
    roots: &[PathBuf],
    instance: bool,
    body: Bytes,
) -> Result<Manifest, ApiError> {
    let split = body.iter().position(|b| *b == b'\n').ok_or_else(invalid)?;
    if split > 4 * 1024 * 1024 {
        return Err(invalid());
    }
    let plan: Plan = serde_json::from_slice(&body[..split]).map_err(|_| invalid())?;
    if plan.files.len() > 1024
        || plan.uploads.len() > 1024
        || (instance && !matches!(plan.files.get("main.py"), Some(Some(_))))
    {
        return Err(invalid());
    }
    let before = scan(root)?;
    if before.version != plan.version {
        return Err(conflict());
    }
    let mut data = &body[split + 1..];
    let mut uploads = BTreeMap::new();
    for (name, len) in plan.uploads {
        if len > data.len() || uploads.insert(name, &data[..len]).is_some() {
            return Err(invalid());
        }
        data = &data[len..];
    }
    if !data.is_empty() {
        return Err(invalid());
    }
    let stage = root.with_file_name(format!(".stage-{}", Uuid::new_v4()));

    fs::create_dir(&stage).map_err(fs_error)?;
    let result = (|| {
        let mut size = 0u64;
        for (name, hash) in &plan.files {
            if name.contains('\\') || name.split('/').any(|part| part.is_empty() || part == ".") {
                return Err(invalid());
            }
            let target = checked_path(&stage, name, false).map_err(|_| invalid())?;
            if hash.is_none() {
                fs::create_dir(target).map_err(fs_error)?;
                continue;
            }
            let mut output = fs::File::create_new(target).map_err(fs_error)?;
            if let Some(bytes) = uploads.remove(name) {
                use io::Write;
                size += bytes.len() as u64;
                output.write_all(bytes).map_err(fs_error)?;
            } else {
                if before.files.get(name) != Some(hash) {
                    return Err(invalid());
                }
                let mut input = fs::File::open(checked_path(root, name, false).map_err(fs_error)?)
                    .map_err(fs_error)?;
                let modified = input
                    .metadata()
                    .map_err(fs_error)?
                    .modified()
                    .map_err(fs_error)?;
                size += io::copy(&mut input, &mut output).map_err(fs_error)?;
                output.set_modified(modified).map_err(fs_error)?;
            }
            if size > MAX_ACCOUNT_STORAGE_BYTES {
                return Err(ApiError::StorageQuotaExceeded);
            }
            output.sync_all().map_err(fs_error)?;
        }
        let staged = scan(&stage)?;
        if !uploads.is_empty() || staged.files != plan.files {
            return Err(conflict());
        }
        super::super::storage_quota::check_replace(roots, root, &stage)?;
        if scan(root)?.version != plan.version {
            return Err(conflict());
        }
        publish(root, &stage, &plan.version)?;
        Ok(staged)
    })();
    if stage.exists() {
        let _ = fs::remove_dir_all(stage);
    }
    result
}

fn publish(root: &FsPath, stage: &FsPath, expected: &str) -> Result<(), ApiError> {
    let backup = root.with_file_name(format!(".backup-{}", Uuid::new_v4()));
    fs::rename(root, &backup).map_err(fs_error)?;
    // Check the displaced tree too: external IDEs do not take our mutex.
    let publish = (|| {
        if scan(&backup)?.version != expected {
            return Err(conflict());
        }
        fs::rename(stage, root).map_err(fs_error)
    })();
    if let Err(err) = publish {
        fs::rename(&backup, root).map_err(|e| {
            tracing::error!(?backup,%e,"program rollback failed; backup retained");
            ApiError::Internal
        })?;
        return Err(err);
    }
    if let Err(e) = fs::remove_dir_all(&backup) {
        tracing::warn!(?backup,%e,"program backup retained");
    }
    Ok(())
}

pub(super) async fn sync(
    State(state): State<GameState>,
    headers: HeaderMap,
    Path(ids): Path<BTreeMap<String, Uuid>>,
    method: axum::http::Method,
    body: Bytes,
) -> Result<Json<Manifest>, ApiError> {
    let session = authenticate_game(&state, &headers).await?;
    let guard = state.organism_model_storage_lock.clone().write_owned().await;
    let (root, _) = program_path(&state, &ids, session.user_id, "", true).await?;
    let write = method == axum::http::Method::PUT;
    let roots = if write {
        super::super::storage_quota::user_roots(&state, session.user_id).await?
    } else {
        vec![]
    };
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        if write {
            commit(&root, &roots, ids.contains_key("organism_id"), body)
        } else {
            scan(&root)
        }
    })
    .await
    .map_err(|_| ApiError::Internal)?
    .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("sync-test-{}", Uuid::new_v4()))
                .join("program");
            fs::create_dir_all(root.join("lib")).unwrap();
            fs::write(root.join("main.py"), b"old").unwrap();
            fs::write(root.join("lib/a"), [0, 255]).unwrap();
            Self(root)
        }
        fn request(&self) -> Bytes {
            let mut m = scan(&self.0).unwrap();
            m.files.insert(
                "main.py".into(),
                Some(format!("{:x}", Sha256::digest(b"new"))),
            );
            m.files.insert("empty".into(), None);
            let header =
                serde_json::json!({"version":m.version,"files":m.files,"uploads":[["main.py",3]]});
            Bytes::from(format!("{header}\nnew"))
        }
        fn apply(&self, data: Bytes) -> Result<Manifest, ApiError> {
            commit(&self.0, std::slice::from_ref(&self.0), true, data)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.parent().unwrap());
        }
    }
    #[test]
    fn delta_preserves_unchanged_binary_and_empty_directory() {
        let f = Fixture::new();
        let req = f.request();
        f.apply(req.clone()).unwrap();
        assert_eq!(fs::read(f.0.join("main.py")).unwrap(), b"new");
        assert_eq!(fs::read(f.0.join("lib/a")).unwrap(), [0, 255]);
        assert!(f.0.join("empty").is_dir());
        assert!(matches!(f.apply(req), Err(ApiError::Conflict(_))));
    }
    #[test]
    fn stale_helper_edit_rejected_without_overwrite() {
        let f = Fixture::new();
        let req = f.request();
        fs::write(f.0.join("lib/a"), [1, 2]).unwrap();
        assert!(matches!(f.apply(req), Err(ApiError::Conflict(_))));
        assert_eq!(fs::read(f.0.join("lib/a")).unwrap(), [1, 2]);
        assert_eq!(fs::read(f.0.join("main.py")).unwrap(), b"old");
    }
    #[test]
    fn failed_publish_restores_displaced_tree() {
        let f = Fixture::new();
        let old = scan(&f.0).unwrap().version;
        let missing = f.0.with_file_name("missing-stage");
        assert!(publish(&f.0, &missing, &old).is_err());
        assert_eq!(scan(&f.0).unwrap().version, old);
        assert!(matches!(
            publish(&f.0, &missing, "stale"),
            Err(ApiError::Conflict(_))
        ));
        assert_eq!(scan(&f.0).unwrap().version, old);
        assert_eq!(fs::read_dir(f.0.parent().unwrap()).unwrap().count(), 1);
    }
    #[test]
    fn interrupted_or_corrupt_transfer_keeps_original() {
        let f = Fixture::new();
        let mut req = f.request().to_vec();
        let old = scan(&f.0).unwrap().version;
        req.pop();
        assert!(f.apply(Bytes::copy_from_slice(&req)).is_err());
        req.push(0);
        assert!(f.apply(req.into()).is_err());
        assert_eq!(scan(&f.0).unwrap().version, old);
        assert_eq!(fs::read_dir(f.0.parent().unwrap()).unwrap().count(), 1);
    }
}
