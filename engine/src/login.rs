//! Parley at login: the standby without a session (standby.rs, `parley standby always`),
//! started when the user logs in, so that "Claude, ..." works before any Claude Code
//! session is open. Off unless `at_login = on`; `parley login on|off|status` switches it and
//! nothing is registered at install time.
//!
//! macOS: a LaunchAgent (`~/Library/LaunchAgents/dev.parley.bridge.plist`) starts the Parley
//! app (clicks/) with `--bridge`. The app runs `parley standby always` as its child and keeps
//! it running, with a pause that grows between restarts, and shows a microphone in the menu
//! bar. The app, not the terminal, is what macOS asks for microphone access, once. launchd
//! starts the app again only when it crashed, at most every 30 seconds.
//!
//! Linux: a systemd user unit (`~/.config/systemd/user/parley-standby.service`) runs `parley
//! standby always` directly, restarted 30 seconds after it ends, five times in ten minutes at
//! most. No menu bar. Windows: not supported yet.
//!
//! Either way the standby started at login needs the local recogniser (whisper-cli and its
//! model): at login nobody has used parley, so the cloud window is closed, and it never
//! listens through a service. `parley login on` refuses without one.

use crate::cfg::{self, log, state_dir, Cfg};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The LaunchAgent's label on macOS.
pub const LABEL: &str = "dev.parley.bridge";
/// The systemd user unit on Linux.
pub const UNIT: &str = "parley-standby.service";
/// The Parley app writes its process id here while it runs as the bridge (clicks/).
const BRIDGE_PID: &str = "bridge.pid";

/// Where the login item is kept: the LaunchAgent's plist or the systemd unit.
pub fn item_path() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(crate::os::home().join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    } else if cfg!(windows) {
        None
    } else {
        let base = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| crate::os::home().join(".config"));
        Some(base.join("systemd/user").join(UNIT))
    }
}

/// The app install.sh builds, which is the bridge on macOS.
fn app() -> PathBuf {
    crate::os::home().join(".local/share/parley/Parley.app/Contents/MacOS/Parley")
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The LaunchAgent: the app with `--bridge`, at login, started again only after a crash.
pub fn plist(app: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{LABEL}</string>
    <key>ProgramArguments</key><array><string>{}</string><string>--bridge</string></array>
    <key>AssociatedBundleIdentifiers</key><string>dev.parley.clicks</string>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
    <key>ThrottleInterval</key><integer>30</integer>
    <key>ProcessType</key><string>Interactive</string>
    <key>LimitLoadToSessionType</key><string>Aqua</string>
</dict>
</plist>
"#,
        xml(app)
    )
}

/// The systemd user unit: the standby itself, started again 30 s after it ends unless it
/// said it is not wanted (exit 3), five times in ten minutes at most. None for a path a unit
/// file cannot hold (a line break). In `ExecStart` systemd reads `%` as a specifier and `$`
/// as a variable, so both are doubled, besides the quoting of `\` and `"`.
pub fn unit(exe: &str) -> Option<String> {
    if exe.contains(['\n', '\r']) {
        return None;
    }
    let quoted = exe.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$");
    Some(format!(
        "[Unit]\nDescription=Parley: listens for the name with no session open (parley login)\nAfter=pipewire.service pipewire-pulse.service pulseaudio.service\nStartLimitIntervalSec=600\nStartLimitBurst=5\n\n[Service]\nExecStart=\"{quoted}\" standby always\nRestart=always\nRestartSec=30\nRestartPreventExitStatus={}\n\n[Install]\nWantedBy=default.target\n",
        crate::standby::NOT_WANTED
    ))
}

/// Run a system tool (`launchctl`, `systemctl`); true when it says it worked.
fn tool(name: &str, args: &[&str]) -> Result<(), String> {
    let exe = crate::os::which(name).ok_or_else(|| format!("{name} was not found"))?;
    let child = Command::new(exe).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("{name}: {e}"))?;
    match crate::engines::collect(child, Duration::from_secs(20)) {
        Ok((true, _, _)) => Ok(()),
        Ok((false, _, err)) => Err(format!("{name} {}: {}", args.join(" "), err.trim())),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

#[cfg(unix)]
fn domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

#[cfg(not(unix))]
fn domain() -> String {
    String::new()
}

/// Register the login item and start it now.
fn register(path: &std::path::Path) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        // Whatever ran before is replaced: bootstrap refuses a label that is loaded already.
        let _ = tool("launchctl", &["bootout", &format!("{}/{LABEL}", domain())]);
        tool("launchctl", &["bootstrap", &domain(), &path.display().to_string()])
    } else {
        tool("systemctl", &["--user", "daemon-reload"])?;
        tool("systemctl", &["--user", "enable", "--now", UNIT])
    }
}

