use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmEntry {
    pub ns: String,
    pub k: String,
    pub src: String,
    pub dst: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmNamespaceStat {
    pub ns: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmStats {
    pub ok: bool,
    pub total: i64,
    pub db_bytes: u64,
    pub size_mb: f64,
    pub namespaces: Vec<TmNamespaceStat>,
}

pub struct TranslationMemory {
    db_path: PathBuf,
    conn: Connection,
    ts_col: Option<String>,
}

impl TranslationMemory {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS tm (
                ns TEXT NOT NULL DEFAULT 'default',
                k TEXT NOT NULL,
                src TEXT NOT NULL DEFAULT '',
                dst TEXT NOT NULL,
                ts REAL DEFAULT (strftime('%s','now')),
                PRIMARY KEY (ns, k)
            );
            CREATE INDEX IF NOT EXISTS idx_tm_ns ON tm(ns);
            ",
        )?;

        let mut ts_col = None;
        if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(tm)") {
            let cols: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            if cols.iter().any(|c| c == "ts") {
                ts_col = Some("ts".to_string());
            } else if cols.iter().any(|c| c == "updated_at") {
                ts_col = Some("updated_at".to_string());
            }
        }

        Ok(Self {
            db_path: db_path.to_path_buf(),
            conn,
            ts_col,
        })
    }

    pub fn get_many(&self, ns: &str, keys: &[String], bypass_read: bool) -> Result<Vec<(String, String)>> {
        if bypass_read || keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut hits = Vec::new();
        // SQLite has a finite number of bound parameters. Query in chunks so a
        // 10 000-line project is a handful of set lookups instead of 10 000
        // individual SELECTs, without ever exceeding SQLite's variable limit.
        const CHUNK: usize = 500;
        for chunk in keys.chunks(CHUNK) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT k, dst FROM tm WHERE ns = ?1 AND k IN ({placeholders})"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            params.push(&ns);
            for key in chunk {
                params.push(key);
            }
            let rows = stmt.query_map(params.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                hits.push(row?);
            }
        }
        Ok(hits)
    }

    pub fn put_many(&mut self, ns: &str, entries: &[(String, String, String)]) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let sql = match self.ts_col.as_deref() {
            Some(col) => format!(
                "INSERT INTO tm (ns, k, src, dst, {col})
                 VALUES (?1, ?2, ?3, ?4, strftime('%s','now'))
                 ON CONFLICT(ns, k) DO UPDATE SET
                   src = excluded.src,
                   dst = excluded.dst,
                   {col} = strftime('%s','now')"
            ),
            None => "INSERT INTO tm (ns, k, src, dst)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(ns, k) DO UPDATE SET
                   src = excluded.src,
                   dst = excluded.dst"
                .to_string(),
        };
        let mut count = 0usize;
        {
            let mut stmt = tx.prepare(&sql)?;
            for (k, src, dst) in entries {
                stmt.execute(params![ns, k, src, dst])?;
                count += 1;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn stats(&self) -> Result<TmStats> {
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM tm", [], |row| row.get(0))
            .unwrap_or(0);
        let mut stmt = self
            .conn
            .prepare("SELECT ns, COUNT(*) FROM tm GROUP BY ns ORDER BY COUNT(*) DESC")?;
        let rows = stmt
            .query_map([], |row| {
                Ok(TmNamespaceStat {
                    ns: row.get::<_, String>(0)?,
                    count: row.get::<_, i64>(1)?,
                })
            })?
            .filter_map(Result::ok)
            .collect();
        let db_bytes = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        let size_mb = ((db_bytes as f64 / 1_048_576.0) * 100.0).round() / 100.0;
        Ok(TmStats {
            ok: true,
            total,
            db_bytes,
            size_mb,
            namespaces: rows,
        })
    }

    fn escape_like(raw: &str) -> String {
        let mut esc = String::with_capacity(raw.len());
        for ch in raw.trim().chars() {
            match ch {
                '\\' | '%' | '_' => {
                    esc.push('\\');
                    esc.push(ch);
                }
                _ => esc.push(ch),
            }
        }
        format!("%{esc}%")
    }

    pub fn search(&self, query: &str, ns: &str, limit: i64, offset: i64) -> Result<Vec<TmEntry>> {
        let q = Self::escape_like(query);
        let order_col = self.ts_col.as_deref().unwrap_or("rowid");
        let mut out = Vec::new();
        if ns.is_empty() || ns == "all" {
            let sql = format!(
                "SELECT ns, k, COALESCE(src, k), dst FROM tm
                 WHERE (?1 = '%%' OR COALESCE(src, '') LIKE ?1 ESCAPE '\\' OR dst LIKE ?1 ESCAPE '\\' OR k LIKE ?1 ESCAPE '\\')
                 ORDER BY {order_col} DESC LIMIT ?2 OFFSET ?3"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let iter = stmt.query_map(params![q, limit, offset], |row| {
                Ok(TmEntry {
                    ns: row.get(0)?,
                    k: row.get(1)?,
                    src: row.get(2)?,
                    dst: row.get(3)?,
                })
            })?;
            for item in iter {
                out.push(item?);
            }
        } else {
            let sql = format!(
                "SELECT ns, k, COALESCE(src, k), dst FROM tm
                 WHERE ns = ?1 AND (?2 = '%%' OR COALESCE(src, '') LIKE ?2 ESCAPE '\\' OR dst LIKE ?2 ESCAPE '\\' OR k LIKE ?2 ESCAPE '\\')
                 ORDER BY {order_col} DESC LIMIT ?3 OFFSET ?4"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let iter = stmt.query_map(params![ns, q, limit, offset], |row| {
                Ok(TmEntry {
                    ns: row.get(0)?,
                    k: row.get(1)?,
                    src: row.get(2)?,
                    dst: row.get(3)?,
                })
            })?;
            for item in iter {
                out.push(item?);
            }
        }
        Ok(out)
    }

    /// Count total Translation Memory entries matching the given search query and namespace.
    pub fn search_count(&self, query: &str, ns: &str) -> Result<i64> {
        let q = Self::escape_like(query);
        let count: i64 = if ns.is_empty() || ns == "all" {
            self.conn.query_row(
                "SELECT COUNT(*) FROM tm
                 WHERE (?1 = '%%' OR COALESCE(src, '') LIKE ?1 ESCAPE '\\' OR dst LIKE ?1 ESCAPE '\\' OR k LIKE ?1 ESCAPE '\\')",
                params![q],
                |row| row.get(0),
            )?
        } else {
            self.conn.query_row(
                "SELECT COUNT(*) FROM tm
                 WHERE ns = ?1 AND (?2 = '%%' OR COALESCE(src, '') LIKE ?2 ESCAPE '\\' OR dst LIKE ?2 ESCAPE '\\' OR k LIKE ?2 ESCAPE '\\')",
                params![ns, q],
                |row| row.get(0),
            )?
        };
        Ok(count)
    }

    pub fn update_entry(&self, ns: &str, k: &str, dst: &str) -> Result<usize> {
        let sql = match self.ts_col.as_deref() {
            Some(col) => format!("UPDATE tm SET dst = ?1, {col} = strftime('%s','now') WHERE ns = ?2 AND k = ?3"),
            None => "UPDATE tm SET dst = ?1 WHERE ns = ?2 AND k = ?3".to_string(),
        };
        let changed = self.conn.execute(&sql, params![dst, ns, k])?;
        Ok(changed)
    }

    pub fn delete_entry(&self, ns: &str, k: &str) -> Result<usize> {
        let changed = self
            .conn
            .execute("DELETE FROM tm WHERE ns = ?1 AND k = ?2", params![ns, k])?;
        Ok(changed)
    }

    pub fn clear_namespace(&self, ns: &str) -> Result<usize> {
        let changed = self
            .conn
            .execute("DELETE FROM tm WHERE ns = ?1", params![ns])?;
        Ok(changed)
    }

    pub fn clear_all(&self) -> Result<()> {
        self.conn.execute_batch("DELETE FROM tm; VACUUM;")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tm_respects_force_fresh_bypass() {
        let tmp = std::env::temp_dir().join("kotodama_tm_test.db");
        let _ = fs::remove_file(&tmp);
        let mut tm = TranslationMemory::open(&tmp).expect("open db");
        tm.put_many(
            "renpy",
            &[("k1".into(), "Hello".into(), "Привет".into())],
        )
        .expect("insert");

        let normal = tm.get_many("renpy", &["k1".into()], false).unwrap();
        assert_eq!(normal.len(), 1);
        assert_eq!(normal[0].1, "Привет");

        let bypassed = tm.get_many("renpy", &["k1".into()], true).unwrap();
        assert!(bypassed.is_empty());

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn tm_works_with_legacy_ts_schema() {
        let tmp = std::env::temp_dir().join("kotodama_tm_legacy_ts.db");
        let _ = fs::remove_file(&tmp);
        {
            let c = Connection::open(&tmp).unwrap();
            c.execute_batch(
                "CREATE TABLE tm (ns TEXT NOT NULL, k TEXT NOT NULL, src TEXT, dst TEXT NOT NULL, ts REAL, PRIMARY KEY (ns, k));
                 INSERT INTO tm (ns, k, src, dst, ts) VALUES ('renpy', 'k1', 'Hi', 'Привет', 12345.0);",
            )
            .unwrap();
        }
        let tm = TranslationMemory::open(&tmp).unwrap();
        let st = tm.stats().unwrap();
        assert_eq!(st.total, 1);
        assert_eq!(st.namespaces[0].ns, "renpy");
        let rows = tm.search("", "all", 10, 0).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].dst, "Привет");
        assert_eq!(tm.search_count("", "all").unwrap(), 1);
        assert_eq!(tm.search_count("Привет", "renpy").unwrap(), 1);
        assert_eq!(tm.search_count("не найдено", "all").unwrap(), 0);
        // Searching for wildcard '_' must NOT match arbitrary text like "Hi" / "Привет"
        assert_eq!(tm.search_count("_", "all").unwrap(), 0);
        assert_eq!(tm.search("_", "all", 10, 0).unwrap().len(), 0);
        assert_eq!(tm.update_entry("renpy", "k1", "Здравствуй").unwrap(), 1);
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn get_many_handles_many_keys_and_missing_entries() {
        let tmp = std::env::temp_dir().join(format!(
            "kotodama_tm_bulk_{}_{}.db",
            std::process::id(),
            time_placeholder()
        ));
        let _ = fs::remove_file(&tmp);
        let mut tm = TranslationMemory::open(&tmp).unwrap();
        let entries: Vec<(String, String, String)> = (0..1201)
            .map(|i| (format!("key-{i}"), format!("src {i}"), format!("dst {i}")))
            .collect();
        tm.put_many("renpy", &entries).unwrap();

        let mut keys: Vec<String> = (0..1201).map(|i| format!("key-{i}")).collect();
        keys.push("missing-key".into());
        let hits = tm.get_many("renpy", &keys, false).unwrap();
        assert_eq!(hits.len(), 1201);
        assert!(hits.iter().any(|(key, dst)| key == "key-1200" && dst == "dst 1200"));
        assert!(!hits.iter().any(|(key, _)| key == "missing-key"));
        assert!(tm.get_many("other-ns", &keys, false).unwrap().is_empty());
        let _ = fs::remove_file(&tmp);
    }

    fn time_placeholder() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    }
}
