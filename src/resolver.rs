//! The conflict resolver (`[merge.resolver]`): an outside program that merges the files a `land`
//! leaves in conflict after the merge drivers. The server never talks to a model and links no
//! provider SDK: it sends one JSON request to the program's stdin and reads one JSON answer from
//! its stdout. The format is protocol v1 of gitai's resolver (doc/graft/RESOLVE.md in
//! <https://github.com/feder-cr/git-ai>), so a resolver written for it runs here unchanged.
//!
//! The rule that has no exception: an answer lands by itself only when every file in it was made
//! by a rule (`origin: "rule"`), or when the `verify` command passed on exactly the tree that goes
//! to main. Anything else stays a proposal on the conflict, for the agent to take or replace.
//! A resolver that is configured but fails (does not start, times out, answers badly) is never
//! treated as no resolver: the land ends as `conflict` with the reason.

use crate::spawn::LockedSpawn;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::auth::Rules;
use crate::config::{Mode, Resolver as Cfg};
use crate::model::{
    Change, ChangeState, Conflict, ConflictKind, Entry, MODE_EXEC, MODE_FILE, MODE_GITLINK, MODE_LINK, Manifest,
    Proposal, Tested,
};
use crate::repo::{Inner, Repo, TestedProof, now};
use crate::undoes::Undo;

/// Bytes of a resolver's explanation kept with a proposal.
pub const EXPLANATION_CAP: usize = 512;
/// Bytes of the resolver's stdout read at most (answers hold base64 of up to `max_files` files).
const STDOUT_SLACK: usize = 1 << 20;

/// One conflicted file as it goes to the resolver. `ours` is main, `theirs` the change that lands
/// (the protocol's names; `Conflict` has them the other way round).
struct Sent {
    path: String,
    kind: &'static str,
    base: Option<(Entry, Vec<u8>)>,
    ours: Option<(Entry, Vec<u8>)>,
    theirs: Option<(Entry, Vec<u8>)>,
}

#[derive(Deserialize)]
struct Answer {
    version: u64,
    resolver: String,
    files: Vec<AnswerFile>,
    explanation: Option<String>,
}

#[derive(Deserialize)]
struct AnswerFile {
    path: String,
    action: String,
    mode: Option<String>,
    content: Option<String>,
    origin: Option<String>,
    proposal: Option<bool>,
    report: Option<Value>,
}

/// A checked answer for one path.
struct Resolved {
    path: String,
    /// `None` deletes the path.
    file: Option<(u32, Vec<u8>)>,
    rule: bool,
    explanation: Option<String>,
}

struct Checked {
    resolver: String,
    files: Vec<Resolved>,
}

fn mode_str(m: u32) -> String {
    format!("{m:o}")
}

