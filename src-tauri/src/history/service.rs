use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, MutexGuard,
};

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

use crate::error::AppResult;
use crate::storage::{Database, FlavorData};

use super::{
    ClipDetail, ClipSummary, ContentType, Flavor, HistoryFacets, HistoryPage, HistoryQuery, NewClip,
};

#[derive(Clone)]
pub struct HistoryService {
    database: Arc<Database>,
    lifecycle: Arc<Mutex<()>>,
    revision: Arc<AtomicU64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistoryChange {
    pub revision: u64,
    pub kind: String,
    pub ids: Vec<String>,
}

impl HistoryService {
    pub fn new(database: Arc<Database>) -> Self {
        Self::with_revision(database, Arc::new(AtomicU64::new(0)))
    }

    pub fn with_revision(database: Arc<Database>, revision: Arc<AtomicU64>) -> Self {
        Self {
            database,
            lifecycle: Arc::new(Mutex::new(())),
            revision,
        }
    }

    pub fn publish(
        &self,
        kind: impl Into<String>,
        ids: impl IntoIterator<Item = String>,
    ) -> HistoryChange {
        HistoryChange {
            revision: self.revision.fetch_add(1, Ordering::Relaxed) + 1,
            kind: kind.into(),
            ids: ids.into_iter().collect(),
        }
    }

    pub fn capture(&self, clip: &NewClip) -> AppResult<String> {
        let _guard = self.lock_lifecycle()?;
        self.database.capture_clip(clip)
    }

    pub fn query(&self, request: &HistoryQuery) -> AppResult<HistoryPage> {
        self.database.query_history(request)
    }

    pub fn clip_page(&self, id: &str, page_size: u32) -> AppResult<u32> {
        self.database.clip_page(id, page_size)
    }

    pub fn facets(&self, request: &HistoryQuery, source_query: &str) -> AppResult<HistoryFacets> {
        self.database.history_facets(request, source_query)
    }

    pub fn get(&self, id: &str) -> AppResult<ClipDetail> {
        let mut detail = self.get_full(id)?;
        if let Some(text) = &mut detail.plain_text {
            truncate_preview(text);
        }
        Ok(detail)
    }

    pub(crate) fn get_full(&self, id: &str) -> AppResult<ClipDetail> {
        self.database.get_clip(id)
    }

    pub fn summary(&self, id: &str) -> AppResult<ClipSummary> {
        self.database.get_summary(id)
    }

    pub fn flavors(&self, id: &str) -> AppResult<Vec<Flavor>> {
        self.database.get_flavors(id)
    }

    pub fn flavor(&self, id: &str, format: &str) -> AppResult<Option<Flavor>> {
        self.database.get_flavor(id, format)
    }

    pub fn flavor_location(&self, id: &str, format: &str) -> AppResult<Option<FlavorData>> {
        self.database.get_flavor_location(id, format)
    }

    pub fn content_type(&self, id: &str) -> AppResult<ContentType> {
        Ok(self.get_full(id)?.summary.content_type)
    }

    pub fn mark_used(&self, id: &str, promote: bool) -> AppResult<bool> {
        let _guard = self.lock_lifecycle()?;
        self.database.touch_clip(id, promote)
    }

    pub fn lock_lifecycle(&self) -> AppResult<MutexGuard<'_, ()>> {
        self.lifecycle
            .lock()
            .map_err(|_| crate::error::AppError::Storage("history lifecycle lock poisoned".into()))
    }

    pub fn set_favorite(&self, id: &str, favorite: bool) -> AppResult<()> {
        let _guard = self.lock_lifecycle()?;
        self.database.set_favorite(id, favorite)
    }

    pub fn delete(&self, id: &str) -> AppResult<()> {
        self.database.delete_clip(id)
    }

    pub fn clear(&self) -> AppResult<u64> {
        self.database.clear()
    }

    pub(crate) fn clear_candidate_ids(&self) -> AppResult<Vec<String>> {
        self.database.clear_candidate_ids()
    }

    pub fn reclaim_memory(&self) -> AppResult<()> {
        self.database.reclaim_memory()
    }

    pub fn retention_cutoff(retention_days: u32) -> DateTime<Utc> {
        Utc::now() - Duration::days(i64::from(retention_days))
    }

    pub fn cleanup_candidates(
        &self,
        retention_days: Option<u32>,
        history_limit: Option<u32>,
    ) -> AppResult<Vec<String>> {
        self.database
            .cleanup_candidate_ids(retention_days.map(Self::retention_cutoff), history_limit)
    }

    pub fn delete_ids(&self, ids: &[String]) -> AppResult<u64> {
        self.database.delete_clip_ids(ids)
    }
}

const MAX_PREVIEW_CHARS: usize = 100_000;

fn truncate_preview(text: &mut String) {
    if let Some((byte_index, _)) = text.char_indices().nth(MAX_PREVIEW_CHARS) {
        text.truncate(byte_index);
        text.push('…');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Database;
    use chrono::Duration;
    use std::sync::Arc;

    #[test]
    fn preview_limit_preserves_utf8_boundaries() {
        let mut text = "界".repeat(MAX_PREVIEW_CHARS + 1);
        truncate_preview(&mut text);
        assert_eq!(text.chars().count(), MAX_PREVIEW_CHARS + 1);
        assert!(text.ends_with('…'));
    }

    #[test]
    fn capture_deduplicates_at_any_interval_and_prunes_by_retention() {
        let temp = tempfile::tempdir().unwrap();
        let history = HistoryService::new(Arc::new(
            Database::open(&temp.path().join("history.db")).unwrap(),
        ));
        let clip = NewClip {
            content_type: crate::history::ContentType::Text,
            plain_text: Some("same".into()),
            preview: "same".into(),
            source_app: None,
            flavors: vec![Flavor {
                format: "text/plain".into(),
                payload: b"same".to_vec(),
            }],
            metadata: Default::default(),
            content_hash: "same-hash".into(),
            created_at: Utc::now(),
        };
        let first_id = history.capture(&clip).unwrap();
        let mut repeated = clip.clone();
        repeated.created_at += Duration::minutes(5);
        assert_eq!(history.capture(&repeated).unwrap(), first_id);
        let mut old = clip.clone();
        old.content_hash = "old-hash".into();
        old.created_at = Utc::now() - Duration::days(8);
        assert_ne!(history.capture(&old).unwrap(), first_id);
        let expired = history.cleanup_candidates(Some(7), None).unwrap();
        assert_eq!(history.delete_ids(&expired).unwrap(), 1);
        assert_eq!(history.query(&HistoryQuery::default()).unwrap().total, 1);
    }
}
