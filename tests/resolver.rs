//! The conflict resolver (`[merge.resolver]`) over HTTP, with fake resolvers: scripts in a temp
//! directory, no model and no network. A rule's answer lands; a model's answer lands only after
//! `verify` passed on the tree that lands; everything else is a `conflict` with proposals.

mod common;

use common::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use treeyard::repo::Repo;

/// The fake resolver. `argv[1]` picks the behaviour; every call appends a line to `calls.log`
/// beside the script. The merge it makes: main's text with line 6 holding both sides.
const SCRIPT: &str = r#"
import base64, json, os, subprocess, sys, time
mode = sys.argv[1]
here = os.path.dirname(os.path.abspath(__file__))
req = json.load(sys.stdin)
with open(os.path.join(here, "calls.log"), "a") as f:
    f.write(json.dumps({"actor": req["actor"], "paths": [x["path"] for x in req["files"]],
                        "kinds": [x["kind"] for x in req["files"]]}) + "\n")
with open(os.path.join(here, "last-request.json"), "w") as f:
    json.dump(req, f)
if mode == "exit3":
    sys.stderr.write("no strategy for this file\n"); sys.exit(3)
if mode == "badjson":
    print("{not json"); sys.exit(0)
if mode == "timeout":
    child = subprocess.Popen(["sleep", "300"])
    with open(os.path.join(here, "child.pid"), "w") as f:
        f.write(str(child.pid))
    time.sleep(300)
files = []
for x in req["files"]:
    side = x["ours"] or x["theirs"]
    lines = base64.b64decode(side["content"]).decode().split("\n")
    if len(lines) > 5:
        lines[5] = "A was here and B was here"
    text = "\n".join(lines)
    out = {"path": x["path"], "action": "write", "mode": side["mode"]}
    if mode == "drop":
        out["origin"] = "rule"; lines[5] = "B only"; text = "\n".join(lines)
    elif mode == "rule":
        out["origin"] = "rule"
    elif mode == "model":
        out["origin"] = "model"
    elif mode == "markers":
        out["origin"] = "rule"; text = "<<<<<<< main\n" + text + "=======\n>>>>>>> change\n"
    elif mode == "badmode":
        out["origin"] = "rule"; out["mode"] = "100755"
    elif mode == "big":
        out["origin"] = "rule"; text = "x" * 5000
    out["content"] = base64.b64encode(text.encode()).decode()
    files.append(out)
if mode == "linger":
    # A helper that leaves the process group and keeps stdout open after the resolver exits.
    subprocess.Popen(["sleep", "30"], start_new_session=True)
if mode == "foreign":
    files.append({"path": "other.txt", "action": "delete"})
if mode == "missing":
    files = files[1:]
print(json.dumps({"version": 1, "resolver": "fake/" + mode, "files": files, "explanation": "line 6 joined"}))
"#;

const BOTH: &str = "A was here and B was here";

struct Fx {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    repo: Arc<Repo>,
    url: String,
}

/// The `[merge.resolver]` section for the fake resolver in `mode`, plus `more` lines.
fn section(root: &Path, mode: &str, more: &str) -> String {
    let script = root.join("resolver.py");
    std::fs::write(&script, SCRIPT).unwrap();
    format!(
        "[merge.resolver]\nenabled = true\ncommand = [\"python3\", {:?}, {mode:?}]\n{more}\n",
        script.to_str().unwrap()
    )
}

fn fixture(config: impl Fn(&Path) -> String) -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let src = fixture_repo(&root, 3, 12, &[]);
    let data = root.join("data");
    Repo::init(&data, &src, "main", None).unwrap();
    std::fs::write(data.join("treeyard.toml"), config(&root)).unwrap();
    let repo = Arc::new(Repo::open(&data).unwrap());
    let url = spawn_server(repo.clone());
    Fx { _tmp: tmp, root, repo, url }
}

