//! SQLite metadata store: agent blobs, changesets, changes, refs and the git mapping.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

use crate::model::{Change, Changeset, Checkpoint, Undid};

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        // WAL with synchronous NORMAL: a power loss can lose the last transactions, never corrupt
        // the database (SECURITY.md). `TREEYARD_SYNCHRONOUS=FULL` syncs the WAL at every commit.
        let sync = match std::env::var("TREEYARD_SYNCHRONOUS").ok().as_deref().map(str::trim) {
            None | Some("") => "NORMAL",
            Some(s) if s.eq_ignore_ascii_case("normal") => "NORMAL",
            Some(s) if s.eq_ignore_ascii_case("full") => "FULL",
            Some(s) => anyhow::bail!("TREEYARD_SYNCHRONOUS must be NORMAL or FULL, not {s:?}"),
        };
        conn.execute_batch(&format!("PRAGMA journal_mode = WAL; PRAGMA synchronous = {sync};"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS blobs (id TEXT PRIMARY KEY, data BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS changesets (id TEXT PRIMARY KEY, body TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS changes (id TEXT PRIMARY KEY, state TEXT NOT NULL, body TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS refs (name TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS git_map (changeset TEXT PRIMARY KEY, git_commit TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS git_map_commit ON git_map (git_commit);
             CREATE TABLE IF NOT EXISTS queue (seq INTEGER PRIMARY KEY AUTOINCREMENT, change TEXT UNIQUE NOT NULL);
             CREATE TABLE IF NOT EXISTS reviews (id INTEGER PRIMARY KEY AUTOINCREMENT, change TEXT NOT NULL,
                 state TEXT NOT NULL, body TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS checkpoints (id TEXT PRIMARY KEY, change TEXT NOT NULL, n INTEGER NOT NULL,
                 changeset TEXT NOT NULL, label TEXT, time INTEGER NOT NULL, UNIQUE (change, n));
             CREATE TABLE IF NOT EXISTS undid (seq INTEGER PRIMARY KEY AUTOINCREMENT, change TEXT UNIQUE NOT NULL,
                 body TEXT NOT NULL);",
        )?;
        // Derived data (history index, blame cache, search and symbol indexes) and IAM tables.
        for schema in [
            crate::history::SCHEMA,
            crate::blame::SCHEMA,
            crate::search::SCHEMA,
            crate::symbols::SCHEMA,
            crate::auth::SCHEMA,
            crate::audit::SCHEMA,
            crate::hunks::SCHEMA,
            crate::attach::SCHEMA,
            crate::plan::SCHEMA,
        ] {
            conn.execute_batch(schema)?;
        }
        Ok(Self { conn })
    }

    /// The connection, for the derived-data modules that own their own tables.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Runs `f` in one transaction; rolls back if it fails.
    pub fn tx<R>(&self, f: impl FnOnce(&Self) -> Result<R>) -> Result<R> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(self) {
            Ok(r) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(r)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn put_blob(&self, id: &str, data: &[u8]) -> Result<()> {
        self.conn.execute("INSERT OR IGNORE INTO blobs (id, data) VALUES (?1, ?2)", params![id, data])?;
        Ok(())
    }

    pub fn blob(&self, id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.conn.query_row("SELECT data FROM blobs WHERE id = ?1", [id], |r| r.get(0)).optional()?)
    }

    pub fn put_changeset(&self, cs: &Changeset) -> Result<String> {
        let id = cs.id();
        self.conn.execute(
            "INSERT OR IGNORE INTO changesets (id, body) VALUES (?1, ?2)",
            params![id, serde_json::to_string(cs)?],
        )?;
        Ok(id)
    }

    pub fn changeset(&self, id: &str) -> Result<Option<Changeset>> {
        let body: Option<String> =
            self.conn.query_row("SELECT body FROM changesets WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        body.map(|b| serde_json::from_str(&b).map_err(Into::into)).transpose()
    }

    /// Up to two changeset ids starting with `prefix` (two means ambiguous).
    pub fn changesets_by_prefix(&self, prefix: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT id FROM changesets WHERE id >= ?1 AND id < ?2 ORDER BY id LIMIT 2")?;
        let upper = format!("{prefix}\u{7f}");
        let ids = stmt.query_map(params![prefix, upper], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    pub fn put_change(&self, ch: &Change) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO changes (id, state, body) VALUES (?1, ?2, ?3)",
            params![ch.id, ch.state.as_str(), serde_json::to_string(ch)?],
        )?;
        Ok(())
    }

    pub fn change(&self, id: &str) -> Result<Option<Change>> {
        let body: Option<String> =
            self.conn.query_row("SELECT body FROM changes WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        body.map(|b| serde_json::from_str(&b).map_err(Into::into)).transpose()
    }

    pub fn changes(&self, state: Option<&str>) -> Result<Vec<Change>> {
        let mut stmt = self.conn.prepare("SELECT body FROM changes WHERE ?1 IS NULL OR state = ?1 ORDER BY rowid")?;
        let bodies = stmt.query_map([state], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        bodies.iter().map(|b| serde_json::from_str(b).map_err(Into::into)).collect()
    }

    /// Changes of a best-of-N group, oldest first (ties by id).
    pub fn group(&self, group: &str) -> Result<Vec<Change>> {
        let mut stmt = self.conn.prepare(
            "SELECT body FROM changes WHERE json_extract(body, '$.group') = ?1
             ORDER BY json_extract(body, '$.created'), id",
        )?;
        let bodies = stmt.query_map([group], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        bodies.iter().map(|b| serde_json::from_str(b).map_err(Into::into)).collect()
    }

    pub fn get_ref(&self, name: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT value FROM refs WHERE name = ?1", [name], |r| r.get(0)).optional()?)
    }

    pub fn set_ref(&self, name: &str, value: &str) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO refs (name, value) VALUES (?1, ?2)", params![name, value])?;
        Ok(())
    }

    pub fn delete_ref(&self, name: &str) -> Result<()> {
        self.conn.execute("DELETE FROM refs WHERE name = ?1", [name])?;
        Ok(())
    }

    pub fn commit_of(&self, changeset: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT git_commit FROM git_map WHERE changeset = ?1", [changeset], |r| r.get(0))
            .optional()?)
    }

    pub fn changeset_of_commit(&self, commit: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT changeset FROM git_map WHERE git_commit = ?1", [commit], |r| r.get(0))
            .optional()?)
    }

    pub fn map_commit(&self, changeset: &str, commit: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO git_map (changeset, git_commit) VALUES (?1, ?2)",
            params![changeset, commit],
        )?;
        Ok(())
    }

    // ---- landing queue and review tasks ----------------------------------------------------

    pub fn enqueue(&self, change: &str) -> Result<usize> {
        self.conn.execute("INSERT OR IGNORE INTO queue (change) VALUES (?1)", [change])?;
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM queue WHERE seq <= (SELECT seq FROM queue WHERE change = ?1)",
            [change],
            |r| r.get::<_, i64>(0),
        )? as usize)
    }

    /// Records a land that removed other agents' landed lines with its owner's yes.
    pub fn put_undid(&self, change: &str, u: &Undid) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO undid (change, body) VALUES (?1, ?2)",
            params![change, serde_json::to_string(u)?],
        )?;
        Ok(())
    }

    /// Every recorded `undid` land, newest first: (change, record).
    pub fn undid(&self) -> Result<Vec<(String, Undid)>> {
        let mut stmt = self.conn.prepare("SELECT change, body FROM undid ORDER BY seq DESC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (c, b) = row?;
            out.push((c, serde_json::from_str(&b)?));
        }
        Ok(out)
    }

    pub fn dequeue(&self, change: &str) -> Result<()> {
        self.conn.execute("DELETE FROM queue WHERE change = ?1", [change])?;
        Ok(())
    }

    pub fn queue(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT change FROM queue ORDER BY seq")?;
        let ids = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    pub fn add_review(&self, change: &str, body: &serde_json::Value) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO reviews (change, state, body) VALUES (?1, 'open', ?2)",
            params![change, body.to_string()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Review tasks as (id, change, state, body), oldest first; `state` None = all.
    pub fn reviews(&self, state: Option<&str>) -> Result<Vec<(i64, String, String, serde_json::Value)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, change, state, body FROM reviews WHERE ?1 IS NULL OR state = ?1 ORDER BY id")?;
        let rows = stmt
            .query_map([state], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|(i, c, s, b)| Ok((i, c, s, serde_json::from_str(&b)?))).collect()
    }

    pub fn close_review(&self, id: i64, state: &str) -> Result<bool> {
        Ok(self.conn.execute("UPDATE reviews SET state = ?2 WHERE id = ?1", params![id, state])? == 1)
    }

    // ---- checkpoints of open changes -------------------------------------------------------

    /// Adds a checkpoint as the next number of its change; returns it with `n` set.
    pub fn add_checkpoint(&self, cp: &Checkpoint) -> Result<Checkpoint> {
        let n: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(n), 0) + 1 FROM checkpoints WHERE change = ?1",
            [&cp.change],
            |r| r.get(0),
        )?;
        let cp = Checkpoint { n, ..cp.clone() };
        self.conn.execute(
            "INSERT INTO checkpoints (id, change, n, changeset, label, time) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![cp.id, cp.change, cp.n, cp.changeset, cp.label, cp.time],
        )?;
        Ok(cp)
    }

    /// The checkpoints of a change, oldest first.
    pub fn checkpoints(&self, change: &str) -> Result<Vec<Checkpoint>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, change, n, changeset, label, time FROM checkpoints WHERE change = ?1 ORDER BY n")?;
        let rows = stmt
            .query_map([change], |r| {
                Ok(Checkpoint {
                    id: r.get(0)?,
                    change: r.get(1)?,
                    n: r.get(2)?,
                    changeset: r.get(3)?,
                    label: r.get(4)?,
                    time: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
