use crate::record::{HistoryError, MAX_SENDS, Owner, SendMeta, SendSummary, StoredSend};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::HashMap;
use std::path::Path;
use uuid::Uuid;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sends (
  id INTEGER PRIMARY KEY, at_ms INTEGER NOT NULL, root TEXT NOT NULL, collection TEXT NOT NULL,
  owner TEXT NOT NULL, location TEXT NOT NULL, method TEXT NOT NULL, url TEXT NOT NULL,
  status INTEGER, error TEXT, duration_ms INTEGER NOT NULL, size INTEGER NOT NULL, env TEXT,
  truncated INTEGER NOT NULL, written TEXT NOT NULL, result TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS sends_owner ON sends(root, owner);
CREATE INDEX IF NOT EXISTS sends_at ON sends(at_ms DESC, id DESC);
CREATE TABLE IF NOT EXISTS aliases (root TEXT NOT NULL, draft TEXT NOT NULL, owner TEXT NOT NULL, PRIMARY KEY (root, draft));
PRAGMA user_version = 1;
";

const META_COLS: &str = "id, at_ms, root, collection, owner, location, method, url, status, error, duration_ms, size, env, truncated";

/// The synchronous SQLite store. Not thread-safe by itself; `HistoryHandle` runs it on one worker.
pub struct HistoryStore {
    conn: Connection,
}

fn root_str(root: &Path) -> Result<&str, HistoryError> {
    root.to_str()
        .ok_or_else(|| HistoryError::Io(format!("path is not UTF-8: {}", root.display())))
}

/// `p` rewritten from `old` to `new` when it is `old` or under `old/`.
fn moved(p: &str, old: &str, new: &str) -> Option<String> {
    if p == old {
        Some(new.to_string())
    } else {
        p.strip_prefix(&format!("{old}/"))
            .map(|rest| format!("{new}/{rest}"))
    }
}

fn meta_from_row(r: &Row) -> Result<(i64, SendMeta), HistoryError> {
    let owner_key: String = r.get(4)?;
    let owner = Owner::from_key(&owner_key)
        .ok_or_else(|| HistoryError::Decode(format!("bad owner `{owner_key}`")))?;
    let root: String = r.get(2)?;
    Ok((
        r.get(0)?,
        SendMeta {
            at_ms: r.get(1)?,
            collection_root: root.into(),
            collection_name: r.get(3)?,
            owner,
            location: r.get(5)?,
            method: r.get(6)?,
            url: r.get(7)?,
            status: r.get::<_, Option<i64>>(8)?.map(|s| s as u16),
            error: r.get(9)?,
            duration_ms: r.get::<_, i64>(10)? as u64,
            size: r.get::<_, i64>(11)? as u64,
            env: r.get(12)?,
            truncated: r.get::<_, i64>(13)? != 0,
        },
    ))
}

impl HistoryStore {
    pub fn open(path: &Path) -> Result<HistoryStore, HistoryError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| HistoryError::Io(e.to_string()))?;
        }
        let conn = Connection::open(path)?;
        // Another process (a second app window) may hold the file briefly.
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        // A deleted row's bytes are overwritten, not left in free pages.
        conn.execute_batch("PRAGMA secure_delete=ON;")?;
        conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
        conn.execute_batch(SCHEMA)?;
        Ok(HistoryStore { conn })
    }

    pub fn insert(&mut self, send: &StoredSend) -> Result<i64, HistoryError> {
        let m = &send.meta;
        let root = root_str(&m.collection_root)?;
        let result = serde_json::to_string(&send.result)
            .map_err(|e| HistoryError::Encode(format!("can't encode result: {e}")))?;
        let tx = self.conn.transaction()?;
        let mut owner = m.owner.to_key();
        if let Owner::Draft(u) = &m.owner {
            let alias: Option<String> = tx
                .query_row(
                    "SELECT owner FROM aliases WHERE root = ?1 AND draft = ?2",
                    params![root, u.to_string()],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(a) = alias {
                owner = a;
            }
        }
        tx.execute(
            "INSERT INTO sends (at_ms, root, collection, owner, location, method, url, status, error, duration_ms, size, env, truncated, written, result)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                m.at_ms,
                root,
                m.collection_name,
                owner,
                m.location,
                m.method,
                m.url,
                m.status.map(i64::from),
                m.error,
                m.duration_ms as i64,
                m.size as i64,
                m.env,
                m.truncated as i64,
                send.written,
                result,
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM sends WHERE id IN (SELECT id FROM sends ORDER BY at_ms DESC, id DESC LIMIT -1 OFFSET ?1)",
            params![MAX_SENDS as i64],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn list(&self, limit: usize) -> Result<Vec<SendSummary>, HistoryError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {META_COLS} FROM sends ORDER BY at_ms DESC, id DESC LIMIT ?1"
        ))?;
        let mut rows = stmt.query(params![limit as i64])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let (id, meta) = meta_from_row(r)?;
            out.push(SendSummary { id, meta });
        }
        Ok(out)
    }

    pub fn load(&self, id: i64) -> Result<Option<StoredSend>, HistoryError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {META_COLS}, written, result FROM sends WHERE id = ?1"
        ))?;
        let mut rows = stmt.query(params![id])?;
        let Some(r) = rows.next()? else {
            return Ok(None);
        };
        let (_, meta) = meta_from_row(r)?;
        let written: String = r.get(14)?;
        let result: String = r.get(15)?;
        let result = serde_json::from_str(&result)
            .map_err(|e| HistoryError::Decode(format!("can't decode result: {e}")))?;
        Ok(Some(StoredSend {
            meta,
            written,
            result,
        }))
    }

    pub fn rekey(&mut self, root: &Path, from: &Owner, to: &Owner) -> Result<(), HistoryError> {
        let root = root_str(root)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE sends SET owner = ?1 WHERE root = ?2 AND owner = ?3",
            params![to.to_key(), root, from.to_key()],
        )?;
        tx.execute(
            "UPDATE aliases SET owner = ?1 WHERE root = ?2 AND owner = ?3",
            params![to.to_key(), root, from.to_key()],
        )?;
        if let Owner::Draft(u) = from {
            tx.execute(
                "INSERT OR REPLACE INTO aliases (root, draft, owner) VALUES (?1, ?2, ?3)",
                params![root, u.to_string(), to.to_key()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn rekey_under(&mut self, root: &Path, old: &str, new: &str) -> Result<(), HistoryError> {
        let root = root_str(root)?;
        let tx = self.conn.transaction()?;
        let rows: Vec<(i64, String, String)> = {
            let mut stmt = tx.prepare(
                // Every owner: a draft's or deleted request's `location` moves too.
                "SELECT id, owner, location FROM sends WHERE root = ?1",
            )?;
            stmt.query_map(params![root], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<_, _>>()?
        };
        for (id, owner, location) in rows {
            let new_owner = owner
                .strip_prefix("req:")
                .and_then(|p| moved(p, old, new))
                .map(|p| format!("req:{p}"));
            let new_loc = moved(&location, old, new);
            if new_owner.is_some() || new_loc.is_some() {
                tx.execute(
                    "UPDATE sends SET owner = ?1, location = ?2 WHERE id = ?3",
                    params![new_owner.unwrap_or(owner), new_loc.unwrap_or(location), id],
                )?;
            }
        }
        let aliases: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT draft, owner FROM aliases WHERE root = ?1 AND owner LIKE 'req:%'",
            )?;
            stmt.query_map(params![root], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?
        };
        for (draft, owner) in aliases {
            if let Some(p) = owner.strip_prefix("req:").and_then(|p| moved(p, old, new)) {
                tx.execute(
                    "UPDATE aliases SET owner = ?1 WHERE root = ?2 AND draft = ?3",
                    params![format!("req:{p}"), root, draft],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn detach_under(&mut self, root: &Path, path: &str) -> Result<(), HistoryError> {
        let root = root_str(root)?;
        let tx = self.conn.transaction()?;
        let owners: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT owner FROM sends WHERE root = ?1 AND owner LIKE 'req:%'
                 UNION SELECT owner FROM aliases WHERE root = ?1 AND owner LIKE 'req:%'",
            )?;
            stmt.query_map(params![root], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        };
        let mut fresh: HashMap<String, String> = HashMap::new();
        for owner in owners {
            let under = owner
                .strip_prefix("req:")
                .is_some_and(|p| moved(p, path, "").is_some());
            if under {
                fresh.insert(owner, Owner::Deleted(Uuid::new_v4()).to_key());
            }
        }
        for (old, new) in fresh {
            tx.execute(
                "UPDATE sends SET owner = ?1 WHERE root = ?2 AND owner = ?3",
                params![new, root, old],
            )?;
            tx.execute(
                "UPDATE aliases SET owner = ?1 WHERE root = ?2 AND owner = ?3",
                params![new, root, old],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn clear_owner(&mut self, root: &Path, owner: &Owner) -> Result<(), HistoryError> {
        let root = root_str(root)?;
        self.conn.execute(
            "DELETE FROM sends WHERE root = ?1 AND owner = ?2",
            params![root, owner.to_key()],
        )?;
        self.checkpoint()
    }

    pub fn clear_all(&mut self) -> Result<(), HistoryError> {
        self.conn
            .execute_batch("DELETE FROM sends; DELETE FROM aliases; VACUUM;")?;
        self.checkpoint()
    }

    /// Copy the WAL into the main file and empty it, so cleared rows'
    /// old page images don't stay in the `-wal` sidecar.
    fn checkpoint(&mut self) -> Result<(), HistoryError> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }
}
