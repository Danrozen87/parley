//! End-to-end tests for what 1.2 added: sorting what is said while Claude works (steer,
//! queue, stop, the side question), the receipts and their undo window, the listening tick,
//! the voice-off line, and follow in VS Code. Same rules as e2e.rs: the real binary, driven
//! as Claude Code drives it, and nothing real behind it.

mod common;

use common::*;
use serde_json::{json, Value};
use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

fn event(name: &str, extra: Value) -> String {
    let mut e = json!({ "session_id": SID, "hook_event_name": name, "cwd": "/work/proj" });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e.to_string()
}

/// Claude is working: the PostToolUse listener, left running.
fn working(w: &World, extra: Value) -> Child {
    w.spawn(&["hook"], &event("PostToolUse", extra))
}

/// The same, waited for.
fn work(w: &World) -> Out {
    finish(working(w, json!({ "tool_name": "Bash" })), 30)
}

/// The synchronous guard before a tool call: what it prints decides whether the call runs.
fn guard(w: &World, tool: &str) -> Option<String> {
    let out = w.run(&["hook", "guard"], &event("PreToolUse", json!({ "tool_name": tool })));
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    if out.stdout.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert!(v.get("continue").is_none(), "the turn must end by itself, so that the Stop hook still fires");
    Some(v["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_string())
}

/// `n` utterances, far enough apart to be separate.
fn utterances(n: usize) -> Vec<u8> {
    let mut segs = vec![Quiet(400)];
    for _ in 0..n {
        segs.extend([Talk(1000), Quiet(1500)]);
    }
    audio(&segs)
}

/// Every file in the world but the session's record, for "these words were never written
/// down" anywhere else. What the record keeps, and that `record = off` keeps nothing, are
/// tested on their own (e2e.rs, record.rs).
fn written_anywhere(w: &World, words: &str) -> Option<String> {
    let mut dirs = vec![w.dir.clone()];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            // The record, and what is on its way to Claude and shown in the strip (pending.rs).
            if e.path() == w.state(&format!("{SID}.record")) || e.path() == w.state(&format!("{SID}.pending")) {
                continue;
            } else if e.path().is_dir() {
                dirs.push(e.path());
            } else if std::fs::read(e.path()).is_ok_and(|b| find(&b, words.as_bytes()).is_some()) {
                return Some(e.path().display().to_string());
            }
        }
    }
    None
}

// ───────────────────────── steer, queue, stop ─────────────────────────

#[test]
fn a_message_for_later_is_held_in_memory_and_delivered_when_the_turn_ends() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, when you're done, run the full suite.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let listener = working(&w, json!({}));
    wait_for("the receipt", || mock.spoken() == ["Queued for after this."]);
    wait_for("the marker", || flag(&w, "held"));
    assert_eq!(written_anywhere(&w, "full suite"), None, "a held message lives in memory, and in the strip's private list of what is on its way");
    assert!(w.read(&format!("state/{SID}.pending")).contains("when you're done, run the full suite."));
    #[cfg(unix)]
    assert_eq!(mode(&w.state(&format!("{SID}.pending"))), 0o600);
    // The record's row may land a moment after the marker on a busy machine.
    wait_for("the row in the record", || {
        w.read(&format!("state/{SID}.record"))
            .contains(r#""role":"user","via":"spoken","text":"Claude, when you're done, run the full suite.","route":"queued""#)
    });
    assert_eq!(std::fs::read_to_string(w.state(&format!("{SID}.held"))).unwrap(), listener.id().to_string(), "the marker says who holds it, not what");

    // The turn ends. The Stop hook reads the reply aloud, then stands back: the listener
    // that holds the message is the one that wakes Claude.
    let stop = w.stop(REPLY);
    assert_eq!((stop.code, stop.stderr.as_str(), stop.stdout.as_str()), (0, "", ""), "the Stop hook itself does not wake Claude");
    let out = finish(listener, 10);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(
        out.stderr.starts_with("🎙 The user said by voice while you were working, and asked for it to be handled once that work was done"),
        "{}",
        out.stderr
    );
    assert!(out.stderr.contains("\n\nwhen you're done, run the full suite.\n\n") && out.stderr.contains("🔊"), "{}", out.stderr);
    assert_eq!(mock.spoken(), ["Queued for after this.", SPOKEN_REPLY], "the reply was heard before the next turn began");
    assert_eq!(mock.stt().len(), 1, "the Stop hook did not start listening: Claude is about to work");
    assert!(!flag(&w, "held") && !flag(&w, "deliver") && flag(&w, "work"));
    assert!(!w.log().contains("full suite"));
}

#[test]
fn now_moves_a_queued_message_forward_and_cancel_drops_it() {
    // "No, now": the held message becomes a steer, and travels at once.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, after this, update the changelog"), h("No, now.")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(
        out.stderr.contains("while you were working (adjust course now") && out.stderr.contains("\n\nafter this, update the changelog\n\n"),
        "{}",
        out.stderr
    );
    wait_for("both receipts", || mock.spoken() == ["Queued for after this.", "Passing that on now."]);
    assert!(!flag(&w, "held"));

    // "Cancel that": gone, and nothing reaches Claude, now or at the end of the turn.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, after this, update the changelog"), h("Cancel that.")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert_eq!(mock.spoken(), ["Queued for after this.", "Dropped."]);
    assert!(!flag(&w, "held"));
    assert_eq!(w.stop("").code, 2, "the next turn listens as usual: nothing was left to hand over");

    // After the window has closed, "now" is just a word somebody said.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, after this, update the changelog"), h("Now.")]);
    let w = World::new(Some(&mock), "undo_s = 0", &utterances(2));
    w.turn_on(SID);
    let listener = working(&w, json!({}));
    wait_for("both sentences", || mock.stt().len() == 2);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(mock.spoken(), ["Queued for after this."]);
    assert!(flag(&w, "held"), "still held");
    assert_eq!(w.stop("").code, 0);
    assert_eq!(finish(listener, 10).code, 2);
}

#[test]
fn a_steer_takes_along_what_was_waiting_and_several_waiting_messages_arrive_together() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, when you're done, bump the version."), h("Claude, use Postgres instead.")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!(out.code, 2);
    let (steer, held) = (out.stderr.find("\n\nuse Postgres instead.\n\n").unwrap(), out.stderr.find("when you're done, bump the version.").unwrap());
    assert!(steer < held && out.stderr.contains("asked for this to be handled when your current work is done"), "{}", out.stderr);
    assert!(!flag(&w, "held"));

    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, when you're done, bump the version."), h("Claude, update the changelog afterwards.")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    w.turn_on(SID);
    let listener = working(&w, json!({}));
    // The second receipt is the same phrase, from kept sound: no second request for it.
    wait_for("two messages held", || w.log().matches("sorted what was said as: queue").count() == 2);
    wait_for("the second receipt", || w.played() >= 2 * 100 * 48);
    assert_eq!(mock.spoken(), ["Queued for after this."]);
    assert_eq!(w.stop("").code, 0);
    let out = finish(listener, 10);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nwhen you're done, bump the version.\n\nupdate the changelog afterwards.\n\n"), "{}", out.stderr);
}

#[test]
fn a_held_message_dies_with_voice_mode_and_never_with_a_crashed_holder_in_the_way() {
    // Voice mode is switched off while something is held: it is dropped, and said so in the log.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, after this, update the changelog")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let listener = working(&w, json!({}));
    wait_for("the marker", || flag(&w, "held"));
    assert_eq!(w.hook(serde_json::from_str(&event("SessionEnd", json!({}))).unwrap()).code, 0);
    let out = finish(listener, 10);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    // A marker left by a holder that no longer exists does not keep the next turn from listening.
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    std::fs::write(w.state(&format!("{SID}.held")), "999999").unwrap();
    let out = w.stop(REPLY);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\nrun the tests\n\n") && !flag(&w, "held"));
}

#[test]
fn stop_makes_the_guard_refuse_every_tool_call_until_the_turn_ends() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, stop.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(guard(&w, "Bash"), None, "nothing said: tool calls pass");
    let out = work(&w);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "a stop does not wake Claude: its next tool call is refused instead");
    assert_eq!(mock.spoken(), ["Stopping at the next step."]);
    for tool in ["Bash", "Edit", "Agent"] {
        let why = guard(&w, tool).expect("refused");
        assert!(why.starts_with("The user said \"stop\" by voice") && why.contains("Do not call any more tools") && why.contains("🔊"), "{why}");
    }
    // The turn ends (Claude said what was done): the stop is over with it. Nobody says a
    // word after it, so nothing but the end of the turn can have lifted it.
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(300)])).unwrap();
    assert_eq!(w.stop(REPLY).code, 0);
    assert!(!flag(&w, "halt"));
    // A stop waits for a long command: it still stands after an hour, and not after a day.
    let age = |secs: u64| {
        touch(&w.state(&format!("{SID}.halt"))).unwrap();
        let then = std::time::SystemTime::now() - Duration::from_secs(secs);
        std::fs::File::options().write(true).open(w.state(&format!("{SID}.halt"))).unwrap().set_modified(then).unwrap();
        guard(&w, "Bash").is_some()
    };
    assert!(age(3600) && !age(86_400));
    std::fs::remove_file(w.state(&format!("{SID}.halt"))).unwrap();
    assert_eq!(guard(&w, "Bash"), None);

    // "Continue" within the window takes the stop back.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, wait!"), h("No, continue.")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    w.turn_on(SID);
    assert_eq!(work(&w).code, 0);
    assert_eq!(mock.spoken(), ["Stopping at the next step.", "Carrying on."]);
    assert_eq!(guard(&w, "Bash"), None);

    // New words replace a stop: typed, or a steer by voice.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, vänta."), h("Claude, kör testerna i stället.")]);
    let w = World::new(Some(&mock), "undo_s = 0", &utterances(2));
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nkör testerna i stället.\n\n") && !flag(&w, "halt"));
    touch(&w.state(&format!("{SID}.halt"))).unwrap();
    w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": "carry on then" })));
    assert_eq!(guard(&w, "Bash"), None, "a typed prompt is a new instruction");
    // A stop does not outlive its session's voice mode, and never touches another session.
    touch(&w.state(&format!("{SID}.halt"))).unwrap();
    assert!(guard(&w, "Bash").is_some());
    let other = w.run(&["hook", "guard"], &json!({ "session_id": "other-session", "hook_event_name": "PreToolUse", "tool_name": "Bash" }).to_string());
    assert_eq!(other.stdout, "");
    w.hook(serde_json::from_str(&event("SessionEnd", json!({}))).unwrap());
    assert_eq!(guard(&w, "Bash"), None);
}

