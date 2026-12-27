//! Access control and audit over HTTP, git smart HTTP and MCP: API tokens per agent with
//! read and write path globs, an admin token, ownership of changes, and the audit log.

mod common;

use common::*;
use serde_json::{Value, json};
use std::sync::Arc;
use treeyard::client::call_with;
use treeyard::repo::Repo;

struct Setup {
    _tmp: tempfile::TempDir,
    url: String,
    admin: String,
    data: std::path::PathBuf,
}

fn setup() -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let src = fixture_repo(
        tmp.path(),
        1,
        3,
        &[
            ("src/a.rs", "pub fn a() -> i32 {\n    1\n}\n"),
            ("docs/guide.md", "# Guide\nsee src/a.rs\n"),
            ("secret/plan.txt", "launch plan: key word sesame\n"),
        ],
    );
    let data = tmp.path().join("data");
    Repo::init(&data, &src, "main", None).unwrap();
    let repo = Arc::new(Repo::open(&data).unwrap());
    // `treeyard token create --admin` does the same on the data directory.
    let (_, admin) = repo.auth.create("root", &treeyard::auth::Grant::new(true, &["**"], &["**"])).unwrap();
    let url = spawn_server(repo);
    Setup { _tmp: tmp, url, admin, data }
}

fn ok(url: &str, token: &str, op: &str, p: Value) -> Value {
    call_with(url, Some(token), op, p).unwrap_or_else(|e| panic!("{op} failed: {e:#}"))
}

fn err(url: &str, token: Option<&str>, op: &str, p: Value) -> String {
    match call_with(url, token, op, p) {
        Ok(v) => panic!("{op} should fail, got {v}"),
        Err(e) => format!("{e:#}"),
    }
}

fn token(url: &str, admin: &str, name: &str, read: &[&str], write: &[&str]) -> String {
    let v = ok(url, admin, "token_create", json!({"name": name, "read": read, "write": write}));
    v["token"].as_str().unwrap().to_string()
}

