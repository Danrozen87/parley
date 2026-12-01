//! End-to-end tests for Claude speaking as it goes: lines read aloud while the reply is
//! still being written (the MessageDisplay hook), narration and check-ins that need no
//! model, helper agents, and the answer that needs no name. Same rules as e2e.rs.

mod common;

use common::*;
use serde_json::{json, Value};
use std::time::Duration;

fn event(name: &str, extra: Value) -> Value {
    let mut e = json!({ "session_id": SID, "hook_event_name": name, "cwd": "/work/proj" });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e
}

/// Claude Code shows a piece of Claude's text: `delta`, number `index` of message `id`.
fn shown(w: &World, id: &str, index: u32, delta: &str, last: bool) -> Out {
    let out = w.hook(event("MessageDisplay", json!({ "message_id": id, "index": index, "final": last, "delta": delta })));
    assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (0, "", ""), "the text on screen is never changed or delayed");
    out
}

fn typed(w: &World) {
    assert_eq!(w.hook(event("UserPromptSubmit", json!({ "prompt": "and now the next thing" }))).code, 0);
}

fn flag(w: &World, kind: &str) -> bool {
    w.state(&format!("{SID}.{kind}")).exists()
}

fn quiet_world(mock: &Mock, config: &str, mic: &[u8]) -> World {
    World::new(Some(mock), &format!("heartbeat = off\n{config}"), mic)
}

// ───────────────────────── lines read aloud as they are written ─────────────────────────

#[test]
fn a_spoken_line_is_read_the_moment_it_is_written_and_not_again_when_the_turn_ends() {
    let mock = Mock::start(vec![pcm(100)], vec![h("yes please")]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    shown(&w, "m1", 0, "🔊 Fixed. It was a missing await. Shall I run the tests?\n\n", false);
    wait_for("the line", || mock.spoken() == ["Fixed. It was a missing await. Shall I run the tests?"]);
    assert!(flag(&w, "md"));
    let rest = shown(&w, "m1", 1, "I changed `src/auth/login.ts` so the token check is awaited.\n\n```ts\nawait check(token)\n```\n", true);
    assert!(rest.took < slow(Duration::from_millis(400)), "Claude's text waits for this hook: {:?}", rest.took);
    // The turn ends: nothing is left to say, so the go-ahead sound comes and the user answers.
    let reply = "🔊 Fixed. It was a missing await. Shall I run the tests?\n\nI changed `src/auth/login.ts` so the token check is awaited.";
    let out = w.stop(reply);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\nyes please\n\n"));
    assert_eq!(mock.spoken().len(), 1, "said once: {:?}", mock.spoken());
    assert!(!w.log().contains("missing await"));
}

#[test]
fn only_the_lines_meant_for_the_ear_are_read() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "", &[]);
    w.turn_on(SID);
    shown(&w, "m1", 0, "I'll look at the login test first.\n\n- 🔊 On it, starting with the **login** test.\n\nThen the `auth` module.\n", true);
    wait_for("the line", || mock.spoken().len() == 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(mock.spoken(), ["On it, starting with the login test."], "markup is not spoken, and neither is what was written for the screen");
    // A subagent's text is for Claude, not for the user.
    w.hook(event(
        "MessageDisplay",
        json!({ "message_id": "s1", "index": 0, "final": true, "delta": "🔊 Reporting back to the main agent.\n", "agent_id": "a1", "agent_type": "Explore" }),
    ));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(mock.spoken().len(), 1);
}

#[test]
fn a_line_that_arrives_in_pieces_is_read_whole_and_lines_keep_their_order() {
    let mock = Mock::start(vec![pcm(300)], vec![]);
    *mock.tts_delay.lock().unwrap() = Duration::from_millis(150);
    let w = quiet_world(&mock, "", &[]);
    w.turn_on(SID);
    shown(&w, "m1", 0, "🔊 First I will read the test, ", false);
    std::thread::sleep(Duration::from_millis(250));
    assert!(mock.spoken().is_empty(), "half a line is not a line");
    shown(&w, "m1", 1, "then the module.\n🔊 Second line.\n🔊 Third", false);
    shown(&w, "m1", 2, " line.", true);
    wait_for("three lines", || mock.spoken().len() == 3);
    assert_eq!(mock.spoken(), ["First I will read the test, then the module.", "Second line.", "Third line."], "one after the other, as written");
    assert!(!flag(&w, "part"), "nothing of the message is kept once it is complete");
    // A different message never inherits an unfinished line.
    shown(&w, "m2", 0, "🔊 An unfinished", false);
    shown(&w, "m3", 0, " stray tail.\n🔊 Fresh message.\n", true);
    wait_for("the fourth", || mock.spoken().len() == 4);
    assert_eq!(mock.spoken()[3], "Fresh message.");
}

#[test]
fn the_replys_last_line_reaches_two_hooks_at_once_and_is_said_once() {
    for round in 0..4 {
        let mock = Mock::start(vec![pcm(100)], vec![h("ok then")]);
        let w = quiet_world(&mock, "", &one_utterance());
        w.turn_on(SID);
        let reply = "🔊 All done, the suite passes.";
        let display = event("MessageDisplay", json!({ "message_id": "m9", "index": 0, "final": true, "delta": reply })).to_string();
        let (a, b) = (
            w.spawn(&["hook"], &display),
            w.spawn(&["hook"], &event("Stop", json!({ "last_assistant_message": reply, "stop_hook_active": false })).to_string()),
        );
        let (shown, stop) = (finish(a, 10), finish(b, 20));
        assert_eq!((shown.code, stop.code), (0, 2), "round {round}: {} {}", stop.stderr, w.log());
        assert_eq!(mock.spoken(), ["All done, the suite passes."], "round {round}");
        assert_eq!(mock.stt().len(), 1, "and the user was heard only after it");
    }
}

