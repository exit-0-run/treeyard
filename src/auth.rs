//! API tokens: one per agent (or person), with read and write path globs, and admin tokens.
//!
//! The server keeps only a SHA-256 of each token. Auth turns on with the first token and
//! stays on (revoking every token does not open the server again). With auth off the server
//! is open, as before: every caller acts as `open` with full rights.
//!
//! A token may carry an expiry (`expires`, Unix seconds; after it the token answers 401 "token
//! expired") and an operation scope (`ops`: operation names and groups; any other operation is
//! 403). Both are optional columns added to older databases when they are opened.

use anyhow::{Context, Result, bail};
use globset::GlobSet;
use rand::Rng;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Mutex;

use crate::config::globs;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tokens (id TEXT PRIMARY KEY, hash TEXT NOT NULL, name TEXT NOT NULL,
    admin INTEGER NOT NULL, read TEXT NOT NULL, write TEXT NOT NULL, created INTEGER NOT NULL, revoked INTEGER);
";

/// A request without a valid token while auth is on (HTTP 401). `expired` names the token (id,
/// name) when the reason is its expiry: that refusal goes to the audit log.
#[derive(Debug)]
pub struct Unauthorized {
    pub message: String,
    pub expired: Option<(String, String)>,
}

/// A valid token without the right for this operation or path (HTTP 403).
#[derive(Debug)]
pub struct Denied(pub String);

impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unauthorized: {}", self.message)
    }
}
impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "permission denied: {}", self.0)
    }
}
impl std::error::Error for Unauthorized {}
impl std::error::Error for Denied {}

pub fn deny(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Denied(msg.into()))
}

/// Path globs of a token (gitignore style, as in treeyard.toml); `**` means every path.
#[derive(Clone, Debug)]
pub struct Rules {
    pub patterns: Vec<String>,
    set: GlobSet,
    all: bool,
}

impl Rules {
    pub fn new(patterns: &[String]) -> Result<Self> {
        let all = patterns.iter().any(|p| matches!(p.trim(), "**" | "*" | "/**" | "**/*"));
        Ok(Self { patterns: patterns.to_vec(), set: globs(patterns)?, all })
    }
    pub fn everything() -> Self {
        Self::new(&["**".to_string()]).expect("the ** glob compiles")
    }
    pub fn matches(&self, path: &str) -> bool {
        self.all || self.set.is_match(path)
    }
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }
}

/// Who makes a call: the token's name, admin flag and path rules.
#[derive(Clone, Debug)]
pub struct Caller {
    pub name: String,
    /// The token id (`None` for in-process calls and an open server).
    pub token: Option<String>,
    pub admin: bool,
    pub read: Rules,
    pub write: Rules,
    /// The operations the token may call (names and groups, see `OP_GROUPS`); `None`: all that
    /// its other rights allow.
    pub ops: Option<Vec<String>>,
    /// When the token expires (Unix seconds), if it does.
    pub expires: Option<i64>,
}

/// Short names for the operation groups of the API reference (`apidoc::GROUPS`), for `ops`.
pub const OP_GROUPS: &[(&str, &str)] = &[
    ("read", "Read without a checkout"),
    ("history", "History and code intelligence"),
    ("change", "Changes"),
    ("best-of-n", "Best of N"),
    ("checkpoint", "Checkpoints and attachments"),
    ("inspect", "Inspect changes"),
    ("coordination", "Coordination"),
    ("plan", "Plan"),
    ("share", "Shared directories"),
    ("access", "Access and audit"),
];

/// Operations every token may call, whatever its `ops`: they only describe the caller and the API.
const ALWAYS: &[&str] = &["whoami", "tools"];

fn group_ops(alias: &str) -> Option<&'static [&'static str]> {
    let title = OP_GROUPS.iter().find(|(a, _)| *a == alias)?.1;
    crate::apidoc::GROUPS.iter().find(|(t, _)| *t == title).map(|(_, ops)| *ops)
}

/// Checks an `ops` list: each entry is an operation or a group name. Returns it trimmed.
pub fn check_ops(ops: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for o in ops.iter().flat_map(|o| o.split(',')).map(str::trim).filter(|o| !o.is_empty()) {
        let known = group_ops(o).is_some() || crate::apidoc::GROUPS.iter().any(|(_, ops)| ops.contains(&o));
        if !known {
            let groups: Vec<&str> = OP_GROUPS.iter().map(|(a, _)| *a).collect();
            bail!("ops: {o:?} is neither an operation nor a group ({})", groups.join(", "));
        }
        if !out.iter().any(|x| x == o) {
            out.push(o.to_string());
        }
    }
    if out.is_empty() {
        bail!("ops is empty: leave it out for a token without an operation scope");
    }
    Ok(out)
}

