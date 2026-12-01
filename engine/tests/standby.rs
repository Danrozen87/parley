//! The standby (2.7.0): one ear for every session, waking, presence and the fleet.
//!
//! The standby reads the microphone file as listeners do; a recording that ended is opened
//! again only when the file changes, so a test feeds it one utterance at a time by writing
//! `mic.raw` anew. Its local recogniser is a stand-in `whisper-cli` that says whatever
//! `whisper.say` holds, and writes down each call.

mod common;
use common::*;
use serde_json::json;
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, Instant};

const SHOP: &str = "5b1c0f2e-0000-4000-8000-00000000shop";

/// A world with the standby on and a local recogniser that hears `whisper.say`.
fn standby_world(mock: &Mock, config: &str, mic: &[u8]) -> World {
    let w = World::new(Some(mock), &format!("standby = on\n{config}"), mic);
    w.fake("whisper-cli", "args >> $T/whisper.args\nwrite {after:-of}.json {\"result\":{\"language\":\"en\"}}\nprintfile $T/whisper.say");
    std::fs::write(w.dir.join("model.bin"), "x").unwrap();
    std::fs::write(w.dir.join("config"), format!("{}\nwhisper_model = {}\n", w.read("config"), w.dir.join("model.bin").display())).unwrap();
    w
}

fn hears(w: &World, words: &str) {
    std::fs::write(w.dir.join("whisper.say"), format!("{words}\n")).unwrap();
}

/// One short utterance, fed to the standby by writing the microphone file anew.
fn speak(w: &World, words: &str) {
    hears(w, words);
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(400), Talk(900), Quiet(1500)])).unwrap();
}

fn start_standby(w: &World) -> Child {
    w.spawn(&["standby"], "{\"why\":\"a test\"}")
}

fn listening(w: &World) {
    wait_for("the standby to listen", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.ends_with(" standby")));
}

fn whisper_calls(w: &World) -> usize {
    w.read("whisper.args").lines().count()
}

/// A strip for `sid` that takes what is left in its inbox, as Claude Code's would.
fn strip_for(w: &World, sid: &str) -> std::thread::JoinHandle<String> {
    let (inbox, taken, sign) = (w.state(&format!("{sid}.inbox")), w.state(&format!("{sid}.taken")), w.state(&format!("{sid}.strip")));
    std::thread::spawn(move || {
        for _ in 0..800 {
            let _ = touch(&sign);
            if let Some((id, said)) = std::fs::read_to_string(&inbox).ok().and_then(|t| t.split_once('\n').map(|(a, b)| (a.to_string(), b.to_string()))) {
                std::fs::write(&taken, &id).unwrap();
                return said.trim().to_string();
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        String::new()
    })
}

/// A session that went to sleep: voice mode off by voice, in `cwd`.
fn asleep(w: &World, sid: &str, cwd: &str) {
    let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() + 600_000;
    std::fs::write(w.state(&format!("{sid}.offvoice")), format!("{until}\n{cwd}")).unwrap();
}

/// A session's strip announced itself a moment ago.
fn present(w: &World, sid: &str, cwd: &str, working: bool) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let here = json!({ "sid": sid, "cwd": cwd, "surface": "terminal", "fullscreen": false, "working": working, "focus": null, "at": now });
    std::fs::write(w.state(&format!("{sid}.here")), here.to_string()).unwrap();
}

fn end_all(w: &World, standby: &mut Child) {
    w.run(&["off"], "");
    assert!(exited_within(standby, 5).is_some(), "the standby ends with a typed off for all: {}", w.log());
}

fn files(w: &World, prefix: &str) -> Vec<PathBuf> {
    std::fs::read_dir(w.state("")).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(prefix)).collect()
}

#[test]
fn a_listener_that_reaches_its_idle_cap_starts_the_standby() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    // Played at a real microphone's pace, and longer than the idle cap of about two seconds.
    let w = standby_world(&mock, "idle_minutes = 0.03", &audio(&[Quiet(6000)])).unset("PARLEY_FAST");
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "{}", out.stderr);
    // Started with the first finished turn, it waited while the listener held the microphone,
    // and takes it once the idle cap let go of it.
    assert!(w.log().contains("nothing has happened for a long while"), "{}", w.log());
    wait_for("the standby to run", || w.log().contains("standby: running"));
    listening(&w);
    w.run(&["off"], "");
    wait_for("the standby to end", || w.log().contains("standby: ended"));
    assert!(w.log().contains("standby: ended (no session with voice mode is left)"), "{}", w.log());
}

