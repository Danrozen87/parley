//! End-to-end tests for what 2.4 added: the record, nothing lost (the held-back sound and
//! mark, a late second look, getting a held sentence back), the recap, the lane serving its
//! two models apart, and reaching Claude after an idle. Same rules as e2e.rs: the real
//! binary, driven as Claude Code drives it, and nothing real behind it.

mod common;

use common::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::time::{Duration, Instant};

fn event(name: &str, extra: Value) -> String {
    let mut e = json!({ "session_id": SID, "hook_event_name": name, "cwd": "/work/proj" });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e.to_string()
}

fn quiet_world(mock: &Mock, config: &str, mic: &[u8]) -> World {
    World::new(Some(mock), &format!("heartbeat = off\n{config}"), mic)
}

/// Claude is working: the PostToolUse listener, waited for.
fn work(w: &World) -> Out {
    w.run(&["hook"], &event("PostToolUse", json!({ "tool_name": "Bash" })))
}

fn file(w: &World, kind: &str) -> String {
    w.read(&format!("state/{SID}.{kind}"))
}

/// The record's rows, the schema row that opens it left out (and checked).
fn rows(w: &World) -> Vec<Value> {
    let all: Vec<Value> = file(w, "record").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    if let Some(head) = all.first() {
        assert_eq!((head["schema"].as_str(), head["session"].as_str(), head["role"].as_str()), (Some("parley.record/1"), Some(SID), Some("system")), "{head}");
    }
    all.into_iter().skip(1).collect()
}

fn mode(w: &World, kind: &str) -> u32 {
    common::mode(&w.state(&format!("{SID}.{kind}")))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// A record written by hand, as 2.4 and 2.5.0 wrote it: (kind, text, why, how many seconds
/// ago). Read into the schema of now (record.rs), so these tests also cover an old record.
fn keep(w: &World, rows: &[(&str, &str, &str, u64)]) {
    let body: String = rows
        .iter()
        .enumerate()
        .map(|(i, (kind, text, why, ago))| {
            json!({ "id": format!("r{i}"), "at": now_ms() - ago * 1000, "kind": kind, "text": text, "why": why }).to_string() + "\n"
        })
        .collect();
    std::fs::write(w.state(&format!("{SID}.record")), body).unwrap();
}

/// A headless `claude` kept warm, answering each line by the first `case` it contains, and
/// "ignore" when there is none (common/mod.rs, `fake_lane`).
fn lane_script(w: &World, cases: &str) {
    w.fake_lane("ignore", cases);
}

fn lane_world(mock: &Mock, cases: &str, mic: &[u8]) -> World {
    let w = quiet_world(mock, "", mic).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    lane_script(&w, cases);
    w.turn_on(SID);
    w
}

const MISSED: &str = "held it back as possibly not meant for you, and the user has now said it was";

// ───────────────────────── the lane serves its two models apart ─────────────────────────

#[test]
fn a_slow_answer_from_one_model_does_not_hold_up_the_other() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "", &[]);
    // The judging model takes three seconds over a step; everything else is answered at once.
    lane_script(&w, "case <step> => 3 say\ncase <heard> => 0 steer");
    w.turn_on(SID);
    let mut lane = w.spawn(&["lane"], &json!({ "sid": SID }).to_string());
    wait_for("both models to start and warm up", || w.read("lane.stdin").lines().count() >= 2 && w.state(&format!("{SID}.lane")).exists());
    let note = file(&w, "lane");
    let (port, token) = note.trim().split_once(' ').unwrap();
    let ask = |job: &str, question: &str| {
        let mut link = std::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
        writeln!(link, "{}", json!({ "token": token, "job": job, "ask": question })).unwrap();
        let mut line = String::new();
        BufReader::new(link).read_line(&mut line).unwrap();
        line.trim().to_string()
    };
    let began = Instant::now();
    let slow = std::thread::scope(|s| {
        let slow = s.spawn(|| (ask("worth", "<step>\nPublish the package\n</step>"), began.elapsed()));
        std::thread::sleep(Duration::from_millis(200));
        let (word, took) = (ask("sort", "<heard>\nalso check the session timeout\n</heard>"), began.elapsed());
        assert_eq!(word, "steer");
        // The other model takes 3 s: the stretched ceiling stays well below it.
        assert!(took < common::slow(Duration::from_millis(1200)).min(Duration::from_millis(2500)), "the sorting model waited for the other one: {took:?}");
        slow.join().unwrap()
    });
    assert_eq!(slow.0, "say");
    assert!(slow.1 >= Duration::from_secs(3), "{:?}", slow.1);
    // The first answer of each model was a made-up warm-up question, never a user's words.
    let asked = w.read("lane.stdin");
    assert!(asked.lines().take(2).all(|l| l.contains("Fix the flaky login test") || l.contains("Run the test suite")), "{asked}");
    w.run(&["off"], "");
    assert_eq!(exited_within(&mut lane, 5), Some(0));
}

// ───────────────────────── held back, with a sign, and kept ─────────────────────────

#[test]
fn a_sentence_held_back_is_kept_in_the_record_and_never_shown_or_logged() {
    let said = "are you coming to dinner on friday";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(work(&w).code, 0);
    let kept = rows(&w);
    assert_eq!(
        (kept[0]["role"].as_str(), kept[0]["via"].as_str(), kept[0]["text"].as_str(), kept[0]["route"].as_str(), kept[0]["why"].as_str()),
        (Some("user"), Some("spoken"), Some(said), Some("held back"), Some("not addressed")),
        "{kept:?}"
    );
    assert!(kept[0]["at"].as_str().is_some_and(|at| at.len() == 24 && at.ends_with('Z')), "ISO 8601 in UTC: {kept:?}");
    assert_eq!(mode(&w, "record"), 0o600, "only its owner can read it");
    // No mark in the strip and no sound (2.7.0): "Claude, you missed that" still passes it on.
    assert!(!w.state(&format!("{SID}.heldback")).exists() && !w.state(&format!("{SID}.pending")).exists());
    assert!(w.log().contains("ignored speech that was not addressed to Claude") && !w.log().contains("dinner"), "{}", w.log());
    w.run(&["off"], "");
    assert!(file(&w, "record").contains(said), "it outlives voice mode");
}

