//! What macOS and Linux share: POSIX processes, signals, file modes and the terminal.

use std::fs;
use std::io::{self, BufRead};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering::Relaxed;

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn config_dir() -> PathBuf {
    super::xdg("XDG_CONFIG_HOME", ".config")
}

pub fn state_dir() -> PathBuf {
    super::xdg("XDG_STATE_HOME", ".local/state")
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

pub fn private_open(o: &mut fs::OpenOptions) {
    o.mode(0o600);
}

pub fn private_fix(f: &fs::File) {
    if f.metadata().is_ok_and(|m| m.permissions().mode() & 0o077 != 0) {
        let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
    }
}

pub fn make_private(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

/// The file's device and inode (see `super::folder_id`).
pub fn file_id(meta: &fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("{}:{}", meta.dev(), meta.ino())
}

pub fn alive(pid: u32) -> bool {
    i32::try_from(pid).is_ok_and(|pid| pid > 0 && unsafe { libc::kill(pid, 0) } == 0)
}

pub fn alive_since(pid: u32, _written: std::time::SystemTime) -> bool {
    alive(pid)
}

/// Nothing to hold: the program is the process (see `super::group`).
pub struct Group;

pub fn group(_child: &std::process::Child) -> Group {
    Group
}

pub fn own_group(cmd: &mut Command) {
    cmd.process_group(0);
}

pub fn end_group(child: &mut std::process::Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        if pid > 0 {
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
    }
    let _ = child.kill();
}

pub fn kill(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        if pid > 0 {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

pub fn parent() -> u32 {
    unsafe { libc::getppid() as u32 }
}

pub fn orphaned(parent: u32) -> bool {
    if unsafe { libc::getppid() as u32 } != parent {
        return true;
    }
    let mut p = libc::pollfd { fd: 2, events: libc::POLLOUT, revents: 0 }; // macOS reports POLLHUP on a pipe only when an event is requested
    unsafe { libc::poll(&mut p, 1, 0) > 0 && p.revents & (libc::POLLERR | libc::POLLHUP) != 0 }
}

pub fn detach(cmd: &mut Command) {
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    };
}

extern "C" fn on_signal(_: libc::c_int) {
    super::STOP.store(true, Relaxed);
}

pub fn catch_stop() {
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(signal, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
}

pub fn read_hidden() -> String {
    let mut line = String::new();
    unsafe {
        let mut term: libc::termios = std::mem::zeroed();
        let tty = libc::tcgetattr(0, &mut term) == 0;
        let saved = term;
        if tty {
            term.c_lflag &= !libc::ECHO;
            libc::tcsetattr(0, libc::TCSANOW, &term);
        }
        let _ = std::io::stdin().lock().read_line(&mut line);
        if tty {
            libc::tcsetattr(0, libc::TCSANOW, &saved);
            out!();
        }
    }
    line.trim().to_string()
}

pub fn shell(line: &str) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", line]);
    cmd
}

/// A program at this path, if there is one.
pub fn executable(path: &Path) -> Option<PathBuf> {
    path.is_file().then(|| path.to_path_buf())
}