#[test]
fn what_is_not_for_parley_is_ignored_and_a_stop_word_needs_the_name() {
    let said =
        ["Wait!", "Stop it, both of you.", "When you're done, come and see me.", "Cloud providers are raising prices again.", "Claude is really good at this."];
    let mock = Mock::start(vec![pcm(100)], said.iter().map(|s| h(s)).collect());
    let w = World::new(Some(&mock), "", &utterances(said.len()));
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert_eq!(mock.stt().len(), said.len());
    assert!(mock.tts().is_empty() && !flag(&w, "halt") && !flag(&w, "held"));
    assert_eq!(w.log().matches("ignored speech that was not addressed to Claude").count(), said.len());
    assert_eq!(guard(&w, "Bash"), None);
}

#[test]
fn receipts_can_be_switched_off_and_are_played_from_kept_sound_the_second_time() {
    let mock = Mock::start(vec![pcm(300)], vec![h("Claude, stop."), h("Continue."), h("Claude, stop.")]);
    let w = World::new(Some(&mock), "chimes = off", &utterances(3));
    w.turn_on(SID);
    assert_eq!(work(&w).code, 0);
    assert_eq!(mock.spoken(), ["Stopping at the next step.", "Carrying on."], "the third receipt needed no request");
    assert_eq!(w.played(), 3 * 300 * 48, "and was heard all the same, byte for byte");
    let kept: Vec<_> = std::fs::read_dir(w.state("voice")).unwrap().flatten().collect();
    assert_eq!(kept.len(), 2, "one recording per phrase");
    assert!(flag(&w, "halt"));
    // Another voice is another recording.
    std::fs::write(w.dir.join("mic.raw"), utterances(1)).unwrap();
    let other = w.with("PARLEY_VOICE", "anotherVoice123");
    assert_eq!(work(&other).code, 0);
    assert_eq!(mock.tts().len(), 3);
    assert!(mock.tts()[2].path.contains("/anotherVoice123/"));

    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, after this, update the changelog")]);
    let w = World::new(Some(&mock), "receipts = off", &one_utterance());
    w.turn_on(SID);
    let listener = working(&w, json!({}));
    wait_for("the marker", || flag(&w, "held"));
    assert!(mock.tts().is_empty(), "held all the same, in silence");
    assert_eq!(w.stop("").code, 0);
    assert_eq!(finish(listener, 10).code, 2);
}

// ───────────────────────── the side question ─────────────────────────

fn session(w: &World) -> String {
    transcript(
        w,
        &[
            json!({ "type": "user", "message": { "content": "move the store to Postgres" } }),
            said("I'll switch the connection string and run the migration.", &now_iso(-30)),
        ],
    )
}