#[test]
fn with_the_microphone_off_nothing_said_is_kept_and_every_drop_is_logged() {
    let mic = audio(&[Quiet(300), Talk(700), Quiet(1500), Talk(900), Quiet(1500), Talk(900), Quiet(1500), Talk(700), Quiet(1500), Talk(900), Quiet(2500)]);
    let mock =
        Mock::start(vec![pcm(100)], vec![h("Claude, mic off."), h("Claude, book the tickets today"), h("thank you"), h("Mic on."), h("run the tests again")]);
    let w = quiet_world(&mock, "", &mic);
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", w.log());
    let record = file(&w, "record");
    assert!(!record.contains("tickets") && !record.contains("thank you") && !record.contains("Mic on."), "{record}");
    let said: Vec<(String, String)> =
        rows(&w).iter().map(|r| (r["text"].as_str().unwrap().to_string(), r["route"].as_str().or(r["kind"].as_str()).unwrap_or("").to_string())).collect();
    // Spoken to by name with the microphone off, the user hears how to switch it on, once;
    // what they said is not kept.
    let want = [
        ("🔊 Done.", ""),
        ("Claude, mic off.", "command"),
        ("mic-off", "switch"),
        ("The microphone is off. Say mic on to turn it back on.", "notice"),
        ("mic-on", "switch"),
        ("run the tests again", "delivered"),
    ];
    assert_eq!(said, want.map(|(a, b)| (a.to_string(), b.to_string())), "{record}");
    let log = w.log();
    assert_eq!(log.matches("heard something with the microphone switched off: dropped").count(), 2, "{log}");
    assert_eq!(log.matches("the name was heard with the microphone switched off").count(), 1, "{log}");
    assert!(log.contains("dropped (5 words, 30 characters)") && log.contains("dropped (2 words, 9 characters)"), "how much, never what: {log}");
}

#[test]
fn with_record_off_nothing_is_kept_but_a_held_sentence_can_still_be_sent_for_two_minutes() {
    let said = "also check the session timeout";
    let mic = audio(&[Quiet(400), Talk(1000), Quiet(1500), Talk(900), Quiet(1500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h(said), h("Claude, you missed that.")]);
    let w = quiet_world(&mock, "record = off", &mic);
    w.turn_on(SID);
    let w = w.unset("PARLEY_FAST");
    let listener = w.spawn(&["hook"], &event("PostToolUse", json!({ "tool_name": "Bash" })));
    wait_for("the held sentence", || w.state(&format!("{SID}.missed")).exists());
    assert_eq!(mode(&w, "missed"), 0o600);
    assert!(!w.state(&format!("{SID}.record")).exists(), "no record is kept");
    let out = finish(listener, 20);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains(MISSED) && out.stderr.contains(&format!("\n\n{said}\n\n")), "{}", out.stderr);
    assert!(!w.state(&format!("{SID}.missed")).exists() && !w.state(&format!("{SID}.record")).exists(), "and once sent, it is gone");
}

// ───────────────────────── a late second look ─────────────────────────

#[test]
fn a_second_look_that_answers_late_still_reaches_claude() {
    let said = "also update the changelog please";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    // Past the 1.5 s budget, inside the four seconds a late answer is waited for.
    let w = lane_world(&mock, "case changelog => 2.2 steer", &audio(&[Quiet(2000), Talk(1200), Quiet(5000)]));
    let out = work(&w);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains(&format!("\n\n{said}\n\n")) && out.stderr.contains("while you were working"), "{}", out.stderr);
    let log = w.log();
    assert!(
        log.contains("no answer in time, still listening for it")
            && log.contains("a late answer to a second look")
            && log.contains("ms after the question: steer"),
        "{log}"
    );
    assert!(!log.contains("changelog"));
    // No answer at all: held back, never delivered on doubt.
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = lane_world(&mock, "case changelog => 8 -", &audio(&[Quiet(2000), Talk(1200), Quiet(5000)]));
    assert_eq!(work(&w).code, 0);
    assert!(w.log().contains("still no answer, held back"), "{}", w.log());
    assert_eq!(rows(&w)[0]["why"], "no answer in time");
    w.run(&["off"], "");
}

// ───────────────────────── getting it back ─────────────────────────

#[test]
fn you_missed_that_in_any_words_is_read_by_the_small_model() {
    let said = "also check the session timeout";
    let mock = Mock::start(vec![pcm(100)], vec![h(said), h("Det där var faktiskt till dig.")]);
    let w = lane_world(&mock, "case <recall> => 0 yes", &audio(&[Quiet(2000), Talk(1200), Quiet(1500), Talk(1200), Quiet(2500)]));
    let out = work(&w);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains(MISSED) && out.stderr.contains(&format!("\n\n{said}\n\n")) && !out.stderr.contains("faktiskt"), "{}", out.stderr);
    assert!(w.read("lane.stdin").contains("<recall>\\nDet där var faktiskt till dig.\\n</recall>"), "{}", w.read("lane.stdin"));
    w.run(&["off"], "");
}

#[test]
fn you_missed_that_without_a_lane_and_nothing_left_after_two_minutes() {
    let said = "also check the session timeout";
    let mic = audio(&[Quiet(400), Talk(1000), Quiet(1500), Talk(900), Quiet(1500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h(said), h("Claude, I was talking to you.")]);
    let w = quiet_world(&mock, "", &mic);
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains(MISSED) && out.stderr.contains(&format!("\n\n{said}\n\n")), "{}", out.stderr);
    // Held three minutes ago: too long ago to be sent.
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, you missed that.")]);
    let w = quiet_world(&mock, "", &audio(&[Quiet(400), Talk(900), Quiet(1500)]));
    w.turn_on(SID);
    keep(&w, &[("room", said, "not addressed", 180)]);
    assert_eq!(work(&w).code, 0);
    assert_eq!(mock.spoken(), ["Nothing was held back."]);
}

// ───────────────────────── read back, forget, and the notice ─────────────────────────