#[test]
fn tokens_scope_reads_and_writes_and_every_write_is_audited() {
    let s = setup();
    let url = &s.url;
    // Auth is on: no token or a bad token is 401.
    assert!(err(url, None, "status", json!({})).contains("HTTP 401"));
    assert!(err(url, Some("rst_000000000000_0000"), "status", json!({})).contains("HTTP 401"));
    let agent = token(url, &s.admin, "agent-1", &["**"], &["src/**"]);
    let other = token(url, &s.admin, "agent-2", &["**"], &["src/**", "docs/**"]);
    let reader = token(url, &s.admin, "reader", &["src/**", "docs/**"], &[]);
    assert_eq!(ok(url, &agent, "whoami", json!({}))["name"], "agent-1");
    // Only admin tokens manage tokens.
    assert!(err(url, Some(&agent), "token_create", json!({"name": "x"})).contains("HTTP 403"));

    // The reader sees only its globs: read, list, tree, grep, blobs.
    assert!(err(url, Some(&reader), "read", json!({"path": "secret/plan.txt"})).contains("HTTP 403"));
    assert_eq!(ok(url, &reader, "read", json!({"path": "src/a.rs"}))["content"], "pub fn a() -> i32 {\n    1\n}\n");
    let names: Vec<String> = ok(url, &reader, "list", json!({}))["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["docs", "src"]);
    let tree = ok(url, &reader, "tree", json!({}));
    assert_eq!(tree["files"], 2);
    let hits = ok(url, &reader, "grep", json!({"pattern": "sesame|Guide"}));
    assert_eq!(hits["matches"].as_array().unwrap().len(), 1, "{hits}");
    let all = ok(url, &s.admin, "tree", json!({}));
    let secret_blob = all["entries"].as_array().unwrap().iter().find(|e| e[0] == "secret/plan.txt").unwrap()[2].clone();
    assert!(err(url, Some(&reader), "blobs", json!({"ids": [secret_blob]})).contains("HTTP 403"));
    // A read-only token cannot open a change.
    assert!(err(url, Some(&reader), "open_change", json!({"intent": "try"})).contains("read-only"));

    // agent-1 acts as itself and writes only src/**.
    assert!(
        err(url, Some(&agent), "open_change", json!({"agent": "agent-9", "intent": "spoof"}))
            .contains("may not act as agent agent-9")
    );
    let ch = ok(url, &agent, "open_change", json!({"intent": "bump a", "model": "sim-model", "session": "sess-7"}));
    assert_eq!(ch["agent"], "agent-1");
    let id = ch["id"].as_str().unwrap().to_string();
    let denied =
        err(url, Some(&agent), "apply", json!({"change": id, "edits": [{"path": "README.md", "content": "hacked\n"}]}));
    assert!(denied.contains("HTTP 403") && denied.contains("README.md"), "{denied}");
    ok(
        url,
        &agent,
        "apply",
        json!({"change": id, "edits": [{"path": "src/a.rs", "replace": {"old": "1\n", "new": "2\n"}}]}),
    );
    // agent-2 may write src/** too, but not agent-1's change.
    assert!(err(url, Some(&other), "land", json!({"change": id})).contains("belongs to agent-1"));
    let landed = ok(url, &agent, "land", json!({"change": id}));
    assert_eq!(landed["status"], "landed");

    // Revoked tokens stop working at once.
    let tokens = ok(url, &s.admin, "token_list", json!({}));
    let id2 = tokens["tokens"].as_array().unwrap().iter().find(|t| t["name"] == "agent-2").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!tokens.to_string().contains(&other), "token_list never shows a secret");
    ok(url, &s.admin, "token_revoke", json!({"id": id2}));
    assert!(err(url, Some(&other), "status", json!({})).contains("revoked"));

    // The audit log: who, model, session, intent, paths, changeset, commit, and the denials.
    assert!(err(url, Some(&reader), "audit", json!({})).contains("HTTP 403"));
    let a = ok(url, &s.admin, "audit", json!({"agent": "agent-1"}));
    let rows = a["entries"].as_array().unwrap();
    let land = rows.iter().find(|r| r["op"] == "land").expect("land row");
    assert_eq!(land["actor"], "agent-1");
    assert_eq!(
        (land["model"].as_str(), land["session"].as_str(), land["intent"].as_str()),
        (Some("sim-model"), Some("sess-7"), Some("bump a"))
    );
    assert_eq!(land["paths"], json!(["src/a.rs"]));
    assert_eq!(land["status"], "landed");
    assert_eq!(land["changeset"], landed["changeset"]);
    assert_eq!(land["commit"], landed["commit"]);
    let deny = rows.iter().find(|r| r["op"] == "apply" && r["status"] == "denied").expect("denied apply row");
    assert_eq!(deny["paths"], json!(["README.md"]));
    let by_path = ok(url, &s.admin, "audit", json!({"path": "src", "status": "landed"}));
    assert_eq!(by_path["entries"].as_array().unwrap().len(), 1);
    let denials = ok(url, &s.admin, "audit", json!({"status": "denied"}));
    let ops: Vec<(&str, &str)> = denials["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["actor"].as_str().unwrap(), r["op"].as_str().unwrap()))
        .collect();
    for want in [
        ("reader", "read"),
        ("reader", "open_change"),
        ("agent-1", "open_change"),
        ("agent-1", "apply"),
        ("agent-2", "land"),
        ("agent-1", "token_create"),
        ("reader", "blobs"),
    ] {
        assert!(ops.contains(&want), "{want:?} missing from denials {ops:?}");
    }
    let created = ok(url, &s.admin, "audit", json!({"op": "token_create"}));
    assert!(!created.to_string().contains(&agent), "the audit log never holds a secret");
    assert!(s.data.join("treeyard.db").exists());
}

#[test]
fn git_over_http_needs_a_token_and_push_obeys_write_globs() {
    let s = setup();
    let url = &s.url;
    let agent = token(url, &s.admin, "agent-1", &["**"], &["src/**"]);
    let reader = token(url, &s.admin, "reader", &["src/**"], &[]);
    let tmp = tempfile::tempdir().unwrap();
    let host = url.trim_start_matches("http://");
    let (cloned, _, e) = git_status(tmp.path(), &["clone", "-q", &format!("{url}/git"), "anon"]);
    assert!(!cloned && (e.contains("401") || e.contains("Authentication") || e.contains("could not read")), "{e}");
    let (cloned, _, e) = git_status(tmp.path(), &["clone", "-q", &format!("http://x:{reader}@{host}/git"), "partial"]);
    assert!(!cloned && e.contains("403"), "a partial reader may not clone: {e}");
    let with = format!("http://x:{agent}@{host}/git");
    git(tmp.path(), &["clone", "-q", &with, "w"]);
    let w = tmp.path().join("w");
    std::fs::write(w.join("f00.txt"), "changed by a person\n").unwrap();
    git(&w, &["commit", "-qam", "edit f00"]);
    let (pushed, _, e) = git_status(&w, &["push", "-q", "origin", "main"]);
    assert!(!pushed && e.contains("may not write f00.txt"), "{e}");
    git(&w, &["reset", "-q", "--hard", "origin/main"]);
    std::fs::write(w.join("src/a.rs"), "pub fn a() -> i32 {\n    3\n}\n").unwrap();
    git(&w, &["commit", "-qam", "edit a"]);
    git(&w, &["push", "-q", "origin", "main"]);
    let rows = ok(url, &s.admin, "audit", json!({"op": "push"}));
    let st: Vec<&str> = rows["entries"].as_array().unwrap().iter().map(|r| r["status"].as_str().unwrap()).collect();
    assert_eq!(st, vec!["landed", "denied"]);
    assert_eq!(rows["entries"][0]["paths"], json!(["src/a.rs"]));
    assert_eq!(rows["entries"][0]["actor"], "agent-1");
}

#[test]
fn mcp_bridge_sends_the_token_from_the_environment() {
    let s = setup();
    let agent = token(&s.url, &s.admin, "agent-mcp", &["**"], &["src/**"]);
    use std::io::Write;
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_treeyard"))
        .args(["mcp", "--url", &s.url])
        .env("TREEYARD_TOKEN", &agent)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for m in [
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "whoami", "arguments": {}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "blame", "arguments": {"path": "src/a.rs"}}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "token_list", "arguments": {}}}),
        ] {
            writeln!(stdin, "{m}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    let replies: Vec<Value> =
        String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap().to_string();
    let who: Value = serde_json::from_str(&text(0)).unwrap();
    assert_eq!(who["name"], "agent-mcp");
    let blame: Value = serde_json::from_str(&text(1)).unwrap();
    assert_eq!(blame["lines"], 3);
    assert_eq!(replies[2]["result"]["isError"], true);
    assert!(text(2).contains("403"));
}

fn token_with(url: &str, admin: &str, p: Value) -> (String, String) {
    let v = ok(url, admin, "token_create", p);
    (v["id"].as_str().unwrap().to_string(), v["token"].as_str().unwrap().to_string())
}

#[test]
fn a_token_expires_and_the_refusal_is_audited() {
    let s = setup();
    let url = &s.url;
    let (id, tok) = token_with(url, &s.admin, json!({"name": "short", "write": ["**"], "expires_s": 2}));
    let me = ok(url, &tok, "whoami", json!({}));
    assert!(me["expires"].as_i64().unwrap() > 0 && me["ops"].is_null(), "{me}");
    let list = ok(url, &s.admin, "token_list", json!({}));
    let row =
        |list: &Value| list["tokens"].as_array().unwrap().iter().find(|t| t["id"] == id.as_str()).cloned().unwrap();
    assert_eq!(row(&list)["state"], "active");
    assert!(list["tokens"].as_array().unwrap().iter().any(|t| t["name"] == "root" && t["expires"].is_null()));
    std::thread::sleep(std::time::Duration::from_millis(2200));
    let e = err(url, Some(&tok), "status", json!({}));
    assert!(e.contains("HTTP 401") && e.contains("token expired"), "{e}");
    // Told apart from a token the server does not know and from a revoked one.
    let forged = format!("rst_{id}_{}", "0".repeat(32));
    assert!(!err(url, Some(&forged), "status", json!({})).contains("expired"));
    assert_eq!(row(&ok(url, &s.admin, "token_list", json!({})))["state"], "expired");
    let rows = ok(url, &s.admin, "audit", json!({"actor": "short", "status": "denied"}));
    assert_eq!(rows["entries"][0]["detail"], "token expired", "{rows}");
    assert_eq!(rows["entries"][0]["op"], "status");
    assert_eq!(rows["entries"][0]["token"], id.as_str());
    // Git with the expired token is refused, clone and push alike.
    let tmp = tempfile::tempdir().unwrap();
    let host = url.trim_start_matches("http://");
    let (cloned, _, e) = git_status(tmp.path(), &["clone", "-q", &format!("http://x:{tok}@{host}/git"), "c"]);
    assert!(!cloned, "{e}");
    git(tmp.path(), &["clone", "-q", &format!("http://x:{}@{host}/git", s.admin), "w"]);
    let w = tmp.path().join("w");
    std::fs::write(w.join("f00.txt"), "late\n").unwrap();
    git(&w, &["commit", "-qam", "late"]);
    let (pushed, _, e) = git_status(&w, &["push", "-q", &format!("http://x:{tok}@{host}/git"), "main"]);
    assert!(!pushed, "{e}");
    assert!(ok(url, &s.admin, "audit", json!({"op": "git_push", "status": "denied"}))["entries"][0].is_object());
    // The secret is in no row.
    let all =
        ok(url, &s.admin, "audit", json!({})).to_string() + &ok(url, &s.admin, "token_list", json!({})).to_string();
    assert!(!all.contains(tok.rsplit('_').next().unwrap()));
}

#[test]
fn a_server_whose_tokens_all_expired_stays_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let src = fixture_repo(tmp.path(), 1, 3, &[]);
    let data = tmp.path().join("data");
    Repo::init(&data, &src, "main", None).unwrap();
    let repo = Arc::new(Repo::open(&data).unwrap());
    let grant = treeyard::auth::Grant {
        expires: Some(treeyard::repo::now() + 1),
        ..treeyard::auth::Grant::new(true, &["**"], &["**"])
    };
    let (_, only) = repo.auth.create("root", &grant).unwrap();
    let url = spawn_server(repo);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    assert!(err(&url, Some(&only), "status", json!({})).contains("token expired"));
    assert!(err(&url, None, "status", json!({})).contains("HTTP 401"), "no token must not mean an open server");
}

