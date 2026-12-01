//! `parley doctor` as the first stop on a new machine, Windows and Linux above all: what it
//! says of Claude Code and the hooks it starts, and the report a user attaches to an issue.
//! Same rules as e2e.rs: stand-ins for every outside program, files for the sound.

mod common;

use common::*;

/// A plugin folder as the installer leaves it: hooks.json, and the binary its hooks start.
fn plugin(w: &World) -> std::path::PathBuf {
    let plug = w.dir.join("plugin");
    std::fs::create_dir_all(plug.join("hooks")).unwrap();
    std::fs::create_dir_all(plug.join("bin")).unwrap();
    let name = format!("parley{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(env!("CARGO_BIN_EXE_parley"), plug.join("bin").join(&name)).unwrap();
    let hook = |args: &[&str]| serde_json::json!({ "hooks": [{ "type": "command", "command": format!("${{CLAUDE_PLUGIN_ROOT}}/bin/{name}"), "args": args }] });
    let hooks = serde_json::json!({ "hooks": { "Stop": [hook(&["hook"])], "UserPromptSubmit": [hook(&["hook"]), hook(&["hook", "listen"])] } });
    std::fs::write(plug.join("hooks/hooks.json"), hooks.to_string()).unwrap();
    // What `claude plugin list --json` and `claude auth status --json` say, with the private
    // parts a real one has: neither may reach the report.
    let listed = serde_json::json!([{ "id": "parley@parley", "enabled": true, "readFromFolder": plug, "folderVersion": env!("CARGO_PKG_VERSION") }]);
    std::fs::write(w.dir.join("plugins.json"), listed.to_string()).unwrap();
    let auth = serde_json::json!({ "loggedIn": true, "authMethod": "claude.ai", "email": "someone@example.com", "orgName": "Private Org" });
    std::fs::write(w.dir.join("auth.json"), auth.to_string()).unwrap();
    w.fake(
        "claude",
        "when auth status => printfile $T/auth.json\nwhen auth status => exit 0\nwhen plugin list => printfile $T/plugins.json\nwhen plugin list => exit 0\nexit 1",
    );
    plug
}

#[test]
fn the_report_says_what_an_issue_needs_and_nothing_private() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = World::new(Some(&mock), "anthropic_key = ant-secret-789\nlang = sv", &[]);
    let plug = plugin(&w);
    let home = w.dir.display().to_string();
    let home = home.trim_end_matches(['/', '\\']).to_string();
    std::fs::write(w.state("log"), format!("2026-11-30 10:00:00Z [1] listening in {home}{}work\n", std::path::MAIN_SEPARATOR)).unwrap();
    let report = w.dir.join("report.txt");
    let out = w.run(&["doctor", "--report", &report.display().to_string()], "");
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("report.txt"), "{}", out.stdout);
    let text = std::fs::read_to_string(&report).unwrap();
    for expected in [
        "doctor report",
        "note  devices     files stand in",
        "ok    claude code logged in (claude.ai)",
        "ok    claude code the parley plugin is installed",
        "3 hook(s) start ~",
        "and it answers",
        "note  standby     off (standby = off)",
        "lang = sv",
        "anthropic_key = (set, not shown)",
        "listening in ~",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
    for private in ["test-key-123", "ant-secret-789", "someone@example.com", "Private Org", home.as_str()] {
        assert!(!text.contains(private), "{private:?} is in the report:\n{text}");
    }
    assert!(w.played() == 0 && mock.tts().is_empty(), "nothing was played");

    // A hook whose binary is not there is a failure, with what to do about it.
    std::fs::remove_file(plug.join("bin").join(format!("parley{}", std::env::consts::EXE_SUFFIX))).unwrap();
    let out = w.run(&["doctor", "--report", &report.display().to_string()], "");
    let text = std::fs::read_to_string(&report).unwrap();
    assert!(text.contains("FAIL  hooks") && text.contains("does not exist") && text.contains("1 problem(s)"), "{text}");
    assert!(out.stdout.contains("1 problem(s)"), "{}", out.stdout);
}

#[test]
fn doctor_says_when_claude_code_is_logged_out_or_the_plugin_is_off() {
    let w = World::new(None, "tts = say", &one_utterance());
    w.fake_say();
    plugin(&w);
    std::fs::write(w.dir.join("auth.json"), r#"{"loggedIn":false}"#).unwrap();
    std::fs::write(w.dir.join("plugins.json"), r#"[{"id":"parley@parley","enabled":false}]"#).unwrap();
    let out = w.run(&["doctor"], "");
    assert_eq!(out.code, 1, "{}", out.stdout);
    for expected in [
        "FAIL  claude code not logged in: run `claude auth login`",
        "FAIL  claude code the parley plugin is installed but switched off",
        "note  hooks       Claude Code did not say where it reads the plugin from",
    ] {
        assert!(out.stdout.contains(expected), "missing {expected:?} in:\n{}", out.stdout);
    }
    assert_eq!(w.run(&["doctor", "--nonsense"], "").code, 1, "an unknown option is refused");
}
