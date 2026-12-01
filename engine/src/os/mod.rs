//! The platform layer: everything parley needs from the operating system that is not the
//! same on macOS, Linux and Windows, behind one small API. The rest of the program asks
//! here and never names a platform itself.
//!
//!   directories   `home`, `config_dir`, `state_dir`
//!   private files `private_dir`, `private_file`, `make_private`
//!   flags         `touch` (an empty file whose age is read), `folder_id`
//!   locks         `try_lock`, `lock` (whole-file, released by the kernel when a process dies)
//!   processes     `alive`, `alive_since`, `kill`, `group`, `own_group`, `end_group`,
//!                 `parent`, `orphaned`, `detach`, `watchdog`, `catch_stop`, `stop_requested`
//!   terminal      `read_hidden`, `open_terminal` (a tab that runs a command; macOS only)
//!   commands      `shell`, `which`
//!   secrets       `Keystore`, `keystore`
//!   local voice   `LocalVoice`, `local_voice`
//!   the platform  `NAME`, `mic_permission_hint`, `mic_denied`, `opens_in_background`
//!
//! `unix.rs` holds what macOS and Linux share, `macos.rs` and `linux.rs` what they do not,
//! and `windows.rs` the Windows side (compiled and run in CI, not yet run on a Windows PC by
//! a person: see the comment at its top). `voice.rs` holds the local voices that are
//! programs, `say` and `espeak-ng`; Windows' own voice is in `windows.rs`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as imp;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(all(unix, not(target_os = "macos")))]
use linux as platform;

#[cfg(windows)]
use windows as platform;

mod voice;

pub use voice::LocalVoice;

/// The platform's name, as `doctor` and `status` say it.
pub const NAME: &str = platform::NAME;

// ───────────────────────── directories ─────────────────────────

/// The user's home directory.
pub fn home() -> PathBuf {
    imp::home()
}

/// Where the config file lives by default, before any `PARLEY_CONFIG_DIR`: the XDG config
/// directory on macOS and Linux (`~/.config/parley`), `%APPDATA%\parley` on Windows.
pub fn config_dir() -> PathBuf {
    imp::config_dir()
}

/// Where session flags, locks, scratch audio and the log live by default, before any
/// `PARLEY_STATE`: the XDG state directory on macOS and Linux (`~/.local/state/parley`),
/// `%LOCALAPPDATA%\parley\state` on Windows.
pub fn state_dir() -> PathBuf {
    imp::state_dir()
}

/// The XDG rule shared by macOS and Linux: `$var/parley`, or `~/<fallback>/parley`.
#[cfg_attr(windows, allow(dead_code))]
fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(x) if !x.is_empty() => PathBuf::from(x).join("parley"),
        _ => home().join(fallback).join("parley"),
    }
}

// ───────────────────────── private files ─────────────────────────

/// A directory only its owner can enter (0700), made if it is not there.
pub fn private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    imp::private_dir(path)
}

/// A file only its owner can read (0600), created that way, for appending or rewriting.
/// A file that was made some other way is made private here.
pub fn private_file(path: &Path, append: bool) -> io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.create(true);
    if append {
        o.append(true);
    } else {
        o.write(true).truncate(true);
    }
    imp::private_open(&mut o);
    let f = o.open(path)?;
    imp::private_fix(&f);
    Ok(f)
}

/// Make an existing file readable by its owner alone.
pub fn make_private(path: &Path) -> io::Result<()> {
    imp::make_private(path)
}

/// Write an empty flag file and mark it as written now. Every flag whose age parley reads
/// (`modified`) is written this way, not with `fs::write(path, "")`: on Windows, Rust
/// rewrites an existing file by opening it and cutting it to nothing, and an empty file cut
/// to nothing has not changed, so its time stays where it was. On macOS and Linux the
/// truncation alone moves the time; the explicit time costs nothing there.
pub fn touch(path: &Path) -> io::Result<()> {
    let f = fs::OpenOptions::new().create(true).write(true).truncate(true).open(path)?;
    f.set_modified(std::time::SystemTime::now())
}

/// What tells this folder from another made later at the same path, or put there through a
/// link: on macOS and Linux its device and inode, and its creation time where the file
/// system keeps one (on Windows that time alone). None when the folder cannot be read.
pub fn folder_id(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let born = meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    Some(format!("{}:{born}", imp::file_id(&meta)))
}

// ───────────────────────── locks ─────────────────────────