fn cut(s: &str, cap: usize) -> String {
    let mut end = s.len().min(cap);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// A conflict marker line by git's rule: `<<<<<<< ` or `>>>>>>> ` at the start, or `=======` with
/// nothing but whitespace after it. `========` (a heading underline) is not one.
pub fn is_marker_line(line: &str) -> bool {
    let l = line.trim_end_matches(['\n', '\r']);
    l.starts_with("<<<<<<< ")
        || l.starts_with(">>>>>>> ")
        || l.strip_prefix("=======").is_some_and(|r| r.trim().is_empty())
}

/// Why the file of a conflict is never sent to the resolver (`None`: it may be sent).
fn unsendable(
    cfg: &Cfg,
    allow: &Rules,
    deny: &Rules,
    c: &Conflict,
    sides: &[Option<&(Entry, Vec<u8>)>],
) -> Option<String> {
    if c.path.chars().any(|ch| ch.is_control()) {
        return Some("the path holds a control character".into());
    }
    if !allow.matches(&c.path) {
        return Some("the path is not in merge.resolver.paths_allow".into());
    }
    if !deny.is_empty() && deny.matches(&c.path) {
        return Some("the path is in merge.resolver.paths_deny".into());
    }
    if c.kind == ConflictKind::Binary {
        return Some("a binary file, symlink or submodule changed on both sides".into());
    }
    for (e, data) in sides.iter().flatten() {
        if e.mode == MODE_GITLINK {
            return Some("a side is a submodule".into());
        }
        if data.len() > cfg.max_file_bytes {
            return Some(format!("a side has {} bytes, over max_file_bytes ({})", data.len(), cfg.max_file_bytes));
        }
        if e.mode != MODE_LINK && data.contains(&0) {
            return Some("a side is binary (holds a NUL byte)".into());
        }
    }
    None
}

fn side_json(s: &Option<(Entry, Vec<u8>)>) -> Value {
    match s {
        None => Value::Null,
        Some((e, data)) => json!({"oid": e.blob, "mode": mode_str(e.mode), "content": B64.encode(data)}),
    }
}

fn request(cfg: &Cfg, repo_name: &str, branch: &str, ch: &Change, message: &str, actor: &str, sent: &[Sent]) -> Value {
    let files: Vec<Value> = sent
        .iter()
        .map(|f| {
            json!({"path": f.path, "kind": f.kind, "base": side_json(&f.base), "ours": side_json(&f.ours),
                "theirs": side_json(&f.theirs)})
        })
        .collect();
    json!({
        "version": 1,
        "repository": {"storage": "treeyard", "relative_path": repo_name},
        "branch": branch, "tip": "", "commit": ch.head, "merge_base": "",
        "messages": {"tip": "", "commit": message},
        "actor": actor,
        "files": files,
        "limits": {"max_file_bytes": cfg.max_file_bytes},
        "capabilities": ["origin", "proposal", "verify"],
    })
}

/// Runs the resolver: the request on stdin, the answer from stdout. The program runs in its own
/// process group, which is killed as a whole at the timeout. `Err` is the reason for the reply.
fn run(cfg: &Cfg, req: &Value) -> std::result::Result<Vec<u8>, String> {
    let (bin, args) = cfg.command.split_first().ok_or("merge.resolver has no command")?;
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("TREEYARD_RESOLVER", "1")
        .process_group(0)
        .spawn_locked()
        .map_err(|e| format!("the resolver {bin:?} did not start: {e}"))?;
    let pid = child.id() as i32;
    let body = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    // A resolver that exits without reading its input must not block or fail the write.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&body);
    });
    let cap = (cfg.max_files * cfg.max_file_bytes).saturating_mul(2).saturating_add(STDOUT_SLACK) as u64;
    let read = |r: Option<Box<dyn Read + Send>>, cap: u64| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(r) = r {
                let _ = r.take(cap).read_to_end(&mut buf);
            }
            let _ = tx.send(buf);
        });
        rx
    };
    let out = read(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), cap + 1);
    let err = read(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>), 64 * 1024);
    let started = Instant::now();
    let timeout = Duration::from_secs(cfg.timeout_s);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {}
            Err(e) => return Err(format!("waiting for the resolver: {e}")),
        }
        if started.elapsed() >= timeout {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // The group goes in every case: a resolver must not leave helpers behind.
    // SAFETY: kill has no memory preconditions; the group is the child's own.
    unsafe { libc::kill(-pid, libc::SIGKILL) };
    let _ = child.wait();
    // A helper that left the group (setsid) may still hold the pipes: after the kill the readers
    // get a short time, then the land goes on without them (their threads end with the helper).
    let grace = Duration::from_secs(2);
    let (out, err) = (out.recv_timeout(grace), err.recv_timeout(grace).unwrap_or_default());
    drop(writer);
    let Some(status) = status else {
        return Err(format!("the resolver did not answer within {} s (timeout_s) and was killed", cfg.timeout_s));
    };
    let Ok(out) = out else {
        return Err("the resolver left a process behind that keeps its output open; its answer was not read".into());
    };
    if !status.success() {
        // A resolver may explain itself on stdout ({"error": ...}); else stderr is the reason.
        let told = serde_json::from_slice::<Value>(&out).ok().and_then(|v| v["error"].as_str().map(str::to_string));
        let why = told.unwrap_or_else(|| String::from_utf8_lossy(&err).trim().to_string());
        let code = status.code().map_or("a signal".to_string(), |c| format!("exit {c}"));
        return Err(format!("the resolver failed ({code}): {}", cut(&why, 1000)));
    }
    if out.len() as u64 > cap {
        return Err("the resolver's answer is larger than max_files times max_file_bytes allows".into());
    }
    Ok(out)
}

