//! End-to-end tests for the reply style (replies.rs): compact replies switched by voice in
//! five languages and from the strip, the note that tells Claude on every turn, and what
//! parley itself holds back while they are on. Same rules as e2e.rs.

mod common;

use common::*;
use serde_json::{json, Value};

const COMPACT_NOTE: &str = "Compact replies are on";
const STANDARD_NOTE: &str = "Standard replies are back";

fn event(name: &str, extra: Value) -> Value {
    let mut e = json!({ "session_id": SID, "hook_event_name": name, "cwd": "/work/proj" });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e
}

fn quiet_world(mock: &Mock, config: &str, mic: &[u8]) -> World {
    World::new(Some(mock), &format!("heartbeat = off\n{config}"), mic)
}

/// The note a typed prompt gets.
fn typed(w: &World, text: &str) -> String {
    let out = w.hook(event("UserPromptSubmit", json!({ "prompt": text })));
    serde_json::from_str::<Value>(&out.stdout).unwrap()["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
}

fn mode(w: &World) -> String {
    w.read(&format!("state/{SID}.replies"))
}

/// The switches in the record, as (what, where from).
fn switches(w: &World) -> Vec<(String, String)> {
    let rows = w.read(&format!("state/{SID}.record"));
    let rows = rows.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|r| r["kind"] == "switch");
    rows.map(|r| (r["text"].as_str().unwrap_or("").to_string(), r["via"].as_str().unwrap_or("").to_string())).collect()
}

#[test]
fn the_reply_style_is_switched_by_voice_in_each_language_and_confirmed_in_it() {
    for (said, lang, compact, answer) in [
        ("Claude, compact mode.", "eng", true, "Short answers from now on."),
        ("Keep it short.", "eng", true, "Short answers from now on."),
        ("Korta svar, tack.", "swe", true, "Korta svar från och med nu."),
        ("Claude, fass dich kurz.", "deu", true, "Ab jetzt kurze Antworten."),
        ("Claude, mode compact.", "fra", true, "Réponses courtes désormais."),
        ("Respuestas cortas, por favor.", "spa", true, "Respuestas cortas a partir de ahora."),
        ("You can elaborate again.", "eng", false, "Back to full answers."),
        ("Claude, normala svar.", "swe", false, "Tillbaka till vanliga svar."),
        ("Claude, Standardmodus.", "deu", false, "Wieder ausführliche Antworten."),
        ("Réponses complètes.", "fra", false, "Retour aux réponses complètes."),
        ("Claude, modo estándar.", "spa", false, "Vuelvo a las respuestas completas."),
    ] {
        let body: &'static str = Box::leak(format!(r#"{{"language_code":"{lang}","text":"{said}"}}"#).into_boxed_str());
        let mock = Mock::start(vec![pcm(100)], vec![(200, body)]);
        let w = quiet_world(&mock, "", &one_utterance());
        w.turn_on(SID);
        let out = w.stop("🔊 Done.");
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{said}: nothing reaches Claude\n{}", w.log());
        assert_eq!(mode(&w), if compact { "compact" } else { "standard" }, "{said}");
        assert_eq!(mock.spoken().last().map(String::as_str), Some(answer), "{said}: confirmed in the language just spoken");
        assert_eq!(switches(&w), [(mode(&w), "voice".to_string())], "{said}: the switch is in the record");
        assert!(w.state(&format!("{SID}.on")).exists(), "{said}: voice mode stays on");
    }
}

#[test]
fn a_sentence_about_the_work_is_not_a_switch() {
    for said in ["Keep the function short.", "Claude, can you elaborate?", "Compact mode."] {
        let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
        let w = quiet_world(&mock, "", &one_utterance());
        w.turn_on(SID);
        let out = w.stop("🔊 Done.");
        assert_eq!(out.code, 2, "{said}: it goes to Claude\n{}", w.log());
        assert!(out.stderr.contains(&format!("\n\n{}\n\n", said.trim_start_matches("Claude, "))) || out.stderr.contains(said), "{}", out.stderr);
        assert!(!w.state(&format!("{SID}.replies")).exists() && !out.stderr.contains(COMPACT_NOTE), "{said}");
    }
}

