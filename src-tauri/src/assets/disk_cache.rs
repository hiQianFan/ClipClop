use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use uuid::Uuid;

use crate::error::{AppError, AppResult};

const MAX_DISK_CACHE_BYTES: u64 = 64 * 1024 * 1024;
const TARGET_DISK_CACHE_BYTES: u64 = 48 * 1024 * 1024;
const MAX_SINGLE_ENTRY_BYTES: usize = 8 * 1024 * 1024;
const BUCKETS: [&str; 4] = ["thumbs", "previews", "files", "icons"];

#[derive(Clone)]
pub struct DerivedDiskCache {
    root: PathBuf,
    total_bytes: Arc<Mutex<Option<u64>>>,
    prune_lock: Arc<Mutex<()>>,
}

impl DerivedDiskCache {
    pub fn open(cache_root: PathBuf) -> AppResult<Self> {
        let root = cache_root.join("derived-assets");
        fs::create_dir_all(&root).map_err(platform_error)?;
        for bucket in BUCKETS {
            fs::create_dir_all(root.join(bucket)).map_err(platform_error)?;
        }
        Ok(Self {
            root,
            total_bytes: Arc::new(Mutex::new(None)),
            prune_lock: Arc::new(Mutex::new(())),
        })
    }

    pub fn get(&self, bucket: &str, key: &str) -> Option<Vec<u8>> {
        let path = self.entry_path(bucket, key)?;
        let bytes = fs::read(&path).ok()?;
        touch_if_stale(&path);
        Some(bytes)
    }

    pub fn put(&self, bucket: &str, key: &str, bytes: &[u8]) {
        if bytes.is_empty() || bytes.len() > MAX_SINGLE_ENTRY_BYTES {
            return;
        }
        let Some(target) = self.entry_path(bucket, key) else {
            return;
        };
        if let Some(parent) = target.parent() {
            if fs::create_dir_all(parent).is_err() {
                return;
            }
        }
        let old_len = fs::symlink_metadata(&target)
            .ok()
            .filter(|meta| meta.is_file())
            .map_or(0, |meta| meta.len());
        let temp = target.with_extension(format!("{}.tmp", Uuid::now_v7()));
        if fs::write(&temp, bytes).is_err() {
            let _ = fs::remove_file(&temp);
            return;
        }
        if fs::rename(&temp, &target).is_err() {
            let _ = fs::remove_file(&temp);
            return;
        }
        let new_len = bytes.len() as u64;
        let current = {
            let mut total = self
                .total_bytes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let base = total.unwrap_or_else(|| self.scan_total_bytes().saturating_sub(new_len));
            let next = base.saturating_sub(old_len).saturating_add(new_len);
            *total = Some(next);
            next
        };
        if current > MAX_DISK_CACHE_BYTES {
            self.prune_to(TARGET_DISK_CACHE_BYTES);
        }
    }

    pub fn remove_clip(&self, clip_id: &str) {
        for (bucket, key) in [
            ("thumbs", format!("{clip_id}.png")),
            ("previews", format!("{clip_id}.png")),
        ] {
            if let Some(path) = self.entry_path(bucket, &key) {
                self.remove_path(&path);
            }
        }
    }

    pub fn clear_clip_assets(&self) {
        self.clear_buckets(&["thumbs", "previews", "files"]);
    }

    #[cfg(test)]
    pub fn clear_all(&self) {
        self.clear_buckets(&BUCKETS);
    }

    fn clear_buckets(&self, buckets: &[&str]) {
        for bucket in buckets {
            let dir = self.root.join(bucket);
            let _ = fs::remove_dir_all(&dir);
            let _ = fs::create_dir_all(&dir);
        }
        let mut total = self
            .total_bytes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *total = None;
    }

    fn entry_path(&self, bucket: &str, key: &str) -> Option<PathBuf> {
        if !BUCKETS.contains(&bucket) || !is_safe_key(key) {
            return None;
        }
        Some(self.root.join(bucket).join(key))
    }

    fn remove_path(&self, path: &Path) {
        let len = fs::symlink_metadata(path)
            .ok()
            .filter(|meta| meta.is_file())
            .map_or(0, |meta| meta.len());
        match fs::remove_file(path) {
            Ok(()) if len > 0 => {
                let mut total = self
                    .total_bytes
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(current) = total.as_mut() {
                    *current = current.saturating_sub(len);
                }
            }
            _ => {}
        }
    }

    fn scan_total_bytes(&self) -> u64 {
        BUCKETS
            .iter()
            .filter_map(|bucket| fs::read_dir(self.root.join(bucket)).ok())
            .flatten()
            .flatten()
            .filter_map(|entry| entry.metadata().ok().filter(|meta| meta.is_file()))
            .map(|meta| meta.len())
            .sum()
    }

    fn prune_to(&self, target_bytes: u64) {
        let Ok(_guard) = self.prune_lock.lock() else {
            return;
        };
        let mut entries = Vec::new();
        let mut total = 0u64;
        for bucket in BUCKETS {
            let Ok(dir) = fs::read_dir(self.root.join(bucket)) else {
                continue;
            };
            for entry in dir.flatten() {
                let path = entry.path();
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                if path.extension().is_some_and(|ext| ext == "tmp") {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                let len = meta.len();
                total = total.saturating_add(len);
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                entries.push((modified, len, path));
            }
        }
        if total > target_bytes {
            entries.sort_by_key(|(modified, _, _)| *modified);
            for (_, len, path) in entries {
                if total <= target_bytes {
                    break;
                }
                if fs::remove_file(&path).is_ok() {
                    total = total.saturating_sub(len);
                }
            }
        }
        let mut cached_total = self
            .total_bytes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *cached_total = Some(total);
    }
}

fn is_safe_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 160
        && !key.starts_with('.')
        && !key.contains("..")
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn touch_if_stale(path: &Path) {
    let stale = fs::symlink_metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|elapsed| elapsed > Duration::from_secs(60));
    if !stale {
        return;
    }
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn platform_error(error: std::io::Error) -> AppError {
    AppError::Platform(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_evicts_lru_and_removes_clip_entries() {
        let temp = tempfile::tempdir().unwrap();
        let cache = DerivedDiskCache::open(temp.path().to_path_buf()).unwrap();
        cache.put("thumbs", "clip-1.png", b"thumb-1");
        cache.put("previews", "clip-1.png", b"preview-1");
        cache.put("thumbs", "clip-2.png", b"thumb-2");
        assert_eq!(cache.get("thumbs", "clip-1.png").unwrap(), b"thumb-1");
        assert!(cache.get("thumbs", "../escape").is_none());

        cache.remove_clip("clip-1");
        assert!(cache.get("thumbs", "clip-1.png").is_none());
        assert!(cache.get("previews", "clip-1.png").is_none());
        assert_eq!(cache.get("thumbs", "clip-2.png").unwrap(), b"thumb-2");

        cache.clear_clip_assets();
        assert!(cache.get("thumbs", "clip-2.png").is_none());
    }

    #[test]
    fn prunes_oldest_entries_when_over_budget() {
        let temp = tempfile::tempdir().unwrap();
        let cache = DerivedDiskCache::open(temp.path().to_path_buf()).unwrap();
        let old = temp.path().join("derived-assets/previews/old.png");
        let new = temp.path().join("derived-assets/previews/new.png");
        fs::write(&old, vec![1u8; 1024]).unwrap();
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();
        fs::write(&new, vec![2u8; 1024]).unwrap();
        cache.prune_to(1024);
        assert!(!old.exists());
        assert!(new.exists());
    }
}
