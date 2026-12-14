mod disk_cache;
mod platform;

use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant, SystemTime},
};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    error::{AppError, AppResult},
    history::{normalized_file_path, ClipDetail, ContentType, HistoryService},
};
pub use disk_cache::DerivedDiskCache;

type IconFlight = Arc<(Mutex<bool>, Condvar)>;

pub(crate) fn protocol_url(generation: u64, path: &str) -> String {
    protocol_url_for_platform(generation, path, cfg!(target_os = "windows"))
}

fn protocol_url_for_platform(generation: u64, path: &str, windows: bool) -> String {
    let origin = if windows {
        "http://clipclop-asset.localhost"
    } else {
        "clipclop-asset://localhost"
    };
    format!("{origin}/{generation}/{path}")
}

#[derive(Clone)]
struct CachedAsset {
    mime: &'static str,
    bytes: Arc<[u8]>,
}

#[derive(Clone)]
pub struct AssetService {
    history: HistoryService,
    disk_cache: Option<DerivedDiskCache>,
    icon_cache: Arc<Mutex<ByteLru<CachedAsset>>>,
    thumbnail_cache: Arc<Mutex<ByteLru<CachedAsset>>>,
    preview_cache: Arc<Mutex<ByteLru<CachedAsset>>>,
    icon_negative_cache: Arc<Mutex<HashMap<String, Instant>>>,
    icon_inflight: Arc<Mutex<HashMap<String, IconFlight>>>,
    decode_slots: Arc<(Mutex<usize>, Condvar)>,
}

const ICON_CACHE_BYTES: usize = 512 * 1024;
const THUMBNAIL_CACHE_BYTES: usize = 1024 * 1024;
const PREVIEW_CACHE_BYTES: usize = 2 * 1024 * 1024;
const DECODE_CONCURRENCY: usize = 2;
const ICON_NEGATIVE_TTL: Duration = Duration::from_secs(10 * 60);

struct ByteLru<T> {
    max_bytes: usize,
    bytes: usize,
    entries: HashMap<String, (T, usize)>,
    order: VecDeque<String>,
}

impl<T: Clone> ByteLru<T> {
    fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            bytes: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<T> {
        let value = self.entries.get(key).map(|(value, _)| value.clone());
        if value.is_some() {
            self.order.retain(|entry| entry != key);
            self.order.push_back(key.into());
        }
        value
    }

    fn insert(&mut self, key: String, value: T, bytes: usize) {
        if bytes > self.max_bytes {
            return;
        }
        if let Some((_, old_bytes)) = self.entries.remove(&key) {
            self.bytes -= old_bytes;
        }
        self.order.retain(|entry| entry != &key);
        self.entries.insert(key.clone(), (value, bytes));
        self.order.push_back(key);
        self.bytes += bytes;
        while self.bytes > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((_, old_bytes)) = self.entries.remove(&oldest) {
                self.bytes -= old_bytes;
            }
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
    }

    fn remove(&mut self, key: &str) {
        if let Some((_, old_bytes)) = self.entries.remove(key) {
            self.bytes -= old_bytes;
        }
        self.order.retain(|entry| entry != key);
    }
}

#[derive(Serialize)]
pub struct PreviewResource {
    pub data_url: Option<String>,
    pub url: Option<String>,
    pub byte_size: Option<u64>,
    pub access_denied: bool,
    pub is_directory: bool,
}

impl AssetService {
    pub fn new(history: HistoryService, disk_cache: Option<DerivedDiskCache>) -> Self {
        Self {
            history,
            disk_cache,
            icon_cache: Arc::new(Mutex::new(ByteLru::new(ICON_CACHE_BYTES))),
            thumbnail_cache: Arc::new(Mutex::new(ByteLru::new(THUMBNAIL_CACHE_BYTES))),
            preview_cache: Arc::new(Mutex::new(ByteLru::new(PREVIEW_CACHE_BYTES))),
            icon_negative_cache: Arc::new(Mutex::new(HashMap::new())),
            icon_inflight: Arc::new(Mutex::new(HashMap::new())),
            decode_slots: Arc::new((Mutex::new(DECODE_CONCURRENCY), Condvar::new())),
        }
    }

