//! What the user said that is on its way to Claude, shown in grey (pending.rs), and the
//! second look at a sentence said without the name on a closed floor (2.7.0).

mod common;
use common::*;
use serde_json::json;

fn pending(w: &World) -> Vec<String> {
    w.read(&format!("state/{SID}.pending"))
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| v["text"].as_str().unwrap_or("").to_string())
        .collect()
}

fn post_tool() -> serde_json::Value {
    json!({ "session_id": SID, "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": {}, "cwd": "/work/proj" })
}

/// The words arrive in the conversation, as Claude Code hands a hook's feedback back in.
fn arrives(w: &World, words: &str) {
    let prompt = format!("<task-notification>🎙 The user said by voice while you were working.\n\n{words}\n\n</task-notification>");
    w.hook(json!({ "session_id": SID, "hook_event_name": "UserPromptSubmit", "prompt": prompt, "cwd": "/work/proj" }));
}

#[test]
fn a_steer_said_while_claude_works_is_pending_until_it_arrives() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, use Postgres instead.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    let out = w.hook(post_tool());
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert_eq!(pending(&w), ["use Postgres instead."], "shown in grey until Claude has it");
    #[cfg(unix)]
    assert_eq!(mode(&w.state(&format!("{SID}.pending"))), 0o600);
    arrives(&w, "use Postgres instead.");
    assert!(pending(&w).is_empty() && !w.state(&format!("{SID}.pending")).exists(), "gone the moment it arrived");
}

#[test]
fn a_message_for_when_claude_is_done_stays_pending_through_the_turn_and_arrives_after_it() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, when you're done, update the changelog.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    let mut listener = w.spawn(&["hook"], &post_tool().to_string());
    wait_for("the message to be held", || pending(&w) == ["when you're done, update the changelog."]);
    // The turn ends: the reply is said, and the held message goes.
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "the listener that holds it wakes Claude, not the Stop hook");
    let code = exited_within(&mut listener, 10);
    assert_eq!(code, Some(2));
    assert_eq!(pending(&w), ["when you're done, update the changelog."], "still on its way until it arrives");
    arrives(&w, "when you're done, update the changelog.");
    assert!(pending(&w).is_empty());
}

#[test]
fn never_mind_drops_the_message_and_nothing_reaches_claude() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, when you're done, update the changelog."), h("Never mind.")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    let out = w.hook(post_tool());
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "nothing was delivered");
    assert!(pending(&w).is_empty() && !w.state(&format!("{SID}.pending")).exists());
    assert_eq!(mock.spoken().last().unwrap(), "Dropped.");
    let record = w.read(&format!("state/{SID}.record"));
    assert!(record.contains("\"dropped\"") && record.contains("update the changelog."), "the drop is in the record: {record}");
}

#[test]
fn nothing_pending_is_left_when_the_session_ends() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, when you're done, update the changelog.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    let mut listener = w.spawn(&["hook"], &post_tool().to_string());
    wait_for("the message to be held", || !pending(&w).is_empty());
    w.hook(json!({ "session_id": SID, "hook_event_name": "SessionEnd", "reason": "other" }));
    assert!(exited_within(&mut listener, 10).is_some());
    assert!(!w.state(&format!("{SID}.pending")).exists(), "nothing on disk after the session ended");
}

/// A closed floor: the reply window is one second, and the sentence comes later.
fn closed_floor(word: &str, said: &'static str) -> (Mock, World, Out) {
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = World::new(Some(&mock), "reply_window_s = 1", &audio(&[Quiet(2600), Talk(1000), Quiet(1500)])).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    w.fake_lane("ignore", &format!("case <closed> => 0 {word}"));
    w.turn_on(SID);
    let out = w.stop("🔊 Done. The migration ran.");
    (mock, w, out)
}

#[test]
fn a_question_on_a_closed_floor_reaches_claude_when_the_model_reads_it_as_for_claude() {
    let (_mock, w, out) = closed_floor("yes", "How is it going?");
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("\n\nHow is it going?\n\n"), "{}", out.stderr);
    let asked = w.read("lane.stdin");
    assert!(asked.contains("<closed>\\nHow is it going?\\n</closed>") && asked.contains("<minutes>0</minutes>"), "{asked}");
    w.run(&["off"], "");
}

#[test]
fn on_a_closed_floor_an_unsure_or_a_no_is_neither_delivered_nor_shown() {
    for word in ["no", "unsure"] {
        let (_mock, w, out) = closed_floor(word, "yeah and then she said the meeting moved");
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{word}");
        assert!(!w.state(&format!("{SID}.pending")).exists() && !w.state(&format!("{SID}.heldback")).exists(), "{word}: nothing shown");
        let record = w.read(&format!("state/{SID}.record"));
        assert!(record.contains("held back") && record.contains("a second look on a closed floor"), "{word}: kept with why: {record}");
        w.run(&["off"], "");
    }
}

#[test]
fn on_a_closed_floor_an_answer_that_is_not_a_verdict_is_no_answer_and_never_logged() {
    // "Yes" with more after it is not the one word asked for: not a yes, and its words,
    // which may echo the user's, stay out of the log.
    let (_mock, w, out) = closed_floor("Yes, they say the meeting moved", "yeah and then she said the meeting moved");
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "not delivered: {}", w.log());
    let record = w.read(&format!("state/{SID}.record"));
    assert!(record.contains("unsure, or no answer in time (a second look on a closed floor)"), "{record}");
    let log = w.log();
    assert!(log.contains("on a closed floor got a second look") && log.contains("no verdict"), "{log}");
    assert!(!log.contains("meeting"), "{log}");
    w.run(&["off"], "");
}