#[test]
fn what_did_i_just_say_and_forget_what_you_heard() {
    let mic = audio(&[Quiet(400), Talk(900), Quiet(1500), Talk(900), Quiet(1500), Talk(900), Quiet(2000)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("What did I just say?"), h("Say that again."), h("Forget what you heard.")]);
    let w = quiet_world(&mock, "", &mic);
    w.turn_on(SID);
    keep(&w, &[("you", "run the full suite", "steer", 60)]);
    assert_eq!(w.stop("🔊 The suite passes.").code, 0, "{}", w.log());
    assert_eq!(mock.spoken(), ["The suite passes.", "run the full suite", "The suite passes.", "Done. I have forgotten what I heard."]);
    assert!(!w.state(&format!("{SID}.record")).exists(), "{}", file(&w, "record"));
    assert!(w.log().contains("the session record was wiped at the user's word"));
    // From a terminal: every session's.
    keep(&w, &[("you", "run the full suite", "steer", 60)]);
    let out = w.run(&["record", "wipe"], "");
    assert_eq!((out.code, out.stdout.trim()), (0, "parley: 1 session record(s) wiped."));
    assert!(!w.state(&format!("{SID}.record")).exists());
    // No record kept: it says so.
    let mock = Mock::start(vec![pcm(100)], vec![h("What did I just say?")]);
    let w = quiet_world(&mock, "record = off", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 0);
    assert_eq!(mock.spoken(), ["Done.", "There is no record. Keeping one is switched off."]);
}

#[test]
fn the_first_record_is_announced_once() {
    for (round, heard) in [(0, true), (1, false)] {
        let mock = Mock::start(vec![pcm(100)], vec![h("run the tests again")]);
        let w = quiet_world(&mock, "", &one_utterance());
        let _ = std::fs::remove_file(w.state("record.told"));
        if !heard {
            std::fs::write(w.state("record.told"), "").unwrap();
        }
        w.turn_on(SID);
        assert_eq!(w.stop("🔊 Done.").code, 2);
        let notice = "From now on I keep what is said and written here for 7 days, so I can sum up the session. Say forget what you heard to wipe it.";
        assert_eq!(mock.spoken(), if heard { vec!["Done.", notice] } else { vec!["Done."] }, "round {round}");
        assert!(w.state("record.told").exists());
    }
}

// ───────────────────────── the recap ─────────────────────────

#[test]
fn a_recap_is_written_on_the_side_spoken_short_and_kept_for_the_strip() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = quiet_world(&mock, "", &[]).set("CLAUDECODE", "1").set("CLAUDE_CODE_SESSION_ID", SID);
    let answer = "We fixed the login bug, and the release is waiting on you.\n---\n## Done\n- The login bug\n## Held back\n- Nothing";
    w.fake_claude(answer, 200);
    w.turn_on(SID);
    keep(
        &w,
        &[
            ("you", "fix the flaky login test", "steer", 300),
            ("room", "are you coming to dinner", "not addressed", 200),
            ("claude", "Fixed. It was a missing await.", "spoken", 100),
        ],
    );
    let path = transcript(&w, &[json!({ "type": "user", "timestamp": now_iso(-400), "message": { "content": "Ship the release after the fix." } })]);
    let job = json!({ "sid": SID, "lang": "en", "transcript": path }).to_string();
    assert_eq!(w.run(&["recap"], &job).code, 0);
    assert_eq!(mock.spoken(), ["One moment.", "We fixed the login bug, and the release is waiting on you."], "only the part before the line is spoken");
    let args = w.read("claude.args");
    assert!(args.contains("-p --model claude-sonnet-5-5 --safe-mode --no-session-persistence") && args.contains("--tools  --system-prompt"), "{args}");
    assert!(!args.contains("dinner") && !args.contains("login"), "the material goes on stdin, never on the command line: {args}");
    assert!(args.contains("from its first message to now, in order") && args.contains("## Where things stand now"), "the whole session, in English: {args}");
    assert_eq!(w.read("claude.env"), "", "no CLAUDE variable of the session reaches the model");
    let stdin = w.read("claude.stdin");
    assert!(stdin.starts_with("<about>\nThe session runs from ") && stdin.contains("] user, spoken, delivered: fix the flaky login test"), "{stdin}");
    assert!(
        stdin.contains("user, spoken, held back as not meant for the assistant (not addressed): are you coming to dinner")
            && stdin.contains("] assistant: Fixed. It was a missing await.")
            && stdin.contains("] user, typed (from Claude Code's transcript): Ship the release after the fix.\n"),
        "{stdin}"
    );
    // Oldest first: what came before the record leads.
    assert!(stdin.find("Ship the release").unwrap() < stdin.find("fix the flaky login test").unwrap(), "{stdin}");
    assert!(stdin.contains("The voice mode's own record begins at"), "{stdin}");
    assert_eq!(file(&w, "recap.md"), "## Done\n- The login bug\n## Held back\n- Nothing");
    assert_eq!((mode(&w, "recap.md"), mode(&w, "record")), (0o600, 0o600));
    let last = rows(&w).last().unwrap().clone();
    assert!((last["role"].as_str(), last["kind"].as_str()) == (Some("parley"), Some("recap")), "{last}");
    assert!(w.log().contains("a recap was made in") && !w.log().contains("login"), "{}", w.log());
    assert!(!w.state(&format!("{SID}.recapping")).exists(), "the strip's sign is gone again");
    // Nothing new since: the same again, without asking a model.
    std::fs::remove_file(w.state(&format!("{SID}.recap.md"))).unwrap();
    assert_eq!(w.run(&["recap"], &job).code, 0);
    assert_eq!(w.read("claude.args").matches("--model claude-sonnet-5-5").count(), 1, "no second call");
    assert_eq!(mock.spoken().last().unwrap(), "We fixed the login bug, and the release is waiting on you.");
    assert!(file(&w, "recap.md").starts_with("## Done"));
    // Asked from the strip: the same, started on its own, the transcript from where the hooks saw it.
    std::fs::write(w.state(&format!("{SID}.transcript")), &path).unwrap();
    keep(&w, &[("you", "now bump the version", "steer", 5)]);
    assert_eq!(w.run(&["switch", SID, "recap"], "").code, 0);
    wait_for("the second recap", || w.read("claude.args").matches("--model claude-sonnet-5-5").count() == 2 && !w.state(&format!("{SID}.recapping")).exists());
}