    pub fn evict_clip(&self, id: &str) {
        if let Ok(mut cache) = self.thumbnail_cache.lock() {
            cache.remove(id);
        }
        if let Ok(mut cache) = self.preview_cache.lock() {
            cache.remove(id);
        }
        if let Some(disk) = &self.disk_cache {
            disk.remove_clip(id);
        }
    }

    pub fn clear_memory_caches(&self) {
        if let Ok(mut cache) = self.thumbnail_cache.lock() {
            cache.clear();
        }
        if let Ok(mut cache) = self.preview_cache.lock() {
            cache.clear();
        }
        if let Ok(mut cache) = self.icon_cache.lock() {
            cache.clear();
        }
        if let Ok(mut negative) = self.icon_negative_cache.lock() {
            let now = Instant::now();
            negative.retain(|_, expires| *expires > now);
        }
    }

    pub fn clear_all_caches(&self) {
        self.clear_memory_caches();
        if let Ok(mut negative) = self.icon_negative_cache.lock() {
            negative.clear();
        }
        if let Some(disk) = &self.disk_cache {
            disk.clear_clip_assets();
        }
    }

    pub fn warm_thumbnail(&self, id: &str, png_bytes: &[u8]) {
        let Some(disk) = &self.disk_cache else {
            return;
        };
        let key = format!("{id}.png");
        if disk.get("thumbs", &key).is_some() {
            return;
        }
        let Ok(_permit) = DecodePermit::acquire(&self.decode_slots) else {
            return;
        };
        if let Some(thumb) = platform::thumbnail_from_png_bytes(png_bytes) {
            disk.put("thumbs", &key, &thumb);
        }
    }

    pub fn probe_image_asset(&self, id: &str, generation: u64) -> AppResult<PreviewResource> {
        let summary = self.history.summary(id)?;
        let url = (summary.content_type == ContentType::Image)
            .then(|| protocol_url(generation, &format!("preview/{id}")));
        Ok(PreviewResource {
            data_url: None,
            url,
            byte_size: None,
            access_denied: false,
            is_directory: false,
        })
    }

    pub fn probe_file_asset(
        &self,
        id: &str,
        index: usize,
        generation: u64,
    ) -> AppResult<PreviewResource> {
        let summary = self.history.summary(id)?;
        if summary.content_type != ContentType::File {
            return Err(AppError::Validation("clip is not a file".into()));
        }
        let detail = ClipDetail {
            summary,
            plain_text: None,
            flavors: Vec::new(),
        };
        let path = normalized_file_path(&detail, index);
        let access_denied = file_access_denied(path.as_deref());
        let metadata = path.as_deref().and_then(|p| std::fs::metadata(p).ok());
        let is_directory = metadata.as_ref().is_some_and(|meta| meta.is_dir());
        let byte_size = metadata
            .filter(|meta| meta.is_file())
            .map(|meta| meta.len());
        let url = (!access_denied
            && !is_directory
            && path
                .as_deref()
                .is_some_and(platform::is_probable_image_file))
        .then(|| protocol_url(generation, &format!("file/{id}/{index}")));
        Ok(PreviewResource {
            data_url: None,
            url,
            byte_size,
            access_denied,
            is_directory,
        })
    }

    pub fn probe_thumbnail(&self, id: &str, generation: u64) -> AppResult<PreviewResource> {
        let summary = self.history.summary(id)?;
        let url = (summary.content_type == ContentType::Image)
            .then(|| protocol_url(generation, &format!("thumbnail/{id}")));
        Ok(PreviewResource {
            data_url: None,
            url,
            byte_size: None,
            access_denied: false,
            is_directory: false,
        })
    }

    pub fn probe_source_app_icon(&self, id: &str, generation: u64) -> AppResult<PreviewResource> {
        let summary = self.history.summary(id)?;
        let url = match summary.source_app {
            Some(source) => {
                let now = Instant::now();
                let negatively_cached = self
                    .icon_negative_cache
                    .lock()
                    .ok()
                    .map(|mut negative| {
                        negative.retain(|_, expires| *expires > now);
                        negative.contains_key(&source.id)
                    })
                    .unwrap_or(false);
                (!negatively_cached).then(|| protocol_url(generation, &format!("icon/{id}")))
            }
            None => None,
        };
        Ok(PreviewResource {
            data_url: None,
            url,
            byte_size: None,
            access_denied: false,
            is_directory: false,
        })
    }