/// The acceptance rules of an answer. One broken rule rejects the whole answer: there is no
/// partial merge.
fn validate(cfg: &Cfg, sent: &[Sent], stdout: &[u8]) -> std::result::Result<Checked, String> {
    let a: Answer = serde_json::from_slice(stdout).map_err(|e| format!("the resolver's answer is not valid: {e}"))?;
    if a.version != 1 {
        return Err(format!("the resolver answered with version {}, not 1", a.version));
    }
    let name = &a.resolver;
    if name.is_empty() || name.len() > 128 || name.chars().any(|c| c.is_control()) {
        return Err("the resolver's name must be 1 to 128 bytes of printable text on one line".into());
    }
    let explanation = a.explanation.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mut by_path: BTreeMap<&str, &AnswerFile> = BTreeMap::new();
    for f in &a.files {
        if !sent.iter().any(|s| s.path == f.path) {
            return Err(format!("the answer names {:?}, which was not sent", f.path));
        }
        if by_path.insert(&f.path, f).is_some() {
            return Err(format!("the answer names {:?} twice", f.path));
        }
    }
    let mut files = Vec::new();
    for s in sent {
        let f = by_path.get(s.path.as_str()).ok_or_else(|| format!("the answer has nothing for {:?}", s.path))?;
        // Fail-safe: only the exact mark of a rule is a rule's file.
        let rule = f.origin.as_deref() == Some("rule") && f.proposal != Some(true);
        let report = match &f.report {
            Some(Value::String(t)) => Some(t.clone()),
            Some(Value::Array(lines)) => {
                Some(lines.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")).filter(|t| !t.is_empty())
            }
            _ => None,
        };
        let text = match (report, explanation) {
            (Some(r), Some(e)) => Some(format!("{r}\n{e}")),
            (Some(r), None) => Some(r),
            (None, e) => e.map(str::to_string),
        };
        let explanation = text.map(|t| cut(&t, EXPLANATION_CAP));
        let file = match f.action.as_str() {
            "delete" => None,
            "write" => {
                let mode = match f.mode.as_deref() {
                    Some("100644") => MODE_FILE,
                    Some("100755") => MODE_EXEC,
                    Some("120000") => MODE_LINK,
                    other => return Err(format!("{:?}: mode {other:?} is not 100644, 100755 or 120000", s.path)),
                };
                if ![&s.base, &s.ours, &s.theirs].iter().any(|x| x.as_ref().is_some_and(|(e, _)| e.mode == mode)) {
                    return Err(format!("{:?}: mode {} is on no side of the file", s.path, mode_str(mode)));
                }
                let name = s.path.rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
                if mode == MODE_LINK
                    && [".gitmodules", ".gitattributes", ".gitignore", ".mailmap"].contains(&name.as_str())
                {
                    return Err(format!("{:?} may not be a symbolic link", s.path));
                }
                let content = f.content.as_deref().ok_or_else(|| format!("{:?}: write without content", s.path))?;
                let data = B64.decode(content).map_err(|e| format!("{:?}: content is not base64: {e}", s.path))?;
                if data.len() > cfg.max_file_bytes {
                    return Err(format!(
                        "{:?}: {} bytes, over max_file_bytes ({})",
                        s.path,
                        data.len(),
                        cfg.max_file_bytes
                    ));
                }
                if !data.contains(&0) && String::from_utf8_lossy(&data).lines().any(is_marker_line) {
                    return Err(format!("{:?}: the content still holds conflict marker lines", s.path));
                }
                Some((mode, data))
            }
            other => return Err(format!("{:?}: action {other:?} is not write or delete", s.path)),
        };
        files.push(Resolved { path: s.path.clone(), file, rule, explanation });
    }
    Ok(Checked { resolver: a.resolver, files })
}

/// What one locked step of a resolving land decided.
enum Step {
    /// The reply of the land.
    Done(Value),
    /// Main or the change moved meanwhile: start the round again.
    Again,
    /// Ask the resolver about these files of the change as it is now.
    Ask { snap: Snap, sent: Vec<Sent>, unsent: Vec<Value>, req: Value },
}

/// The change as the resolver was asked about it; any difference later means "start again".
#[derive(Clone, PartialEq)]
struct Snap {
    base: String,
    head: String,
    conflicts: Vec<Conflict>,
}

impl Snap {
    fn of(ch: &Change) -> Snap {
        // Proposals of an earlier try are not part of what was asked.
        let conflicts = ch.conflicts.iter().cloned().map(|mut c| {
            c.proposal = None;
            c
        });
        Snap { base: ch.base.clone(), head: ch.head.clone(), conflicts: conflicts.collect() }
    }
    fn holds(&self, r: &Inner, id: &str) -> Result<Option<Change>> {
        let ch = r.change(id)?;
        Ok((ch.state == ChangeState::Open && Snap::of(&ch) == *self).then_some(ch))
    }
}

fn undo_of(reason: &Option<String>) -> Undo<'_> {
    match reason {
        Some(r) => Undo::Yes(r),
        None => Undo::Hold,
    }
}