#[test]
fn a_recap_by_voice_does_not_touch_the_session_and_a_failure_is_said() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Thor, recap.")]);
    let w = quiet_world(&mock, "recap_budget_ms = 5000", &one_utterance());
    w.fake("claude", "stdin drop\nsleep 30");
    w.turn_on(SID);
    keep(&w, &[("you", "fix the flaky login test", "steer", 300)]);
    let out = work(&w);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "Claude is not woken");
    assert!(w.log().contains("a recap was asked for by voice"));
    wait_for("the recap to give up", || w.log().contains("a recap could not be made"));
    wait_for("the failure to be said", || mock.spoken() == ["One moment.", "I couldn't answer that just now."]);
}

// ───────────────────────── reaching Claude after an idle ─────────────────────────

#[test]
fn a_click_on_mic_on_opens_the_floor_as_saying_it_does() {
    let said = "run the tests again";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = quiet_world(&mock, "reply_window_s = 3", &audio(&[Quiet(5000), Talk(1000), Quiet(2500)])).unset("PARLEY_FAST");
    w.turn_on(SID);
    std::fs::write(w.state(&format!("{SID}.deaf")), "").unwrap();
    let listener = w.spawn(&["hook"], &event("Stop", json!({ "last_assistant_message": "🔊 Done.", "stop_hook_active": false })));
    wait_for("the microphone", || w.log().contains("microphone: file"));
    std::thread::sleep(Duration::from_millis(3600)); // the reply window has closed by now
    assert_eq!(w.run(&["switch", SID, "mic-on"], "").code, 0);
    let out = finish(listener, 20);
    assert_eq!(out.code, 2, "a sentence without the name reaches Claude: {}", w.log());
    assert!(out.stderr.contains(&format!("\n\n{said}\n\n")), "{}", out.stderr);
    assert!(w.log().contains("the microphone is on again at the user's word"), "{}", w.log());
}

#[test]
fn after_the_floor_closed_a_misheard_name_or_a_sound_check_by_name_lets_the_next_sentence_in() {
    for first in ["Hey Lord.", "Claude, hello?", "Clawd?"] {
        let said = "run the tests again";
        let mock = Mock::start(vec![pcm(100)], vec![h(first), h(said)]);
        let mic = audio(&[Quiet(1500), Talk(800), Quiet(1500), Talk(1000), Quiet(2500)]);
        let w = quiet_world(&mock, "reply_window_s = 0.5", &mic).unset("PARLEY_FAST");
        w.turn_on(SID);
        let out = w.stop("🔊 Done.");
        assert_eq!(out.code, 2, "{first}: {}", w.log());
        assert!(out.stderr.contains(&format!("\n\n{said}\n\n")), "{first}: {}", out.stderr);
    }
    // A television on the closed floor: held back, and not let in.
    let mock = Mock::start(vec![pcm(100)], vec![h("Hello everyone and welcome back."), h("run the tests again")]);
    let mic = audio(&[Quiet(1500), Talk(800), Quiet(1500), Talk(1000), Quiet(2500)]);
    let w = quiet_world(&mock, "reply_window_s = 0.5", &mic).unset("PARLEY_FAST");
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 0, "{}", w.log());
    assert_eq!(rows(&w).iter().filter(|r| r["route"] == "held back").count(), 2);
}

// ───────────────────────── 2.5.1: the record holds the originals ─────────────────────────

/// Claude Code shows a piece of Claude's text.
fn shown(w: &World, id: &str, delta: &str, last: bool) {
    let out = w.run(&["hook"], &event("MessageDisplay", json!({ "message_id": id, "index": 0, "final": last, "delta": delta })));
    assert_eq!(out.code, 0);
}

fn typed(w: &World, prompt: &str) {
    assert_eq!(w.run(&["hook"], &event("UserPromptSubmit", json!({ "prompt": prompt }))).code, 0);
}

