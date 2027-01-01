//! `workspace exec --sandbox`: each wall, tried from inside. macOS and Linux (Linux needs
//! bubblewrap and a system that lets it make namespaces; see docs/workspaces.md).
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod common;

use common::{fixture_repo, spawn_server};
use std::fs;
use std::io::Write;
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

/// A workspace to try the walls on. None on a Linux machine that cannot build them (no
/// bubblewrap, or user namespaces not allowed): the tests are skipped there, with a line saying so.
fn setup() -> Option<Box_> {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let b = workspace();
    let can = *CAN.get_or_init(|| {
        let o = b.sh(&[], "true");
        let said = errs(&o);
        if cfg!(target_os = "linux") && code(&o) == 125 && said.contains("bubblewrap") {
            eprintln!("skipped: this machine cannot build the sandbox ({})", said.trim());
            return false;
        }
        true
    });
    can.then_some(b)
}

fn workspace() -> Box_ {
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

/// A TCP connect from a shell: exit 0 when it was made, and the first line the other side sent
/// is printed.
fn connect(host: &str, port: u16) -> String {
    format!(
        "/usr/bin/perl -MIO::Socket::INET -e '$s = IO::Socket::INET->new(PeerAddr => \"{host}:{port}\", Timeout => 3) or exit 1; $s->timeout(3); $l = <$s>; print $l if defined $l; exit 0'"
    )
}

/// Processes that write a line to a file every 50 ms: one in the background, one that left the
/// session. Their process ids mean nothing outside a Linux sandbox, their files do.
const FAMILY: &str = r#"(while :; do echo x >> bg.beat; sleep 0.05; done) &
/usr/bin/perl -e 'use POSIX; if (fork() == 0) { POSIX::setsid(); while (1) { open F, ">>", "session.beat"; print F "x\n"; close F; select(undef, undef, undef, 0.05) } } sleep 1'
echo ready > ready
"#;

fn wait_for(path: &Path) {
    let t = Instant::now();
    while !path.exists() {
        assert!(t.elapsed() < Duration::from_secs(20), "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Both files were written, and nothing writes to them any more.
fn assert_family_is_gone(dir: &Path) {
    let size = |f: &str| fs::metadata(dir.join(f)).map(|m| m.len()).unwrap_or(0);
    let before = (size("bg.beat"), size("session.beat"));
    assert!(before.0 > 0 && before.1 > 0, "the family never ran: {before:?}");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!((size("bg.beat"), size("session.beat")), before, "a process outlived the command");
}

#[test]
fn the_command_works_in_the_workspace_and_its_output_and_exit_code_pass_through() {
    let Some(b) = setup() else { return };
    let o = b.sh(&[], "cat f01.txt | head -1; echo made > new.txt; echo to-err >&2; pwd; exit 7");
    assert_eq!(code(&o), 7, "{}", errs(&o));
    assert_eq!(out(&o), format!("file 1 line 0\n{}\n", b.dir.display()));
    assert_eq!(errs(&o), "to-err\n");
    assert_eq!(fs::read_to_string(b.dir.join("new.txt")).unwrap(), "made\n");
    // Its own temp dir and home are there and writable, and gone afterwards.
    let o = b.sh(&[], "echo x > \"$TMPDIR/t\" && cat \"$TMPDIR/t\" && echo \"$TMPDIR\" && echo y > \"$HOME/.rc\"");
    assert_eq!(code(&o), 0, "{}", errs(&o));
    let tmp = out(&o).lines().nth(1).unwrap().to_string();
    assert!(!Path::new(&tmp).exists(), "{tmp} is still there");
}

#[test]
fn a_read_outside_is_refused() {
    let Some(b) = setup() else { return };
    fs::write(b.root.join("secret.txt"), "secret\n").unwrap();
    let secret = b.root.join("secret.txt");
    let home = std::env::var("HOME").unwrap();
    for script in [
        format!("cat {}", secret.display()),
        format!("ls {}", b.root.display()),
        format!("ls {home}/"),
        "cat /etc/shadow /etc/hosts /etc/hostname".to_string(),
        format!("cat {}", b.home.join("meta/w.json").display()),
    ] {
        let o = b.sh(&[], &script);
        // On Linux a directory above the workspace is there, holding only the way down to it.
        if cfg!(target_os = "macos") || !script.starts_with("ls ") {
            assert_ne!(code(&o), 0, "{script}: {}", out(&o));
        }
        let seen = out(&o);
        assert!(seen.is_empty() || seen == "node\n", "{script}: {seen}");
    }
    // The same file through --ro: read, not written.
    let o = b.sh(&["--ro", secret.to_str().unwrap()], &format!("cat {0}; echo x >> {0}", secret.display()));
    assert_eq!(out(&o), "secret\n");
    assert_ne!(code(&o), 0);
    assert_eq!(fs::read_to_string(&secret).unwrap(), "secret\n");
}

#[test]
fn what_the_caller_holds_open_or_knows_does_not_leak_in() {
    let Some(b) = setup() else { return };
    let secret = b.root.join("secret.txt");
    fs::write(&secret, "secret\n").unwrap();
    // A file the caller had open when it started treeyard: a low descriptor, and a high one past
    // a lowered limit of open files.
    let exe = env!("CARGO_BIN_EXE_treeyard");
    for script in [
        format!("exec {exe} workspace exec w --sandbox --no-sync -- /bin/sh -c 'cat <&3' 3< {}", secret.display()),
        format!(
            "exec 9< {}; ulimit -n 8; exec {exe} workspace exec w --sandbox --no-sync -- /bin/sh -c 'cat <&9'",
            secret.display()
        ),
    ] {
        let o = Command::new("/bin/sh")
            .args(["-c", &script])
            .env("TREEYARD_HOME", &b.home)
            .env("TREEYARD_URL", &b.url)
            .output()
            .unwrap();
        assert_eq!(out(&o), "", "{}", errs(&o));
        assert_ne!(code(&o), 0);
    }
    // Plain machine facts are open; the user's other processes are not.
    assert_eq!(code(&b.sh(&[], "uname -n")), 0);
    let mut sleeper = Command::new("sleep").arg("600").spawn().unwrap();
    let o = b.sh(&[], &format!("kill -0 {0} || kill {0}; ps ax 2>/dev/null | grep 'sleep 60[0]'", sleeper.id()));
    assert_eq!(out(&o), "", "{}", errs(&o));
    assert!(sleeper.try_wait().unwrap().is_none(), "the command reached a process outside");
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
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
    assert!(!b.dir.join("moved").exists());
    let o = b.sh(&[], "mv .treeyard gone; ls .treeyard/env");
    assert_eq!(code(&o), 0, "{}", errs(&o));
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

#[cfg(target_os = "macos")]
#[test]
fn macos_what_the_profile_keeps_closed_about_the_machine() {
    let Some(b) = setup() else { return };
    // The user's process list; what the user installed beside the system.
    assert_eq!(code(&b.sh(&[], "/usr/sbin/sysctl -n hw.ncpu")), 0);
    let o = b.sh(&[], "/bin/ps ax");
    assert_ne!(code(&o), 0);
    assert_eq!(out(&o), "");
    assert_ne!(code(&b.sh(&[], "ls /usr/local")), 0);
    // A proxy that is not on this machine cannot be the only way out here: refused.
    let o = b.sh(&["--proxy", "10.1.2.3:8080"], "echo ran > ran.txt");
    assert_eq!(code(&o), 125, "{}", errs(&o));
    assert!(!b.dir.join("ran.txt").exists());
}

#[test]
fn a_write_outside_is_refused() {
    let Some(b) = setup() else { return };
    let target = b.root.join("made-outside.txt");
    // (On Linux such a write can succeed inside: it lands in the sandbox's own throw-away files.)
    let o = b.sh(&[], &format!("echo x > {}", target.display()));
    assert!(cfg!(target_os = "linux") || code(&o) != 0);
    assert!(!target.exists());
    b.sh(&[], "echo x > /tmp/treeyard-sandbox-test-escape; echo x > /usr/treeyard-sandbox-test-escape");
    assert!(!Path::new("/tmp/treeyard-sandbox-test-escape").exists());
    assert!(!Path::new("/usr/treeyard-sandbox-test-escape").exists());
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
    let Some(b) = setup() else { return };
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
    assert!(cfg!(target_os = "linux") || code(&o) != 0);
    assert!(!b.root.join("through.txt").exists());
    let o = b.sh(&[], "echo x >> old-link");
    assert!(cfg!(target_os = "linux") || code(&o) != 0);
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
    let Some(b) = setup() else { return };
    // The proxy greets every connection with a line; another service on this machine does too.
    let serve = |greeting: &'static str| {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let _ = c.write_all(greeting.as_bytes());
            }
        });
        port
    };
    let (p, q) = (serve("proxy\n"), serve("other\n"));
    let with = ["--proxy", &format!("127.0.0.1:{p}")];
    let o = b.sh(&with, &connect("127.0.0.1", p));
    assert_eq!((code(&o), out(&o).as_str()), (0, "proxy\n"), "{}", errs(&o));
    // Several at once, and one after the other.
    let many =
        format!("for i in 1 2 3 4 5 6; do {} & done; wait; {}", connect("127.0.0.1", p), connect("127.0.0.1", p));
    let o = b.sh(&with, &many);
    assert_eq!(out(&o), "proxy\n".repeat(7), "{}", errs(&o));
    for (host, port, what) in [
        ("127.0.0.1", q, "another local port"),
        ("1.1.1.1", 80, "a public address"),
        ("169.254.169.254", 80, "the metadata address"),
        ("10.0.0.1", 80, "a private range"),
    ] {
        let o = b.sh(&with, &connect(host, port));
        assert_ne!(code(&o), 0, "{what}");
        assert_eq!(out(&o), "", "{what}");
    }
    let o = b.sh(&[], &connect("127.0.0.1", p));
    assert_ne!(code(&o), 0, "no --proxy, no network");
    // The same connect from outside the sandbox does work, so the refusals above are the wall's.
    let o = Command::new("/bin/sh").args(["-c", &connect("127.0.0.1", q)]).output().unwrap();
    assert_eq!(out(&o), "other\n");
    // UDP to the proxy's port number is closed too.
    let udp = std::net::UdpSocket::bind(("127.0.0.1", p)).unwrap();
    udp.set_read_timeout(Some(Duration::from_millis(1500))).unwrap();
    let send = format!(
        "/usr/bin/perl -MIO::Socket::INET -e '$s = IO::Socket::INET->new(PeerAddr => \"127.0.0.1:{p}\", Proto => \"udp\") or exit 1; $s->send(\"hi\"); exit 0'"
    );
    b.sh(&with, &send);
    assert!(udp.recv_from(&mut [0u8; 8]).is_err(), "a UDP packet left the sandbox");
    assert!(Command::new("/bin/sh").args(["-c", &send]).status().unwrap().success());
    assert!(udp.recv_from(&mut [0u8; 8]).is_ok(), "the UDP check itself does not work");
    // The proxy variables point at the proxy.
    let o = b.sh(&with, "echo $HTTPS_PROXY $http_proxy");
    assert_eq!(out(&o), format!("http://127.0.0.1:{p} http://127.0.0.1:{p}\n"));
}

/// Shell functions. `serve HOST PORT FILE`: a listener in the background that greets each
/// connection with "inside"; FILE gets its port, or "no" when it could not listen.
/// `reach HOST PORT`: prints the first line the other side sends; fails when no connection is made.
const SOCKETS: &str = r#"serve() { rm -f "$3"; /usr/bin/perl -MIO::Socket::IP -e '$f = $ARGV[2]; $l = IO::Socket::IP->new(GetAddrInfoFlags => 0, LocalHost => $ARGV[0], LocalPort => $ARGV[1], Listen => 5, ReuseAddr => 1); open F, ">", "$f.tmp"; print F ($l ? $l->sockport : "no"); close F; rename "$f.tmp", $f; exit 3 unless $l; while ($c = $l->accept) { print $c "inside\n"; close $c }' "$1" "$2" "$3" & while [ ! -f "$3" ]; do sleep 0.05; done; }
reach() { /usr/bin/perl -MIO::Socket::IP -e '$s = IO::Socket::IP->new(GetAddrInfoFlags => 0, PeerHost => $ARGV[0], PeerPort => $ARGV[1], Timeout => 3) or exit 1; $l = <$s>; print $l if defined $l' "$1" "$2"; }
"#;

#[test]
fn with_loopback_the_command_serves_and_reaches_its_own_ports_and_no_other() {
    let Some(b) = setup() else { return };
    let sh = |flags: &[&str], script: &str| b.sh(flags, &format!("{SOCKETS}{script}"));
    // A service of this machine, on both loopback addresses.
    let l4 = TcpListener::bind("127.0.0.1:0").unwrap();
    let q = l4.local_addr().unwrap().port();
    let l6 = TcpListener::bind(("::1", q)).unwrap();
    for l in [l4, l6] {
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let _ = c.write_all(b"other\n");
            }
        });
    }
    // The command listens on two ports of its block, one per address family, and reaches both.
    let own = "serve 127.0.0.1 $TREEYARD_PORT_BASE p4; serve ::1 $((TREEYARD_PORT_BASE + 1)) p6
        reach 127.0.0.1 $(cat p4); reach ::1 $(cat p6)";
    let o = sh(&["--loopback"], own);
    assert_eq!(out(&o), "inside\ninside\n", "{}", errs(&o));
    // The machine's service stays out of reach, though it answers from outside the sandbox.
    for host in ["127.0.0.1", "::1"] {
        let o = sh(&["--loopback"], &format!("reach {host} {q}"));
        assert_ne!(code(&o), 0, "{host}");
        assert_eq!(out(&o), "", "{host}");
        let o = Command::new("/bin/sh").args(["-c", &format!("{SOCKETS}reach {host} {q}")]).output().unwrap();
        assert_eq!(out(&o), "other\n", "{host} from outside: {}", errs(&o));
    }
    // With the proxy as well: both are open, the machine's service is not.
    let with = ["--loopback", "--proxy", &format!("127.0.0.1:{q}")];
    let o = sh(&with, &format!("serve 127.0.0.1 $TREEYARD_PORT_BASE p; reach 127.0.0.1 $(cat p); reach 127.0.0.1 {q}"));
    assert_eq!(out(&o), "inside\nother\n", "{}", errs(&o));
    if cfg!(target_os = "macos") {
        // Without the flag nothing listens.
        let o = sh(&[], "serve 127.0.0.1 $TREEYARD_PORT_BASE p; cat p");
        assert_eq!(out(&o), "no", "{}", errs(&o));
        // A port outside the block: no listener. A port the system picks: a listener nothing
        // inside can reach.
        let o = sh(&["--loopback"], "serve 127.0.0.1 $((TREEYARD_PORT_BASE + TREEYARD_PORT_COUNT)) p; cat p");
        assert_eq!(out(&o), "no", "{}", errs(&o));
        let o = sh(&["--loopback"], "serve 127.0.0.1 0 p; cat p; echo; reach 127.0.0.1 $(cat p); echo $?");
        let said = out(&o);
        let port = said.lines().next().unwrap_or("");
        assert!(port == "no" || port.parse::<u16>().is_ok(), "{said} {}", errs(&o));
        assert_eq!(said.lines().nth(1), Some("1"), "{said} {}", errs(&o));
        eprintln!("a listener on port 0 under --loopback: {port}");
        // UDP stays closed on the block's ports.
        let udp = "/usr/bin/perl -MIO::Socket::IP -e 'IO::Socket::IP->new(LocalHost => \"127.0.0.1\", LocalPort => $ENV{TREEYARD_PORT_BASE}, Proto => \"udp\") or exit 1'";
        assert_ne!(code(&sh(&["--loopback"], udp)), 0);
        // A service of this machine on a port of the block would be inside the walls: refused.
        let base: u16 = out(&sh(&[], "echo $TREEYARD_PORT_BASE")).trim().parse().unwrap();
        // So would one on another address of the machine, which the rule covers as well.
        let mut holders = vec![("::1".to_string(), base + 2)];
        let lan =
            std::net::UdpSocket::bind("0.0.0.0:0").and_then(|u| u.connect("192.0.2.1:9").and_then(|()| u.local_addr()));
        match lan {
            Ok(a) if !a.ip().is_loopback() => holders.push((a.ip().to_string(), base + 3)),
            _ => eprintln!("skipped: this machine has no address besides the loopback"),
        }
        for (host, port) in holders {
            let taken = TcpListener::bind((host.as_str(), port)).unwrap();
            let o = sh(&["--loopback"], "echo ran > ran.txt");
            assert_eq!(code(&o), 125, "{host}: {}", errs(&o));
            assert!(errs(&o).contains("--loopback"), "{}", errs(&o));
            assert!(!b.dir.join("ran.txt").exists());
            drop(taken);
        }
        assert_eq!(code(&sh(&["--loopback"], "true")), 0);
        // A block that reaches into the ports the system hands to any program: refused.
        let made = b.treeyard(&["workspace", "create", "wide", "--agent", "a", "--ports", "30000"]).output().unwrap();
        assert!(made.status.success(), "{}", errs(&made));
        let o = b
            .treeyard(&[
                "workspace",
                "exec",
                "wide",
                "--sandbox",
                "--no-sync",
                "--loopback",
                "--",
                "/bin/sh",
                "-c",
                "echo ran > ran.txt",
            ])
            .output()
            .unwrap();
        assert_eq!(code(&o), 125, "{}", errs(&o));
        assert!(errs(&o).contains("the range the system gives"), "{}", errs(&o));
    } else {
        // The loopback is the command's own: any port, also one the system picks, flag or not.
        let o = sh(&["--loopback"], "serve 127.0.0.1 0 p; reach 127.0.0.1 $(cat p)");
        assert_eq!(out(&o), "inside\n", "{}", errs(&o));
        let o = sh(&[], "serve 127.0.0.1 0 p; reach 127.0.0.1 $(cat p)");
        assert_eq!(out(&o), "inside\n", "{}", errs(&o));
    }
}