/// `30d`, `12h`, `45m`, `90s` from `now`, or a date `2027-03-01` (the start of that day, UTC).
pub fn parse_expires(s: &str, now: i64) -> Result<i64> {
    let s = s.trim();
    let at = if let Some((y, rest)) = s.split_once('-') {
        let (m, d) = rest.split_once('-').with_context(|| format!("expires {s:?}: a date is YYYY-MM-DD"))?;
        let (y, m, d): (i64, i64, i64) = (y.parse()?, m.parse()?, d.parse()?);
        if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            bail!("expires {s:?}: not a date (YYYY-MM-DD)");
        }
        // Days since 1970-01-01 (the civil-from-days algorithm, proleptic Gregorian).
        let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
        let era = yy.div_euclid(400);
        let yoe = yy - era * 400;
        let doy = (153 * mm + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        (era * 146_097 + doe - 719_468) * 86_400
    } else {
        let unit = s.chars().last().with_context(|| "expires is empty")?;
        let per = match unit {
            'd' => 86_400,
            'h' => 3_600,
            'm' => 60,
            's' => 1,
            _ => bail!("expires {s:?}: use 30d, 12h, 45m, 90s or a date YYYY-MM-DD"),
        };
        let n: i64 = s[..s.len() - 1].parse().with_context(|| format!("expires {s:?}: not a number"))?;
        now.checked_add(n.checked_mul(per).context("expires is too large")?).context("expires is too large")?
    };
    if at <= now {
        bail!("expires {s:?} is not in the future");
    }
    Ok(at)
}

/// What a new token gets besides its name.
#[derive(Clone, Debug, Default)]
pub struct Grant {
    pub admin: bool,
    pub read: Vec<String>,
    pub write: Vec<String>,
    /// Unix seconds; `None`: no expiry.
    pub expires: Option<i64>,
    pub ops: Option<Vec<String>>,
}

impl Grant {
    /// A grant without expiry or operation scope.
    pub fn new(admin: bool, read: &[&str], write: &[&str]) -> Grant {
        let v = |g: &[&str]| g.iter().map(|x| x.to_string()).collect();
        Grant { admin, read: v(read), write: v(write), ..Grant::default() }
    }
}