#[test]
fn the_same_words_in_the_next_turn_are_said_again() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "", &[]);
    w.turn_on(SID);
    shown(&w, "m1", 0, "🔊 Done.\n", true);
    shown(&w, "m1b", 0, "🔊 Done.\n", true);
    wait_for("the line", || mock.spoken().len() == 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(mock.spoken().len(), 1, "never the same thing twice in one turn");
    typed(&w);
    shown(&w, "m2", 0, "🔊 Done.\n", true);
    wait_for("the next turn's line", || mock.spoken().len() == 2);
}

#[test]
fn a_goodbye_read_as_it_was_written_ends_voice_mode_without_a_second_goodbye() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    let reply = "🔊 Okay, voice is off. Talk soon.\n🔇";
    shown(&w, "m1", 0, reply, true);
    assert_eq!(w.stop(reply).code, 0);
    assert_eq!(mock.spoken(), ["Okay, voice is off. Talk soon."]);
    assert!(!flag(&w, "on") && mock.stt().is_empty());
}

#[test]
fn where_claudes_text_is_shown_to_hooks_only_its_spoken_lines_are_narrated() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "narrate_tools = off", &[]);
    w.turn_on(SID);
    let note = json!({ "type": "assistant", "timestamp": now_iso(0), "message": { "content": [{ "type": "text", "text": "Now I will inspect the login module carefully." }] } });
    let path = transcript(&w, &[note]);
    let pre = || w.hook(event("PreToolUse", json!({ "tool_name": "Read", "tool_input": { "file_path": "/a/login.ts" }, "transcript_path": path })));
    shown(&w, "m1", 0, "Now I will inspect the login module carefully.\n", true);
    assert_eq!(pre().code, 0);
    std::thread::sleep(Duration::from_millis(400));
    assert!(mock.spoken().is_empty(), "written for the screen: {:?}", mock.spoken());
    // An older Claude Code never shows its text: the note's first sentence is read, as before.
    std::fs::remove_file(w.state(&format!("{SID}.md"))).unwrap();
    assert_eq!(pre().code, 0);
    assert_eq!(mock.spoken(), ["Now I will inspect the login module carefully."]);
}

// ───────────────────────── helper agents ─────────────────────────

#[test]
fn several_helpers_are_counted_out_and_counted_back() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "narrate_gap_s = 0", &[]);
    w.turn_on(SID);
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    let agent = |name: &str, id: &str, kind: &str| w.spawn(&["hook"], &event(name, json!({ "agent_id": id, "agent_type": kind })).to_string());
    let started: Vec<_> = ["a1", "a2", "a3"].iter().map(|id| agent("SubagentStart", id, "general-purpose")).collect();
    for child in started {
        assert_eq!(finish(child, 10).code, 0);
    }
    assert_eq!(mock.spoken(), ["3 helpers are working on it."], "a burst of starts is one sentence");
    // Claude Code's own little agents have no type and were never counted.
    assert_eq!(finish(agent("SubagentStop", "x9", ""), 10).code, 0);
    assert_eq!(mock.spoken().len(), 1);
    assert_eq!(finish(agent("SubagentStop", "a2", "general-purpose"), 10).code, 0);
    assert_eq!(finish(agent("SubagentStop", "a2", "general-purpose"), 10).code, 0);
    assert_eq!(finish(agent("SubagentStop", "a1", "general-purpose"), 10).code, 0);
    assert_eq!(finish(agent("SubagentStop", "a3", "general-purpose"), 10).code, 0);
    assert_eq!(
        mock.spoken(),
        ["3 helpers are working on it.", "One helper is done, 2 still going.", "One helper is done, 1 still going.", "The helpers are done."]
    );
}

#[test]
fn one_helper_is_announced_by_its_task_and_a_helpers_steps_are_narrated_more_sparingly() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "narrate_gap_s = 1", &[]);
    w.turn_on(SID);
    let call = |tool: &str, input: Value, extra: Value| {
        let mut e = event("PreToolUse", json!({ "tool_name": tool, "tool_input": input }));
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert_eq!(w.hook(e).code, 0);
    };
    call("Agent", json!({ "description": "Reviewing the diff for mistakes", "prompt": "long" }), json!({}));
    assert_eq!(mock.spoken(), ["Reviewing the diff for mistakes."], "Claude's own words for the task");
    let inside = json!({ "agent_id": "a1", "agent_type": "Explore" });
    std::thread::sleep(Duration::from_millis(1100));
    call("Bash", json!({ "command": "git diff", "description": "Showing the working tree diff" }), inside.clone());
    assert_eq!(mock.spoken().len(), 1, "one second later Claude's own step would be said; a helper's waits twice as long");
    std::thread::sleep(Duration::from_millis(1100));
    call("Bash", json!({ "command": "git diff", "description": "Showing the working tree diff" }), inside);
    assert_eq!(mock.spoken(), ["Reviewing the diff for mistakes.", "Showing the working tree diff."]);
    assert_eq!(finish(w.spawn(&["hook"], &event("SubagentStart", json!({ "agent_id": "a1", "agent_type": "Explore" })).to_string()), 10).code, 0);
    assert_eq!(mock.spoken().len(), 2, "a single helper needs no count");
    assert_eq!(w.read(&format!("state/{SID}.step")), "Reviewing the diff for mistakes", "the check-in speaks of Claude's step, not a helper's");
}

// ───────────────────────── the check-in, and no sound under the work ─────────────────────────

