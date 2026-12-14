use tauri::{AppHandle, Emitter};

use crate::{
    assets::AssetService,
    clipboard::SystemClipboard,
    error::AppResult,
    history::{HistoryChange, HistoryService},
    preview::ExternalPreviewService,
};

pub fn apply_retention(
    app: &AppHandle,
    history: &HistoryService,
    assets: &AssetService,
    preview: &ExternalPreviewService,
    retention_days: Option<u32>,
    history_limit: Option<u32>,
) -> AppResult<Option<HistoryChange>> {
    let _history_guard = history.lock_lifecycle()?;
    let ids = history.cleanup_candidates(retention_days, history_limit)?;
    if ids.is_empty() {
        return Ok(None);
    }
    let _guard = preview.lock_lifecycle()?;
    for id in &ids {
        preview.delete_cached(app, id)?;
    }
    history.delete_ids(&ids)?;
    for id in &ids {
        assets.evict_clip(id);
    }
    Ok(Some(history.publish("retention", ids)))
}

pub fn delete_clip(
    app: &AppHandle,
    history: &HistoryService,
    assets: &AssetService,
    preview: &ExternalPreviewService,
    id: &str,
) -> AppResult<HistoryChange> {
    let _guard = preview.lock_lifecycle()?;
    cleanup_then_persist(|| preview.delete_cached(app, id), || history.delete(id))?;
    assets.evict_clip(id);
    Ok(history.publish("delete", [id.to_owned()]))
}

pub fn clear_history(
    app: &AppHandle,
    history: &HistoryService,
    assets: &AssetService,
    preview: &ExternalPreviewService,
) -> AppResult<(u64, Option<HistoryChange>)> {
    let _guard = preview.lock_lifecycle()?;
    let ids = history.clear_candidate_ids()?;
    let removed = cleanup_then_persist(|| preview.clear_cached(app), || history.clear())?;
    assets.clear_all_caches();
    let change = (removed > 0).then(|| history.publish("clear", ids));
    Ok((removed, change))
}

pub fn copy_clip(
    app: &AppHandle,
    history: &HistoryService,
    settings: &crate::settings::SettingsService,
    id: &str,
    plain_text_only: bool,
) -> AppResult<bool> {
    let settings = settings.get_stored()?;
    SystemClipboard::write(
        history.flavors(id)?,
        plain_text_only,
        settings.trim_whitespace,
    )?;
    match history.mark_used(id, settings.move_used_to_top) {
        Ok(updated) => {
            if updated {
                let _ = app.emit(
                    "history_changed",
                    history.publish("mark_used", [id.to_owned()]),
                );
            }
            Ok(updated && settings.move_used_to_top)
        }
        Err(error) => {
            log::warn!("clipboard copy succeeded but history usage update failed: {error}");
            Ok(false)
        }
    }
}

fn cleanup_then_persist<T>(
    cleanup: impl FnOnce() -> AppResult<()>,
    persist: impl FnOnce() -> AppResult<T>,
) -> AppResult<T> {
    cleanup()?;
    persist()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;
    use std::cell::RefCell;

    #[test]
    fn cleanup_failure_preserves_persisted_history() {
        let order = RefCell::new(Vec::new());
        let result = cleanup_then_persist(
            || {
                order.borrow_mut().push("cleanup");
                Err(AppError::Platform("cache unavailable".into()))
            },
            || {
                order.borrow_mut().push("persist");
                Ok(7)
            },
        );
        assert!(result.is_err());
        assert_eq!(*order.borrow(), ["cleanup"]);
    }
}