/// Take an exclusive lock on the whole file without waiting. The kernel releases it when
/// the file is closed or the process dies. On Windows such a lock is mandatory: no other
/// process can read the file while it is held, so a lock file never carries data.
pub fn try_lock(f: &fs::File) -> bool {
    f.try_lock().is_ok()
}

/// The same, waiting for it.
pub fn lock(f: &fs::File) -> bool {
    f.lock().is_ok()
}

// ───────────────────────── processes ─────────────────────────

/// Is a process with this id alive (and ours to signal)? Where the id was written down to
/// be looked at later, `alive_since` is the question to ask.
#[cfg_attr(not(test), allow(dead_code))]
pub fn alive(pid: u32) -> bool {
    imp::alive(pid)
}

/// Is the process that wrote its id at `written` still alive? Where ids are reused soon
/// (Windows), a process created after that moment is another one with the same id.
pub fn alive_since(pid: u32, written: std::time::SystemTime) -> bool {
    imp::alive_since(pid, written)
}

/// End a process at once, with no chance to clean up: with everything it started, when it
/// was started in a `group`.
pub fn kill(pid: u32) {
    imp::kill(pid)
}

/// The child and whatever it starts, ended together when the group is dropped. On Windows a
/// job object, so that `claude.cmd` and the node process behind it end as one; on macOS
/// and Linux the program is the process, and nothing more is needed.
pub use imp::Group;

pub fn group(child: &std::process::Child) -> Group {
    imp::group(child)
}

/// Start `cmd` as a process group of its own on macOS and Linux (Windows has `group`), so
/// that `end_group` can end it with everything it started, should it run too long.
pub fn own_group(cmd: &mut Command) {
    imp::own_group(cmd)
}

/// End a child started with `own_group` (and `group`) and whatever it started. Called
/// before the child is waited for, while its id can still name only its own group.
pub fn end_group(child: &mut std::process::Child) {
    imp::end_group(child)
}

/// This process's parent, as it is now. `orphaned` compares against it later.
pub fn parent() -> u32 {
    imp::parent()
}

/// True when the hook this process serves has nobody left to report to: its parent is
/// gone, or nobody holds the other end of its stderr.
pub fn orphaned(parent: u32) -> bool {
    imp::orphaned(parent)
}

/// Make `cmd` start a process that outlives this one and whatever ends it: a session of
/// its own on Unix, a detached process group on Windows.
pub fn detach(cmd: &mut Command) {
    imp::detach(cmd)
}

/// Whatever else happens, this process ends after `limit`: a thread that waits and then
/// exits.
pub fn watchdog(limit: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        std::process::exit(0);
    });
}

static STOP: AtomicBool = AtomicBool::new(false);

/// From now on, SIGTERM, SIGINT and SIGHUP (on Windows, a console close or Ctrl+C) ask
/// parley to wind down instead of killing it: `stop_requested` turns true.
pub fn catch_stop() {
    imp::catch_stop()
}

/// Has the system asked this process to stop?
pub fn stop_requested() -> bool {
    STOP.load(Relaxed)
}

// ───────────────────────── terminal ─────────────────────────

/// Read one line from the terminal without echoing it, so a pasted key never sits on screen.
pub fn read_hidden() -> String {
    imp::read_hidden()
}

// ───────────────────────── commands ─────────────────────────

/// A command line run by the platform's shell: `/bin/sh -c` on Unix, `cmd /C` on Windows.
pub fn shell(line: &str) -> Command {
    imp::shell(line)
}

/// Find a program even when the host app started with a bare PATH (as GUI apps do). A name
/// with a path separator is taken as a path (`~/` expanded); a bare name is looked for on
/// PATH and then in the places the platform's package managers use.
pub fn which(cmd: &str) -> Option<PathBuf> {
    which_in(cmd, &std::env::var_os("PATH").unwrap_or_default())
}

/// The same, with `path` for PATH: a test never changes the process's own, which every
/// other test that starts a program by name reads at the same moment.
fn which_in(cmd: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    if cmd.contains('/') || cmd.contains(std::path::MAIN_SEPARATOR) {
        let p = crate::cfg::expand(cmd);
        return imp::executable(&p);
    }
    let dirs = std::env::split_paths(path).chain(platform::extra_path());
    let found = dirs.filter(|d| !d.as_os_str().is_empty()).find_map(|d| imp::executable(&d.join(cmd)));
    found
}

