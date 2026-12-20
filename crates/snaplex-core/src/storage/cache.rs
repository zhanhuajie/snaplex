//! SQLite cache for intensive English study cards (0-token instant reopen).
//! Schema locked in `docs/ARCHITECTURE.md §3.4`.

use crate::models::{Result, SnaplexError};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default maximum number of cached intensive study cards kept on disk (LRU evicted).
pub const DEFAULT_MAX_CACHE_ENTRIES: usize = 2_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CachedIntensiveEntry {
    pub cache_key: String,
    pub normalized_text: String,
    pub mode: String,
    pub context_sentence: Option<String>,
    pub model_id: String,
    pub content_md: String,
    pub created_at: i64,
    pub last_hit_at: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    pub entry_count: u64,
    pub db_size_bytes: u64,
}

fn unix_now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Normalize text for stable SQLite cache keys.
/// Word and phrase modes normalize ASCII casing to increase cache hits; sentences preserve casing.
pub fn normalize_cache_text(text: &str, mode: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if mode == "word" || mode == "phrase" {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// Compute `sha256(normalized_text + "|" + mode + "|" + context_hash)` per `docs/ARCHITECTURE.md §3.4`.
pub fn compute_cache_key(
    normalized_text: &str,
    mode: &str,
    context_sentence: Option<&str>,
) -> String {
    let context_hash = match context_sentence
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
    {
        Some(ctx) => {
            let mut h = Sha256::new();
            h.update(ctx.as_bytes());
            hex_lower(&h.finalize())
        }
        None => "none".to_string(),
    };

    let mut hasher = Sha256::new();
    hasher.update(normalized_text.as_bytes());
    hasher.update(b"|");
    hasher.update(mode.as_bytes());
    hasher.update(b"|");
    hasher.update(context_hash.as_bytes());
    hex_lower(&hasher.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub struct IntensiveCache {
    path: PathBuf,
    conn: Connection,
    max_entries: usize,
    last_ts: AtomicI64,
}

impl IntensiveCache {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        Self::open_with_max_entries(path, DEFAULT_MAX_CACHE_ENTRIES)
    }

    pub fn open_with_max_entries(path: impl Into<PathBuf>, max_entries: usize) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)
            .map_err(|e| SnaplexError::Storage(format!("open sqlite {}: {e}", path.display())))?;
        conn.execute_batch(
            r#"
            PRAGMA busy_timeout = 5000;
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS intensive_cache (
                cache_key TEXT PRIMARY KEY,
                normalized_text TEXT NOT NULL,
                mode TEXT NOT NULL,
                context_sentence TEXT,
                model_id TEXT NOT NULL,
                content_md TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                last_hit_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_intensive_cache_hit ON intensive_cache(last_hit_at DESC);
            "#,
        )
        .map_err(|e| SnaplexError::Storage(format!("init sqlite schema: {e}")))?;

        let max_existing_ts: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(last_hit_at), 0) FROM intensive_cache",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        Ok(Self {
            path,
            conn,
            max_entries: max_entries.max(1),
            last_ts: AtomicI64::new(max_existing_ts),
        })
    }

    fn next_hit_ts(&self) -> i64 {
        let now = unix_now_millis();
        let mut prev = self.last_ts.load(Ordering::Relaxed);
        loop {
            let next = now.max(prev.saturating_add(1));
            match self.last_ts.compare_exchange_weak(
                prev,
                next,
                Ordering::SeqCst,
                Ordering::Relaxed,
            ) {
                Ok(_) => return next,
                Err(actual) => prev = actual,
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, cache_key: &str) -> Result<Option<CachedIntensiveEntry>> {
        let entry: Option<CachedIntensiveEntry> = self
            .conn
            .query_row(
                r#"
                SELECT cache_key, normalized_text, mode, context_sentence, model_id, content_md, created_at, last_hit_at
                FROM intensive_cache
                WHERE cache_key = ?1
                "#,
                params![cache_key],
                |row| {
                    Ok(CachedIntensiveEntry {
                        cache_key: row.get(0)?,
                        normalized_text: row.get(1)?,
                        mode: row.get(2)?,
                        context_sentence: row.get(3)?,
                        model_id: row.get(4)?,
                        content_md: row.get(5)?,
                        created_at: row.get(6)?,
                        last_hit_at: row.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(|e| SnaplexError::Storage(format!("sqlite get: {e}")))?;

        if let Some(mut item) = entry {
            let now = self.next_hit_ts();
            let _ = self.conn.execute(
                "UPDATE intensive_cache SET last_hit_at = ?1 WHERE cache_key = ?2",
                params![now, cache_key],
            );
            item.last_hit_at = now;
            return Ok(Some(item));
        }
        Ok(None)
    }

    pub fn put(
        &self,
        cache_key: &str,
        normalized_text: &str,
        mode: &str,
        context_sentence: Option<&str>,
        model_id: &str,
        content_md: &str,
    ) -> Result<()> {
        let now = self.next_hit_ts();
        self.conn
            .execute(
                r#"
                INSERT INTO intensive_cache (
                    cache_key, normalized_text, mode, context_sentence, model_id, content_md, created_at, last_hit_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
                ON CONFLICT(cache_key) DO UPDATE SET
                    model_id = excluded.model_id,
                    content_md = excluded.content_md,
                    last_hit_at = excluded.last_hit_at
                "#,
                params![
                    cache_key,
                    normalized_text,
                    mode,
                    context_sentence,
                    model_id,
                    content_md,
                    now
                ],
            )
            .map_err(|e| SnaplexError::Storage(format!("sqlite put: {e}")))?;

        // Enforce bounded LRU entry cap using `idx_intensive_cache_hit(last_hit_at DESC)`
        // as a covering index via `rowid` (avoids main-table B-tree lookups for kept entries).
        let cap = self.max_entries.min(i64::MAX as usize) as i64;
        self.conn
            .execute(
                r#"
                DELETE FROM intensive_cache
                WHERE rowid IN (
                    SELECT rowid
                    FROM intensive_cache
                    ORDER BY last_hit_at DESC
                    LIMIT -1 OFFSET ?1
                )
                "#,
                params![cap],
            )
            .map_err(|e| SnaplexError::Storage(format!("sqlite lru evict: {e}")))?;

        Ok(())
    }

    pub fn clear(&self) -> Result<usize> {
        let deleted = self
            .conn
            .execute("DELETE FROM intensive_cache", [])
            .map_err(|e| SnaplexError::Storage(format!("sqlite clear: {e}")))?;
        self.conn
            .execute_batch(
                "PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .map_err(|e| SnaplexError::Storage(format!("sqlite vacuum: {e}")))?;
        Ok(deleted)
    }

    pub fn stats(&self) -> Result<CacheStats> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM intensive_cache", [], |row| row.get(0))
            .map_err(|e| SnaplexError::Storage(format!("sqlite stats: {e}")))?;
        let main_bytes = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        let mut wal_os = self.path.as_os_str().to_os_string();
        wal_os.push("-wal");
        let wal_bytes = std::fs::metadata(PathBuf::from(wal_os))
            .map(|m| m.len())
            .unwrap_or(0);
        Ok(CacheStats {
            entry_count: count.max(0) as u64,
            db_size_bytes: main_bytes.saturating_add(wal_bytes),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_cache_keying_put_get_stats_and_clear() {
        let dir = std::env::temp_dir().join(format!("snaplex_cache_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("snaplex.db");

        let cache = IntensiveCache::open(&db_path).expect("open sqlite cache");
        assert_eq!(cache.stats().unwrap().entry_count, 0);

        let busy_timeout: i64 = cache
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        assert_eq!(busy_timeout, 5000);

        let norm = normalize_cache_text("  Granted  ", "word");
        assert_eq!(norm, "granted");
        let k1 = compute_cache_key(&norm, "word", Some("Take it for granted."));
        let k2 = compute_cache_key(&norm, "word", Some("Take it for granted."));
        let k3 = compute_cache_key(&norm, "word", Some("A different sentence."));
        assert_eq!(k1, k2);
        assert_ne!(k1, k3);

        cache
            .put(
                &k1,
                &norm,
                "word",
                Some("Take it for granted."),
                "deepseek-chat",
                "## granted\n...",
            )
            .expect("put entry");

        let hit = cache.get(&k1).expect("get entry").expect("cache hit");
        assert_eq!(hit.content_md, "## granted\n...");
        assert_eq!(hit.mode, "word");
        assert_eq!(cache.stats().unwrap().entry_count, 1);

        let deleted = cache.clear().expect("clear cache");
        assert_eq!(deleted, 1);
        assert_eq!(cache.stats().unwrap().entry_count, 0);
        assert!(cache.get(&k1).unwrap().is_none());

        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_cache_enforces_lru_cap_and_reclaims_space_on_clear() {
        let dir = std::env::temp_dir().join(format!("snaplex_cache_lru_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("snaplex.db");

        // 1. Bounded LRU eviction: cap = 3 (verify covering index plan on idx_intensive_cache_hit)
        let cache = IntensiveCache::open_with_max_entries(&db_path, 3).expect("open bounded cache");
        let plan_rows: Vec<String> = {
            let mut stmt = cache
                .conn
                .prepare(
                    "EXPLAIN QUERY PLAN DELETE FROM intensive_cache WHERE rowid IN (SELECT rowid FROM intensive_cache ORDER BY last_hit_at DESC LIMIT -1 OFFSET ?1)",
                )
                .unwrap();
            stmt.query_map(params![3i64], |row| row.get::<_, String>(3))
                .unwrap()
                .filter_map(|r| r.ok())
                .collect()
        };
        assert!(
            plan_rows
                .iter()
                .any(|p| p.contains("COVERING INDEX idx_intensive_cache_hit")),
            "LRU eviction subquery should use COVERING INDEX idx_intensive_cache_hit, got: {plan_rows:?}"
        );
        let k1 = compute_cache_key("one", "word", None);
        let k2 = compute_cache_key("two", "word", None);
        let k3 = compute_cache_key("three", "word", None);
        let k4 = compute_cache_key("four", "word", None);

        let big_payload = "x".repeat(16 * 1024);
        cache.put(&k1, "one", "word", None, "m", &big_payload).unwrap();
        cache.put(&k2, "two", "word", None, "m", &big_payload).unwrap();
        cache.put(&k3, "three", "word", None, "m", &big_payload).unwrap();
        assert_eq!(cache.stats().unwrap().entry_count, 3);

        // Touch k1 so k2 becomes the least-recently-used entry
        assert!(cache.get(&k1).unwrap().is_some());

        // Inserting k4 must evict k2 while preserving k1, k3, k4
        cache.put(&k4, "four", "word", None, "m", &big_payload).unwrap();
        assert_eq!(cache.stats().unwrap().entry_count, 3);
        assert!(cache.get(&k2).unwrap().is_none(), "LRU entry k2 should be evicted");
        assert!(cache.get(&k1).unwrap().is_some(), "recently hit k1 must survive");
        assert!(cache.get(&k3).unwrap().is_some(), "k3 must survive");
        assert!(cache.get(&k4).unwrap().is_some(), "newly inserted k4 must survive");

        drop(cache);

        // 2. Space reclamation on clear(): insert larger payloads, checkpoint, then clear()
        let big_cache = IntensiveCache::open_with_max_entries(&db_path, 64).expect("reopen cache");
        let large_md = "Markdown analysis body ".repeat(2048); // ~46 KiB per entry
        for i in 0..20 {
            let word = format!("entry-{i}");
            let key = compute_cache_key(&word, "sentence", None);
            big_cache
                .put(&key, &word, "sentence", None, "deepseek-chat", &large_md)
                .unwrap();
        }
        // Checkpoint WAL into main DB file so the DB file itself grows noticeably
        big_cache
            .conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        let before = big_cache.stats().unwrap();
        assert_eq!(before.entry_count, 23);
        assert!(
            before.db_size_bytes > 500_000,
            "expected >500 KB before clear, got {}",
            before.db_size_bytes
        );

        let cleared = big_cache.clear().unwrap();
        assert_eq!(cleared, 23);
        let after = big_cache.stats().unwrap();
        assert_eq!(after.entry_count, 0);
        assert!(
            after.db_size_bytes < 64 * 1024,
            "VACUUM + wal_checkpoint(TRUNCATE) should reclaim space; before={}, after={}",
            before.db_size_bytes,
            after.db_size_bytes
        );

        drop(big_cache);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