#[test]
fn every_message_is_kept_whole_and_once_with_how_it_came_and_what_was_read_aloud() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, when you're done, run the linter.")]);
    let w = quiet_world(&mock, "", &audio(&[Quiet(8000)]));
    w.turn_on(SID);
    // Typed: the prompt as typed, a slash command as typed, never parley's own note or a
    // notification, and the switch that `/parley` is.
    typed(&w, "Fix the flaky login test, please.\nIt fails on CI.");
    typed(&w, "/review src/auth");
    typed(&w, "<task-notification>a background task finished</task-notification>");
    // A helper agent handing back, with Claude Code's notice before it; a reminder; a note.
    typed(&w, "[SYSTEM NOTIFICATION - NOT USER INPUT]\n<task-notification>\n<result>the helper's report</result>\n</task-notification>");
    typed(&w, "<system-reminder>a reminder</system-reminder>");
    typed(&w, "[Request interrupted by user]");
    // Claude's first message, before a tool call: one piece, whole.
    shown(&w, "m1", "🔊 On it. I'll start with the login test.\n\nLooking at `login.ts` first.", true);
    // Its last message, in three pieces, and the Stop hook with the same words.
    let reply = "🔊 Fixed. It was a missing await.\n\nI changed `src/auth/login.ts`:\n\n```ts\nawait check(token)\n```\n";
    shown(&w, "m2", "🔊 Fixed. It was a missing await.\n\n", false);
    shown(&w, "m2", "I changed `src/auth/login.ts`:\n\n", false);
    shown(&w, "m2", "```ts\nawait check(token)\n```\n", true);
    w.run(&["hook"], &event("Stop", json!({ "last_assistant_message": reply, "stop_hook_active": false })));
    // And a reply with no line for the ear: read from its opening, and kept with what was read.
    w.run(&["hook"], &event("Stop", json!({ "last_assistant_message": "All tests pass now. Nothing else changed.", "stop_hook_active": false })));
    let kept = rows(&w);
    let brief: Vec<(&str, &str, &str)> = kept.iter().map(|r| (r["role"].as_str().unwrap(), r["via"].as_str().unwrap(), r["text"].as_str().unwrap())).collect();
    assert_eq!(
        brief,
        [
            ("user", "typed", "Fix the flaky login test, please.\nIt fails on CI."),
            ("user", "typed", "/review src/auth"),
            ("assistant", "display", "🔊 On it. I'll start with the login test.\n\nLooking at `login.ts` first."),
            ("assistant", "display", reply.trim()),
            ("assistant", "stop", "All tests pass now. Nothing else changed."),
        ],
        "{kept:#?}"
    );
    assert_eq!(kept[0]["route"], "delivered");
    assert_eq!((kept[2]["message_id"].as_str(), &kept[2]["spoken"]), (Some("m1"), &json!(["On it. I'll start with the login test."])));
    assert_eq!((kept[3]["message_id"].as_str(), &kept[3]["spoken"]), (Some("m2"), &json!(["Fixed. It was a missing await."])), "once, though two hooks saw it");
    assert_eq!(kept[4]["spoken"], json!(["All tests pass now. Nothing else changed."]), "{:?}", mock.spoken());
    assert!(!w.state(&format!("{SID}.msg")).exists(), "nothing half-assembled is left behind");
    assert_eq!(mode(&w, "record"), 0o600);
    // The schema row opens the file, and each row begins with the five fields every row has.
    let first = file(&w, "record").lines().nth(1).unwrap().to_string();
    assert!(first.starts_with(r#"{"id":""#) && first.contains(r#"","at":"20"#) && first.contains(r#"Z","role":"user","via":"typed","text":"Fix"#), "{first}");
    assert!(!w.log().contains("login"), "{}", w.log());
}

#[test]
fn every_spoken_sentence_is_kept_as_it_was_heard_and_where_it_went() {
    let mic = audio(&[Quiet(400), Talk(900), Quiet(1500), Talk(900), Quiet(1500), Talk(900), Quiet(1500), Talk(900), Quiet(2500)]);
    let mock =
        Mock::start(vec![pcm(100)], vec![h("Claude, mute."), h("Are you there?"), h("Claude, when you're done, run the linter."), h("Claude, use Postgres.")]);
    let w = quiet_world(&mock, "", &mic);
    w.turn_on(SID);
    let out = work(&w);
    assert_eq!(out.code, 2, "{}", w.log());
    let said: Vec<(String, String)> = rows(&w)
        .iter()
        .filter(|r| r["role"] == "user" || r["role"] == "system")
        .map(|r| (r["text"].as_str().unwrap().to_string(), r["route"].as_str().or(r["kind"].as_str()).unwrap().to_string()))
        .collect();
    let want = [
        ("Claude, mute.", "command"),
        ("mute", "switch"),
        ("Are you there?", "sound check"),
        ("Claude, when you're done, run the linter.", "queued"),
        ("Claude, use Postgres.", "delivered"),
    ];
    assert_eq!(said, want.map(|(a, b)| (a.to_string(), b.to_string())), "the words with the name, as heard: {:?}", rows(&w));
    w.run(&["off"], "");
}

#[test]
fn the_record_can_be_exported_as_json_lines_or_as_a_transcript() {
    let w = quiet_world(&Mock::start(vec![pcm(100)], vec![]), "", &[]);
    w.turn_on(SID);
    keep(&w, &[("you", "fix the flaky login test", "steer", 60), ("claude", "Fixed. It was a missing await.", "spoken", 30)]);
    let out = w.run(&["record", "export"], "");
    assert_eq!(out.code, 0, "{}", out.stderr);
    let lines: Vec<Value> = out.stdout.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((lines.len(), lines[0]["schema"].as_str()), (3, Some("parley.record/1")), "{}", out.stdout);
    assert_eq!((lines[1]["role"].as_str(), lines[1]["route"].as_str()), (Some("user"), Some("delivered")), "an old record comes out in the schema of now");
    let md = w.run(&["record", "export", "--format", "md", "--session", SID], "");
    assert!(
        md.stdout.starts_with("# Parley session record\n") && md.stdout.contains("> fix the flaky login test\n") && md.stdout.contains("*Read aloud:* Fixed."),
        "{}",
        md.stdout
    );
    let none = w.run(&["record", "export", "--session", "no-such-session"], "");
    assert_eq!((none.code, none.stderr.trim()), (1, "parley: no record for session no-such-session"));
    assert_eq!(w.run(&["record", "export", "--format", "pdf"], "").code, 1);
}

// ───────────────────────── 2.5.1: recap by one word, switches, the way back on ─────────────────────────

#[test]
fn recap_is_heard_on_the_open_floor_and_an_everyday_question_goes_to_claude() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Recap, please.")]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.fake("claude", "stdin drop\nsleep 30");
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "Claude is not woken: {}", w.log());
    assert!(w.log().contains("a recap was asked for by voice"), "{}", w.log());
    let mock = Mock::start(vec![pcm(100)], vec![h("Where are we?")]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "an everyday question is the user's turn: {}", w.log());
    assert!(out.stderr.contains("\n\nWhere are we?\n\n") && !w.log().contains("a recap was asked for"), "{}", out.stderr);
}

#[test]
fn a_switch_at_the_end_of_a_longer_sentence_is_parleys_own() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, can we set my microphone to off, please? Mic off.")]);
    let w = quiet_world(&mock, "", &one_utterance());
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{}", w.log());
    assert!(w.state(&format!("{SID}.deaf")).exists(), "{}", w.log());
    assert!(w.log().contains("the microphone is off at the user's word"));
}