#[test]
fn the_wake_phrase_restores_defaults_and_opens_the_floor() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Thank you.")]);
    let w = standby_world(&mock, "", &[]);
    asleep(&w, SID, "/work/parley");
    std::fs::write(w.state(&format!("{SID}.mute")), "").unwrap();
    let mut standby = start_standby(&w);
    listening(&w);
    let began = Instant::now();
    speak(&w, "Claude, wake up.");
    wait_for("the floor", || w.log().contains("an open floor without a hook, for a session woken by voice"));
    let first_sound = when("the sign of life", || !mock.spoken().is_empty());
    assert!(w.state(&format!("{SID}.on")).exists() && !w.state(&format!("{SID}.mute")).exists() && !w.state(&format!("{SID}.offvoice")).exists());
    assert_eq!(w.read(&format!("state/{SID}.on")), "/work/parley", "back on in its own folder");
    let pool = ["I'm here.", "Back with you.", "Here. Go ahead.", "I'm listening."];
    assert!(pool.contains(&mock.spoken()[0].as_str()), "{:?}", mock.spoken());
    assert_eq!(whisper_calls(&w), 1, "the wake word was heard on this computer");
    assert!(mock.stt().iter().all(|r| r.at > mock.tts()[0].at), "nothing went to the cloud before the floor opened");
    eprintln!("wake to first sound (sign of life asked of the voice): {} ms", (first_sound - began).as_millis());
    assert!(w.log().contains("woken (voice), its sign of life from the pool") && w.log().contains("switch: voice-on, from voice"), "{}", w.log());
    end_all(&w, &mut standby);
}

#[test]
fn the_name_and_a_sentence_in_one_breath_reach_the_front_session_as_its_prompt() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, run the tests again.")]);
    let w = standby_world(&mock, "", &[]);
    asleep(&w, SID, "/work/parley");
    let strip = strip_for(&w, SID);
    let mut standby = start_standby(&w);
    listening(&w);
    speak(&w, "Claude, run the tests again.");
    assert_eq!(strip.join().unwrap(), "run the tests again.", "the words, without the name, as a prompt of the user's own");
    assert_eq!(mock.stt().len(), 1, "the whole breath went to the real recogniser once");
    assert!(w.state(&format!("{SID}.on")).exists(), "the session is back on");
    assert!(mock.spoken().is_empty(), "with one session there is nothing to name: the got-it sound");
    end_all(&w, &mut standby);
}

#[test]
fn speech_in_standby_that_is_not_a_call_is_dropped_and_never_sent_anywhere() {
    let mock = Mock::start(vec![pcm(100)], vec![h("never")]);
    let w = standby_world(&mock, "", &[]);
    w.turn_on(SID);
    let mut standby = start_standby(&w);
    listening(&w);
    speak(&w, "so I told him the meeting is at three");
    wait_for("the drop", || w.log().contains("standby: dropped (9 words)"));
    // A long one: only its start is looked at here, and it is dropped too.
    hears(&w, "and then we went to the shop");
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(400), Talk(5000), Quiet(1500)])).unwrap();
    wait_for("the long drop", || w.log().contains("too long for a call"));
    assert_eq!(whisper_calls(&w), 2);
    assert!(mock.stt().is_empty() && mock.tts().is_empty(), "nothing went to the cloud, nothing was said");
    assert!(!w.log().contains("meeting") && !w.log().contains("shop"), "nothing heard is logged");
    assert!(files(&w, &format!("{SID}.record")).is_empty() || !w.read(&format!("state/{SID}.record")).contains("meeting"), "nothing heard is kept");
    assert!(!files(&w, "utt-").iter().any(|p| p.exists()), "no audio is left behind");
    end_all(&w, &mut standby);
}