#[test]
fn rotate_gives_a_new_secret_with_the_same_grant() {
    let s = setup();
    let url = &s.url;
    let p = json!({"name": "agent-1", "read": ["**"], "write": ["src/**"], "ops": ["read", "open_change", "apply"],
        "expires_s": 3600});
    let (id, old) = token_with(url, &s.admin, p);
    assert!(err(url, Some(&old), "token_rotate", json!({"id": id})).contains("HTTP 403"), "admin only");
    let v = ok(url, &s.admin, "token_rotate", json!({"id": id}));
    let new = v["token"].as_str().unwrap();
    assert_eq!(v["replaces"], id.as_str());
    let e = err(url, Some(&old), "whoami", json!({}));
    assert!(e.contains("HTTP 401") && e.contains("revoked"), "{e}");
    let me = ok(url, new, "whoami", json!({}));
    assert_eq!(me["name"], "agent-1");
    assert_eq!(me["write"], json!(["src/**"]));
    assert_eq!(me["ops"], json!(["read", "open_change", "apply"]));
    assert!(me["expires"].as_i64().unwrap() > treeyard::repo::now() + 3000);
    let rows = ok(url, &s.admin, "audit", json!({"op": "token_rotate"}));
    assert!(rows["entries"][0]["detail"].as_str().unwrap().contains("agent-1"), "{rows}");
    assert!(!rows.to_string().contains(new.rsplit('_').next().unwrap()));
}

