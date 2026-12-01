//! macOS: the Keychain, `say`, where Homebrew puts programs, and a terminal tab opened by
//! AppleScript.

use super::{voice, Keystore, LocalVoice};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

pub const NAME: &str = "macOS";

pub const MIC_PERMISSION: &str = "Allow this terminal app under System Settings > Privacy & Security > Microphone.";

/// Where programs live when a GUI app started Claude Code with a bare PATH.
pub fn extra_path() -> impl Iterator<Item = PathBuf> {
    ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].into_iter().map(PathBuf::from)
}

/// The macOS Keychain, through the `security` tool.
struct Keychain;

impl Keystore for Keychain {
    fn name(&self) -> &'static str {
        "the macOS Keychain"
    }

    /// The key travels on stdin (`security -i`), never on a command line.
    fn store(&self, account: &str, key: &str) -> bool {
        let Some(exe) = super::which("security") else { return false };
        let Ok(mut child) = std::process::Command::new(exe).arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "add-generic-password -U -s parley -a {account} -w \"{key}\"");
        }
        let _ = crate::engines::collect(child, Duration::from_secs(10));
        self.get(account).is_some_and(|v| v == key)
    }

    fn read_cmd(&self, account: &str) -> String {
        format!("security find-generic-password -s parley -a {account} -w")
    }

    fn get(&self, account: &str) -> Option<String> {
        crate::engines::sh_secret(&self.read_cmd(account), 5).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }

    fn delete(&self, account: &str) -> bool {
        let Some(exe) = super::which("security") else { return false };
        let child = std::process::Command::new(exe)
            .args(["delete-generic-password", "-s", "parley", "-a", account])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        child.ok().is_some_and(|c| crate::engines::collect(c, Duration::from_secs(5)).is_ok_and(|(ok, _, _)| ok))
    }
}

pub fn keystore() -> Option<Box<dyn Keystore>> {
    Some(Box::new(Keychain))
}

/// macOS always has `say`; when the configured command is missing, there is nothing else.
pub fn default_voice(cmd: &str) -> Result<Box<dyn LocalVoice>, String> {
    Err(voice::missing(cmd))
}

pub fn release() -> String {
    let out = std::process::Command::new("/usr/bin/sw_vers").arg("-productVersion").stdin(Stdio::null()).output().ok();
    let version = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    if version.is_empty() {
        "macOS".to_string()
    } else {
        format!("macOS {version}")
    }
}

/// The click helper install.sh builds (clicks/Parley.swift).
pub fn link_handler() -> Option<String> {
    let app = super::home().join(".local/share/parley/Parley.app");
    app.join("Contents/MacOS/Parley").is_file().then(|| app.display().to_string())
}

/// Terminal.app: a new window that runs the command (`do script`). A tab of its own would
/// need System Events and the accessibility permission; a window needs only Terminal.
const TERMINAL: &[&str] = &["on run argv", "tell application \"Terminal\"", "activate", "do script (item 1 of argv)", "end tell", "end run"];
/// iTerm2: a new tab in its front window, or a first window.
const ITERM: &[&str] = &[
    "on run argv",
    "tell application \"iTerm\"",
    "activate",
    "if (count of windows) = 0 then",
    "create window with default profile",
    "else",
    "tell current window to create tab with default profile",
    "end if",
    "tell current session of current window to write text (item 1 of argv)",
    "end tell",
    "end run",
];

/// See `open_terminal` in mod.rs. The command line reaches AppleScript as an argument, never
/// inside the script's text, so nothing in it can change the script.
pub fn open_terminal(choice: &str, program: &Path, args: &[&str]) -> Result<&'static str, super::OpenError> {
    use super::OpenError::Failed;
    let iterm = match choice.trim().to_lowercase().as_str() {
        "iterm" | "iterm2" => true,
        "terminal" => false,
        _ => std::env::var("TERM_PROGRAM").is_ok_and(|t| t == "iTerm.app"),
    };
    let line = std::iter::once(program.display().to_string()).chain(args.iter().map(|a| a.to_string())).map(|w| super::sh_quote(&w)).collect::<Vec<_>>();
    let exe = super::which("osascript").ok_or_else(|| Failed("osascript was not found".to_string()))?;
    let mut cmd = std::process::Command::new(exe);
    for statement in if iterm { ITERM } else { TERMINAL } {
        cmd.args(["-e", statement]);
    }
    cmd.arg(line.join(" ")).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let child = cmd.spawn().map_err(|e| Failed(format!("osascript: {e}")))?;
    let (ok, _, err) = crate::engines::collect(child, Duration::from_secs(20)).map_err(Failed)?;
    let app = if iterm { "iTerm2" } else { "Terminal" };
    if ok {
        Ok(app)
    } else {
        Err(Failed(format!("{app}: {}", err.trim())))
    }
}