fn read(url: &str, path: &str, at: &str) -> String {
    call(url, "read", json!({"path": path, "at": at}))["content"].as_str().unwrap().to_string()
}

fn set_line(text: &str, j: usize, new: &str) -> String {
    text.lines().enumerate().map(|(i, l)| if i == j { format!("{new}\n") } else { format!("{l}\n") }).collect()
}

fn change(url: &str, agent: &str, path: &str, content: &str) -> String {
    let id = call(url, "open_change", json!({"agent": agent, "intent": format!("work of {agent}")}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(url, "apply", json!({"change": id, "edits": [{"path": path, "content": content}]}));
    id
}

/// Agent `a` lands line 6 of each of `paths`; agent `b` holds another edit of the same lines,
/// made from the old main. Returns b's change.
fn collide_as(url: &str, b: &str, paths: &[&str]) -> String {
    let texts: Vec<String> = paths.iter().map(|p| read(url, p, "main")).collect();
    let cb = call(url, "open_change", json!({"agent": b, "intent": "the b side"}))["id"].as_str().unwrap().to_string();
    for (p, t) in paths.iter().zip(&texts) {
        call(url, "apply", json!({"change": cb, "edits": [{"path": p, "content": set_line(t, 5, "B was here")}]}));
    }
    for (p, t) in paths.iter().zip(&texts) {
        let ca = change(url, "a", p, &set_line(t, 5, "A was here"));
        land_plain(url, &ca);
    }
    cb
}

/// Lands without the resolver, whatever the repository asks for: a queue step in landing mode
/// queue, the proof of the land test with `[coordination] land_test`.
fn land_plain(url: &str, ch: &str) {
    let mut v = call(url, "land", json!({"change": ch}));
    if v["status"] == "untested" {
        let c = call(url, "rebase", json!({"change": ch}));
        let proof = json!({"command": v["land_test"], "main": c["base"], "head": c["head"]});
        v = call(url, "land", json!({"change": ch, "tested": proof}));
    }
    if v["status"] == "queued" {
        call(url, "queue_run", json!({}));
        v = call(url, "land", json!({"change": ch}));
    }
    assert_eq!(v["status"], "landed", "{v}");
}

fn collide(url: &str) -> String {
    collide_as(url, "b", &["f00.txt"])
}

fn land(url: &str, ch: &str) -> Value {
    call(url, "land", json!({"change": ch, "resolve_conflicts": true}))
}

fn calls(root: &Path) -> Vec<Value> {
    std::fs::read_to_string(root.join("calls.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn main_of(url: &str) -> String {
    call(url, "status", json!({}))["main"].as_str().unwrap().to_string()
}

fn commit_message(fx: &Fx, commit: &str) -> String {
    git(&fx.root, &["--git-dir", fx.repo.git_dir().to_str().unwrap(), "log", "-1", "--format=%B", commit])
}

#[test]
fn off_or_unasked_a_conflict_is_a_conflict_as_before() {
    // Not enabled: resolve_conflicts changes nothing.
    let fx = fixture(|_| String::new());
    let b = collide(&fx.url);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "conflict", "{v}");
    assert!(v.get("resolution").is_none() && v["change"]["conflicts"][0]["proposal"].is_null(), "{v}");
    // Enabled, but the land does not ask for it.
    let fx = fixture(|r| section(r, "rule", ""));
    let b = collide(&fx.url);
    let v = call(&fx.url, "land", json!({"change": b}));
    assert_eq!(v["status"], "conflict", "{v}");
    assert!(calls(&fx.root).is_empty());
}

#[test]
fn a_rule_resolves_and_lands_with_trailers_audit_and_event() {
    let fx = fixture(|r| section(r, "rule", ""));
    let b = collide_as(&fx.url, "b", &["f00.txt", "f01.txt"]);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "landed", "{v}");
    assert_eq!(v["resolved_paths"], json!(["f00.txt", "f01.txt"]));
    assert_eq!(v["resolver"], "fake/rule");
    assert_eq!(v["resolution"], json!({"status": "landed", "verified": false}));
    assert!(read(&fx.url, "f01.txt", "main").contains(BOTH));
    assert_eq!(read(&fx.url, "f00.txt", "main").lines().nth(5), Some(BOTH));
    let c = calls(&fx.root);
    assert_eq!(c.len(), 1, "one request for both files: {c:?}");
    assert_eq!(c[0], json!({"actor": "b", "paths": ["f00.txt", "f01.txt"], "kinds": ["content", "content"]}));
    // The request: ours is main, theirs the change that lands.
    let req: Value = serde_json::from_slice(&std::fs::read(fx.root.join("last-request.json")).unwrap()).unwrap();
    use base64::Engine;
    let text = |side: &str| {
        let b = base64::engine::general_purpose::STANDARD.decode(req["files"][0][side]["content"].as_str().unwrap());
        String::from_utf8(b.unwrap()).unwrap()
    };
    assert!(text("ours").contains("A was here") && text("theirs").contains("B was here"));
    assert!(text("base").contains("file 0 line 5"));
    assert_eq!(req["capabilities"], json!(["origin", "proposal", "verify"]));

    let msg = commit_message(&fx, v["commit"].as_str().unwrap());
    assert!(msg.contains("TreeYard-Resolved-By: fake/rule\n"), "{msg}");
    assert!(msg.contains("TreeYard-Resolved-Path: f00.txt\nTreeYard-Resolved-Path: f01.txt\n"), "{msg}");
    let audit = call(&fx.url, "audit", json!({"change": b, "op": "land"}));
    let detail = audit["entries"][0]["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("resolver fake/rule: landed") && detail.contains("f00.txt"), "{audit}");
    let ev = call(&fx.url, "events", json!({"kinds": ["resolved"]}));
    assert_eq!(ev["events"][0]["resolver"], "fake/rule", "{ev}");
    // A land that is repeated answers like any landed change.
    assert_eq!(land(&fx.url, &b)["repeated"], true);
}

#[test]
fn a_models_answer_lands_after_verify_passed_on_the_tree_that_lands() {
    let fx = fixture(|r| {
        let out = r.join("verified.txt");
        section(r, "model", &format!("verify = \"cat f00.txt f01.txt f02.txt > {}\"", out.display()))
    });
    let b = collide(&fx.url);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "landed", "{v}");
    assert_eq!(v["resolution"]["verified"], true);
    assert_eq!(v["resolution"]["verify"]["passed"], true);
    let landed: String = ["f00.txt", "f01.txt", "f02.txt"].iter().map(|p| read(&fx.url, p, "main")).collect();
    assert_eq!(std::fs::read_to_string(fx.root.join("verified.txt")).unwrap(), landed);
    assert!(landed.contains(BOTH));
    assert!(commit_message(&fx, v["commit"].as_str().unwrap()).contains("TreeYard-Resolved-By: fake/model"));
}

#[test]
fn a_models_answer_that_fails_verify_or_has_none_is_a_proposal() {
    for (more, status) in [("verify = \"echo boom; exit 1\"", "verify_failed"), ("", "proposed")] {
        let fx = fixture(|r| section(r, "model", more));
        let b = collide(&fx.url);
        let main = main_of(&fx.url);
        let v = land(&fx.url, &b);
        assert_eq!(v["status"], "conflict", "{v}");
        assert_eq!(v["resolution"]["status"], status, "{v}");
        assert_eq!(v["proposals"], json!(["f00.txt"]));
        assert_eq!(main_of(&fx.url), main, "main must not move");
        let p = &v["change"]["conflicts"][0]["proposal"];
        assert_eq!(p["resolver"], "fake/model");
        assert_eq!(p["origin"], "model");
        assert_eq!(p["mode"], "100644");
        assert_eq!(p["explanation"], "line 6 joined");
        assert_eq!(p["content"].as_str().unwrap().lines().nth(5), Some(BOTH));
        if status == "verify_failed" {
            assert!(p["test_output"].as_str().unwrap().contains("boom"), "{p}");
            assert!(v["resolution"]["verify"]["output"].as_str().unwrap().contains("boom"));
        } else {
            assert!(p["test_output"].is_null());
        }
        // The agent takes the proposal and lands the usual way.
        let r = call(&fx.url, "resolve", json!({"change": b, "path": "f00.txt", "take": "proposal"}));
        assert_eq!(r["conflicted"], false, "{r}");
        let v = call(&fx.url, "land", json!({"change": b}));
        assert_eq!(v["status"], "landed", "{v}");
        assert_eq!(read(&fx.url, "f00.txt", "main").lines().nth(5), Some(BOTH));
        assert!(commit_message(&fx, v["commit"].as_str().unwrap()).contains("TreeYard-Resolved-By: fake/model"));
    }
}

#[test]
fn a_path_the_owner_writes_after_taking_a_proposal_is_no_longer_resolved_by_the_resolver() {
    let fx = fixture(|r| section(r, "model", ""));
    let b = collide(&fx.url);
    land(&fx.url, &b);
    call(&fx.url, "resolve", json!({"change": b, "path": "f00.txt", "take": "proposal"}));
    let text = read(&fx.url, "f00.txt", &b);
    call(
        &fx.url,
        "apply",
        json!({"change": b, "edits": [{"path": "f00.txt", "content": set_line(&text, 5, "A was here, B was here, mine")}]}),
    );
    let v = call(&fx.url, "land", json!({"change": b}));
    assert_eq!(v["status"], "landed", "{v}");
    assert!(!commit_message(&fx, v["commit"].as_str().unwrap()).contains("Resolved"));
}

#[test]
fn an_answer_without_origin_is_a_models() {
    let fx = fixture(|r| section(r, "no-origin", ""));
    let b = collide(&fx.url);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "conflict", "{v}");
    assert_eq!(v["change"]["conflicts"][0]["proposal"]["origin"], "model");
}

#[test]
fn a_bad_answer_is_rejected_whole() {
    let big = "max_file_bytes = 4096";
    for (mode, more, word) in [
        ("markers", "", "marker"),
        ("foreign", "", "not sent"),
        ("missing", "", "nothing for"),
        ("badmode", "", "on no side"),
        ("big", big, "max_file_bytes"),
        ("exit3", "", "no strategy for this file"),
        ("badjson", "", "not valid"),
    ] {
        let fx = fixture(|r| section(r, mode, more));
        let b = collide_as(&fx.url, "b", &["f00.txt", "f01.txt"]);
        let main = main_of(&fx.url);
        let v = land(&fx.url, &b);
        assert_eq!(v["status"], "conflict", "{mode}: {v}");
        assert_eq!(v["resolution"]["status"], "failed", "{mode}: {v}");
        assert!(v["resolution"]["reason"].as_str().unwrap().contains(word), "{mode}: {v}");
        assert_eq!(v["proposals"], json!([]), "{mode}: no partial result");
        assert_eq!(main_of(&fx.url), main);
        assert_eq!(calls(&fx.root).len(), 1);
    }
}

#[test]
fn a_resolver_that_hangs_is_killed_with_its_children() {
    let fx = fixture(|r| section(r, "timeout", "timeout_s = 1"));
    let b = collide(&fx.url);
    let t = Instant::now();
    let v = land(&fx.url, &b);
    assert!(t.elapsed() < Duration::from_secs(20));
    assert_eq!(v["resolution"]["status"], "failed", "{v}");
    assert!(v["resolution"]["reason"].as_str().unwrap().contains("timeout_s"), "{v}");
    let pid: i32 = std::fs::read_to_string(fx.root.join("child.pid")).unwrap().trim().parse().unwrap();
    let t = Instant::now();
    // The resolver's own child (same process group) is gone too.
    while unsafe { libc::kill(pid, 0) } == 0 {
        // A zombie still answers kill(0) until init reaps it.
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if stat.is_empty() || stat.contains(") Z ") {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "the resolver's child {pid} is still running");
        std::thread::sleep(Duration::from_millis(20));
    }
    // A resolver that cannot start is a failure with a reason, never "no resolver".
    let fx = fixture(|_| "[merge.resolver]\nenabled = true\ncommand = [\"/no/such/resolver\"]\n".to_string());
    let b = collide(&fx.url);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "conflict");
    assert!(v["resolution"]["reason"].as_str().unwrap().contains("did not start"), "{v}");
}