    pub fn read_protocol_asset(
        &self,
        kind: &str,
        id: &str,
        index: Option<usize>,
    ) -> AppResult<(&'static str, Arc<[u8]>)> {
        let cached = match kind {
            "thumbnail" => self.thumbnail_bytes(id)?,
            "preview" => self.preview_bytes(id)?,
            "file" => self.file_bytes(id, index.unwrap_or(0))?,
            "icon" => self.source_app_icon_bytes(id)?,
            _ => return Err(AppError::NotFound),
        };
        Ok((cached.mime, cached.bytes))
    }

    fn preview_bytes(&self, id: &str) -> AppResult<CachedAsset> {
        let summary = self.history.summary(id)?;
        if summary.content_type != ContentType::Image {
            return Err(AppError::NotFound);
        }
        if let Some(hit) = self
            .preview_cache
            .lock()
            .map_err(|_| AppError::Platform("preview cache lock poisoned".into()))?
            .get(id)
        {
            return Ok(hit);
        }
        let disk_key = format!("{id}.png");
        if let Some(disk) = &self.disk_cache {
            if let Some(bytes) = disk.get("previews", &disk_key) {
                let asset = CachedAsset {
                    mime: "image/png",
                    bytes: Arc::from(bytes),
                };
                self.insert_preview(id.into(), asset.clone());
                return Ok(asset);
            }
        }
        let _permit = DecodePermit::acquire(&self.decode_slots)?;
        let Some(location) = self.history.flavor_location(id, "image/png")? else {
            return Err(AppError::NotFound);
        };
        let (mime, bytes) = platform::preview_from_location(&location).ok_or(AppError::NotFound)?;
        if let Some(disk) = &self.disk_cache {
            disk.put("previews", &disk_key, &bytes);
        }
        let asset = CachedAsset {
            mime,
            bytes: Arc::from(bytes),
        };
        self.insert_preview(id.into(), asset.clone());
        Ok(asset)
    }

    fn file_bytes(&self, id: &str, index: usize) -> AppResult<CachedAsset> {
        let summary = self.history.summary(id)?;
        if summary.content_type != ContentType::File {
            return Err(AppError::Validation("clip is not a file".into()));
        }
        let detail = ClipDetail {
            summary,
            plain_text: None,
            flavors: Vec::new(),
        };
        let path = normalized_file_path(&detail, index).ok_or(AppError::NotFound)?;
        let cache_key = file_cache_key(&path);
        if let Some(hit) = self
            .preview_cache
            .lock()
            .map_err(|_| AppError::Platform("preview cache lock poisoned".into()))?
            .get(&cache_key)
        {
            return Ok(hit);
        }
        let disk_key = format!("{cache_key}.png");
        if let Some(disk) = &self.disk_cache {
            if let Some(bytes) = disk.get("files", &disk_key) {
                let asset = CachedAsset {
                    mime: "image/png",
                    bytes: Arc::from(bytes),
                };
                self.insert_preview(cache_key, asset.clone());
                return Ok(asset);
            }
        }
        let _permit = DecodePermit::acquire(&self.decode_slots)?;
        let (mime, bytes) = platform::preview_from_path(&path).ok_or(AppError::NotFound)?;
        if let Some(disk) = &self.disk_cache {
            disk.put("files", &disk_key, &bytes);
        }
        let asset = CachedAsset {
            mime,
            bytes: Arc::from(bytes),
        };
        self.insert_preview(cache_key, asset.clone());
        Ok(asset)
    }

