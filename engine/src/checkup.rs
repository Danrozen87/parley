//! What `parley doctor` checks about the computer before and after the sound: the system,
//! the sound devices and their formats, the programs parley calls, Claude Code (found,
//! logged in, the plugin, the hooks it would start), the standby and the link handler.
//!
//! `parley doctor --report` runs these alone, with no sound and no microphone, and writes
//! them to a text file a user can attach to an issue: no keys, no words that were said, and
//! the home directory written as `~`. Device and project folder names stay; the file says so.

use crate::cfg::{self, config_path, state_dir, Cfg};
use cpal::traits::{DeviceTrait, HostTrait};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Ok,
    Fail,
    Warn,
    Note,
}

/// One line of the doctor's report.
pub struct Line {
    pub mark: Mark,
    pub what: &'static str,
    pub detail: String,
}

fn line(mark: Mark, what: &'static str, detail: impl Into<String>) -> Line {
    Line { mark, what, detail: detail.into() }
}

/// Is a recording or a file standing in for the sound devices (the tests)? Then no device
/// is listed, opened or asked about.
fn files_stand_in() -> bool {
    std::env::var_os("PARLEY_MIC_FILE").is_some() || std::env::var_os("PARLEY_SPK_FILE").is_some() || std::env::var_os("PARLEY_INPUTS").is_some()
}

// ───────────────────────── the system ─────────────────────────

/// The platform, and on Linux what the desktop runs on. Windows and Linux say plainly that
/// they are new.
pub fn system() -> Vec<Line> {
    let mut lines = vec![line(Mark::Note, "system", format!("{} on {}", crate::os::release(), std::env::consts::ARCH))];
    if !cfg!(target_os = "macos") {
        lines.push(line(
            Mark::Note,
            "system",
            format!(
                "parley on {} is experimental: it builds and its tests pass in CI, and it has not yet been used by a person on real hardware. `parley doctor --report` writes what an issue needs.",
                crate::os::NAME
            ),
        ));
    }
    if cfg!(all(unix, not(target_os = "macos"))) {
        lines.extend(linux_desktop());
    }
    lines
}

/// Wayland or X11, the sound server, and whether ALSA programs (parley is one, through cpal)
/// are routed to it. A terminal in a sandbox (Flatpak, Snap) may reach neither.
fn linux_desktop() -> Vec<Line> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let session = match (var("XDG_SESSION_TYPE"), var("WAYLAND_DISPLAY"), var("DISPLAY")) {
        (Some(t), _, _) => t,
        (None, Some(_), _) => "wayland".to_string(),
        (None, None, Some(_)) => "x11".to_string(),
        _ => "no graphical session (a console, SSH or a container)".to_string(),
    };
    let runtime = var("XDG_RUNTIME_DIR").map(PathBuf::from);
    let has = |p: &str| runtime.as_ref().is_some_and(|r| r.join(p).exists());
    let server = match (has("pipewire-0"), has("pulse/native")) {
        (true, _) => "PipeWire",
        (false, true) => "PulseAudio",
        _ => "no PipeWire or PulseAudio socket found (plain ALSA, or no sound server)",
    };
    let mut lines = vec![line(Mark::Note, "desktop", format!("session: {session}; sound: {server}"))];
    let routed = |name: &str| {
        ["/etc/alsa/conf.d", "/usr/share/alsa/alsa.conf.d"]
            .iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(name))
    };
    if server == "PipeWire" && !routed("pipewire") && !routed("pulse") {
        lines.push(line(
            Mark::Warn,
            "desktop",
            format!("parley plays and records through ALSA, and no ALSA plugin for PipeWire was found: sound may not reach it. {}", install(&PIPEWIRE_ALSA)),
        ));
    } else if server == "PulseAudio" && !routed("pulse") {
        lines.push(line(
            Mark::Warn,
            "desktop",
            format!("parley plays and records through ALSA, and no ALSA plugin for PulseAudio was found: sound may not reach it. {}", install(&PULSE_ALSA)),
        ));
    }
    if var("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists() || var("SNAP").is_some() {
        lines.push(line(
            Mark::Warn,
            "desktop",
            "this terminal runs in a sandbox (Flatpak or Snap): parley may not reach the microphone, the keyring or Claude Code. A terminal installed from the distribution's own packages avoids that.",
        ));
    }
    lines
}

// ───────────────────────── packages ─────────────────────────