/// Stop it and take it off the login items. Failures are not stopped at: what is there is
/// removed either way.
fn unregister() {
    let result = if cfg!(target_os = "macos") {
        tool("launchctl", &["bootout", &format!("{}/{LABEL}", domain())])
    } else {
        tool("systemctl", &["--user", "disable", "--now", UNIT])
    };
    if let Err(e) = result {
        log(&format!("login: {e}"));
    }
}

/// `parley login on|off|status`.
pub fn command(arg: Option<&str>) -> i32 {
    match arg {
        Some("on") => on(),
        Some("off") => off(),
        Some("status") | None => {
            for line in lines(&Cfg::load()) {
                out!("{line}");
            }
            0
        }
        Some(other) => {
            err!("usage: parley login on|off|status   (not {other})");
            1
        }
    }
}

/// The advice for a computer without whisper-cli and its model.
fn install_local() -> String {
    let how = if cfg!(target_os = "macos") { "brew install whisper-cpp" } else { "install whisper.cpp so that whisper-cli is on your PATH" };
    format!(
        "parley: the standby at login listens on this computer only, and that needs whisper-cli and its model. {how}, then run install.sh again and answer yes to offline speech recognition (it fetches the model), or set whisper_cmd and whisper_model in {}. Then run `parley login on` again.",
        cfg::config_path().display()
    )
}

fn on() -> i32 {
    let cfg = Cfg::load();
    let Some(path) = item_path() else {
        err!("parley: starting at login is not supported on Windows yet. In Claude Code, type /parley as before.");
        return 1;
    };
    if !crate::standby::wanted(&cfg) {
        err!("parley: standby = off in {}, so there is nothing to start at login. Set it to on first.", cfg::config_path().display());
        return 1;
    }
    if !crate::standby::local(&cfg) {
        err!("{}", install_local());
        return 1;
    }
    let target = if cfg!(target_os = "macos") {
        let app = app();
        if !app.is_file() {
            err!("parley: the Parley app is not installed ({}). Run install.sh: it builds the app (it needs Apple's command line tools).", app.display());
            return 1;
        }
        plist(&app.display().to_string())
    } else {
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "parley".to_string());
        let Some(unit) = unit(&exe) else {
            err!("parley: the path of parley has a line break in it, which a systemd unit cannot hold: {exe:?}");
            return 1;
        };
        unit
    };
    if let Err(e) = cfg::save(&[("at_login", "on")]) {
        err!("parley: could not write {}: {e}", cfg::config_path().display());
        return 1;
    }
    // A `parley off` given before does not hold for a standby switched on now.
    crate::standby::clear_off();
    let written = path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&path, target));
    if let Err(e) = written.map_err(|e| e.to_string()).and_then(|()| register(&path)) {
        let _ = fs::remove_file(&path);
        let _ = cfg::save(&[("at_login", "")]);
        err!("parley: could not start it at login: {e}");
        return 1;
    }
    log("login: the standby now starts at login");
    out!("parley: from now on the standby starts when you log in, and it runs now.");
    if cfg!(target_os = "macos") {
        out!("  The first time, macOS asks whether Parley may use the microphone: allow it. A microphone in the menu bar shows it is there.");
    } else {
        out!("  `systemctl --user status {UNIT}` shows it; `parley login off` stops it.");
    }
    out!("  Say \"Claude\" and then what you want: a new project, \"open Claude in shop\", \"what's running?\".");
    0
}

fn off() -> i32 {
    if cfg::save(&[("at_login", "")]).is_err() {
        err!("parley: could not write {}", cfg::config_path().display());
    }
    crate::standby::end_always();
    if let Some(path) = item_path() {
        let was = path.exists();
        if cfg!(target_os = "macos") {
            // The file goes first: `launchctl bootout` ends the app, and with it whatever
            // the app started, this command too when the app's menu ran it. Gone first,
            // nothing of it is left for the next login, however far the rest gets.
            let _ = fs::remove_file(&path);
            if was || bridge_pid().is_some() {
                unregister();
            }
        } else if was {
            // systemd disables a unit by its file: the file goes after.
            unregister();
            let _ = fs::remove_file(&path);
            let _ = tool("systemctl", &["--user", "daemon-reload"]);
        }
    }
    // The standby ends by itself within a moment (`parley off` above); one that does not is ended.
    let began = Instant::now();
    while crate::standby::always_pid().is_some() && began.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(50));
    }
    for pid in [crate::standby::always_pid(), bridge_pid()].into_iter().flatten() {
        crate::os::kill(pid);
    }
    let _ = fs::remove_file(state_dir().join(BRIDGE_PID));
    log("login: the standby no longer starts at login");
    out!("parley: the standby no longer starts at login, and nothing of it runs now.");
    0
}

