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
//! macOS: a Seatbelt profile (`/usr/bin/sandbox-exec`), written for the run.
//!
//! Linux: bubblewrap (`bwrap`) builds the namespaces and the mounts; inside, this binary runs
//! again as a small first process (`sandbox-init`) that starts the command, carries its
//! connections to the proxy over a socket to the outside, and passes a stop on. Without `bwrap`,
//! or where the system does not let it work, `--sandbox` fails with [`EXIT_SETUP`].
//!
//! Other systems: `--sandbox` fails with [`EXIT_SETUP`].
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
    /// The workspace's block of ports, first and last: the command may listen on them and
    /// connect to them (macOS). On Linux the command's loopback is its own and needs no rule.
    pub loopback: Option<(u16, u16)>,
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
        // On Linux the command has its own network: the proxy answers there on the same port
        // of its loopback address.
        let p = if cfg!(target_os = "linux") { SocketAddr::from(([127, 0, 0, 1], p.port())) } else { p };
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
    if let Some((lo, hi)) = o.loopback {
        // TCP on the block's ports and no others. A rule cannot name a port chosen later, so a
        // listener on port 0 gets a port nothing inside may connect to. `localhost` means every
        // address of this machine: see the limits in docs/workspaces.md.
        for port in lo..=hi {
            s += &format!(
                "(allow network-bind network-inbound (local tcp \"localhost:{port}\"))\n(allow network-outbound (remote tcp \"localhost:{port}\"))\n"
            );
        }
    }
    Ok(s)
}

/// With `loopback` on macOS the command may connect to the block's ports on every address of
/// this machine, so a service that listens on one of them would be inside the walls: refused.
/// So is a block in the range the system hands out to programs that ask for any free port,
/// where such a service could appear at any moment. Linux has its own loopback and nothing to check.
#[cfg(target_os = "macos")]
fn block_is_free(o: &Options) -> Result<(), SetupError> {
    let Some((lo, hi)) = o.loopback else { return Ok(()) };
    let limit = |name: &std::ffi::CStr| -> Result<u16, SetupError> {
        let (mut v, mut len) = (0 as libc::c_int, std::mem::size_of::<libc::c_int>());
        // SAFETY: `v` is an int and `len` its size, as the two sysctls expect.
        let r = unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut v).cast(), &mut len, std::ptr::null_mut(), 0) };
        match u16::try_from(v) {
            Ok(v) if r == 0 => Ok(v),
            _ => err(format!("--loopback: cannot read {}", name.to_string_lossy())),
        }
    };
    let (first, last) = (limit(c"net.inet.ip.portrange.first")?, limit(c"net.inet.ip.portrange.last")?);
    if lo <= last.max(first) && hi >= first.min(last) {
        return err(format!(
            "--loopback: the workspace's ports {lo}-{hi} lie in the range the system gives to any program ({first}-{last}); choose another port base"
        ));
    }
    // An address that does not answer at all (an interface that is down, a tunnel) cannot be
    // reached from inside either: it is left after a short wait. The loopback always answers,
    // so silence there is a listener too busy to accept, and counts as taken. One thread per
    // address, so the silent ones cost one wait together.
    let probe = |mut to: SocketAddr| -> Result<(), SetupError> {
        let wait = Duration::from_millis(if to.ip().is_loopback() { 1000 } else { 300 });
        for port in lo..=hi {
            to.set_port(port);
            match std::net::TcpStream::connect_timeout(&to, wait) {
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {}
                Ok(_) => {
                    return err(format!(
                        "--loopback: something on this machine already listens on {to}, a port of the workspace's block"
                    ));
                }
                Err(e) if to.ip().is_loopback() => {
                    return err(format!("--loopback: cannot tell whether {to} is free: {e}"));
                }
                Err(_) => break,
            }
        }
        Ok(())
    };
    let addresses = own_addresses()?;
    std::thread::scope(|s| {
        let runs: Vec<_> = addresses.iter().map(|&a| s.spawn(move || probe(a))).collect();
        runs.into_iter().try_for_each(|r| r.join().unwrap_or_else(|_| err("--loopback: the port check failed")))
    })
}