#[test]
fn by_default_there_is_no_sound_under_the_work_only_a_spoken_check_in() {
    let mock = Mock::start(vec![pcm(100)], vec![h("the login test is flaky, find out why")]);
    let w = World::new(Some(&mock), "heartbeat_after_s = 0.5\nheartbeat_every_s = 0.5\nheartbeat_say_every = 4", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    wait_for("the check-in", || mock.spoken().len() == 2);
    assert!(EARLY.contains(&mock.spoken()[1].as_str()), "{:?}", mock.spoken());
    wait_for("the log", || w.log().contains("check-in said, from the pool (early); checkin = fixed or no lane"));
    // Between check-ins, nothing at all is played.
    let size = w.played();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(w.played(), size, "no pulse and no loop");
    // Once Claude has named a step, the check-in says which.
    assert_eq!(
        w.hook(event("PreToolUse", json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test", "description": "Running the full test suite" } })))
            .code,
        0
    );
    wait_for("the step", || mock.spoken().iter().any(|s| s == "Still on it: Running the full test suite"));
    assert!(!w.log().contains("full test suite"));
}

#[test]
fn a_check_in_never_quotes_a_step_that_was_held_back() {
    // Found in real use: "Still on it: Run the board checks and take light and dark
    // screenshots". A step held back as routine came out through the check-in, where
    // Claude's sentence about its own work sounded like an instruction to the listener.
    let mock = Mock::start(vec![pcm(100)], vec![h("the login test is flaky, find out why")]);
    let config = "detail = normal\nnarrate_gap_s = 0\nheartbeat_after_s = 0.5\nheartbeat_every_s = 0.5\nheartbeat_say_every = 2";
    let w = World::new(Some(&mock), config, &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    wait_for("the first check-in", || mock.spoken().len() == 2);
    assert!(EARLY.contains(&mock.spoken()[1].as_str()), "{:?}", mock.spoken());
    // Its words were asked for; it is over only once it has been said. A step that comes
    // while another voice speaks is not weighed at all (live.rs, `narrate_tool`), and on a
    // slow machine the step below came in that moment and was never logged.
    wait_for("the first check-in to be over", || w.log().contains("check-in said"));
    // What the check-ins said from here on: lines from the pool, never the step.
    let check_ins = || {
        let size = w.played();
        wait_for("a check-in", || w.played() > size);
        std::thread::sleep(Duration::from_millis(2500)); // and at least one whole one after it
        checked_in(&w)
    };
    step(&w, "npm run check && npm run shots", "Run the board checks and take light and dark screenshots");
    assert!(w.log().contains("held back Step: score 35, needs 50"), "{}", w.log());
    assert!(!w.state(&format!("{SID}.step")).exists());
    let said = check_ins();
    assert!(said.iter().all(|l| ENGLISH.contains(&l.as_str())), "only the plain ones: {said:?}");
    // A step that was worth saying is named, and the routine one after it takes the name away again.
    step(&w, "git push --force origin main", "Force-pushing the branch");
    wait_for("the step, said and then named", || {
        let said = mock.spoken();
        said.iter().any(|s| s == "Force-pushing the branch.") && said.iter().any(|s| s == "Still on it: Force-pushing the branch")
    });
    step(&w, "git status", "Showing the state of the working tree");
    wait_for("the routine step to be weighed", || !w.state(&format!("{SID}.step")).exists());
    std::thread::sleep(Duration::from_millis(1500)); // a check-in that had already read the name
    let before = checked_in(&w).len();
    let said = check_ins();
    assert!(said[before..].iter().all(|l| ENGLISH.contains(&l.as_str())), "the plain ones again: {said:?}");
    assert_eq!(said.iter().filter(|l| l.contains("Force-pushing")).count(), 1, "a step is named once: {said:?}");
    assert!(!said.iter().any(|l| l.contains("board checks")));
}

/// The English pool of plain check-ins (src/checkin.rs): early, then the rest.
const EARLY: [&str; 3] = ["Still working on it.", "Still on it.", "Working on it, more soon."];
const ENGLISH: [&str; 9] = [
    "Still working on it.",
    "Still on it.",
    "Working on it, more soon.",
    "Still going, this one takes a bit longer.",
    "Still at it, working my way through.",
    "It's moving along.",
    "This is a longer one. Still on it.",
    "Still here and working through it.",
    "A big piece of work, this. Still going.",
];

/// Every check-in in the session's record, in order.
fn checked_in(w: &World) -> Vec<String> {
    w.read(&format!("state/{SID}.record"))
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|r| r["kind"] == "check-in")
        .map(|r| r["text"].as_str().unwrap_or("").to_string())
        .collect()
}

/// A world with the fast lane, in which the second model writes `line` for a check-in
/// after `secs`, and a record to keep what is said.
fn checkin_world(mock: &Mock, config: &str, secs: f64, line: &str) -> World {
    let w = World::new(Some(mock), &format!("detail = normal\n{config}"), &[]).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    w.fake_lane("ignore", &format!("case <checkin> => {secs} {line}"));
    w.turn_on(SID);
    // A record begins with a message: the user's words that started the work.
    let row = json!({ "id": "u1", "at": "2026-11-30T10:00:00.000Z", "role": "user", "via": "spoken", "text": "the login test is flaky, find out why", "route": "delivered" });
    std::fs::write(w.state(&format!("{SID}.record")), format!("{row}\n")).unwrap();
    w
}

fn end_turn(w: &World, mut companion: std::process::Child) {
    let _ = std::fs::remove_file(w.state(&format!("{SID}.work")));
    assert!(exited_within(&mut companion, 5).is_some(), "the companion ends with the turn");
    w.run(&["off"], "");
}

// ───────────────────────── check-ins written for their moment ─────────────────────────

#[test]
fn a_check_in_is_written_for_its_moment_and_two_in_one_turn_are_never_the_same() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let line = "Still digging into the login test, about a minute in.";
    let config = "heartbeat_after_s = 2\nheartbeat_every_s = 1\nheartbeat_say_every = 1";
    let w = checkin_world(&mock, config, 0.0, line);
    let companion = w.companion_for(SID, "the login test is flaky, find out why", "en", Duration::ZERO);
    wait_for("two check-ins", || checked_in(&w).len() >= 2);
    let said = checked_in(&w);
    assert_eq!(said[0], line, "the model's own line, said and kept: {}", w.log());
    assert_eq!(mock.spoken()[0], line);
    assert_ne!(said[1], said[0], "the model wrote the same again, so the pool spoke instead");
    assert!(ENGLISH.contains(&said[1].as_str()), "{said:?}");
    wait_for("the log", || w.log().contains("check-in said, from the pool (early); the model's line was not fit to say"));
    let log = w.log();
    assert!(log.contains("check-in said, written by the model in"), "{log}");
    assert!(!log.contains("login test"), "the log never has the words");
    // What the model was given: what was asked for, how long it has been, what was said already.
    let asked = w.read("lane.stdin");
    let first = asked.lines().find(|l| l.contains("<checkin>")).unwrap_or_default();
    assert!(first.contains("<request>\\nthe login test is flaky, find out why\\n</request>") && first.contains("<said_already>\\n(none)"), "{asked}");
    assert!(asked.lines().filter(|l| l.contains("<checkin>")).nth(1).is_some_and(|l| l.contains(&format!("<said_already>\\n{line}"))), "{asked}");
    end_turn(&w, companion);
}

#[test]
fn a_slow_model_does_not_make_a_check_in_late() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = checkin_world(&mock, "heartbeat_after_s = 2.5\nheartbeat_every_s = 30\nheartbeat_say_every = 1", 6.0, "Too late to matter.");
    let started = std::time::Instant::now();
    let companion = w.companion_for(SID, "the login test is flaky, find out why", "en", Duration::ZERO);
    let at = when("the check-in", || !mock.tts().is_empty());
    let late = at.duration_since(started);
    println!("TIMING check-in with a slow model: spoken {} ms after the user's words, due at 2500", late.as_millis());
    // Due at 2500 ms, 250 ms of patience for the model, and room for a loaded test machine.
    assert!(late < Duration::from_millis(2500 + 250 + 1500), "it came {late:?} after the words");
    assert!(EARLY.contains(&mock.spoken()[0].as_str()), "{:?}", mock.spoken());
    wait_for("the log", || w.log().contains("from the pool (early); the model's line was not in hand in time"));
    end_turn(&w, companion);
}

#[test]
fn a_line_from_the_model_with_a_path_code_or_a_question_is_not_said() {
    for wrote in ["Still editing src/auth/login.ts for you.", "Still running `cargo test` here.", "Still on the tests, should I keep going?"] {
        let mock = Mock::start(vec![pcm(100)], vec![]);
        let w = checkin_world(&mock, "heartbeat_after_s = 1.5\nheartbeat_every_s = 30\nheartbeat_say_every = 1", 0.0, wrote);
        let companion = w.companion_for(SID, "the login test is flaky, find out why", "en", Duration::ZERO);
        wait_for("the check-in", || checked_in(&w).len() == 1);
        assert!(EARLY.contains(&checked_in(&w)[0].as_str()), "{wrote}: {:?}", checked_in(&w));
        wait_for("the log", || w.log().contains("the model's line was not fit to say"));
        end_turn(&w, companion);
    }
}

#[test]
fn the_plain_check_in_follows_how_long_the_work_has_run_in_the_users_language() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = checkin_world(&mock, "checkin = fixed\nheartbeat_after_s = 0.5\nheartbeat_every_s = 30\nheartbeat_say_every = 1", 0.0, "unused");
    // The words were heard three minutes ago: it has been a long one.
    let companion = w.companion_for(SID, "testet är instabilt, ta reda på varför", "sv", Duration::from_secs(180));
    wait_for("the check-in", || checked_in(&w).len() == 1);
    let long = ["Det här är ett längre pass. Jag är kvar.", "Jobbar vidare, det är en större bit.", "Fortfarande här och igång."];
    assert!(long.contains(&checked_in(&w)[0].as_str()), "{:?}", checked_in(&w));
    wait_for("the log", || w.log().contains("from the pool (long); checkin = fixed or no lane"));
    assert!(!w.read("lane.stdin").contains("<checkin>"), "checkin = fixed asks no model");
    end_turn(&w, companion);
    // A minute in: a while.
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = checkin_world(&mock, "checkin = fixed\nheartbeat_after_s = 0.5\nheartbeat_every_s = 30\nheartbeat_say_every = 1", 0.0, "unused");
    let companion = w.companion_for(SID, "the login test is flaky", "en", Duration::from_secs(60));
    wait_for("the check-in", || checked_in(&w).len() == 1);
    assert!(ENGLISH[3..6].contains(&checked_in(&w)[0].as_str()), "{:?}", checked_in(&w));
    end_turn(&w, companion);
}

