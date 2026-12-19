//! One change notification per active instance directory (normally a world).
//! A signaled handle is never reset: every snapshot attached to that generation
//! must be revalidated, even when several preparations race to refresh it.
use std::path::Path;

#[cfg(windows)]
mod platform {
    use std::{
        collections::HashMap,
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        sync::{Arc, Mutex, Weak},
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FindCloseChangeNotification, FindFirstChangeNotificationW,
        },
        System::Threading::WaitForSingleObject,
    };

    #[derive(Default)]
    pub(super) struct Watches(Mutex<HashMap<PathBuf, Weak<Generation>>>);

    // This handle must be closed by FindCloseChangeNotification, not CloseHandle.
    pub(super) struct Generation(usize);

    impl Generation {
        fn new(path: &Path) -> Option<Self> {
            let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
            if wide.contains(&0) {
                return None;
            }
            wide.push(0);
            let mask = FILE_NOTIFY_CHANGE_ATTRIBUTES
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_LAST_WRITE
                | FILE_NOTIFY_CHANGE_SIZE;
            // SAFETY: wide is NUL-terminated and remains live for this call.
            let handle = unsafe { FindFirstChangeNotificationW(wide.as_ptr(), 1, mask) };
            (handle != INVALID_HANDLE_VALUE && !handle.is_null()).then(|| Self(handle as usize))
        }

        pub(super) fn clean(&self) -> bool {
            // SAFETY: Arc keeps the handle alive. Only an unsignaled, valid
            // handle is a hit; errors fall back to content hashing.
            unsafe { WaitForSingleObject(self.0 as HANDLE, 0) == WAIT_TIMEOUT }
        }
    }

    impl Drop for Generation {
        fn drop(&mut self) {
            // SAFETY: single owner, closed exactly once after the last reader.
            unsafe {
                FindCloseChangeNotification(self.0 as HANDLE);
            }
        }
    }

    impl Watches {
        pub(super) fn arm(&self, root: &Path) -> Option<Arc<Generation>> {
            let mut dirs = self.0.lock().unwrap();
            if let Some(current) = dirs.get(root).and_then(Weak::upgrade)
                && current.clean()
            {
                return Some(current);
            }
            dirs.retain(|_, watch| watch.strong_count() != 0);
            let next = Arc::new(Generation::new(root)?);
            dirs.insert(root.to_owned(), Arc::downgrade(&next));
            Some(next)
        }
    }
}

#[derive(Default)]
pub(super) struct Watches {
    #[cfg(windows)]
    inner: platform::Watches,
}

pub(super) struct Stamp {
    #[cfg(windows)]
    generation: Option<std::sync::Arc<platform::Generation>>,
    #[cfg(windows)]
    audit_at: std::time::Instant,
}

impl Watches {
    pub(super) fn arm(&self, _source: &Path) -> Stamp {
        Stamp {
            #[cfg(windows)]
            generation: _source.parent().and_then(|parent| self.inner.arm(parent)),
            #[cfg(windows)]
            // Spread periodic audits to avoid rescanning an entire world on one tick.
            audit_at: {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut key = DefaultHasher::new();
                _source.hash(&mut key);
                std::time::Instant::now() + std::time::Duration::from_secs(31 + key.finish() % 30)
            },
        }
    }
}

impl Stamp {
    pub(super) fn clean(&self) -> bool {
        #[cfg(windows)]
        {
            // A periodic full audit also bounds staleness for unsupported
            // changes (e.g. replacement of the watched root itself).
            std::time::Instant::now() < self.audit_at
                && self.generation.as_ref().is_some_and(|w| w.clean())
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}
