//! `workspace exec --sandbox`: each wall, tried from inside.
#![cfg(target_os = "macos")]

mod common;

use common::{fixture_repo, spawn_server};
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use treeyard::repo::Repo;

struct Box_ {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    url: String,
    /// The workspace directory.
    dir: PathBuf,
}

fn setup() -> Box_ {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let src = fixture_repo(&root, 2, 3, &[]);
    let data = root.join("data");
    Repo::init(&data, &src, "main", None).unwrap();
    let url = spawn_server(Arc::new(Repo::open(&data).unwrap()));
    let home = root.join("node");
    let b = Box_ { _tmp: tmp, root, home, url, dir: PathBuf::new() };
    let out = b.treeyard(&["workspace", "create", "w", "--agent", "a"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = b.treeyard(&["workspace", "path", "w"]).output().unwrap();
    let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    Box_ { dir, ..b }
}

impl Box_ {
    fn treeyard(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_treeyard"));
        c.args(args).env("TREEYARD_HOME", &self.home).env("TREEYARD_URL", &self.url);
        c
    }

    /// `workspace exec w --sandbox --no-sync FLAGS -- sh -c SCRIPT`.
    fn command(&self, flags: &[&str], script: &str) -> Command {
        let mut args = vec!["workspace", "exec", "w", "--sandbox", "--no-sync"];
        args.extend(flags);
        args.extend(["--", "/bin/sh", "-c", script]);
        self.treeyard(&args)
    }

    fn sh(&self, flags: &[&str], script: &str) -> Output {
        self.command(flags, script).output().unwrap()
    }
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn errs(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn alive(pid: &str) -> bool {
    let pid: i32 = pid.trim().parse().expect("a pid");
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn wait_for(path: &Path) -> String {
    let t = Instant::now();
    loop {
        if let Ok(s) = fs::read_to_string(path)
            && s.ends_with('\n')
        {
            return s;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_command_works_in_the_workspace_and_its_output_and_exit_code_pass_through() {
    let b = setup();
    let o = b.sh(&[], "cat f01.txt | head -1; echo made > new.txt; echo to-err >&2; pwd; exit 7");
    assert_eq!(code(&o), 7, "{}", errs(&o));
    assert_eq!(out(&o), format!("file 1 line 0\n{}\n", b.dir.display()));
    assert_eq!(errs(&o), "to-err\n");
    assert_eq!(fs::read_to_string(b.dir.join("new.txt")).unwrap(), "made\n");
    // Its own temp dir is there and writable, and gone afterwards.
    let o = b.sh(&[], "echo x > \"$TMPDIR/t\" && cat \"$TMPDIR/t\" && echo \"$TMPDIR\" && echo y > \"$HOME/.rc\"");
    assert_eq!(code(&o), 0, "{}", errs(&o));
    let tmp = out(&o).lines().nth(1).unwrap().to_string();
    assert!(!Path::new(&tmp).exists(), "{tmp} is still there");
}

#[test]
fn a_read_outside_is_refused() {
    let b = setup();
    fs::write(b.root.join("secret.txt"), "secret\n").unwrap();
    let secret = b.root.join("secret.txt");
    let home = std::env::var("HOME").unwrap();
    for script in [
        format!("cat {}", secret.display()),
        format!("ls {}", b.root.display()),
        format!("ls {home}"),
        "cat /etc/passwd".to_string(),
        format!("cat {}", b.home.join("meta/w.json").display()),
    ] {
        let o = b.sh(&[], &script);
        assert_ne!(code(&o), 0, "{script}: {}", out(&o));
        assert!(errs(&o).contains("Operation not permitted"), "{script}: {}", errs(&o));
        assert!(!out(&o).contains("secret"), "{script}");
    }
    // The same file through --ro: read, not written.
    let o = b.sh(&["--ro", secret.to_str().unwrap()], &format!("cat {0}; echo x >> {0}", secret.display()));
    assert_eq!(out(&o), "secret\n");
    assert_ne!(code(&o), 0);
    assert_eq!(fs::read_to_string(&secret).unwrap(), "secret\n");
}

#[test]
fn what_the_caller_holds_open_or_knows_does_not_leak_in() {
    let b = setup();
    let secret = b.root.join("secret.txt");
    fs::write(&secret, "secret\n").unwrap();
    // A file the caller had open when it started treeyard (descriptor 3).
    let exe = env!("CARGO_BIN_EXE_treeyard");
    let o = Command::new("/bin/sh")
        .args([
            "-c",
            &format!("exec {exe} workspace exec w --sandbox --no-sync -- /bin/sh -c 'cat <&3' 3< {}", secret.display()),
        ])
        .env("TREEYARD_HOME", &b.home)
        .env("TREEYARD_URL", &b.url)
        .output()
        .unwrap();
    assert_eq!(out(&o), "", "{}", errs(&o));
    assert_ne!(code(&o), 0);
    // The user's process list; plain machine facts are open.
    let o = b.sh(&[], "/usr/sbin/sysctl -n hw.ncpu && uname -n");
    assert_eq!(code(&o), 0, "{}", errs(&o));
    let o = b.sh(&[], "/bin/ps ax");
    assert_ne!(code(&o), 0);
    assert_eq!(out(&o), "");
    // What the user installed beside the system.
    let o = b.sh(&[], "ls /usr/local");
    assert_ne!(code(&o), 0);
    // A hard link to a read-only file would be a second, writable name for it.
    let o = b.sh(&["--ro", secret.to_str().unwrap()], &format!("ln {} twin && echo x >> twin", secret.display()));
    assert_ne!(code(&o), 0);
    assert_eq!(fs::read_to_string(&secret).unwrap(), "secret\n");
    // A --ro path inside the workspace stays read-only, and one that holds the workspace is refused.
    let inner = b.dir.join("f01.txt");
    let o = b.sh(&["--ro", inner.to_str().unwrap()], "cat f01.txt | head -1; echo x >> f01.txt");
    assert_eq!(out(&o), "file 1 line 0\n");
    assert_ne!(code(&o), 0);
    assert_eq!(code(&b.sh(&["--ro", b.root.to_str().unwrap()], "true")), 125);
    // Moving a directory above a read-only path would give the path a new, unprotected name.
    fs::create_dir(b.dir.join("keep")).unwrap();
    fs::write(b.dir.join("keep/fixed.txt"), "fixed\n").unwrap();
    let fixed = b.dir.join("keep/fixed.txt");
    let o = b.sh(&["--ro", fixed.to_str().unwrap()], "mv keep moved && echo x >> moved/fixed.txt");
    assert_ne!(code(&o), 0);
    assert_eq!(fs::read_to_string(&fixed).unwrap(), "fixed\n");
    let o = b.sh(&[], "mv .treeyard gone; ls .treeyard/env");
    assert_eq!(code(&o), 0, "{}", errs(&o));
    // A descriptor with a high number, past a lowered limit of open files.
    let script = format!(
        "exec 9< {}; ulimit -n 8; exec {exe} workspace exec w --sandbox --no-sync -- /bin/sh -c 'cat <&9'",
        secret.display()
    );
    let o = Command::new("/bin/sh")
        .args(["-c", &script])
        .env("TREEYARD_HOME", &b.home)
        .env("TREEYARD_URL", &b.url)
        .output()
        .unwrap();
    assert_eq!(out(&o), "", "{}", errs(&o));
    // A command that itself exits 125 ran: the workspace is synced like after any other.
    let o = b
        .treeyard(&["workspace", "exec", "w", "--sandbox", "--", "/bin/sh", "-c", "echo c > c.txt; exit 125"])
        .output()
        .unwrap();
    assert_eq!(code(&o), 125);
    assert!(errs(&o).contains("c.txt") && !errs(&o).contains("did not run"), "{}", errs(&o));
    for bad in ["NaN", "inf", "-1"] {
        let o = b
            .treeyard(&["workspace", "exec", "w", "--sandbox", &format!("--timeout={bad}"), "--", "true"])
            .output()
            .unwrap();
        assert_eq!(code(&o), 2, "{bad}: {}", errs(&o));
    }
}

#[test]
fn a_write_outside_is_refused() {
    let b = setup();
    let target = b.root.join("made-outside.txt");
    let o = b.sh(&[], &format!("echo x > {}", target.display()));
    assert_ne!(code(&o), 0);
    assert!(!target.exists());
    let o = b.sh(&[], "echo x > /tmp/treeyard-sandbox-test-escape");
    assert_ne!(code(&o), 0);
    assert!(!Path::new("/tmp/treeyard-sandbox-test-escape").exists());
    // The workspace's own records are closed for writing too.
    let o = b.sh(&[], "echo x >> .treeyard/env");
    assert_ne!(code(&o), 0, "{}", errs(&o));
    let o = b.sh(&[], "rm -rf .treeyard; ls .treeyard/env");
    assert_eq!(code(&o), 0, "{}", errs(&o));
    // A --rw path is open.
    let store = b.root.join("store");
    fs::create_dir(&store).unwrap();
    let o = b.sh(&["--rw", store.to_str().unwrap()], &format!("echo kept > {}/k", store.display()));
    assert_eq!(code(&o), 0, "{}", errs(&o));
    assert_eq!(fs::read_to_string(store.join("k")).unwrap(), "kept\n");
}

#[test]
fn a_symbolic_link_does_not_lead_out() {
    let b = setup();
    let secret = b.root.join("secret.txt");
    fs::write(&secret, "secret\n").unwrap();
    // One that was in the workspace before the run, one the command makes, one to a directory.
    std::os::unix::fs::symlink(&secret, b.dir.join("old-link")).unwrap();
    let o = b.sh(&[], "cat old-link");
    assert_ne!(code(&o), 0);
    assert_eq!(out(&o), "");
    let o = b.sh(&[], &format!("ln -s {} new-link && cat new-link", secret.display()));
    assert_ne!(code(&o), 0);
    assert_eq!(out(&o), "");
    let o = b.sh(&[], &format!("ln -s {} dir-link && echo x > dir-link/through.txt", b.root.display()));
    assert_ne!(code(&o), 0);
    assert!(!b.root.join("through.txt").exists());
    let o = b.sh(&[], "echo x >> old-link");
    assert_ne!(code(&o), 0);
    assert_eq!(fs::read_to_string(&secret).unwrap(), "secret\n");
    // A --ro path that is itself a link is followed to its end, and only there.
    let real = b.root.join("tool-1.2");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("run"), "tool\n").unwrap();
    std::os::unix::fs::symlink("tool-1.2", b.root.join("tool-current")).unwrap();
    std::os::unix::fs::symlink("tool-current", b.root.join("tool")).unwrap();
    let tool = b.root.join("tool");
    let o = b.sh(&["--ro", tool.to_str().unwrap()], &format!("cat {}/run; cat {}", tool.display(), secret.display()));
    assert_eq!(out(&o), "tool\n", "{}", errs(&o));
    assert_ne!(code(&o), 0);
}

#[test]
fn the_network_is_closed_except_the_proxy() {
    let b = setup();
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let (p, q) = (proxy.local_addr().unwrap().port(), other.local_addr().unwrap().port());
    let connect =
        |flags: &[&str], host: &str, port: u16| code(&b.sh(flags, &format!("/usr/bin/nc -z -w 3 {host} {port}")));
    let with = ["--proxy", &format!("127.0.0.1:{p}")];
    assert_eq!(connect(&with, "127.0.0.1", p), 0);
    assert_ne!(connect(&with, "127.0.0.1", q), 0, "another local port");
    assert_ne!(connect(&with, "1.1.1.1", 80), 0, "a public address");
    assert_ne!(connect(&with, "169.254.169.254", 80), 0, "the metadata address");
    assert_ne!(connect(&with, "10.0.0.1", 80), 0, "a private range");
    assert_ne!(connect(&[], "127.0.0.1", p), 0, "no --proxy, no network");
    // The same connects from outside the sandbox do work, so the refusals above are the wall's.
    assert!(
        Command::new("/usr/bin/nc").args(["-z", "-w", "3", "127.0.0.1", &q.to_string()]).status().unwrap().success()
    );
    // UDP to the proxy's port number is closed too: the rule is for TCP.
    let udp = std::net::UdpSocket::bind(("127.0.0.1", p)).unwrap();
    udp.set_read_timeout(Some(Duration::from_millis(1500))).unwrap();
    let send = format!("echo hi | /usr/bin/nc -u -w 1 127.0.0.1 {p}");
    b.sh(&with, &send);
    assert!(udp.recv_from(&mut [0u8; 8]).is_err(), "a UDP packet left the sandbox");
    assert!(Command::new("/bin/sh").args(["-c", &send]).status().unwrap().success());
    assert!(udp.recv_from(&mut [0u8; 8]).is_ok(), "the UDP check itself does not work");
    // The command cannot open a port of its own either.
    let o = b.sh(&with, "/usr/bin/nc -l 127.0.0.1 0 </dev/null");
    assert_ne!(code(&o), 0);
    // The proxy variables point at the proxy.
    let o = b.sh(&with, "echo $HTTPS_PROXY $http_proxy");
    assert_eq!(out(&o), format!("http://127.0.0.1:{p} http://127.0.0.1:{p}\n"));
    // A proxy that is not on this machine cannot be the only way out here: refused.
    let o = b.sh(&["--proxy", "10.1.2.3:8080"], "echo ran > ran.txt");
    assert_eq!(code(&o), 125, "{}", errs(&o));
    assert!(!b.dir.join("ran.txt").exists());
}

#[test]
fn the_environment_holds_only_what_the_caller_passes() {
    let b = setup();
    let o = b
        .command(&["--env", "GIVEN=yes", "--env", "WITH_EQUALS=a=b"], "env | sort")
        .env("LEAKED_FROM_THE_CALLER", "1")
        .env("AWS_SECRET_ACCESS_KEY", "x")
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}", errs(&o));
    let names: Vec<String> = out(&o).lines().map(|l| l.split('=').next().unwrap().to_string()).collect();
    let mut expected = vec![
        "GIVEN",
        "HOME",
        "PATH",
        "PORT",
        "PWD",
        "TMPDIR",
        "TREEYARD_AGENT",
        "TREEYARD_CHANGE",
        "TREEYARD_DB",
        "TREEYARD_PORT_BASE",
        "TREEYARD_PORT_COUNT",
        "TREEYARD_URL",
        "TREEYARD_WORKSPACE",
        "WITH_EQUALS",
    ];
    expected.sort();
    // The shell adds a few of its own (SHLVL, _, OLDPWD); nothing of the caller's is there.
    for n in &names {
        assert!(
            expected.contains(&n.as_str()) || ["SHLVL", "_", "OLDPWD"].contains(&n.as_str()),
            "{n} is in the environment"
        );
    }
    for n in expected {
        assert!(names.iter().any(|x| x == n), "{n} is missing");
    }
    assert!(out(&o).contains("WITH_EQUALS=a=b\n"));
}

/// A child in the background, one that left the session, and the command itself.
const FAMILY: &str = r#"sleep 300 & echo $! > bg.pid
/usr/bin/perl -e 'use POSIX; if (fork() == 0) { POSIX::setsid(); open F, ">", "session.pid"; print F "$$\n"; close F; sleep 300; exit } sleep 1'
echo ready > ready
"#;

#[test]
fn nothing_outlives_the_command() {
    let b = setup();
    let o = b.sh(&[], FAMILY);
    assert_eq!(code(&o), 0, "{}", errs(&o));
    for f in ["bg.pid", "session.pid"] {
        let pid = fs::read_to_string(b.dir.join(f)).unwrap();
        assert!(!alive(&pid), "{f}: process {} outlived the command", pid.trim());
    }
}

#[test]
fn a_time_limit_stops_the_whole_tree() {
    let b = setup();
    let t = Instant::now();
    let o = b.sh(&["--timeout", "2"], &format!("{FAMILY} sleep 300"));
    assert_eq!(code(&o), 124, "{}", errs(&o));
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    for f in ["bg.pid", "session.pid"] {
        let pid = fs::read_to_string(b.dir.join(f)).unwrap();
        assert!(!alive(&pid), "{f}: process {} outlived the stop", pid.trim());
    }
}

#[test]
fn a_stop_signal_ends_the_whole_tree() {
    let b = setup();
    // The command ignores SIGTERM: the stop still ends it, after the grace period.
    let mut child = b
        .command(&[], &format!("trap '' TERM\n{FAMILY} echo $$ > main.pid; sleep 300"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let main = wait_for(&b.dir.join("main.pid"));
    // SAFETY: SIGTERM to the process this test started.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM));
    assert!(!alive(&main), "the command outlived the stop");
    for f in ["bg.pid", "session.pid"] {
        let pid = fs::read_to_string(b.dir.join(f)).unwrap();
        assert!(!alive(&pid), "{f}: process {} outlived the stop", pid.trim());
    }
}

#[test]
fn a_wall_that_cannot_be_built_is_a_failure_and_the_command_does_not_run() {
    let b = setup();
    let o = b.sh(&["--ro", "/no/such/path"], "echo ran > ran.txt");
    assert_eq!(code(&o), 125);
    assert!(errs(&o).contains("sandbox: --ro /no/such/path"), "{}", errs(&o));
    assert!(errs(&o).contains("the command did not run"));
    assert!(!b.dir.join("ran.txt").exists());
    // The flags mean nothing without --sandbox, so they are refused there.
    let o = b.treeyard(&["workspace", "exec", "w", "--ro", "/usr", "--", "true"]).output().unwrap();
    assert_eq!(code(&o), 2, "{}", errs(&o));
}

#[test]
fn the_workspace_is_synced_after_the_command_unless_told_not_to() {
    let b = setup();
    let o =
        b.treeyard(&["workspace", "exec", "w", "--sandbox", "--", "/bin/sh", "-c", "echo a > a.txt"]).output().unwrap();
    assert_eq!(code(&o), 0, "{}", errs(&o));
    let synced: serde_json::Value = serde_json::from_str(errs(&o).trim()).unwrap();
    assert_eq!(synced["paths"], serde_json::json!(["a.txt"]));
    let o = b.sh(&[], "echo b > b.txt");
    assert_eq!(errs(&o), "");
}