impl Inner {
    /// The `conflict` reply of a resolving land, with what the resolver did or why it did not act.
    fn resolver_conflict(&mut self, id: &str, status: &str, reason: &str, extra: Value) -> Result<Value> {
        let ch = self.change(id)?;
        let proposals: Vec<&String> = ch.conflicts.iter().filter(|c| c.proposal.is_some()).map(|c| &c.path).collect();
        let mut resolution = json!({"status": status, "reason": reason});
        if let Value::Object(m) = extra {
            for (k, v) in m {
                resolution[k] = v;
            }
        }
        let mut v = json!({"status": "conflict", "resolution": resolution, "proposals": proposals});
        if !proposals.is_empty() {
            v["advice"] = json!(
                "Not landed. The resolver's files are proposals (change.conflicts[].proposal): take one with resolve \
                 take = \"proposal\", or write the path yourself with apply; then land."
            );
        }
        v["change"] = self.change_view(&ch)?;
        Ok(v)
    }

    /// Step 1, under the lock: land as usual; on a conflict rebase the change onto main (its
    /// conflicts merge again there) and collect the files for the resolver.
    fn resolve_begin(
        &mut self,
        id: &str,
        actor: &str,
        reason: &Option<String>,
        tested: Option<TestedProof>,
    ) -> Result<Step> {
        let cfg = self.cfg.merge.resolver.clone();
        let mut ch = self.change(id)?;
        if ch.state != ChangeState::Open || !cfg.enabled {
            return Ok(Step::Done(self.land_gated(id, undo_of(reason), tested)?));
        }
        if ch.conflicts.is_empty() {
            let v = self.land_gated(id, undo_of(reason), tested)?;
            if v["status"] != "conflict" {
                return Ok(Step::Done(v));
            }
            ch = self.change(id)?;
        }
        let skip = |r: &mut Inner, why: &str| Ok(Step::Done(r.resolver_conflict(id, "skipped", why, json!({}))?));
        if self.cfg.landing.mode == Mode::Queue {
            return skip(self, "the resolver does not run in landing mode queue");
        }
        if !cfg.actors.is_empty() && !Rules::new(&cfg.actors)?.matches(actor) {
            return skip(self, &format!("{actor} is not in merge.resolver.actors"));
        }
        let main = self.main()?;
        if ch.base != main {
            if !self.is_ancestor(&ch.base, &main)? {
                return skip(self, "the change is not based on main (stacked on another change)");
            }
            self.rebase_onto_keep(&mut ch, &main, true)?;
            self.store.put_change(&ch)?;
            if ch.conflicts.is_empty() {
                return Ok(Step::Again);
            }
        }
        let (allow, deny) = (Rules::new(&cfg.paths_allow)?, Rules::new(&cfg.paths_deny)?);
        let (mut sent, mut unsent) = (Vec::new(), Vec::new());
        for c in &ch.conflicts {
            let mut side = |e: &Option<Entry>| -> Result<Option<(Entry, Vec<u8>)>> {
                match e {
                    Some(e) if e.mode != MODE_GITLINK => Ok(Some((e.clone(), self.blob(&e.blob)?))),
                    Some(e) => Ok(Some((e.clone(), Vec::new()))),
                    None => Ok(None),
                }
            };
            // `Conflict.ours` is the change, `theirs` is main; the protocol names them the other way.
            let (base, ours, theirs) = (side(&c.base)?, side(&c.theirs)?, side(&c.ours)?);
            match unsendable(&cfg, &allow, &deny, c, &[base.as_ref(), ours.as_ref(), theirs.as_ref()]) {
                Some(why) => unsent.push(json!({"path": c.path, "reason": why})),
                None => {
                    let kind = match c.kind {
                        ConflictKind::Content | ConflictKind::Binary => "content",
                        ConflictKind::AddAdd => "add-add",
                        ConflictKind::ModifyDelete => "modify-delete",
                        ConflictKind::Mode => "mode",
                    };
                    sent.push(Sent { path: c.path.clone(), kind, base, ours, theirs });
                }
            }
        }
        if sent.is_empty() {
            return skip_with(self, id, "no conflicted file may be sent to the resolver", unsent);
        }
        if sent.len() > cfg.max_files {
            let why = format!("{} conflicted files, over merge.resolver.max_files ({})", sent.len(), cfg.max_files);
            return skip_with(self, id, &why, unsent);
        }
        let name = self.data.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let message = self.changeset(&ch.head).ok().and_then(|c| c.meta.message).unwrap_or_else(|| ch.intent.clone());
        let req = request(&cfg, &name, &self.branch, &ch, &message, actor, &sent);
        Ok(Step::Ask { snap: Snap::of(&ch), sent, unsent, req })
    }