/// The arguments that give a headless `claude` its system prompt. A batch file (npm's
/// `claude.cmd` shim on Windows) cannot be handed an argument with a line break: Rust
/// refuses to start one ("batch file arguments are invalid"), since cmd.exe would end the
/// command there. For a batch file the prompt goes in a file in the state directory, named
/// by its hash, and `--system-prompt-file` names it. The prompt is parley's own text,
/// never the user's words (those go in on stdin).
pub fn system_prompt_args(exe: &Path, system: &str) -> [String; 2] {
    prompt_args_in(&crate::cfg::state_dir(), exe, system)
}

/// The same for text added to Claude Code's own system prompt (`--append-system-prompt`).
pub fn append_prompt_args(exe: &Path, text: &str) -> [String; 2] {
    flag_args_in(&crate::cfg::state_dir(), exe, "--append-system-prompt", text)
}

fn prompt_args_in(dir: &Path, exe: &Path, system: &str) -> [String; 2] {
    flag_args_in(dir, exe, "--system-prompt", system)
}

fn flag_args_in(dir: &Path, exe: &Path, flag: &str, text: &str) -> [String; 2] {
    let batch = exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if !batch {
        return [flag.to_string(), text.to_string()];
    }
    let path = dir.join(format!("system-{:016x}.txt", crate::text::fnv(text)));
    if fs::read_to_string(&path).ok().as_deref() != Some(text) {
        let _ = private_file(&path, false).and_then(|mut f| io::Write::write_all(&mut f, text.as_bytes()));
    }
    [format!("{flag}-file"), path.display().to_string()]
}

// ───────────────────────── secrets ─────────────────────────

/// Where `parley setup` keeps an API key, when the platform has a place for it. The fallback
/// everywhere is the config file itself, which is written readable by the user alone.
pub trait Keystore {
    /// The store as `parley setup` names it: "the macOS Keychain".
    fn name(&self) -> &'static str;
    /// Keep `key` for `account` and confirm it reads back. The key never goes on a command line.
    fn store(&self, account: &str, key: &str) -> bool;
    /// The command `<key>_cmd` holds to read it back.
    fn read_cmd(&self, account: &str) -> String;
    /// The key for `account`, if one is kept.
    fn get(&self, account: &str) -> Option<String>;
    /// Forget the key for `account`. True when there was one and it is gone.
    fn delete(&self, account: &str) -> bool;
}

/// The platform's keystore, if it has one that works here. `PARLEY_KEYSTORE=off` says there
/// is none (the tests on Windows, where the keystore is an API and not a program that a
/// stand-in can take the place of); on Windows any other value names the keys in place of
/// `parley`, so that a test of the Credential Manager never touches the user's own keys.
pub fn keystore() -> Option<Box<dyn Keystore>> {
    if std::env::var_os("PARLEY_KEYSTORE").is_some_and(|v| v == "off") {
        return None;
    }
    platform::keystore()
}

/// `parley key get <account>`: a `_cmd` of exactly this form is answered inside parley,
/// with no shell and no PATH (cfg.rs), and it works from a terminal as well.
pub fn key_cmd(account: &str) -> String {
    format!("parley key get {account}")
}

// ───────────────────────── local voice ─────────────────────────

/// The local voice for `say_cmd`: the program it names, or, for the default `say` where
/// there is none, what the platform has instead (`espeak-ng` on Linux).
pub fn local_voice(say_cmd: &str) -> Result<Box<dyn LocalVoice>, String> {
    match which(say_cmd) {
        Some(exe) => Ok(voice::by_program(exe)),
        None => platform::default_voice(say_cmd),
    }
}

// ───────────────────────── what the platform tells the user ─────────────────────────

/// Where microphone access is granted, for `doctor` and the listener's notes.
pub fn mic_permission_hint() -> &'static str {
    platform::MIC_PERMISSION
}

/// A switch in the system that keeps the microphone from parley, when one is set and can be
/// read: Windows' privacy settings. macOS asks the user per app, and Linux has none.
pub fn mic_denied() -> Option<String> {
    #[cfg(windows)]
    return imp::mic_denied();
    #[cfg(not(windows))]
    None
}

/// The local time's distance from UTC in minutes, where the platform says it through an
/// API: Windows. None elsewhere, where recap.rs asks `date +%z`.
pub fn utc_offset() -> Option<i64> {
    #[cfg(windows)]
    return imp::utc_offset();
    #[cfg(not(windows))]
    None
}

/// The system's own name and version, for `doctor` and its report: "Debian GNU/Linux 12
/// (bookworm)", "Windows 11 (build 22631, 23H2)", "macOS 26.1".
pub fn release() -> String {
    platform::release()
}

/// What the system starts for a `parley://` link (the control strip's switches), as it
/// says it, if anything is registered: the click helper on macOS, the desktop entry
/// `xdg-mime` names on Linux, the command under HKCU\Software\Classes\parley on Windows.
pub fn link_handler() -> Option<String> {
    platform::link_handler()
}