#[test]
fn without_a_local_recogniser_only_short_utterances_go_to_the_cloud() {
    let mock = Mock::start(vec![pcm(100)], vec![h("we should grab lunch")]);
    let w = World::new(Some(&mock), "standby = on", &[]);
    w.turn_on(SID);
    let mut standby = start_standby(&w);
    listening(&w);
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(400), Talk(5000), Quiet(1500)])).unwrap();
    wait_for("the long drop", || w.log().contains("too long to send for a call"));
    assert!(mock.stt().is_empty(), "a long utterance is never sent");
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(400), Talk(900), Quiet(1500)])).unwrap();
    wait_for("the short drop", || w.log().contains("standby: dropped (4 words)"));
    assert_eq!(mock.stt().len(), 1, "a short one is, within the cloud window");
    let status = w.run(&["status"], "").stdout;
    assert!(status.contains("short utterances (about 3 s) go to ElevenLabs"), "{status}");
    end_all(&w, &mut standby);
}

#[test]
fn what_needs_me_is_answered_from_the_sessions_state_without_a_model() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, what needs me?")]);
    let w = standby_world(&mock, "", &[]);
    w.turn_on(SID);
    std::fs::write(w.state(&format!("{SID}.on")), "/work/parley").unwrap();
    std::fs::write(w.state(&format!("{SHOP}.on")), "/work/shop").unwrap();
    present(&w, SID, "/work/parley", false);
    present(&w, SHOP, "/work/shop", false);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    std::fs::write(w.state(&format!("{SID}.asked")), format!("{} typed", now - 60_000)).unwrap();
    std::fs::write(w.state(&format!("{SID}.replied")), format!("{now}\nAll green, the tests pass.")).unwrap();
    touch(&w.state(&format!("{SHOP}.wait"))).unwrap();
    std::fs::write(w.state("front"), SID).unwrap();
    let mut standby = start_standby(&w);
    listening(&w);
    let began = Instant::now();
    speak(&w, "Claude, what needs me?");
    let first = when("the answer", || !mock.spoken().is_empty());
    assert_eq!(mock.spoken(), ["Shop is waiting on a yes. Parley finished: All green, the tests pass."]);
    assert!(w.log().contains("answered a question about the sessions (Needs), composed"), "{}", w.log());
    assert!(!w.dir.join("bin/claude").exists() && !w.log().contains("lane"), "no model was asked");
    eprintln!("fleet question, words fed to answer asked of the voice: {} ms", (first - began).as_millis());
    end_all(&w, &mut standby);
}

#[test]
fn words_go_to_the_front_session_or_the_one_they_name_and_a_working_one_gets_a_steer() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, tell the shop one to run the tests."), h("Claude, bump the version.")]);
    let w = standby_world(&mock, "", &[]);
    std::fs::write(w.state(&format!("{SID}.on")), "/work/parley").unwrap();
    std::fs::write(w.state(&format!("{SHOP}.on")), "/work/shop").unwrap();
    present(&w, SID, "/work/parley", false);
    present(&w, SHOP, "/work/shop", false);
    std::fs::write(w.state("front"), SID).unwrap();
    let shop = strip_for(&w, SHOP);
    let mut standby = start_standby(&w);
    listening(&w);
    let began = Instant::now();
    speak(&w, "Claude, tell the shop one to run the tests.");
    assert_eq!(shop.join().unwrap(), "run the tests.", "the named session got it as its own prompt");
    let receipt = when("the receipt", || !mock.spoken().is_empty());
    assert_eq!(mock.spoken(), ["Shop: on it."], "with two sessions open, the receipt names where it went");
    eprintln!("target receipt asked of the voice after the words were fed: {} ms", (receipt - began).as_millis());
    assert_eq!(w.read("state/front"), SHOP, "the session spoken to is now in front");

    // Now shop is at work, and it is in front: words with no name go to it, as a steer.
    touch(&w.state(&format!("{SHOP}.work"))).unwrap();
    present(&w, SHOP, "/work/shop", true);
    present(&w, SID, "/work/parley", false);
    wait_for("the standby to listen again", || w.log().matches("standby: listening for the name").count() >= 1);
    speak(&w, "Claude, bump the version.");
    let ok = std::panic::catch_unwind(|| wait_for("the steer", || w.state(&format!("{SHOP}.steer")).exists()));
    assert!(ok.is_ok(), "{}", w.log());
    assert_eq!(w.read(&format!("state/{SHOP}.steer")), "bump the version.");
    // Its next tool call hands it to Claude as the user's, once.
    let hook = w.hook(json!({ "session_id": SHOP, "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": {}, "cwd": "/work/shop" }));
    assert_eq!(hook.code, 2, "{}", hook.stderr);
    assert!(hook.stderr.contains("while you were working") && hook.stderr.contains("\n\nbump the version.\n\n"), "{}", hook.stderr);
    assert!(!w.state(&format!("{SHOP}.steer")).exists());
    end_all(&w, &mut standby);
}

