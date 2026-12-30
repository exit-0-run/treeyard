//! `workspace exec --sandbox`: one command inside walls that the operating system enforces.
//!
//! The walls, for the command and every process it starts:
//!
//! - files: read the workspace, the `--ro` paths and what a process needs to start (system
//!   libraries and tools); write the workspace (not its `.treeyard/`), the `--rw` paths and one
//!   fresh temp dir. A symbolic link that points outside is refused: the system checks the file a
//!   path leads to, not the path's text.
//! - network: nothing, or with `--proxy` one TCP address on this machine. Every other address is
//!   closed, other local ports included.
//! - environment: the workspace's own variables, the `--env` ones and a few fixed defaults.
//!   Nothing is inherited.
//! - lifetime: a stop (SIGTERM, SIGINT, SIGHUP to this process, or `--timeout`) ends the whole
//!   process tree, and nothing the command started is left when this process returns.
//!
//! A wall that cannot be built is a failure with [`EXIT_SETUP`], never a run without it.
//!
//! macOS: a Seatbelt profile (`/usr/bin/sandbox-exec`), written for the run. Other systems: not
//! built yet, so `--sandbox` fails there with [`EXIT_SETUP`].
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// The command ran past `--timeout` and was stopped.
pub const EXIT_TIMEOUT: i32 = 124;
/// The sandbox could not be set up; the command did not run.
pub const EXIT_SETUP: i32 = 125;

/// Between SIGTERM and SIGKILL at a stop.
pub const STOP_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The workspace directory: readable and writable, and the command's working directory.
    pub workspace: PathBuf,
    /// Readable besides the workspace (a tool's install, its config).
    pub ro: Vec<PathBuf>,
    /// Readable and writable besides the workspace.
    pub rw: Vec<PathBuf>,
    /// The only address the command may connect to. None: no network.
    pub proxy: Option<SocketAddr>,
    /// The workspace's own variables; `env` wins over them.
    pub base_env: Vec<(String, String)>,
    /// The caller's variables.
    pub env: Vec<(String, String)>,
    pub timeout: Option<Duration>,
    /// Let the command read the user's Keychain (macOS).
    pub keychain: bool,
}

/// Inside the run's temp dir: the default HOME and TMPDIR, apart so dotfiles and temp files do
/// not meet.
pub const HOME_DIR: &str = "home";
pub const TMP_DIR: &str = "tmp";

/// A setup failure: what could not be enforced.
#[derive(Debug)]
pub struct SetupError(pub String);

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sandbox: {}", self.0)
    }
}

fn err<T>(m: impl Into<String>) -> Result<T, SetupError> {
    Err(SetupError(m.into()))
}

/// The environment of the command: fixed defaults, then the workspace's variables, then the
/// caller's. Later ones win.
pub fn environment(o: &Options, tmp: &Path) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![
        ("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()),
        ("HOME".into(), tmp.join(HOME_DIR).to_string_lossy().into_owned()),
        ("TMPDIR".into(), tmp.join(TMP_DIR).to_string_lossy().into_owned()),
    ];
    if let Some(p) = o.proxy {
        let url = format!("http://{p}");
        for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
            v.push((k.into(), url.clone()));
        }
    }
    for (k, val) in o.base_env.iter().chain(&o.env) {
        v.retain(|(n, _)| n != k);
        v.push((k.clone(), val.clone()));
    }
    v
}

/// A path as the system sees it, for a rule. The path must exist.
fn real(p: &Path, what: &str) -> Result<PathBuf, SetupError> {
    let c = p.canonicalize().map_err(|e| SetupError(format!("{what} {}: {e}", p.display())))?;
    if c.to_str().is_none_or(|s| s.contains(['\n', '\r', '\0'])) {
        return err(format!("{what} {}: the path cannot be written in a rule", p.display()));
    }
    Ok(c)
}

/// `p` without `.` and `..`, from the root. No link is followed.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// The symbolic links a path goes through as its last component, each with a real parent, and the
/// file or directory they end at. `~/.local/bin/tool -> ../share/tool/current -> 1.2` gives both
/// links and the real `1.2`.
fn hops(p: &Path, what: &str) -> Result<(Vec<PathBuf>, PathBuf), SetupError> {
    let abs = std::path::absolute(p).map_err(|e| SetupError(format!("{what} {}: {e}", p.display())))?;
    let mut cur = lexical(&abs);
    let mut links = Vec::new();
    for _ in 0..40 {
        let (Some(parent), Some(name)) = (cur.parent(), cur.file_name()) else {
            return Ok((links, real(&cur, what)?));
        };
        let here = real(parent, what)
            .map_err(|_| SetupError(format!("{what} {}: no such file or directory", p.display())))?
            .join(name);
        let meta = here.symlink_metadata().map_err(|e| SetupError(format!("{what} {}: {e}", p.display())))?;
        if !meta.file_type().is_symlink() {
            return Ok((links, real(&here, what)?));
        }
        let to = here.read_link().map_err(|e| SetupError(format!("{what} {}: {e}", p.display())))?;
        links.push(here.clone());
        cur = lexical(&here.parent().unwrap_or(Path::new("/")).join(to));
    }
    err(format!("{what} {}: too many symbolic links", p.display()))
}