#[test]
fn with_the_microphone_off_a_near_miss_of_mic_on_or_the_name_brings_it_back() {
    for back in ["Mike on.", "My con.", "Claude, I'm back."] {
        let said = "run the tests again";
        let mic = audio(&[Quiet(300), Talk(700), Quiet(1500), Talk(900), Quiet(1500), Talk(900), Quiet(2500)]);
        let mock = Mock::start(vec![pcm(100)], vec![h("Hey, look at this."), h(back), h(said)]);
        let w = quiet_world(&mock, "", &mic);
        w.turn_on(SID);
        std::fs::write(w.state(&format!("{SID}.deaf")), "").unwrap();
        std::fs::write(w.state(&format!("{SID}.lang")), "sv").unwrap();
        let out = w.stop("🔊 Done.");
        assert_eq!(out.code, 2, "{back}: {}", w.log());
        assert!(out.stderr.contains(&format!("\n\n{said}\n\n")) && !out.stderr.contains("look at this"), "{back}: {}", out.stderr);
        let log = w.log();
        assert!(log.contains("dropped (4 words, 18 characters)") && log.contains("the microphone is on again at the user's word"), "{back}: {log}");
        // While the microphone was off, the recogniser was told the language to expect.
        let langs: Vec<Option<String>> = mock.stt().iter().map(|r| r.field("language_code").map(|l| String::from_utf8_lossy(&l).to_string())).collect();
        assert_eq!(langs, [Some("sv".to_string()), Some("sv".to_string()), None], "{back}");
        assert!(!file(&w, "record").contains("look at this") && !file(&w, "record").contains(back), "{back}");
    }
}

// ───────────────────────── the recap tells the whole session ─────────────────────────

/// A headless `claude` that writes down every call: its arguments, one line a call, and
/// what it was given, each call after the last.
fn fake_model(w: &World, answer: &str) {
    let result = json!({ "type": "result", "subtype": "success", "is_error": false, "result": answer }).to_string();
    w.fake("claude", &format!("args >> $T/claude.args\nstdin >> $T/claude.calls\nprint {{\"type\":\"system\",\"subtype\":\"init\"}}\nprint {result}"));
}

/// What each call was given, in order.
fn calls(w: &World) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in w.read("claude.calls").split_inclusive('\n') {
        if line.starts_with("<so-far>") || line.starts_with("<about>") {
            out.push(String::new());
        }
        if let Some(last) = out.last_mut() {
            last.push_str(line);
        }
    }
    out
}

/// A long session as 2.4 wrote it: the first request, then `n` steps of about 300 characters.
fn long_session(n: usize) -> Vec<(&'static str, &'static str, &'static str, u64)> {
    let mut rows = vec![("you", "FIRST REQUEST: build a calendar app with a month view", "steer", 100_000)];
    for i in 0..n {
        let text: &'static str = Box::leak(format!("step {i:03} {}", "the work goes on and on, in some detail. ".repeat(7)).into_boxed_str());
        rows.push((if i % 2 == 0 { "claude" } else { "you" }, text, if i % 2 == 0 { "spoken" } else { "steer" }, 90_000 - i as u64 * 60));
    }
    rows
}

#[test]
fn a_session_far_longer_than_the_input_is_digested_in_order_and_only_what_is_new_again() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    // A quarter of 6,000 per stretch: forty steps of 300 characters make a dozen stretches.
    let w = quiet_world(&mock, "recap_input_chars = 6000", &[]);
    fake_model(&w, "We built the calendar from the first request on.\n---\n## The session, from the start\n- the calendar");
    w.turn_on(SID);
    keep(&w, &long_session(40));
    let job = json!({ "sid": SID, "lang": "en" }).to_string();
    assert_eq!(w.run(&["recap"], &job).code, 0);
    let first = calls(&w);
    let (stretches, last) = first.split_at(first.len() - 1);
    assert!(stretches.len() >= 8, "{} calls", first.len());
    assert_eq!(w.read("claude.args").matches("--model claude-sonnet-5-5").count(), first.len());
    // Stretch by stretch, from the very start, each with the accounts of those before it.
    assert!(stretches[0].starts_with("<so-far>\n\n</so-far>\n<stretch>\n[") && stretches[0].contains("FIRST REQUEST"), "{}", stretches[0]);
    assert!(
        stretches[1].contains("<so-far>\n[") && stretches[1].contains("We built the calendar") && !stretches[1].contains("FIRST REQUEST"),
        "{}",
        stretches[1]
    );
    let has = |s: &str, step: usize| s.contains(&format!("step {step:03}"));
    let order: Vec<usize> = stretches.iter().map(|s| (0..40).find(|i| has(s, *i)).unwrap()).collect();
    assert!(order.windows(2).all(|p| p[0] < p[1]), "in order: {order:?}");
    // The account: the first request word for word, the digest, the newest stretch word for word.
    assert!(last[0].starts_with("<about>\n") && last[0].contains("The session was too long to send whole"), "{}", last[0]);
    assert!(
        last[0].contains("<first-request>\n[") && last[0].contains("FIRST REQUEST: build a calendar app with a month view\n</first-request>"),
        "{}",
        last[0]
    );
    assert!(last[0].contains("<digest>\n[") && has(&last[0], 39) && !has(&last[0], 0), "{}", last[0]);
    assert_eq!(mock.spoken()[0], "This is a long session, so I'm reading it from the start. It takes a few minutes, and Claude carries on meanwhile.");
    assert_eq!(mode(&w, "digest"), 0o600);
    assert!(w.log().contains(&format!("{} model call(s), {} stretch(es) digested now", first.len(), stretches.len())), "{}", w.log());
    // Asked again with nothing new: said again, no model.
    assert_eq!(w.run(&["recap"], &job).code, 0);
    assert_eq!(calls(&w).len(), first.len());
    // Twelve more steps: only what is new is digested.
    keep(&w, &long_session(52));
    assert_eq!(w.run(&["recap"], &job).code, 0);
    let all = calls(&w);
    let new = &all[first.len()..];
    assert!(new.len() >= 2 && new.len() < first.len() / 2, "{} new calls", new.len());
    for call in &new[..new.len() - 1] {
        let stretch = call.split("<stretch>").nth(1).unwrap();
        assert!(!stretch.contains("FIRST REQUEST") && (0..30).all(|i| !has(stretch, i)), "only what is new: {call}");
    }
    assert!(new.last().unwrap().contains("FIRST REQUEST: build a calendar") && has(new.last().unwrap(), 51));
    // Forgetting takes the digest with the record.
    let mock = Mock::start(vec![pcm(100)], vec![h("Forget what you heard.")]);
    let w2 = quiet_world(&mock, "", &one_utterance());
    w2.turn_on(SID);
    keep(&w2, &long_session(3));
    std::fs::write(w2.state(&format!("{SID}.digest")), "{\"parts\":[]}").unwrap();
    assert_eq!(w2.stop("🔊 Done.").code, 0, "{}", w2.log());
    assert!(!w2.state(&format!("{SID}.digest")).exists() && !w2.state(&format!("{SID}.record")).exists());
    assert!(w2.state(&format!("{SID}.forgotten")).exists(), "the moment is marked, for the backfill");
}