    /// Writes the resolver's files as proposals on their conflicts.
    fn propose(&mut self, ch: &mut Change, got: &Checked, why: &str, output: Option<&str>) -> Result<()> {
        for f in &got.files {
            let entry = match &f.file {
                Some((mode, data)) => Some(Entry { blob: self.put_blob(data)?, mode: *mode }),
                None => None,
            };
            if let Some(c) = ch.conflicts.iter_mut().find(|c| c.path == f.path) {
                c.proposal = Some(Proposal {
                    entry,
                    resolver: got.resolver.clone(),
                    origin: if f.rule { "rule" } else { "model" }.into(),
                    reason: why.to_string(),
                    explanation: f.explanation.clone(),
                    test_output: output.map(str::to_string),
                });
            }
        }
        self.store.put_change(ch)?;
        let paths: Vec<&String> = got.files.iter().map(|f| &f.path).collect();
        self.emit(
            "proposed",
            &[&ch.id],
            &[&ch.agent],
            json!({"change": ch.id, "paths": paths, "resolver": got.resolver, "reason": why}),
        );
        Ok(())
    }

    /// Writes the answer into the change (its conflicts are settled) and returns the entries.
    fn write_answer(&mut self, ch: &mut Change, got: &Checked) -> Result<()> {
        let mut entries = Vec::new();
        for f in &got.files {
            let e = match &f.file {
                Some((mode, data)) => Some(Entry { blob: self.put_blob(data)?, mode: *mode }),
                None => None,
            };
            entries.push((f.path.clone(), e));
        }
        self.set_entries_as(ch, entries, None, Some(&got.resolver))
    }

    /// The tree the change would have with the answer written.
    fn answer_tree(&mut self, ch: &Change, got: &Checked) -> Result<Manifest> {
        let mut m = self.manifest(&ch.head)?;
        for f in &got.files {
            match &f.file {
                Some((mode, data)) => m.insert(f.path.clone(), Entry { blob: self.put_blob(data)?, mode: *mode }),
                None => m.remove(&f.path),
            };
        }
        Ok(m)
    }
}

fn skip_with(r: &mut Inner, id: &str, why: &str, unsent: Vec<Value>) -> Result<Step> {
    Ok(Step::Done(r.resolver_conflict(id, "skipped", why, json!({"unsent": unsent}))?))
}

/// Marks a land reply with what the resolver wrote. The files are in the change either way; the
/// status is `landed` only when the land went through (it can still be held: `undoes`, `waiting`).
fn landed_fields(v: &mut Value, got: &Checked, verified: Option<f64>) {
    let paths: Vec<&String> = got.files.iter().map(|f| &f.path).collect();
    v["resolved_paths"] = json!(paths);
    v["resolver"] = json!(got.resolver);
    let landed = matches!(v["status"].as_str(), Some("landed" | "already_on_main"));
    let mut res = json!({"status": if landed { "landed" } else { "written" }, "verified": verified.is_some()});
    if !landed {
        res["reason"] = json!(format!(
            "the resolver's files are in the change and its conflicts are settled; the land ended as {}",
            v["status"].as_str().unwrap_or("?")
        ));
    }
    v["resolution"] = res;
}