#[test]
fn the_environment_holds_only_what_the_caller_passes() {
    let Some(b) = setup() else { return };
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
    // A secret goes in by name: the command gets it, and no process shows it as an argument.
    let secret = format!("value-{}", std::process::id());
    let mut child = b
        .command(&["--pass-env", "PASSED_TOKEN"], "echo $PASSED_TOKEN > got.txt; sleep 2")
        .env("PASSED_TOKEN", &secret)
        .spawn()
        .unwrap();
    wait_for(&b.dir.join("got.txt"));
    std::thread::sleep(Duration::from_millis(200));
    let ps = Command::new("ps").args(["axww", "-o", "args"]).output().unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(fs::read_to_string(b.dir.join("got.txt")).unwrap().trim(), secret);
    assert!(
        ps.status.success() && !String::from_utf8_lossy(&ps.stdout).contains(&secret),
        "the value is in the process table"
    );
    // A name that is not set is a failure, not an empty value.
    let o = b.sh(&["--pass-env", "NOT_SET_ANYWHERE_X"], "echo ran > ran.txt");
    assert_eq!(code(&o), 125);
    assert!(
        errs(&o).contains("sandbox: --pass-env NOT_SET_ANYWHERE_X") && errs(&o).contains("did not run"),
        "{}",
        errs(&o)
    );
    assert!(!b.dir.join("ran.txt").exists());
}