#[test]
fn ops_limit_a_token_to_its_operations() {
    let s = setup();
    let url = &s.url;
    // An agent that opens changes and edits, but does not land.
    let p = json!({"name": "editor", "write": ["**"], "ops": ["read", "inspect", "open_change", "apply"]});
    let (_, editor) = token_with(url, &s.admin, p);
    let ch = ok(url, &editor, "open_change", json!({"intent": "edit a"}));
    let id = ch["id"].as_str().unwrap();
    ok(
        url,
        &editor,
        "apply",
        json!({"change": id, "edits": [{"path": "src/a.rs", "content": "pub fn a() -> i32 {\n    2\n}\n"}]}),
    );
    ok(url, &editor, "change", json!({"change": id}));
    let e = err(url, Some(&editor), "land", json!({"change": id}));
    assert!(e.contains("HTTP 403") && e.contains("may not call land"), "{e}");
    let rows = ok(url, &s.admin, "audit", json!({"actor": "editor", "status": "denied"}));
    assert_eq!(rows["entries"][0]["op"], "land", "{rows}");
    assert_eq!(rows["entries"][0]["change"], id);
    // A push is a land, so git does not get around the scope.
    let tmp = tempfile::tempdir().unwrap();
    let host = url.trim_start_matches("http://");
    git(tmp.path(), &["clone", "-q", &format!("http://x:{editor}@{host}/git"), "w"]);
    let w = tmp.path().join("w");
    std::fs::write(w.join("f00.txt"), "pushed\n").unwrap();
    git(&w, &["commit", "-qam", "push"]);
    let (pushed, _, e) = git_status(&w, &["push", "-q", "origin", "main"]);
    assert!(!pushed && e.contains("403"), "{e}");
    // A reviewer: reads, nothing else. Token calls need admin whatever the ops say.
    let (_, reviewer) = token_with(url, &s.admin, json!({"name": "reviewer", "ops": ["read", "history", "access"]}));
    ok(url, &reviewer, "read", json!({"path": "src/a.rs"}));
    ok(url, &reviewer, "whoami", json!({}));
    assert!(err(url, Some(&reviewer), "open_change", json!({"intent": "x"})).contains("HTTP 403"));
    assert!(err(url, Some(&reviewer), "token_create", json!({"name": "x"})).contains("admin"));
    // A CI token: admin, but only the two landing jobs.
    let (_, ci) = token_with(url, &s.admin, json!({"name": "ci", "admin": true, "ops": ["queue_run", "test_main"]}));
    assert!(err(url, Some(&ci), "token_list", json!({})).contains("may not call token_list"));
    assert_eq!(ok(url, &ci, "queue_run", json!({}))["status"], "idle");
    // An unknown name is refused at creation.
    assert!(err(url, Some(&s.admin), "token_create", json!({"name": "x", "ops": ["fly"]})).contains("neither"));
    // The land goes through with a token that may.
    let ch2 = ok(url, &s.admin, "change", json!({"change": id}));
    assert_eq!(ch2["state"], "open");
}