/// Can a file be opened in an editor's window without taking focus (`open -g`)? Only macOS
/// can; elsewhere follow in VS Code always goes through the editor's own `code` command.
pub fn opens_in_background() -> bool {
    cfg!(target_os = "macos")
}

// ───────────────────────── terminal windows ─────────────────────────

/// Why a terminal could not be opened.
#[derive(Debug, PartialEq)]
pub enum OpenError {
    /// The platform has no way for parley to open one yet.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Unsupported,
    /// The terminal was asked and did not open (made only where one can be asked: macOS).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Failed(String),
}

/// Open a terminal tab that runs `program` with `args` (`claude attach <id>`, work.rs), in
/// the folder `dir` when one is given (`claude /parley` in a project, open.rs). `choice` is
/// the `terminal` setting: `terminal`, `iterm`, or `auto` for the app parley itself runs in
/// (`TERM_PROGRAM`), Terminal when that is not known. Only macOS can, for now: Terminal.app
/// and iTerm2, through `osascript`. Returns the app it used.
pub fn open_terminal(choice: &str, dir: Option<&Path>, program: &Path, args: &[&str]) -> Result<&'static str, OpenError> {
    #[cfg(target_os = "macos")]
    return platform::open_terminal(choice, &command_line(dir, program, args));
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (choice, command_line(dir, program, args));
        Err(OpenError::Unsupported)
    }
}

/// The line a terminal runs: every word quoted for the shell, after a `cd` into `dir`.
fn command_line(dir: Option<&Path>, program: &Path, args: &[&str]) -> String {
    let words: Vec<String> = std::iter::once(program.display().to_string()).chain(args.iter().map(|a| a.to_string())).map(|w| sh_quote(&w)).collect();
    match dir {
        Some(d) => format!("cd {} && {}", sh_quote(&d.display().to_string()), words.join(" ")),
        None => words.join(" "),
    }
}