impl Caller {
    /// In-process calls (tests, replay, the landing worker): full rights.
    pub fn internal() -> Self {
        Self {
            name: "internal".into(),
            token: None,
            admin: true,
            read: Rules::everything(),
            write: Rules::everything(),
            ops: None,
            expires: None,
        }
    }
    /// Whether the token's operation scope has `op` (a token without a scope has every one).
    pub fn has_op(&self, op: &str) -> bool {
        match &self.ops {
            None => true,
            Some(_) if ALWAYS.contains(&op) => true,
            Some(list) => list.iter().any(|o| o == op || group_ops(o).is_some_and(|g| g.contains(&op))),
        }
    }
    pub fn require_op(&self, op: &str) -> Result<()> {
        if !self.has_op(op) {
            return Err(deny(format!(
                "token {} may not call {op} (its ops: {})",
                self.name,
                self.ops.as_deref().unwrap_or_default().join(", ")
            )));
        }
        Ok(())
    }
    /// Any caller while auth is off.
    pub fn open() -> Self {
        Self { name: "open".into(), ..Self::internal() }
    }
    pub fn can_read(&self, path: &str) -> bool {
        self.admin || self.read.matches(path)
    }
    pub fn can_write(&self, path: &str) -> bool {
        self.admin || self.write.matches(path)
    }
    pub fn reads_all(&self) -> bool {
        self.admin || self.read.all
    }
    pub fn writes_all(&self) -> bool {
        self.admin || self.write.all
    }
    pub fn writes_any(&self) -> bool {
        self.admin || !self.write.is_empty()
    }
    /// A token caller that is not admin: identity and ownership are enforced.
    pub fn restricted(&self) -> bool {
        self.token.is_some() && !self.admin
    }
    pub fn require_admin(&self, what: &str) -> Result<()> {
        if !self.admin {
            return Err(deny(format!("{what} needs an admin token")));
        }
        Ok(())
    }
    pub fn require_read(&self, path: &str) -> Result<()> {
        if !self.can_read(path) {
            return Err(deny(format!("token {} may not read {path}", self.name)));
        }
        Ok(())
    }
    pub fn require_write(&self, path: &str) -> Result<()> {
        if !self.can_write(path) {
            return Err(deny(format!(
                "token {} may not write {path} (write globs: {:?})",
                self.name, self.write.patterns
            )));
        }
        Ok(())
    }
    pub fn require_read_all(&self, what: &str) -> Result<()> {
        if !self.reads_all() {
            return Err(deny(format!("{what} needs a token that reads every path (read = [\"**\"])")));
        }
        Ok(())
    }
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Compares two equal-length strings without an early exit.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The token table, on its own SQLite connection so a check never waits for the repo lock.
pub struct Auth {
    conn: Mutex<Connection>,
}

impl Auth {
    pub fn open(db: &Path) -> Result<Self> {
        let conn = Connection::open(db).with_context(|| format!("opening {}", db.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        // Databases made before tokens could expire or carry an operation scope get the columns
        // here. NULL in both: the token behaves as it always did.
        let have: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('tokens')")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for (col, ty) in [("expires", "INTEGER"), ("ops", "TEXT")] {
            if !have.iter().any(|c| c == col)
                && let Err(e) = conn.execute(&format!("ALTER TABLE tokens ADD COLUMN {col} {ty}"), [])
                && !e.to_string().contains("duplicate column")
            {
                // "duplicate column": another process added it between the check and here.
                return Err(e).with_context(|| format!("adding column {col} to tokens"));
            }
        }
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Auth is on once any token was ever created.
    pub fn enabled(&self) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS (SELECT 1 FROM tokens)", [], |r| r.get(0))?)
    }

    /// The caller for a bearer token (or none). Errors are `Unauthorized`.
    pub fn authenticate(&self, token: Option<&str>) -> Result<Caller> {
        if !self.enabled()? {
            return Ok(Caller::open());
        }
        let unauth = |m: &str| anyhow::Error::new(Unauthorized { message: m.to_string(), expired: None });
        let token = token.map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| {
            unauth("this server needs a token: send Authorization: Bearer <token> (set TREEYARD_TOKEN for the CLI and MCP)")
        })?;
        let id =
            token.strip_prefix("rst_").and_then(|t| t.split('_').next()).ok_or_else(|| unauth("malformed token"))?;
        type Row = (String, String, bool, String, String, Option<i64>, Option<i64>, Option<String>);
        let row: Option<Row> = self
            .conn()
            .query_row(
                "SELECT hash, name, admin, read, write, revoked, expires, ops FROM tokens WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
            )
            .optional()?;
        let Some((h, name, admin, read, write, revoked, expires, ops)) = row else {
            return Err(unauth("unknown token"));
        };
        if !same(&h, &hash(token)) {
            return Err(unauth("unknown token"));
        }
        if revoked.is_some() {
            return Err(unauth(&format!("token {id} is revoked")));
        }
        if expires.is_some_and(|e| crate::repo::now() >= e) {
            return Err(anyhow::Error::new(Unauthorized {
                message: format!("token expired (token {id}); ask an admin for a new one (treeyard token rotate {id})"),
                expired: Some((id.to_string(), name)),
            }));
        }
        let read: Vec<String> = serde_json::from_str(&read)?;
        let write: Vec<String> = serde_json::from_str(&write)?;
        let ops: Option<Vec<String>> = ops.map(|o| serde_json::from_str(&o)).transpose()?;
        Ok(Caller {
            name,
            token: Some(id.to_string()),
            admin,
            read: Rules::new(&read)?,
            write: Rules::new(&write)?,
            ops,
            expires,
        })
    }

    /// Creates a token and returns (id, secret). The secret is shown once and never stored.
    pub fn create(&self, name: &str, g: &Grant) -> Result<(String, String)> {
        let conn = self.conn();
        Self::insert(&conn, name, g)
    }