/// One thing to install, by its package name in each family: apt (Debian, Ubuntu), dnf
/// (Fedora), pacman (Arch).
pub struct Package {
    apt: &'static str,
    dnf: &'static str,
    pacman: &'static str,
}

const ESPEAK: Package = Package { apt: "espeak-ng", dnf: "espeak-ng", pacman: "espeak-ng" };
const SECRET_TOOL: Package = Package { apt: "libsecret-tools", dnf: "libsecret", pacman: "libsecret" };
const XDG_UTILS: Package = Package { apt: "xdg-utils", dnf: "xdg-utils", pacman: "xdg-utils" };
const CURL: Package = Package { apt: "curl", dnf: "curl", pacman: "curl" };
const PIPEWIRE_ALSA: Package = Package { apt: "pipewire-alsa", dnf: "pipewire-alsa", pacman: "pipewire-alsa" };
const PULSE_ALSA: Package = Package { apt: "libasound2-plugins", dnf: "alsa-plugins-pulseaudio", pacman: "alsa-plugins" };

/// The command that installs `p` here: for the package manager found, or for all three.
pub fn install(p: &Package) -> String {
    install_on(p, cfg!(target_os = "linux") && Path::new("/run/ostree-booted").exists() && crate::os::which("rpm-ostree").is_some())
}

/// `image`: a Fedora whose system is an image (Silverblue, Kinoite, Bazzite). It has `dnf`,
/// which cannot install anything there.
fn install_on(p: &Package, image: bool) -> String {
    if image {
        return format!("Install it with: sudo rpm-ostree install {}, then restart the computer", p.dnf);
    }
    let found = [
        ("apt-get", format!("sudo apt install {}", p.apt)),
        ("dnf", format!("sudo dnf install {}", p.dnf)),
        ("pacman", format!("sudo pacman -S {}", p.pacman)),
    ];
    match found.iter().find(|(tool, _)| crate::os::which(tool).is_some()) {
        Some((_, cmd)) => format!("Install it with: {cmd}"),
        None => format!("Install it with: {} (Debian, Ubuntu), {} (Fedora) or {} (Arch)", found[0].1, found[1].1, found[2].1),
    }
}

/// The programs parley calls, besides Claude Code: what each is for and what to do without it.
pub fn programs(cfg: &Cfg) -> Vec<Line> {
    let mut lines = Vec::new();
    let linux = cfg!(all(unix, not(target_os = "macos")));
    match crate::os::which("curl") {
        Some(p) => lines.push(line(
            Mark::Ok,
            "programs",
            format!("curl: {} (every call to ElevenLabs and Anthropic goes through it)", short(&p.display().to_string())),
        )),
        None if linux => lines.push(line(
            Mark::Fail,
            "programs",
            format!("curl is not installed, and every call to ElevenLabs and Anthropic goes through it. {}", install(&CURL)),
        )),
        None => lines.push(line(Mark::Fail, "programs", "curl was not found; Windows 10 (1803) and later have it in C:\\Windows\\System32\\curl.exe")),
    }
    if linux {
        let local = crate::os::local_voice(cfg.get("say_cmd"));
        match local {
            Ok(v) => lines.push(line(Mark::Ok, "programs", format!("{}: the offline voice", v.name()))),
            Err(_) => lines.push(line(
                Mark::Note,
                "programs",
                format!("no offline voice (espeak-ng): without an ElevenLabs key, or when it fails, replies are silent. {}", install(&ESPEAK)),
            )),
        }
        match crate::os::which("secret-tool") {
            Some(_) => lines.push(line(Mark::Ok, "programs", "secret-tool: `parley setup` keeps keys in the desktop keyring")),
            None => lines.push(line(
                Mark::Note,
                "programs",
                format!(
                    "no secret-tool: `parley setup` keeps keys in the config file, readable by you alone (or set api_key_cmd to a command that prints the key). {}",
                    install(&SECRET_TOOL)
                ),
            )),
        }
    }
    let whisper = crate::engines::which(cfg.get("whisper_cmd")).is_some();
    let model = cfg::expand(cfg.get("whisper_model")).is_file();
    let offline = match (whisper, model) {
        (true, true) => "whisper-cli and its model: recognition works offline, and the standby stays on this computer".to_string(),
        (true, false) => format!("whisper-cli is installed, its model is not ({}): install.sh offers to download it", short(cfg.get("whisper_model"))),
        (false, _) => {
            "no whisper-cli: no offline recognition, and the standby listens through ElevenLabs for a limited time (optional; github.com/ggml-org/whisper.cpp)"
                .to_string()
        }
    };
    lines.push(line(Mark::Note, "programs", offline));
    lines
}