#[test]
fn files_that_may_not_leave_the_server_are_not_sent() {
    // paths_deny, a binary side and a large side: the resolver is not called at all.
    let fx = fixture(|r| section(r, "rule", "paths_deny = [\"f00.txt\"]\nmax_file_bytes = 300"));
    let texts: Vec<String> = ["f00.txt", "f01.txt", "f02.txt"].iter().map(|p| read(&fx.url, p, "main")).collect();
    let b = call(&fx.url, "open_change", json!({"agent": "b", "intent": "b"}))["id"].as_str().unwrap().to_string();
    let edits = json!([
        {"path": "f00.txt", "content": set_line(&texts[0], 5, "B")},
        {"path": "f01.txt", "content": "B\u{0}binary"},
        {"path": "f02.txt", "content": "B ".repeat(400)},
    ]);
    call(&fx.url, "apply", json!({"change": b, "edits": edits}));
    let a = call(&fx.url, "open_change", json!({"agent": "a", "intent": "a"}))["id"].as_str().unwrap().to_string();
    let edits = json!([
        {"path": "f00.txt", "content": set_line(&texts[0], 5, "A")},
        {"path": "f01.txt", "content": set_line(&texts[1], 5, "A")},
        {"path": "f02.txt", "content": set_line(&texts[2], 5, "A")},
    ]);
    call(&fx.url, "apply", json!({"change": a, "edits": edits}));
    assert_eq!(call(&fx.url, "land", json!({"change": a}))["status"], "landed");
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "conflict", "{v}");
    assert_eq!(v["resolution"]["status"], "skipped");
    let unsent = v["resolution"]["unsent"].as_array().unwrap();
    let why = |p: &str| unsent.iter().find(|u| u["path"] == p).unwrap()["reason"].as_str().unwrap().to_string();
    assert!(why("f00.txt").contains("paths_deny"), "{v}");
    assert!(why("f01.txt").contains("binary"), "{v}");
    assert!(why("f02.txt").contains("max_file_bytes"), "{v}");
    assert!(calls(&fx.root).is_empty());

    // One of two files may not be sent: the other one is, and comes back as a proposal.
    let fx = fixture(|r| section(r, "rule", "paths_deny = [\"f00.txt\"]"));
    let b = collide_as(&fx.url, "b", &["f00.txt", "f01.txt"]);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "conflict", "{v}");
    assert_eq!(v["resolution"]["status"], "proposed");
    assert_eq!(v["proposals"], json!(["f01.txt"]));
    assert_eq!(calls(&fx.root)[0]["paths"], json!(["f01.txt"]));
}