#[test]
fn a_typed_off_for_all_or_the_hours_running_out_ends_the_standby() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = standby_world(&mock, "standby_hours = 0.0015", &[]);
    w.turn_on(SID);
    let mut standby = start_standby(&w);
    listening(&w);
    assert!(exited_within(&mut standby, 15).is_some(), "it ends by itself after standby_hours");
    assert!(w.log().contains("standby: ended (standby_hours since parley was last used)"), "{}", w.log());
    assert!(w.state(&format!("{SID}.on")).exists(), "the session itself is untouched");

    // And a second one at a time is never started.
    let w2 = standby_world(&mock, "", &[]);
    asleep(&w2, SID, "/work/parley");
    let mut first = start_standby(&w2);
    listening(&w2);
    let mut second = start_standby(&w2);
    assert_eq!(exited_within(&mut second, 3), Some(0), "one standby per machine");
    end_all(&w2, &mut first);
    assert!(w2.log().contains("standby: ended (no session with voice mode is left)"), "{}", w2.log());
}

#[test]
fn a_microphone_that_goes_away_is_tried_again_until_it_is_back() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = standby_world(&mock, "", &[]);
    asleep(&w, SID, "/work/parley");
    std::fs::remove_file(w.dir.join("mic.raw")).unwrap();
    let mut standby = start_standby(&w);
    wait_for("two failed attempts", || w.log().contains("attempt 2"));
    assert!(w.log().contains("standby: the microphone could not be opened"), "{}", w.log());
    speak(&w, "Claude, wake up.");
    wait_for("the microphone to be back", || w.log().contains("standby: the microphone is back"));
    wait_for("the wake", || w.state(&format!("{SID}.on")).exists());
    end_all(&w, &mut standby);
}

#[test]
fn a_session_not_in_front_is_silent_while_it_works_and_names_itself_when_done() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = World::new(Some(&mock), "", &audio(&[Quiet(1500)]));
    w.turn_on(SID);
    std::fs::write(w.state(&format!("{SHOP}.on")), "/work/shop").unwrap();
    std::fs::write(w.state("front"), SHOP).unwrap();
    // A line for the ear in the middle of its work: not said, and not claimed.
    let shown = json!({ "session_id": SID, "hook_event_name": "MessageDisplay", "message_id": "m1", "delta": "🔊 Looking at the login test now.\n", "final": true, "cwd": "/work/proj" });
    assert_eq!(w.hook(shown).code, 0);
    std::thread::sleep(Duration::from_millis(500));
    assert!(mock.spoken().is_empty(), "not in front: silent mid-turn");
    // Its closing line, with its name before it.
    assert_eq!(w.stop("🔊 Fixed, the tests pass.").code, 0);
    assert_eq!(mock.spoken(), ["proj: Fixed, the tests pass."]);
    // Another session not in front, done within 20 seconds: one unprompted line at a time.
    let other = "6c2d1a3f-0000-4000-8000-0000000notes";
    std::fs::write(w.state(&format!("{other}.on")), "/work/notes").unwrap();
    let out = w.hook(json!({ "session_id": other, "hook_event_name": "Stop", "cwd": "/work/notes", "last_assistant_message": "🔊 Notes are sorted.", "stop_hook_active": false }));
    assert_eq!(out.code, 0);
    assert_eq!(mock.spoken(), ["proj: Fixed, the tests pass."], "held: it stays news for \"what needs me?\"");
    assert!(w.read(&format!("state/{other}.replied")).contains("Notes are sorted."));
}