// ───────────────────────── an answer needs no name ─────────────────────────

#[test]
fn right_after_claude_has_spoken_an_answer_needs_no_name() {
    let said = "also check the session timeout";
    let work = |floor: bool| {
        let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
        let w = quiet_world(&mock, "", &one_utterance());
        w.turn_on(SID);
        if floor {
            touch(&w.state(&format!("{SID}.floor"))).unwrap();
        }
        let out = w.hook(event("PostToolUse", json!({ "tool_name": "Bash" })));
        (out, w.log())
    };
    let (out, log) = work(false);
    assert_eq!(out.code, 0, "while Claude works, a sentence without its name is not for it");
    assert!(log.contains("ignored speech that was not addressed to Claude"));
    let (out, _) = work(true);
    assert_eq!(out.code, 2, "but one of Claude's lines was just read aloud: this is the answer to it");
    assert!(out.stderr.contains(&format!("\n\n{said}\n\n")) && out.stderr.contains("while you were working"), "{}", out.stderr);
    // The moment passes.
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = quiet_world(&mock, "follow_up_s = 0", &one_utterance());
    w.turn_on(SID);
    touch(&w.state(&format!("{SID}.floor"))).unwrap();
    assert_eq!(w.hook(event("PostToolUse", json!({ "tool_name": "Bash" }))).code, 0, "follow_up_s = 0: the name is always needed");
}

