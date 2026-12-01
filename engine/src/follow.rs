//! Follow in VS Code: each file Claude edits is opened in the editor, at the line it changed.
//!
//! It is a setting per project (the git root), remembered outside the project so that no
//! repository gains a file, and it works with voice mode off: `parley follow on|off|status`.
//!
//! It never takes the screen away from the user. If VS Code is the app in front, the file is
//! opened at the changed line through VS Code's own command, which changes nothing about
//! focus. If anything else is in front, the file is opened in the background (`open -g`),
//! where macOS offers no way to name a line. Measured in docs/spike-1.2.md. Elsewhere there
//! is no such way to open a file behind the window in front, and the `code` command is used.

use crate::cfg::{log, state_dir, Cfg};
use crate::engines;
use crate::text;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Where VS Code's command line tool lives on a Mac when it was never put on the PATH.
const APP_CLI: &str = "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code";

/// Where VS Code's command line tool is looked for when it is not on the PATH: the Mac app;
/// on Windows, the per-user and the per-machine install (`code.cmd`).
fn installed_cli() -> Vec<PathBuf> {
    if cfg!(windows) {
        let under = |var: &str| std::env::var_os(var).map(PathBuf::from);
        let user = under("LOCALAPPDATA").map(|d| d.join("Programs").join("Microsoft VS Code").join("bin").join("code.cmd"));
        let machine = under("ProgramFiles").map(|d| d.join("Microsoft VS Code").join("bin").join("code.cmd"));
        return user.into_iter().chain(machine).collect();
    }
    vec![PathBuf::from(APP_CLI)]
}
/// The marker the old shell hook used. Still honoured: a project that has it follows.
const MARKER: &str = ".claude/vscode-follow";
/// Exists while at least one project follows, so a hook with voice mode off knows in one
/// directory listing whether it has anything to do.
pub const ANY: &str = "follow.any";

/// The project a path belongs to: the nearest directory at or above it that holds `.git`,
/// or the directory itself when there is none.
pub fn project(dir: &Path) -> PathBuf {
    let dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    dir.ancestors().find(|d| d.join(".git").exists()).unwrap_or(&dir).to_path_buf()
}

fn record(root: &Path) -> PathBuf {
    state_dir().join("follow").join(format!("{:016x}", text::fnv(&root.to_string_lossy())))
}

/// What is remembered for this project: "on", "off", or "asked" (asked once, never answered).
fn stored(root: &Path) -> Option<String> {
    let text = fs::read_to_string(record(root)).ok()?;
    text.lines().next().map(str::to_string).filter(|s| matches!(s.as_str(), "on" | "off" | "asked"))
}

fn store(root: &Path, value: &str) {
    let path = record(root);
    let _ = path.parent().map(fs::create_dir_all);
    let _ = fs::write(path, format!("{value}\n{}\n", root.display()));
    refresh();
}

/// Keep `follow.any` true to its name.
fn refresh() {
    let on = |e: fs::DirEntry| fs::read_to_string(e.path()).is_ok_and(|t| t.starts_with("on\n"));
    let any = fs::read_dir(state_dir().join("follow")).is_ok_and(|d| d.flatten().any(on));
    let flag = state_dir().join(ANY);
    let _ = if any { crate::os::touch(&flag) } else { fs::remove_file(flag) };
}

pub fn set(root: &Path, on: bool) {
    store(root, if on { "on" } else { "off" });
}

