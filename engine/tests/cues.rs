//! End-to-end tests for delivery cues (cues.rs): what reaches the voice, what the screen
//! shows, what the record keeps, and what a voice that reads no cues gets instead. The mock
//! ElevenLabs server keeps the text it was sent. Same rules as e2e.rs.

mod common;

use common::*;
use serde_json::{json, Value};
use std::time::Duration;

fn event(name: &str, extra: Value) -> Value {
    let mut e = json!({ "session_id": SID, "hook_event_name": name, "cwd": "/work/proj" });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e
}

fn quiet_world(mock: &Mock, config: &str, mic: &[u8]) -> World {
    World::new(Some(mock), &format!("heartbeat = off\n{config}"), mic)
}

/// Claude Code shows a whole message; what the hook printed (its `displayContent`, if any).
fn shown(w: &World, id: &str, text: &str) -> Option<String> {
    let out = w.hook(event("MessageDisplay", json!({ "message_id": id, "index": 0, "final": true, "delta": text })));
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    (!out.stdout.is_empty()).then(|| {
        let v: Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "MessageDisplay");
        v["hookSpecificOutput"]["displayContent"].as_str().unwrap().to_string()
    })
}

/// The assistant rows of the record: (the message as written, what the voice was sent).
fn assistant_rows(w: &World) -> Vec<(String, Vec<String>)> {
    w.read(&format!("state/{SID}.record"))
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|r| r["role"] == "assistant")
        .map(|r| (r["text"].as_str().unwrap_or("").to_string(), r["spoken"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect()))
        .collect()
}

const MESSAGE: &str = "🔊 [calm] Should I deploy to production? [brief pause] It touches billing.\n\nThe change is in `src/[id].ts`, item [1, 2].\n\n🔊 [whispers] Done.\n🔊 [matter-of-fact] The build is green.\n";

#[test]
fn a_cue_reaches_the_voice_as_written_and_the_screen_never_sees_it() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "", &[]);
    w.turn_on(SID);
    let screen = shown(&w, "m1", MESSAGE).expect("the screen gets the message without its cues");
    assert_eq!(
        screen,
        "🔊 Should I deploy to production? It touches billing.\n\nThe change is in `src/[id].ts`, item [1, 2].\n\n🔊 Done.\n🔊 The build is green.\n"
    );
    wait_for("three lines", || mock.spoken().len() == 3);
    assert_eq!(
        mock.spoken(),
        ["[calm] Should I deploy to production? [brief pause] It touches billing.", "Done.", "The build is green."],
        "the palette as the voice knows it; an invented cue and [matter-of-fact] never"
    );
    wait_for("the log", || w.log().matches("read one of Claude's lines aloud").count() == 3);
    let log = w.log();
    assert_eq!(log.matches("read one of Claude's lines aloud as it was written, with a cue").count(), 1, "{log}");
    assert!(!log.contains("deploy") && !log.contains("[calm]"), "that a cue was used, never the words: {log}");
    // A message with nothing to hide is shown as it was written: the hook says nothing.
    assert_eq!(shown(&w, "m2", "🔊 All good.\n\n- [x] fixed\n"), None);
    // The record keeps the message as written, and what the voice was sent.
    let rows = assistant_rows(&w);
    assert_eq!(rows[0].0, MESSAGE.trim());
    assert_eq!(rows[0].1, ["[calm] Should I deploy to production? [brief pause] It touches billing.", "Done.", "The build is green."]);
}

#[test]
fn a_model_that_reads_no_cues_and_cues_off_get_none_and_a_pause_is_punctuation() {
    for config in ["tts_model = eleven_flash_v2_5", "cues = off"] {
        let mock = Mock::start(vec![pcm(100)], vec![]);
        let w = quiet_world(&mock, config, &[]);
        w.turn_on(SID);
        assert!(shown(&w, "m1", "🔊 [calm] The tests pass [brief pause] but the build is slow.\n").is_some(), "{config}: hidden on screen all the same");
        wait_for("the line", || mock.spoken().len() == 1);
        assert_eq!(mock.spoken(), ["The tests pass, but the build is slow."], "{config}");
        let rows = assistant_rows(&w);
        assert_eq!(rows[0].0, "🔊 [calm] The tests pass [brief pause] but the build is slow.", "{config}: the record keeps what Claude wrote");
        assert_eq!(rows[0].1, ["The tests pass, but the build is slow."], "{config}: and what the voice was sent");
        wait_for("the log", || w.log().contains("read one of Claude's lines aloud"));
        assert!(!w.log().contains("with a cue"), "{config}: no cue was used");
        // Claude is not asked for cues a voice will not follow.
        let out = w.hook(event("UserPromptSubmit", json!({ "prompt": "go on" })));
        assert!(out.stdout.contains("Speak as you go") && !out.stdout.contains("[calm]"), "{config}: {}", out.stdout);
    }
    // `on` sends them to a model parley does not know to read them.
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "tts_model = eleven_flash_v2_5\ncues = on", &[]);
    w.turn_on(SID);
    shown(&w, "m1", "🔊 [calm] Careful now.\n");
    wait_for("the line", || mock.spoken() == ["[calm] Careful now."]);
}

