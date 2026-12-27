//! One lock around every start of a child process.
//!
//! On macOS the standard library creates a child's pipes and marks them close-on-exec in two
//! steps (there is no `pipe2`). A child that another thread starts between the two steps inherits
//! the pipe. If that child lives long (`git cat-file --batch`, a test command), the first child's
//! output never reaches end of file and `output()` waits forever, also after its own child has
//! exited. Seen as `make check` runs that hung inside `git::run`; a stand-alone program showed 4
//! of 5 902 `output()` calls stuck until the long-lived children were killed (0 of 115 077 on
//! Linux, where pipes are created close-on-exec in one step).
//!
//! Every start in the server goes through this module, so no child is started while another
//! thread is between the two steps. The lock is held for the start only, never while a child runs.
use std::io;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Mutex, MutexGuard};

static LOCK: Mutex<()> = Mutex::new(());

/// Held while a child process is started (for code that starts one without `LockedSpawn`).
pub fn guard() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub trait LockedSpawn {
    /// `spawn()` under the lock.
    fn spawn_locked(&mut self) -> io::Result<Child>;
    /// `output()`: stdin from nowhere, stdout and stderr captured.
    fn output_locked(&mut self) -> io::Result<Output>;
    /// `output()` for a command whose stdin or stderr the caller has set: only stdout is set here.
    fn output_locked_as_set(&mut self) -> io::Result<Output>;
    /// `status()`: the streams as the caller set them (inherited by default).
    fn status_locked(&mut self) -> io::Result<ExitStatus>;
}

impl LockedSpawn for Command {
    fn spawn_locked(&mut self) -> io::Result<Child> {
        let _g = guard();
        self.spawn()
    }

    fn output_locked(&mut self) -> io::Result<Output> {
        self.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.spawn_locked()?.wait_with_output()
    }

    fn output_locked_as_set(&mut self) -> io::Result<Output> {
        self.stdout(Stdio::piped());
        self.spawn_locked()?.wait_with_output()
    }

    fn status_locked(&mut self) -> io::Result<ExitStatus> {
        self.spawn_locked()?.wait()
    }
}