// ───────────────────────── the sound devices ─────────────────────────

/// The sound system parley sees: the default input and output, with the format each would
/// be opened in, and how many others there are. Asks, opens nothing.
pub fn devices() -> Vec<Line> {
    if files_stand_in() {
        return vec![line(Mark::Note, "devices", "files stand in for the microphone and the speaker (PARLEY_MIC_FILE, PARLEY_SPK_FILE)")];
    }
    let host = cpal::default_host();
    let mut lines = vec![line(Mark::Note, "devices", format!("sound system: {}", host.id().name()))];
    let format = |c: Result<cpal::SupportedStreamConfig, cpal::Error>| match c {
        Ok(c) => format!("{} Hz, {} channel(s), {}", c.sample_rate(), c.channels(), c.sample_format()),
        Err(e) => format!("no usable format ({e})"),
    };
    let name = |d: &cpal::Device| d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| "(unnamed)".to_string());
    let inputs = host.input_devices().map(|d| d.count()).unwrap_or(0);
    match host.default_input_device() {
        Some(d) => {
            lines.push(line(Mark::Note, "devices", format!("default input: {} ({}); {inputs} input(s) in all", name(&d), format(d.default_input_config()))))
        }
        None => lines.push(line(Mark::Fail, "devices", format!("no default input: the system offers {inputs} input(s). {}", crate::os::mic_permission_hint()))),
    }
    let outputs = host.output_devices().map(|d| d.count()).unwrap_or(0);
    match host.default_output_device() {
        Some(d) => {
            lines.push(line(Mark::Note, "devices", format!("default output: {} ({}); {outputs} output(s) in all", name(&d), format(d.default_output_config()))))
        }
        None => lines.push(line(Mark::Fail, "devices", format!("no default output: the system offers {outputs} output(s)"))),
    }
    lines
}

// ───────────────────────── Claude Code ─────────────────────────

/// What `claude` says of itself and of the plugin.
pub struct Claude {
    pub lines: Vec<Line>,
    /// Where Claude Code reads the parley plugin from, when it says.
    pub folder: Option<PathBuf>,
}

fn run(exe: &Path, args: &[&str], secs: u64) -> Option<(bool, String)> {
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    for var in crate::side::SESSION_ENV {
        cmd.env_remove(var);
    }
    let child = cmd.spawn().ok()?;
    let (ok, out, _) = crate::engines::collect(child, Duration::from_secs(secs)).ok()?;
    Some((ok, String::from_utf8_lossy(&out).to_string()))
}

/// `claude` found, logged in (`claude auth status --json`: only `loggedIn` and `authMethod`
/// are read), and the plugin installed (`claude plugin list --json`, or its text for an
/// older Claude Code).
pub fn claude(cfg: &Cfg) -> Claude {
    let mut lines = Vec::new();
    let Some(exe) = crate::engines::which(cfg.get("claude_cmd")).or_else(|| crate::engines::which("claude")) else {
        lines.push(line(Mark::Note, "claude code", "`claude` is not on this PATH, so the plugin could not be checked"));
        return Claude { lines, folder: None };
    };
    lines.push(line(Mark::Note, "claude code", format!("found {}", short(&exe.display().to_string()))));
    let auth = run(&exe, &["auth", "status", "--json"], 10).and_then(|(_, out)| serde_json::from_str::<Value>(&out).ok());
    match auth.as_ref().and_then(|v| v["loggedIn"].as_bool()) {
        Some(true) => {
            lines.push(line(Mark::Ok, "claude code", format!("logged in ({})", auth.as_ref().and_then(|v| v["authMethod"].as_str()).unwrap_or("signed in"))))
        }
        Some(false) => lines.push(line(Mark::Fail, "claude code", "not logged in: run `claude auth login` (or start `claude` once)")),
        None => lines.push(line(Mark::Note, "claude code", "could not tell whether it is logged in (`claude auth status` did not answer)")),
    }
    let json = run(&exe, &["plugin", "list", "--json"], 20).and_then(|(_, out)| serde_json::from_str::<Vec<Value>>(&out).ok());
    let mut folder = None;
    match json {
        Some(list) => match list.iter().find(|p| p["id"] == "parley@parley") {
            Some(p) => {
                let at = p["readFromFolder"].as_str().or_else(|| p["installPath"].as_str()).map(PathBuf::from);
                let enabled = p["enabled"] != false;
                let version = p["folderVersion"].as_str().or_else(|| p["version"].as_str()).unwrap_or("?");
                lines.push(line(
                    if enabled { Mark::Ok } else { Mark::Fail },
                    "claude code",
                    if enabled {
                        format!("the parley plugin is installed ({version}, from {})", at.as_ref().map_or("?".to_string(), |p| short(&p.display().to_string())))
                    } else {
                        "the parley plugin is installed but switched off: in Claude Code, /plugin, and enable parley".to_string()
                    },
                ));
                folder = at;
            }
            None => lines.push(line(Mark::Fail, "claude code", "the parley plugin is not installed: run install.sh")),
        },
        None => {
            // An older Claude Code, or one that lists plugins only as text.
            let listed = run(&exe, &["plugin", "list"], 20).is_some_and(|(_, out)| out.contains("parley"));
            lines.push(line(
                if listed { Mark::Ok } else { Mark::Fail },
                "claude code",
                if listed { "the parley plugin is installed" } else { "the parley plugin is not installed: run install.sh" },
            ));
        }
    }
    Claude { lines, folder }
}

