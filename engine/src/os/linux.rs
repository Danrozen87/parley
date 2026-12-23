//! Linux (and other Unix systems that are not macOS): the Secret Service through
//! `secret-tool`, `espeak-ng` as the local voice, and the usual places for programs.

use super::{voice, Keystore, LocalVoice};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

pub const NAME: &str = "Linux";

pub const MIC_PERMISSION: &str =
    "Check that the input is not muted in the sound settings (pavucontrol, or `wpctl status` with PipeWire) and that your user may use the sound devices.";

/// Where programs live besides PATH: Claude Code's own installer uses `~/.local/bin`, and
/// Homebrew on Linux (whisper-cli) has a folder that a systemd unit's PATH does not name.
pub fn extra_path() -> impl Iterator<Item = PathBuf> {
    let home = super::home().join(".local/bin");
    let system = ["/usr/local/bin", "/usr/bin", "/bin", "/home/linuxbrew/.linuxbrew/bin"];
    std::iter::once(home).chain(system.into_iter().map(PathBuf::from))
}

/// The desktop's Secret Service (GNOME Keyring, KWallet), through `secret-tool` from libsecret.
struct SecretTool(PathBuf);

impl SecretTool {
    fn attributes(account: &str) -> [&str; 4] {
        ["service", "parley", "account", account]
    }
}

impl Keystore for SecretTool {
    fn name(&self) -> &'static str {
        "the desktop keyring (Secret Service)"
    }

    /// The key travels on stdin, never on a command line.
    fn store(&self, account: &str, key: &str) -> bool {
        let mut cmd = Command::new(&self.0);
        cmd.args(["store", &format!("--label=Parley ({account})")]).args(Self::attributes(account));
        let Ok(mut child) = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() else { return false };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(key.as_bytes());
        }
        let stored = crate::engines::collect(child, Duration::from_secs(10)).is_ok_and(|(ok, _, _)| ok);
        stored && self.get(account).is_some_and(|v| v == key)
    }

    fn read_cmd(&self, account: &str) -> String {
        super::key_cmd(account)
    }

    fn get(&self, account: &str) -> Option<String> {
        let mut cmd = Command::new(&self.0);
        let child = cmd.arg("lookup").args(Self::attributes(account)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
        match crate::engines::collect(child, Duration::from_secs(5)) {
            Ok((true, out, _)) => Some(String::from_utf8_lossy(&out).trim().to_string()).filter(|v| !v.is_empty()),
            _ => None,
        }
    }

    fn delete(&self, account: &str) -> bool {
        self.get(account).is_some() && self.clear(account)
    }
}

impl SecretTool {
    fn clear(&self, account: &str) -> bool {
        let mut cmd = Command::new(&self.0);
        let child = cmd.arg("clear").args(Self::attributes(account)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        child.ok().is_some_and(|c| crate::engines::collect(c, Duration::from_secs(5)).is_ok_and(|(ok, _, _)| ok))
    }
}

pub fn keystore() -> Option<Box<dyn Keystore>> {
    super::which("secret-tool").map(|exe| Box::new(SecretTool(exe)) as Box<dyn Keystore>)
}

/// There is no `say` on Linux: the default stands for `espeak-ng` (or the older `espeak`).
pub fn default_voice(cmd: &str) -> Result<Box<dyn LocalVoice>, String> {
    if cmd == "say" {
        if let Some(exe) = super::which("espeak-ng").or_else(|| super::which("espeak")) {
            return Ok(voice::by_program(exe));
        }
        return Err("no local voice: install espeak-ng (Debian and Ubuntu: sudo apt install espeak-ng; Fedora: sudo dnf install espeak-ng)".to_string());
    }
    Err(voice::missing(cmd))
}

/// PRETTY_NAME from os-release, as every current distribution writes it.
pub fn release() -> String {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    let text = read("/etc/os-release").or_else(|| read("/usr/lib/os-release")).unwrap_or_default();
    let pretty = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map(|v| v.trim().trim_matches('"').to_string());
    pretty.filter(|p| !p.is_empty()).unwrap_or_else(|| "Linux".to_string())
}

/// The desktop entry the desktop starts for the scheme (`xdg-mime query default`), with the
/// command in it. None when nothing is registered or `xdg-mime` is not installed.
pub fn link_handler() -> Option<String> {
    let exe = super::which("xdg-mime")?;
    let child = Command::new(exe)
        .args(["query", "default", "x-scheme-handler/parley"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let (_, out, _) = crate::engines::collect(child, Duration::from_secs(5)).ok()?;
    let entry = String::from_utf8_lossy(&out).trim().to_string();
    if entry.is_empty() {
        return None;
    }
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| super::home().join(".local/share"));
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    let places = std::iter::once(data).chain(dirs.split(':').map(PathBuf::from)).map(|d| d.join("applications").join(&entry));
    let exec = places.filter_map(|p| std::fs::read_to_string(p).ok()).find_map(|t| t.lines().find_map(|l| l.strip_prefix("Exec=").map(str::to_string)));
    Some(match exec {
        Some(exec) => format!("{entry}: {exec}"),
        None => entry,
    })
}