/// The Parley app, while it runs as the bridge (macOS).
fn bridge_pid() -> Option<u32> {
    let path = state_dir().join(BRIDGE_PID);
    let pid = fs::read_to_string(&path).ok()?.trim().parse::<u32>().ok()?;
    let written = fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    crate::os::alive_since(pid, written).then_some(pid)
}

/// What the standby started at login is doing, in words.
fn doing(word: &str) -> &'static str {
    match word {
        "listening" => "resting: listening for the name, on this computer only",
        "full" => "taking a request: the name was heard",
        "parked" => "parked: a session's listener has the microphone",
        "needs-local" => "not listening: it needs the local recogniser (whisper-cli and its model)",
        "no-microphone" => "not listening: the microphone could not be opened",
        _ => "starting",
    }
}

/// The lines `parley login status` and `parley status` print.
pub fn lines(cfg: &Cfg) -> Vec<String> {
    let Some(path) = item_path() else {
        return vec!["at login     not supported on Windows yet".to_string()];
    };
    let mut out = vec![format!(
        "at login     {}",
        if cfg.on("at_login") {
            "on (at_login = on): the standby starts when you log in"
        } else {
            "off (`parley login on` starts the standby when you log in)"
        }
    )];
    match (path.exists(), cfg.on("at_login")) {
        (true, _) => out.push(format!("             registered: {}", path.display())),
        (false, true) => out.push("             not registered: run `parley login on` again".to_string()),
        (false, false) => {}
    }
    if cfg!(target_os = "macos") {
        if let Some(pid) = bridge_pid() {
            out.push(format!("             the Parley app is running (process {pid})"));
        }
    }
    match crate::standby::always_state() {
        Some(word) => out.push(format!("             now: {}", doing(&word))),
        None if cfg.on("at_login") => out.push("             now: not running".to_string()),
        None => {}
    }
    if cfg.on("at_login") && !crate::standby::local(cfg) {
        out.push("             NOTE: without whisper-cli and its model it does not listen at all".to_string());
    }
    out
}

/// One line for `parley doctor`.
pub fn doctor_line(cfg: &Cfg) -> String {
    if item_path().is_none() {
        return "not supported on Windows yet".to_string();
    }
    if !cfg.on("at_login") {
        return "off: the standby starts with your first voice session (`parley login on` starts it at login)".to_string();
    }
    let now = crate::standby::always_state().map_or("not running", |w| doing(&w));
    format!("on; now {now}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_items_say_what_they_run_and_how_often_they_come_back() {
        let p = plist("/Users/sam/My Apps & Tools/Parley.app/Contents/MacOS/Parley");
        assert!(p.contains("<string>/Users/sam/My Apps &amp; Tools/Parley.app/Contents/MacOS/Parley</string><string>--bridge</string>"));
        assert!(p.contains("<key>SuccessfulExit</key><false/>") && p.contains("<key>ThrottleInterval</key><integer>30</integer>"));
        let u = unit("/home/sam/.local/share/parley/plugin/bin/parley").unwrap();
        assert!(u.contains("ExecStart=\"/home/sam/.local/share/parley/plugin/bin/parley\" standby always\n"));
        assert!(u.contains("RestartSec=30") && u.contains("RestartPreventExitStatus=3") && u.contains("StartLimitBurst=5"));
    }

    #[test]
    fn a_path_with_specifiers_quotes_or_a_line_break_cannot_change_the_unit() {
        // systemd expands `%h` and `$HOME` in ExecStart: doubled, they stay as they are.
        let u = unit("/home/s%h $HOME \"q\" \\b/parley").unwrap();
        assert!(u.contains("ExecStart=\"/home/s%%h $$HOME \\\"q\\\" \\\\b/parley\" standby always\n"), "{u}");
        // A line break would start a line of its own in the unit: refused.
        assert!(unit("/home/sam/x\nExecStartPre=/bin/evil").is_none());
        assert!(unit("/home/sam/x\rY").is_none());
    }
}