// ───────────────────────── the fast lane: a second look at a sentence without the name ─────────────────────────

/// A headless `claude` kept warm: every line it is given gets `word` for an answer.
fn fake_lane(w: &World, word: &str) {
    w.fake_lane(word, "");
}

fn lane_world(mock: &Mock, word: &str, mic: &[u8]) -> World {
    let w = quiet_world(mock, "", mic).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    fake_lane(&w, word);
    w.turn_on(SID);
    w
}

/// Two seconds for the lane to come up, then one sentence.
fn after_a_moment() -> Vec<u8> {
    audio(&[Quiet(2000), Talk(1200), Quiet(2500)])
}

#[test]
fn a_sound_check_is_answered_in_the_small_models_words_when_they_are_usable() {
    // What the model wrote, and whether it is said or the fixed phrase is.
    for (wrote, spoken) in [
        ("Högt och tydligt, jag hör dig.", "Högt och tydligt, jag hör dig."),
        ("Yes, I can hear you. What would you like to do?", "Yes, I hear you."),
        ("", "Yes, I hear you."),
    ] {
        let mock = Mock::start(vec![pcm(100)], vec![h("Hallå, hör du mig?"), h("run the tests again")]);
        let mic = audio(&[Quiet(2000), Talk(900), Quiet(2600), Talk(900), Quiet(2600)]);
        let w = lane_world(&mock, wrote, &mic);
        let out = w.stop("🔊 Done.");
        assert_eq!(out.code, 2, "{} {}", out.stderr, w.log());
        assert_eq!(mock.spoken(), ["Done.", spoken], "{wrote}");
        assert!(out.stderr.contains("\n\nrun the tests again\n\n") && !out.stderr.contains("Hallå"), "{}", out.stderr);
        // The question went to the second model, with the session's language beside it, and nothing of it to the log.
        let asked = w.read("lane.stdin");
        assert!(asked.contains("<language>\\nEnglish\\n</language>\\n<check>\\nHallå, hör du mig?\\n</check>"), "{asked}");
        assert!(w.log().contains("a sound check was answered") && !w.log().contains("Hallå"), "{}", w.log());
        w.run(&["off"], "");
    }
}

#[test]
fn while_claude_works_a_sentence_without_the_name_reaches_it_when_it_was_meant_for_it() {
    let said = "also check the session timeout";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = lane_world(&mock, "steer", &after_a_moment());
    let path = transcript(&w, &[json!({ "type": "user", "message": { "content": "Fix the flaky login test." } })]);
    let out = w.hook(event("PostToolUse", json!({ "tool_name": "Bash", "transcript_path": path })));
    assert_eq!(out.code, 2, "{} {}", out.stderr, w.log());
    assert!(out.stderr.contains(&format!("\n\n{said}\n\n")) && out.stderr.contains("while you were working"), "{}", out.stderr);
    wait_for("the same receipt as with the name", || mock.spoken() == ["Passing that on now."]);
    // What the small model was given: the recent session and the one sentence, on stdin.
    let asked = w.read("lane.stdin");
    assert!(asked.contains("Fix the flaky login test.") && asked.contains(&format!("<heard>\\n{said}\\n</heard>")), "{asked}");
    let args = w.read("lane.args");
    assert!(args.contains("--tools  --system-prompt") && args.contains("--no-session-persistence") && args.contains("--input-format stream-json"), "{args}");
    assert!(!args.contains(said) && w.read("lane.env").is_empty(), "the sentence is never on a command line, and the model is no child of this session");
    assert!(w.log().contains("a sentence without the name got a second look") && !w.log().contains("session timeout"), "{}", w.log());
    // The lane lives as long as voice mode does, and not a moment longer.
    assert!(flag(&w, "lane"));
    w.run(&["off"], "");
    wait_for("the lane to end with voice mode", || !flag(&w, "lane"));
}

#[test]
fn what_was_not_meant_for_claude_stays_in_the_room() {
    let mock = Mock::start(vec![pcm(100)], vec![h("are you coming to dinner on friday")]);
    let w = lane_world(&mock, "ignore", &after_a_moment());
    let out = w.hook(event("PostToolUse", json!({ "tool_name": "Bash" })));
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert!(mock.spoken().is_empty() && w.log().contains("second look") && w.log().contains("not for Claude"), "{}", w.log());
    // One or two words are never asked about: a "stop" from a television must not reach Claude.
    let mock = Mock::start(vec![pcm(100)], vec![h("Stop.")]);
    let w = lane_world(&mock, "steer", &after_a_moment());
    assert_eq!(w.hook(event("PostToolUse", json!({ "tool_name": "Bash" }))).code, 0);
    // (The lane warms each model with a made-up question of its own when it starts.)
    assert!(!w.read("lane.stdin").contains("Stop") && !flag(&w, "halt"), "{}", w.log());
}