/// Claude Code's transcript of a session, as it writes it: a typed prompt, a reply with a
/// tool call, tool output, words parley delivered as hook feedback and as a queued message,
/// a prompt parley's strip submitted, a spoken answer to a permission prompt, and the noise
/// around them that must not come through.
fn claude_code_transcript(w: &World) -> String {
    let wrap = |hook: &str, said: &str| {
        format!(
            "<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command \"{hook}\": 🎙 The user said by voice while you were working (adjust course now if this changes what you should do). Speech-to-text can mishear; if this is unclear or would trigger something destructive, ask before acting.\n\n{said}\n\nSpeak as you go. Begin your reply with a line that starts with 🔊.\n\n</system-reminder>"
        )
    };
    let refused = "🎙 The user was asked aloud whether this call may run, and answered by voice instead of approving it. Speech-to-text can mishear.\n\nuse port 8080 instead\n\nThe call did not run. Do what they said.";
    transcript(
        w,
        &[
            json!({ "type": "user", "uuid": "u1", "timestamp": now_iso(-3000), "message": { "content": "Please set up the project with Vite." } }),
            json!({ "type": "assistant", "uuid": "a1", "timestamp": now_iso(-2990), "message": { "id": "m1", "content": [{ "type": "text", "text": "On it. Setting up Vite." }] } }),
            json!({ "type": "assistant", "uuid": "a2", "timestamp": now_iso(-2989), "message": { "id": "m1", "content": [{ "type": "tool_use", "name": "Bash", "input": { "command": "npm create vite" } }] } }),
            json!({ "type": "user", "uuid": "u2", "timestamp": now_iso(-2980), "message": { "content": [{ "type": "tool_result", "content": "SECRET TOOL OUTPUT" }] } }),
            json!({ "type": "user", "uuid": "u3", "timestamp": now_iso(-2900), "message": { "content": wrap("Stop", "use Postgres instead") } }),
            json!({ "type": "attachment", "uuid": "q1", "timestamp": now_iso(-2800), "attachment": { "type": "queued_command", "prompt": wrap("PostToolUse:Bash", "also add a README"), "origin": { "kind": "task-notification" } } }),
            json!({ "type": "attachment", "uuid": "q2", "timestamp": now_iso(-2790), "attachment": { "type": "queued_command", "prompt": "<task-notification>\n<summary>Background command finished</summary>\n</task-notification>", "origin": { "kind": "task-notification" } } }),
            json!({ "type": "attachment", "uuid": "q3", "timestamp": now_iso(-2785), "attachment": { "type": "hook_additional_context", "content": ["🎙 Voice mode is on. Speak as you go."] } }),
            json!({ "type": "user", "uuid": "u4", "timestamp": now_iso(-2780), "isMeta": true, "message": { "content": "Base directory for this skill: /x" } }),
            json!({ "type": "user", "uuid": "u5", "timestamp": now_iso(-2770), "message": { "content": "<task-notification>\n<summary>Agent finished</summary>\n</task-notification>" } }),
            json!({ "type": "user", "uuid": "u5b", "timestamp": now_iso(-2765), "origin": { "kind": "task-notification" }, "message": { "content": "The helper agent finished: SECRET REPORT" } }),
            json!({ "type": "assistant", "uuid": "a3", "timestamp": now_iso(-2760), "isSidechain": true, "message": { "id": "m9", "content": [{ "type": "text", "text": "a helper agent's own words" }] } }),
            json!({ "type": "user", "uuid": "u6", "timestamp": now_iso(-2750), "pluginPrompt": { "name": "parley", "text": "check the logs please" }, "message": { "content": "The parley plugin sent a message:\ncheck the logs please\n\nThis is how Claude Code surfaces a prompt a plugin submits." } }),
            json!({ "type": "user", "uuid": "u7", "timestamp": now_iso(-2740), "message": { "content": [{ "type": "tool_result", "is_error": true, "content": refused }] } }),
            json!({ "type": "user", "uuid": "u8", "timestamp": now_iso(-2730), "message": { "content": "<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>src/auth</command-args>" } }),
            json!({ "type": "user", "uuid": "u9", "timestamp": now_iso(-2720), "message": { "content": [{ "type": "text", "text": "[Request interrupted by user]" }] } }),
            json!({ "type": "assistant", "uuid": "a4", "timestamp": now_iso(-2700), "message": { "id": "m2", "content": [{ "type": "text", "text": "🔊 Done. The project runs on port 8080." }] } }),
            // What the record already holds, as Claude Code saw it.
            json!({ "type": "user", "uuid": "u10", "timestamp": now_iso(-300), "message": { "content": "fix the flaky login test" } }),
        ],
    )
}