#[test]
fn only_listed_actors_may_ask() {
    let fx = fixture(|r| section(r, "rule", "actors = [\"claude-*\"]"));
    let b = collide_as(&fx.url, "bob", &["f00.txt"]);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "conflict", "{v}");
    assert_eq!(v["resolution"]["status"], "skipped");
    assert!(v["resolution"]["reason"].as_str().unwrap().contains("actors"), "{v}");
    assert!(calls(&fx.root).is_empty());
    call(&fx.url, "abandon", json!({"change": b}));
    let c = collide_as(&fx.url, "claude-7", &["f01.txt"]);
    assert_eq!(land(&fx.url, &c)["status"], "landed");
}

/// Lands a change to f02.txt (no conflict with anything) as soon as `started` exists, then lets
/// the verification go on by creating `go`.
fn move_main_during_verify(url: &str, root: &Path) -> std::thread::JoinHandle<()> {
    let (url, root) = (url.to_string(), root.to_path_buf());
    std::thread::spawn(move || {
        let t = Instant::now();
        while !root.join("started").exists() {
            assert!(t.elapsed() < Duration::from_secs(30), "the verification never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = read(&url, "f02.txt", "main");
        let c = change(&url, "c", "f02.txt", &set_line(&text, 2, "C was here"));
        assert_eq!(call(&url, "land", json!({"change": c}))["status"], "landed");
        std::fs::write(root.join("go"), "").unwrap();
    })
}

fn waiting_verify(root: &Path) -> String {
    format!(
        "verify = \"touch {started}; while [ ! -e {go} ]; do sleep 0.02; done; grep -q 'and B was' f00.txt\"",
        started = root.join("started").display(),
        go = root.join("go").display()
    )
}

#[test]
fn main_moving_during_verification_starts_a_new_round() {
    let fx = fixture(|r| section(r, "model", &waiting_verify(r)));
    let b = collide(&fx.url);
    let mover = move_main_during_verify(&fx.url, &fx.root);
    let v = land(&fx.url, &b);
    mover.join().unwrap();
    assert_eq!(v["status"], "landed", "{v}");
    assert_eq!(calls(&fx.root).len(), 2, "asked again on the new main");
    // What landed holds both: the resolution and the change that landed meanwhile.
    assert_eq!(read(&fx.url, "f00.txt", "main").lines().nth(5), Some(BOTH));
    assert_eq!(read(&fx.url, "f02.txt", "main").lines().nth(2), Some("C was here"));

    // With one round only, the land gives up: nothing of the resolver is on main.
    let fx = fixture(|r| section(r, "model", &format!("rounds = 1\n{}", waiting_verify(r))));
    let b = collide(&fx.url);
    let mover = move_main_during_verify(&fx.url, &fx.root);
    let v = land(&fx.url, &b);
    mover.join().unwrap();
    assert_eq!(v["status"], "conflict", "{v}");
    assert_eq!(v["resolution"]["status"], "main_moved", "{v}");
    assert_eq!(read(&fx.url, "f00.txt", "main").lines().nth(5), Some("A was here"));
}

#[test]
fn with_a_land_test_a_rules_answer_is_verified_too() {
    // The repository lands only tested trees: no verify, no land, even for a rule.
    let fx = fixture(|r| format!("[coordination]\nland_test = \"true\"\n{}", section(r, "rule", "")));
    let b = collide(&fx.url);
    call(&fx.url, "rebase", json!({"change": b}));
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "conflict", "{v}");
    assert_eq!(v["resolution"]["status"], "proposed", "{v}");
    // With verify, the verified tree lands and the change records the test.
    let fx = fixture(|r| format!("[coordination]\nland_test = \"true\"\n{}", section(r, "rule", "verify = \"true\"")));
    let b = collide(&fx.url);
    call(&fx.url, "rebase", json!({"change": b}));
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "landed", "{v}");
    assert_eq!(v["resolution"]["verified"], true);
    assert_eq!(call(&fx.url, "change", json!({"change": b}))["tested"]["command"], "true");
}