#[test]
fn a_lane_that_is_slow_or_absent_changes_nothing() {
    // The model never answers: the sentence is dropped once the budget is spent.
    let mock = Mock::start(vec![pcm(100)], vec![h("also check the session timeout")]);
    let w = quiet_world(&mock, "lane_budget_ms = 300", &after_a_moment()).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    w.fake("claude", "sleep 30");
    w.turn_on(SID);
    let out = w.hook(event("PostToolUse", json!({ "tool_name": "Bash" })));
    assert_eq!(out.code, 0);
    assert!(w.log().contains("no answer in time"), "{}", w.log());
    // `wake = work`: no lane is started and no sentence leaves the Mac for a second look.
    let mock = Mock::start(vec![pcm(100)], vec![h("also check the session timeout")]);
    let w = quiet_world(&mock, "", &after_a_moment()).unset("PARLEY_FAST");
    fake_lane(&w, "steer");
    w.turn_on(SID);
    assert_eq!(w.hook(event("PostToolUse", json!({ "tool_name": "Bash" }))).code, 0);
    assert!(w.read("lane.args").is_empty() && w.log().contains("ignored speech that was not addressed to Claude"));
}

// ───────────────────────── what is worth saying: the score, the grey zone, and mute ─────────────────────────

fn step(w: &World, command: &str, description: &str) {
    let e = event("PreToolUse", json!({ "tool_name": "Bash", "tool_input": { "command": command, "description": description } }));
    assert_eq!(w.hook(e).code, 0);
}

#[test]
fn by_default_a_routine_step_is_not_announced_and_one_that_is_hard_to_undo_is() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "detail = normal\nnarrate_gap_s = 0", &[]);
    w.turn_on(SID);
    step(&w, "parley log | tail", "Showing the recent log lines");
    assert!(mock.spoken().is_empty(), "{:?}", mock.spoken());
    assert!(w.log().contains("held back Step: score 35, needs 50 (a grey case, and no model to ask)") && !w.log().contains("recent log"), "{}", w.log());
    assert!(!w.state(&format!("{SID}.step")).exists(), "what was not worth saying is not for a check-in to say either");
    step(&w, "git push --force origin main", "Force-pushing the branch");
    assert_eq!(mock.spoken(), ["Force-pushing the branch."]);
    assert!(w.log().contains("said Step: score 65, needs 50 (by rule)"), "{}", w.log());
    assert_eq!(w.read(&format!("state/{SID}.step")), "Force-pushing the branch", "a check-in can name the step that was said");
    // The routine step that follows it takes it away again: an older step is not quoted either.
    step(&w, "parley log | tail", "Showing the recent log lines");
    assert!(!w.state(&format!("{SID}.step")).exists());
    // `detail = low`: not even that, and no check-in. Decisions and Claude's own lines only.
    let mock = Mock::start(vec![pcm(100)], vec![h("the login test is flaky, find out why")]);
    let w =
        World::new(Some(&mock), "detail = low\nnarrate_gap_s = 0\nheartbeat_after_s = 0.4\nheartbeat_every_s = 0.4\nheartbeat_say_every = 1", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    wait_for("the check-in to be weighed", || w.log().contains("held back CheckIn: score 50, needs 70 (by rule)"));
    step(&w, "git push --force origin main", "Force-pushing the branch");
    assert_eq!(mock.spoken().len(), 1, "only the reply itself: {:?}", mock.spoken());
    shown(&w, "m1", 0, "🔊 I am pushing now.\n", true);
    wait_for("Claude's own line", || mock.spoken().len() == 2);
}

#[test]
fn a_grey_step_is_judged_by_the_small_model() {
    for (word, said) in [("say", true), ("skip", false)] {
        let mock = Mock::start(vec![pcm(100)], vec![]);
        let w = quiet_world(&mock, "detail = normal\nnarrate_gap_s = 0", &[]).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
        // Claude's words for the step are an order, so the lane also puts them as under way.
        w.fake_lane(word, "case <narrate> => 0 Publishing the package now.");
        w.turn_on(SID);
        let path = transcript(&w, &[json!({ "type": "user", "message": { "content": "Ship the release." } })]);
        // The first grey step finds no model running, is held back, and starts one.
        step(&w, "ls", "Listing the files");
        wait_for("the lane", || flag(&w, "lane") && w.read("lane.args").matches("--system-prompt").count() == 2);
        std::thread::sleep(Duration::from_millis(300));
        let e = event(
            "PreToolUse",
            json!({ "tool_name": "Bash", "transcript_path": path, "tool_input": { "command": "npm publish", "description": "Publish the package" } }),
        );
        assert_eq!(w.hook(e).code, 0);
        assert_eq!(mock.spoken(), if said { vec!["Publishing the package now."] } else { vec![] }, "{}", w.log());
        let asked = w.read("lane.stdin");
        assert!(asked.contains("<step>\\nPublish the package\\n</step>") && asked.contains("Ship the release."), "{asked}");
        assert_eq!(asked.contains("<narrate>\\nrun a command: Publish the package\\n</narrate>"), said, "{asked}");
        assert!(!w.state(&format!("{SID}.step")).exists(), "an order is never quoted by a check-in");
        assert!(
            w.log().contains(&format!("{} Step: score 35, needs 50 (a grey case, judged by the model)", if said { "said" } else { "held back" })),
            "{}",
            w.log()
        );
        w.run(&["off"], "");
    }
}

#[test]
fn be_quiet_or_mic_off_without_the_name_on_the_open_floor_is_asked_back_first() {
    // Said to someone else in the room: asked, and with no yes nothing changes.
    for (said, asked, flagged) in
        [("Be quiet.", "Mute my voice?", "mute"), ("Ljud av!", "Mute my voice?", "mute"), ("Mic off.", "Switch the microphone off?", "deaf")]
    {
        let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
        let w = quiet_world(&mock, "", &audio(&[Quiet(300), Talk(700), Quiet(8500)])).unset("PARLEY_FAST");
        w.turn_on(SID);
        assert_eq!(w.stop("🔊 Done.").code, 0);
        assert_eq!(mock.spoken(), ["Done.", asked], "{said}");
        assert!(!flag(&w, flagged), "{said}: nothing switched without a yes");
    }
    // A yes does it; by name it is done at once.
    let mock = Mock::start(vec![pcm(100)], vec![h("be quiet"), h("yes")]);
    let w = quiet_world(&mock, "", &audio(&[Quiet(300), Talk(700), Quiet(1500), Talk(500), Quiet(2500)]));
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 0);
    assert!(flag(&w, "mute"), "{}", w.log());
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, be quiet.")]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 0);
    assert!(flag(&w, "mute") && mock.spoken() == ["Done."], "by name: at once, nothing asked");
}

