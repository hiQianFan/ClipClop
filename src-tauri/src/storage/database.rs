use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, params_from_iter, types::Value, Connection, OptionalExtension, Row};
use uuid::Uuid;

use super::blobs::{BlobStore, INLINE_BLOB_THRESHOLD};
use crate::error::{AppError, AppResult};
use crate::history::{
    ClipDetail, ClipSummary, ContentType, Flavor, FlavorInfo, HistoryFacets, HistoryPage,
    HistoryQuery, HistorySourceOption, NewClip, SourceApp,
};

#[cfg(test)]
use super::migrations::{SCHEMA, SCHEMA_VERSION};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlavorData {
    Inline(Vec<u8>),
    File(PathBuf),
}

pub struct Database {
    connection: Mutex<Connection>,
    blobs: Option<BlobStore>,
    // Kept until after the SQLite connection closes. Never unlink a live lock file.
    _lock: Option<std::fs::File>,
}

impl Database {
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| AppError::Storage(error.to_string()))?;
        }
        let lock = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("db.lock"))
            .map_err(super::backup::storage_error)?;
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => AppError::DatabaseInUse,
            std::fs::TryLockError::Error(error) => super::backup::storage_error(error),
        })?;
        let mut connection = Connection::open(path)?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        super::migrations::initialize(&mut connection, Some(path))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        configure_memory_bounds(&connection)?;
        let blobs = BlobStore::open(path.with_extension("blobs"))?;
        if let Ok(referenced) = collect_all_blob_paths(&connection) {
            if let Err(error) =
                blobs.prune_orphans(&referenced, std::time::Duration::from_secs(300))
            {
                log::warn!("startup blob orphan sweep skipped: {error}");
            }
        }
        Ok(Self {
            connection: Mutex::new(connection),
            blobs: Some(blobs),
            _lock: Some(lock),
        })
    }

    pub fn in_memory() -> AppResult<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(mut connection: Connection) -> AppResult<Self> {
        connection.pragma_update(None, "foreign_keys", "ON")?;
        super::migrations::initialize(&mut connection, None)?;
        configure_memory_bounds(&connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
            blobs: None,
            _lock: None,
        })
    }

    pub(super) fn connection(&self) -> AppResult<MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| AppError::Storage("database lock was poisoned".into()))
    }

    pub fn capture_clip(&self, clip: &NewClip) -> AppResult<String> {
        let mut connection = self.connection()?;
        let mut written_blobs = Vec::new();
        let result = (|| -> AppResult<String> {
            let transaction = connection.transaction()?;
            let captured_at = timestamp(clip.created_at);
            let existing_id = transaction
                .query_row(
                    "SELECT id FROM clips WHERE content_hash = ?1 ORDER BY created_at DESC LIMIT 1",
                    [&clip.content_hash],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            if let Some(id) = existing_id {
                let source_id = clip.source_app.as_ref().map(|source| source.id.as_str());
                let source_name = clip.source_app.as_ref().map(|source| source.name.as_str());
                transaction.execute(
                    "UPDATE clips SET last_used_at = ?1, sort_at = ?1, source_id = ?2, source_name = ?3 WHERE id = ?4",
                    params![captured_at, source_id, source_name, id],
                )?;
                transaction.execute(
                    "UPDATE clips_fts SET source_name = ?1 WHERE clip_id = ?2",
                    params![source_name, id],
                )?;
                transaction.commit()?;
                return Ok(id);
            }
            let id = Uuid::now_v7().to_string();
            let byte_size: usize = clip.flavors.iter().map(|flavor| flavor.payload.len()).sum();
            let source_id = clip.source_app.as_ref().map(|source| source.id.as_str());
            let source_name = clip.source_app.as_ref().map(|source| source.name.as_str());
            transaction.execute(
                "INSERT INTO clips (id, content_type, plain_text, preview, source_id, source_name, created_at, last_used_at, sort_at, content_hash, byte_size, metadata_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?7, ?8, ?9, ?10)",
                params![
                    id,
                    clip.content_type.to_string(),
                    clip.plain_text,
                    clip.preview,
                    source_id,
                    source_name,
                    captured_at,
                    clip.content_hash,
                    byte_size as i64,
                    serde_json::to_string(&clip.metadata)?,
                ],
            )?;
            for flavor in &clip.flavors {
                if let Some(blobs) = &self.blobs {
                    if flavor.payload.len() > INLINE_BLOB_THRESHOLD {
                        let blob_key = blobs.write(&flavor.payload)?;
                        written_blobs.push(blob_key.clone());
                        transaction.execute(
                            "INSERT INTO clip_flavors (clip_id, format, inline_data, blob_path, byte_size) VALUES (?1, ?2, NULL, ?3, ?4)",
                            params![id, flavor.format, blob_key, flavor.payload.len() as i64],
                        )?;
                        continue;
                    }
                }
                transaction.execute(
                    "INSERT INTO clip_flavors (clip_id, format, inline_data, blob_path, byte_size) VALUES (?1, ?2, ?3, NULL, ?4)",
                    params![id, flavor.format, flavor.payload, flavor.payload.len() as i64],
                )?;
            }
            transaction.execute(
                "INSERT INTO clips_fts (clip_id, plain_text, preview, source_name) VALUES (?1, ?2, ?3, ?4)",
                params![id, clip.plain_text, clip.preview, source_name],
            )?;
            transaction.commit()?;
            Ok(id)
        })();
        if result.is_err() && !written_blobs.is_empty() {
            cleanup_unreferenced_blobs(&connection, self.blobs.as_ref(), written_blobs);
        }
        result
    }

    pub fn query_history(&self, request: &HistoryQuery) -> AppResult<HistoryPage> {
        if request.page == 0 || request.page > 1_000_000 || !(1..=100).contains(&request.page_size)
        {
            return Err(AppError::Validation(
                "page must be positive and page_size must be between 1 and 100".into(),
            ));
        }
        if request.query.chars().count() > 256 {
            return Err(AppError::Validation(
                "search query exceeds 256 characters".into(),
            ));
        }

        let (conditions, values) = query_conditions(request, true, true);
        let where_clause = where_clause(&conditions);
        let connection = self.connection()?;
        let total: u64 = connection.query_row(
            &format!("SELECT COUNT(*) FROM clips c{where_clause}"),
            params_from_iter(values.clone()),
            |row| row.get(0),
        )?;
        let offset = (request.page - 1)
            .checked_mul(request.page_size)
            .ok_or_else(|| AppError::Validation("page offset is too large".into()))?;
        let mut page_values = values;
        page_values.push(Value::Integer(request.page_size.into()));
        page_values.push(Value::Integer(offset.into()));
        let sql = format!(
            "SELECT c.id, c.content_type, c.preview, c.source_id, c.source_name, c.created_at, c.byte_size, c.metadata_json, c.last_used_at, c.favorited_at IS NOT NULL
             FROM clips c{where_clause}
             ORDER BY {} DESC, c.id DESC LIMIT ? OFFSET ?",
            if request.favorites_only { "c.favorited_at" } else { "c.sort_at" }
        );
        let mut statement = connection.prepare(&sql)?;
        let items = statement
            .query_map(params_from_iter(page_values), summary_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(HistoryPage {
            items,
            page: request.page,
            page_size: request.page_size,
            total,
            total_pages: total.div_ceil(request.page_size as u64) as u32,
        })
    }

    pub fn clip_page(&self, id: &str, page_size: u32) -> AppResult<u32> {
        if !(1..=100).contains(&page_size) {
            return Err(AppError::Validation(
                "page_size must be between 1 and 100".into(),
            ));
        }
        self.connection()?.query_row(
            "SELECT (SELECT COUNT(*) FROM clips c WHERE (c.sort_at, c.id) > (target.sort_at, target.id)) / ?2 + 1 FROM clips target WHERE target.id = ?1",
            params![id, page_size],
            |row| row.get(0),
        ).optional()?.ok_or(AppError::NotFound)
    }

    pub fn history_facets(
        &self,
        request: &HistoryQuery,
        source_query: &str,
    ) -> AppResult<HistoryFacets> {
        let connection = self.connection()?;
        let (type_conditions, type_values) = query_conditions(request, false, true);
        let type_where = where_clause(&type_conditions);
        let mut type_statement = connection.prepare(&format!(
            "SELECT content_type, COUNT(*) FROM clips c{type_where} GROUP BY content_type"
        ))?;
        let type_counts = type_statement
            .query_map(params_from_iter(type_values), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
            })?
            .collect::<Result<std::collections::BTreeMap<_, _>, _>>()?;
        let type_total = type_counts.values().sum();

        let mut statement = connection.prepare(
            "SELECT source_id, source_name FROM clips
             WHERE source_id IS NOT NULL AND source_name IS NOT NULL
               AND (source_name LIKE ?1 ESCAPE '\\' OR source_id LIKE ?1 ESCAPE '\\')
             GROUP BY source_id, source_name ORDER BY MAX(last_used_at) DESC LIMIT 20",
        )?;
        let pattern = format!("%{}%", like_pattern(source_query.trim()));
        let source_apps = statement
            .query_map([pattern], |row| {
                Ok(SourceApp {
                    id: row.get(0)?,
                    name: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let (availability_conditions, availability_values) = query_conditions(request, true, false);
        // ponytail: at most 20 tiny COUNT queries; replace with one conditional aggregate if profiling shows it matters.
        let mut sources = Vec::with_capacity(source_apps.len());
        for source in source_apps {
            let mut conditions = availability_conditions.clone();
            conditions.push("c.source_id = ?");
            let mut values = availability_values.clone();
            values.push(Value::Text(source.id.clone()));
            let count: u64 = connection.query_row(
                &format!("SELECT COUNT(*) FROM clips c{}", where_clause(&conditions)),
                params_from_iter(values),
                |row| row.get(0),
            )?;
            sources.push(HistorySourceOption {
                source,
                available: count > 0,
            });
        }
        Ok(HistoryFacets {
            type_total,
            type_counts,
            sources,
        })
    }

    pub fn get_clip(&self, id: &str) -> AppResult<ClipDetail> {
        let connection = self.connection()?;
        let (summary, plain_text) = connection
            .query_row(
                "SELECT id, content_type, preview, source_id, source_name, created_at, byte_size, metadata_json, last_used_at, favorited_at IS NOT NULL, plain_text
                 FROM clips WHERE id = ?1",
                [id],
                |row| Ok((summary_from_row(row)?, row.get(10)?)),
            )
            .optional()?
            .ok_or(AppError::NotFound)?;
        let mut statement = connection.prepare(
            "SELECT format, byte_size FROM clip_flavors WHERE clip_id = ?1 ORDER BY format",
        )?;
        let flavors = statement
            .query_map([id], |row| {
                Ok(FlavorInfo {
                    format: row.get(0)?,
                    byte_size: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ClipDetail {
            summary,
            plain_text,
            flavors,
        })
    }

    pub fn get_summary(&self, id: &str) -> AppResult<ClipSummary> {
        self.connection()?
            .query_row(
                "SELECT id, content_type, preview, source_id, source_name, created_at, byte_size, metadata_json, last_used_at, favorited_at IS NOT NULL
                 FROM clips WHERE id = ?1",
                [id],
                summary_from_row,
            )
            .optional()?
            .ok_or(AppError::NotFound)
    }

    pub fn get_flavor(&self, id: &str, format: &str) -> AppResult<Option<Flavor>> {
        let connection = self.connection()?;
        let row = connection
            .query_row(
                "SELECT format, inline_data, blob_path FROM clip_flavors WHERE clip_id = ?1 AND format = ?2",
                params![id, format],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<Vec<u8>>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((format, inline_data, blob_path)) => {
                let payload = resolve_flavor_payload(self.blobs.as_ref(), inline_data, blob_path)?;
                Ok(Some(Flavor { format, payload }))
            }
            None => Ok(None),
        }
    }

    pub fn get_flavor_location(&self, id: &str, format: &str) -> AppResult<Option<FlavorData>> {
        let connection = self.connection()?;
        let row = connection
            .query_row(
                "SELECT inline_data, blob_path FROM clip_flavors WHERE clip_id = ?1 AND format = ?2",
                params![id, format],
                |row| {
                    Ok((
                        row.get::<_, Option<Vec<u8>>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((Some(inline), _)) => Ok(Some(FlavorData::Inline(inline))),
            Some((None, Some(blob_key))) => {
                let path = self
                    .blobs
                    .as_ref()
                    .and_then(|blobs| blobs.resolve_path(&blob_key))
                    .ok_or_else(|| AppError::Storage("external blob store unavailable".into()))?;
                Ok(Some(FlavorData::File(path)))
            }
            Some((None, None)) => Err(AppError::Storage("clip flavor has no payload".into())),
            None => Ok(None),
        }
    }

    pub fn get_flavors(&self, id: &str) -> AppResult<Vec<Flavor>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT format, inline_data, blob_path FROM clip_flavors WHERE clip_id = ?1 ORDER BY format",
        )?;
        let rows = statement
            .query_map([id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        drop(connection);
        rows.into_iter()
            .map(|(format, inline_data, blob_path)| {
                let payload = resolve_flavor_payload(self.blobs.as_ref(), inline_data, blob_path)?;
                Ok(Flavor { format, payload })
            })
            .collect()
    }

    pub fn touch_clip(&self, id: &str, promote: bool) -> AppResult<bool> {
        let used_at = timestamp(Utc::now());
        Ok(self.connection()?.execute(
            "UPDATE clips SET last_used_at = ?1, sort_at = CASE WHEN ?3 THEN ?1 ELSE sort_at END WHERE id = ?2",
            params![used_at, id, promote],
        )? > 0)
    }

    pub fn set_favorite(&self, id: &str, favorite: bool) -> AppResult<()> {
        let changed = self.connection()?.execute(
            "UPDATE clips SET favorited_at = CASE WHEN ?2 THEN COALESCE(favorited_at, ?3) ELSE NULL END WHERE id = ?1",
            params![id, favorite, timestamp(Utc::now())],
        )?;
        if changed == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    pub fn cleanup_candidate_ids(
        &self,
        cutoff: Option<DateTime<Utc>>,
        limit: Option<u32>,
    ) -> AppResult<Vec<String>> {
        let connection = self.connection()?;
        let mut ids = std::collections::BTreeSet::new();
        if let Some(cutoff) = cutoff {
            let mut statement = connection
                .prepare("SELECT id FROM clips WHERE favorited_at IS NULL AND last_used_at < ?1")?;
            for id in statement.query_map([timestamp(cutoff)], |row| row.get::<_, String>(0))? {
                ids.insert(id?);
            }
        }
        if let Some(limit) = limit {
            let mut statement = connection.prepare(
                "SELECT id FROM clips WHERE favorited_at IS NULL ORDER BY sort_at DESC, id DESC LIMIT -1 OFFSET ?1",
            )?;
            for id in statement.query_map([limit], |row| row.get::<_, String>(0))? {
                ids.insert(id?);
            }
        }
        Ok(ids.into_iter().collect())
    }

    pub fn clear_candidate_ids(&self) -> AppResult<Vec<String>> {
        let connection = self.connection()?;
        let mut statement =
            connection.prepare("SELECT id FROM clips WHERE favorited_at IS NULL")?;
        let ids = statement
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    pub fn delete_clip_ids(&self, ids: &[String]) -> AppResult<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let placeholders = std::iter::repeat_n("?", ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let candidate_blobs = if self.blobs.is_some() {
            let mut statement = transaction.prepare(&format!(
                "SELECT DISTINCT blob_path FROM clip_flavors WHERE blob_path IS NOT NULL AND clip_id IN ({placeholders})"
            ))?;
            let rows = statement
                .query_map(params_from_iter(ids), |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        } else {
            Vec::new()
        };
        transaction.execute(
            &format!("DELETE FROM clips_fts WHERE clip_id IN ({placeholders})"),
            params_from_iter(ids),
        )?;
        let changed = transaction.execute(
            &format!("DELETE FROM clips WHERE id IN ({placeholders})"),
            params_from_iter(ids),
        )?;
        transaction.commit()?;
        cleanup_unreferenced_blobs(&connection, self.blobs.as_ref(), candidate_blobs);
        Ok(changed as u64)
    }

    pub fn delete_clip(&self, id: &str) -> AppResult<()> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let candidate_blobs = if self.blobs.is_some() {
            let mut statement = transaction.prepare(
                "SELECT DISTINCT blob_path FROM clip_flavors WHERE blob_path IS NOT NULL AND clip_id = ?1",
            )?;
            let rows = statement
                .query_map([id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        } else {
            Vec::new()
        };
        let changed = transaction.execute("DELETE FROM clips WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(AppError::NotFound);
        }
        transaction.execute("DELETE FROM clips_fts WHERE clip_id = ?1", [id])?;
        transaction.commit()?;
        cleanup_unreferenced_blobs(&connection, self.blobs.as_ref(), candidate_blobs);
        Ok(())
    }

    pub fn clear(&self) -> AppResult<u64> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let candidate_blobs = if self.blobs.is_some() {
            let mut statement = transaction.prepare(
                "SELECT DISTINCT cf.blob_path FROM clip_flavors cf
                 JOIN clips c ON c.id = cf.clip_id
                 WHERE cf.blob_path IS NOT NULL AND c.favorited_at IS NULL",
            )?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        } else {
            Vec::new()
        };
        transaction.execute("DELETE FROM clips_fts WHERE clip_id IN (SELECT id FROM clips WHERE favorited_at IS NULL)", [])?;
        let changed = transaction.execute("DELETE FROM clips WHERE favorited_at IS NULL", [])?;
        transaction.commit()?;
        cleanup_unreferenced_blobs(&connection, self.blobs.as_ref(), candidate_blobs);
        Ok(changed as u64)
    }

    pub fn reclaim_memory(&self) -> AppResult<()> {
        let connection = self.connection()?;
        let _ = connection.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        connection.execute_batch("PRAGMA shrink_memory;")?;
        Ok(())
    }
}

fn configure_memory_bounds(connection: &Connection) -> AppResult<()> {
    connection.pragma_update(None, "cache_size", -2000)?;
    connection.pragma_update(None, "temp_store", "FILE")?;
    connection.pragma_update(None, "journal_size_limit", 8_388_608_i64)?;
    Ok(())
}

fn collect_all_blob_paths(connection: &Connection) -> AppResult<HashSet<String>> {
    let mut statement = connection
        .prepare("SELECT DISTINCT blob_path FROM clip_flavors WHERE blob_path IS NOT NULL")?;
    let paths = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(paths)
}

fn resolve_flavor_payload(
    blobs: Option<&BlobStore>,
    inline_data: Option<Vec<u8>>,
    blob_path: Option<String>,
) -> AppResult<Vec<u8>> {
    if let Some(payload) = inline_data {
        return Ok(payload);
    }
    let Some(key) = blob_path else {
        return Err(AppError::Storage("clip flavor has no payload".into()));
    };
    let blobs = blobs.ok_or_else(|| AppError::Storage("external blob store unavailable".into()))?;
    blobs.read(&key)
}

fn cleanup_unreferenced_blobs(
    connection: &Connection,
    blobs: Option<&BlobStore>,
    candidates: Vec<String>,
) {
    let Some(blobs) = blobs else {
        return;
    };
    for key in candidates {
        let referenced = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM clip_flavors WHERE blob_path = ?1)",
                [&key],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(true);
        if !referenced {
            blobs.remove(&key);
        }
    }
}

fn query_conditions(
    request: &HistoryQuery,
    include_content_type: bool,
    include_source: bool,
) -> (Vec<&'static str>, Vec<Value>) {
    let mut conditions = Vec::new();
    if request.favorites_only {
        conditions.push("c.favorited_at IS NOT NULL");
    }
    let mut values = Vec::new();
    for term in request.query.split_whitespace() {
        if term.chars().count() >= 3 {
            conditions.push("c.id IN (SELECT clip_id FROM clips_fts WHERE clips_fts MATCH ?)");
            values.push(Value::Text(format!("\"{}\"", term.replace('"', "\"\""))));
        } else {
            conditions.push("c.id IN (SELECT clip_id FROM clips_fts WHERE plain_text LIKE ? ESCAPE '\\' OR preview LIKE ? ESCAPE '\\' OR source_name LIKE ? ESCAPE '\\')");
            let pattern = format!("%{}%", like_pattern(term));
            values.extend([
                Value::Text(pattern.clone()),
                Value::Text(pattern.clone()),
                Value::Text(pattern),
            ]);
        }
    }
    if include_content_type {
        if let Some(content_type) = request.content_type {
            conditions.push("c.content_type = ?");
            values.push(Value::Text(content_type.to_string()));
        }
    }
    if include_source {
        if let Some(source_id) = request
            .source_id
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            conditions.push("c.source_id = ?");
            values.push(Value::Text(source_id.into()));
        }
    }
    if let Some(since) = request.since {
        conditions.push("c.last_used_at >= ?");
        values.push(Value::Text(timestamp(since)));
    }
    (conditions, values)
}

fn where_clause(conditions: &[&str]) -> String {
    if conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions.join(" AND "))
    }
}

fn like_pattern(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub(super) fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<ClipSummary> {
    let source_id: Option<String> = row.get(3)?;
    let source_name: Option<String> = row.get(4)?;
    let content_type_text: String = row.get(1)?;
    let created_at_text: String = row.get(5)?;
    let last_used_at_text: String = row.get(8)?;
    let metadata_text: String = row.get(7)?;
    Ok(ClipSummary {
        is_favorite: row.get(9)?,
        id: row.get(0)?,
        content_type: ContentType::from_str(&content_type_text).map_err(conversion_error)?,
        preview: row.get(2)?,
        source_app: source_id.zip(source_name).and_then(|(id, name)| {
            let source = SourceApp { id, name };
            source.is_meaningful().then_some(source)
        }),
        created_at: DateTime::parse_from_rfc3339(&created_at_text)
            .map_err(conversion_error)?
            .with_timezone(&Utc),
        last_used_at: DateTime::parse_from_rfc3339(&last_used_at_text)
            .map_err(conversion_error)?
            .with_timezone(&Utc),
        byte_size: row.get(6)?,
        metadata: serde_json::from_str(&metadata_text).map_err(conversion_error)?,
        thumbnail_url: None,
    })
}

fn conversion_error(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        history::{Flavor, SourceApp},
        settings::{LanguagePreference, Settings},
    };
    use chrono::Duration;

    fn sample(text: &str, created_at: DateTime<Utc>) -> NewClip {
        NewClip {
            content_type: ContentType::Text,
            plain_text: Some(text.into()),
            preview: text.into(),
            source_app: Some(SourceApp {
                id: "com.example.editor".into(),
                name: "Editor".into(),
            }),
            flavors: vec![Flavor {
                format: "text/plain".into(),
                payload: text.as_bytes().to_vec(),
            }],
            metadata: crate::history::ClipMetadata {
                char_count: Some(text.chars().count() as u64),
                ..Default::default()
            },
            content_hash: format!("hash-{text}"),
            created_at,
        }
    }

    #[test]
    fn favorites_survive_recapture_retention_and_clear() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("favorites.db");
        let database = Database::open(&path).unwrap();
        let old = sample("favorite text", Utc::now() - Duration::days(40));
        let id = database.capture_clip(&old).unwrap();
        let other = database
            .capture_clip(&sample("recent text", Utc::now()))
            .unwrap();
        database.set_favorite(&id, true).unwrap();
        assert_eq!(database.capture_clip(&old).unwrap(), id);
        assert!(database.get_clip(&id).unwrap().summary.is_favorite);
        assert_eq!(
            database
                .query_history(&HistoryQuery::default())
                .unwrap()
                .items[0]
                .id,
            other
        );
        let request = HistoryQuery {
            favorites_only: true,
            query: "text".into(),
            ..Default::default()
        };
        assert_eq!(database.query_history(&request).unwrap().items[0].id, id);
        assert_eq!(database.history_facets(&request, "").unwrap().type_total, 1);
        assert_eq!(
            database
                .cleanup_candidate_ids(Some(Utc::now()), Some(0))
                .unwrap(),
            vec![other]
        );
        assert_eq!(database.clear().unwrap(), 1);
        drop(database);
        let database = Database::open(&path).unwrap();
        assert!(database.get_clip(&id).unwrap().summary.is_favorite);
        database.set_favorite(&id, false).unwrap();
        assert_eq!(database.query_history(&request).unwrap().total, 0);
        assert_eq!(
            database.cleanup_candidate_ids(None, Some(0)).unwrap(),
            vec![id]
        );
        assert!(matches!(
            database.set_favorite("missing", true),
            Err(AppError::NotFound)
        ));
    }

    #[test]
    fn creates_inserts_searches_and_reads_details() {
        let database = Database::in_memory().unwrap();
        let now = Utc::now();
        let first_id = database
            .capture_clip(&sample("alpha command", now))
            .unwrap();
        database
            .capture_clip(&sample("beta paragraph", now - Duration::seconds(1)))
            .unwrap();

        let page = database
            .query_history(&HistoryQuery {
                query: "alpha".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, first_id);

        let detail = database.get_clip(&first_id).unwrap();
        assert_eq!(detail.plain_text.as_deref(), Some("alpha command"));
        assert_eq!(detail.flavors[0].format, "text/plain");
    }

    #[test]
    fn searches_substrings_and_combines_structured_filters() {
        let database = Database::in_memory().unwrap();
        let now = Utc::now();
        let mut wanted = sample("这是一个搜索功能测试", now);
        wanted.content_type = ContentType::Image;
        wanted.source_app = Some(SourceApp {
            id: "editor".into(),
            name: "Editor".into(),
        });
        database.capture_clip(&wanted).unwrap();
        let mut other = sample("搜索功能", now - Duration::days(10));
        other.source_app = Some(SourceApp {
            id: "browser".into(),
            name: "Browser".into(),
        });
        database.capture_clip(&other).unwrap();

        for query in ["搜索", "索功能"] {
            let page = database
                .query_history(&HistoryQuery {
                    query: query.into(),
                    ..Default::default()
                })
                .unwrap();
            assert!(!page.items.is_empty());
        }
        let page = database
            .query_history(&HistoryQuery {
                content_type: Some(ContentType::Image),
                source_id: Some("editor".into()),
                since: Some(now - Duration::days(1)),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.total, 1);
        let facets = database
            .history_facets(
                &HistoryQuery {
                    content_type: Some(ContentType::Image),
                    source_id: Some("editor".into()),
                    ..Default::default()
                },
                "",
            )
            .unwrap();
        assert_eq!(facets.type_total, 1);
        assert_eq!(facets.type_counts["image"], 1);
        assert!(facets
            .sources
            .iter()
            .find(|source| source.source.id == "browser")
            .is_some_and(|source| !source.available));
        assert_eq!(
            database
                .history_facets(&HistoryQuery::default(), "Brows")
                .unwrap()
                .sources[0]
                .source
                .id,
            "browser"
        );
    }

    #[test]
    fn orders_newest_first_and_clears_history() {
        let database = Database::in_memory().unwrap();
        let now = Utc::now();
        database
            .capture_clip(&sample("older", now - Duration::minutes(1)))
            .unwrap();
        let newer = database.capture_clip(&sample("newer", now)).unwrap();

        let page = database.query_history(&HistoryQuery::default()).unwrap();
        assert_eq!(page.items[0].id, newer);
        assert_eq!(database.clear().unwrap(), 2);
        assert_eq!(
            database
                .query_history(&HistoryQuery::default())
                .unwrap()
                .total,
            0
        );
    }

    #[test]
    fn touching_an_old_text_moves_it_to_the_front() {
        let database = Database::in_memory().unwrap();
        let now = Utc::now();
        let older = database
            .capture_clip(&sample("older", now - Duration::minutes(1)))
            .unwrap();
        database.capture_clip(&sample("newer", now)).unwrap();

        assert!(database.touch_clip(&older, true).unwrap());
        assert_eq!(
            database
                .query_history(&HistoryQuery::default())
                .unwrap()
                .items[0]
                .id,
            older
        );
        assert_eq!(
            timestamp(database.get_clip(&older).unwrap().summary.created_at),
            timestamp(now - Duration::minutes(1))
        );
        assert!(database.get_clip(&older).unwrap().summary.last_used_at > now);
    }

    #[test]
    fn touching_without_promotion_updates_use_time_but_preserves_order() {
        let database = Database::in_memory().unwrap();
        let now = Utc::now();
        let older = database
            .capture_clip(&sample("older", now - Duration::minutes(1)))
            .unwrap();
        let newer = database.capture_clip(&sample("newer", now)).unwrap();

        assert!(database.touch_clip(&older, false).unwrap());
        let page = database.query_history(&HistoryQuery::default()).unwrap();
        assert_eq!(page.items[0].id, newer);
        assert!(database.get_clip(&older).unwrap().summary.last_used_at > now);
    }

    #[test]
    fn clip_page_follows_current_history_order() {
        let database = Database::in_memory().unwrap();
        let now = Utc::now();
        let mut ids = Vec::new();
        for index in 0..12 {
            ids.push(
                database
                    .capture_clip(&sample(
                        &format!("clip {index}"),
                        now - Duration::seconds(index),
                    ))
                    .unwrap(),
            );
        }
        assert_eq!(database.clip_page(&ids[10], 10).unwrap(), 2);
        assert!(database.touch_clip(&ids[10], true).unwrap());
        assert_eq!(database.clip_page(&ids[10], 10).unwrap(), 1);
        assert!(matches!(
            database.clip_page("missing", 10),
            Err(AppError::NotFound)
        ));
    }

    #[test]
    fn cleanup_candidates_combine_time_and_count_without_duplicates() {
        let database = Database::in_memory().unwrap();
        let now = Utc::now();
        let oldest = database
            .capture_clip(&sample("oldest", now - Duration::days(10)))
            .unwrap();
        let middle = database
            .capture_clip(&sample("middle", now - Duration::days(2)))
            .unwrap();
        database.capture_clip(&sample("newest", now)).unwrap();

        let ids = database
            .cleanup_candidate_ids(Some(now - Duration::days(7)), Some(1))
            .unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&oldest));
        assert!(ids.contains(&middle));
        assert_eq!(database.delete_clip_ids(&ids).unwrap(), 2);
        assert_eq!(
            database
                .query_history(&HistoryQuery::default())
                .unwrap()
                .total,
            1
        );
        assert!(database
            .cleanup_candidate_ids(None, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn exact_capture_promotes_the_canonical_row_and_persists_settings() {
        let database = Database::in_memory().unwrap();
        let now = Utc::now();
        let original = database.capture_clip(&sample("same", now)).unwrap();
        let mut repeated = sample("same", now + Duration::minutes(5));
        repeated.source_app = Some(SourceApp {
            id: "com.example.new".into(),
            name: "New Source".into(),
        });
        assert_eq!(database.capture_clip(&repeated).unwrap(), original);
        let page = database.query_history(&HistoryQuery::default()).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(timestamp(page.items[0].created_at), timestamp(now));
        assert_eq!(
            timestamp(page.items[0].last_used_at),
            timestamp(repeated.created_at)
        );
        assert_eq!(
            page.items[0].source_app.as_ref().unwrap().name,
            "New Source"
        );
        let distinct = database
            .capture_clip(&sample("same ", repeated.created_at + Duration::seconds(1)))
            .unwrap();
        assert_ne!(distinct, original);
        assert_eq!(
            database
                .query_history(&HistoryQuery::default())
                .unwrap()
                .total,
            2
        );

        database.set_setting("retention_days", &30_u32).unwrap();
        assert_eq!(
            database.get_setting::<u32>("retention_days").unwrap(),
            Some(30)
        );

        let settings = Settings {
            language: LanguagePreference::ChineseSimplified,
            ..Settings::default()
        };
        database.set_setting("app", &settings).unwrap();
        assert_eq!(
            database.get_setting::<Settings>("app").unwrap(),
            Some(settings)
        );
    }

    #[test]
    fn schema_is_versioned_and_setting_updates_are_atomic() {
        let database = Database::in_memory().unwrap();
        let version: u32 = database
            .connection()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        database.set_setting("counter", &1_u32).unwrap();
        assert_eq!(
            database
                .update_setting("counter", |value: &mut u32| *value += 1)
                .unwrap(),
            2
        );
    }

    #[test]
    fn migrates_v4_last_used_time_without_changing_capture_time() {
        let connection = Connection::open_in_memory().unwrap();
        let old_schema = SCHEMA
            .lines()
            .filter(|line| {
                !matches!(
                    line.trim(),
                    "last_used_at TEXT NOT NULL," | "sort_at TEXT NOT NULL," | "favorited_at TEXT,"
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
            .replace(
                "ON clips(sort_at DESC, id DESC)",
                "ON clips(created_at DESC, id DESC)",
            );
        connection.execute_batch(&old_schema).unwrap();
        connection.pragma_update(None, "user_version", 4).unwrap();
        connection.execute(
            "INSERT INTO clips (id, content_type, preview, created_at, content_hash, byte_size, metadata_json)
             VALUES ('old', 'text', 'old', '2026-01-01T00:00:00Z', 'hash', 0, '{}')",
            [],
        ).unwrap();

        let database = Database::from_connection(connection).unwrap();
        let stored: (String, String, String) = database
            .connection()
            .unwrap()
            .query_row(
                "SELECT created_at, last_used_at, sort_at FROM clips WHERE id = 'old'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(stored.0, stored.1);
        assert_eq!(stored.1, stored.2);
    }

    #[test]
    fn migrates_v5_order_time_to_v6_sort_time() {
        let connection = Connection::open_in_memory().unwrap();
        let old_schema = SCHEMA
            .lines()
            .filter(|line| !matches!(line.trim(), "sort_at TEXT NOT NULL," | "favorited_at TEXT,"))
            .collect::<Vec<_>>()
            .join("\n")
            .replace(
                "ON clips(sort_at DESC, id DESC)",
                "ON clips(last_used_at DESC, id DESC)",
            );
        connection.execute_batch(&old_schema).unwrap();
        connection.pragma_update(None, "user_version", 5).unwrap();
        connection.execute(
            "INSERT INTO clips (id, content_type, preview, created_at, last_used_at, content_hash, byte_size, metadata_json)
             VALUES ('old', 'text', 'old', '2026-01-01T00:00:00Z', '2026-02-01T00:00:00Z', 'hash', 0, '{}')",
            [],
        ).unwrap();

        let database = Database::from_connection(connection).unwrap();
        let stored: (String, String) = database
            .connection()
            .unwrap()
            .query_row(
                "SELECT last_used_at, sort_at FROM clips WHERE id = 'old'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored.0, stored.1);
    }

    #[test]
    fn rejects_unsupported_legacy_schema_without_suggesting_data_loss() {
        let connection = Connection::open_in_memory().unwrap();
        connection.pragma_update(None, "user_version", 2).unwrap();
        let error = Database::from_connection(connection).err().unwrap();
        assert!(matches!(error, AppError::DatabaseInvalid(_)));
        assert!(!error.to_string().contains("delete the database"));
    }

    #[test]
    fn compatible_future_database_preserves_unknown_data_and_favorites() {
        let mut connection = Connection::open_in_memory().unwrap();
        super::super::migrations::initialize(&mut connection, None).unwrap();
        connection.execute_batch("ALTER TABLE clips ADD COLUMN future_note TEXT DEFAULT 'keep me'; PRAGMA user_version=11;").unwrap();
        let database = Database::from_connection(connection).unwrap();
        let old = sample("favorite", Utc::now() - Duration::days(60));
        let id = database.capture_clip(&old).unwrap();
        database.set_favorite(&id, true).unwrap();
        database.capture_clip(&old).unwrap();
        database.touch_clip(&id, false).unwrap();
        assert!(database
            .cleanup_candidate_ids(Some(Utc::now()), Some(0))
            .unwrap()
            .is_empty());
        assert_eq!(database.clear().unwrap(), 0);
        assert_eq!(database.get_clip(&id).unwrap().summary.id, id);
        let connection = database.connection().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT future_note FROM clips", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            "keep me"
        );
        assert_eq!(
            connection
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            11
        );
    }

    #[test]
    fn upgrade_backup_includes_wal_and_reopen_does_not_backup_again() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clips.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(include_str!("fixtures/v9.sql"))
            .unwrap();
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; INSERT INTO settings VALUES('sentinel','123');").unwrap();
        assert!(path.with_extension("db-wal").exists());
        let database = Database::open(&path).unwrap();
        assert_eq!(database.get_setting::<u32>("sentinel").unwrap(), Some(123));
        let backups: Vec<_> = std::fs::read_dir(path.with_extension("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1);
        let snapshot = Connection::open(&backups[0]).unwrap();
        assert_eq!(
            snapshot
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            9
        );
        assert_eq!(
            snapshot
                .query_row(
                    "SELECT value_json FROM settings WHERE key='sentinel'",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            "123"
        );
        drop(snapshot);
        drop(database);
        drop(connection);
        let _database = Database::open(&path).unwrap();
        assert_eq!(
            std::fs::read_dir(path.with_extension("backups"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn backup_failure_leaves_schema_untouched_and_lock_is_released() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clips.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(include_str!("fixtures/v9.sql"))
            .unwrap();
        std::fs::write(path.with_extension("backups"), "not a directory").unwrap();
        assert!(Database::open(&path).is_err());
        assert_eq!(
            connection
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            9
        );
        std::fs::remove_file(path.with_extension("backups")).unwrap();
        let first = Database::open(&path).unwrap();
        assert!(matches!(
            Database::open(&path),
            Err(AppError::DatabaseInUse)
        ));
        drop(first);
        assert!(Database::open(&path).is_ok());
    }

    #[test]
    fn large_flavors_spill_to_external_blobs_with_refcounted_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clips.db");
        let database = Database::open(&path).unwrap();
        let large_payload = vec![0xAB; INLINE_BLOB_THRESHOLD + 4096];

        let mut first = sample("large-1", Utc::now());
        first.content_type = ContentType::Image;
        first.plain_text = None;
        first.flavors = vec![Flavor {
            format: "image/png".into(),
            payload: large_payload.clone(),
        }];
        let first_id = database.capture_clip(&first).unwrap();

        let mut second = first.clone();
        second.content_hash = "hash-large-2".into();
        let second_id = database.capture_clip(&second).unwrap();

        let (inline_is_null, blob_path): (bool, Option<String>) = database
            .connection()
            .unwrap()
            .query_row(
                "SELECT inline_data IS NULL, blob_path FROM clip_flavors WHERE clip_id = ?1",
                [&first_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(inline_is_null);
        let blob_path = blob_path.unwrap();
        let blob_file = path.with_extension("blobs").join(&blob_path);
        assert!(blob_file.is_file());
        assert_eq!(
            database
                .get_flavor(&first_id, "image/png")
                .unwrap()
                .unwrap()
                .payload,
            large_payload
        );
        assert_eq!(
            database
                .get_flavor_location(&first_id, "image/png")
                .unwrap(),
            Some(FlavorData::File(blob_file.clone()))
        );

        // Deleting one clip preserves the shared deduplicated blob file.
        database.delete_clip(&first_id).unwrap();
        assert!(blob_file.is_file());
        assert_eq!(
            database.get_flavors(&second_id).unwrap()[0].payload,
            large_payload
        );

        // Deleting the last clip removes the blob file.
        database.delete_clip(&second_id).unwrap();
        assert!(!blob_file.exists());
    }

    #[test]
    fn legacy_inline_large_blobs_remain_readable_and_clear_prunes_unfavorited_blobs() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clips.db");
        let database = Database::open(&path).unwrap();
        let large_payload = vec![0xCD; INLINE_BLOB_THRESHOLD + 2048];
        let mut fav = sample("fav-large", Utc::now());
        fav.flavors = vec![Flavor {
            format: "image/png".into(),
            payload: large_payload.clone(),
        }];
        let fav_id = database.capture_clip(&fav).unwrap();
        database.set_favorite(&fav_id, true).unwrap();

        let mut non_fav = sample("drop-large", Utc::now());
        non_fav.flavors = vec![Flavor {
            format: "image/png".into(),
            payload: vec![0xEF; INLINE_BLOB_THRESHOLD + 2048],
        }];
        let non_fav_id = database.capture_clip(&non_fav).unwrap();

        // Simulate a legacy row stored inline despite exceeding INLINE_BLOB_THRESHOLD.
        let mut legacy = sample("legacy-inline", Utc::now());
        legacy.flavors = Vec::new();
        let legacy_id = database.capture_clip(&legacy).unwrap();
        database
            .connection()
            .unwrap()
            .execute(
                "INSERT INTO clip_flavors(clip_id, format, inline_data, blob_path, byte_size) VALUES (?1, 'image/png', ?2, NULL, ?3)",
                params![legacy_id, large_payload, large_payload.len() as i64],
            )
            .unwrap();
        assert_eq!(
            database
                .get_flavor_location(&legacy_id, "image/png")
                .unwrap(),
            Some(FlavorData::Inline(large_payload.clone()))
        );

        let fav_blob: String = database
            .connection()
            .unwrap()
            .query_row(
                "SELECT blob_path FROM clip_flavors WHERE clip_id = ?1",
                [&fav_id],
                |row| row.get(0),
            )
            .unwrap();
        let drop_blob: String = database
            .connection()
            .unwrap()
            .query_row(
                "SELECT blob_path FROM clip_flavors WHERE clip_id = ?1",
                [&non_fav_id],
                |row| row.get(0),
            )
            .unwrap();

        assert_eq!(database.clear().unwrap(), 2);
        assert!(path.with_extension("blobs").join(&fav_blob).is_file());
        assert!(!path.with_extension("blobs").join(&drop_blob).exists());
        database.reclaim_memory().unwrap();
    }
}