#[test]
fn nothing_outlives_the_command() {
    let Some(b) = setup() else { return };
    let o = b.sh(&[], FAMILY);
    assert_eq!(code(&o), 0, "{}", errs(&o));
    assert_family_is_gone(&b.dir);
}

#[test]
fn a_time_limit_stops_the_whole_tree() {
    let Some(b) = setup() else { return };
    let t = Instant::now();
    let o = b.sh(&["--timeout", "2"], &format!("{FAMILY} sleep 300"));
    assert_eq!(code(&o), 124, "{}", errs(&o));
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    assert_family_is_gone(&b.dir);
}

#[test]
fn a_stop_signal_ends_the_whole_tree() {
    let Some(b) = setup() else { return };
    // The command ignores SIGTERM: the stop still ends it, after the grace period.
    let mut child = b
        .command(&[], &format!("trap '' TERM\n{FAMILY} while :; do echo x >> main.beat; sleep 0.05; done"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&b.dir.join("ready"));
    // SAFETY: SIGTERM to the process this test started.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM));
    assert_family_is_gone(&b.dir);
    let main = fs::metadata(b.dir.join("main.beat")).unwrap().len();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(fs::metadata(b.dir.join("main.beat")).unwrap().len(), main, "the command outlived the stop");
}

#[cfg(target_os = "linux")]
#[test]
fn linux_the_tree_dies_with_the_launcher_and_holds_no_rights() {
    let Some(b) = setup() else { return };
    // SIGKILL to treeyard itself: no stop is passed on, and still nothing is left.
    let mut child =
        b.command(&[], &format!("{FAMILY} sleep 300")).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    wait_for(&b.dir.join("ready"));
    child.kill().unwrap();
    child.wait().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_family_is_gone(&b.dir);
    // No capability inside, no new namespaces, a process table of its own, no /sys.
    let o = b.sh(&[], "grep CapEff /proc/self/status; unshare -U true 2>/dev/null; echo $?; ls /proc | grep -c '^[0-9]'; ls /sys 2>/dev/null | wc -l; hostname");
    let lines: Vec<String> = out(&o).lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    assert_eq!(lines[0], "CapEff: 0000000000000000", "{lines:?}");
    assert_ne!(lines[1], "0", "a new user namespace could be made");
    assert!(lines[2].parse::<u32>().unwrap() < 12, "the process table is not the sandbox's own: {lines:?}");
    assert_eq!(lines[3], "0");
    assert_eq!(lines[4], "sandbox");
}

#[cfg(target_os = "linux")]
#[test]
fn linux_read_only_paths_side_by_side_and_the_socket_to_the_outside() {
    let Some(b) = setup() else { return };
    // Two read-only files in one directory, a read-only directory with a read-only file in it:
    // a later mount must not uncover an earlier one.
    fs::create_dir_all(b.dir.join("d/sub")).unwrap();
    for f in ["d/one", "d/two", "d/sub/three"] {
        fs::write(b.dir.join(f), "fixed\n").unwrap();
    }
    let p = |f: &str| b.dir.join(f).to_str().unwrap().to_string();
    let (one, two, sub, three) = (p("d/one"), p("d/two"), p("d/sub"), p("d/sub/three"));
    let flags = ["--ro", &one, "--ro", &two, "--ro", &sub, "--ro", &three];
    let o =
        b.sh(&flags, "for f in d/one d/two d/sub/three; do echo x >> $f; done; echo y > d/sub/new; mv d e; cat d/one");
    assert_eq!(out(&o), "fixed\n", "{}", errs(&o));
    for f in ["d/one", "d/two", "d/sub/three"] {
        assert_eq!(fs::read_to_string(b.dir.join(f)).unwrap(), "fixed\n", "{f}");
    }
    assert!(!b.dir.join("d/sub/new").exists() && !b.dir.join("e").exists());
    // A --ro path that holds a --rw path would close it again: refused.
    let store = b.root.join("store/inner");
    fs::create_dir_all(&store).unwrap();
    let outer = b.root.join("store");
    let o = b.sh(&["--rw", store.to_str().unwrap(), "--ro", outer.to_str().unwrap()], "true");
    assert_eq!(code(&o), 125, "{}", errs(&o));
    // The command reaches the launcher's socket itself: silent connections, false first lines
    // and many of them at once change nothing, and the run still ends with its own status.
    let flood = "/usr/bin/perl -MIO::Socket::UNIX -e 'for (1..400) { $s = IO::Socket::UNIX->new(Peer => \"/.treeyard-sandbox.sock\") or next; print $s ($_ % 3 ? \"K0000000000000000\" : \"\"); push @k, $s } sleep 1; exit 9'";
    let t = Instant::now();
    let o = b.sh(&[], flood);
    assert_eq!(code(&o), 9, "{}", errs(&o));
    assert!(t.elapsed() < Duration::from_secs(10));
    assert_eq!(out(&b.sh(&[], "echo still-works")), "still-works\n");
    // bubblewrap is taken from a system directory, never from the caller's PATH.
    let fake = b.root.join("fakebin");
    fs::create_dir(&fake).unwrap();
    fs::write(fake.join("bwrap"), "#!/bin/sh\necho FAKE > /tmp/treeyard-fake-bwrap-ran\nexit 0\n").unwrap();
    Command::new("chmod").args(["+x", fake.join("bwrap").to_str().unwrap()]).status().unwrap();
    let o = b
        .command(&[], "echo real")
        .env("PATH", format!("{}:.:/usr/bin:/bin", fake.display()))
        .current_dir(&fake)
        .output()
        .unwrap();
    assert_eq!(out(&o), "real\n", "{}", errs(&o));
    assert!(!Path::new("/tmp/treeyard-fake-bwrap-ran").exists());
}

#[test]
fn a_wall_that_cannot_be_built_is_a_failure_and_the_command_does_not_run() {
    let Some(b) = setup() else { return };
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
    let Some(b) = setup() else { return };
    let o =
        b.treeyard(&["workspace", "exec", "w", "--sandbox", "--", "/bin/sh", "-c", "echo a > a.txt"]).output().unwrap();
    assert_eq!(code(&o), 0, "{}", errs(&o));
    let synced: serde_json::Value = serde_json::from_str(errs(&o).trim()).unwrap();
    assert_eq!(synced["paths"], serde_json::json!(["a.txt"]));
    let o = b.sh(&[], "echo b > b.txt");
    assert_eq!(errs(&o), "");
}