    fn thumbnail_bytes(&self, id: &str) -> AppResult<CachedAsset> {
        let summary = self.history.summary(id)?;
        if summary.content_type != ContentType::Image {
            return Err(AppError::NotFound);
        }
        if let Some(hit) = self
            .thumbnail_cache
            .lock()
            .map_err(|_| AppError::Platform("thumbnail cache lock poisoned".into()))?
            .get(id)
        {
            return Ok(hit);
        }
        let disk_key = format!("{id}.png");
        if let Some(disk) = &self.disk_cache {
            if let Some(bytes) = disk.get("thumbs", &disk_key) {
                let asset = CachedAsset {
                    mime: "image/png",
                    bytes: Arc::from(bytes),
                };
                self.insert_thumbnail(id.into(), asset.clone());
                return Ok(asset);
            }
        }
        let _permit = DecodePermit::acquire(&self.decode_slots)?;
        let Some(location) = self.history.flavor_location(id, "image/png")? else {
            return Err(AppError::NotFound);
        };
        let (mime, bytes) =
            platform::thumbnail_from_location(&location).ok_or(AppError::NotFound)?;
        if let Some(disk) = &self.disk_cache {
            disk.put("thumbs", &disk_key, &bytes);
        }
        let asset = CachedAsset {
            mime,
            bytes: Arc::from(bytes),
        };
        self.insert_thumbnail(id.into(), asset.clone());
        Ok(asset)
    }

    fn source_app_icon_bytes(&self, id: &str) -> AppResult<CachedAsset> {
        let summary = self.history.summary(id)?;
        let Some(source) = summary.source_app else {
            return Err(AppError::NotFound);
        };
        let flight = loop {
            let now = Instant::now();
            if let Ok(mut negative) = self.icon_negative_cache.lock() {
                negative.retain(|_, expires| *expires > now);
                if negative.contains_key(&source.id) {
                    return Err(AppError::NotFound);
                }
            }
            if let Ok(mut cache) = self.icon_cache.lock() {
                if let Some(hit) = cache.get(&source.id) {
                    return Ok(hit);
                }
            }
            if !source.id.starts_with("demo:") {
                if let Some(disk) = &self.disk_cache {
                    let disk_key = format!("{}.png", icon_cache_key(&source.id));
                    if let Some(bytes) = disk.get("icons", &disk_key) {
                        let asset = CachedAsset {
                            mime: "image/png",
                            bytes: Arc::from(bytes),
                        };
                        self.insert_icon(source.id.clone(), asset.clone());
                        return Ok(asset);
                    }
                }
            }
            let mut inflight = self
                .icon_inflight
                .lock()
                .map_err(|_| AppError::Platform("icon flight lock poisoned".into()))?;
            if let Some(flight) = inflight.get(&source.id).cloned() {
                drop(inflight);
                let mut done = flight
                    .0
                    .lock()
                    .map_err(|_| AppError::Platform("icon flight state poisoned".into()))?;
                while !*done {
                    done = flight
                        .1
                        .wait(done)
                        .map_err(|_| AppError::Platform("icon flight wait poisoned".into()))?;
                }
                continue;
            }
            let flight = Arc::new((Mutex::new(false), Condvar::new()));
            inflight.insert(source.id.clone(), flight.clone());
            break flight;
        };

        let _permit = match DecodePermit::acquire(&self.decode_slots) {
            Ok(permit) => permit,
            Err(error) => {
                self.finish_icon_flight(&source.id, &flight);
                return Err(error);
            }
        };
        let icon = demo_source_icon(&source.id).or_else(|| platform::source_app_icon(&source.id));
        let Some((mime, bytes)) = icon else {
            log::warn!("source icon unavailable for {}", source.id);
            if let Ok(mut cache) = self.icon_negative_cache.lock() {
                cache.insert(source.id.clone(), Instant::now() + ICON_NEGATIVE_TTL);
            }
            self.finish_icon_flight(&source.id, &flight);
            return Err(AppError::NotFound);
        };
        if !source.id.starts_with("demo:") {
            if let Some(disk) = &self.disk_cache {
                let disk_key = format!("{}.png", icon_cache_key(&source.id));
                disk.put("icons", &disk_key, &bytes);
            }
        }
        let asset = CachedAsset {
            mime,
            bytes: Arc::from(bytes),
        };
        self.insert_icon(source.id.clone(), asset.clone());
        self.finish_icon_flight(&source.id, &flight);
        Ok(asset)
    }

    fn insert_preview(&self, key: String, asset: CachedAsset) {
        if let Ok(mut cache) = self.preview_cache.lock() {
            let len = asset.bytes.len();
            cache.insert(key, asset, len);
        }
    }

    fn insert_thumbnail(&self, key: String, asset: CachedAsset) {
        if let Ok(mut cache) = self.thumbnail_cache.lock() {
            let len = asset.bytes.len();
            cache.insert(key, asset, len);
        }
    }