#[test]
fn a_long_sentence_after_the_name_counts_if_it_began_in_time() {
    // "Claude." and then nine seconds of speech: it begins well inside the eight-second
    // window and ends after it. In real time, since the window is measured on the clock.
    let talk = audio(&[Quiet(400), Talk(800), Quiet(1500), Talk(9000), Quiet(1500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude."), h("stop")]);
    let w = World::new(Some(&mock), "", &talk).unset("PARLEY_FAST");
    w.turn_on(SID);
    assert_eq!(work(&w).code, 0);
    assert_eq!(mock.spoken(), ["Stopping at the next step."], "{}", w.log());
}

#[test]
fn a_pause_after_by_the_way_gets_a_spoken_go_ahead_and_the_next_sentence_is_the_question() {
    // "By the way." ... "which database?": the voice says it is listening, the question goes
    // to the fast model, and Claude is not woken.
    let mock = Mock::start(vec![pcm(300)], vec![h("By the way."), h("which database are we moving to?")]);
    mock.script(vec![line("You are moving to Postgres.", 0)]);
    let w = World::live(&mock, "", &utterances(2));
    w.turn_on(SID);
    let out = finish(working(&w, json!({ "transcript_path": session(&w) })), 30);
    assert_eq!((out.code, out.stderr.as_str(), out.stdout.as_str()), (0, "", ""), "Claude is not woken");
    wait_for("the answer", || w.log().contains("answered a side question via api"));
    assert_eq!(mock.spoken(), ["Yes? Go ahead.", "You are moving to Postgres."]);
    assert_eq!(mock.asked().len(), 1);

    // After the go-ahead, a request in any words is the side question too.
    let mock = Mock::start(vec![pcm(300)], vec![h("By the way."), h("tell me which database we're moving to")]);
    mock.script(vec![line("Postgres.", 0)]);
    let w = World::live(&mock, "", &utterances(2));
    w.turn_on(SID);
    let out = finish(working(&w, json!({ "transcript_path": session(&w) })), 30);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "Claude is not woken");
    wait_for("the answer", || w.log().contains("answered a side question via api"));
    assert_eq!(mock.spoken(), ["Yes? Go ahead.", "Postgres."]);

    // Without the go-ahead, a statement after "by the way" is room talk.
    let mock = Mock::start(vec![pcm(300)], vec![h("By the way, the meeting has moved to three.")]);
    let w = World::live(&mock, "", &one_utterance());
    w.turn_on(SID);
    let out = finish(working(&w, json!({ "transcript_path": session(&w) })), 30);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "Claude is not woken");
    assert!(mock.spoken().is_empty() && mock.asked().is_empty(), "nothing said, nothing asked");
    assert!(w.log().contains("ignored speech that was not addressed to Claude"), "{}", w.log());
}

#[test]
fn a_side_question_is_answered_aloud_by_the_fast_model_and_claude_is_not_touched() {
    let mock = Mock::start(vec![pcm(1000)], vec![h("By the way, which database are we moving to?")]);
    mock.script(vec![line("You are moving to **Postgres**. The migration is next.", 350)]);
    *mock.tts_delay.lock().unwrap() = Duration::from_millis(220);
    *mock.tts_pace.lock().unwrap() = Duration::from_millis(150); // the answer takes a moment to say
    let w = World::live(&mock, "", &one_utterance());
    w.turn_on(SID);
    let out = finish(working(&w, json!({ "transcript_path": session(&w) })), 30);
    assert_eq!((out.code, out.stderr.as_str(), out.stdout.as_str()), (0, "", ""), "Claude is not woken");
    let asked_at = mock.stt()[0].at;
    let before = w.played();
    let sound = when("the answer's first sound", || w.played() > before) - asked_at;
    assert_eq!(w.read(&format!("state/{SID}.asking")), "ready", "while it speaks, a narration would stop for it");
    wait_for("the answer", || w.log().contains("answered a side question via api"));
    assert_eq!(mock.spoken(), ["You are moving to Postgres. The migration is next."]);
    assert!(sound >= Duration::from_millis(570) && sound < slow(Duration::from_millis(1100)), "first sound {sound:?} after the transcript");
    println!("TIMING aside: answer's first sound {} ms after the transcript (the stand-ins alone take 570 ms)", millis(sound));

    let asked = mock.asked();
    assert_eq!(asked.len(), 1);
    let body = asked[0].json();
    assert_eq!((body["model"].as_str(), body["max_tokens"].as_u64()), (Some("claude-haiku-5-5"), Some(300)));
    let system = body["system"].as_str().unwrap();
    assert!(
        system.contains("one or two short spoken sentences") && system.contains("That is all you can see") && system.ends_with("Speak English."),
        "{system}"
    );
    assert_eq!(
        mock.prompts(),
        ["<session>\nUser: move the store to Postgres\nAssistant: I'll switch the connection string and run the migration.\n</session>\n<question>\nwhich database are we moving to?\n</question>"]
    );
    assert!(!w.log().contains("database") && !w.log().contains("Postgres"), "neither the question nor the answer is logged");
    assert!(!flag(&w, "asking"), "the floor is given back");
    std::fs::remove_file(w.dir.join("transcript.jsonl")).unwrap(); // the session itself may hold these words
    assert_eq!(written_anywhere(&w, "which database"), None);
}

#[test]
fn without_a_key_a_headless_claude_answers_and_never_touches_the_live_session() {
    let mock = Mock::start(vec![pcm(100)], vec![(200, r#"{"language_code":"swe","text":"Förresten, vilken databas flyttar vi till?"}"#)]);
    let w = World::new(Some(&mock), "", &one_utterance()).set("CLAUDE_CODE_SESSION_ID", SID).set("CLAUDECODE", "1");
    w.fake_claude("Ni flyttar till Postgres.", 200);
    w.turn_on(SID);
    let path = session(&w);
    let before = std::fs::read(&path).unwrap();
    let out = finish(working(&w, json!({ "transcript_path": path })), 30);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    let began = Instant::now();
    wait_for("the answer", || mock.spoken() == ["Ni flyttar till Postgres."]);
    assert!(began.elapsed() < slow(Duration::from_millis(900)), "the answer is spoken when its line arrives, not when claude has wound down");
    wait_for("the log", || w.log().contains("answered a side question via claude"));

    let args = w.read("claude.args");
    for flag in [
        "-p --model haiku",
        "--safe-mode",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--tools  --system-prompt",
        "--output-format stream-json",
    ] {
        assert!(args.contains(flag), "{flag} missing in: {args}");
    }
    assert!(
        !args.contains("--resume") && !args.contains("--continue") && !args.contains("--fork-session") && !args.contains(SID),
        "the live session is never opened: {args}"
    );
    assert!(!args.contains("databas") && args.contains("Speak Swedish."), "only the fixed prompt is on the command line: {args}");
    let stdin = w.read("claude.stdin");
    assert!(stdin.contains("User: move the store to Postgres") && stdin.ends_with("<question>\nvilken databas flyttar vi till?\n</question>"), "{stdin}");
    assert_eq!(w.read("claude.env"), "", "it is not started as a child of the session it was asked from");
    assert_eq!(std::fs::read(&path).unwrap(), before, "the live transcript is byte for byte what it was");
    assert!(mock.asked().is_empty(), "no API request without a key");
}

#[test]
fn a_side_question_that_cannot_be_answered_says_so_and_one_nobody_can_answer_is_not_taken() {
    // The model fails: a spoken apology, not silence.
    let mock = Mock::start(vec![pcm(100)], vec![h("Quick question, what port is the server on?")]);
    let w = World::new(Some(&mock), "aside_budget_ms = 600", &one_utterance());
    w.fake("claude", "stdin drop\nsleep 5");
    w.turn_on(SID);
    assert_eq!(work(&w).code, 0);
    wait_for("the apology", || mock.spoken() == ["I couldn't answer that just now."]);
    wait_for("the log", || w.log().contains("a side question went unanswered via claude: no answer within 600 ms"));

    // No key and no `claude`: "by the way" is ordinary speech, and by name it is a message for Claude.
    let mock = Mock::start(vec![pcm(100)], vec![h("By the way, what port is the server on?"), h("Claude, by the way, what port is the server on?")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nby the way, what port is the server on?\n\n"), "{}", out.stderr);
    assert_eq!(w.log().matches("ignored speech").count(), 1);
    // The same with the side question switched off, and with the name always required.
    for config in ["aside = off", "wake = always"] {
        let mock = Mock::start(vec![pcm(100)], vec![h("By the way, what port is the server on?")]);
        mock.script(vec![line("Never asked for.", 0)]);
        let w = World::live(&mock, config, &one_utterance());
        w.turn_on(SID);
        assert_eq!(work(&w).code, 0);
        std::thread::sleep(Duration::from_millis(300));
        assert!(mock.asked().is_empty() && mock.tts().is_empty(), "{config}");
    }
}

#[test]
fn a_side_answer_has_the_floor_before_narration_and_the_pulse() {
    let mock = Mock::start(vec![pcm(4000)], vec![]);
    mock.script(vec![line("Running the full test suite now.", 0)]);
    // Four seconds of sound in 12 pieces, one every 300 ms: enough left to cut even when the
    // test machine stalls for a second.
    *mock.tts_pace.lock().unwrap() = Duration::from_millis(300);
    let w = World::live(&mock, "heartbeat_after_s = 0.3\nheartbeat_every_s = 0.3", &[]);
    w.turn_on(SID);
    let path = transcript(&w, &[said("I will look at the failing test now.", &now_iso(0))]);
    let pre = |tool_input: Value| w.run(&["hook"], &event("PreToolUse", json!({ "tool_name": "Bash", "tool_input": tool_input, "transcript_path": path })));
    // A question is being answered: Claude's plan, a tool narration and the pulse all wait.
    touch(&w.state(&format!("{SID}.asking"))).unwrap();
    assert_eq!(pre(json!({})).code, 0);
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": "typed turn", "transcript_path": path })));
    // A second transcript, in which Claude wrote no plan: its tool call would be narrated instead.
    let silent = w.dir.join("silent.jsonl");
    std::fs::write(&silent, json!({ "type": "user", "message": { "content": "go" } }).to_string() + "\n").unwrap();
    let described = json!({ "tool_name": "Bash", "tool_input": { "description": "Run the full test suite" }, "transcript_path": silent });
    w.run(&["hook"], &event("PreToolUse", described.clone()));
    std::thread::sleep(Duration::from_millis(900));
    assert!(mock.tts().is_empty() && mock.asked().is_empty(), "nothing started talking, and no line was even asked for");
    assert_eq!(w.played(), 0, "not even the pulse");
    // The answer is done: narration is back.
    std::fs::remove_file(w.state(&format!("{SID}.asking"))).unwrap();
    std::fs::remove_file(w.state(&format!("{SID}.work"))).unwrap(); // retire the pulse for the rest of this test
    wait_for("the companion to leave", || w.companion(SID).is_none());
    // On a machine too busy to look in time, the four seconds are over before the answer can
    // be made ready: that round says nothing about stopping, so it is run again.
    let whole = 4000 * 48;
    for round in 1.. {
        let (said, before) = (mock.tts().len(), w.played());
        let narration = w.spawn(&["hook"], &event("PreToolUse", json!({ "tool_name": "Bash", "transcript_path": path })));
        wait_for("the narration to start", || mock.tts().len() == said + 1 && w.played() > before);
        // A side answer becomes ready while the plan is being read: the plan stops for it.
        std::fs::write(w.state(&format!("{SID}.asking")), "ready").unwrap();
        let (began, at_ready) = (Instant::now(), w.played() - before);
        assert_eq!(finish(narration, 10).code, 0);
        let heard = w.played() - before;
        if at_ready >= whole && round < 4 {
            std::fs::remove_file(w.state(&format!("{SID}.asking"))).unwrap();
            continue;
        }
        // Counted from the moment the answer was ready: at most two more pieces got through.
        let after = heard - at_ready;
        assert!(began.elapsed() < slow(Duration::from_millis(2000)), "the narration stopped promptly: {:?}", began.elapsed());
        assert!(heard < whole && after <= 2 * 16 * 1024, "four seconds of narration were cut short: {after} bytes after the answer was ready, {heard} in all");
        break;
    }
    *mock.tts_pace.lock().unwrap() = Duration::ZERO;
    // A flag whose answer never came (the process died) stops counting after half a minute.
    let old = std::time::SystemTime::now() - Duration::from_secs(45);
    std::fs::File::options().write(true).open(w.state(&format!("{SID}.asking"))).unwrap().set_modified(old).unwrap();
    for kind in ["narr", "spoke"] {
        std::fs::remove_file(w.state(&format!("{SID}.{kind}"))).unwrap(); // step past the rate limits
    }
    assert_eq!(w.run(&["hook"], &event("PreToolUse", described)).code, 0);
    assert_eq!(mock.spoken().last().unwrap(), "Running the full test suite now.");
    // A question comes up while a tool narration's line is still being written: the line is dropped.
    mock.script(vec![line("Running the linter now.", 500)]);
    for kind in ["narr", "spoke", "asking"] {
        let _ = std::fs::remove_file(w.state(&format!("{SID}.{kind}")));
    }
    let (written, spoken) = (mock.asked().len(), mock.tts().len());
    let lint = json!({ "tool_name": "Bash", "tool_input": { "description": "Run the linter" }, "transcript_path": silent });
    let narration = w.spawn(&["hook"], &event("PreToolUse", lint));
    wait_for("the line to be asked for", || mock.asked().len() == written + 1);
    touch(&w.state(&format!("{SID}.asking"))).unwrap();
    assert_eq!(finish(narration, 10).code, 0);
    assert_eq!(mock.tts().len(), spoken, "the answer has the floor: the narration stays unsaid");
}

// ───────────────────────── a second opinion from the fast model ─────────────────────────

#[test]
fn a_sentence_the_rules_cannot_place_gets_one_word_from_the_fast_model() {
    let run = |verdict: Line, answer: Option<&'static str>| {
        let mut stt = vec![h("Claude, what does the retry helper do?")];
        stt.extend(answer.map(h));
        let mock = Mock::start(vec![pcm(100)], stt);
        mock.script(vec![verdict, line("It retries three times, then gives up.", 0)]);
        let w = World::live(&mock, "route_budget_ms = 400", &utterances(1 + answer.iter().count()));
        w.turn_on(SID);
        let listener = working(&w, json!({}));
        (mock, w, listener)
    };
    // A question for the side: answered, Claude untouched.
    let (mock, w, listener) = run(line("aside", 50), None);
    assert_eq!(finish(listener, 10).code, 0);
    wait_for("the answer", || mock.spoken() == ["It retries three times, then gives up."]);
    let first = mock.asked()[0].json();
    assert!(first["system"].as_str().unwrap().contains("exactly one word"));
    assert_eq!(first["messages"][0]["content"], "<user_said>\nwhat does the retry helper do?\n</user_said>");
    assert!(w.log().contains("the fast model sorted a sentence as Some(Aside)") && !w.log().contains("retry helper"));
    // For later.
    let (mock, w, listener) = run(line("Queue.", 50), None);
    wait_for("the receipt", || mock.spoken() == ["Queued for after this."]);
    assert_eq!(w.stop("").code, 0);
    assert_eq!(finish(listener, 10).code, 2);
    // For now.
    let (mock, _w, listener) = run(line("steer", 50), None);
    let out = finish(listener, 10);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nwhat does the retry helper do?\n\n"));
    assert_eq!(mock.asked().len(), 1);
    // No opinion in time, or not a word it was offered: the rule's answer stands, and promptly.
    for verdict in [line("aside", 1500), line("I think this is probably an aside, but it depends.", 0), (529, "{}".to_string(), Duration::ZERO)] {
        let began = Instant::now();
        let (_mock, _w, listener) = run(verdict, None);
        let out = finish(listener, 10);
        assert_eq!(out.code, 2);
        assert!(began.elapsed() < Duration::from_millis(1400), "the budget is 400 ms: {:?}", began.elapsed());
    }
    // Genuinely unclear: one question, and the answer decides.
    let (mock, _w, listener) = run(line("unclear", 50), Some("Now."));
    let out = finish(listener, 10);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("while you were working (adjust course now"));
    assert_eq!(mock.spoken()[0], "Now, or after this?");
    let (mock, w, listener) = run(line("unclear", 50), Some("Later."));
    wait_for("the receipts", || mock.spoken() == ["Now, or after this?", "Queued for after this."]);
    assert_eq!(w.stop("").code, 0);
    assert_eq!(finish(listener, 10).code, 2);

    // An explicit sentence never costs a request, and neither does anything without a key.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, use Postgres instead."), h("Claude, what does the retry helper do?")]);
    mock.script(vec![line("aside", 0)]);
    let w = World::live(&mock, "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(work(&w).code, 2);
    assert!(mock.asked().is_empty());
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(work(&w).code, 2);
    assert!(mock.asked().is_empty());
}

#[test]
fn a_now_or_later_that_gets_no_answer_is_kept_for_later() {
    let asked = |second: Option<&'static str>, config: &str| {
        let mut stt = vec![h("Claude, what does the retry helper do?")];
        stt.extend(second.map(h));
        let mock = Mock::start(vec![pcm(100)], stt);
        mock.script(vec![line("unclear", 50)]);
        let w = World::live(&mock, &format!("route_budget_ms = 400\naside = off\n{config}"), &utterances(1 + second.iter().count()));
        w.turn_on(SID);
        let listener = working(&w, json!({}));
        (mock, w, listener)
    };
    let delivered = |w: &World, listener: Child| {
        assert_eq!(w.stop("").code, 0);
        let out = finish(listener, 10);
        assert_eq!(out.code, 2, "{}", out.stderr);
        assert!(out.stderr.contains("once that work was done") && out.stderr.contains("\n\nwhat does the retry helper do?\n\n"), "{}", out.stderr);
    };
    // Something else is said instead of an answer: the message is held, not lost.
    let (mock, w, listener) = asked(Some("hmm, let me think about that"), "");
    wait_for("the marker", || flag(&w, "held"));
    assert_eq!(mock.spoken(), ["Now, or after this?"]);
    delivered(&w, listener);
    // Nothing is said at all: when the window closes it is queued, and parley says so.
    let (mock, w, listener) = asked(None, "undo_s = 0");
    wait_for("the receipts", || mock.spoken() == ["Now, or after this?", "Queued for after this."]);
    assert!(flag(&w, "held"));
    delivered(&w, listener);
    // "Never mind" is an answer too.
    let (mock, w, listener) = asked(Some("Never mind."), "");
    assert_eq!(finish(listener, 10).code, 0);
    assert_eq!(mock.spoken(), ["Now, or after this?", "Dropped."]);
    assert!(!flag(&w, "held"));
}

// ───────────────────────── the tick ─────────────────────────

/// One tick is 36 ms of sound at 24 kHz, 16 bits.
const TICK: u64 = 864 * 2;

#[test]
fn a_tick_answers_the_first_sound_of_speech_while_claude_works_and_goes_quiet_in_a_noisy_room() {
    // Real time: when does the tick come, counted from the first sample of speech?
    let mut late = Vec::new();
    for _ in 0..5 {
        let mock = Mock::start(vec![pcm(100)], vec![h("not for parley")]);
        // 812 ms of room, so that the stand-in speech begins on the crest of a syllable.
        let w = World::new(Some(&mock), "", &audio(&[Quiet(812), Talk(900), Quiet(1300)])).unset("PARLEY_FAST");
        w.turn_on(SID);
        let started = Instant::now();
        let listener = working(&w, json!({}));
        let ticked = when("the tick", || w.played() > 0) - started;
        assert_eq!(finish(listener, 10).code, 0);
        assert_eq!(w.played(), TICK, "one tick, and no sound for a sentence that was ignored");
        // The recording starts when the microphone opens, a few milliseconds after the
        // process starts: counting from the start of the process overstates the delay.
        late.push(ticked.saturating_sub(Duration::from_millis(812)));
    }
    late.sort();
    println!("TIMING tick: {} ms after the first sample of speech (median of 5; max {} ms; process start included)", millis(late[2]), millis(late[4]));
    assert!(late[2] < slow(Duration::from_millis(260)), "{late:?}");
    assert!(late[0] >= Duration::from_millis(80), "a tick this early would be a tick at nothing: the turn detector needs about 110 ms of this voice: {late:?}");

    // A television: two sentences that are not for parley, and the tick stays quiet until somebody speaks to it again. The name after a run of them is the
    // name, and sends nothing that was held.
    let tv = ["and that is why the cloud bill doubled", "let us look at the numbers", "next up, the weather", "thanks for joining us", "Claude.", "stop"];
    let mock = Mock::start(vec![pcm(100)], tv.iter().map(|s| h(s)).collect());
    let w = World::new(Some(&mock), "", &utterances(tv.len()));
    w.turn_on(SID);
    assert_eq!(work(&w).code, 0);
    // The name alone gets a short chime (60 + 90 ms) that cannot eat the next sentence.
    let (name_chime, receipt): (u64, u64) = ((60 + 90) * 48, 100 * 48);
    assert_eq!(
        w.played(),
        2 * TICK + name_chime + TICK + receipt,
        "two ticks, then silence for the television; the chime for the name, and a tick again for what follows it"
    );
    assert_eq!(mock.spoken(), ["Stopping at the next step."]);

    // Not on the user's own turn (the floor is theirs anyway), and not when switched off.
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop("").code, 2);
    assert_eq!(w.played(), (1020 + 1120) * 48, "your turn, got it (recordings of 1.02 s and 1.12 s): no tick in between");
    let mock = Mock::start(vec![pcm(100)], vec![h("not for parley")]);
    let w = World::new(Some(&mock), "tick = off", &one_utterance());
    w.turn_on(SID);
    assert_eq!(work(&w).code, 0);
    assert_eq!(w.played(), 0, "no tick, and nothing else for a sentence not for Claude");
    let mock = Mock::start(vec![pcm(100)], vec![h("not for parley")]);
    let w = World::new(Some(&mock), "chimes = off", &one_utterance());
    w.turn_on(SID);
    assert_eq!(work(&w).code, 0);
    assert_eq!(w.played(), 0);
}

#[test]
fn a_receipt_follows_the_end_of_a_sentence_within_the_blink_it_takes_to_fetch_a_voice() {
    // The voice's first sound takes 220 ms to arrive, as ElevenLabs measured live.
    let turn = |w: &World, mock: &Mock, nth: usize| {
        let before = w.played();
        let listener = working(w, json!({}));
        wait_for("the sentence", || mock.stt().len() > nth);
        let sound = when("the receipt's first sound", || w.played() > before) - mock.stt()[nth].at;
        assert_eq!(finish(listener, 10).code, 0);
        sound
    };
    let (mut cold, mut warm) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        let mock = Mock::start(vec![pcm(300)], vec![h("Claude, stop.")]);
        *mock.tts_delay.lock().unwrap() = Duration::from_millis(220);
        let w = World::new(Some(&mock), "tick = off\nchimes = off", &one_utterance());
        w.turn_on(SID);
        cold.push(turn(&w, &mock, 0));
        warm.push(turn(&w, &mock, 1));
        assert_eq!(mock.tts().len(), 1, "the second receipt was played from kept sound");
    }
    cold.sort();
    warm.sort();
    println!(
        "TIMING receipt: first sound {} ms after the transcript the first time (median of 5, max {} ms; 220 ms is the voice's own delay), {} ms from kept sound (max {} ms)",
        millis(cold[2]),
        millis(cold[4]),
        millis(warm[2]),
        millis(warm[4])
    );
    assert!(cold[4] < slow(Duration::from_millis(700)), "the target is 700 ms: {cold:?}");
    // Kept sound needs no fetch (one request in all, above). The timing shows it too: the
    // median from kept sound beats the median with a fetch by most of the voice's 220 ms.
    // Both medians come from the same machine in the same minute, so a slow machine moves
    // both; the ceilings stretch with `slow` (a shared test machine stalls now and then).
    assert!(cold[0] >= Duration::from_millis(220), "a fetch cannot beat the voice's own delay: {cold:?}");
    assert!(warm[2] + Duration::from_millis(100) < cold[2], "kept sound saves the fetch: {cold:?} {warm:?}");
    assert!(warm[2] < slow(Duration::from_millis(150)) && warm[4] < slow(Duration::from_millis(220)), "{cold:?} {warm:?}");
}

// ───────────────────────── turning voice off ─────────────────────────

#[test]
fn a_reply_that_ends_with_the_mute_line_is_heard_and_then_this_session_goes_quiet() {
    let mock = Mock::start(vec![pcm(200)], vec![h("this must never be heard")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    w.turn_on("another-session");
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    let out = w.stop("Everything is saved.\n\n🔊 Okay, voice mode is off now. Talk soon.\n🔇");
    assert_eq!((out.code, out.stderr.as_str(), out.stdout.as_str()), (0, "", ""));
    assert_eq!(mock.spoken(), ["proj: Okay, voice mode is off now. Talk soon."], "the last line is heard, and the marker is not read");
    assert_eq!(w.played(), 200 * 48 + (90 + 140) * 48, "the line, then the closing chime");
    assert!(mock.stt().is_empty(), "the microphone was never listened to");
    assert!(!flag(&w, "on") && !flag(&w, "work") && w.state("another-session.on").exists(), "this session only");
    assert!(w.run(&["status"], "").stdout.contains("listening    nobody"));
    // A typed turn afterwards is an ordinary one.
    assert_eq!(w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": "thanks" }))).stdout, "");

    // The marker without a spoken line still gets a goodbye; a 🔇 elsewhere in a reply is a character.
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop("🔇").code, 0);
    assert_eq!(mock.spoken(), ["Voice mode off."]);
    for reply in ["The 🔇 icon means muted.\n\n🔊 That is what the icon means.", "🔇\n\nThat icon means muted.\n\n🔊 Now you know."] {
        w.turn_on(SID);
        let out = w.stop(reply);
        assert_eq!(out.code, 2, "{}", out.stderr);
        assert!(flag(&w, "on"));
    }
}

#[test]
fn parley_off_in_the_middle_of_a_reply_waits_for_the_reply_and_typed_off_says_goodbye() {
    let mock = Mock::start(vec![pcm(100)], vec![h("never heard")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    w.turn_on("another-session");
    // Claude runs `parley off` with Bash while it is working: nothing is cut off.
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    let inside = w.with("CLAUDE_CODE_SESSION_ID", SID);
    let out = inside.run(&["off"], "");
    assert!(out.stdout.contains("will switch off when this reply ends"), "{}", out.stdout);
    assert!(flag(&w, "on") && flag(&w, "bye"));
    assert_eq!(w.stop("🔊 Switching voice off. Bye!").code, 0);
    assert_eq!(mock.spoken(), ["proj: Switching voice off. Bye!"]);
    assert!(!flag(&w, "on") && !flag(&w, "bye") && w.state("another-session.on").exists() && mock.stt().is_empty());
    // Between turns it is immediate, as it always was; from a terminal it is everything, in silence.
    w.turn_on(SID);
    assert!(inside.run(&["off"], "").stdout.contains("OFF for this session"));
    assert!(!flag(&w, "on") && w.state("another-session.on").exists());
    w.turn_on(SID);
    assert!(w.run(&["off"], "").stdout.contains("OFF everywhere"));
    assert!(!flag(&w, "on") && !w.state("another-session.on").exists());
    assert_eq!(mock.tts().len(), 1, "the kill switch says nothing");

    // Typed `/parley off`: applied at once, and said aloud by a process of its own.
    w.turn_on(SID);
    std::fs::write(w.state(&format!("{SID}.lang")), "sv").unwrap();
    let began = Instant::now();
    let out = w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": "/parley off" })));
    assert!(
        out.stdout.contains("voice mode is OFF for this session") && began.elapsed() < Duration::from_millis(400),
        "the prompt is not held up by the goodbye"
    );
    assert!(!flag(&w, "on"));
    wait_for("the goodbye", || mock.spoken().last().is_some_and(|s| s == "Röstläget är av."));
    // Off when it was already off says nothing.
    let said = mock.tts().len();
    w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": "/parley off" })));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(mock.tts().len(), said);
}

// ───────────────────────── voice off by voice: asked back without the name ─────────────────────────

fn record_rows(w: &World) -> Vec<Value> {
    w.read(&format!("state/{SID}.record")).lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

#[test]
fn voice_off_heard_without_the_name_is_asked_back_and_a_yes_ends_it() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Voice off."), h("Yes.")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    std::fs::write(w.state(&format!("{SID}.on")), "/work/proj").unwrap();
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(mock.spoken(), ["Done.", "Switch voice mode off?", "Voice mode off."]);
    assert!(!flag(&w, "on"));
    let log = w.log();
    assert!(log.contains("heard \"voice off\" without the name: asked whether to switch off, in the fixed words"), "{log}");
    assert!(log.contains("voice mode switched off by voice, without the name, after a yes") && log.contains("\"voice mode off\" was said"), "{log}");
    assert!(log.contains("switch: voice-off, from voice") && !log.contains("Voice off."), "the log names the switch, never the words");
    // The record has both sentences, the switch with the words that threw it, and the notice that was said.
    let rows = record_rows(&w);
    let spoken: Vec<&str> = rows.iter().filter(|r| r["role"] == "user").map(|r| r["text"].as_str().unwrap()).collect();
    assert_eq!(spoken, ["Voice off.", "Yes."]);
    let switch = rows.iter().find(|r| r["kind"] == "switch").expect("a switch row");
    assert_eq!((switch["text"].as_str(), switch["via"].as_str(), switch["heard"].as_str()), (Some("voice-off"), Some("voice"), Some("Voice off.\nYes.")));
    assert!(rows.iter().any(|r| r["kind"] == "notice" && r["text"] == "Voice mode off."));
    // For ten minutes the strip offers the way back, in the same place.
    let back = w.read(&format!("state/{SID}.offvoice"));
    let (until, cwd) = back.split_once('\n').unwrap();
    let left = until.parse::<u64>().unwrap() as i64 - std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    assert!((570_000..=600_000).contains(&left) && cwd == "/work/proj", "{back}");
}

#[test]
fn with_the_small_model_the_question_back_is_in_its_words_and_a_yes_in_any_words_counts() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Voice off."), h("yeah go on then do it")]);
    let w =
        World::new(Some(&mock), "", &audio(&[Quiet(2000), Talk(1000), Quiet(1500), Talk(1000), Quiet(1500)])).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    w.fake_lane("yes", "case <off> => 0 Should I turn voice mode off now?");
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "{} {}", out.stderr, w.log());
    assert_eq!(mock.spoken(), ["Done.", "Should I turn voice mode off now?", "Voice mode off."]);
    assert!(!flag(&w, "on"));
    let asked = w.read("lane.stdin");
    assert!(asked.contains("<off>\\nVoice off.\\n</off>") && asked.contains("<answer>\\nyeah go on then do it\\n</answer>"), "{asked}");
    w.run(&["off"], "");
}

#[test]
fn voice_off_without_the_name_stays_on_after_silence_or_a_no() {
    // Nothing more is said: after six seconds it stays on, with the ready sound.
    let mock = Mock::start(vec![pcm(100)], vec![h("Voice mode off.")]);
    // Played at the pace of a real microphone: the six seconds have to pass.
    let w = World::new(Some(&mock), "", &audio(&[Quiet(400), Talk(1000), Quiet(8500)])).unset("PARLEY_FAST");
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(mock.spoken(), ["Done.", "Switch voice mode off?"]);
    assert!(flag(&w, "on") && !flag(&w, "offvoice"));
    assert!(w.log().contains("voice mode stays on: the question whether to switch it off had no answer"), "{}", w.log());
    // A no: on, and nothing goes to Claude.
    let mock = Mock::start(vec![pcm(100)], vec![h("Voice off."), h("No.")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!((out.code, flag(&w, "on")), (0, true), "{}", out.stderr);
    assert!(w.log().contains("voice mode stays on: the question whether to switch it off was answered otherwise"), "{}", w.log());
    // Something else entirely: on, and it goes to Claude as it would have.
    let mock = Mock::start(vec![pcm(100)], vec![h("Voice off."), h("run the tests again")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("run the tests again") && flag(&w, "on"), "{}", out.stderr);
}

#[test]
fn voice_off_by_name_ends_it_at_once_and_typed_off_leaves_no_way_back() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, voice off.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(mock.spoken(), ["Done.", "Voice mode off."]);
    assert!(!flag(&w, "on") && flag(&w, "offvoice"));
    assert!(w.log().contains("voice mode switched off by voice, by name"), "{}", w.log());
    // A typed `/parley on` and then `/parley off`: fully off, and the strip's way back is gone too.
    w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": "/parley" })));
    assert!(flag(&w, "on") && !flag(&w, "offvoice"));
    w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": "/parley off" })));
    assert!(!flag(&w, "on") && !flag(&w, "offvoice"));
    assert!(w.log().contains("switch: voice-off, from typed"), "{}", w.log());
}

#[test]
fn a_click_on_the_way_back_turns_voice_on_with_someone_listening() {
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests again")]);
    let w = World::new(Some(&mock), "", &audio(&[Quiet(1500), Talk(1000), Quiet(1500)]));
    let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() + 600_000;
    std::fs::write(w.state(&format!("{SID}.offvoice")), format!("{until}\n/work/proj")).unwrap();
    // A strip is here: it takes what the listener leaves in its inbox, as Claude Code's would.
    let strip = {
        let (inbox, taken, sign) = (w.state(&format!("{SID}.inbox")), w.state(&format!("{SID}.taken")), w.state(&format!("{SID}.strip")));
        std::thread::spawn(move || {
            for _ in 0..400 {
                let _ = touch(&sign);
                if let Some((id, said)) = std::fs::read_to_string(&inbox).ok().and_then(|t| t.split_once('\n').map(|(a, b)| (a.to_string(), b.to_string()))) {
                    std::fs::write(&taken, &id).unwrap();
                    return said.trim().to_string();
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            String::new()
        })
    };
    let out = w.run(&["switch", SID, "on"], "");
    assert_eq!(out.code, 0);
    assert!(flag(&w, "on") && !flag(&w, "offvoice"));
    assert_eq!(w.read(&format!("state/{SID}.on")), "/work/proj", "back in the same place");
    assert_eq!(strip.join().unwrap(), "run the tests again", "the next sentence went to Claude as a message of its own");
    assert_eq!(mock.spoken(), ["Voice mode is on again."]);
    wait_for("the floor to leave", || w.log().contains("the user's words went to Claude as a message of their own"));
    assert!(w.log().contains("switch: voice-on, from strip") && w.log().contains("an open floor without a hook"), "{}", w.log());
    // The link is one the strip may send.
    assert_eq!(w.run(&["url", &format!("parley://switch/{SID}/on")], "").code, 0);
}

#[test]
fn with_no_strip_to_take_them_the_words_after_a_click_are_held_not_lost() {
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests again")]);
    let w = World::new(Some(&mock), "", &audio(&[Quiet(1500), Talk(1000), Quiet(1500)]));
    w.turn_on(SID);
    let record = json!({ "id": "a1", "at": "2026-11-30T10:00:00.000Z", "role": "assistant", "via": "stop", "text": "Done." });
    std::fs::write(w.state(&format!("{SID}.record")), format!("{record}\n")).unwrap();
    assert_eq!(w.run(&["switch", SID, "on"], "").code, 0);
    wait_for("the words to be held", || w.log().contains("no hook to hand them to"));
    let held = record_rows(&w).into_iter().find(|r| r["route"] == "held back").expect("held");
    assert_eq!((held["text"].as_str(), held["why"].as_str()), (Some("run the tests again"), Some("no strip to take it")));
    assert!(!flag(&w, "heldback"), "kept in the record, and not shown");
}

// ───────────────────────── the prompt event that follows every wake ─────────────────────────

const WOKEN: &str = "<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command \"Stop\": 🎙 The user said by voice. Speech-to-text can mishear.\n\nfix the login bug\n\n</system-reminder>";

#[test]
fn the_prompt_event_that_follows_a_wake_leaves_the_companion_and_the_note_alone() {
    let ack = "Chasing down why the login test flakes.";
    let mock = Mock::start(vec![pcm(100)], vec![h("the login test is flaky, find out why and fix it")]);
    mock.script(vec![line(ack, 400)]);
    let w = World::live(&mock, "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    let companion = w.companion(SID).expect("the companion is writing its line");
    // Claude Code delivers the words, and fires UserPromptSubmit for the delivery.
    let out = w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": WOKEN })));
    assert_eq!((out.code, out.stdout.as_str()), (0, ""), "the words carry their own note: nothing is added twice");
    assert_eq!(w.companion(SID), Some(companion), "the companion was not replaced");
    wait_for("the acknowledgement", || mock.spoken() == [SPOKEN_REPLY, ack]);

    // Some other notification (a background command finished) starts a turn of Claude's own:
    // it gets the note, and the pulse if nothing keeps it already.
    let other = "<task-notification>\n<summary>Background command finished</summary>\n</task-notification>";
    let out = w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": other })));
    assert!(out.stdout.contains("🎙 Voice mode is on.") && out.stdout.contains("🔇"), "{}", out.stdout);
    assert_eq!(w.companion(SID), Some(companion), "a companion at work is left at it");
    std::fs::remove_file(w.state(&format!("{SID}.aside"))).unwrap();
    w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": other })));
    assert!(w.companion(SID).is_some_and(|pid| pid != companion), "none was there: one is started");
}

#[test]
fn listening_starts_with_the_turn_not_with_its_first_finished_tool_call() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, use Postgres instead.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    let listen = |prompt: &str| w.run(&["hook", "listen"], &event("UserPromptSubmit", json!({ "prompt": prompt })));
    assert_eq!(listen(WOKEN).code, 0, "voice mode is off: nothing");
    assert!(mock.stt().is_empty());
    w.turn_on(SID);
    assert_eq!(listen("/parley").code, 0, "switching voice on is not a turn to listen to");
    assert!(mock.stt().is_empty() && !flag(&w, "work"));
    let out = listen(WOKEN);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("while you were working") && out.stderr.contains("\n\nuse Postgres instead.\n\n") && out.stdout.is_empty());
    // A typed turn is listened to as well; and with listening during work switched off, neither is.
    wait_for("the receipt to be over", || mock.spoken().len() == 1 && w.played() >= 100 * 48);
    std::thread::sleep(Duration::from_millis(400)); // a listener does not listen to parley's own voice
    assert_eq!(listen("fix the bug").code, 2);
    let w = World::new(Some(&mock), "interrupt = off", &one_utterance());
    w.turn_on(SID);
    let heard = mock.stt().len();
    assert_eq!(w.run(&["hook", "listen"], &event("UserPromptSubmit", json!({ "prompt": "fix the bug" }))).code, 0);
    assert_eq!(mock.stt().len(), heard);
}

// ───────────────────────── a helper agent that works on in the background ─────────────────────────

/// A helper agent's tool call, before it runs and after.
fn helper_call(w: &World, name: &str) -> Out {
    let call = json!({ "tool_name": "Bash", "tool_input": { "command": "npm test", "description": "Running the unit tests" }, "agent_id": "a1", "agent_type": "Explore" });
    w.run(&["hook"], &event(name, call))
}

#[test]
fn a_helper_that_works_on_after_the_turn_does_not_take_the_floor_from_the_user() {
    // Found in real use: the turn had ended, a background agent kept working, and three
    // plain sentences said on the open floor were dropped as "not addressed to Claude".
    // Every tool call of the helper had marked the session as working again.
    let mock = Mock::start(vec![pcm(100)], vec![h("use Postgres instead")]);
    let w = World::new(Some(&mock), "narrate_gap_s = 0", &audio(&[Quiet(3000), Talk(1000), Quiet(1500)])).unset("PARLEY_FAST");
    w.turn_on(SID);
    let stop = w.spawn(&["hook"], &event("Stop", json!({ "last_assistant_message": "🔊 The agent is still looking. Anything else?" })));
    wait_for("the reply, and the listener behind it", || mock.spoken().len() == 1 && w.played() >= 100 * 48);
    assert!(!flag(&w, "work"), "the turn is over");
    for name in ["PreToolUse", "PostToolUse", "PreToolUse", "PostToolUse"] {
        let out = helper_call(&w, name);
        assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (0, "", ""), "{name}");
        assert!(out.took < Duration::from_secs(1), "{name} took {:?}: it has nothing to do", out.took);
        assert!(!flag(&w, "work"), "a helper's {name} does not make the session busy");
    }
    let out = finish(stop, 20);
    assert_eq!(out.code, 2, "the sentence needed no name: {} {}", out.stderr, w.log());
    assert!(out.stderr.contains("\n\nuse Postgres instead\n\n") && !out.stderr.contains("while you were working"), "{}", out.stderr);
    assert_eq!(mock.spoken().len(), 1, "nothing of the helper's was said: {:?}", mock.spoken());
    assert!(!w.log().contains("ignored speech") && !flag(&w, "step"), "{}", w.log());
}

#[test]
fn a_helper_inside_a_turn_is_heard_and_listened_behind_as_before() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, use Postgres instead.")]);
    let w = World::new(Some(&mock), "narrate_gap_s = 0", &one_utterance());
    w.turn_on(SID);
    // Claude starts the agent: the turn is in progress.
    let start = json!({ "tool_name": "Agent", "tool_input": { "description": "Reviewing the diff for mistakes", "prompt": "long" } });
    assert_eq!(w.run(&["hook"], &event("PreToolUse", start)).code, 0);
    assert_eq!(mock.spoken(), ["Reviewing the diff for mistakes."]);
    let age = || std::fs::metadata(w.state(&format!("{SID}.work"))).unwrap().modified().unwrap();
    let before = age();
    std::thread::sleep(Duration::from_millis(1100));
    // The helper's step is weighed and, with `detail = high`, said; and it is a sign of life.
    assert_eq!(helper_call(&w, "PreToolUse").code, 0);
    assert_eq!(mock.spoken(), ["Reviewing the diff for mistakes.", "Running the unit tests."]);
    assert!(age() > before, "the pulse counts the silence from the helper's call");
    assert_eq!(w.read(&format!("state/{SID}.step")), "Reviewing the diff for mistakes", "the check-in speaks of Claude's step, not a helper's");
    // After the helper's call somebody listens, and what is said to Claude reaches it.
    wait_for("the voice to be over", || w.played() >= 2 * 100 * 48);
    std::thread::sleep(Duration::from_millis(400));
    let out = helper_call(&w, "PostToolUse");
    assert_eq!(out.code, 2, "{} {}", out.stderr, w.log());
    assert!(out.stderr.contains("while you were working") && out.stderr.contains("\n\nuse Postgres instead.\n\n"), "{}", out.stderr);
    assert!(flag(&w, "work"));
}

// ───────────────────────── a sound check ─────────────────────────

/// `n` utterances at a real microphone's pace, with room between them for an answer.
fn spaced(n: usize) -> Vec<u8> {
    let mut segs = vec![Quiet(600)];
    for _ in 0..n {
        segs.extend([Talk(900), Quiet(2600)]);
    }
    audio(&segs)
}

#[test]
fn can_you_hear_me_is_answered_by_parley_and_never_reaches_claude() {
    // On the open floor after a reply. The floor stays open: the next sentence needs no name.
    let mock = Mock::start(vec![pcm(100)], vec![h("Can you hear me?"), h("run the tests again")]);
    let w = World::new(Some(&mock), "", &spaced(2)).unset("PARLEY_FAST");
    w.turn_on(SID);
    let mut stop = w.spawn(&["hook"], &event("Stop", json!({ "last_assistant_message": "🔊 Done." })));
    wait_for("the answer", || mock.spoken() == ["Done.", "Yes, I hear you."]);
    assert!(stop.try_wait().unwrap().is_none(), "the hook goes on listening: nothing woke Claude");
    assert!(!flag(&w, "work"));
    let out = finish(stop, 20);
    assert_eq!(out.code, 2, "{} {}", out.stderr, w.log());
    assert!(out.stderr.contains("\n\nrun the tests again\n\n") && !out.stderr.to_lowercase().contains("hear me"), "{}", out.stderr);
    assert_eq!(mock.spoken().len(), 2);
    let log = w.log();
    assert!(log.matches("a sound check was answered").count() == 1 && !log.to_lowercase().contains("hear me"), "{log}");

    // In the session's language, and with the receipts switched off: it is not a receipt.
    let mock = Mock::start(vec![pcm(100)], vec![(200, r#"{"language_code":"sv","text":"Hallå, hör du mig?"}"#), h("kör testerna igen")]);
    let w = World::new(Some(&mock), "receipts = off", &spaced(2)).unset("PARLEY_FAST");
    w.turn_on(SID);
    let out = w.stop("🔊 Klart.");
    assert_eq!(out.code, 2, "{} {}", out.stderr, w.log());
    assert_eq!(mock.spoken(), ["Klart.", "Ja, jag hör dig."]);
    assert!(out.stderr.contains("\n\nkör testerna igen\n\n") && !out.stderr.contains("Hallå"), "{}", out.stderr);

    // A longer sentence that begins like one is an ordinary message.
    let mock = Mock::start(vec![pcm(100)], vec![h("Can you hear me? Good, then run the tests.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nCan you hear me? Good, then run the tests.\n\n") && mock.spoken() == ["Done."], "{}", out.stderr);
}

#[test]
fn a_sound_check_while_claude_works_needs_no_name_and_a_broadcast_gets_two_answers_at_most() {
    let said = vec![h("Hello?"), h("Can you hear me?"), h("Hello, hello."), h("Is this thing on?"), h("Claude, use Postgres instead.")];
    let mock = Mock::start(vec![pcm(100)], said);
    let w = World::new(Some(&mock), "", &spaced(5)).unset("PARLEY_FAST");
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!(out.code, 2, "{} {}", out.stderr, w.log());
    assert!(out.stderr.contains("\n\nuse Postgres instead.\n\n") && !out.stderr.to_lowercase().contains("hello"), "{}", out.stderr);
    let log = w.log();
    assert_eq!((log.matches("a sound check was answered").count(), log.matches("a sound check was not answered").count()), (2, 2), "{log}");
    assert!(!log.contains("ignored speech"), "{log}");
    // The answer is written once and played from kept sound after that, like a receipt. The
    // steer's own receipt follows from the companion, which may already be speaking by now.
    wait_for("the steer's receipt", || mock.spoken().len() >= 2);
    assert_eq!(mock.spoken(), ["Yes, I hear you.", "Passing that on now."]);
    assert!(w.played() >= 2 * 100 * 48, "both answers were played");

    // Muted, the answer is a sound and not a sentence. With the microphone off, there is none:
    // only the tick that says speech began is played.
    let played = [("mute", "a sound check was answered"), ("deaf", "heard something with the microphone switched off: dropped")].map(|(switch, heard)| {
        let mock = Mock::start(vec![pcm(100)], vec![h("Can you hear me?")]);
        let w = World::new(Some(&mock), "", &one_utterance());
        w.turn_on(SID);
        std::fs::write(w.state(&format!("{SID}.{switch}")), "").unwrap();
        assert_eq!(work(&w).code, 0, "{switch}");
        assert!(mock.spoken().is_empty() && w.log().contains(heard), "{switch}: {:?} {}", mock.spoken(), w.log());
        assert_eq!(w.log().contains("a sound check was answered"), switch == "mute", "{}", w.log());
        w.played()
    });
    assert!(played[0] > played[1], "the go-ahead sound when muted, nothing with the microphone off: {played:?}");
}

// ───────────────────────── follow in VS Code ─────────────────────────

fn edit(file: &Path, new: &str) -> Value {
    json!({ "tool_name": "Edit", "tool_input": { "file_path": file, "old_string": "x", "new_string": new } })
}

#[test]
fn follow_opens_what_claude_edits_without_taking_the_screen_and_works_with_voice_off() {
    let w = World::new(None, "", &[]);
    let app = w.fake_code(false);
    let (proj, other) = (w.project("proj"), w.project("other"));
    let file = proj.join("src/lib.rs");
    std::fs::write(&file, "fn one() {}\n\nfn two() {\n    let x = 1;\n}\n").unwrap();
    let post = |v: Value| w.run(&["hook"], &event("PostToolUse", v));
    let follow = |dir: &Path, arg: &str| w.run_in(dir, &["follow", arg]).stdout;

    // Nothing is on: an edit costs nothing and opens nothing.
    assert_eq!(post(edit(&file, "    let x = 1;")).code, 0);
    assert_eq!((w.read("open.args"), w.read("code.args")), (String::new(), String::new()));
    let status = follow(&proj, "status");
    assert!(status.contains(&format!("follow       off for {} (not asked yet", proj.display())) && status.contains("vs code      "), "{status}");

    // On for this project. Voice mode is off the whole time.
    assert!(follow(&proj.join("src"), "on").contains(&format!("follow       on for {} (remembered for this project)", proj.display())));
    assert!(w.state("follow.any").exists());
    // Something else is in front: the file opens behind it, and VS Code's own command (which would come forward) is not used.
    assert_eq!(post(edit(&file, "    let x = 1;")).code, 0);
    if cfg!(target_os = "macos") {
        assert_eq!(w.read("open.args").trim(), format!("-g -a {} {}", app.display(), file.display()));
        assert_eq!(w.read("code.args"), "");
        assert!(w.log().contains("follow: opened lib.rs in the background") && !w.log().contains(&proj.display().to_string()), "{}", w.log());
    } else {
        // Elsewhere nothing opens a file behind the window in front: VS Code's own command, and never `open`.
        assert_eq!(w.read("code.args").trim(), format!("--reuse-window --goto {}:4", file.display()));
        assert_eq!(w.read("open.args"), "");
        assert!(w.log().contains("follow: opened lib.rs at the changed line") && !w.log().contains(&proj.display().to_string()), "{}", w.log());
        std::fs::remove_file(w.dir.join("code.args")).unwrap();
    }
    // VS Code is in front: go to the changed line, which moves no focus.
    std::fs::write(w.dir.join("front"), app.display().to_string()).unwrap();
    assert_eq!(post(edit(&file, "\n    let x = 1;\n")).code, 0);
    assert_eq!(w.read("code.args").trim(), format!("--reuse-window --goto {}:4", file.display()));
    assert_eq!(w.read("open.args").lines().count(), usize::from(cfg!(target_os = "macos")), "and `open` was not needed");
    // A written file opens at the top; other tools and other projects open nothing.
    post(json!({ "tool_name": "Write", "tool_input": { "file_path": file, "content": "fn two() {}" } }));
    assert!(w.read("code.args").trim().ends_with(&format!("{}:1", file.display())));
    let calls = || w.read("code.args").lines().count() + w.read("open.args").lines().count();
    let before = calls();
    post(json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test", "description": "Edit Write" } }));
    post(json!({ "tool_name": "Read", "tool_input": { "file_path": file } }));
    std::fs::write(other.join("src/main.rs"), "fn main() {}\n").unwrap();
    post(edit(&other.join("src/main.rs"), "fn main() {}"));
    post(json!({ "tool_name": "Edit", "tool_input": { "file_path": "/nonexistent/dir/a.rs", "new_string": "x" } }));
    assert_eq!(calls(), before);
    // The same with voice mode on, where every tool call reaches parley.
    w.turn_on(SID);
    post(json!({ "tool_name": "Read", "tool_input": { "file_path": file } }));
    post(json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test", "file_path": file } }));
    assert_eq!(calls(), before);
    post(edit(&file, "fn two() {"));
    assert_eq!(calls(), before + 1);
    std::fs::remove_file(w.state(&format!("{SID}.on"))).unwrap();
    let before = calls();

    // Off again: remembered as off, and the hook is back to costing nothing.
    assert!(follow(&proj, "off").contains("follow       off for"));
    assert!(!w.state("follow.any").exists());
    post(edit(&file, "fn two() {"));
    assert_eq!(calls(), before);
    // `follow = on` in the config file is the answer for every project not decided yet.
    let on_by_default = w.with("PARLEY_FOLLOW", "on");
    on_by_default.run(&["hook"], &event("PostToolUse", edit(&other.join("src/main.rs"), "fn main() {}")));
    assert_eq!(calls(), before + 1);
    on_by_default.run(&["hook"], &event("PostToolUse", edit(&file, "fn two() {")));
    assert_eq!(calls(), before + 1, "a project that said no stays off");
    assert_eq!(w.run_in(&proj, &["follow", "sideways"]).code, 1);
}

#[test]
fn the_old_hooks_marker_file_is_taken_over_and_a_missing_vs_code_is_said_plainly() {
    let w = World::new(None, "", &[]);
    w.fake_code(false);
    let (proj, other) = (w.project("proj"), w.project("other"));
    std::fs::create_dir_all(proj.join(".claude")).unwrap();
    std::fs::write(proj.join(".claude/vscode-follow"), "").unwrap();
    let file = proj.join("src/lib.rs");
    std::fs::write(&file, "fn one() {}\n").unwrap();
    let status = w.run_in(&proj, &["follow"]).stdout;
    assert!(status.contains(&format!("follow       on for {} (taken over from .claude/vscode-follow, which can be deleted)", proj.display())), "{status}");
    std::fs::remove_file(proj.join(".claude/vscode-follow")).unwrap();
    assert!(w.run_in(&proj, &["follow", "status"]).stdout.contains("(remembered for this project)"), "it no longer depends on the file");
    w.run(&["hook"], &event("PostToolUse", edit(&file, "fn one() {}")));
    assert_eq!(w.read(BEHIND).lines().count(), 1);
    // `ask` forgets the answer; and the two projects never mix.
    assert!(w.run_in(&proj, &["follow", "ask"]).stdout.contains("not asked yet: the first voice session here will ask"));
    assert!(w.run_in(&other, &["follow", "status"]).stdout.contains("follow       off for"));

    let bare = World::new(None, "", &[]);
    let proj = bare.project("proj");
    let out = bare.run_in(&proj, &["follow", "on"]);
    assert!(out.stdout.contains("follow       on for") && out.stdout.contains("vs code      not found"), "{}", out.stdout);
    std::fs::write(proj.join("src/lib.rs"), "fn one() {}\n").unwrap();
    assert_eq!(bare.run(&["hook"], &event("PostToolUse", edit(&proj.join("src/lib.rs"), "fn one() {}"))).code, 0, "nothing to open it with: nothing happens");
}

#[test]
fn the_first_voice_session_in_a_project_asks_once_about_following() {
    let turn = |w: &World, cwd: &Path, reply: &str| w.run(&["hook"], &event("Stop", json!({ "cwd": cwd, "last_assistant_message": reply })));
    let question = "Want me to open files in VS Code as I work?";
    // Yes.
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes please."), h("fix the login bug")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    w.fake_code(false);
    let proj = w.project("proj");
    w.turn_on(SID);
    let out = turn(&w, &proj.join("src"), "🔊 Hi, I'm listening.");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(
        out.stderr.contains("\n\nfix the login bug\n\n") && !out.stderr.contains("Yes please"),
        "the answer was for parley, not for Claude: {}",
        out.stderr
    );
    assert_eq!(mock.spoken(), ["Hi, I'm listening.", question, "Following in VS Code."]);
    assert!(w.run_in(&proj, &["follow", "status"]).stdout.contains("follow       on for"));
    // Never again for this project, in this session or the next.
    std::fs::write(w.dir.join("mic.raw"), one_utterance()).unwrap();
    assert_eq!(turn(&w, &proj, "🔊 Done.").code, 2);
    assert_eq!(mock.spoken().iter().filter(|s| *s == question).count(), 1);

    // No, in Swedish.
    let mock =
        Mock::start(vec![pcm(100)], vec![(200, r#"{"language_code":"swe","text":"Nej tack."}"#), (200, r#"{"language_code":"swe","text":"kör testerna"}"#)]);
    let w = World::new(Some(&mock), "lang = sv", &utterances(2));
    w.fake_code(false);
    let proj = w.project("proj");
    w.turn_on(SID);
    assert_eq!(turn(&w, &proj, "🔊 Hej, jag lyssnar.").code, 2);
    assert_eq!(mock.spoken(), ["Hej, jag lyssnar.", "Vill du att jag öppnar filerna i VS Code medan jag jobbar?", "Följer inte med."]);
    assert!(w.run_in(&proj, &["follow"]).stdout.contains("follow       off for"));

    // No answer, just a request: it goes to Claude, and the question is not put again.
    let mock = Mock::start(vec![pcm(100)], vec![h("fix the login bug")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.fake_code(false);
    let proj = w.project("proj");
    w.turn_on(SID);
    let out = turn(&w, &proj, "🔊 Hi.");
    assert!(out.code == 2 && out.stderr.contains("\n\nfix the login bug\n\n"));
    assert!(
        w.run_in(&proj, &["follow"]).stdout.contains("follow       off for")
            && w.run_in(&proj, &["follow"]).stdout.contains("asked once by voice and not answered")
    );
    std::fs::write(w.dir.join("mic.raw"), one_utterance()).unwrap();
    assert_eq!(turn(&w, &proj, "🔊 Done.").code, 2);
    assert_eq!(mock.spoken(), ["Hi.", question, "Done."]);

    // The project is decided in a terminal while the reply that precedes the question is
    // still being read: asking must not wipe out the answer just given.
    let mock = Mock::start(vec![pcm(2000)], vec![h("fix the login bug")]);
    *mock.tts_pace.lock().unwrap() = Duration::from_millis(150);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.fake_code(false);
    let proj = w.project("proj");
    w.turn_on(SID);
    let stop = w.spawn(&["hook"], &event("Stop", json!({ "cwd": proj, "last_assistant_message": "🔊 Hi, I'm listening." })));
    wait_for("the reply to start", || w.played() > 0);
    assert!(w.run_in(&proj, &["follow", "on"]).stdout.contains("follow       on for"));
    assert_eq!(finish(stop, 20).code, 2);
    assert!(w.run_in(&proj, &["follow"]).stdout.contains("follow       on for"), "{}", w.run_in(&proj, &["follow"]).stdout);

    // Nothing to ask where the answer cannot matter or is known: no VS Code, `follow = off`,
    // `follow = on`, a project already decided, the old marker, a reply that ends voice mode.
    let quiet = |config: &str, with_code: bool, before: &dyn Fn(&World, &Path)| {
        let mock = Mock::start(vec![pcm(100)], vec![h("fix the login bug")]);
        let w = World::new(Some(&mock), config, &one_utterance());
        if with_code {
            w.fake_code(false);
        }
        let proj = w.project("proj");
        before(&w, &proj);
        w.turn_on(SID);
        assert_eq!(turn(&w, &proj, "🔊 Hi.").code, 2);
        assert_eq!(mock.spoken(), ["Hi."], "{config} {with_code}");
    };
    quiet("", false, &|_, _| {});
    quiet("follow = off", true, &|_, _| {});
    quiet("follow = on", true, &|_, _| {});
    quiet("", true, &|w, proj| drop(w.run_in(proj, &["follow", "off"])));
    quiet("", true, &|_, proj| {
        std::fs::create_dir_all(proj.join(".claude")).unwrap();
        std::fs::write(proj.join(".claude/vscode-follow"), "").unwrap();
    });
    let mock = Mock::start(vec![pcm(100)], vec![h("never heard")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.fake_code(false);
    let proj = w.project("proj");
    w.turn_on(SID);
    assert_eq!(turn(&w, &proj, "🔊 Bye for now.\n🔇").code, 0);
    assert_eq!(mock.spoken(), ["Bye for now."]);
    assert!(w.run_in(&proj, &["follow"]).stdout.contains("not asked yet"), "the question waits for a session that goes on");
}

#[test]
fn follow_is_switched_by_voice_without_a_round_trip_to_claude() {
    // On the user's own turn, and while Claude works (a whole utterance, name or no name).
    let said = ["Follow in VS Code.", "Stop following.", "Följ med i VS Code", "run the tests"];
    let mock = Mock::start(vec![pcm(100)], said.iter().map(|s| h(s)).collect());
    let w = World::new(Some(&mock), "follow = off", &utterances(said.len()));
    w.fake_code(false);
    let proj = w.project("proj");
    w.turn_on(SID);
    let out = w.run(&["hook"], &event("Stop", json!({ "cwd": proj, "last_assistant_message": "" })));
    assert_eq!(out.code, 2);
    // What the user said, before the note that rides along (which tells Claude how to follow).
    let words = out.stderr.split("Speak as you go").next().unwrap();
    assert!(words.contains("\n\nrun the tests\n\n") && !words.to_lowercase().contains("follow") && !words.contains("Följ"), "{}", out.stderr);
    assert_eq!(mock.spoken(), ["Following in VS Code.", "Not following."], "the third came from kept sound");
    assert!(w.run_in(&proj, &["follow"]).stdout.contains("follow       on for"));

    let mock = Mock::start(vec![pcm(100)], vec![h("Stop following."), h("stop following the redirect and use the canonical URL")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    let proj = w.project("proj");
    w.run_in(&proj, &["follow", "on"]);
    w.turn_on(SID);
    let out = w.run(&["hook"], &event("PostToolUse", json!({ "cwd": proj, "tool_name": "Bash" })));
    assert_eq!(
        (out.code, out.stderr.as_str()),
        (0, ""),
        "an instruction that merely starts like the command is not taken for it, and without the name it is not taken at all"
    );
    assert_eq!(mock.spoken(), ["Not following."]);
    assert!(w.run_in(&proj, &["follow"]).stdout.contains("follow       off for"));

    // Asked for, but there is no VS Code: say so, change nothing.
    let mock = Mock::start(vec![pcm(100)], vec![h("Follow in VS Code.")]);
    let w = World::new(Some(&mock), "follow = off", &one_utterance());
    let proj = w.project("proj");
    w.turn_on(SID);
    w.run(&["hook"], &event("Stop", json!({ "cwd": proj, "last_assistant_message": "" })));
    assert_eq!(mock.spoken(), ["I can't find VS Code."]);
    assert!(w.run_in(&proj, &["follow"]).stdout.contains("follow       off for"));
}

#[test]
fn asking_to_watch_the_work_anywhere_else_reaches_claude() {
    // Following in the browser, a canvas or a document is Claude's to do with its own tools.
    // "Stop following" is parley's only while its editor follow is on.
    for said in ["Can I follow your work in the browser?", "Följ med.", "Let me follow along.", "Stop following."] {
        let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
        let w = World::new(Some(&mock), "follow = off", &one_utterance());
        w.fake_code(false);
        let proj = w.project("proj");
        w.turn_on(SID);
        let out = w.run(&["hook"], &event("Stop", json!({ "cwd": proj, "last_assistant_message": "" })));
        assert_eq!(out.code, 2, "{said}");
        assert!(out.stderr.contains(&format!("\n\n{said}\n\n")), "{said}: {}", out.stderr);
        assert!(mock.spoken().is_empty(), "no receipt from parley: {said} {:?}", mock.spoken());
        assert!(w.run_in(&proj, &["follow"]).stdout.contains("follow       off for"), "{said}");
        assert_eq!((w.read("open.args"), w.read("code.args")), (String::new(), String::new()));
    }
}

#[test]
fn voice_off_works_while_claude_works_but_not_from_inside_somebody_elses_sentence() {
    // By name: "voice off" heard without it is asked back first (the tests above).
    let mock = Mock::start(vec![pcm(100)], vec![h("they never stop listening to you"), h("Claude, voice off.")]);
    let w = World::new(Some(&mock), "", &utterances(2));
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert_eq!(mock.spoken(), ["Voice mode off."]);
    assert!(!flag(&w, "on"));
    assert_eq!(w.log().matches("ignored speech").count(), 1);
}

#[test]
fn a_vs_code_that_does_not_answer_is_left_alone_for_a_while_instead_of_on_every_edit() {
    let w = World::new(None, "", &[]);
    w.fake_code(false);
    // VS Code blocked by a dialog: the call fails. Each retry would leave a stuck copy behind.
    if cfg!(target_os = "macos") {
        w.fake("open", "args >> $T/open.args\nexit 1");
    } else {
        fake_at(&w.dir.join("Fake Code.app/Contents/Resources/app/bin/code"), "args >> $T/code.args\nexit 1");
    }
    let proj = w.project("proj");
    let file = proj.join("src/lib.rs");
    std::fs::write(&file, "fn one() {}\n").unwrap();
    w.run_in(&proj, &["follow", "on"]);
    let post = || w.run(&["hook"], &event("PostToolUse", edit(&file, "fn one() {}")));
    let calls = || w.read(BEHIND).lines().count();
    post();
    assert_eq!(calls(), 1);
    assert!(w.log().contains("resting for five minutes"), "{}", w.log());
    post();
    post();
    assert_eq!(calls(), 1, "no new attempt while resting");
    // Once the rest is over (here: the mark is gone), it tries again.
    std::fs::remove_file(w.state("follow.paused")).unwrap();
    post();
    assert_eq!(calls(), 2);
}
