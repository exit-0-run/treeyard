//! TLS: `treeyard serve --tls-cert --tls-key` and clients that trust a private CA through
//! `TREEYARD_CA_FILE` (git: `GIT_SSL_CAINFO`). The certificate is self-signed and made in the test.

mod common;

use common::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use treeyard::repo::Repo;

const BIN: &str = env!("CARGO_BIN_EXE_treeyard");

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    data: PathBuf,
    cert: PathBuf,
    key: PathBuf,
}

/// A repo and a self-signed certificate for 127.0.0.1 and localhost.
fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let src = fixture_repo(&root, 2, 5, &[]);
    let data = root.join("data");
    Repo::init(&data, &src, "main", None).unwrap();
    let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string(), "localhost".to_string()]).unwrap();
    let (cert, key) = (root.join("cert.pem"), root.join("key.pem"));
    std::fs::write(&cert, made.cert.pem()).unwrap();
    std::fs::write(&key, made.key_pair.serialize_pem()).unwrap();
    World { _tmp: tmp, root, data, cert, key }
}

struct Server {
    child: Child,
    port: u16,
    /// What the server wrote to stderr until it listened.
    banner: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `treeyard serve` with `args` on a free port of `host` and waits until it listens.
fn serve(w: &World, host: &str, args: &[&str]) -> Server {
    let mut child = Command::new(BIN)
        .args(["serve", "--data", w.data.to_str().unwrap(), "--addr", &format!("{host}:0")])
        .args(args)
        .env_remove("TREEYARD_TLS_CERT")
        .env_remove("TREEYARD_TLS_KEY")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let (mut banner, mut port) = (String::new(), 0);
    let t = Instant::now();
    while port == 0 {
        let mut line = String::new();
        assert!(err.read_line(&mut line).unwrap() > 0, "the server exited: {banner}");
        assert!(t.elapsed() < Duration::from_secs(20), "{banner}");
        if let Some(rest) = line.split("listening on ").nth(1) {
            let at = rest.split_whitespace().next().unwrap();
            port = at.rsplit(':').next().unwrap().parse().unwrap();
        }
        banner.push_str(&line);
    }
    // Keep reading so the server never blocks on a full pipe.
    std::thread::spawn(move || {
        let mut sink = Vec::new();
        let _ = err.read_to_end(&mut sink);
    });
    Server { child, port, banner }
}

fn tls_args(w: &World) -> Vec<&str> {
    vec!["--tls-cert", w.cert.to_str().unwrap(), "--tls-key", w.key.to_str().unwrap()]
}

/// `treeyard call` as a separate process (the CA file is read from the environment once).
fn cli(url: &str, ca: Option<&Path>, op: &str, p: Value) -> (bool, String, String) {
    let mut cmd = Command::new(BIN);
    cmd.args(["call", op, &p.to_string(), "--url", url]).env("TREEYARD_RETRIES", "0").env_remove("TREEYARD_CA_FILE");
    if let Some(ca) = ca {
        cmd.env("TREEYARD_CA_FILE", ca);
    }
    let out = cmd.output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// An HTTP client of the test that trusts the test certificate.
fn agent(w: &World) -> ureq::Agent {
    ureq::AgentBuilder::new().tls_config(treeyard::tls::client_config(&w.cert).unwrap()).build()
}

#[test]
fn the_api_answers_over_https_to_a_client_that_trusts_the_ca() {
    let w = world();
    let s = serve(&w, "127.0.0.1", &tls_args(&w));
    assert!(s.banner.contains("https://127.0.0.1:"), "{}", s.banner);
    let url = format!("https://127.0.0.1:{}", s.port);
    let (ok, out, err) = cli(&url, Some(&w.cert), "status", json!({}));
    assert!(ok, "{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["files"], 2, "{v}");
    // The same name the certificate was made for, by host name.
    let (ok, _, err) = cli(&format!("https://localhost:{}", s.port), Some(&w.cert), "status", json!({}));
    assert!(ok, "{err}");

    // Without the CA the certificate is not trusted, and nothing turns the check off.
    let (ok, _, err) = cli(&url, None, "status", json!({}));
    assert!(!ok && (err.contains("certificate") || err.contains("UnknownIssuer")), "{err}");
    // A CA file that cannot be read is an error, not a fallback.
    let (ok, _, err) = cli(&url, Some(&w.root.join("missing.pem")), "status", json!({}));
    assert!(!ok && err.contains("TREEYARD_CA_FILE"), "{err}");
    // Another CA does not vouch for this server.
    let other = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let other_pem = w.root.join("other.pem");
    std::fs::write(&other_pem, other.cert.pem()).unwrap();
    let (ok, _, err) = cli(&url, Some(&other_pem), "status", json!({}));
    assert!(!ok, "{err}");
    // Plain HTTP to the TLS port gets no API answer.
    let (ok, _, _) = cli(&format!("http://127.0.0.1:{}", s.port), None, "status", json!({}));
    assert!(!ok);
}

#[test]
fn a_change_lands_over_https_with_a_token() {
    let w = world();
    let d = w.data.to_str().unwrap();
    let out = Command::new(BIN).args(["token", "create", "--data", d, "--name", "agent-1", "--write", "**"]).output();
    let token = String::from_utf8(out.unwrap().stdout).unwrap().trim().to_string();
    let s = serve(&w, "127.0.0.1", &tls_args(&w));
    let url = format!("https://127.0.0.1:{}", s.port);
    let a = agent(&w);
    let call = |op: &str, p: Value| -> Result<Value, String> {
        match a.post(&format!("{url}/api/{op}")).set("Authorization", &format!("Bearer {token}")).send_json(p) {
            Ok(r) => Ok(r.into_json().unwrap()),
            Err(e) => Err(e.to_string()),
        }
    };
    let ch = call("open_change", json!({"intent": "over tls"})).unwrap();
    let id = ch["id"].as_str().unwrap();
    call("apply", json!({"change": id, "edits": [{"path": "f00.txt", "content": "tls\n"}]})).unwrap();
    assert_eq!(call("land", json!({"change": id})).unwrap()["status"], "landed");
    assert!(a.post(&format!("{url}/api/status")).send_json(json!({})).is_err(), "no token: 401");
}

#[test]
fn git_clones_and_pushes_over_https_with_its_own_ca_setting() {
    let w = world();
    let s = serve(&w, "127.0.0.1", &tls_args(&w));
    let url = format!("https://127.0.0.1:{}/git", s.port);
    let git_ca = |dir: &Path, args: &[&str], ca: Option<&Path>| {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir)
            .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .env_remove("GIT_SSL_NO_VERIFY")
            .env("GIT_TERMINAL_PROMPT", "0");
        match ca {
            Some(ca) => cmd.env("GIT_SSL_CAINFO", ca),
            None => cmd.env_remove("GIT_SSL_CAINFO"),
        };
        let out = cmd.output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let (ok, err) = git_ca(&w.root, &["clone", "-q", &url, "untrusted"], None);
    assert!(!ok, "git must not trust the self-signed certificate by itself: {err}");
    let (ok, err) = git_ca(&w.root, &["clone", "-q", &url, "c"], Some(&w.cert));
    assert!(ok, "{err}");
    let c = w.root.join("c");
    assert_eq!(std::fs::read_to_string(c.join("f00.txt")).unwrap().lines().count(), 5);
    std::fs::write(c.join("f01.txt"), "pushed over tls\n").unwrap();
    assert!(git_ca(&c, &["commit", "-qam", "edit f01"], Some(&w.cert)).0);
    let (ok, err) = git_ca(&c, &["push", "-q", "origin", "main"], Some(&w.cert));
    assert!(ok, "{err}");
    let (ok, out, err) =
        cli(&format!("https://127.0.0.1:{}", s.port), Some(&w.cert), "read", json!({"path": "f01.txt"}));
    assert!(ok && out.contains("pushed over tls"), "{out}{err}");
}

#[test]
fn mcp_and_the_event_stream_work_over_tls() {
    let w = world();
    let s = serve(&w, "127.0.0.1", &tls_args(&w));
    let url = format!("https://127.0.0.1:{}", s.port);
    let a = agent(&w);
    // MCP over HTTP.
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let v: Value = a.post(&format!("{url}/mcp?tools=agent")).send_json(list).unwrap().into_json().unwrap();
    assert!(v["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "land"), "{v}");
    let call =
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "status", "arguments": {}}});
    let v: Value = a.post(&format!("{url}/mcp")).send_json(call).unwrap().into_json().unwrap();
    assert!(v["result"]["content"][0]["text"].as_str().unwrap().contains("\"files\""), "{v}");
    // The stdio bridge against the HTTPS server.
    let mut bridge = Command::new(BIN)
        .args(["mcp", "--url", &url, "--agent", "a"])
        .env("TREEYARD_CA_FILE", &w.cert)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let call =
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "status", "arguments": {}}});
    writeln!(bridge.stdin.as_mut().unwrap(), "{call}").unwrap();
    let mut line = String::new();
    BufReader::new(bridge.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    assert!(line.contains("files") && !line.contains("\"isError\":true"), "{line}");
    let _ = bridge.kill();
    let _ = bridge.wait();

    // Server-sent events: an event made now arrives on a stream opened over TLS.
    let resp = a.get(&format!("{url}/api/events?since=0")).call().unwrap();
    assert!(resp.header("content-type").unwrap().starts_with("text/event-stream"));
    let mut lines = BufReader::new(resp.into_reader());
    a.post(&format!("{url}/api/open_change"))
        .send_json(json!({"agent": "a", "intent": "seen over tls", "paths": ["f00.txt"]}))
        .unwrap();
    a.post(&format!("{url}/api/open_change"))
        .send_json(json!({"agent": "b", "intent": "b", "paths": ["f00.txt"]}))
        .unwrap();
    let t = Instant::now();
    let mut seen = String::new();
    while !seen.contains("intent_overlap") {
        assert!(t.elapsed() < Duration::from_secs(20), "no event over TLS: {seen}");
        let mut l = String::new();
        if lines.read_line(&mut l).unwrap() == 0 {
            break;
        }
        seen.push_str(&l);
    }
    assert!(seen.contains("intent_overlap"), "{seen}");
}