#[test]
fn with_the_microphone_off_what_is_said_gets_no_sound_in_reply() {
    // The same turn twice with the microphone off: once with a sentence said, once in silence.
    // The speaker gets the same sound both times: the reply, and no "got it" for the sentence.
    let played = |mic: &[u8], heard: Vec<(u16, &'static str)>| {
        let mock = Mock::start(vec![pcm(100)], heard);
        let w = quiet_world(&mock, "", mic);
        w.turn_on(SID);
        std::fs::write(w.state(&format!("{SID}.deaf")), "").unwrap();
        assert_eq!(w.stop("🔊 Done.").code, 0, "{}", w.log());
        (w.played(), w.log())
    };
    let (spoken_to, log) = played(&audio(&[Quiet(300), Talk(900), Quiet(2500)]), vec![h("book the tickets today")]);
    assert!(log.contains("with the microphone switched off: dropped"), "{log}");
    let (silence, _) = played(&audio(&[Quiet(3700)]), vec![]);
    assert_eq!(spoken_to, silence, "a sentence said with the microphone off got a sound");
}

#[test]
fn mic_off_keeps_the_users_words_from_claude_until_mic_on() {
    // "Claude, mic off", a sentence that must not get through (even by name), "mic on", and one that must.
    let mic = audio(&[Quiet(300), Talk(700), Quiet(1500), Talk(900), Quiet(1500), Talk(700), Quiet(1500), Talk(900), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, mic off."), h("Claude, book the tickets today"), h("Mic on."), h("run the tests again")]);
    let w = quiet_world(&mock, "", &mic);
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{} {}", out.stderr, w.log());
    assert!(out.stderr.contains("\n\nrun the tests again\n\n") && !out.stderr.contains("tickets"), "{}", out.stderr);
    let log = w.log();
    assert!(
        log.contains("the microphone is off at the user's word")
            && log.contains("with the microphone switched off: dropped")
            && log.contains("the microphone is on again"),
        "{log}"
    );
    assert!(!flag(&w, "deaf"));
    // With the microphone off a prompt is not asked aloud: the dialog on screen is the way.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, mic off.")]);
    let w = quiet_world(&mock, "", &audio(&[Quiet(300), Talk(700), Quiet(2500)]));
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 0);
    assert!(flag(&w, "deaf"));
    let prompt =
        event("PermissionRequest", json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test", "description": "Run the full test suite" } }));
    let out = w.run(&["hook", "ask"], &prompt.to_string());
    assert_eq!((out.code, out.stdout.as_str()), (0, ""));
    assert_eq!(mock.spoken(), ["Done."], "{}", w.log());
}

#[test]
fn mute_silences_claudes_voice_and_leaves_the_users_alone() {
    // "Claude, mute", then a sentence on the still open floor: it reaches Claude.
    let mic = audio(&[Quiet(300), Talk(700), Quiet(1500), Talk(900), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, mute."), h("run the tests again")]);
    let w = quiet_world(&mock, "narrate_gap_s = 0", &mic);
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{} {}", out.stderr, w.log());
    assert!(out.stderr.contains("\n\nrun the tests again\n\n"), "{}", out.stderr);
    assert!(flag(&w, "mute") && w.log().contains("muted at the user's word"));
    wait_for("the receipt to be weighed or skipped", || true);
    let before = mock.spoken().len();
    // Muted: no step, no line of Claude's own, no reply at the end of the turn.
    step(&w, "git push --force origin main", "Force-pushing the branch");
    shown(&w, "m1", 0, "🔊 I am pushing now.\n", true);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(mock.spoken().len(), before, "{:?} {}", mock.spoken(), w.log());
    // "Unmute" brings the voice back.
    let mock2 = Mock::start(vec![pcm(100)], vec![h("Claude, unmute.")]);
    let w2 = quiet_world(&mock2, "", &audio(&[Quiet(300), Talk(700), Quiet(2500)]));
    w2.turn_on(SID);
    std::fs::write(w2.state(&format!("{SID}.mute")), "").unwrap();
    assert_eq!(w2.stop("🔊 All pushed.").code, 0);
    assert!(mock2.spoken().is_empty() && !flag(&w2, "mute") && w2.log().contains("unmuted at the user's word"), "{:?} {}", mock2.spoken(), w2.log());
    shown(&w2, "m2", 0, "🔊 Welcome back.\n", true);
    wait_for("the voice", || mock2.spoken() == ["Welcome back."]);
}

#[test]
fn the_level_of_what_is_heard_is_published_for_the_strip_and_nothing_of_the_sound() {
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests again")]);
    let w = quiet_world(&mock, "", &one_utterance()).unset("PARLEY_FAST");
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    let level = w.read("state/level");
    let parts: Vec<&str> = level.split(' ').collect();
    assert!(parts.len() == 3 && matches!(parts[0], "i" | "o") && parts[1].parse::<u8>().is_ok_and(|n| n <= 8) && parts[2].parse::<u64>().is_ok(), "{level}");
    // `parley switch` is what the strip's labels do: the same flags a spoken word sets.
    w.turn_on(SID);
    assert_eq!(w.run(&["switch", SID, "mute"], "").code, 0);
    assert_eq!(w.run(&["switch", SID, "mic-off"], "").code, 0);
    assert!(flag(&w, "mute") && flag(&w, "deaf"));
    assert_eq!(w.run(&["switch", SID, "unmute"], "").code, 0);
    assert_eq!(w.run(&["switch", SID, "mic-on"], "").code, 0);
    assert!(!flag(&w, "mute") && !flag(&w, "deaf") && flag(&w, "on"));
    assert_eq!(w.run(&["switch", SID, "launch-missiles"], "").code, 1);
    assert_eq!(w.run(&["switch", SID, "off"], "").code, 0);
    assert!(!flag(&w, "on"));
}

// ───────────────────────── the user's words as a message of their own ─────────────────────────

/// Stands in for the control strip: marks that it is here, and takes what the listener
/// leaves in the inbox (or only marks, when `takes` is false).
fn strip(w: &World, takes: bool) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let (mark, inbox, taken) = (w.state(&format!("{SID}.strip")), w.state(&format!("{SID}.inbox")), w.state(&format!("{SID}.taken")));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = stop.clone();
    std::thread::spawn(move || {
        while !done.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = touch(&mark);
            if takes {
                if let Some((id, _)) = std::fs::read_to_string(&inbox).ok().as_deref().and_then(|s| s.split_once('\n')) {
                    let _ = std::fs::write(&taken, id);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    stop
}

#[test]
fn with_the_strip_running_the_users_turn_is_a_message_of_its_own() {
    let said = "run the tests again";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    let here = strip(&w, true);
    let out = w.stop("🔊 Done.");
    here.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "nothing is pushed in as hook feedback: {}", w.log());
    assert_eq!(w.read(&format!("state/{SID}.inbox")).split_once('\n').map(|(_, t)| t.trim().to_string()), Some(said.to_string()));
    assert!(w.log().contains("went to Claude as a message of their own") && !w.log().contains(said), "{}", w.log());
    // The prompt the strip submits is known for what it is: the user speaking.
    let prompt = w.hook(event("UserPromptSubmit", json!({ "prompt": said })));
    assert!(prompt.stdout.contains("The user said this by voice") && prompt.stdout.contains("Speech-to-text can mishear"), "{}", prompt.stdout);
    assert!(!flag(&w, "inbox"), "and it is taken once");
    let typed = w.hook(event("UserPromptSubmit", json!({ "prompt": said })));
    assert!(typed.stdout.contains("Voice mode is on") && !typed.stdout.contains("said this by voice"), "the same words typed are typed: {}", typed.stdout);
}

#[test]
fn a_strip_that_does_not_take_the_words_changes_nothing() {
    let said = "run the tests again";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    let here = strip(&w, false);
    let out = w.stop("🔊 Done.");
    here.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains(&format!("\n\n{said}\n\n")) && w.log().contains("did not take the user's words in time"), "{}", w.log());
    assert!(!flag(&w, "inbox"), "what was not taken does not lie about for a later prompt to match");
}

// ───────────────────────── 2.5.1: a headset that has gone to sleep ─────────────────────────

/// The samples that reached the speaker file, from byte `from` on.
fn samples(w: &World, from: usize) -> Vec<i16> {
    let bytes = std::fs::read(w.dir.join("speaker.raw")).unwrap_or_default();
    bytes[from.min(bytes.len())..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect()
}

#[test]
fn an_output_that_slept_or_changed_is_woken_with_near_silence_and_the_strip_sees_the_voice() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "", &[]);
    let voice = 100 * 48; // 100 ms at 24 kHz, 16-bit
    let lead = 350 * 48; // the lead-in
    let say = |w: &World| assert_eq!(w.run(&["say", "hello"], "").code, 0, "{}", w.log());
    // Played a moment ago on this output (the harness says so): the voice and nothing else.
    say(&w);
    assert_eq!(w.played(), voice as u64);
    let level = std::fs::read_to_string(w.state("level")).unwrap();
    let (way, bars) = level.split_once(' ').unwrap();
    assert!(way == "o" && bars.split(' ').next().unwrap().parse::<u32>().unwrap() > 0, "the strip's bars show the voice: {level}");
    // Six minutes of silence: a lead-in first, too quiet to hear and not digital silence.
    age(&w.state("output"), 6 * 60);
    say(&w);
    assert_eq!(w.played(), (2 * voice + lead) as u64);
    let woke = samples(&w, voice);
    assert!(woke[..lead / 2].iter().all(|s| s.abs() <= 20) && woke[..lead / 2].iter().any(|s| *s != 0), "near silence, not silence");
    let after: Vec<i16> = woke[lead / 2..].to_vec();
    assert!(after.iter().filter(|s| (**s - 0x1010).abs() <= 1).count() >= after.len() - 4, "then the voice: {:?}", &after[..8]);
    assert!(w.log().contains("idle for a long while, or new: 350 ms of near silence first"), "{}", w.log());
    // Straight after: awake, no lead-in.
    let before = w.played();
    say(&w);
    assert_eq!(w.played(), before + voice as u64);
    // Another output since the last sound: woken again. Nothing known: likewise.
    std::fs::write(w.state("output"), "MacBook Pro Speakers").unwrap();
    let before = w.played();
    say(&w);
    assert_eq!(w.played(), before + (voice + lead) as u64);
    std::fs::remove_file(w.state("output")).unwrap();
    let before = w.played();
    say(&w);
    assert_eq!(w.played(), before + (voice + lead) as u64);
    // `parley status` names the output, and when it last played.
    let status = w.run(&["status"], "").stdout;
    let line = status.lines().find(|l| l.starts_with("speaker")).unwrap_or_else(|| panic!("{status}"));
    assert!(line.contains(&format!("file {}", w.dir.join("speaker.raw").display())) && line.contains("last sound") && line.ends_with(" s ago"), "{line}");
}