#[test]
fn queue_mode_does_not_run_the_resolver() {
    let fx = fixture(|r| format!("[landing]\nmode = \"queue\"\ntest = \"true\"\n{}", section(r, "rule", "")));
    let b = collide(&fx.url);
    call(&fx.url, "rebase", json!({"change": b}));
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "conflict", "{v}");
    assert_eq!(v["resolution"]["status"], "skipped", "{v}");
    assert!(calls(&fx.root).is_empty());
}

const BIN: &str = env!("CARGO_BIN_EXE_treeyard");

fn serve(data: &Path, failpoint: Option<&str>) -> (Child, String) {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut cmd = Command::new(BIN);
    cmd.args(["serve", "--data", data.to_str().unwrap(), "--addr", &format!("127.0.0.1:{port}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(f) = failpoint {
        cmd.env("TREEYARD_FAILPOINT", f);
    }
    let child = cmd.spawn().unwrap();
    let url = format!("http://127.0.0.1:{port}");
    let t = Instant::now();
    while ureq::get(&format!("{url}/health")).call().is_err() {
        assert!(t.elapsed() < Duration::from_secs(20), "server on {url} did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    (child, url)
}

#[test]
fn a_crash_during_verification_leaves_main_and_the_change_as_they_were() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src = fixture_repo(root, 3, 12, &[]);
    let data = root.join("data");
    Repo::init(&data, &src, "main", None).unwrap();
    std::fs::write(data.join("treeyard.toml"), section(root, "model", "verify = \"true\"")).unwrap();
    let (mut child, url) = serve(&data, Some("resolve:verify"));
    let b = collide(&url);
    let main = main_of(&url);
    let r = ureq::post(&format!("{url}/api/land")).send_json(json!({"change": b, "resolve_conflicts": true}));
    assert!(r.is_err(), "the land must die at the failpoint");
    let t = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(t.elapsed() < Duration::from_secs(20), "the server did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    let (mut child, url) = serve(&data, None);
    assert_eq!(main_of(&url), main);
    let ch = call(&url, "change", json!({"change": b}));
    assert_eq!(ch["state"], "open", "{ch}");
    assert_eq!(ch["conflicted"], true);
    // The same land goes through after the restart.
    assert_eq!(land(&url, &b)["status"], "landed");
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn an_answer_that_drops_another_agents_landed_lines_is_held_like_any_land() {
    // The resolver writes the answer of mode `drop`: line 6 without what agent a landed there.
    let fx = fixture(|r| section(r, "drop", ""));
    let b = collide(&fx.url);
    let main = main_of(&fx.url);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "undoes", "{v}");
    assert_eq!(v["resolution"]["status"], "written", "{v}");
    assert_eq!(v["resolved_paths"], json!(["f00.txt"]));
    assert_eq!(main_of(&fx.url), main);
    // The answer is in the change; the owner decides as for any held land.
    let ch = call(&fx.url, "change", json!({"change": b}));
    assert_eq!(ch["conflicted"], false, "{ch}");
    assert_eq!(ch["resolved"]["by"], "fake/drop");
}

#[test]
fn an_undo_given_with_the_land_does_not_cover_what_the_resolver_removes() {
    // The owner's `undo` and reason were written before the resolver's answer existed.
    let fx = fixture(|r| section(r, "drop", ""));
    let b = collide(&fx.url);
    let main = main_of(&fx.url);
    let v = call(
        &fx.url,
        "land",
        json!({"change": b, "resolve_conflicts": true, "undo": true, "reason": "my task rewrites line 6"}),
    );
    assert_eq!(v["status"], "undoes", "{v}");
    assert_eq!(main_of(&fx.url), main);
    // Seeing the answer, the owner may still say yes: a plain land with undo and reason.
    let v = call(&fx.url, "land", json!({"change": b, "undo": true, "reason": "my task rewrites line 6"}));
    assert_eq!(v["status"], "landed", "{v}");
}

#[test]
fn a_helper_that_outlives_the_resolver_does_not_hold_the_land() {
    let fx = fixture(|r| section(r, "linger", ""));
    let b = collide(&fx.url);
    let t = Instant::now();
    let v = land(&fx.url, &b);
    assert!(t.elapsed() < Duration::from_secs(15), "the land waited for the helper: {:?}", t.elapsed());
    assert_eq!(v["status"], "conflict", "{v}");
    assert_eq!(v["resolution"]["status"], "failed", "{v}");
    assert!(v["resolution"]["reason"].as_str().unwrap().contains("left a process behind"), "{v}");
}

fn example(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/resolvers").join(name).to_str().unwrap().to_string()
}

#[test]
fn the_example_union_resolver_keeps_both_sides() {
    let fx =
        fixture(|_| format!("[merge.resolver]\nenabled = true\ncommand = [\"python3\", {:?}]\n", example("union.py")));
    // Both sides append a line to the same file, as in bench/landbench.sh.
    let text = read(&fx.url, "f00.txt", "main");
    let b = change(&fx.url, "b", "f00.txt", &format!("{text}line of b\n"));
    let a = change(&fx.url, "a", "f00.txt", &format!("{text}line of a\n"));
    land_plain(&fx.url, &a);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "landed", "{v}");
    assert_eq!(v["resolver"], "treeyard-examples/union");
    assert_eq!(read(&fx.url, "f00.txt", "main"), format!("{text}line of a\nline of b\n"));
}

#[test]
fn the_example_claude_resolver_marks_its_answer_as_a_models() {
    // A stand-in for the claude CLI: it prints a merge of line 6. No model, no network.
    let fx = fixture(|r| {
        let fake = r.join("claude");
        let body = "#!/bin/sh\ncat > \"$(dirname \"$0\")/prompt.txt\"\nprintf '```\\n'\n\
                    sed -n '/^===== MAIN/,/^===== LANDING/p' \"$(dirname \"$0\")/prompt.txt\" | sed '1d;$d' \
                    | sed 's/^A was here$/A was here and B was here/'\nprintf '```\\n'\n";
        std::fs::write(&fake, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        format!(
            "[merge.resolver]\nenabled = true\ncommand = [\"python3\", {:?}, \"--claude\", {:?}, \"--model\", \"m1\"]\n\
             verify = \"grep -q 'and B was' f00.txt\"\n",
            example("claude.py"),
            fake.to_str().unwrap()
        )
    });
    let b = collide(&fx.url);
    let v = land(&fx.url, &b);
    assert_eq!(v["status"], "landed", "{v}");
    assert_eq!(v["resolver"], "treeyard-examples/claude/m1");
    assert_eq!(v["resolution"]["verified"], true, "a model's answer never lands unverified: {v}");
    assert_eq!(read(&fx.url, "f00.txt", "main").lines().nth(5), Some(BOTH));
    let prompt = std::fs::read_to_string(fx.root.join("prompt.txt")).unwrap();
    assert!(prompt.contains("B was here") && prompt.contains("Path: f00.txt"), "{prompt}");
}

#[test]
fn lands_that_need_the_resolver_take_turns_and_all_land() {
    // Six changes append a line to one file from the same main. Without turns each landing sends
    // the others back to their start, and two rounds would not be enough for all of them.
    let fx = fixture(|_| {
        format!("[merge.resolver]\nenabled = true\ncommand = [\"python3\", {:?}]\nrounds = 2\n", example("union.py"))
    });
    let text = read(&fx.url, "f00.txt", "main");
    let ids: Vec<String> =
        (0..6).map(|i| change(&fx.url, &format!("w{i}"), "f00.txt", &format!("{text}line of w{i}\n"))).collect();
    let threads: Vec<_> = ids
        .into_iter()
        .map(|id| {
            let url = fx.url.clone();
            std::thread::spawn(move || land(&url, &id))
        })
        .collect();
    for t in threads {
        let v = t.join().unwrap();
        assert_eq!(v["status"], "landed", "{v}");
    }
    let end = read(&fx.url, "f00.txt", "main");
    for i in 0..6 {
        assert_eq!(end.matches(&format!("line of w{i}\n")).count(), 1, "{end}");
    }
    assert!(end.starts_with(&text));
}