    fn insert(conn: &Connection, name: &str, g: &Grant) -> Result<(String, String)> {
        let name = name.trim();
        if name.is_empty() || name.len() > 100 || name.contains(char::is_whitespace) {
            bail!("token name must be one word of up to 100 characters (it becomes the agent name)");
        }
        Rules::new(&g.read)?;
        Rules::new(&g.write)?;
        let now = crate::repo::now();
        if g.expires.is_some_and(|e| e <= now) {
            bail!("the expiry is not in the future");
        }
        let ops = g.ops.as_deref().map(check_ops).transpose()?;
        let mut rng = rand::thread_rng();
        let id = format!("{:012x}", rng.r#gen::<u64>() & 0xffff_ffff_ffff);
        let secret: String = (0..2).map(|_| format!("{:016x}", rng.r#gen::<u64>())).collect();
        let token = format!("rst_{id}_{secret}");
        conn.execute(
            "INSERT INTO tokens (id, hash, name, admin, read, write, created, expires, ops)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                hash(&token),
                name,
                g.admin,
                serde_json::to_string(&g.read)?,
                serde_json::to_string(&g.write)?,
                now,
                g.expires,
                ops.map(|o| serde_json::to_string(&o)).transpose()?,
            ],
        )?;
        Ok((id, token))
    }

    /// A new token with the name, globs and operation scope of token `id`, which is revoked in
    /// the same transaction. The expiry is `expires` when given; else the old token's lifetime
    /// again from now (none if it had none). Returns (new id, secret, name).
    pub fn rotate(&self, id: &str, expires: Option<i64>) -> Result<(String, String, String)> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        type Row = (String, bool, String, String, i64, Option<i64>, Option<i64>, Option<String>);
        let row: Option<Row> = tx
            .query_row(
                "SELECT name, admin, read, write, created, revoked, expires, ops FROM tokens WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
            )
            .optional()?;
        let Some((name, admin, read, write, created, revoked, old_expires, ops)) = row else {
            bail!("no token {id}");
        };
        if revoked.is_some() {
            bail!("token {id} is revoked: create a new one");
        }
        let now = crate::repo::now();
        let grant = Grant {
            admin,
            read: serde_json::from_str(&read)?,
            write: serde_json::from_str(&write)?,
            expires: expires.or(old_expires.map(|e| now + (e - created).max(60))),
            ops: ops.map(|o| serde_json::from_str(&o)).transpose()?,
        };
        let (new_id, token) = Self::insert(&tx, &name, &grant)?;
        tx.execute("UPDATE tokens SET revoked = ?2 WHERE id = ?1", params![id, now])?;
        tx.commit()?;
        Ok((new_id, token, name))
    }

    pub fn list(&self) -> Result<Value> {
        let conn = self.conn();
        let now = crate::repo::now();
        let mut stmt = conn.prepare(
            "SELECT id, name, admin, read, write, created, revoked, expires, ops FROM tokens ORDER BY created, id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let (revoked, expires): (Option<i64>, Option<i64>) = (r.get(6)?, r.get(7)?);
                let state = match (revoked, expires) {
                    (Some(_), _) => "revoked",
                    (None, Some(e)) if now >= e => "expired",
                    _ => "active",
                };
                let ops: Option<String> = r.get(8)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "admin": r.get::<_, bool>(2)?,
                    "read": serde_json::from_str::<Value>(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
                    "write": serde_json::from_str::<Value>(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
                    "created": r.get::<_, i64>(5)?, "revoked": revoked, "expires": expires, "state": state,
                    "ops": ops.and_then(|o| serde_json::from_str::<Value>(&o).ok()),
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"tokens": rows}))
    }

    pub fn revoke(&self, id: &str) -> Result<bool> {
        let n = self.conn().execute(
            "UPDATE tokens SET revoked = ?2 WHERE id = ?1 AND revoked IS NULL",
            params![id, crate::repo::now()],
        )?;
        Ok(n == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_check_hash_name_and_revocation() {
        let tmp = tempfile::tempdir().unwrap();
        let a = Auth::open(&tmp.path().join("db")).unwrap();
        assert_eq!(a.authenticate(None).unwrap().name, "open");
        let grant = Grant { read: vec!["**".into()], write: vec!["src/**".into()], ..Grant::default() };
        let (id, tok) = a.create("agent-1", &grant).unwrap();
        let c = a.authenticate(Some(&tok)).unwrap();
        assert!(c.reads_all() && c.can_write("src/a.rs") && !c.can_write("Cargo.toml") && !c.admin);
        assert!(a.authenticate(None).unwrap_err().downcast_ref::<Unauthorized>().is_some());
        let forged = format!("rst_{id}_{}", "0".repeat(32));
        assert!(a.authenticate(Some(&forged)).is_err());
        assert!(a.revoke(&id).unwrap());
        assert!(a.authenticate(Some(&tok)).is_err());
        assert!(a.enabled().unwrap(), "auth stays on after the last token is revoked");
    }

    #[test]
    fn expiry_parses_durations_and_dates() {
        let now = 1_800_000_000; // 2027-01-15
        assert_eq!(parse_expires("30d", now).unwrap(), now + 30 * 86_400);
        assert_eq!(parse_expires("12h", now).unwrap(), now + 12 * 3_600);
        assert_eq!(parse_expires("2027-03-01", now).unwrap(), 1_803_859_200);
        assert_eq!(parse_expires("2028-02-29", now).unwrap(), 1_835_395_200);
        for bad in ["", "30", "0d", "-3d", "2020-01-01", "2027-13-01", "soon", "3w"] {
            assert!(parse_expires(bad, now).is_err(), "{bad}");
        }
    }

    #[test]
    fn ops_name_operations_and_groups() {
        // Every short group name stands for a group of the API reference.
        for (alias, _) in OP_GROUPS {
            assert!(group_ops(alias).is_some(), "{alias}");
        }
        assert_eq!(OP_GROUPS.len(), crate::apidoc::GROUPS.len());
        assert_eq!(check_ops(&["read,change".into(), " land ".into()]).unwrap(), ["read", "change", "land"]);
        assert!(check_ops(&["fly".into()]).is_err() && check_ops(&[]).is_err());
        let c = Caller { ops: Some(vec!["read".into(), "apply".into()]), ..Caller::internal() };
        assert!(c.has_op("grep") && c.has_op("apply") && c.has_op("whoami"));
        assert!(!c.has_op("land") && !c.has_op("token_create"));
        assert!(Caller::internal().has_op("land"));
    }

    #[test]
    fn a_database_without_the_new_columns_is_migrated_and_its_tokens_keep_working() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("db");
        // The schema of 0.2.0, with one token made the way 0.2.0 made it.
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE tokens (id TEXT PRIMARY KEY, hash TEXT NOT NULL, name TEXT NOT NULL,
             admin INTEGER NOT NULL, read TEXT NOT NULL, write TEXT NOT NULL, created INTEGER NOT NULL, revoked INTEGER);",
        )
        .unwrap();
        let tok = "rst_0123456789ab_00112233445566778899aabbccddeeff";
        conn.execute(
            "INSERT INTO tokens (id, hash, name, admin, read, write, created) VALUES (?1, ?2, 'old', 0, '[\"**\"]', '[\"**\"]', 1)",
            params!["0123456789ab", hash(tok)],
        )
        .unwrap();
        drop(conn);
        let a = Auth::open(&db).unwrap();
        let c = a.authenticate(Some(tok)).unwrap();
        assert!(c.name == "old" && c.ops.is_none() && c.expires.is_none() && c.has_op("land"));
        assert_eq!(a.list().unwrap()["tokens"][0]["state"], "active");
        drop(a);
        Auth::open(&db).unwrap(); // opening again adds nothing twice
    }

    #[test]
    fn rotate_keeps_the_grant_and_revokes_the_old_token() {
        let tmp = tempfile::tempdir().unwrap();
        let a = Auth::open(&tmp.path().join("db")).unwrap();
        let grant = Grant {
            read: vec!["**".into()],
            write: vec!["src/**".into()],
            ops: Some(vec!["read".into(), "apply".into()]),
            expires: Some(crate::repo::now() + 1000),
            ..Grant::default()
        };
        let (id, old) = a.create("agent-1", &grant).unwrap();
        let (new_id, new, name) = a.rotate(&id, None).unwrap();
        assert!(name == "agent-1" && new_id != id);
        let err = a.authenticate(Some(&old)).unwrap_err();
        assert!(err.to_string().contains("revoked"), "{err}");
        let c = a.authenticate(Some(&new)).unwrap();
        assert!(c.can_write("src/a.rs") && !c.can_write("b") && c.ops == grant.ops);
        assert!(c.expires.is_some_and(|e| e > crate::repo::now() + 900));
        assert!(a.rotate(&id, None).is_err(), "a revoked token cannot be rotated");
    }
}