#[test]
fn the_local_voice_never_reads_a_cue_out() {
    let w = World::new(None, "heartbeat = off\ntts = say", &[]);
    w.fake_say();
    w.turn_on(SID);
    shown(&w, "m1", "🔊 [sigh of relief] It finally builds [brief pause] all of it.\n");
    wait_for("the local voice", || w.read("say.txt").contains("builds"));
    assert_eq!(w.read("say.txt").trim_end(), "It finally builds, all of it.");
}

#[test]
fn the_cue_note_rides_along_only_where_the_voice_follows_cues() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "", &[]);
    w.turn_on(SID);
    let out = w.hook(event("UserPromptSubmit", json!({ "prompt": "fix the bug" })));
    let note: Value = serde_json::from_str(&out.stdout).unwrap();
    let note = note["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    for cue in ["[calm]", "[excited, yet subdued]", "[sigh of relief]", "[brief pause]", "most lines carry none"] {
        assert!(note.contains(cue), "{cue}: {note}");
    }
    assert!(!note.contains("matter-of-fact"));
    std::fs::write(w.state(&format!("{SID}.replies")), "compact").unwrap();
    let out = w.hook(event("UserPromptSubmit", json!({ "prompt": "and now?" })));
    assert!(out.stdout.contains("a cue is rarer still") && out.stdout.contains("Compact replies are on"), "{}", out.stdout);
}

#[test]
fn two_lines_said_as_one_get_a_beat_between_them_or_a_sentence_break() {
    for (config, said) in [("", "Fixed it. [brief pause] [calm] Should I push it now?"), ("tts_model = eleven_flash_v2_5", "Fixed it. Should I push it now?")] {
        let mock = Mock::start(vec![pcm(100)], vec![h("not now")]);
        let w = quiet_world(&mock, config, &one_utterance());
        w.turn_on(SID);
        let out = w.stop("🔊 Fixed it.\n\nThe guard was missing.\n\n🔊 [calm] Should I push it now?");
        assert_eq!(out.code, 2, "{}", w.log());
        assert_eq!(mock.spoken(), [said], "{config}");
    }
}

/// A check-in the second model writes may carry a cue of the palette, and nothing else.
#[test]
fn a_check_in_may_carry_a_cue_of_the_palette_and_nothing_else_in_brackets() {
    for (wrote, said) in [("[calm] This one is taking its time.", Some("[calm] This one is taking its time.")), ("[whispers] Still digging, quietly.", None)] {
        let mock = Mock::start(vec![pcm(100)], vec![]);
        let w = World::new(Some(&mock), "detail = normal\nheartbeat_after_s = 1.5\nheartbeat_every_s = 30\nheartbeat_say_every = 1", &[])
            .unset("PARLEY_FAST")
            .set("PARLEY_WAKE", "smart");
        w.fake_lane("ignore", &format!("case <checkin> => 0 {wrote}"));
        w.turn_on(SID);
        let companion = w.companion_for(SID, "the login test is flaky, find out why", "en", Duration::ZERO);
        wait_for("the check-in", || !mock.spoken().is_empty());
        match said {
            Some(line) => assert_eq!(mock.spoken()[0], line),
            None => assert!(!mock.spoken()[0].contains('[') && !mock.spoken()[0].contains("quietly"), "{:?}", mock.spoken()),
        }
        let _ = std::fs::remove_file(w.state(&format!("{SID}.work")));
        let mut companion = companion;
        assert!(exited_within(&mut companion, 5).is_some());
        w.run(&["off"], "");
    }
}

/// Helpers back after a long run: a sigh of relief, once in a turn. After a short run, or
/// the second time, the plain news.
#[test]
fn helpers_back_after_a_long_run_are_a_relief_once_in_a_turn() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "narrate_gap_s = 0", &[]);
    w.turn_on(SID);
    std::fs::write(w.state(&format!("{SID}.work")), "").unwrap();
    let agent = |name: &str, id: &str| w.spawn(&["hook"], &event(name, json!({ "agent_id": id, "agent_type": "general-purpose" })).to_string());
    let run = |long: bool| {
        for id in ["a1", "a2"] {
            assert_eq!(finish(agent("SubagentStart", id), 10).code, 0);
        }
        if long {
            age(&w.state(&format!("{SID}.agentsat")), 150);
        }
        for id in ["a1", "a2"] {
            assert_eq!(finish(agent("SubagentStop", id), 10).code, 0);
        }
    };
    run(false);
    run(true);
    run(true);
    let back: Vec<String> = mock.spoken().into_iter().filter(|s| s.contains("helpers are done")).collect();
    assert_eq!(back, ["The helpers are done.", "[sigh of relief] The helpers are done.", "The helpers are done."]);
    // A new turn may sigh again.
    assert_eq!(w.hook(event("UserPromptSubmit", json!({ "prompt": "next" }))).code, 0);
    std::fs::write(w.state(&format!("{SID}.work")), "").unwrap();
    run(true);
    assert_eq!(mock.spoken().last().unwrap(), "[sigh of relief] The helpers are done.");
}