/// `land` with `resolve_conflicts`: the usual land, and when it ends in a conflict the resolver is
/// asked. The resolver and the verification run outside the repo lock; every locked step checks
/// that the change and main are still what the resolver was asked about, and starts again when
/// they are not, at most `rounds` times. `actor` is the token's name (the change's agent on a
/// server without tokens); `reason` is the owner's yes to `undoes` (`land` `undo` + `reason`).
pub fn land(repo: &Repo, id: &str, actor: &str, reason: Option<String>, tested: Option<TestedProof>) -> Result<Value> {
    let cfg = repo.with(|r| Ok(r.cfg.clone()))?;
    let rc = &cfg.merge.resolver;
    let rounds = rc.rounds.max(1);
    // Resolving lands take turns: one that lands moves main and would send every other one back
    // to its start (always with a verification, and on the same file with rules). The turn starts
    // at the first conflict, so a land that needs no resolver never waits here.
    let mut turn = None;
    let mut round = 0;
    while round < rounds {
        let (snap, sent, unsent, req) = match repo.with(|r| r.resolve_begin(id, actor, &reason, tested.clone()))? {
            Step::Done(v) => return Ok(v),
            Step::Again => {
                round += 1;
                continue;
            }
            Step::Ask { .. } if turn.is_none() => {
                turn = Some(repo.resolving.lock().unwrap_or_else(|e| e.into_inner()));
                continue; // look again: the change and main may have moved while waiting
            }
            Step::Ask { snap, sent, unsent, req } => (snap, sent, unsent, req),
        };
        round += 1;
        let fail = |status: &str, why: &str| {
            repo.with(|r| {
                r.emit("resolver_failed", &[id], &[], json!({"change": id, "reason": why}));
                r.resolver_conflict(id, status, why, json!({"unsent": unsent}))
            })
        };
        let got = match run(rc, &req).and_then(|out| validate(rc, &sent, &out)) {
            Ok(got) => got,
            Err(why) => return fail("failed", &why),
        };
        let all_rules = got.files.iter().all(|f| f.rule);
        let must_verify = !all_rules || rc.verify_rules || cfg.coordination.land_test.is_some();
        let partial = !unsent.is_empty();
        if partial || (must_verify && rc.verify.is_none()) {
            let why = if partial {
                "other conflicted files could not be sent to the resolver, so the change cannot land yet"
            } else if all_rules {
                "this repository lands only tested trees, and merge.resolver.verify is not set"
            } else {
                "a model's answer lands only after verification, and merge.resolver.verify is not set"
            };
            let step = repo.with(|r| {
                let Some(mut ch) = snap.holds(r, id)? else { return Ok(None) };
                r.propose(&mut ch, &got, why, None)?;
                Ok(Some(r.resolver_conflict(
                    id,
                    "proposed",
                    why,
                    json!({"resolver": got.resolver, "unsent": unsent}),
                )?))
            })?;
            match step {
                Some(v) => return Ok(v),
                None => continue,
            }
        }
        if !must_verify {
            // Rules only: write and land. If main moved, the land rebases; a new conflict is a new round.
            let step = repo.with(|r| {
                let Some(mut ch) = snap.holds(r, id)? else { return Ok(None) };
                r.write_answer(&mut ch, &got)?;
                let paths: Vec<&String> = got.files.iter().map(|f| &f.path).collect();
                r.emit(
                    "resolved",
                    &[id],
                    &[&ch.agent],
                    json!({"change": id, "paths": paths, "resolver": got.resolver, "verified": false}),
                );
                // The owner's `undo` was given before the answer existed: it does not cover it.
                let mut v = r.land_undo(id, Undo::Hold)?;
                if v["status"] == "conflict" {
                    return Ok(None);
                }
                landed_fields(&mut v, &got, None);
                Ok(Some(v))
            })?;
            match step {
                Some(v) => return Ok(v),
                None => continue,
            }
        }
        // Verification: the command runs on the tree that would land, outside the lock.
        let verify = rc.verify.clone().expect("checked above");
        let Some(tree) = repo.with(|r| match snap.holds(r, id)? {
            Some(ch) => Ok(Some(r.answer_tree(&ch, &got)?)),
            None => Ok(None),
        })?
        else {
            continue;
        };
        crate::failpoint::hit("resolve:verify");
        let timeout = Duration::from_secs(rc.verify_timeout_s);
        let key = format!("resolve-{}", id.trim_start_matches("ch_"));
        let env = [("TREEYARD_RESOLVE_VERIFY", "1"), ("TREEYARD_CHANGE", id)];
        let out = crate::landing::run_tree(repo, &tree, &key, &verify, timeout, &env)
            .with_context(|| format!("running merge.resolver.verify {verify:?}"))?;
        let step = repo.with(|r| {
            let Some(mut ch) = snap.holds(r, id)? else { return Ok(None) };
            let secs = (out.seconds * 10.0).round() / 10.0;
            if !out.ok {
                let why = "the verification failed on the merged tree";
                r.propose(&mut ch, &got, why, Some(&out.output))?;
                let extra = json!({"resolver": got.resolver, "verify": {"command": verify, "passed": false,
                    "seconds": secs, "output": out.output}});
                return Ok(Some(r.resolver_conflict(id, "verify_failed", why, extra)?));
            }
            // What passed is `tree` on main `snap.base`: it lands only if main is still there.
            if r.main()? != snap.base {
                return Ok(None);
            }
            r.write_answer(&mut ch, &got)?;
            if r.manifest(&ch.head)? != tree {
                bail!("the resolved change differs from the verified tree; nothing landed");
            }
            if cfg.coordination.land_test.is_some() {
                ch.tested = Some(Tested {
                    command: verify.clone(),
                    main: snap.base.clone(),
                    head: ch.head.clone(),
                    ms: (out.seconds * 1000.0) as u64,
                    time: now(),
                    landed_on: None,
                });
                r.store.put_change(&ch)?;
            }
            let paths: Vec<&String> = got.files.iter().map(|f| &f.path).collect();
            r.emit(
                "resolved",
                &[id],
                &[&ch.agent],
                json!({"change": id, "paths": paths, "resolver": got.resolver, "verified": true}),
            );
            let mut v = r.land_undo(id, Undo::Hold)?;
            landed_fields(&mut v, &got, Some(out.seconds));
            v["resolution"]["verify"] = json!({"command": verify, "passed": true, "seconds": secs});
            Ok(Some(v))
        })?;
        match step {
            Some(v) => return Ok(v),
            None => continue,
        }
    }
    let why = format!("main or the change moved in each of {rounds} rounds (merge.resolver.rounds); land again");
    repo.with(|r| {
        let ch = r.change(id)?;
        if ch.state != ChangeState::Open {
            return r.land_undo(id, Undo::Hold);
        }
        if ch.conflicts.is_empty() {
            return Ok(json!({"status": "main_moved", "change": id, "advice": why}));
        }
        r.resolver_conflict(id, "main_moved", &why, json!({}))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(path: &str, modes: [Option<u32>; 3]) -> Sent {
        let side = |m: Option<u32>| m.map(|mode| (Entry { blob: "b".into(), mode }, b"x\n".to_vec()));
        Sent { path: path.into(), kind: "content", base: side(modes[0]), ours: side(modes[1]), theirs: side(modes[2]) }
    }

    fn answer(files: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"version": 1, "resolver": "t/rule", "files": files})).unwrap()
    }

    #[test]
    fn marker_lines_follow_gits_rule() {
        for l in ["<<<<<<< main", ">>>>>>> change\r\n", "=======", "=======  \n"] {
            assert!(is_marker_line(l), "{l:?}");
        }
        for l in ["========", "=======x", "<<<<<<<", " <<<<<<< a", "a ======="] {
            assert!(!is_marker_line(l), "{l:?}");
        }
    }

    #[test]
    fn an_answer_is_accepted_whole_or_not_at_all() {
        let cfg = Cfg { max_file_bytes: 16, ..Cfg::default() };
        let s = [sent("a.rs", [Some(MODE_FILE); 3]), sent("b.rs", [None, Some(MODE_FILE), Some(MODE_EXEC)])];
        let w = |p: &str, mode: &str, text: &str| json!({"path": p, "action": "write", "mode": mode, "content": B64.encode(text), "origin": "rule"});
        let ok =
            validate(&cfg, &s, &answer(json!([w("a.rs", "100644", "ok\n"), {"path": "b.rs", "action": "delete"}])))
                .unwrap();
        assert!(ok.files[0].rule && !ok.files[1].rule && ok.files[1].file.is_none());
        let bad = [
            json!([w("a.rs", "100644", "ok\n")]), // b.rs is missing
            json!([w("a.rs", "100644", "x"), w("a.rs", "100644", "x"), w("b.rs", "100644", "x")]), // twice
            json!([w("a.rs", "100644", "x"), w("b.rs", "100644", "x"), w("c.rs", "100644", "x")]), // not sent
            json!([w("a.rs", "100755", "x"), w("b.rs", "100644", "x")]), // mode on no side
            json!([w("a.rs", "100600", "x"), w("b.rs", "100644", "x")]),
            json!([w("a.rs", "100644", "<<<<<<< main\nx\n"), w("b.rs", "100644", "x")]),
            json!([w("a.rs", "100644", "0123456789abcdefg"), w("b.rs", "100644", "x")]), // too large
            json!([{"path": "a.rs", "action": "write", "mode": "100644", "content": "%%"}, w("b.rs", "100644", "x")]),
            json!([{"path": "a.rs", "action": "keep"}, w("b.rs", "100644", "x")]),
        ];
        for b in bad {
            assert!(validate(&cfg, &s, &answer(b.clone())).is_err(), "{b}");
        }
        assert!(validate(&cfg, &s, b"not json").is_err());
        let v2 = json!({"version": 2, "resolver": "r", "files": []});
        assert!(validate(&cfg, &[], &serde_json::to_vec(&v2).unwrap()).is_err());
        let name = json!({"version": 1, "resolver": "two\nlines", "files": []});
        assert!(validate(&cfg, &[], &serde_json::to_vec(&name).unwrap()).is_err());
    }

    #[test]
    fn origin_is_fail_safe() {
        let cfg = Cfg::default();
        let s = [sent("a", [Some(MODE_FILE); 3])];
        let f = |extra: Value| {
            let mut v = json!({"path": "a", "action": "write", "mode": "100644", "content": B64.encode("x\n")});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            validate(&cfg, &s, &answer(json!([v]))).unwrap().files[0].rule
        };
        assert!(f(json!({"origin": "rule"})));
        assert!(!f(json!({})));
        assert!(!f(json!({"origin": "model"})));
        assert!(!f(json!({"origin": "Rule"})));
        assert!(!f(json!({"origin": "rule", "proposal": true})));
    }

    /// The request and the response printed in gitai's doc/graft/RESOLVE.md ("Protocol v1").
    #[test]
    fn the_examples_of_gitais_protocol_v1_parse() {
        let example = r#"{"version": 1,
 "repository": {"storage": "default", "relative_path": "x.git"},
 "branch": "main", "tip": "", "commit": "<oid>", "merge_base": "",
 "messages": {"tip": "", "commit": "<landed commit message>"},
 "actor": "agent-7",
 "files": [{"path": "a/b.go", "kind": "content",
            "base":   {"oid": "<oid>", "mode": "100644", "content": "<base64>"},
            "ours":   {"oid": "<oid>", "mode": "100644", "content": "<base64>"},
            "theirs": {"oid": "<oid>", "mode": "100644", "content": "<base64>"}}],
 "limits": {"max_file_bytes": 1048576},
 "capabilities": ["origin", "proposal", "hold", "verify"]}"#;
        let theirs: Value = serde_json::from_str(example).unwrap();
        let e = Entry { blob: "<oid>".into(), mode: MODE_FILE };
        let side = || Some((e.clone(), b"x".to_vec()));
        let s = [Sent { path: "a/b.go".into(), kind: "content", base: side(), ours: side(), theirs: side() }];
        let ch: Change = serde_json::from_value(json!({"id": "ch_1", "state": "open", "agent": "agent-7",
            "model": null, "session": null, "intent": "i", "base": "b", "head": "<oid>", "predecessors": [],
            "conflicts": [], "landed_as": null, "created": 0}))
        .unwrap();
        let ours = request(&Cfg::default(), "x.git", "main", &ch, "<landed commit message>", "agent-7", &s);
        // Same keys at every level; ours announces only the capabilities this server has.
        fn keys(v: &Value) -> Vec<String> {
            v.as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default()
        }
        assert_eq!(keys(&ours), keys(&theirs));
        for k in ["repository", "messages", "limits"] {
            assert_eq!(keys(&ours[k]), keys(&theirs[k]), "{k}");
        }
        assert_eq!(keys(&ours["files"][0]), keys(&theirs["files"][0]));
        assert_eq!(keys(&ours["files"][0]["ours"]), keys(&theirs["files"][0]["ours"]));
        assert_eq!(ours["files"][0]["theirs"]["mode"], "100644");

        let response = r#"{"version": 1, "resolver": "graft-resolve/trivial",
 "files": [{"path": "a/b.go", "action": "write", "mode": "100644", "content": "eA==", "origin": "rule"}],
 "explanation": "free text"}"#;
        let got = validate(&Cfg::default(), &s, response.as_bytes()).unwrap();
        assert_eq!(got.resolver, "graft-resolve/trivial");
        assert!(got.files[0].rule && got.files[0].explanation.as_deref() == Some("free text"));
        // The error response of a refusal is a failure, not an answer.
        let refusal = r#"{"error": "unresolved conflict: ...",
 "files": [{"path": "a/b.go", "outcome": "rejected", "reason": "syntax check: ..."}]}"#;
        assert!(validate(&Cfg::default(), &s, refusal.as_bytes()).is_err());
    }
}