/// The hooks Claude Code will start: every command in the plugin's hooks.json, with its
/// `${CLAUDE_PLUGIN_ROOT}` filled in, is there, and answers `version` as this parley does
/// when started as Claude Code starts it (a program and its arguments, no shell).
pub fn hooks(folder: Option<&Path>) -> Vec<Line> {
    let Some(folder) = folder else {
        return vec![line(Mark::Note, "hooks", "Claude Code did not say where it reads the plugin from, so its hooks were not checked")];
    };
    let file = folder.join("hooks").join("hooks.json");
    let Some(v) = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        return vec![line(Mark::Fail, "hooks", format!("{} is missing or not JSON: run the installer again", short(&file.display().to_string())))];
    };
    let mut commands: Vec<String> = Vec::new();
    for groups in v["hooks"].as_object().into_iter().flat_map(|m| m.values()) {
        for hook in groups.as_array().into_iter().flatten().flat_map(|g| g["hooks"].as_array().into_iter().flatten()) {
            if let Some(c) = hook["command"].as_str() {
                let c = c.replace("${CLAUDE_PLUGIN_ROOT}", &folder.display().to_string());
                if !commands.contains(&c) {
                    commands.push(c);
                }
            }
        }
    }
    let mut lines = Vec::new();
    for c in &commands {
        let exe = PathBuf::from(c);
        let shown = short(c);
        if !exe.is_file() {
            let hint = if cfg!(windows) && exe.with_extension("exe").is_file() {
                " (parley.exe is there: the hooks must name it with .exe; run install.ps1 again)"
            } else {
                ": run the installer again"
            };
            lines.push(line(Mark::Fail, "hooks", format!("{shown} does not exist{hint}")));
            continue;
        }
        match run(&exe, &["version"], 10) {
            Some((true, out)) if out.trim() == format!("parley {}", env!("CARGO_PKG_VERSION")) => {
                lines.push(line(Mark::Ok, "hooks", format!("{} hook(s) start {shown}, and it answers", count(&v, c, folder))));
            }
            Some((true, out)) => lines.push(line(
                Mark::Warn,
                "hooks",
                format!(
                    "the hooks start {shown}, which is {}; this is parley {}. Run the installer again, then restart Claude Code.",
                    out.trim(),
                    env!("CARGO_PKG_VERSION")
                ),
            )),
            _ => lines.push(line(
                Mark::Fail,
                "hooks",
                format!(
                    "{shown} would not start{}",
                    if cfg!(windows) { ": Smart App Control or an antivirus may be blocking it (docs/windows.md)" } else { ": check that it is executable" }
                ),
            )),
        }
    }
    if commands.is_empty() {
        lines.push(line(Mark::Fail, "hooks", format!("{} names no command", short(&file.display().to_string()))));
    }
    lines
}

/// How many hooks start this command.
fn count(v: &Value, command: &str, folder: &Path) -> usize {
    let text = v["hooks"].to_string();
    let named = command.replace(&folder.display().to_string(), "${CLAUDE_PLUGIN_ROOT}");
    text.matches(&format!("\"{}\"", named.replace('\\', "\\\\"))).count()
}