    fn insert_icon(&self, key: String, asset: CachedAsset) {
        if let Ok(mut cache) = self.icon_cache.lock() {
            let len = asset.bytes.len();
            cache.insert(key, asset, len);
        }
    }

    fn finish_icon_flight(&self, id: &str, flight: &IconFlight) {
        if let Ok(mut inflight) = self.icon_inflight.lock() {
            inflight.remove(id);
        }
        if let Ok(mut done) = flight.0.lock() {
            *done = true;
            flight.1.notify_all();
        }
    }
}

fn file_cache_key(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(path.to_string_lossy().as_bytes());
    if let Ok(meta) = std::fs::metadata(path) {
        hasher.update(meta.len().to_be_bytes());
        if let Ok(modified) = meta.modified() {
            if let Ok(since) = modified.duration_since(SystemTime::UNIX_EPOCH) {
                hasher.update(since.as_nanos().to_be_bytes());
            }
        }
    }
    hex::encode(hasher.finalize())
}

fn icon_cache_key(app_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(app_id.as_bytes());
    if let Ok(meta) = std::fs::metadata(app_id) {
        if let Ok(modified) = meta.modified() {
            if let Ok(since) = modified.duration_since(SystemTime::UNIX_EPOCH) {
                hasher.update(since.as_secs().to_be_bytes());
            }
        }
    }
    hex::encode(hasher.finalize())
}

struct DecodePermit {
    slots: Arc<(Mutex<usize>, Condvar)>,
}

impl DecodePermit {
    fn acquire(slots: &Arc<(Mutex<usize>, Condvar)>) -> AppResult<Self> {
        let (lock, wake) = (&slots.0, &slots.1);
        let mut available = lock
            .lock()
            .map_err(|_| AppError::Platform("asset decode limiter lock poisoned".into()))?;
        while *available == 0 {
            available = wake
                .wait(available)
                .map_err(|_| AppError::Platform("asset decode limiter wait poisoned".into()))?;
        }
        *available -= 1;
        drop(available);
        Ok(Self {
            slots: slots.clone(),
        })
    }
}

impl Drop for DecodePermit {
    fn drop(&mut self) {
        if let Ok(mut available) = self.slots.0.lock() {
            *available += 1;
            self.slots.1.notify_one();
        }
    }
}

fn demo_source_icon(id: &str) -> Option<(&'static str, Vec<u8>)> {
    let (mime, bytes): (&'static str, &[u8]) = match id.strip_prefix("demo:")? {
        "chrome" => (
            "image/png",
            include_bytes!("../../assets/demo-sources/chrome.png"),
        ),
        "safari" => (
            "image/png",
            include_bytes!("../../assets/demo-sources/safari.png"),
        ),
        "edge" => (
            "image/svg+xml",
            include_bytes!("../../assets/demo-sources/edge.svg"),
        ),
        "codex" => (
            "image/svg+xml",
            include_bytes!("../../assets/demo-sources/codex.svg"),
        ),
        "claude" => (
            "image/svg+xml",
            include_bytes!("../../assets/demo-sources/claude.svg"),
        ),
        "finder" => (
            "image/png",
            include_bytes!("../../assets/demo-sources/finder.png"),
        ),
        "preview" => (
            "image/png",
            include_bytes!("../../assets/demo-sources/preview.png"),
        ),
        "clipclop" => ("image/png", include_bytes!("../../../static/app-icon.png")),
        _ => return None,
    };
    if mime == "image/svg+xml" {
        Some((mime, bytes.to_vec()))
    } else {
        platform::icon_png_bytes(bytes.to_vec()).map(|png| ("image/png", png))
    }
}