fn quote(p: &Path) -> String {
    let s = p.to_string_lossy();
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// What every process needs to start and to use the system's tools, read-only.
const SYSTEM_READ: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/System",
    "/Library/Apple",
    "/private/var/db/dyld",
    "/private/var/db/timezone",
    "/private/var/select",
    "/private/etc/ssl",
];
const DEVICES_READ: &[&str] = &["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"];

/// The Seatbelt profile of a run. `tmp` is the run's temp dir. Every path is resolved first, so a
/// rule names the real place.
pub fn profile(o: &Options, tmp: &Path) -> Result<String, SetupError> {
    let ws = real(&o.workspace, "workspace")?;
    let tmp = real(tmp, "temp dir")?;
    let mut read_sub: Vec<PathBuf> = Vec::new();
    let mut read_lit: Vec<PathBuf> = Vec::new();
    let mut write_sub: Vec<PathBuf> = vec![ws.clone(), tmp.clone()];
    for p in &o.ro {
        let (links, end) = hops(p, "--ro")?;
        if ws.starts_with(&end) || tmp.starts_with(&end) {
            return err(format!("--ro {}: it holds the workspace or the temp dir, which are written", p.display()));
        }
        read_lit.extend(links);
        read_sub.push(end);
    }
    for p in &o.rw {
        let (links, end) = hops(p, "--rw")?;
        read_lit.extend(links);
        write_sub.push(end);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut keychain: Vec<PathBuf> = Vec::new();
    if o.keychain {
        let Some(h) = &home else { return err("--allow-keychain: HOME is not set") };
        let h = real(h, "--allow-keychain: HOME")?;
        keychain = vec![
            h.join("Library/Keychains"),
            PathBuf::from("/Library/Keychains"),
            PathBuf::from("/private/var/db/mds"),
            h.join("Library/Preferences/com.apple.security.plist"),
            PathBuf::from("/Library/Preferences/com.apple.security.plist"),
        ];
    }
    // A process may see that the directories above an allowed path exist (it cannot list them):
    // without that, no path below them resolves.
    let mut above: BTreeSet<PathBuf> = BTreeSet::new();
    for p in read_sub.iter().chain(&read_lit).chain(&write_sub).chain(&keychain) {
        let mut a = p.parent();
        while let Some(d) = a {
            above.insert(d.to_path_buf());
            a = d.parent();
        }
    }
    for p in SYSTEM_READ.iter().chain(DEVICES_READ) {
        let mut a = Path::new(p).parent();
        while let Some(d) = a {
            above.insert(d.to_path_buf());
            a = d.parent();
        }
    }
    // The usual short names of the real places.
    for p in ["/tmp", "/var", "/etc"] {
        above.insert(PathBuf::from(p));
    }

    let list =
        |v: &[PathBuf], kind: &str| v.iter().map(|p| format!("({kind} {})", quote(p))).collect::<Vec<_>>().join(" ");
    // Renaming a directory above a rule's path would move the path out from under the rule.
    let mut fixed: BTreeSet<PathBuf> = above.clone();
    fixed.extend(write_sub.iter().chain(&read_sub).cloned());
    fixed.remove(Path::new("/"));
    let fixed: Vec<PathBuf> = fixed.into_iter().collect();
    let strs = |v: &[&str], kind: &str| v.iter().map(|p| format!("({kind} \"{p}\")")).collect::<Vec<_>>().join(" ");
    let mut s = String::from("(version 1)\n(deny default)\n");
    s += "(allow process-exec process-fork)\n(allow signal (target same-sandbox))\n";
    // Asking the system about a process is open by default, also under `deny default`: only
    // about itself.
    s += "(deny process-info*)\n(allow process-info* (target self))\n";
    // Machine facts (CPU count, page size, OS version, the machine's name: `uname` fails without
    // it) yes; the list of the user's processes no.
    s += "(allow sysctl-read)\n(deny sysctl-read (sysctl-name-prefix \"kern.proc\"))\n";
    // A process aborts at start when it cannot open the root directory.
    s += "(allow file-read-data (literal \"/\"))\n";
    s += &format!("(allow file-read* {} {})\n", strs(SYSTEM_READ, "subpath"), strs(DEVICES_READ, "literal"));
    // Not system files: what the user installed, and the other volumes.
    s += "(deny file-read* (subpath \"/usr/local\") (subpath \"/System/Volumes\"))\n";
    s += &format!("(allow file-read-metadata {})\n", list(&above.into_iter().collect::<Vec<_>>(), "literal"));
    if !read_sub.is_empty() || !read_lit.is_empty() {
        s += &format!("(allow file-read* {} {})\n", list(&read_sub, "subpath"), list(&read_lit, "literal"));
    }
    s += &format!("(allow file-read* file-write* {})\n", list(&write_sub, "subpath"));
    // A --ro path inside a written one stays read-only.
    if !read_sub.is_empty() {
        s += &format!("(deny file-write* {})\n", list(&read_sub, "subpath"));
    }
    s += &format!("(deny file-write-unlink {})\n", list(&fixed, "literal"));
    // Two fcntl commands (F_MAKECOMPRESSED, F_TRANSFEREXTENTS) change a file through a
    // descriptor opened for reading, past the write rules.
    s += "(deny system-fcntl (fcntl-command 80 110))\n";
    s += "(allow file-write* (literal \"/dev/null\"))\n(allow file-ioctl (literal \"/dev/null\"))\n";
    // The workspace's own records (what was synced, its environment) are not the command's to change.
    s += &format!("(deny file-write* (subpath {}))\n", quote(&ws.join(crate::workspace::PRIVATE)));
    // getpwuid and the like: who the user is.
    s += "(allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))\n";
    if o.keychain {
        s += "(allow mach-lookup (global-name \"com.apple.SecurityServer\") (global-name \"com.apple.securityd.xpc\"))\n";
        s += &format!("(allow file-read* {})\n", list(&keychain, "subpath"));
    }
    if let Some(p) = o.proxy {
        if !p.ip().is_loopback() {
            return err(format!("--proxy {p}: on macOS the proxy must listen on this machine (127.0.0.1 or ::1)"));
        }
        // TCP only. Seatbelt names a host as `localhost` or `*`, so the rule covers the port on
        // 127.0.0.1 and on ::1.
        s += &format!("(allow network-outbound (remote tcp \"localhost:{}\"))\n", p.port());
    }
    Ok(s)
}

/// Runs `cmd` inside the walls. Ok: the command ran, and this is the exit code for this process
/// (the command's own, 128 + the signal that ended it, or [`EXIT_TIMEOUT`]). Err: a wall could
/// not be built and the command did not run; the caller exits with [`EXIT_SETUP`].
pub fn run(o: &Options, cmd: &[String]) -> Result<i32, SetupError> {
    imp::run(o, cmd)
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;

    pub fn run(_: &Options, _: &[String]) -> Result<i32, SetupError> {
        err("not built for this system yet (macOS only)")
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::spawn::LockedSpawn;
    use std::collections::HashMap;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::Instant;

    const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
    const POLL: Duration = Duration::from_millis(20);
    const CANARY: &str = "treeyard-sandbox-canary";

    static STOP: AtomicI32 = AtomicI32::new(0);

    extern "C" fn on_signal(sig: libc::c_int) {
        STOP.store(sig, Ordering::SeqCst);
    }

    /// A process: its pid and when it started, so a reused pid is not taken for it.
    type Id = (libc::pid_t, u64, u64);

    struct Proc {
        id: Id,
        parent: libc::pid_t,
        group: libc::pid_t,
    }

    /// Every process of this user that the system lists now.
    fn processes() -> Vec<Proc> {
        let mut pids = vec![0 as libc::pid_t; 4096];
        loop {
            let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
            // SAFETY: the buffer is `bytes` long.
            let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
            if n <= 0 {
                return Vec::new();
            }
            if (n as usize) < pids.len() {
                pids.truncate(n as usize);
                break;
            }
            pids = vec![0; pids.len() * 2];
        }
        let mut out = Vec::with_capacity(pids.len());
        for pid in pids {
            // SAFETY: zeroed is a valid proc_bsdinfo; the call fills at most its size.
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
            if n == size {
                out.push(Proc {
                    id: (pid, info.pbi_start_tvsec, info.pbi_start_tvusec),
                    parent: info.pbi_ppid as libc::pid_t,
                    group: info.pbi_pgid as libc::pid_t,
                });
            }
        }
        out
    }

    /// The command's process tree as far as it was seen: the command's group, and every process
    /// whose parent was in the tree when a look found it.
    struct Tree {
        group: libc::pid_t,
        seen: HashMap<libc::pid_t, Id>,
    }

    impl Tree {
        /// Looks at the process table, adds what belongs to the tree, returns what of it runs now.
        fn look(&mut self) -> Vec<Id> {
            let all = processes();
            let live: HashMap<libc::pid_t, Id> = all.iter().map(|p| (p.id.0, p.id)).collect();
            // A recorded pid that now names another process is no longer ours.
            self.seen.retain(|pid, id| live.get(pid).is_none_or(|l| l == id));
            loop {
                let before = self.seen.len();
                for p in &all {
                    let ours = p.group == self.group
                        || self.seen.get(&p.parent).is_some_and(|id| live.get(&p.parent) == Some(id));
                    if ours && p.id.0 != std::process::id() as libc::pid_t {
                        self.seen.insert(p.id.0, p.id);
                    }
                }
                if self.seen.len() == before {
                    break;
                }
            }
            self.seen.values().filter(|id| live.get(&id.0) == Some(id)).copied().collect()
        }

        fn signal(&mut self, sig: libc::c_int) {
            let live = self.look();
            // SAFETY: plain signals to processes of the command's tree.
            unsafe {
                libc::kill(-self.group, sig);
                for id in live {
                    libc::kill(id.0, sig);
                }
            }
        }
    }

    /// A fresh directory only this user can enter.
    fn temp_dir() -> Result<PathBuf, SetupError> {
        use std::os::unix::fs::DirBuilderExt;
        let base = std::env::temp_dir();
        for _ in 0..20 {
            let d = base.join(format!("treeyard-sandbox-{:016x}", rand::random::<u64>()));
            match std::fs::DirBuilder::new().mode(0o700).create(&d) {
                Ok(()) => return Ok(d),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return err(format!("temp dir {}: {e}", d.display())),
            }
        }
        err("no free name for the temp dir")
    }

    pub fn run(o: &Options, cmd: &[String]) -> Result<i32, SetupError> {
        if !Path::new(SANDBOX_EXEC).is_file() {
            return err(format!("{SANDBOX_EXEC} is missing"));
        }
        // `top` holds the command's temp dir and, beside it, a file the command must not be
        // able to read: the check that the walls are up.
        let top = temp_dir()?;
        let tmp = top.join("in");
        let made = [tmp.clone(), tmp.join(HOME_DIR), tmp.join(TMP_DIR)]
            .iter()
            .try_for_each(std::fs::create_dir)
            .and_then(|()| std::fs::write(top.join(CANARY), CANARY));
        let result = match made {
            Ok(()) => run_in(o, cmd, &tmp, &top.join(CANARY)),
            Err(e) => err(format!("temp dir {}: {e}", top.display())),
        };
        let _ = std::fs::remove_dir_all(&top);
        result
    }

    fn run_in(o: &Options, cmd: &[String], tmp: &Path, canary: &Path) -> Result<i32, SetupError> {
        let profile = profile(o, tmp)?;
        let top = real(canary.parent().unwrap_or(Path::new("/")), "temp dir")?;
        for (flag, paths) in
            [("workspace", std::slice::from_ref(&o.workspace)), ("--ro", &o.ro[..]), ("--rw", &o.rw[..])]
        {
            for p in paths {
                if p.canonicalize().is_ok_and(|g| top.starts_with(&g)) {
                    return err(format!(
                        "{flag} {} holds the system temp dir {}, where the run's own files are; start with another TMPDIR",
                        p.display(),
                        top.display()
                    ));
                }
            }
        }
        close_inherited();
        let env = environment(o, tmp);
        let ws = real(&o.workspace, "workspace")?;
        // The profile itself, before the command: a profile the system refuses must not look
        // like the command's own failure.
        let check = Command::new(SANDBOX_EXEC)
            .args(["-p", &profile, "/usr/bin/true"])
            .env_clear()
            .current_dir(&ws)
            .output_locked()
            .map_err(|e| SetupError(format!("{SANDBOX_EXEC}: {e}")))?;
        if !check.status.success() {
            return err(format!("the system refused the profile: {}", String::from_utf8_lossy(&check.stderr).trim()));
        }
        // And that it holds: a file outside every allowed path must stay closed.
        let probe = Command::new(SANDBOX_EXEC)
            .args(["-p", &profile, "/bin/cat"])
            .arg(canary)
            .env_clear()
            .current_dir(&ws)
            .output_locked()
            .map_err(|e| SetupError(format!("{SANDBOX_EXEC}: {e}")))?;
        if probe.status.success() || !probe.stdout.is_empty() {
            return err("a file outside the allowed paths could be read under the profile");
        }
        // SAFETY: the handler only stores an integer.
        unsafe {
            for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
                libc::signal(sig, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
            }
        }
        let mut command = Command::new(SANDBOX_EXEC);
        command
            .args(["-p", &profile, "--"])
            .args(cmd)
            .env_clear()
            .envs(env)
            .current_dir(&ws)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .process_group(0);
        let mut child = command.spawn_locked().map_err(|e| SetupError(format!("{SANDBOX_EXEC}: {e}")))?;
        let group = child.id() as libc::pid_t;
        let terminal = foreground(group);
        let mut tree = Tree { group, seen: HashMap::new() };
        let started = Instant::now();
        let mut code = None;
        let status = loop {
            tree.look();
            if let Some(st) = child.try_wait().map_err(|e| SetupError(format!("wait: {e}")))? {
                break st;
            }
            let sig = STOP.load(Ordering::SeqCst);
            let late = o.timeout.is_some_and(|t| started.elapsed() >= t);
            if sig != 0 || late {
                code = Some(if late { EXIT_TIMEOUT } else { 128 + sig });
                tree.signal(libc::SIGTERM);
                let asked = Instant::now();
                while asked.elapsed() < STOP_GRACE && !tree.look().is_empty() {
                    let _ = child.try_wait();
                    std::thread::sleep(POLL);
                }
                tree.signal(libc::SIGKILL);
                break child.wait().map_err(|e| SetupError(format!("wait: {e}")))?;
            }
            std::thread::sleep(POLL);
        };
        // Nothing the command started outlives it. What is left is frozen first, so it cannot
        // start more while it is being found.
        for _ in 0..50 {
            tree.signal(libc::SIGSTOP);
            tree.signal(libc::SIGKILL);
            if tree.look().is_empty() {
                break;
            }
            std::thread::sleep(POLL);
        }
        if let Some(own) = terminal {
            // SAFETY: gives the terminal back to this process's group.
            unsafe {
                libc::tcsetpgrp(0, own);
            }
        }
        Ok(code.or(status.code()).unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
    }

    /// A file this process was handed open is not the command's: the walls do not check a
    /// descriptor that is already open. Every descriptor above 2 that is open now is marked to
    /// close when a child starts (this process's own already are).
    fn close_inherited() {
        let open: Vec<libc::c_int> = std::fs::read_dir("/dev/fd")
            .map(|d| d.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect())
            .unwrap_or_default();
        for fd in open.into_iter().filter(|fd| *fd > 2) {
            // SAFETY: reads and sets a flag of a descriptor number; a closed one gives an error.
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                }
            }
        }
    }

    /// With a terminal as stdin, the command's group becomes its foreground group, so the command
    /// can read from it. Returns this process's group, to give the terminal back.
    fn foreground(group: libc::pid_t) -> Option<libc::pid_t> {
        // SAFETY: terminal calls on file descriptor 0; SIGTTOU is ignored so the call does not
        // stop this process.
        unsafe {
            if libc::isatty(0) != 1 || libc::tcgetpgrp(0) != libc::getpgrp() {
                return None;
            }
            libc::signal(libc::SIGTTOU, libc::SIG_IGN);
            if libc::tcsetpgrp(0, group) != 0 {
                return None;
            }
            libc::kill(-group, libc::SIGCONT);
            Some(libc::getpgrp())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_callers_variables_win_and_nothing_else_is_there() {
        let o = Options {
            proxy: Some("127.0.0.1:8080".parse().unwrap()),
            base_env: vec![("PORT".into(), "3000".into())],
            env: vec![("HOME".into(), "/x".into()), ("HTTPS_PROXY".into(), "http://other".into())],
            ..Default::default()
        };
        let e = environment(&o, Path::new("/t"));
        let get = |k: &str| e.iter().filter(|(n, _)| n == k).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
        assert_eq!(get("HOME"), ["/x"]);
        assert_eq!(get("TMPDIR"), ["/t/tmp"]);
        assert_eq!(get("PORT"), ["3000"]);
        assert_eq!(get("HTTPS_PROXY"), ["http://other"]);
        assert_eq!(get("HTTP_PROXY"), ["http://127.0.0.1:8080"]);
        assert_eq!(e.len(), 10);
    }

    #[test]
    fn a_path_is_quoted_for_a_rule() {
        assert_eq!(quote(Path::new("/a b/c\"d\\e")), "\"/a b/c\\\"d\\\\e\"");
    }
}
