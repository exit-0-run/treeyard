//! One operation table shared by the HTTP API, MCP and the CLI.

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::audit::{self, Record};
use crate::auth::{Caller, Denied, deny};
use crate::config::IndexMode;
use crate::coord::Filter;
use crate::model::{Change, Intent};
use crate::repo::{Edit, Inner, Repo};
use crate::undoes::{Scope, Undo};
use crate::{bisect, history, landing, search, symbols};

fn params<T: DeserializeOwned>(p: Value) -> Result<T> {
    let p = if p.is_null() { json!({}) } else { p };
    serde_json::from_value(p).map_err(|e| anyhow!("bad params: {e}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct At {
    path: Option<String>,
    at: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadP {
    /// The file; leave it out when `files` names several.
    path: Option<String>,
    at: Option<String>,
    /// First line to return (1-based, inclusive).
    start: Option<u32>,
    /// Last line to return (1-based, inclusive).
    end: Option<u32>,
    /// Several line ranges `[start, end]` of `path` in one call (reply `ranges`).
    ranges: Option<Vec<[u32; 2]>>,
    /// Several files in one call, each with its own range(s) (reply `files`).
    files: Option<Vec<ReadFile>>,
    /// Without a range: return only the first whole lines up to this many bytes (`truncated`).
    max_bytes: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadFile {
    path: String,
    start: Option<u32>,
    end: Option<u32>,
    ranges: Option<Vec<[u32; 2]>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grep {
    pattern: String,
    at: Option<String>,
    path: Option<String>,
    max: Option<usize>,
    /// false = scan every file (no trigram index).
    index: Option<bool>,
    /// Lines before and after each match (`before`, `after`), at most 20.
    context: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Blame {
    path: String,
    at: Option<String>,
    start: Option<u32>,
    end: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SymbolsP {
    name: Option<String>,
    prefix: Option<String>,
    kind: Option<String>,
    path: Option<String>,
    at: Option<String>,
    max: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BisectP {
    good: String,
    bad: Option<String>,
    command: Option<String>,
    verify: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditP {
    agent: Option<String>,
    actor: Option<String>,
    change: Option<String>,
    op: Option<String>,
    status: Option<String>,
    path: Option<String>,
    since: Option<i64>,
    until: Option<i64>,
    before: Option<i64>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenCreate {
    name: String,
    #[serde(default)]
    admin: bool,
    read: Option<Vec<String>>,
    #[serde(default)]
    write: Vec<String>,
    /// Seconds from now until the token expires.
    expires_s: Option<i64>,
    /// When the token expires, Unix seconds.
    expires_at: Option<i64>,
    /// Operations and groups the token may call; none: every one.
    ops: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenRotate {
    id: String,
    expires_s: Option<i64>,
    expires_at: Option<i64>,
}

/// The expiry of a token from `expires_s` (from now) or `expires_at` (Unix seconds).
fn expiry(expires_s: Option<i64>, expires_at: Option<i64>) -> Result<Option<i64>> {
    match (expires_s, expires_at) {
        (Some(_), Some(_)) => bail!("give expires_s or expires_at, not both"),
        (Some(s), None) if s <= 0 => bail!("expires_s must be above 0"),
        (Some(s), None) => {
            Ok(Some(crate::repo::now().checked_add(s).ok_or_else(|| anyhow!("expires_s is too large"))?))
        }
        (None, at) => Ok(at),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenId {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Diff {
    change: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Log {
    path: Option<String>,
    limit: Option<usize>,
    at: Option<String>,
    /// Changed-path filter: only changesets touching a path that matches one of these globs.
    #[serde(default)]
    paths: Vec<String>,
    agent: Option<String>,
    since: Option<i64>,
    until: Option<i64>,
    /// true = walk the changesets (no index).
    scan: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    agent: Option<String>,
    /// Required unless `task` is given (the intent is then the task's text).
    #[serde(default)]
    intent: String,
    /// A task of the saved plan: the plan gives the base and the declared paths.
    task: Option<String>,
    model: Option<String>,
    session: Option<String>,
    base: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    symbols: Vec<String>,
    group: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupP {
    group: String,
    change: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declare {
    change: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    symbols: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsP {
    since: Option<u64>,
    change: Option<String>,
    agent: Option<String>,
    #[serde(default)]
    kinds: Vec<String>,
    limit: Option<usize>,
    wait_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviews {
    state: Option<String>,
    change: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewClose {
    id: i64,
    state: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    /// The change to edit; leave it out and give `intent` to open one in the same call.
    change: Option<String>,
    edits: Vec<Edit>,
    message: Option<String>,
    seen: Option<String>,
    /// With no `change`: these open the change as `open_change` would.
    intent: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    session: Option<String>,
    base: Option<String>,
    paths: Option<Vec<String>>,
    symbols: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolve {
    change: String,
    path: String,
    take: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeId {
    change: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LandP {
    change: String,
    /// Land although the change removes lines other agents landed (status `undoes`).
    undo: Option<bool>,
    /// Why the task removes those lines; required with `undo`.
    reason: Option<String>,
    /// With `[coordination] land_test`: the proof that the test passed on this head and main.
    tested: Option<crate::repo::TestedProof>,
    /// On a conflict the drivers left, ask the repository's resolver (`[merge.resolver]`).
    /// `call_as` reads it from the raw parameters: such a land runs outside the repo lock.
    #[allow(dead_code)]
    resolve_conflicts: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeP {
    change: String,
    /// true = each conflict also carries the three whole texts.
    full: Option<bool>,
}

#[derive(Deserialize)]
struct RebaseArgs {
    change: String,
    /// Another open change to stack on (default: main).
    onto: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointP {
    change: String,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreP {
    change: String,
    /// A checkpoint id, a checkpoint number (JSON number or string) or a changeset id.
    to: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachP {
    change: String,
    kind: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Changes {
    state: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Blobs {
    ids: Vec<String>,
    max_bytes: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanStatusP {
    task: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revert {
    changeset: String,
    agent: Option<String>,
}

/// Advice for an agent whose declared intent overlaps open changes.
fn advice(overlaps: &[Value]) -> Value {
    if overlaps.is_empty() {
        return Value::Null;
    }
    let first = overlaps[0]["change"].as_str().unwrap_or_default();
    Value::String(format!(
        "{} open change(s) plan to touch the same code. To avoid a late conflict: wait for them to land \
         (watch events for kind landed), or stack on one with open_change base = {first}, or narrow your paths.",
        overlaps.len()
    ))
}

/// Operations that change state (or run commands); each call writes one audit row.
const AUDITED: &[&str] = &[
    "open_change",
    "declare",
    "apply",
    "resolve",
    "rebase",
    "land",
    "abandon",
    "plan",
    "checkpoint",
    "restore_change",
    "attach",
    "land_one_of",
    "revert",
    "export_change",
    "review_close",
    "queue_run",
    "test_main",
    "bisect",
    "token_create",
    "token_revoke",
    "token_rotate",
    "assign",
    "claim",
    "apply_assigned",
];

/// Runs one operation with full rights (in-process callers: tests, replay, CLI tools).
pub fn call(repo: &Repo, op: &str, p: Value) -> Result<Value> {
    call_as(repo, &Caller::internal(), op, p)
}

/// Runs one operation for `c`: checks its rights, filters what it may not read, and writes
/// the audit row for writes and for every denied call.
pub fn call_as(repo: &Repo, c: &Caller, op: &str, p: Value) -> Result<Value> {
    // The token's operation scope, checked here once for every operation; a refusal is audited.
    if let Err(e) = c.require_op(op) {
        let out = Err(e);
        let _ = repo.with(|r| {
            let rec = record(r, c, op, &p, &out);
            r.audit_add(rec)
        });
        return out;
    }
    // These run (in part) outside the repo lock: a long poll, test runs and index builds must
    // not block other agents.
    match op {
        "events" => {
            let a: EventsP = params(p)?;
            let f = Filter { change: a.change, agent: a.agent, kinds: a.kinds };
            let wait = std::time::Duration::from_millis(a.wait_ms.unwrap_or(0).min(30_000));
            return Ok(repo.events.poll(a.since.unwrap_or(0), &f, a.limit.unwrap_or(200).min(5000), wait));
        }
        "queue_run" | "test_main" | "bisect" => {
            let out = outside(repo, c, op, p.clone());
            let rec = repo.with(|r| Ok(record(r, c, op, &p, &out)));
            if let Ok(rec) = rec {
                let _ = repo.with(|r| r.audit_add(rec));
            }
            return out;
        }
        "land" if p["resolve_conflicts"] == true => {
            let out = land_resolving(repo, c, p.clone());
            let _ = repo.with(|r| {
                let rec = record(r, c, op, &p, &out);
                r.audit_add(rec)
            });
            return out;
        }
        "token_create" | "token_list" | "token_revoke" | "token_rotate" => return token_op(repo, c, op, p),
        "grep" | "symbols" => prepare(repo, op, &p)?,
        "plan" => {
            c.require_read_all("plan")?;
            crate::plan::prepare(repo)?;
        }
        _ => {}
    }
    repo.with(|r| {
        let out = dispatch(r, c, op, p.clone());
        if AUDITED.contains(&op) || out.as_ref().is_err_and(|e| e.downcast_ref::<Denied>().is_some()) {
            let rec = record(r, c, op, &p, &out);
            if let Err(e) = r.audit_add(rec) {
                eprintln!("treeyard: audit write failed for {op}: {e:#}");
            }
        }
        out
    })
}

/// The owner's `undo` and `reason` of a land: the reason when `undo` is set.
fn undo_reason(a: &LandP) -> Result<Option<String>> {
    let reason = a.reason.as_deref().map(str::trim).filter(|s| !s.is_empty());
    match (a.undo.unwrap_or(false), reason) {
        (true, Some(r)) => Ok(Some(r.to_string())),
        (true, None) => {
            bail!("land with undo = true needs a non-empty reason: why your task removes the other agents' lines")
        }
        (false, Some(_)) => bail!("reason goes with undo = true"),
        (false, None) => Ok(None),
    }
}

/// `land` with `resolve_conflicts`: the resolver and its verification run outside the repo lock.
fn land_resolving(repo: &Repo, c: &Caller, p: Value) -> Result<Value> {
    let a: LandP = params(p)?;
    let reason = undo_reason(&a)?;
    let ch = repo.with(|r| {
        let ch = owned(r, c, &a.change)?;
        check_writes(r, c, &ch)?;
        Ok(ch)
    })?;
    // Who asks: the token's name; on a server without tokens, the change's agent.
    let actor = if c.token.is_some() { c.name.clone() } else { ch.agent };
    let mut v = crate::resolver::land(repo, &a.change, &actor, reason, a.tested)?;
    crate::undoes::filter(&mut v, &|p| c.can_read(p));
    Ok(v)
}

fn outside(repo: &Repo, c: &Caller, op: &str, p: Value) -> Result<Value> {
    match op {
        "queue_run" => {
            c.require_admin("queue_run")?;
            landing::queue_step(repo)
        }
        "test_main" => {
            c.require_admin("test_main")?;
            landing::optimistic_step(repo)
        }
        _ => {
            c.require_read_all("bisect")?;
            if !c.writes_any() {
                return Err(deny("bisect runs commands on the server: it needs a token that may write"));
            }
            let a: BisectP = params(p)?;
            let args = bisect::Args { good: a.good, bad: a.bad, command: a.command, verify: a.verify.unwrap_or(true) };
            bisect::run(repo, &args)
        }
    }
}

/// Builds missing derived data (trigrams, symbols) for the query in chunks, outside the lock.
fn prepare(repo: &Repo, op: &str, p: &Value) -> Result<()> {
    let at = p.get("at").and_then(Value::as_str).map(str::to_string);
    let (mode, main, cs) = repo.with(|r| {
        let mode = if op == "grep" { r.cfg.index.search } else { r.cfg.index.symbols };
        Ok((mode, r.main()?, r.resolve_at(at.as_deref()).ok()))
    })?;
    if op == "grep" {
        if mode != IndexMode::Off && p.get("index").and_then(Value::as_bool) != Some(false) {
            search::prepare(repo, &main)?;
            search::build_index(repo, &main)?;
        }
    } else if let Some(cs) = cs {
        symbols::prepare(repo, &cs)?;
    }
    Ok(())
}

/// Files one `read` takes with `files`.
const MAX_READ_FILES: usize = 20;

/// One file of a `read`: the whole file (up to `max_bytes`), one range, or several (`ranges`).
fn read_file(r: &mut Inner, c: &Caller, f: &ReadFile, at: Option<&str>, max_bytes: Option<usize>) -> Result<Value> {
    c.require_read(&f.path)?;
    let Some(ranges) = &f.ranges else {
        let range = (f.start.is_some() || f.end.is_some()).then_some((f.start, f.end));
        return r.read_max(&f.path, at, range, max_bytes);
    };
    if f.start.is_some() || f.end.is_some() {
        bail!("give start and end, or ranges, not both");
    }
    if ranges.is_empty() {
        bail!("ranges needs at least one [start, end]");
    }
    let mut v = Value::Null;
    let mut parts = Vec::new();
    for [s, e] in ranges {
        let mut one = r.read_max(&f.path, at, Some((Some(*s), Some(*e))), None)?;
        let m = one.as_object_mut().ok_or_else(|| anyhow!("a read reply is an object"))?;
        parts.push(json!({"lines": m.remove("lines"), "content": m.remove("content")}));
        v = one;
    }
    v["ranges"] = Value::Array(parts);
    Ok(v)
}

/// The change `id`, which a restricted token may only touch when it owns it.
fn owned(r: &Inner, c: &Caller, id: &str) -> Result<Change> {
    let ch = r.change(id)?;
    if c.restricted() && ch.agent != c.name {
        return Err(deny(format!("change {id} belongs to {}, not to token {}", ch.agent, c.name)));
    }
    Ok(ch)
}

/// The agent name of a new change: a restricted token always acts as itself.
fn agent_for(c: &Caller, given: Option<String>) -> Result<String> {
    if c.restricted() {
        return match given {
            Some(a) if a != c.name => Err(deny(format!("token {} may not act as agent {a}", c.name))),
            _ => Ok(c.name.clone()),
        };
    }
    match given {
        Some(a) => Ok(a),
        None if c.token.is_some() => Ok(c.name.clone()),
        None => bail!("agent is required"),
    }
}

fn check_writes(r: &Inner, c: &Caller, ch: &Change) -> Result<()> {
    if c.writes_all() {
        return Ok(());
    }
    if !c.writes_any() {
        return Err(deny(format!("token {} is read-only", c.name)));
    }
    for p in r.own_changes(ch)?.keys() {
        c.require_write(p)?;
    }
    Ok(())
}

/// Removes array items whose `key` names a path `c` may not read.
fn keep_readable(v: &mut Value, key: &str, c: &Caller, field: &str) {
    if c.reads_all() {
        return;
    }
    if let Some(a) = v.get_mut(key).and_then(Value::as_array_mut) {
        a.retain(|x| x.get(field).or(Some(x)).and_then(Value::as_str).is_some_and(|p| c.can_read(p)));
    }
}

fn filter_change(v: &mut Value, c: &Caller) {
    keep_readable(v, "paths", c, "");
    keep_readable(v, "conflicts", c, "path");
}

// ---- shared directories (src/hunks.rs) --------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareFile {
    path: String,
    content: Option<String>,
    delete: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assign {
    share: String,
    base: Option<String>,
    changes: Option<Vec<String>>,
    #[serde(default)]
    files: Vec<ShareFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    share: Option<String>,
    change: String,
    hunks: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyAssigned {
    share: Option<String>,
    change: String,
}

/// `assign`, `claim`, `apply_assigned`: hunk ownership in a directory that agents share.
fn share_op(r: &mut Inner, c: &Caller, op: &str, p: Value) -> Result<Value> {
    if !c.writes_any() {
        return Err(deny(format!("token {} is read-only", c.name)));
    }
    match op {
        "assign" => {
            let a: Assign = params(p)?;
            let mut files = std::collections::BTreeMap::new();
            for f in a.files {
                c.require_write(&f.path)?;
                let text = match (f.content, f.delete) {
                    (Some(t), None | Some(false)) => Some(t),
                    (None, Some(true)) => None,
                    _ => bail!("file {}: give content or delete: true", f.path),
                };
                files.insert(f.path, text);
            }
            r.assign(&a.share, a.base.as_deref(), a.changes, files)
        }
        "claim" => {
            let a: Claim = params(p)?;
            owned(r, c, &a.change)?;
            r.claim(a.share.as_deref(), &a.change, &a.hunks)
        }
        _ => {
            let a: ApplyAssigned = params(p)?;
            owned(r, c, &a.change)?;
            r.apply_assigned(a.share.as_deref(), &a.change, &|path| c.require_write(path))
        }
    }
}

fn dispatch(r: &mut Inner, c: &Caller, op: &str, p: Value) -> Result<Value> {
    match op {
        "status" => r.status(),
        "whoami" => Ok(json!({
            "name": c.name, "token": c.token, "admin": c.admin, "read": c.read.patterns, "write": c.write.patterns,
            "ops": c.ops, "expires": c.expires,
        })),
        "read" => {
            let a: ReadP = params(p)?;
            let at = a.at.as_deref();
            match (a.path, a.files) {
                (Some(path), None) => {
                    let f = ReadFile { path, start: a.start, end: a.end, ranges: a.ranges };
                    read_file(r, c, &f, at, a.max_bytes)
                }
                (None, Some(files)) => {
                    if a.start.is_some() || a.end.is_some() || a.ranges.is_some() {
                        bail!("with files, give start, end or ranges per file");
                    }
                    if files.is_empty() || files.len() > MAX_READ_FILES {
                        bail!("files takes 1 to {MAX_READ_FILES} files, not {}", files.len());
                    }
                    // Files without a range share the byte budget.
                    let whole = files.iter().filter(|f| f.start.is_none() && f.end.is_none() && f.ranges.is_none());
                    let max = a.max_bytes.map(|m| (m / whole.count().max(1)).max(1));
                    let mut out = Vec::new();
                    for f in &files {
                        // One missing file does not cost the others.
                        out.push(match read_file(r, c, f, at, max) {
                            Ok(v) => v,
                            Err(e) if e.downcast_ref::<Denied>().is_some() => return Err(e),
                            Err(e) => json!({"path": f.path, "error": format!("{e:#}")}),
                        });
                    }
                    Ok(json!({"files": out}))
                }
                (Some(_), Some(_)) => bail!("read takes path or files, not both"),
                (None, None) => bail!("read needs path (one file) or files (several)"),
            }
        }
        "list" => {
            let a: At = params(p)?;
            let dir = a.path.as_deref().unwrap_or("");
            let mut v = r.list(dir, a.at.as_deref())?;
            if !c.reads_all() {
                let m = r.manifest(v["at"].as_str().unwrap_or_default())?;
                let d = dir.trim_matches('/');
                let full = |n: &str| if d.is_empty() { n.to_string() } else { format!("{d}/{n}") };
                if let Some(a) = v["entries"].as_array_mut() {
                    a.retain(|e| {
                        let p = full(e["name"].as_str().unwrap_or_default());
                        if e["kind"] == "dir" {
                            let pre = format!("{p}/");
                            m.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre)).any(|(k, _)| c.can_read(k))
                        } else {
                            c.can_read(&p)
                        }
                    });
                }
            }
            Ok(v)
        }
        "tree" => {
            let a: At = params(p)?;
            let mut v = r.tree(a.at.as_deref())?;
            if !c.reads_all()
                && let Some(rows) = v["entries"].as_array_mut()
            {
                rows.retain(|e| e[0].as_str().is_some_and(|p| c.can_read(p)));
                v["files"] = json!(rows.len());
            }
            Ok(v)
        }
        "blobs" => {
            let a: Blobs = params(p)?;
            if !c.reads_all() {
                let main = r.main()?;
                let m = r.manifest(&main)?;
                let ok: std::collections::HashSet<&String> =
                    m.iter().filter(|(p, _)| c.can_read(p)).map(|(_, e)| &e.blob).collect();
                if let Some(id) = a.ids.iter().find(|i| !ok.contains(i)) {
                    return Err(deny(format!("blob {id} is not at a path token {} may read", c.name)));
                }
            }
            r.blobs(&a.ids, a.max_bytes.unwrap_or(16 << 20).min(64 << 20))
        }
        "grep" => {
            let a: Grep = params(p)?;
            let allow = |p: &str| c.can_read(p);
            let max = a.max.unwrap_or(100);
            let mut v = if a.index == Some(false) || r.cfg.index.search == IndexMode::Off {
                r.grep_scan(&a.pattern, a.at.as_deref(), a.path.as_deref(), max, &allow)?
            } else {
                r.grep_indexed(&a.pattern, a.at.as_deref(), a.path.as_deref(), max, &allow)?
            };
            r.grep_context(&mut v, a.context.unwrap_or(0).min(20))?;
            // Only for a caller that may read every path: the note must not tell a restricted
            // token which paths exist.
            if let Some(path) = a.path.as_deref()
                && c.reads_all()
                && v["matches"].as_array().is_some_and(Vec::is_empty)
                && !search::names_path(&r.manifest(v["at"].as_str().unwrap_or_default())?, path)
            {
                v["note"] = json!(format!(
                    "no file or directory {path} at this revision; grep without path searches all files"
                ));
            }
            Ok(v)
        }
        "symbols" => {
            let a: SymbolsP = params(p)?;
            let q = symbols::SymbolQuery {
                name: a.name,
                prefix: a.prefix,
                kind: a.kind,
                path: a.path,
                max: a.max.unwrap_or(200).min(10_000),
            };
            r.symbols(a.at.as_deref(), &q, &|p: &str| c.can_read(p))
        }
        "outline" => {
            let a: At = params(p)?;
            let path = a.path.ok_or_else(|| anyhow!("outline needs path"))?;
            c.require_read(&path)?;
            r.outline(&path, a.at.as_deref())
        }
        "blame" => {
            let a: Blame = params(p)?;
            c.require_read(&a.path)?;
            let range = match (a.start, a.end) {
                (None, None) => None,
                (s, e) => Some((s.unwrap_or(1), e.unwrap_or(u32::MAX))),
            };
            r.blame(&a.path, a.at.as_deref(), range)
        }
        "diff" => {
            let a: Diff = params(p)?;
            let (from, to) = match (a.change, a.from) {
                (Some(ch), None) => {
                    let ch = r.change(&ch)?;
                    (ch.base, ch.head)
                }
                (None, Some(from)) => (r.resolve_at(Some(&from))?, r.resolve_at(a.to.as_deref())?),
                _ => bail!("diff needs either change, or from (and optionally to)"),
            };
            let mut v = r.diff(&from, &to)?;
            keep_readable(&mut v, "files", c, "path");
            Ok(v)
        }
        "log" => {
            let a: Log = params(p)?;
            let q = history::Query {
                path: a.path,
                globs: a.paths,
                agent: a.agent,
                since: a.since,
                until: a.until,
                limit: a.limit.unwrap_or(20).min(10_000),
                scan: a.scan.unwrap_or(false),
            };
            let mut v = r.history(a.at.as_deref(), &q)?;
            if !c.reads_all()
                && let Some(es) = v["entries"].as_array_mut()
            {
                for e in es.iter_mut() {
                    keep_readable(e, "paths", c, "");
                }
                es.retain(|e| e["paths"].as_array().is_some_and(|p| !p.is_empty()));
            }
            // A change that landed with `undo` (removed other agents' landed lines) says so.
            if let Some(es) = v["entries"].as_array_mut() {
                let ids: std::collections::HashSet<String> =
                    es.iter().filter_map(|e| e["change"].as_str().map(str::to_string)).collect();
                let undid = r.undid_of(&ids)?;
                for e in es.iter_mut() {
                    if let Some(u) = e["change"].as_str().and_then(|c| undid.get(c)) {
                        e["undid"] = u.clone();
                    }
                }
            }
            Ok(v)
        }
        "audit" => {
            if !c.admin {
                c.require_read_all("audit")?;
            }
            let a: AuditP = params(p)?;
            r.audit_query(&audit::Query {
                agent: a.agent,
                actor: a.actor,
                change: a.change,
                op: a.op,
                status: a.status,
                path: a.path,
                since: a.since,
                until: a.until,
                before: a.before,
                limit: a.limit.unwrap_or(100),
            })
        }
        "open_change" => {
            let a: Open = params(p)?;
            if !c.writes_any() {
                return Err(deny(format!("token {} is read-only", c.name)));
            }
            let agent = agent_for(c, a.agent)?;
            let mut declared = Intent { paths: a.paths, symbols: a.symbols };
            if let Some(g) = &a.group {
                crate::repo::check_group(g)?;
            }
            let (mut intent, mut base, mut built_on) = (a.intent, a.base, None);
            if let Some(id) = &a.task {
                if base.is_some() {
                    bail!("open_change takes task or base, not both: the plan gives the base of a task");
                }
                let (task, start) = r.plan_start(id)?;
                match start {
                    Err(waiting_for) => {
                        return Ok(json!({
                            "status": "wait", "task": id, "waiting_for": waiting_for,
                            "advice": format!(
                                "Not started: by the plan, task {id} comes after {}. Nothing was opened. Call again \
                                 when it has landed (plan_status says ready), or once it has sent edits (you then build on its change).",
                                waiting_for.join(", ")
                            ),
                        }));
                    }
                    Ok(b) => {
                        built_on = b.clone();
                        base = b;
                    }
                }
                if intent.trim().is_empty() {
                    intent = task.text.chars().take(200).collect();
                }
                if declared.is_empty() {
                    declared.paths = task.files.iter().filter(|g| g.kind == "source").map(|g| g.path.clone()).collect();
                }
            }
            let mut ch = r.open_change_with(&agent, &intent, a.model, a.session, base.as_deref(), declared)?;
            if let Some(g) = &a.group {
                ch = r.set_group(&ch.id, g)?;
            }
            if let Some(id) = a.task {
                ch.task = Some(id);
                r.store.put_change(&ch)?;
            }
            let mut overlaps = r.intent_overlaps(&ch)?;
            // The change it builds on is no surprise.
            overlaps.retain(|o| built_on.as_deref().is_none_or(|b| o["change"] != b));
            let mut v = r.change_view(&ch)?;
            v["advice"] = advice(&overlaps);
            v["overlaps"] = Value::Array(overlaps);
            if let Some(b) = built_on {
                let other = r.change(&b)?;
                v["built_on"] = json!({
                    "change": b, "agent": other.agent, "task": other.task,
                    "note": "Your change starts from this open change, not from main: you see its edits so far. \
                             land answers waiting until it has landed, then rebases yours onto main.",
                });
            }
            Ok(v)
        }
        "declare" => {
            let a: Declare = params(p)?;
            owned(r, c, &a.change)?;
            let ch = r.declare(&a.change, Intent { paths: a.paths, symbols: a.symbols })?;
            let overlaps = r.intent_overlaps(&ch)?;
            let mut v = r.change_view(&ch)?;
            v["advice"] = advice(&overlaps);
            v["overlaps"] = Value::Array(overlaps);
            Ok(v)
        }
        "apply" => {
            let a: Apply = params(p)?;
            for e in &a.edits {
                c.require_write(&e.path)?;
            }
            let opening = [a.agent.is_some(), a.model.is_some(), a.session.is_some(), a.base.is_some()]
                .into_iter()
                .chain([a.paths.is_some(), a.symbols.is_some()])
                .any(|x| x);
            // `apply` without `change` opens one first: one call instead of `open_change` + `apply`.
            let (id, opened) = match (a.change, a.intent) {
                (Some(id), None) => {
                    if opening {
                        bail!("agent, model, session, base, paths and symbols go with intent (apply without change)");
                    }
                    owned(r, c, &id)?;
                    (id, None)
                }
                (None, Some(intent)) => {
                    if !c.writes_any() {
                        return Err(deny(format!("token {} is read-only", c.name)));
                    }
                    let agent = agent_for(c, a.agent)?;
                    let declared =
                        Intent { paths: a.paths.unwrap_or_default(), symbols: a.symbols.unwrap_or_default() };
                    let ch = r.open_change_with(&agent, &intent, a.model, a.session, a.base.as_deref(), declared)?;
                    let overlaps = r.intent_overlaps(&ch)?;
                    (ch.id, Some(overlaps))
                }
                (Some(_), Some(_)) => bail!("apply takes change or intent, not both (intent opens a new change)"),
                (None, None) => bail!("apply needs change (your change id) or intent (opens a change for these edits)"),
            };
            let ch = match r.apply_seen(&id, &a.edits, a.message, a.seen.as_deref()) {
                Ok(ch) => ch,
                Err(e) if opened.is_some() => {
                    // Nothing half done: the change opened for this call goes away with the error.
                    r.abandon(&id)?;
                    return Err(e.context(
                        "nothing applied (the change opened for this call was abandoned); fix the edits and call apply with intent again",
                    ));
                }
                Err(e) => return Err(e),
            };
            let mut v = r.change_view(&ch)?;
            let mut overlaps = r.overlaps(&ch)?;
            if let Some(declared) = opened {
                v["advice"] = advice(&declared);
                overlaps.retain(|o| !declared.iter().any(|d| d["change"] == o["change"]));
                overlaps.splice(0..0, declared);
            }
            v["overlaps"] = Value::Array(overlaps);
            v["collisions"] = Value::Array(r.collisions(&ch)?);
            r.undoes(&ch, Scope::New)?.put(&mut v, &|p| c.can_read(p));
            filter_change(&mut v, c);
            Ok(v)
        }
        "resolve" => {
            let a: Resolve = params(p)?;
            owned(r, c, &a.change)?;
            c.require_write(&a.path)?;
            let ch = r.resolve(&a.change, &a.path, &a.take)?;
            let mut v = r.change_view(&ch)?;
            r.undoes(&ch, Scope::New)?.put(&mut v, &|p| c.can_read(p));
            filter_change(&mut v, c);
            Ok(v)
        }
        "rebase" => {
            let a: RebaseArgs = params(p)?;
            owned(r, c, &a.change)?;
            let ch = r.rebase_to(&a.change, a.onto.as_deref())?;
            let mut v = r.change_view(&ch)?;
            filter_change(&mut v, c);
            Ok(v)
        }
        "land" => {
            let a: LandP = params(p)?;
            let reason = undo_reason(&a)?;
            let undo = reason.as_deref().map_or(Undo::Hold, Undo::Yes);
            let ch = owned(r, c, &a.change)?;
            check_writes(r, c, &ch)?;
            let mut v = r.land_gated(&a.change, undo, a.tested)?;
            // `undoes` of a land (held, landed or queued) carries every path; keep the readable ones.
            crate::undoes::filter(&mut v, &|p| c.can_read(p));
            Ok(v)
        }
        "abandon" => {
            let a: ChangeId = params(p)?;
            owned(r, c, &a.change)?;
            let ch = r.abandon(&a.change)?;
            r.change_view(&ch)
        }
        "checkpoint" => {
            let a: CheckpointP = params(p)?;
            owned(r, c, &a.change)?;
            r.checkpoint(&a.change, a.label)
        }
        "checkpoints" => {
            let a: ChangeId = params(p)?;
            let mut v = r.checkpoints(&a.change)?;
            if !c.reads_all()
                && let Some(cps) = v["checkpoints"].as_array_mut()
            {
                for cp in cps {
                    keep_readable(cp, "paths", c, "");
                }
            }
            Ok(v)
        }
        "restore_change" => {
            let a: RestoreP = params(p)?;
            let ch = owned(r, c, &a.change)?;
            check_writes(r, c, &ch)?;
            let to = match &a.to {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => bail!("to must be a checkpoint id, a checkpoint number or a changeset id"),
            };
            let mut v = r.restore_change(&a.change, &to)?;
            filter_change(&mut v["change"], c);
            Ok(v)
        }
        "group" => {
            let a: GroupP = params(p)?;
            if a.change.is_some() {
                bail!("group takes only group");
            }
            r.group_view(&a.group)
        }
        "land_one_of" => {
            let a: GroupP = params(p)?;
            let id = a.change.ok_or_else(|| anyhow!("land_one_of needs change"))?;
            let ch = owned(r, c, &id)?;
            check_writes(r, c, &ch)?;
            // The siblings get abandoned: a restricted token must own them too.
            for other in r.store.group(&a.group)? {
                if other.state == crate::model::ChangeState::Open {
                    owned(r, c, &other.id)?;
                }
            }
            let mut v = r.land_one_of(&a.group, &id)?;
            crate::undoes::filter(&mut v["land"], &|p| c.can_read(p));
            Ok(v)
        }
        "attach" => {
            let a: AttachP = params(p)?;
            owned(r, c, &a.change)?;
            r.attach(&a.change, &a.kind, &a.text)
        }
        "attachments" => {
            let a: ChangeId = params(p)?;
            if !c.reads_all() {
                owned(r, c, &a.change)?;
            }
            r.attachments(&a.change)
        }
        "land_status" => {
            let a: ChangeId = params(p)?;
            r.land_status(&a.change)
        }
        "change" => {
            let a: ChangeP = params(p)?;
            let ch = r.change(&a.change)?;
            let mut v = r.change_view_with(&ch, a.full.unwrap_or(false))?;
            v["overlaps"] = Value::Array(r.overlaps(&ch)?);
            v["collisions"] = Value::Array(r.collisions(&ch)?);
            v["reviews"] = r.reviews_view(Some("open"), Some(&ch.id))?["reviews"].take();
            if let Some(mut b) = r.behind_main(&ch)? {
                keep_readable(&mut b, "paths", c, "");
                v["behind_main"] = b;
            }
            r.undoes(&ch, Scope::All)?.put(&mut v, &|p| c.can_read(p));
            if let Some(cmd) = &r.cfg.coordination.land_test {
                let timeout = r.cfg.coordination.land_test_timeout_s.unwrap_or(crate::config::LAND_TEST_TIMEOUT_S);
                v["land_test"] = json!({"command": cmd, "timeout_s": timeout});
            }
            filter_change(&mut v, c);
            Ok(v)
        }
        "reviews" => {
            let a: Reviews = params(p)?;
            r.reviews_view(Some(a.state.as_deref().unwrap_or("open")).filter(|s| *s != "all"), a.change.as_deref())
        }
        "review_close" => {
            let a: ReviewClose = params(p)?;
            if c.restricted() {
                let owner = r.store.reviews(None)?.into_iter().find(|x| x.0 == a.id).map(|x| x.1);
                match owner {
                    Some(ch) => drop(owned(r, c, &ch)?),
                    None => bail!("no review {}", a.id),
                }
            }
            let state = a.state.unwrap_or_else(|| "done".into());
            if !["done", "dismissed"].contains(&state.as_str()) {
                bail!("state must be done or dismissed");
            }
            if !r.store.close_review(a.id, &state)? {
                bail!("no review {}", a.id);
            }
            Ok(json!({"id": a.id, "state": state}))
        }
        "queue" => r.queue_view(),
        "plan" => {
            let a: crate::plan::MakeP = params(p)?;
            let save = a.save.unwrap_or(false);
            if save && !c.writes_any() {
                return Err(deny(format!("token {} is read-only: it cannot save a plan", c.name)));
            }
            let plan = r.plan_make(a, &|p| c.can_read(p))?;
            if save {
                r.plan_save(&plan)?;
            }
            let mut v = serde_json::to_value(&plan)?;
            v["saved"] = json!(save);
            v["after_json"] = plan.after_json();
            Ok(v)
        }
        "plan_status" => {
            let a: PlanStatusP = params(p)?;
            r.plan_status(a.task.as_deref(), &|p| c.can_read(p))
        }
        "config" => {
            c.require_admin("config")?;
            Ok(json!({"config": r.cfg}))
        }
        "changes" => {
            let a: Changes = params(p)?;
            let list = r.store.changes(Some(a.state.as_deref().unwrap_or("open")))?;
            let mut views = list.iter().map(|ch| r.change_view(ch)).collect::<Result<Vec<_>>>()?;
            for v in &mut views {
                filter_change(v, c);
            }
            Ok(json!({"changes": views}))
        }
        "revert" => {
            let a: Revert = params(p)?;
            let agent = agent_for(c, a.agent)?;
            let target = r.resolve_at(Some(&a.changeset))?;
            if !c.writes_all() {
                for path in r.changeset(&target)?.changes.keys() {
                    c.require_write(path)?;
                }
            }
            r.revert(&target, &agent)
        }
        "export_change" => {
            let a: ChangeId = params(p)?;
            r.export_change(&a.change)
        }
        "assign" | "claim" | "apply_assigned" => share_op(r, c, op, p),
        "tools" => Ok(json!({"tools": tools()})),
        "token_create" | "token_list" | "token_revoke" | "token_rotate" => {
            c.require_admin(op)?;
            Err(anyhow!("internal: {op} is handled by the auth store"))
        }
        _ => bail!("unknown operation {op:?}; see the tools operation for the list"),
    }
}

/// Token operations: admin only, on the auth store (`Repo::auth`), audited like writes.
pub fn token_op(repo: &Repo, c: &Caller, op: &str, p: Value) -> Result<Value> {
    let out = (|| -> Result<Value> {
        c.require_admin(op)?;
        match op {
            "token_create" => {
                let a: TokenCreate = params(p.clone())?;
                let read = a.read.unwrap_or_else(|| vec!["**".into()]);
                let grant = crate::auth::Grant {
                    admin: a.admin,
                    read,
                    write: a.write,
                    expires: expiry(a.expires_s, a.expires_at)?,
                    ops: a.ops,
                };
                let (id, token) = repo.auth.create(&a.name, &grant)?;
                Ok(json!({"id": id, "name": a.name, "admin": grant.admin, "read": grant.read, "write": grant.write,
                    "expires": grant.expires, "ops": grant.ops, "token": token,
                    "note": "shown once: the server keeps only a hash"}))
            }
            "token_list" => repo.auth.list(),
            "token_rotate" => {
                let a: TokenRotate = params(p.clone())?;
                let (id, token, name) = repo.auth.rotate(&a.id, expiry(a.expires_s, a.expires_at)?)?;
                Ok(json!({"id": id, "name": name, "replaces": a.id, "token": token,
                    "note": "shown once: the server keeps only a hash; the old token is revoked"}))
            }
            _ => {
                let a: TokenId = params(p.clone())?;
                if !repo.auth.revoke(&a.id)? {
                    bail!("no active token {}", a.id);
                }
                Ok(json!({"id": a.id, "revoked": true}))
            }
        }
    })();
    if op != "token_list" || out.as_ref().is_err_and(|e| e.downcast_ref::<Denied>().is_some()) {
        let _ = repo.with(|r| {
            let mut rec = record(r, c, op, &p, &out);
            if let Ok(v) = &out {
                // Never the secret: only id and name.
                rec.detail =
                    Some(format!("token {} ({})", v["id"].as_str().unwrap_or(""), v["name"].as_str().unwrap_or("")));
            }
            r.audit_add(rec)
        });
    }
    out
}

/// The audit row of one call.
pub fn record(r: &mut Inner, c: &Caller, op: &str, p: &Value, out: &Result<Value>) -> Record {
    let mut rec = Record { actor: c.name.clone(), token: c.token.clone(), op: op.to_string(), ..Record::default() };
    match out {
        Ok(v) => {
            rec.status = v["status"].as_str().unwrap_or("ok").to_string();
            // A land with the owner's yes over other agents' landed lines: who, whose, why.
            if let Some(u) = v.get("undid").filter(|u| u.is_object()) {
                let whose: Vec<String> = u["undoes"]
                    .as_array()
                    .map(|a| {
                        let mut w: Vec<String> = Vec::new();
                        for e in a {
                            let x = format!(
                                "{} ({})",
                                e["agent"].as_str().unwrap_or("?"),
                                e["change"].as_str().unwrap_or("?")
                            );
                            if !w.contains(&x) {
                                w.push(x);
                            }
                        }
                        w
                    })
                    .unwrap_or_default();
                let msg = format!(
                    "undid: {} removed landed lines of {}; reason: {}",
                    u["by"].as_str().unwrap_or("?"),
                    whose.join(", "),
                    u["reason"].as_str().unwrap_or("")
                );
                rec.detail = Some(msg.chars().take(500).collect());
            }
            // A land the conflict resolver took part in: its name and what became of its answer.
            if let Some(res) = v.get("resolution").filter(|x| x.is_object()) {
                let paths: Vec<&str> = v["resolved_paths"]
                    .as_array()
                    .or(v["proposals"].as_array())
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let msg = format!(
                    "resolver {}: {}{}{}; paths: {}",
                    v["resolver"].as_str().or(res["resolver"].as_str()).unwrap_or("(none)"),
                    res["status"].as_str().unwrap_or("?"),
                    if res["verified"] == true { ", verified" } else { "" },
                    res["reason"].as_str().map(|r| format!(" ({r})")).unwrap_or_default(),
                    paths.join(", ")
                );
                let msg = match rec.detail.take() {
                    Some(d) => format!("{d}; {msg}"),
                    None => msg,
                };
                rec.detail = Some(msg.chars().take(500).collect());
            }
        }
        Err(e) => {
            rec.status = if e.downcast_ref::<Denied>().is_some() { "denied" } else { "error" }.to_string();
            let msg = format!("{e:#}");
            rec.detail = Some(msg.chars().take(500).collect());
        }
    }
    let v = out.as_ref().ok();
    let id = p["change"]
        .as_str()
        .or_else(|| {
            v.and_then(|v| if matches!(op, "open_change" | "apply") { v["id"].as_str() } else { v["change"].as_str() })
        })
        .map(str::to_string);
    let ch = id.as_deref().and_then(|i| r.change(i).ok());
    match &ch {
        Some(ch) => {
            rec.change = Some(ch.id.clone());
            rec.agent = Some(ch.agent.clone());
            rec.model = ch.model.clone();
            rec.session = ch.session.clone();
            rec.intent = Some(ch.intent.clone());
        }
        None => {
            rec.change = id;
            rec.agent = p["agent"].as_str().map(str::to_string).or_else(|| c.token.as_ref().map(|_| c.name.clone()));
            rec.model = p["model"].as_str().map(str::to_string);
            rec.session = p["session"].as_str().map(str::to_string);
            rec.intent = p["intent"].as_str().map(str::to_string);
        }
    }
    let strs = |x: &Value| -> Vec<String> {
        x.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    rec.paths = match op {
        "apply" => p["edits"]
            .as_array()
            .map(|a| a.iter().filter_map(|e| e["path"].as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
        "read" if p["files"].is_array() => p["files"]
            .as_array()
            .map(|a| a.iter().filter_map(|f| f["path"].as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
        "resolve" | "read" | "blame" | "outline" => p["path"].as_str().map(|s| vec![s.to_string()]).unwrap_or_default(),
        "open_change" | "declare" => strs(&p["paths"]),
        "revert" => v
            .and_then(|v| v["changeset"].as_str())
            .and_then(|cs| r.changeset(cs).ok())
            .map(|cs| cs.changes.into_keys().collect())
            .unwrap_or_default(),
        _ => ch.as_ref().and_then(|ch| r.own_changes(ch).ok()).map(|m| m.into_keys().collect()).unwrap_or_default(),
    };
    if let Some(v) = v {
        rec.changeset = v["changeset"].as_str().map(str::to_string);
        rec.commit = v["commit"].as_str().map(str::to_string);
        if op == "bisect" {
            rec.changeset = v["first_bad"]["changeset"].as_str().map(str::to_string);
            rec.detail = Some(format!("first bad of {} candidates after {} tests", v["candidates"], v["tests"]));
        }
    }
    rec
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false},
    })
}

/// The operations of the agent tool set (`treeyard mcp --tools agent`), in list order. The
/// stdio bridge adds its own `checkout`. Every other operation still answers a `tools/call`.
pub const AGENT_TOOLS: &[&str] = &[
    "read",
    "grep",
    "symbols",
    "outline",
    "list",
    "open_change",
    "apply",
    "change",
    "diff",
    "rebase",
    "resolve",
    "land",
];

/// The agent tool set: the operations a coding agent needs, with short descriptions and only the
/// parameters agents use (the server takes the others too).
pub fn agent_tools() -> Vec<Value> {
    let at = json!({"type": "string", "description": "main (default) or your change id ch_..."});
    let change = json!({"type": "string", "description": "change id ch_..."});
    let int = json!({"type": "integer", "minimum": 1});
    let ranges = json!({"type": "array", "items": {"type": "array", "items": {"type": "integer", "minimum": 1}, "minItems": 2, "maxItems": 2}});
    let files = json!({"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "start": int, "end": int, "ranges": ranges}, "required": ["path"]}});
    vec![
        tool(
            "read",
            "Read a file of main (at = your change id: your version). start/end (1-based, inclusive) read a range; ranges = several [start, end]; files = several files in one call, each {path, start?, end?, ranges?}. A file over 50 KB without a range returns its first lines, truncated and total_lines.",
            json!({"path": {"type": "string"}, "at": at, "start": int, "end": int, "ranges": ranges, "files": files}),
            &[],
        ),
        tool(
            "grep",
            "Regex search over file contents, per line; context = lines before and after each match.",
            json!({"pattern": {"type": "string"}, "path": {"type": "string", "description": "limit to this file or directory"}, "at": at, "max": {"type": "integer", "description": "default 100"}, "context": {"type": "integer", "minimum": 0, "maximum": 20}}),
            &["pattern"],
        ),
        tool(
            "symbols",
            "Find definitions by exact name or prefix (Rust, Python, Go, JavaScript, TypeScript): path and line range.",
            json!({"name": {"type": "string"}, "prefix": {"type": "string"}, "path": {"type": "string"}, "at": at}),
            &[],
        ),
        tool(
            "outline",
            "Every definition of one file, in line order.",
            json!({"path": {"type": "string"}, "at": at}),
            &["path"],
        ),
        tool(
            "list",
            "List one directory.",
            json!({"path": {"type": "string", "description": "empty for the root"}, "at": at}),
            &[],
        ),
        tool(
            "open_change",
            "Start a change on main (apply with intent also does it). Reply: id, overlaps with other open changes on your paths, advice.",
            json!({"intent": {"type": "string", "description": "what you will do, one line"}, "paths": {"type": "array", "items": {"type": "string"}, "description": "path globs you will edit"}, "symbols": {"type": "array", "items": {"type": "string"}}, "base": {"type": "string", "description": "another change id to stack on (it lands first)"}}),
            &["intent"],
        ),
        tool(
            "apply",
            "Edit files. First call: intent, no change: opens your change (reply id) and writes it to checkout.dir; run the tests there, then land. Later calls: change. Per edit: content, delete: true, or replace {old, new, all?} (old must occur once). Reply: collisions with other open changes; undoes: another agent's lines your edit removes: keep its contributed words and your own edit.",
            json!({"change": {"type": "string", "description": "your change id; none on the first call"}, "intent": {"type": "string", "description": "first call: what you will do, one line"}, "paths": {"type": "array", "items": {"type": "string"}, "description": "first call: path globs you will edit"}, "edits": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}, "delete": {"type": "boolean"}, "replace": {"type": "object", "properties": {"old": {"type": "string"}, "new": {"type": "string"}, "all": {"type": "boolean"}}, "required": ["old", "new"]}, "executable": {"type": "boolean"}}, "required": ["path"]}}, "message": {"type": "string", "description": "commit message; default the intent"}}),
            &["edits"],
        ),
        tool(
            "change",
            "One change: paths, conflicts (regions with line numbers to resolve), collisions, undoes. full = true adds each conflict's whole texts.",
            json!({"change": change, "full": {"type": "boolean"}}),
            &["change"],
        ),
        tool(
            "diff",
            "Unified diff of a change, or from/to two revisions.",
            json!({"change": change, "from": at, "to": at}),
            &[],
        ),
        tool(
            "rebase",
            "Bring main into your change now (land rebases anyway). onto = another open change: stack on it.",
            json!({"change": change, "onto": {"type": "string"}}),
            &["change"],
        ),
        tool(
            "resolve",
            "Settle one conflicted path: take = ours (your side), theirs (main), base, delete, or proposal (the resolver's file in the conflict's proposal).",
            json!({"change": change, "path": {"type": "string"}, "take": {"type": "string", "enum": ["ours", "theirs", "base", "delete", "proposal"]}}),
            &["change", "path", "take"],
        ),
        tool(
            "land",
            "Land your change on main (rebases on the server). Flow: apply with intent, tests in checkout.dir, land. status: landed, conflict (resolve change.conflicts, land again), waiting (stacked parent not landed), queued, already_on_main, undoes (not landed: you remove another agent's landed work, in undoes; put its part back, keep your edit, land again). undo = true with reason only when your task names those lines for removal. resolve_conflicts = true asks the repository's conflict resolver on a conflict: resolved_paths when it landed, else a proposal per conflict.",
            json!({"change": change, "undo": {"type": "boolean", "description": "land although it removes other agents' landed lines"}, "reason": {"type": "string", "description": "required with undo: why your task removes them"}, "resolve_conflicts": {"type": "boolean", "description": "on a conflict, ask the repository's conflict resolver ([merge.resolver]); what it cannot land comes back as proposals"}}),
            &["change"],
        ),
    ]
}

/// MCP tool definitions for every operation.
pub fn tools() -> Vec<Value> {
    let at = json!({"type": "string", "description": "main (default), a change id ch_..., a changeset id or prefix, or a git commit id"});
    let change = json!({"type": "string", "description": "change id, ch_..."});
    let strings = json!({"type": "array", "items": {"type": "string"}, "description": "path globs you will edit, e.g. src/parser/** or Cargo.toml"});
    vec![
        tool("status", "Main changeset and git commit, file count, open changes.", json!({}), &[]),
        tool(
            "read",
            "Read a file without a checkout. Give start and/or end (1-based, inclusive) to read only those lines; symbols, outline or grep give the line numbers. The reply has total_lines, and lines [start, end] for a range; size is the byte size of the whole file, also for a range. ranges reads several ranges of the file (reply ranges: [{lines, content}]); files reads up to 20 files in one call (reply files: one read reply each, or {path, error}).",
            json!({"path": {"type": "string", "description": "the file; leave it out with files"}, "at": at, "start": {"type": "integer", "minimum": 1, "description": "first line to return (1-based); default 1"}, "end": {"type": "integer", "minimum": 1, "description": "last line to return (inclusive); default the last line"}, "ranges": {"type": "array", "items": {"type": "array", "items": {"type": "integer", "minimum": 1}, "minItems": 2, "maxItems": 2}, "description": "several [start, end] ranges of path"}, "files": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "start": {"type": "integer"}, "end": {"type": "integer"}, "ranges": {"type": "array", "items": {"type": "array", "items": {"type": "integer"}}}}, "required": ["path"]}, "description": "several files: each path with its own start, end or ranges"}, "max_bytes": {"type": "integer", "minimum": 1, "description": "without a range: only the first whole lines up to this size (truncated: true), shared by the files without a range; MCP clients get 51200 when they give no range"}}),
            &[],
        ),
        tool(
            "list",
            "List one directory (files and subdirectories).",
            json!({"path": {"type": "string", "description": "directory, empty for the root"}, "at": at}),
            &[],
        ),
        tool(
            "tree",
            "Every file of a revision as [path, mode, blob] rows; a node daemon builds workspaces from it.",
            json!({"at": at}),
            &[],
        ),
        tool(
            "blobs",
            "Blob contents as base64 by id, up to max_bytes (default 16 MiB) per call; ids that did not fit come back in rest.",
            json!({"ids": {"type": "array", "items": {"type": "string"}}, "max_bytes": {"type": "integer"}}),
            &["ids"],
        ),
        tool(
            "grep",
            "Search file contents with a regular expression (per line), server side, through a trigram index.",
            json!({"pattern": {"type": "string"}, "path": {"type": "string", "description": "limit to this file or directory"}, "at": at, "max": {"type": "integer", "description": "max matches, default 100"}, "index": {"type": "boolean", "description": "false = scan every file"}, "context": {"type": "integer", "minimum": 0, "maximum": 20, "description": "lines before and after each match (before, after)"}}),
            &["pattern"],
        ),
        tool(
            "diff",
            "Unified diff of a change (base to head), or between two revisions.",
            json!({"change": change, "from": at, "to": at}),
            &[],
        ),
        tool(
            "log",
            "History of main (or of at), newest first, from the changed-path index. Filters: path (file or directory), paths (globs: only changesets touching a match), agent, since/until (unix seconds).",
            json!({"path": {"type": "string"}, "paths": {"type": "array", "items": {"type": "string"}}, "agent": {"type": "string"}, "since": {"type": "integer"}, "until": {"type": "integer"}, "at": at, "limit": {"type": "integer"}, "scan": {"type": "boolean", "description": "walk changesets instead of the index (for comparison)"}}),
            &[],
        ),
        tool(
            "blame",
            "Who last changed each line of a file: hunks of lines with their origin changeset (agent, model, session, intent) or, before the import, the git commit. Same answer as git blame --first-parent.",
            json!({"path": {"type": "string"}, "at": at, "start": {"type": "integer"}, "end": {"type": "integer"}}),
            &["path"],
        ),
        tool(
            "symbols",
            "Find definitions (functions, methods, types, classes, traits, interfaces, modules, constants) by exact name or prefix in Rust, Python, Go, JavaScript and TypeScript files (tree-sitter index).",
            json!({"name": {"type": "string"}, "prefix": {"type": "string"}, "kind": {"type": "string", "description": "function, method, class, interface, module, type, macro, constant"}, "path": {"type": "string", "description": "limit to this directory or file"}, "at": at, "max": {"type": "integer"}}),
            &[],
        ),
        tool(
            "outline",
            "Every definition in one file, in line order (tree-sitter).",
            json!({"path": {"type": "string"}, "at": at}),
            &["path"],
        ),
        tool(
            "bisect",
            "Find the first bad changeset between good and bad (default main) on the first-parent history: the server runs a test command from treeyard.toml on temporary checkouts. Then call revert on it if you want it gone.",
            json!({"good": at, "bad": at, "command": {"type": "string", "description": "name of a command in [bisect.commands]; default [bisect] test or landing.test"}, "verify": {"type": "boolean", "description": "test good and bad first (default true)"}}),
            &["good"],
        ),
        tool(
            "audit",
            "Audit log, newest first: who (token, agent, model, session, intent) changed what (paths, changeset, commit), when, and denied calls. Filters: agent, actor, change, op, status, path, since, until; page with before.",
            json!({"agent": {"type": "string"}, "actor": {"type": "string"}, "change": change, "op": {"type": "string"}, "status": {"type": "string"}, "path": {"type": "string"}, "since": {"type": "integer"}, "until": {"type": "integer"}, "before": {"type": "integer"}, "limit": {"type": "integer"}}),
            &[],
        ),
        tool(
            "whoami",
            "The caller's token name, admin flag, read/write globs, operation scope (ops) and expiry.",
            json!({}),
            &[],
        ),
        tool(
            "token_create",
            "Admin: create an API token (shown once). A non-admin token acts as agent `name` and may write only paths matching `write`. expires_s or expires_at gives it an end: afterwards it answers 401 token expired. ops limits it to the named operations and groups (read, history, change, best-of-n, checkpoint, inspect, coordination, plan, share, access); any other operation is 403. Without them the token has no expiry and no operation scope.",
            json!({"name": {"type": "string"}, "admin": {"type": "boolean"}, "read": {"type": "array", "items": {"type": "string"}}, "write": {"type": "array", "items": {"type": "string"}}, "expires_s": {"type": "integer", "description": "seconds from now"}, "expires_at": {"type": "integer", "description": "Unix seconds"}, "ops": {"type": "array", "items": {"type": "string"}, "description": "operation names and groups"}}),
            &["name"],
        ),
        tool(
            "token_list",
            "Admin: list tokens (no secrets): expires, ops and state (active, expired, revoked).",
            json!({}),
            &[],
        ),
        tool(
            "token_rotate",
            "Admin: replace a token. The new one has the same name, globs and ops; the old one is revoked in the same step. Its expiry is expires_s or expires_at when given, else the old token's lifetime again from now. The new secret is shown once.",
            json!({"id": {"type": "string"}, "expires_s": {"type": "integer"}, "expires_at": {"type": "integer"}}),
            &["id"],
        ),
        tool("token_revoke", "Admin: revoke a token by id.", json!({"id": {"type": "string"}}), &["id"]),
        tool(
            "open_change",
            "Start a change on top of main (no branch). Declare the paths and symbols you plan to touch: the reply lists open changes that overlap them, with advice. Edit with apply, then land.",
            json!({"agent": {"type": "string", "description": "leave it out when the MCP bridge names you (treeyard mcp --agent); a value here replaces that name"}, "intent": {"type": "string", "description": "what you are about to do, in one line"}, "model": {"type": "string"}, "session": {"type": "string"}, "base": {"type": "string", "description": "main (default) or another revision; a change id ch_... stacks on that change, which then lands first"}, "paths": strings.clone(), "symbols": {"type": "array", "items": {"type": "string"}, "description": "function, type or class names you will change; name or path#name"}, "group": {"type": "string", "description": "best-of-N: changes that try the same task share a group name; land_one_of lands one and abandons the rest"}, "task": {"type": "string", "description": "a task id of the saved plan (plan with save): intent and paths default to the task's, the base is main when the tasks before it have landed or the open change of the one that has not (reply built_on); otherwise the reply is status wait with waiting_for and nothing is opened"}}),
            &[],
        ),
        tool(
            "declare",
            "Replace the paths and symbols a change plans to touch; returns overlaps with other open changes.",
            json!({"change": change, "paths": strings.clone(), "symbols": {"type": "array", "items": {"type": "string"}}}),
            &["change"],
        ),
        tool(
            "events",
            "Coordination events after seq `since`: opened, intent_overlap, collision, conflict, rebased, landed, review, queued, rejected, test_failed, reverted. Long-poll with wait_ms (max 30000). Pass the reply's next as since. Also GET /api/events (server-sent events).",
            json!({"since": {"type": "integer"}, "change": change, "agent": {"type": "string"}, "kinds": {"type": "array", "items": {"type": "string"}}, "limit": {"type": "integer"}, "wait_ms": {"type": "integer"}}),
            &[],
        ),
        tool(
            "reviews",
            "Review tasks: edits a rebase made vanish (absorbed_edit), changes already on main, failed tests, bisect reverts.",
            json!({"state": {"type": "string", "enum": ["open", "done", "dismissed", "all"]}, "change": change}),
            &[],
        ),
        tool(
            "review_close",
            "Close a review task.",
            json!({"id": {"type": "integer"}, "state": {"type": "string", "enum": ["done", "dismissed"]}}),
            &["id"],
        ),
        tool("queue", "The landing queue (landing mode queue).", json!({}), &[]),
        tool(
            "queue_run",
            "Run one queue step now: test the next batch together, bisect a failing batch, land what passed.",
            json!({}),
            &[],
        ),
        tool(
            "test_main",
            "Optimistic mode: test main now; on failure bisect since the last green main and revert the culprit.",
            json!({}),
            &[],
        ),
        tool("config", "The repo settings in effect (treeyard.toml).", json!({}), &[]),
        tool(
            "plan",
            "Plan a list of tasks before agents start: which can run at once and which must come one after another. Per task the files it will probably touch are guessed from its words (file names, identifiers the symbol and search indexes know, words that name a file; no model, no network); two tasks that share a guessed source file are put in order, a refactor first, else in list order (order changes the rule); the rest run at once. Reply: tasks (files with why, after, because, beside = tasks at once on the same file, wave), waves, agents (with agents = N), after_json (the plan file of bench/t2 run --plan). save = true keeps it: open_change with task then follows it.",
            json!({"text": {"type": "string", "description": "the task list in plain text: one task per list item or paragraph; an item may start with its id (t1: ...) and carry lines paths: a, b (its files, nothing is guessed then) and after: t1 (tasks it must follow)"}, "tasks": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "string"}, "text": {"type": "string"}, "paths": {"type": "array", "items": {"type": "string"}}, "after": {"type": "array", "items": {"type": "string"}}}, "required": ["text"]}, "description": "the tasks as objects, in place of text"}, "agents": {"type": "integer", "minimum": 0, "description": "number of agents: each task gets an agent (agent-1 ...)"}, "save": {"type": "boolean", "description": "keep the plan on the server (replaces the last one)"}, "order": {"type": "string", "enum": ["symbols", "files", "refactors"], "description": "what puts two tasks in order: files (default: any shared source file), symbols (a function or method both name; a refactor before every task that shares a file with it), refactors (only the refactor rule)"}}),
            &[],
        ),
        tool(
            "plan_status",
            "The saved plan with the state of each task: landed, open (its changes), ready (can start now; stack_on = the open change it would build on) or waiting (waiting_for). ready lists the tasks to start next.",
            json!({"task": {"type": "string", "description": "only this task"}}),
            &[],
        ),
        tool(
            "apply",
            "Edit files in a change (without change, intent opens one first, with agent, paths, symbols, base, model and session as in open_change; the reply then adds advice and intent overlaps): per edit give content, content_b64, delete:true, replace:{old,new,all?}, and optionally executable. Returns the change, other open changes touching the same paths, live collisions (trial merge: conflict or overlap, with hunk ranges), and undoes: lines your edit removes whose text another agent wrote for its own task and your change no longer has (path, lines, agent, intent, changeset, text, and contributed: the words that agent added to a line it rewrote; new ones only, change lists all); keep them unless your task says to remove them.",
            json!({"change": change, "intent": {"type": "string", "description": "with no change: open a change with this intent and apply to it"}, "agent": {"type": "string"}, "model": {"type": "string"}, "session": {"type": "string"}, "base": {"type": "string"}, "paths": strings.clone(), "symbols": {"type": "array", "items": {"type": "string"}}, "seen": {"type": "string", "description": "the revision your whole-file contents are based on (e.g. the head you read); the server merges if the change moved since"}, "message": {"type": "string", "description": "commit message; defaults to the intent"}, "edits": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}, "content_b64": {"type": "string"}, "delete": {"type": "boolean"}, "replace": {"type": "object", "properties": {"old": {"type": "string"}, "new": {"type": "string"}, "all": {"type": "boolean"}}, "required": ["old", "new"]}, "executable": {"type": "boolean"}, "symlink": {"type": "boolean", "description": "content is a symlink target"}}, "required": ["path"]}}}),
            &["edits"],
        ),
        tool(
            "resolve",
            "Settle a conflicted path by taking one side (or write the path with apply). take = proposal writes the file a conflict resolver proposed (the conflict's proposal; [merge.resolver]). Returns the change, with undoes when the side you took drops another agent's lines.",
            json!({"change": change, "path": {"type": "string"}, "take": {"type": "string", "enum": ["ours", "theirs", "base", "delete", "proposal"]}}),
            &["change", "path", "take"],
        ),
        tool(
            "rebase",
            "Rebase a change onto current main, or with onto = another open change, stack on it (land then waits for that change). Conflicts come back as typed tasks.",
            json!({"change": change, "onto": {"type": "string"}}),
            &["change"],
        ),
        tool(
            "land",
            "Land a change on main: rebases on the server if main moved. Returns status landed (with the git commit), queued (landing mode queue), already_on_main (main had every edit; a review task is opened), waiting (stacked on a change that has not landed), conflict (with tasks), or undoes (not landed: the change removes lines another agent landed, listed in undoes with advice; [coordination] hold_undoes). undo = true with a non-empty reason lands it anyway and records who removed whose lines and why (undid: in the change, the events, status, log and audit). Also lists merge drivers used and review tasks. resolve_conflicts = true: on a conflict the drivers left, the server asks the conflict resolver of [merge.resolver] (an outside program). What a rule made lands at once; a model's answer lands only after the verify command passed on the exact tree that goes to main. The reply then has resolved_paths, resolver and resolution (status landed, verified). Otherwise the status stays conflict, resolution says why (status skipped, failed, proposed, verify_failed or main_moved, with reason, unsent paths and the verify output) and each resolved conflict carries a proposal (proposals lists the paths): take it with resolve take = proposal, or write the path with apply, then land.",
            json!({"change": change, "resolve_conflicts": {"type": "boolean", "description": "on a conflict, ask the repository's conflict resolver ([merge.resolver]); what it cannot land comes back as proposals"}, "undo": {"type": "boolean", "description": "land although the change removes lines other agents landed (status undoes); needs reason"}, "reason": {"type": "string", "description": "why the task removes those lines; required with undo = true"}, "tested": {"type": "object", "description": "with [coordination] land_test: {command, main, head, seconds?}, the proof that the land test passed on this head rebased onto this main (the stdio bridge sends it); else status untested or main_moved"}}),
            &["change"],
        ),
        tool("abandon", "Drop a change.", json!({"change": change}), &["change"]),
        tool(
            "checkpoint",
            "Mark the current head of an open change as the next checkpoint (one per agent turn is a good rhythm). Returns its id and number; a head that is already the newest checkpoint is not marked again (repeated = true).",
            json!({"change": change, "label": {"type": "string", "description": "a short note, e.g. the turn or the step"}}),
            &["change"],
        ),
        tool(
            "group",
            "Best-of-N: the changes of a group with agent, model, state, conflicts and diff size (files, lines added and removed), to pick the best one.",
            json!({"group": {"type": "string"}}),
            &["group"],
        ),
        tool(
            "land_one_of",
            "Best-of-N: land one change of a group, then abandon the other open changes of the group (listed in abandoned). Siblings stay open unless it landed (conflict, waiting, or queued: call again after it lands).",
            json!({"group": {"type": "string"}, "change": change}),
            &["group", "change"],
        ),
        tool(
            "attach",
            "Store a transcript, summary or note with an open change (up to 256 KiB each), so a later agent can read why the code changed. Lines that look like secrets (sk-, ghp_, github_pat_, AKIA, xox tokens, key = value secrets, private key blocks) are dropped; the reply says how many. On land it becomes a git note on the landed commit (refs/notes/treeyard).",
            json!({"change": change, "kind": {"type": "string", "enum": ["transcript", "summary", "note"]}, "text": {"type": "string"}}),
            &["change", "kind", "text"],
        ),
        tool(
            "attachments",
            "The attachments of a change, oldest first, and for a landed change the git note that holds them (git notes --ref=treeyard show <commit>).",
            json!({"change": change}),
            &["change"],
        ),
        tool(
            "checkpoints",
            "The checkpoints of a change, oldest first: id, number, changeset, label, time, and the paths that changed since the previous checkpoint.",
            json!({"change": change}),
            &["change"],
        ),
        tool(
            "restore_change",
            "Undo inside an open change: make a new head whose tree equals an earlier state. History is kept: the head before the restore becomes a checkpoint (its number is in undo), so a restore can be undone. If the change was rebased since, that state's edits are merged onto the current base.",
            json!({"change": change, "to": {"type": ["string", "integer"], "description": "checkpoint id cp_..., checkpoint number (0 = the base, no edits), or a changeset id of this change"}}),
            &["change", "to"],
        ),
        tool(
            "change",
            "One change: paths, conflicts as tasks (regions to resolve, with line numbers and context), overlaps and collisions with other open changes.",
            json!({"change": change, "full": {"type": "boolean", "description": "true = each conflict also has the whole base, ours and theirs texts (text)"}}),
            &["change"],
        ),
        tool(
            "changes",
            "List changes by state (open by default).",
            json!({"state": {"type": "string", "enum": ["open", "landed", "abandoned"]}}),
            &[],
        ),
        tool(
            "revert",
            "Undo a landed changeset: opens a change with the inverse and lands it.",
            json!({"changeset": at, "agent": {"type": "string"}}),
            &["changeset"],
        ),
        tool(
            "land_status",
            "What happened to a change after land: verdict passed, pending, queued, rejected, reverted, broke_main (its revert conflicted: fix forward), main_red (tested, but main is red from red_change), not_tested; test output when it failed.",
            json!({"change": change}),
            &["change"],
        ),
        tool(
            "export_change",
            "Write a change's head as a git commit under refs/treeyard/changes/<id>.",
            json!({"change": change}),
            &["change"],
        ),
        // Shared directories (src/hunks.rs).
        tool(
            "assign",
            "Agents that share one directory: send the directory's changed files (relative to the share base); each file's diff splits into hunks with stable ids, and each hunk gets one owner among the share's changes: a claim, then a declared symbol or path, then its earlier owner. Reply: hunks per change (depends_on = it builds on another change's hunk and is held) and unassigned hunks.",
            json!({"share": {"type": "string", "description": "share name, e.g. the directory path"}, "base": {"type": "string", "description": "base revision of the share (default: main when the share is new); a new base moves the share, after every open change was rebased onto it"}, "changes": {"type": "array", "items": {"type": "string"}, "description": "the open changes of the agents in this directory (default: as before)"}, "files": {"type": "array", "description": "every file that differs from the base; others count as equal to it", "items": {"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}, "delete": {"type": "boolean"}}, "required": ["path"]}}}),
            &["share"],
        ),
        tool(
            "claim",
            "Give hunks (ids from assign) of a shared directory to a change, before any intent or earlier owner. A claim follows the hunk while it grows.",
            json!({"share": {"type": "string", "description": "default: the share that lists the change"}, "change": change, "hunks": {"type": "array", "items": {"type": "string"}}}),
            &["change", "hunks"],
        ),
        tool(
            "apply_assigned",
            "Write a change's own hunks of a shared directory into the change: base plus its ready hunks, merged 3-way onto the head when it was rebased. Hunks that depend on another change come back in held, unapplied.",
            json!({"share": {"type": "string", "description": "default: the share that lists the change"}, "change": change}),
            &["change"],
        ),
    ]
}
