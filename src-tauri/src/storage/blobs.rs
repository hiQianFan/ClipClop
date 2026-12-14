use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{AppError, AppResult};

/// Payloads larger than 64 KiB are stored as content-addressed files outside SQLite.
pub const INLINE_BLOB_THRESHOLD: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct BlobStore {
    dir: PathBuf,
}

impl BlobStore {
    pub fn open(dir: PathBuf) -> AppResult<Self> {
        fs::create_dir_all(&dir).map_err(storage_error)?;
        Ok(Self { dir })
    }

    #[cfg(test)]
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    pub fn write(&self, payload: &[u8]) -> AppResult<String> {
        let digest = hex::encode(Sha256::digest(payload));
        let shard = &digest[..2];
        let key = format!("{shard}/{digest}");
        let target = self.dir.join(shard).join(&digest);
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.is_file() && meta.len() == payload.len() as u64 {
                return Ok(key);
            }
        }
        let shard_dir = self.dir.join(shard);
        fs::create_dir_all(&shard_dir).map_err(storage_error)?;
        let temp = shard_dir.join(format!("{digest}.{}.tmp", Uuid::now_v7()));
        if let Err(error) = fs::write(&temp, payload) {
            let _ = fs::remove_file(&temp);
            return Err(storage_error(error));
        }
        if let Err(error) = fs::rename(&temp, &target) {
            let _ = fs::remove_file(&temp);
            return Err(storage_error(error));
        }
        Ok(key)
    }

    pub fn read(&self, key: &str) -> AppResult<Vec<u8>> {
        let path = self
            .resolve_path(key)
            .ok_or_else(|| AppError::Storage("invalid blob path".into()))?;
        fs::read(&path).map_err(storage_error)
    }

    pub fn resolve_path(&self, key: &str) -> Option<PathBuf> {
        if !is_valid_blob_key(key) {
            return None;
        }
        let (shard, digest) = key.split_once('/')?;
        Some(self.dir.join(shard).join(digest))
    }

    pub fn remove(&self, key: &str) {
        let Some(path) = self.resolve_path(key) else {
            return;
        };
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log::warn!("failed to remove blob {key}: {error}"),
        }
    }

    pub fn prune_orphans(&self, referenced: &HashSet<String>, min_age: Duration) -> AppResult<u64> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(storage_error(error)),
        };
        let now = SystemTime::now();
        let mut removed = 0u64;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_file() {
                if name.ends_with(".tmp")
                    && is_older_than(&meta, now, min_age)
                    && fs::remove_file(&path).is_ok()
                {
                    removed += 1;
                }
                continue;
            }
            if !meta.is_dir() || !is_hex(&name, 2) {
                continue;
            }
            let Ok(children) = fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                let child_path = child.path();
                let child_name = child.file_name();
                let child_name = child_name.to_string_lossy();
                let Ok(child_meta) = child.metadata() else {
                    continue;
                };
                if !child_meta.is_file() {
                    continue;
                }
                if child_name.ends_with(".tmp") {
                    if is_older_than(&child_meta, now, min_age)
                        && fs::remove_file(&child_path).is_ok()
                    {
                        removed += 1;
                    }
                    continue;
                }
                if !is_hex(&child_name, 64) {
                    continue;
                }
                let key = format!("{name}/{child_name}");
                if !referenced.contains(&key)
                    && is_older_than(&child_meta, now, min_age)
                    && fs::remove_file(&child_path).is_ok()
                {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

fn is_valid_blob_key(key: &str) -> bool {
    let Some((shard, digest)) = key.split_once('/') else {
        return false;
    };
    is_hex(shard, 2) && is_hex(digest, 64)
}

fn is_hex(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_older_than(meta: &fs::Metadata, now: SystemTime, min_age: Duration) -> bool {
    if min_age.is_zero() {
        return true;
    }
    meta.modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= min_age)
}

fn storage_error(error: std::io::Error) -> AppError {
    AppError::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_keys_and_writes_deduplicated_blobs() {
        let temp = tempfile::tempdir().unwrap();
        let store = BlobStore::open(temp.path().join("clipclop.blobs")).unwrap();
        let payload = vec![42u8; INLINE_BLOB_THRESHOLD + 128];
        let key = store.write(&payload).unwrap();
        assert!(is_valid_blob_key(&key));
        assert_eq!(store.write(&payload).unwrap(), key);
        assert_eq!(store.read(&key).unwrap(), payload);
        assert!(store.resolve_path(&key).unwrap().is_file());

        assert!(store.resolve_path("../etc/passwd").is_none());
        assert!(store.resolve_path("aa/not-a-sha").is_none());
        assert!(store.read("../escape").is_err());

        store.remove(&key);
        assert!(!store.resolve_path(&key).unwrap().exists());
    }

    #[test]
    fn prunes_only_unreferenced_orphans_and_temp_files() {
        let temp = tempfile::tempdir().unwrap();
        let store = BlobStore::open(temp.path().join("clipclop.blobs")).unwrap();
        let kept = store.write(b"keep me").unwrap();
        let orphan = store.write(b"drop me").unwrap();
        let temp_file = store.dir().join(&orphan[..2]).join("stale.tmp");
        fs::write(&temp_file, b"partial").unwrap();

        let referenced = HashSet::from([kept.clone()]);
        assert_eq!(store.prune_orphans(&referenced, Duration::ZERO).unwrap(), 2);
        assert!(store.resolve_path(&kept).unwrap().is_file());
        assert!(!store.resolve_path(&orphan).unwrap().exists());
        assert!(!temp_file.exists());
    }
}