// ───────────────────────── the standby and the links ─────────────────────────

pub fn standby(cfg: &Cfg) -> Line {
    if !crate::standby::wanted(cfg) {
        return line(Mark::Note, "standby", "off (standby = off): a session whose listener ended waits until you type");
    }
    let running = if crate::standby::running() { "running" } else { "not running now (it starts with the first voice session)" };
    line(Mark::Note, "standby", format!("{running}; recognises {}", crate::standby::how(cfg)))
}

/// The standby at login (login.rs): on or off, and what it is doing.
pub fn at_login(cfg: &Cfg) -> Line {
    line(Mark::Note, "at login", crate::login::doctor_line(cfg))
}

/// The handler for the strip's `parley://` links: registered, and pointing at a program that is there.
pub fn links() -> Line {
    let fix = if cfg!(target_os = "macos") {
        "install.sh builds it when the Swift compiler is there (xcode-select --install)".to_string()
    } else if cfg!(windows) {
        "install.ps1 registers it".to_string()
    } else if crate::os::which("xdg-mime").is_none() {
        format!("xdg-mime is not installed, and install.sh registers the handler with it. {}", install(&XDG_UTILS))
    } else {
        "install.sh registers it".to_string()
    };
    match crate::os::link_handler() {
        Some(h) if h.contains("parley") => line(Mark::Ok, "links", format!("parley:// links open {}", short(&h))),
        Some(h) => line(Mark::Warn, "links", format!("parley:// links open {} (not parley): {fix}", short(&h))),
        // Optional: every switch on the strip works by voice too. A note, not a warning.
        None => line(
            Mark::Note,
            "links",
            format!("nothing handles parley:// links, so the control strip's labels are not clickable (saying the switch works the same): {fix}"),
        ),
    }
}

// ───────────────────────── the report ─────────────────────────

/// A path or a line with the home directory written as `~`, and the user's name as `<user>`
/// where it stands as a word of its own (a Windows profile folder outside the home, say).
pub fn short(text: &str) -> String {
    let home = crate::os::home().display().to_string();
    let home = home.trim_end_matches(['/', '\\']);
    let mut out = if home.len() > 1 { text.replace(home, "~") } else { text.to_string() };
    let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    if user.len() >= 3 {
        let word = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '-');
        let mut done = String::new();
        let mut rest = out.as_str();
        while let Some(at) = rest.find(&user) {
            let (before, after) = (rest[..at].chars().last(), rest[at + user.len()..].chars().next());
            done.push_str(&rest[..at]);
            done.push_str(if word(before) && word(after) { "<user>" } else { &user });
            rest = &rest[at + user.len()..];
        }
        done.push_str(rest);
        out = done;
    }
    out
}

/// The settings that differ from their defaults: names, and values only where they cannot
/// hold a secret (keys, the commands that print keys, and the services' addresses are named,
/// never shown).
fn settings(get: impl Fn(&str) -> String) -> Vec<String> {
    cfg::KEYS
        .iter()
        .filter(|(k, d)| get(k) != *d)
        .map(|(k, _)| {
            let secret = k.ends_with("_key") || k.ends_with("_cmd") || k.ends_with("_base");
            if secret {
                format!("{k} = (set, not shown)")
            } else {
                format!("{k} = {}", short(&get(k)))
            }
        })
        .collect()
}

/// The log's last lines. Parley never writes what was said into it (a test holds it to
/// that); paths are shortened.
fn log_tail(n: usize) -> Vec<String> {
    let text = std::fs::read_to_string(state_dir().join("log")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].iter().map(|l| short(l)).collect()
}

fn render(l: &Line) -> String {
    let mark = match l.mark {
        Mark::Ok => "ok  ",
        Mark::Fail => "FAIL",
        Mark::Warn => "WARN",
        Mark::Note => "note",
    };
    format!("  {mark}  {:<11} {}", l.what, short(&l.detail))
}