#[test]
fn the_backfill_takes_the_messages_before_the_record_unwrapped_and_nothing_else_and_export_has_it() {
    let w = quiet_world(&Mock::start(vec![pcm(100)], vec![]), "", &[]);
    w.turn_on(SID);
    keep(&w, &[("you", "fix the flaky login test", "steer", 300), ("claude", "Fixed. It was a missing await.", "spoken", 200)]);
    let path = claude_code_transcript(&w);
    std::fs::write(w.state(&format!("{SID}.transcript")), &path).unwrap();
    let out = w.run(&["record", "export"], "");
    assert_eq!(out.code, 0, "{}", out.stderr);
    let rows: Vec<Value> = out.stdout.lines().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect();
    let brief: Vec<(&str, &str, &str, &str)> = rows
        .iter()
        .map(|r| (r["role"].as_str().unwrap(), r["via"].as_str().unwrap(), r["as"].as_str().or(r["route"].as_str()).unwrap_or(""), r["text"].as_str().unwrap()))
        .collect();
    assert_eq!(
        brief,
        [
            ("user", "transcript", "typed", "Please set up the project with Vite."),
            ("assistant", "transcript", "", "On it. Setting up Vite."),
            ("user", "transcript", "spoken", "use Postgres instead"),
            ("user", "transcript", "spoken", "also add a README"),
            ("user", "transcript", "spoken", "check the logs please"),
            ("user", "transcript", "spoken", "use port 8080 instead"),
            ("user", "transcript", "typed", "/review src/auth"),
            ("assistant", "transcript", "", "🔊 Done. The project runs on port 8080."),
            ("user", "spoken", "delivered", "fix the flaky login test"),
            ("assistant", "display", "", "Fixed. It was a missing await."),
        ],
        "{}",
        out.stdout
    );
    assert_eq!(rows[1]["message_id"], "m1");
    for never in ["SECRET", "helper agent", "Base directory", "task-notification", "Speak as you go", "Voice mode is on", "interrupted", "plugin sent"] {
        assert!(!out.stdout.contains(never), "{never}: {}", out.stdout);
    }
    // As a transcript to read, marked; only the record with --record-only; a window with --since.
    let md = w.run(&["record", "export", "--format", "md"], "").stdout;
    assert!(md.contains("**You** (spoken, from Claude Code's transcript)") && md.contains("> use Postgres instead\n"), "{md}");
    assert!(md.contains("**Claude** (from Claude Code's transcript)"), "{md}");
    let own = w.run(&["record", "export", "--record-only"], "").stdout;
    assert_eq!(own.lines().count(), 3, "{own}");
    let since = format!("{}Z", &now_iso(-1000)[..19]);
    let late = w.run(&["record", "export", "--since", &since], "").stdout;
    assert_eq!(late.lines().count(), 3, "{late}");
    assert_eq!(w.run(&["record", "export", "--since", "yesterday"], "").code, 1);
    // The recap reads the same, in the same order.
    fake_model(&w, "We set it up.\n---\n## The session, from the start\n- it");
    assert_eq!(w.run(&["recap"], &json!({ "sid": SID, "lang": "en" }).to_string()).code, 0);
    let call = &calls(&w)[0];
    assert!(call.contains("] user, typed (from Claude Code's transcript): Please set up the project with Vite.\n"), "{call}");
    assert!(call.contains("] user, spoken (from Claude Code's transcript): use Postgres instead\n"), "{call}");
    assert!(
        call.find("Please set up").unwrap() < call.find("use port 8080").unwrap() && call.find("use port 8080").unwrap() < call.find("flaky login").unwrap()
    );
    assert_eq!(call.matches("fix the flaky login test").count(), 1, "{call}");
    assert!(!call.contains("SECRET") && call.contains("The voice mode's own record begins at"), "{call}");
    // Forgotten at the user's word: nothing from before comes back from the transcript.
    std::fs::write(w.state(&format!("{SID}.forgotten")), (now_ms() - 2_850_000).to_string()).unwrap();
    let after = w.run(&["record", "export"], "").stdout;
    assert!(!after.contains("Please set up") && !after.contains("use Postgres") && after.contains("also add a README"), "{after}");
}

#[test]
fn a_compacted_transcript_gives_its_summary_labelled_and_only_when_the_messages_are_gone() {
    let w = quiet_world(&Mock::start(vec![pcm(100)], vec![]), "", &[]);
    w.turn_on(SID);
    keep(&w, &[("you", "now bump the version", "steer", 60)]);
    let summary = "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.\n\n<system-reminder>\n<tools-used-before-summary>Bash</tools-used-before-summary>\n</system-reminder>\nSummary:\n1. Primary Request: the user asked for a calendar app.";
    let compacted = |early: bool| {
        let mut lines = Vec::new();
        if early {
            lines.push(json!({ "type": "user", "uuid": "u0", "timestamp": now_iso(-5000), "message": { "content": "Build me a calendar app." } }));
        }
        lines.push(json!({ "type": "system", "subtype": "compact_boundary", "timestamp": now_iso(-4000), "content": "Conversation compacted" }));
        lines.push(json!({ "type": "user", "uuid": "c1", "timestamp": now_iso(-4000), "isCompactSummary": true, "isVisibleInTranscriptOnly": true, "message": { "content": summary } }));
        lines.push(json!({ "type": "user", "uuid": "u1", "timestamp": now_iso(-3000), "message": { "content": "Add a month view." } }));
        lines
    };
    // Only the summary is left of the start: it is taken, and said to be a summary.
    let path = transcript(&w, &compacted(false));
    std::fs::write(w.state(&format!("{SID}.transcript")), &path).unwrap();
    let rows: Vec<Value> = w.run(&["record", "export"], "").stdout.lines().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((rows[0]["role"].as_str(), rows[0]["via"].as_str(), rows[0]["kind"].as_str()), (Some("system"), Some("transcript"), Some("compaction summary")));
    let text = rows[0]["text"].as_str().unwrap();
    assert!(text.ends_with("1. Primary Request: the user asked for a calendar app.") && !text.contains("tools-used"), "{text}");
    assert_eq!(rows[1]["text"], "Add a month view.");
    let md = w.run(&["record", "export", "--format", "md"], "").stdout;
    assert!(
        md.contains("*Claude Code's summary of the conversation before this point (it compacted it, and the messages are gone), from Claude Code's transcript"),
        "{md}"
    );
    fake_model(&w, "We built it.\n---\n## The session, from the start\n- it");
    assert_eq!(w.run(&["recap"], &json!({ "sid": SID, "lang": "en" }).to_string()).code, 0);
    let call = &calls(&w)[0];
    assert!(call.contains("] Claude Code's own summary of the conversation before this point, written when it compacted it (the messages it stands for are not here): This session"), "{call}");
    assert!(call.contains("Claude Code compacted the conversation, and its transcript no longer holds the messages before"), "{call}");
    // The messages are still in the file before it, as Claude Code keeps them: no summary.
    let path = transcript(&w, &compacted(true));
    std::fs::write(w.state(&format!("{SID}.transcript")), &path).unwrap();
    let out = w.run(&["record", "export"], "").stdout;
    assert!(out.contains("Build me a calendar app.") && !out.contains("compaction summary") && !out.contains("Primary Request"), "{out}");
}