/// A word for a POSIX shell, in single quotes when it needs any.
fn sh_quote(word: &str) -> String {
    if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+".contains(c)) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
// CI shows what the platform does with files and locks: printed by the tests.
#[allow(clippy::print_stdout)]
mod tests {
    use super::*;

    /// A child started while a lock test runs holds that test's file for a moment, and with
    /// it the lock: the two take turns.
    static TURNS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    #[test]
    fn ending_a_group_ends_what_the_child_started_too() {
        use std::io::BufRead;
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30 & echo $!; wait"]).stdout(std::process::Stdio::piped());
        own_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let mut line = String::new();
        io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        assert!(alive(grandchild));
        end_group(&mut child);
        let _ = child.wait();
        let began = std::time::Instant::now();
        // Reparented, it is reaped by the system a moment after it ends.
        while alive(grandchild) && began.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(grandchild), "the sleep the shell started was ended with it");
    }

    #[test]
    fn a_word_for_the_shell_is_quoted_only_when_it_needs_it() {
        assert_eq!(sh_quote("/usr/local/bin/claude"), "/usr/local/bin/claude");
        assert_eq!(sh_quote("1a2b3c4d"), "1a2b3c4d");
        assert_eq!(sh_quote("/Users/sam/My Tools/claude"), "'/Users/sam/My Tools/claude'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote("$(touch x)"), "'$(touch x)'");
        assert_eq!(sh_quote(""), "''");
    }

    #[test]
    fn which_finds_programs_by_name_and_by_path_and_never_a_directory() {
        let dir = std::env::temp_dir().join(format!("parley-os-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin/sub")).unwrap();
        // Joined part by part: a "/" inside one part stays a "/" on Windows.
        let tool = dir.join("bin").join(if cfg!(windows) { "tool.exe" } else { "tool" });
        fs::write(&tool, "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // Given as PATH, never set as it: a test that starts `sh` by name at the same moment
        // would not find it (`ending_a_group_ends_what_the_child_started_too` did not, on CI).
        let path = std::env::join_paths([PathBuf::new(), dir.join("bin")]).unwrap();
        let found = which_in("tool", &path);
        let missing = which_in("no-such-tool-anywhere", &path);
        let a_dir = which_in("sub", &path);
        let lower = |p: Option<PathBuf>| p.map(|p| p.display().to_string().to_lowercase());
        assert_eq!(lower(found), lower(Some(tool.clone())), "found by name (with PATHEXT on Windows)");
        assert_eq!(missing, None);
        assert_eq!(a_dir, None, "a directory is not a program");
        assert_eq!(which(&tool.display().to_string()).as_deref(), Some(tool.as_path()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_private_file_is_private_however_it_was_made() {
        let dir = std::env::temp_dir().join(format!("parley-os-private-{}", std::process::id()));
        private_dir(&dir).unwrap();
        let path = dir.join("f");
        fs::write(&path, "made some other way").unwrap();
        drop(private_file(&path, true).unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_touched_flag_is_new_even_when_it_was_empty_before() {
        let path = std::env::temp_dir().join(format!("parley-os-touch-{}", std::process::id()));
        let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
        let age = |p: &Path| fs::metadata(p).unwrap().modified().unwrap().elapsed().unwrap_or_default();
        fs::write(&path, "").unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(hour_ago).unwrap();
        // What `fs::write(path, "")` does to an empty file's time differs by platform. Said,
        // not asserted, so that CI shows it (`--nocapture`); `touch` is what parley relies on.
        fs::write(&path, "").unwrap();
        let moved = age(&path) < Duration::from_secs(60);
        println!("PLATFORM {NAME}: rewriting an empty file with nothing {} its time", if moved { "moves" } else { "does not move" });
        fs::File::options().write(true).open(&path).unwrap().set_modified(hour_ago).unwrap();
        touch(&path).unwrap();
        assert!(age(&path) < Duration::from_secs(60), "touched: written now");
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        fs::write(&path, "something").unwrap();
        touch(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), 0, "a flag is empty");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_batch_file_gets_its_system_prompt_from_a_file() {
        let dir = std::env::temp_dir().join(format!("parley-os-prompt-{}", std::process::id()));
        private_dir(&dir).unwrap();
        let prompt = "Two lines,\nwith \"quotes\" and 100% of it.";
        let exe = Path::new("claude");
        assert_eq!(prompt_args_in(&dir, exe, prompt), ["--system-prompt".to_string(), prompt.to_string()], "a program takes it as it is");
        for shim in ["claude.cmd", "CLAUDE.BAT"] {
            let [flag, file] = prompt_args_in(&dir, Path::new(shim), prompt);
            assert_eq!(flag, "--system-prompt-file");
            assert_eq!(fs::read_to_string(&file).unwrap(), prompt, "{shim}");
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "one file per prompt");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_lock_is_exclusive_until_it_is_dropped() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let path = std::env::temp_dir().join(format!("parley-os-lock-{}", std::process::id()));
        let open = || fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&path).unwrap();
        let (a, b) = (open(), open());
        assert!(try_lock(&a));
        assert!(!try_lock(&b), "a second holder is refused");
        drop(a);
        assert!(try_lock(&b));
        // Why a lock file never carries data: on Windows the lock is mandatory (documented
        // for LockFileEx), and even this process cannot read or write the file through
        // another handle while it is held. Said for CI to show; asserted where it is advisory.
        let wrote = fs::write(&path, "x").is_ok();
        let read = fs::read_to_string(&path).is_ok();
        println!("PLATFORM {NAME}: while a lock is held, another handle can write: {wrote}, read: {read}");
        if cfg!(unix) {
            assert!(wrote && read, "advisory on Unix");
        }
        drop(b);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn this_process_is_alive_and_has_a_parent() {
        assert!(alive(std::process::id()));
        assert!(alive_since(std::process::id(), std::time::SystemTime::now()));
        // Windows reuses ids soon, and tells a reused one by its creation time; on macOS and
        // Linux the id is taken as it is.
        assert_eq!(alive_since(std::process::id(), std::time::UNIX_EPOCH), !cfg!(windows), "a process made after its id was written is another one");
        assert!(parent() > 0);
        assert!(!orphaned(parent()));
        assert!(!alive(0) && !alive(u32::MAX - 1));
    }

    #[test]
    fn a_group_ends_with_everything_in_it() {
        // The test binary itself, asked to list its tests, stands in for a program that runs
        // until it is ended: `sleep` is not on Windows, and a shell is not wanted.
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let me = std::env::current_exe().unwrap();
        let mut child = Command::new(me).args(["--ignored", "--exact", "os::tests::waits_to_be_ended"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let _group = group(&child);
        let pid = child.id();
        assert!(alive(pid));
        kill(pid);
        let began = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() && began.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(child.try_wait().unwrap().is_some(), "killed");
    }

    #[test]
    #[ignore = "a stand-in process for a_group_ends_with_everything_in_it"]
    fn waits_to_be_ended() {
        std::thread::sleep(Duration::from_secs(30));
    }
}