/// `parley doctor --report [file]`: the quiet checks, the settings that differ from the
/// defaults and the log's tail, written to `file` (by default parley-report.txt here).
pub fn report(to: Option<&str>) -> i32 {
    let cfg = Cfg::load();
    let path = PathBuf::from(to.unwrap_or("parley-report.txt"));
    let mut all: Vec<Line> = system();
    let config = config_path();
    all.push(line(Mark::Note, "config", if config.is_file() { config.display().to_string() } else { format!("{} not found: defaults", config.display()) }));
    if !cfg.unknown().is_empty() {
        all.push(line(Mark::Fail, "config", format!("unknown setting(s): {}", cfg.unknown().join(", "))));
    }
    all.push(line(Mark::Note, "api key", if cfg.key().is_empty() { "no ElevenLabs key" } else { "an ElevenLabs key is set" }));
    all.push(line(Mark::Note, "anthropic", if cfg.fast_key().is_empty() { "no Anthropic key (none is needed)" } else { "an Anthropic key is set" }));
    if let Some(denied) = crate::os::mic_denied().filter(|_| std::env::var_os("PARLEY_MIC_FILE").is_none()) {
        all.push(line(Mark::Fail, "microphone", denied));
    }
    all.extend(devices());
    match crate::audio::mic_plan(&cfg) {
        Ok(plan) => all.push(line(Mark::Note, "microphone", format!("would use {}", plan.story()))),
        Err(e) => all.push(line(Mark::Fail, "microphone", e)),
    }
    all.push(line(Mark::Note, "speaker", crate::audio::speaker_story(&cfg)));
    all.extend(programs(&cfg));
    let claude = claude(&cfg);
    all.extend(claude.lines);
    all.extend(hooks(claude.folder.as_deref()));
    all.push(standby(&cfg));
    all.push(at_login(&cfg));
    all.push(links());
    let fails = all.iter().filter(|l| l.mark == Mark::Fail).count();
    let mut text = vec![
        format!(
            "parley {} doctor report ({}, written {} UTC)",
            env!("CARGO_PKG_VERSION"),
            crate::os::NAME,
            crate::record::iso(crate::record::now_ms())[..16].replace('T', " ")
        ),
        String::new(),
        "Read it before you attach it to an issue. It holds no keys and no words you said, and your home".to_string(),
        "folder is written as ~. Sound device names and project folder names are in it: edit them out if".to_string(),
        "you like. Nothing was played or recorded to write it; `parley doctor` without --report does that.".to_string(),
        String::new(),
    ];
    text.extend(all.iter().map(render));
    text.push(String::new());
    text.push(format!("{fails} problem(s) found by the checks above."));
    text.push(String::new());
    text.push("settings that differ from the defaults:".to_string());
    let changed = settings(|k| cfg.get(k).to_string());
    if changed.is_empty() {
        text.push("  (none)".to_string());
    }
    text.extend(changed.into_iter().map(|s| format!("  {s}")));
    text.push(String::new());
    text.push("the log's last 60 lines (parley never writes what was said into it):".to_string());
    text.extend(log_tail(60).into_iter().map(|l| format!("  {l}")));
    let body = text.join("\n") + "\n";
    match std::fs::write(&path, body) {
        Ok(()) => {
            let shown = std::fs::canonicalize(&path).unwrap_or(path);
            out!("parley: wrote {}\nRead it, then attach it to an issue. {fails} problem(s) were found.", shown.display());
            0
        }
        Err(e) => {
            err!("parley: could not write {}: {e}", path.display());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_names_a_command_for_each_family() {
        let all = install_on(&ESPEAK, false);
        assert!(all.starts_with("Install it with: sudo "), "{all}");
        assert!(all.contains("espeak-ng") && !all.contains("rpm-ostree"), "{all}");
    }

    #[test]
    fn an_image_based_fedora_is_never_told_to_use_dnf() {
        assert_eq!(install_on(&PULSE_ALSA, true), "Install it with: sudo rpm-ostree install alsa-plugins-pulseaudio, then restart the computer");
    }

    #[test]
    fn a_settings_list_never_shows_a_key_or_a_command() {
        let set = [("api_key", "sk_secret"), ("api_key_cmd", "pass show x"), ("anthropic_base", "https://proxy.internal"), ("lang", "sv")];
        let get = |k: &str| {
            set.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()).or_else(|| cfg::KEYS.iter().find(|(n, _)| *n == k).map(|(_, d)| d.to_string()))
        };
        let listed = settings(|k| get(k).unwrap_or_default()).join("\n");
        assert!(!listed.contains("sk_secret") && !listed.contains("pass show") && !listed.contains("proxy.internal"), "{listed}");
        assert!(listed.contains("api_key = (set, not shown)") && listed.contains("lang = sv"), "{listed}");
    }
}