#[cfg(not(target_os = "macos"))]
fn block_is_free(_: &Options) -> Result<(), SetupError> {
    Ok(())
}

/// Every address of this machine's interfaces, with port 0; an IPv6 one keeps its scope.
#[cfg(target_os = "macos")]
fn own_addresses() -> Result<Vec<SocketAddr>, SetupError> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list` with a chain it owns until freeifaddrs.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return err(format!("--loopback: cannot list this machine's addresses: {}", std::io::Error::last_os_error()));
    }
    let mut found = Vec::new();
    let mut at = list;
    while !at.is_null() {
        // SAFETY: `at` is a live entry of the chain; its address, when set, is a sockaddr of the
        // family it names.
        unsafe {
            let a = (*at).ifa_addr;
            if !a.is_null() {
                match (*a).sa_family as libc::c_int {
                    libc::AF_INET => {
                        let a = *a.cast::<libc::sockaddr_in>();
                        let ip = std::net::Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr));
                        found.push(SocketAddr::new(ip.into(), 0));
                    }
                    libc::AF_INET6 => {
                        let a = *a.cast::<libc::sockaddr_in6>();
                        let ip = std::net::Ipv6Addr::from(a.sin6_addr.s6_addr);
                        found.push(SocketAddr::V6(std::net::SocketAddrV6::new(ip, 0, 0, a.sin6_scope_id)));
                    }
                    _ => {}
                }
            }
            at = (*at).ifa_next;
        }
    }
    // SAFETY: `list` came from getifaddrs and is freed once.
    unsafe { libc::freeifaddrs(list) };
    found.sort();
    found.dedup();
    Ok(found)
}

/// Runs `cmd` inside the walls. Ok: the command ran, and this is the exit code for this process
/// (the command's own, 128 + the signal that ended it, or [`EXIT_TIMEOUT`]). Err: a wall could
/// not be built and the command did not run; the caller exits with [`EXIT_SETUP`].
pub fn run(o: &Options, cmd: &[String]) -> Result<i32, SetupError> {
    // `top` holds the command's temp dir and, beside it, what the command must not reach: a file
    // that checks the walls are up, and on Linux the socket to the outside.
    let top = temp_dir()?;
    let tmp = top.join("in");
    let made = [tmp.clone(), tmp.join(HOME_DIR), tmp.join(TMP_DIR)]
        .iter()
        .try_for_each(std::fs::create_dir)
        .and_then(|()| std::fs::write(top.join(CANARY), CANARY));
    let result = match made {
        Ok(()) => {
            outside_grants(o, &top).and_then(|()| block_is_free(o)).and_then(|()| close_inherited()).and_then(|()| {
                STOP.store(0, std::sync::atomic::Ordering::SeqCst);
                imp::run_in(o, cmd, &tmp, &top)
            })
        }
        Err(e) => err(format!("temp dir {}: {e}", top.display())),
    };
    let _ = std::fs::remove_dir_all(&top);
    result
}

const CANARY: &str = "treeyard-sandbox-canary";
const POLL: Duration = Duration::from_millis(20);

static STOP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

extern "C" fn on_signal(sig: libc::c_int) {
    STOP.store(sig, std::sync::atomic::Ordering::SeqCst);
}

/// SIGTERM, SIGINT and SIGHUP to this process become a stop of the command.
fn watch_signals() {
    // SAFETY: the handler only stores an integer.
    unsafe {
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(sig, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
        }
    }
}

/// The signal that asked for a stop, if one came.
fn stop_signal() -> Option<i32> {
    Some(STOP.load(std::sync::atomic::Ordering::SeqCst)).filter(|s| *s != 0)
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

/// The run's own files must lie outside everything the command is given.
fn outside_grants(o: &Options, top: &Path) -> Result<(), SetupError> {
    let top = real(top, "temp dir")?;
    for (flag, paths) in [("workspace", std::slice::from_ref(&o.workspace)), ("--ro", &o.ro[..]), ("--rw", &o.rw[..])] {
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
    Ok(())
}

/// A file this process was handed open is not the command's: the walls do not check a
/// descriptor that is already open. Every descriptor above 2 that is open now is marked to
/// close when a child starts (this process's own already are).
fn close_inherited() -> Result<(), SetupError> {
    // Without the list of open descriptors there is no telling what would be handed on.
    let open: Vec<libc::c_int> = std::fs::read_dir("/dev/fd")
        .map(|d| d.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect())
        .map_err(|e| SetupError(format!("/dev/fd, the list of open files: {e}")))?;
    for fd in open.into_iter().filter(|fd| *fd > 2) {
        // SAFETY: reads and sets a flag of a descriptor number; a closed one gives an error.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
    Ok(())
}

/// The first process inside a Linux sandbox (`treeyard sandbox-init`, started by [`run`]). Not
/// for use by hand.
pub fn init(socket: Option<&Path>, token: &str, listen: Option<u16>, probe: Option<&Path>, cmd: &[String]) -> i32 {
    #[cfg(target_os = "linux")]
    {
        if probe.is_none() && cmd.is_empty() {
            eprintln!("sandbox: no command");
            return EXIT_SETUP;
        }
        linux_init::main(socket, token, listen, probe, cmd)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (socket, token, listen, probe, cmd);
        eprintln!("sandbox-init is the first process of a Linux sandbox; it has no use here");
        EXIT_SETUP
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod imp {
    use super::*;

    pub fn run_in(_: &Options, _: &[String], _: &Path, _: &Path) -> Result<i32, SetupError> {
        err("not built for this system (macOS and Linux only)")
    }
}

/// Bytes between two connections, both ways, until both ends are done.
#[cfg(target_os = "linux")]
fn relay<A, B>(a: A, b: B)
where
    A: std::io::Read + std::io::Write + Send + 'static,
    B: std::io::Read + std::io::Write + Send + 'static,
    for<'x> &'x A: std::io::Read + std::io::Write,
    for<'x> &'x B: std::io::Read + std::io::Write,
    A: Shut + Sync,
    B: Shut + Sync,
{
    let (a, b) = (std::sync::Arc::new(a), std::sync::Arc::new(b));
    let (a2, b2) = (a.clone(), b.clone());
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut &*a2, &mut &*b2);
        b2.shut_write();
    });
    let _ = std::io::copy(&mut &*b, &mut &*a);
    a.shut_write();
}

/// The writing half of a connection, closed alone.
#[cfg(target_os = "linux")]
trait Shut {
    fn shut_write(&self);
}

#[cfg(target_os = "linux")]
impl Shut for std::net::TcpStream {
    fn shut_write(&self) {
        let _ = self.shutdown(std::net::Shutdown::Write);
    }
}

#[cfg(target_os = "linux")]
impl Shut for std::os::unix::net::UnixStream {
    fn shut_write(&self) {
        let _ = self.shutdown(std::net::Shutdown::Write);
    }
}

#[cfg(target_os = "linux")]
mod linux_init {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::ExitStatusExt;

    pub fn main(socket: Option<&Path>, token: &str, listen: Option<u16>, probe: Option<&Path>, cmd: &[String]) -> i32 {
        match start(socket, token, listen) {
            Ok(control) => {
                if let Some(p) = probe {
                    // The check before the real run: the socket and the port work, and a file
                    // outside every allowed path is not there.
                    return if std::fs::File::open(p).is_ok() { 3 } else { 0 };
                }
                command(control, cmd)
            }
            Err(e) => {
                eprintln!("sandbox: {e}");
                EXIT_SETUP
            }
        }
    }

    /// Opens the line to the outside and, with a port, the proxy's stand-in on the loopback
    /// address. Returns the line a stop comes over.
    fn start(socket: Option<&Path>, token: &str, listen: Option<u16>) -> std::io::Result<UnixStream> {
        let other = |m: String| std::io::Error::other(m);
        let socket = socket.ok_or_else(|| other("no socket given".into()))?.to_path_buf();
        let mut control = UnixStream::connect(&socket).map_err(|e| other(format!("the socket to the outside: {e}")))?;
        // The launcher learns from this line that the walls stand and this process runs, and
        // answers; only then does the command start.
        control.write_all(format!("K{token}").as_bytes())?;
        control.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut answer = [0u8; 1];
        if control.read_exact(&mut answer).is_err() || answer[0] != b'A' {
            return Err(other("no answer from the launcher".into()));
        }
        control.set_read_timeout(None)?;
        if let Some(port) = listen {
            let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| {
                other(format!("listening on 127.0.0.1:{port} inside (a port below 1024 cannot be used): {e}"))
            })?;
            std::thread::spawn(move || {
                for conn in listener.incoming().flatten() {
                    let socket = socket.clone();
                    std::thread::spawn(move || {
                        if let Ok(mut out) = UnixStream::connect(&socket)
                            && out.write_all(b"C").is_ok()
                        {
                            relay(conn, out);
                        }
                    });
                }
            });
        }
        Ok(control)
    }

    fn command(mut control: UnixStream, cmd: &[String]) -> i32 {
        let mut child = match std::process::Command::new(&cmd[0]).args(&cmd[1..]).spawn() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("treeyard: run {}: {e}", cmd[0]);
                return 127;
            }
        };
        std::thread::spawn(move || {
            let mut b = [0u8; 1];
            while control.read_exact(&mut b).is_ok() {
                if b[0] == b'T' {
                    // Every process in here except this one and the namespace's first.
                    // SAFETY: a plain signal.
                    unsafe {
                        libc::kill(-1, libc::SIGTERM);
                    }
                }
            }
        });
        match child.wait() {
            Ok(st) => st.code().unwrap_or_else(|| 128 + st.signal().unwrap_or(0)),
            Err(_) => 1,
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use crate::spawn::LockedSpawn;
    use std::ffi::OsString;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    /// Where this binary and the socket to the outside are inside the sandbox.
    const INIT: &str = "/.treeyard-sandbox-init";
    const SOCKET: &str = "/.treeyard-sandbox.sock";

    /// What a process needs to start, read-only: programs and libraries, and from `/etc` only
    /// what finding libraries, certificates and time zones needs.
    const SYSTEM_DIRS: &[&str] = &["/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32"];
    const ETC: &[&str] = &[
        "/etc/ssl",
        "/etc/ca-certificates",
        "/etc/pki",
        "/etc/alternatives",
        "/etc/ld.so.cache",
        "/etc/ld.so.conf",
        "/etc/ld.so.conf.d",
        "/etc/nsswitch.conf",
        "/etc/localtime",
    ];

    /// bubblewrap from a system directory only: it runs outside the walls, so one found through
    /// the caller's PATH (a `bwrap` in the working directory) would be the caller's trust given away.
    fn bwrap() -> Result<PathBuf, SetupError> {
        use std::os::unix::fs::PermissionsExt;
        ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
            .ok_or_else(|| {
                SetupError("bubblewrap is not installed (no bwrap in /usr/bin, /bin or /usr/local/bin)".into())
            })
    }

    /// The arguments of `bwrap` up to the command.
    fn arguments(o: &Options, tmp: &Path, top: &Path, token: &str) -> Result<Vec<OsString>, SetupError> {
        let ws = real(&o.workspace, "workspace")?;
        let tmp = real(tmp, "temp dir")?;
        let top = real(top, "temp dir")?;
        let mut a: Vec<OsString> = Vec::new();
        let mut add = |items: &[&std::ffi::OsStr]| a.extend(items.iter().map(|s| s.to_os_string()));
        let s = std::ffi::OsStr::new;
        for flag in [
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-net",
            "--unshare-cgroup-try",
            // No namespaces of its own inside: they would give the command new rights there.
            "--disable-userns",
            // If this process dies, so does everything inside.
            "--die-with-parent",
            // No way to the caller's terminal.
            "--new-session",
        ] {
            add(&[s(flag)]);
        }
        add(&[s("--cap-drop"), s("ALL"), s("--hostname"), s("sandbox")]);
        add(&[s("--ro-bind"), s("/usr"), s("/usr")]);
        if Path::new("/usr/local").is_dir() {
            // What the user installed beside the system is not a system file.
            add(&[s("--tmpfs"), s("/usr/local")]);
        }
        for d in SYSTEM_DIRS {
            let p = Path::new(d);
            if let Ok(to) = p.read_link() {
                add(&[s("--symlink"), to.as_os_str(), s(d)]);
            } else if p.is_dir() {
                add(&[s("--ro-bind"), s(d), s(d)]);
            }
        }
        for f in ETC {
            add(&[s("--ro-bind-try"), s(f), s(f)]);
        }
        // Who the user is, and nobody else.
        // SAFETY: plain getters.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        let home = tmp.join(HOME_DIR);
        let home = home.to_string_lossy();
        if home.contains([':', '\n']) {
            return err(format!("the temp dir {home} cannot be written in a passwd line; start with another TMPDIR"));
        }
        let (passwd, group) = if uid == 0 {
            (format!("root:x:0:{gid}:root:{home}:/bin/sh\n"), format!("root:x:{gid}:\n"))
        } else {
            (
                format!("root:x:0:0:root:/root:/bin/sh\nuser:x:{uid}:{gid}:user:{home}:/bin/sh\n"),
                format!("root:x:0:\nuser:x:{gid}:\n"),
            )
        };
        for (name, text) in [("passwd", passwd), ("group", group)] {
            let f = top.join(name);
            std::fs::write(&f, text).map_err(|e| SetupError(format!("{}: {e}", f.display())))?;
            let inside = format!("/etc/{name}");
            add(&[s("--ro-bind"), f.as_os_str(), s(&inside)]);
        }
        add(&[s("--proc"), s("/proc"), s("--dev"), s("/dev"), s("--tmpfs"), s("/tmp")]);
        // Written places first, read-only ones after them: a read-only path inside a written one
        // stays read-only.
        let mut bound: Vec<PathBuf> = vec![ws.clone(), tmp.clone()];
        let mut links: Vec<PathBuf> = Vec::new();
        let mut ro_ends: Vec<PathBuf> = Vec::new();
        add(&[s("--bind"), ws.as_os_str(), ws.as_os_str(), s("--bind"), tmp.as_os_str(), tmp.as_os_str()]);
        for p in &o.rw {
            let (l, end) = hops(p, "--rw")?;
            links.extend(l);
            add(&[s("--bind"), end.as_os_str(), end.as_os_str()]);
            bound.push(end);
        }
        for p in &o.ro {
            let (l, end) = hops(p, "--ro")?;
            if ws.starts_with(&end) || tmp.starts_with(&end) {
                return err(format!("--ro {}: it holds the workspace or the temp dir, which are written", p.display()));
            }
            if let Some(inner) = bound.iter().skip(2).find(|b| b.starts_with(&end)) {
                return err(format!("--ro {}: it holds the --rw path {}", p.display(), inner.display()));
            }
            links.extend(l);
            ro_ends.push(end);
        }
        ro_ends.sort();
        ro_ends.dedup();
        // Inside a written place, the directories above a read-only path become mount points of
        // their own: such a directory cannot be renamed or removed, so the path keeps its name.
        // All of them first, then the read-only paths, outer before inner: a later mount would
        // hide an earlier one below it.
        let mut above: BTreeSet<PathBuf> = BTreeSet::new();
        for end in &ro_ends {
            let Some(root) =
                bound.iter().filter(|b| end.starts_with(b) && *b != end).max_by_key(|b| b.as_os_str().len())
            else {
                continue;
            };
            for d in end.ancestors().skip(1).take_while(|a| *a != root.as_path()) {
                // Below another read-only path nothing can be renamed anyway.
                if !ro_ends.iter().any(|r| d.starts_with(r)) {
                    above.insert(d.to_path_buf());
                }
            }
        }
        for d in &above {
            add(&[s("--bind"), d.as_os_str(), d.as_os_str()]);
        }
        for end in &ro_ends {
            add(&[s("--ro-bind"), end.as_os_str(), end.as_os_str()]);
        }
        bound.extend(ro_ends);
        let private = ws.join(crate::workspace::PRIVATE);
        if private.is_dir() {
            // The workspace's own records are not the command's to change.
            add(&[s("--ro-bind"), private.as_os_str(), private.as_os_str()]);
        }
        // A given path that is a link: the link itself, where no bound directory already holds it.
        for l in links {
            // (Not inside a read-only system directory either: the link is there already, or
            // the path was not let in.)
            let system = !l.starts_with("/usr/local")
                && ["/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/etc", "/proc", "/dev"]
                    .iter()
                    .any(|d| l.starts_with(d));
            let held = system || bound.iter().any(|b| l.starts_with(b));
            if !held && let Ok(to) = l.read_link() {
                add(&[s("--symlink"), to.as_os_str(), l.as_os_str()]);
            }
        }
        if Path::new("/usr/local").is_dir() {
            add(&[s("--remount-ro"), s("/usr/local")]);
        }
        let exe = std::env::current_exe().map_err(|e| SetupError(format!("this program's own path: {e}")))?;
        let socket = top.join("bridge.sock");
        add(&[s("--ro-bind"), exe.as_os_str(), s(INIT), s("--ro-bind"), socket.as_os_str(), s(SOCKET)]);
        add(&[s("--remount-ro"), s("/"), s("--chdir"), ws.as_os_str()]);
        add(&[s("--"), s(INIT), s("sandbox-init"), s("--socket"), s(SOCKET), s("--token"), s(token)]);
        if let Some(p) = o.proxy {
            let port = p.port().to_string();
            add(&[s("--listen"), s(&port)]);
        }
        Ok(a)
    }

    /// What the outside end of the socket knows.
    #[derive(Default)]
    struct Line {
        /// The word the first process of the launch in progress must say.
        token: Mutex<String>,
        /// That process said it: the walls of this launch stand.
        started: AtomicBool,
        /// The connection a stop goes over.
        control: Mutex<Option<UnixStream>>,
        /// Connections being carried or waited on now.
        open: AtomicUsize,
    }

    /// At most this many connections at a time; more are closed at once. The command can
    /// reach the socket itself, so it must not be able to use up the launcher.
    const MAX_OPEN: usize = 256;

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The outside end of the socket. A connection that starts with `K` and the launch's word is
    /// the first process inside: it is answered and kept, to send a stop over. One that starts
    /// with `C` is carried to the proxy, and only there. Anything else is closed.
    fn bridge(listener: UnixListener, proxy: Option<SocketAddr>, line: Arc<Line>) {
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                if line.open.fetch_add(1, Ordering::SeqCst) >= MAX_OPEN {
                    line.open.fetch_sub(1, Ordering::SeqCst);
                    continue;
                }
                let line = line.clone();
                std::thread::spawn(move || {
                    serve(conn, proxy, &line);
                    line.open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
    }

    fn serve(mut conn: UnixStream, proxy: Option<SocketAddr>, line: &Line) {
        // A connection that says nothing does not hold a thread for long.
        let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
        let mut kind = [0u8; 1];
        if conn.read_exact(&mut kind).is_err() {
            return;
        }
        match (kind[0], proxy) {
            (b'K', _) => {
                let mut said = [0u8; 16];
                let expected = lock(&line.token).clone();
                if conn.read_exact(&mut said).is_ok() && !expected.is_empty() && said == expected.as_bytes() {
                    let _ = conn.set_read_timeout(None);
                    if let Ok(keep) = conn.try_clone()
                        && conn.write_all(b"A").is_ok()
                    {
                        line.started.store(true, Ordering::SeqCst);
                        *lock(&line.control) = Some(keep);
                    }
                }
            }
            (b'C', Some(addr)) => {
                let _ = conn.set_read_timeout(None);
                if let Ok(out) = TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
                    relay(conn, out);
                }
            }
            _ => {}
        }
    }

    /// A new word for the next launch; nothing has started yet.
    fn arm(line: &Line) -> String {
        let token = format!("{:016x}", rand::random::<u64>());
        *lock(&line.token) = token.clone();
        line.started.store(false, Ordering::SeqCst);
        *lock(&line.control) = None;
        token
    }

    pub fn run_in(o: &Options, cmd: &[String], tmp: &Path, top: &Path) -> Result<i32, SetupError> {
        let bwrap = bwrap()?;
        let listener = UnixListener::bind(top.join("bridge.sock")).map_err(|e| SetupError(format!("socket: {e}")))?;
        let line: Arc<Line> = Arc::default();
        bridge(listener, o.proxy, line.clone());
        // The whole set-up once before the command, so that a system that does not let it work
        // is not taken for the command's own failure: the namespaces, the mounts, the socket,
        // the port, and a file beside the temp dir that must not be there.
        // The command's variables are bubblewrap's own environment, which it hands on: as
        // arguments their values would stand in the process table for every local user to read.
        let env = environment(o, &real(tmp, "temp dir")?);
        let token = arm(&line);
        let check = Command::new(&bwrap)
            .args(arguments(o, tmp, top, &token)?)
            .arg("--probe")
            .arg(top.join(CANARY))
            .env_clear()
            .envs(env.clone())
            .output_locked()
            .map_err(|e| SetupError(format!("{}: {e}", bwrap.display())))?;
        match check.status.code() {
            Some(0) if line.started.load(Ordering::SeqCst) => {}
            Some(3) => return err("a file outside the allowed paths could be read inside"),
            _ => {
                let said = String::from_utf8_lossy(&check.stderr).trim().replace('\n', "; ");
                // Ubuntu 23.10 and later let a program make user namespaces only with an
                // AppArmor profile that says so; the namespace then exists without its rights.
                let hint = if said.contains("not permitted") || said.contains("Permission denied") {
                    " (the system does not let bwrap use user namespaces; on Ubuntu see \
                     kernel.apparmor_restrict_unprivileged_userns and the AppArmor profile for bwrap)"
                } else {
                    ""
                };
                return err(format!("bubblewrap could not build the sandbox: {said}{hint}"));
            }
        }
        let token = arm(&line);
        watch_signals();
        let mut child = Command::new(&bwrap)
            .args(arguments(o, tmp, top, &token)?)
            .arg("--")
            .args(cmd)
            .env_clear()
            .envs(env)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn_locked()
            .map_err(|e| SetupError(format!("{}: {e}", bwrap.display())))?;
        let started = Instant::now();
        let mut code = None;
        let status = loop {
            if let Some(st) = child.try_wait().map_err(|e| SetupError(format!("wait: {e}")))? {
                break st;
            }
            let sig = stop_signal();
            let late = o.timeout.is_some_and(|t| started.elapsed() >= t);
            if sig.is_some() || late {
                code = Some(if late { EXIT_TIMEOUT } else { 128 + sig.unwrap_or(0) });
                // SIGTERM to every process inside, through the first one; then the end of
                // bubblewrap, which takes the whole namespace with it.
                if let Some(c) = lock(&line.control).as_mut() {
                    let _ = c.write_all(b"T");
                }
                let asked = Instant::now();
                while asked.elapsed() < STOP_GRACE && !matches!(child.try_wait(), Ok(Some(_))) {
                    std::thread::sleep(POLL);
                }
                let _ = child.kill();
                break child.wait().map_err(|e| SetupError(format!("wait: {e}")))?;
            }
            std::thread::sleep(POLL);
        };
        if !line.started.load(Ordering::SeqCst) {
            // The set-up that worked a moment ago did not work now (a path went away in
            // between): what ended was bubblewrap, not the command.
            return err(format!("bubblewrap could not build the sandbox ({status})"));
        }
        Ok(code.or(status.code()).unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::spawn::LockedSpawn;
    use std::collections::HashMap;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, Stdio};
    use std::time::Instant;

    const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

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

    pub fn run_in(o: &Options, cmd: &[String], tmp: &Path, top: &Path) -> Result<i32, SetupError> {
        if !Path::new(SANDBOX_EXEC).is_file() {
            return err(format!("{SANDBOX_EXEC} is missing"));
        }
        let canary = top.join(CANARY);
        let profile = profile(o, tmp)?;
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
            .arg(&canary)
            .env_clear()
            .current_dir(&ws)
            .output_locked()
            .map_err(|e| SetupError(format!("{SANDBOX_EXEC}: {e}")))?;
        if probe.status.success() || !probe.stdout.is_empty() {
            return err("a file outside the allowed paths could be read under the profile");
        }
        watch_signals();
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
            let sig = stop_signal();
            let late = o.timeout.is_some_and(|t| started.elapsed() >= t);
            if sig.is_some() || late {
                code = Some(if late { EXIT_TIMEOUT } else { 128 + sig.unwrap_or(0) });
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