#[test]
fn the_cli_creates_lists_and_rotates_tokens_with_expiry_and_ops() {
    let s = setup();
    let bin = env!("CARGO_BIN_EXE_treeyard");
    let data = s.data.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = std::process::Command::new(bin).args(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    let (okay, tok, e) =
        run(&["token", "create", "--data", data, "--name", "ci-1", "--expires", "30d", "--ops", "read,change"]);
    assert!(okay && tok.starts_with("rst_"), "{e}");
    let me = ok(&s.url, &tok, "whoami", json!({}));
    assert_eq!(me["ops"], json!(["read", "change"]));
    let left = me["expires"].as_i64().unwrap() - treeyard::repo::now();
    assert!((30 * 86_400 - 60..=30 * 86_400).contains(&left), "{left}");
    let (okay, list, _) = run(&["token", "list", "--data", data]);
    let list: Value = serde_json::from_str(&list).unwrap();
    let row = list["tokens"].as_array().unwrap().iter().find(|t| t["name"] == "ci-1").unwrap().clone();
    assert!(okay && row["state"] == "active" && row["ops"] == json!(["read", "change"]), "{row}");
    assert!(!list.to_string().contains(tok.rsplit('_').next().unwrap()));
    let (okay, new, e) =
        run(&["token", "rotate", "--data", data, row["id"].as_str().unwrap(), "--expires", "2099-01-01"]);
    assert!(okay && new.starts_with("rst_") && new != tok, "{e}");
    assert!(err(&s.url, Some(&tok), "whoami", json!({})).contains("revoked"));
    assert_eq!(ok(&s.url, &new, "whoami", json!({}))["expires"], 4_070_908_800_i64);
    for bad in [vec!["--expires", "yesterday"], vec!["--ops", "fly"]] {
        let mut args = vec!["token", "create", "--data", data, "--name", "bad"];
        args.extend(bad);
        assert!(!run(&args).0);
    }
}