/// The question has been put for this project. It is never put again, whatever the answer.
pub fn asked(root: &Path) {
    if stored(root).is_none() {
        store(root, "asked");
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Why {
    /// Said, typed or answered for this project.
    Remembered,
    /// The old hook's `.claude/vscode-follow` file is in the project.
    Marker,
    /// Asked once and not answered: off.
    Unanswered,
    /// Nothing known about this project: the `follow` setting decides.
    Default,
}

/// Does this project follow, and why? A project with the old marker is taken over as "on"
/// the first time parley looks at it.
pub fn resolve(cfg: &Cfg, root: &Path) -> (bool, Why) {
    match stored(root).as_deref() {
        Some("asked") => (false, Why::Unanswered),
        Some(value) => (value == "on", Why::Remembered),
        None if root.join(MARKER).exists() => {
            set(root, true);
            (true, Why::Marker)
        }
        None => (cfg.get("follow") == "on", Why::Default),
    }
}

/// Should the user be asked, by voice, once? Only where the answer could matter.
pub fn should_ask(cfg: &Cfg, root: &Path) -> bool {
    cfg.get("follow") == "ask" && stored(root).is_none() && !root.join(MARKER).exists() && editor(cfg).is_some()
}

/// VS Code's command line tool, if VS Code is installed.
pub fn editor(cfg: &Cfg) -> Option<PathBuf> {
    let cmd = cfg.get("vscode_cmd");
    engines::which(cmd).or_else(|| (cmd == "code").then(|| installed_cli().into_iter().find(|p| p.is_file())).flatten())
}

/// The application bundle a command line tool belongs to: `/Applications/X.app` for
/// `/Applications/X.app/Contents/Resources/app/bin/code`, through any symlink.
fn bundle(tool: &Path) -> Option<PathBuf> {
    let real = fs::canonicalize(tool).unwrap_or_else(|_| tool.to_path_buf());
    real.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

/// Run a small system tool and return what it printed. None if it is missing, fails or hangs.
fn tool(name: &str, args: &[&str]) -> Option<String> {
    let child = Command::new(engines::which(name)?).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    match engines::collect(child, Duration::from_secs(5)) {
        Ok((true, out, _)) => Some(String::from_utf8_lossy(&out).to_string()),
        _ => None,
    }
}

/// Is this application the one the user is looking at? macOS answers without any permission.
fn in_front(app: &Path) -> bool {
    let Some(front) = tool("lsappinfo", &["front"]) else { return false };
    tool("lsappinfo", &["info", "-only", "bundlepath", front.trim()]).is_some_and(|info| info.contains(&format!("\"{}\"", app.display())))
}

/// After VS Code fails to answer, follow rests this long instead of trying on every edit.
/// A modal dialog in VS Code blocks it, and each `code` call then leaves a stuck copy of
/// the app behind: retrying per edit turns one dialog into a dozen frozen windows.
const REST: Duration = Duration::from_secs(300);
const PAUSED: &str = "follow.paused";

/// True while follow is resting after a failure.
fn resting() -> bool {
    let since = fs::metadata(state_dir().join(PAUSED)).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    since.is_some_and(|s| s < REST)
}

/// Open `file` in VS Code without taking focus from whatever the user is doing.
pub fn show(cfg: &Cfg, file: &Path, line: usize) {
    if resting() {
        return;
    }
    let Some(code) = editor(cfg) else { return };
    let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let path = file.to_string_lossy();
    let opened = match bundle(&code) {
        // Something else has the screen: open behind it (macOS only). `open` cannot name a line.
        Some(app) if crate::os::opens_in_background() && !in_front(&app) => {
            tool("open", &["-g", "-a", &app.to_string_lossy(), &path]).map(|_| "in the background")
        }
        // VS Code is in front already (or this is not a Mac app at all): go to the line.
        _ => tool(&code.to_string_lossy(), &["--reuse-window", "--goto", &format!("{path}:{line}")]).map(|_| "at the changed line"),
    };
    match opened {
        Some(how) => log(&format!("follow: opened {name} {how}")),
        None => {
            let _ = crate::os::touch(&state_dir().join(PAUSED));
            log(&format!("follow: could not open {name} in VS Code; resting for five minutes"));
        }
    }
}

/// The first line of the file that holds the first line Claude wrote into it.
fn changed_line(tool: &str, input: &Value, file: &Path) -> usize {
    let new = match tool {
        "Edit" => input["new_string"].as_str(),
        "MultiEdit" => input["edits"][0]["new_string"].as_str(),
        _ => None,
    };
    let first = new.and_then(|n| n.lines().find(|l| !l.trim().is_empty()));
    let small = fs::metadata(file).is_ok_and(|m| m.len() < 8 * 1024 * 1024);
    let text = first.filter(|_| small).and_then(|_| fs::read_to_string(file).ok());
    let at = first.zip(text).and_then(|(first, text)| text.lines().position(|l| l.contains(first.trim_end())));
    at.map_or(1, |i| i + 1)
}

/// PostToolUse: if Claude just edited a file in a project that follows, show it.
pub fn after_tool(cfg: &Cfg, v: &Value) {
    let tool = v["tool_name"].as_str().unwrap_or("");
    if !matches!(tool, "Edit" | "MultiEdit" | "Write" | "NotebookEdit") {
        return;
    }
    let input = &v["tool_input"];
    let Some(file) = input["file_path"].as_str().or_else(|| input["notebook_path"].as_str()).map(PathBuf::from) else { return };
    let Some(dir) = file.parent().filter(|d| d.is_dir()) else { return };
    if resolve(cfg, &project(dir)).0 {
        show(cfg, &file, changed_line(tool, input, &file));
    }
}

/// `parley follow [on|off|ask|status]`, for the project the terminal is in.
pub fn command(arg: Option<&str>) -> i32 {
    let cfg = Cfg::load();
    let Ok(here) = std::env::current_dir() else {
        err!("parley follow: the current directory cannot be read");
        return 1;
    };
    let root = project(&here);
    match arg {
        Some("on") => set(&root, true),
        Some("off") => set(&root, false),
        Some("ask") => {
            let _ = fs::remove_file(record(&root));
            refresh();
        }
        Some("status") | None => {}
        Some(_) => {
            err!("usage: parley follow [on|off|ask|status]");
            return 1;
        }
    }
    let (on, why) = resolve(&cfg, &root);
    let because = match why {
        Why::Remembered => "remembered for this project".to_string(),
        Why::Marker => format!("taken over from {MARKER}, which can be deleted"),
        Why::Unanswered => "asked once by voice and not answered".to_string(),
        Why::Default if cfg.get("follow") == "ask" => "not asked yet: the first voice session here will ask".to_string(),
        Why::Default => format!("follow = {} in the config file", cfg.get("follow")),
    };
    out!("follow       {} for {} ({because})", if on { "on" } else { "off" }, root.display());
    match editor(&cfg) {
        Some(code) => out!("vs code      {}", code.display()),
        None => out!("vs code      not found: install VS Code, or set vscode_cmd to its `code` command"),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("parley-follow-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn a_project_is_its_git_root_or_the_directory_itself() {
        let dir = scratch("root");
        fs::create_dir_all(dir.join("repo/.git")).unwrap();
        fs::create_dir_all(dir.join("repo/src/deep")).unwrap();
        fs::create_dir_all(dir.join("loose/sub")).unwrap();
        assert_eq!(project(&dir.join("repo/src/deep")), dir.join("repo"));
        assert_eq!(project(&dir.join("repo")), dir.join("repo"));
        assert_eq!(project(&dir.join("loose/sub")), dir.join("loose/sub"), "no repository: the directory stands for itself");
        // A worktree or submodule has a `.git` file, not a directory.
        fs::create_dir_all(dir.join("repo/vendor/lib/src")).unwrap();
        fs::write(dir.join("repo/vendor/lib/.git"), "gitdir: ../../.git/modules/lib").unwrap();
        assert_eq!(project(&dir.join("repo/vendor/lib/src")), dir.join("repo/vendor/lib"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_changed_line_is_found_from_what_claude_wrote() {
        let dir = scratch("line");
        let file = dir.join("a.rs");
        fs::write(&file, "fn one() {}\n\nfn two() {\n    let x = 1;\n}\n").unwrap();
        let line = |tool: &str, input: Value| changed_line(tool, &input, &file);
        assert_eq!(line("Edit", json!({ "new_string": "\n    let x = 1;\n" })), 4, "blank lines first are skipped");
        assert_eq!(line("Edit", json!({ "new_string": "fn two() {" })), 3);
        assert_eq!(line("MultiEdit", json!({ "edits": [{ "new_string": "fn two() {" }, { "new_string": "fn one() {}" }] })), 3, "the first edit");
        assert_eq!(line("Edit", json!({ "new_string": "not in the file" })), 1);
        assert_eq!(line("Edit", json!({ "new_string": "" })), 1, "a pure deletion");
        assert_eq!(line("Write", json!({ "content": "fn two() {" })), 1, "a written file opens at the top");
        assert_eq!(changed_line("Edit", &json!({ "new_string": "x" }), &dir.join("missing.rs")), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_app_bundle_is_found_from_its_command_line_tool() {
        assert_eq!(bundle(Path::new(APP_CLI)), Some(PathBuf::from("/Applications/Visual Studio Code.app")));
        assert_eq!(bundle(Path::new("/Applications/Cursor.app/Contents/Resources/app/bin/code")), Some(PathBuf::from("/Applications/Cursor.app")));
        assert_eq!(bundle(Path::new("/usr/bin/code")), None, "not a Mac app: there is nothing to open in the background");
    }
}