#[cfg(target_os = "macos")]
fn file_access_denied(path: Option<&Path>) -> bool {
    path.is_some_and(|path| {
        std::fs::File::open(path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
    })
}

#[cfg(not(target_os = "macos"))]
fn file_access_denied(_path: Option<&Path>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        history::{ClipMetadata, Flavor, NewClip, SourceApp},
        storage::{Database, FlavorData},
    };
    use base64::{engine::general_purpose::STANDARD, Engine};
    use chrono::Utc;

    #[test]
    fn custom_protocol_uses_the_platform_webview_origin() {
        assert_eq!(
            protocol_url_for_platform(7, "thumbnail/clip", true),
            "http://clipclop-asset.localhost/7/thumbnail/clip"
        );
        assert_eq!(
            protocol_url_for_platform(7, "thumbnail/clip", false),
            "clipclop-asset://localhost/7/thumbnail/clip"
        );
    }

    #[test]
    fn preview_resource_ipc_shape_is_stable() {
        assert_eq!(
            serde_json::to_value(PreviewResource {
                data_url: None,
                url: Some("clipclop-asset://localhost/1/preview/clip".into()),
                byte_size: Some(1),
                access_denied: false,
                is_directory: false,
            })
            .unwrap(),
            serde_json::json!({
                "data_url": null,
                "url": "clipclop-asset://localhost/1/preview/clip",
                "byte_size": 1,
                "access_denied": false,
                "is_directory": false
            })
        );
    }

    #[test]
    fn byte_lru_is_bounded_and_evicts_the_oldest_entry() {
        let mut cache: ByteLru<String> = ByteLru::new(4);
        cache.insert("a".into(), "a".into(), 2);
        cache.insert("b".into(), "b".into(), 2);
        assert_eq!(cache.get("a"), Some("a".into()));
        cache.insert("c".into(), "c".into(), 2);
        assert!(cache.get("b").is_none());
        assert_eq!(cache.get("a"), Some("a".into()));
        assert_eq!(cache.get("c"), Some("c".into()));
        cache.remove("a");
        assert!(cache.get("a").is_none());
    }

    #[test]
    fn evict_and_clear_memory_caches_respect_l1_and_l2_boundaries() {
        let temp = tempfile::tempdir().unwrap();
        let history = HistoryService::new(Arc::new(Database::in_memory().unwrap()));
        let disk = DerivedDiskCache::open(temp.path().to_path_buf()).unwrap();
        let assets = AssetService::new(history.clone(), Some(disk.clone()));
        let png = STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
            .unwrap();
        let id = history
            .capture(&NewClip {
                content_type: ContentType::Image,
                plain_text: None,
                preview: "1 × 1".into(),
                source_app: None,
                flavors: vec![Flavor {
                    format: "image/png".into(),
                    payload: png.clone(),
                }],
                metadata: ClipMetadata::default(),
                content_hash: "cache-test".into(),
                created_at: Utc::now(),
            })
            .unwrap();

        let (mime, bytes) = assets.read_protocol_asset("thumbnail", &id, None).unwrap();
        assert_eq!(mime, "image/png");
        assert!(!bytes.is_empty());
        assert!(disk.get("thumbs", &format!("{id}.png")).is_some());

        // Clearing memory caches frees L1 RAM while keeping L2 disk cache warm.
        assets.clear_memory_caches();
        assert_eq!(assets.thumbnail_cache.lock().unwrap().bytes, 0);
        assert!(disk.get("thumbs", &format!("{id}.png")).is_some());

        // Evicting a clip removes both L1 and L2 entries.
        assets.evict_clip(&id);
        assert!(disk.get("thumbs", &format!("{id}.png")).is_none());
    }

    #[test]
    fn concurrent_missing_icon_requests_share_the_inflight_path() {
        let history = HistoryService::new(Arc::new(Database::in_memory().unwrap()));
        let id = history
            .capture(&NewClip {
                content_type: ContentType::Text,
                plain_text: Some("hello".into()),
                preview: "hello".into(),
                source_app: Some(SourceApp {
                    id: "/not/a/real/application".into(),
                    name: "Missing".into(),
                }),
                flavors: vec![],
                metadata: ClipMetadata::default(),
                content_hash: "concurrent-icon".into(),
                created_at: Utc::now(),
            })
            .unwrap();
        let assets = Arc::new(AssetService::new(history, None));
        let workers = (0..8)
            .map(|_| {
                let assets = assets.clone();
                let id = id.clone();
                std::thread::spawn(move || assets.read_protocol_asset("icon", &id, None).is_err())
            })
            .collect::<Vec<_>>();
        for worker in workers {
            assert!(worker.join().unwrap());
        }
        assert_eq!(assets.icon_negative_cache.lock().unwrap().len(), 1);
        assert!(assets.probe_source_app_icon(&id, 1).unwrap().url.is_none());
    }

    #[test]
    fn derivation_returns_raw_png_bytes_without_base64() {
        let png = STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
            .unwrap();
        let location = FlavorData::Inline(png.clone());
        let (mime, preview) = platform::preview_from_location(&location).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(preview, png);
        let (thumb_mime, thumb) = platform::thumbnail_from_location(&location).unwrap();
        assert_eq!(thumb_mime, "image/png");
        assert!(thumb.starts_with(b"\x89PNG"));
        assert!(platform::source_app_icon("/not/a/real/application").is_none());
    }

    #[test]
    fn bundled_demo_source_icons_cover_the_website_fixture() {
        for icon in [
            "chrome", "safari", "edge", "codex", "claude", "finder", "preview", "clipclop",
        ] {
            let (mime, bytes) = demo_source_icon(&format!("demo:{icon}")).unwrap();
            assert!(mime.starts_with("image/"));
            assert!(!bytes.is_empty());
        }
        assert!(demo_source_icon("demo:unknown").is_none());
    }

    #[test]
    fn probe_methods_never_decode_images_and_reject_invalid_files() {
        let temp = tempfile::tempdir().unwrap();
        let text_file = temp.path().join("notes.txt");
        std::fs::write(&text_file, b"plain text file").unwrap();
        let png_file = temp.path().join("pic.png");
        let png = STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
            .unwrap();
        std::fs::write(&png_file, &png).unwrap();

        let history = HistoryService::new(Arc::new(Database::in_memory().unwrap()));
        let assets = AssetService::new(history.clone(), None);

        let text_clip = history
            .capture(&NewClip {
                content_type: ContentType::File,
                plain_text: None,
                preview: "notes.txt".into(),
                source_app: None,
                flavors: vec![],
                metadata: ClipMetadata {
                    files: vec![text_file.to_string_lossy().into_owned()],
                    ..Default::default()
                },
                content_hash: "file-text".into(),
                created_at: Utc::now(),
            })
            .unwrap();
        let probed_text = assets.probe_file_asset(&text_clip, 0, 1).unwrap();
        assert!(probed_text.url.is_none());
        assert_eq!(probed_text.byte_size, Some(15));

        let img_clip = history
            .capture(&NewClip {
                content_type: ContentType::File,
                plain_text: None,
                preview: "pic.png".into(),
                source_app: None,
                flavors: vec![],
                metadata: ClipMetadata {
                    files: vec![png_file.to_string_lossy().into_owned()],
                    ..Default::default()
                },
                content_hash: "file-img".into(),
                created_at: Utc::now(),
            })
            .unwrap();
        let probed_img = assets.probe_file_asset(&img_clip, 0, 1).unwrap();
        assert_eq!(
            probed_img.url,
            Some(protocol_url(1, &format!("file/{img_clip}/0")))
        );

        let malformed = history
            .capture(&NewClip {
                content_type: ContentType::Image,
                plain_text: None,
                preview: "malformed".into(),
                source_app: None,
                flavors: vec![],
                metadata: ClipMetadata {
                    files: vec![png_file.to_string_lossy().into_owned()],
                    ..Default::default()
                },
                content_hash: "malformed-file-metadata".into(),
                created_at: Utc::now(),
            })
            .unwrap();
        assert!(assets
            .read_protocol_asset("preview", &malformed, None)
            .is_err());
        assert!(matches!(
            assets.probe_file_asset(&malformed, 0, 1),
            Err(AppError::Validation(_))
        ));
    }

    #[test]
    fn downscales_large_png_and_rejects_corrupt_bytes() {
        let icon = include_bytes!("../../../static/app-icon.png");
        let (iw, ih) = platform::png_dimensions(icon).unwrap();
        assert!(iw <= 960 && ih <= 640);

        let (mime, preview) = platform::preview_from_png_bytes(icon).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(preview, icon);

        let thumb = platform::thumbnail_from_png_bytes(icon).unwrap();
        let (tw, th) = platform::png_dimensions(&thumb).unwrap();
        assert!(tw <= 96 && th <= 96);

        assert!(platform::preview_from_png_bytes(b"not a png").is_none());
        assert!(platform::thumbnail_from_png_bytes(b"not a png").is_none());
    }
}