#[test]
fn half_a_tls_setup_or_a_bad_file_stops_the_start() {
    let w = world();
    let d = w.data.to_str().unwrap();
    let start = |args: &[&str], env: &[(&str, &str)]| {
        let out = Command::new(BIN)
            .args(["serve", "--data", d, "--addr", "127.0.0.1:0"])
            .args(args)
            .env_remove("TREEYARD_TLS_CERT")
            .env_remove("TREEYARD_TLS_KEY")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let (cert, key) = (w.cert.to_str().unwrap(), w.key.to_str().unwrap());
    let (ok, err) = start(&["--tls-cert", cert], &[]);
    assert!(!ok && err.contains("--tls-cert needs --tls-key"), "{err}");
    let (ok, err) = start(&["--tls-key", key], &[]);
    assert!(!ok && err.contains("--tls-key needs --tls-cert"), "{err}");
    let (ok, err) = start(&[], &[("TREEYARD_TLS_CERT", cert)]);
    assert!(!ok && err.contains("needs --tls-key"), "the environment variables count as the flags: {err}");
    // The key in place of the certificate, a missing file, and a key of another certificate.
    let (ok, err) = start(&["--tls-cert", key, "--tls-key", key], &[]);
    assert!(!ok && err.contains("holds no certificate"), "{err}");
    let (ok, err) = start(&["--tls-cert", cert, "--tls-key", "/no/such/key.pem"], &[]);
    assert!(!ok && err.contains("/no/such/key.pem"), "{err}");
    let other = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let other_key = w.root.join("other-key.pem");
    std::fs::write(&other_key, other.key_pair.serialize_pem()).unwrap();
    let (ok, err) = start(&["--tls-cert", cert, "--tls-key", other_key.to_str().unwrap()], &[]);
    assert!(!ok && err.contains("do not make a usable certificate"), "{err}");
}

#[test]
fn tokens_on_a_public_address_need_tls_or_plaintext_ok() {
    let w = world();
    let d = w.data.to_str().unwrap();
    assert!(
        Command::new(BIN)
            .args(["token", "create", "--data", d, "--name", "root", "--admin"])
            .output()
            .unwrap()
            .status
            .success()
    );
    // Plain HTTP beyond loopback: the server does not start.
    let out = Command::new(BIN).args(["serve", "--data", d, "--addr", "0.0.0.0:0"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.contains("refusing to serve 0.0.0.0:0 over plain HTTP"), "{err}");
    assert!(err.contains("--plaintext-ok"), "{err}");
    // With --plaintext-ok it starts and says that tokens travel in clear text.
    let s = serve(&w, "0.0.0.0", &["--plaintext-ok"]);
    assert!(s.banner.contains("WARNING: tokens travel in clear text"), "{}", s.banner);
    drop(s);
    // With TLS, or on loopback, there is nothing to warn about.
    let s = serve(&w, "0.0.0.0", &tls_args(&w));
    assert!(!s.banner.contains("WARNING"), "{}", s.banner);
    drop(s);
    let s = serve(&w, "127.0.0.1", &[]);
    assert!(!s.banner.contains("WARNING"), "{}", s.banner);
}