#[test]
fn while_claude_works_the_switch_needs_the_name_and_the_next_message_carries_it() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, short answers."), h("Claude, use Postgres.")]);
    let w = quiet_world(&mock, "", &two_utterances());
    w.turn_on(SID);
    let out = w.hook(event("PostToolUse", json!({ "tool_name": "Bash" })));
    assert_eq!(out.code, 2, "{}", w.log());
    assert_eq!(mode(&w), "compact");
    assert!(out.stderr.contains("\n\nuse Postgres.\n\n") && !out.stderr.contains("short answers"), "{}", out.stderr);
    assert!(out.stderr.trim_end().ends_with("until a note says standard replies are back."), "the note says so at its end: {}", out.stderr);
    // Without the name, while Claude works, it is room talk like any other sentence.
    let mock = Mock::start(vec![pcm(100)], vec![h("Short answers.")]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    let out = w.hook(event("PostToolUse", json!({ "tool_name": "Bash" })));
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{}", w.log());
    assert!(!w.state(&format!("{SID}.replies")).exists() && mock.spoken().is_empty(), "{:?}", mock.spoken());
}

#[test]
fn every_note_says_compact_while_it_is_on_and_the_first_after_it_says_standard_is_back() {
    let w = World::new(None, "", &[]);
    w.turn_on(SID);
    let first = typed(&w, "fix the bug");
    assert!(first.starts_with("🎙 Voice mode is on.") && !first.contains(COMPACT_NOTE) && !first.contains(STANDARD_NOTE), "standard is today's note: {first}");
    assert_eq!(w.run(&["switch", SID, "compact"], "").code, 0);
    for turn in ["what does it return?", "and the other one?"] {
        let note = typed(&w, turn);
        assert!(note.contains(COMPACT_NOTE) && note.contains("🔊"), "said on every turn while on: {note}");
        assert!(note.find(COMPACT_NOTE) > note.find("Speak as you go"), "after the usual note, which it narrows: {note}");
    }
    assert_eq!(w.run(&["url", &format!("parley://switch/{SID}/standard")], "").code, 0);
    let back = typed(&w, "now explain the design");
    assert!(back.contains(STANDARD_NOTE) && !back.contains(COMPACT_NOTE), "{back}");
    assert_eq!(typed(&w, "thanks"), first.replace("fix the bug", "thanks"), "once, then the note is as it always was");
    // The strip's switches, from where they came.
    assert_eq!(mode(&w), "standard");
    assert!(w.log().contains("replies are compact now (strip)") && w.log().contains("replies are standard now (strip)"), "{}", w.log());
    // Voice off clears the session's choice with everything else.
    assert_eq!(w.run(&["switch", SID, "compact"], "").code, 0);
    typed(&w, "one more");
    assert_eq!(w.run(&["switch", SID, "off"], "").code, 0);
    assert!(!w.state(&format!("{SID}.replies")).exists() && !w.state(&format!("{SID}.compacted")).exists());
}

#[test]
fn the_configured_default_applies_to_a_new_session_and_status_names_it() {
    let w = World::new(None, "replies = compact", &[]);
    w.turn_on(SID);
    assert!(typed(&w, "fix the bug").contains(COMPACT_NOTE));
    let status = w.run(&["status"], "").stdout;
    assert!(status.contains("replies      compact by default") && status.contains(&format!("{SID}  /work/proj  (compact replies)")), "{status}");
    // A session switched back keeps its own choice over the default.
    assert_eq!(w.run(&["switch", SID, "standard"], "").code, 0);
    assert!(typed(&w, "and now?").contains(STANDARD_NOTE));
    assert!(!typed(&w, "and then?").contains(COMPACT_NOTE));
    assert!(!w.run(&["status"], "").stdout.contains("(compact replies)"));
}

#[test]
fn in_compact_parleys_routine_narration_is_held_back_and_a_decision_is_still_said() {
    let step = |w: &World| {
        let e = event("PreToolUse", json!({ "tool_name": "Bash", "tool_input": { "command": "ls", "description": "Listing the files" } }));
        assert_eq!(w.hook(e).code, 0);
    };
    // The test worlds say every step (`detail = high`): in standard this one is said.
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "narrate_gap_s = 0", &[]);
    w.turn_on(SID);
    step(&w);
    assert_eq!(mock.spoken(), ["Listing the files."], "{}", w.log());
    // In compact it is held back, and a prompt that waits for the user is still said.
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "narrate_gap_s = 0\nreplies = compact", &[]);
    w.turn_on(SID);
    step(&w);
    assert!(mock.spoken().is_empty(), "{:?}", mock.spoken());
    assert!(w.log().contains("held back Step: score 35, needs 70 (by rule)"), "{}", w.log());
    let out = w.hook(event("Notification", json!({ "notification_type": "permission_prompt" })));
    assert_eq!(out.code, 0);
    assert_eq!(mock.spoken(), ["Claude needs your approval."]);
}
