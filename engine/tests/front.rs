//! The session in front, by voice (front.rs): the voice moved to another session from a
//! session's own listener and from the standby, the sessions named and "Which one?" with
//! each kind of answer, words handed to another session while the voice stays, news from a
//! session not in front said once, and a word back when the microphone is off.
//!
//! Two sessions: this one (`SID`, the folder `parley`) and `SHOP`. A session's strip is
//! stood in for by its presence record, written to last ten minutes, and by `strip_for`,
//! which takes what is left in its inbox as Claude Code's strip would.

mod common;
use common::*;
use serde_json::json;
use std::process::Child;
use std::time::Duration;

const SHOP: &str = "5b1c0f2e-0000-4000-8000-00000000shop";
const RECIPES: &str = "5b1c0f2e-0000-4000-8000-0000recipes";
const APP: &str = "5b1c0f2e-0000-4000-8000-000000000app";

/// A session's strip draws, for the next ten minutes.
fn present(w: &World, sid: &str, cwd: &str, working: bool) {
    let here = json!({ "sid": sid, "cwd": cwd, "surface": "terminal", "fullscreen": false, "working": working, "focus": null, "at": now() + 600_000 });
    std::fs::write(w.state(&format!("{sid}.here")), here.to_string()).unwrap();
}

/// A strip for `sid` that takes what is left in its inbox, as Claude Code's would.
fn strip_for(w: &World, sid: &str) -> std::thread::JoinHandle<String> {
    let (inbox, taken, sign) = (w.state(&format!("{sid}.inbox")), w.state(&format!("{sid}.taken")), w.state(&format!("{sid}.strip")));
    std::thread::spawn(move || {
        for _ in 0..1200 {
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

/// Two sessions with voice mode on and their strips drawing: this one in front, shop idle.
fn two(w: &World) {
    std::fs::write(w.state(&format!("{SID}.on")), "/work/parley").unwrap();
    std::fs::write(w.state(&format!("{SHOP}.on")), "/work/shop").unwrap();
    present(w, SID, "/work/parley", false);
    present(w, SHOP, "/work/shop", false);
    std::fs::write(w.state("front"), SID).unwrap();
}

fn front(w: &World) -> String {
    std::fs::read_to_string(w.state("front")).unwrap_or_default()
}

fn stop(w: &World, sid: &str) -> Out {
    w.hook(json!({ "session_id": sid, "hook_event_name": "Stop", "cwd": "/work/parley", "last_assistant_message": "🔊 Done.", "stop_hook_active": false }))
}

fn work(w: &World, sid: &str) -> Child {
    w.spawn(
        &["hook"],
        &json!({ "session_id": sid, "hook_event_name": "PostToolUse", "cwd": "/work/parley", "tool_name": "Bash", "tool_input": {} }).to_string(),
    )
}

// ───────────────────────── from a session's own listener ─────────────────────────

#[test]
fn switching_from_a_listener_moves_the_front_and_the_microphone_and_the_old_one_goes_quiet() {
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(1500), Talk(900), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, switch to shop."), h("run the tests")]);
    let w = World::new(Some(&mock), "heartbeat = off", &mic);
    two(&w);
    let shop = strip_for(&w, SHOP);
    let out = stop(&w, SID);
    assert_eq!(out.code, 0, "nothing for this session: {}", w.log());
    assert_eq!(front(&w), SHOP);
    assert_eq!(std::fs::read_to_string(w.state("front.last")).unwrap(), SID, "the one before is kept for \"back to the last one\"");
    // Shop's own floor says where the voice is and takes the microphone: what is said next is shop's.
    assert_eq!(shop.join().unwrap(), "run the tests", "{}", w.log());
    wait_for("the receipt", || mock.spoken().len() >= 2);
    assert_eq!(mock.spoken()[..2], ["Done.", "You're with shop now."]);
    let log = w.log();
    assert!(
        log.contains("the voice moved to another session (voice), with a floor of its own") && log.contains("this listener lets go of the microphone"),
        "{log}"
    );
    assert!(!log.contains("shop") && !log.contains("run the tests"), "never the words, nor the session's name: {log}");

    // This session, now behind, does not take the microphone from shop's listener while it
    // works. Shop's floor may still have it; once it ends, the test holds it in shop's name.
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(w.state("mic.lock")).unwrap();
    wait_for("shop's floor to end", || lock.try_lock().is_ok());
    std::fs::write(w.state("mic.holder"), format!("1 {SHOP}")).unwrap();
    let mut child = work(&w, SID);
    assert_eq!(exited_within(&mut child, 5), Some(0));
    assert!(!std::fs::read_to_string(w.state("mic.holder")).unwrap_or_default().ends_with(SID), "the old one stays quiet");
}

#[test]
fn a_click_on_a_row_of_the_strips_list_moves_the_voice_and_closes_every_list() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = World::new(Some(&mock), "heartbeat = off", &[]);
    two(&w);
    for sid in [SID, SHOP] {
        std::fs::write(w.state(&format!("{sid}.picker")), now().to_string()).unwrap();
    }
    assert_eq!(w.run(&["switch", SHOP, "front"], "").code, 0);
    assert_eq!(front(&w), SHOP);
    for sid in [SID, SHOP] {
        assert_eq!(w.read(&format!("state/{sid}.picker")), "0", "every list closes once the voice has moved");
    }
    assert!(w.log().contains("the voice moved to another session (strip), with a floor of its own"), "{}", w.log());
    // Shop's own floor says where the voice is.
    wait_for("the receipt", || mock.spoken().iter().any(|s| s == "You're with shop now."));
}

#[test]
fn switching_to_a_session_at_work_is_said_here_and_its_next_step_listens() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, switch to the shop session."), h("Mm.")]);
    let w = World::new(Some(&mock), "heartbeat = off", &one_utterance());
    two(&w);
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    touch(&w.state(&format!("{SHOP}.work"))).unwrap();
    present(&w, SHOP, "/work/shop", true);
    let mut mine = work(&w, SID);
    assert_eq!(exited_within(&mut mine, 15), Some(0), "{}", w.log());
    assert_eq!(mock.spoken(), ["You're with shop now. It's working."]);
    assert_eq!(front(&w), SHOP);
    // Shop's next step listens: it takes the microphone.
    let theirs = work(&w, SHOP);
    wait_for("shop's listener", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|h| h.ends_with(SHOP)));
    drop(finish(theirs, 20));
}

#[test]
fn which_sessions_lists_them_and_the_second_one_is_taken() {
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(4000), Talk(700), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, which sessions do I have?"), h("the second one"), h("Mm.")]);
    let w = World::new(Some(&mock), "heartbeat = off", &mic);
    two(&w);
    touch(&w.state(&format!("{SHOP}.wait"))).unwrap();
    let out = stop(&w, SID);
    assert_eq!(out.code, 0, "{}", w.log());
    wait_for("the receipt", || mock.spoken().len() >= 3);
    let spoken = mock.spoken();
    assert_eq!(spoken[1], "You have shop, which is waiting on a yes, and parley, which is free. Which one?", "what needs you first: {spoken:?}");
    assert_eq!(spoken[2], "You're with parley already.", "the second one in the list: this one");
    assert!(!w.state("front.ask").exists());
}

#[test]
fn words_that_pick_no_session_after_which_one_go_on_as_if_nothing_had_been_asked() {
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(4000), Talk(900), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, which sessions do I have?"), h("okay, run the tests")]);
    let w = World::new(Some(&mock), "heartbeat = off", &mic);
    two(&w);
    let out = stop(&w, SID);
    assert_eq!(mock.spoken().len(), 2, "not asked again: {:?}", mock.spoken());
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("okay, run the tests"), "{}", out.stderr);
    assert!(!w.state("front.ask").exists() && front(&w) == SID);
}

#[test]
fn an_answer_in_words_the_rules_do_not_know_is_read_by_the_small_model() {
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(4000), Talk(1200), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, which sessions do I have?"), h("whichever is waiting for me"), h("Mm.")]);
    let w = World::new(Some(&mock), "heartbeat = off\nwake = smart", &mic);
    w.fake_lane("ignore", "case <choose> => 0 shop");
    two(&w);
    touch(&w.state(&format!("{SHOP}.wait"))).unwrap();
    let out = stop(&w, SID);
    assert_eq!(out.code, 0, "{}", w.log());
    wait_for("the receipt", || mock.spoken().len() >= 3);
    assert_eq!(mock.spoken()[2], "You're with shop now. It's waiting on a yes.", "{:?}", mock.spoken());
    assert!(w.read("lane.stdin").contains("<choose>\\nwhichever is waiting for me\\n</choose>"), "{}", w.read("lane.stdin"));
    assert!(w.log().contains("the small model read an answer parley could not: choice 1"), "{}", w.log());
    assert!(!w.log().contains("whichever"), "{}", w.log());
}

#[test]
fn never_mind_drops_the_question_and_silence_lets_it_lapse_with_nothing_done() {
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(4000), Talk(700), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, switch session."), h("never mind")]);
    let w = World::new(Some(&mock), "heartbeat = off", &mic);
    two(&w);
    stop(&w, SID);
    assert_eq!(mock.spoken()[1..], ["You have parley, which is free, and shop, which is free. Which one?", "Okay, nothing changes."]);
    assert_eq!(front(&w), SID);

    // No answer at all: the question lapses, and a later "shop" is not taken as one.
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(3000)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, switch session.")]);
    let w = World::new(Some(&mock), "heartbeat = off", &mic).unset("PARLEY_FAST");
    two(&w);
    let child = w.spawn(
        &["hook"],
        &json!({ "session_id": SID, "hook_event_name": "Stop", "cwd": "/work/parley", "last_assistant_message": "🔊 Done.", "stop_hook_active": false })
            .to_string(),
    );
    wait_for("the question", || w.state("front.ask").exists());
    let path = w.state("front.ask");
    let mut asked: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    asked["at"] = json!(now() - 60_000);
    replace_file(&path, &asked.to_string());
    wait_for("the lapse", || w.log().contains("\"which session?\" had no answer: nothing was done"));
    drop(finish(child, 20));
    assert_eq!(front(&w), SID);
    assert!(!w.state("front.ask").exists());
}

#[test]
fn words_for_another_session_reach_it_idle_or_working_and_the_voice_stays() {
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(3500), Talk(1200), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, tell shop to run the tests."), h("Claude, ask shop to bump the version.")]);
    let w = World::new(Some(&mock), "heartbeat = off", &mic);
    two(&w);
    let shop = strip_for(&w, SHOP);
    // The second sentence comes once shop is at work.
    let state = w.state("");
    let busy = std::thread::spawn(move || {
        for _ in 0..400 {
            if state.join(format!("{SHOP}.taken")).exists() {
                touch(&state.join(format!("{SHOP}.work"))).unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let out = stop(&w, SID);
    busy.join().unwrap();
    assert_eq!(out.code, 0, "nothing reached this session's Claude: {}", w.log());
    assert_eq!(shop.join().unwrap(), "run the tests.", "an idle session gets them as a prompt of the user's own");
    assert_eq!(std::fs::read_to_string(w.state(&format!("{SHOP}.steer"))).unwrap(), "bump the version.", "one at work at its next step");
    assert_eq!(mock.spoken(), ["Done.", "Shop: on it.", "Shop: on it."]);
    assert_eq!(front(&w), SID, "the voice stayed");
    // The prompt the strip submits does not move it either.
    w.hook(json!({ "session_id": SHOP, "hook_event_name": "UserPromptSubmit", "cwd": "/work/shop", "prompt": "run the tests." }));
    assert_eq!(front(&w), SID);
    let rows = w.read(&format!("state/{SID}.record"));
    assert!(rows.contains("\"route\":\"another session\""), "{rows}");
    assert!(w.read(&format!("state/{SHOP}.record")).contains("run the tests."));
    let log = w.log();
    assert!(log.contains("words by voice went to another session (Prompt), and the voice stayed") && log.contains("(Steer), and the voice stayed"), "{log}");
    assert!(!log.contains("shop"), "never the session's name: {log}");
    assert!(!log.contains("run the tests") && !log.contains("bump"), "{log}");
}

// ───────────────────────── news, said once ─────────────────────────

#[test]
fn another_sessions_news_is_said_once_in_a_quiet_moment_and_take_me_there_goes_there() {
    let mic = audio(&[Quiet(7000), Talk(900), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("take me there")]);
    let w = World::new(Some(&mock), "heartbeat = off", &mic).unset("PARLEY_FAST");
    two(&w);
    touch(&w.state(&format!("{SHOP}.wait"))).unwrap();
    let out = stop(&w, SID);
    assert_eq!(out.code, 0, "{}", w.log());
    wait_for("the receipt", || mock.spoken().len() >= 3);
    assert_eq!(mock.spoken()[..3], ["Done.", "Shop is waiting on a yes.", "You're with shop now. It's waiting on a yes."]);
    assert_eq!(mock.spoken().iter().filter(|s| s.as_str() == "Shop is waiting on a yes.").count(), 1);
    assert_eq!(front(&w), SHOP);
    assert!(w.state(&format!("{SHOP}.told")).exists(), "told once, never again");
    assert!(w.log().contains("said another session's news in a quiet moment"), "{}", w.log());
}

#[test]
fn after_another_sessions_news_a_yes_is_still_the_users_answer_to_claude() {
    let mic = audio(&[Quiet(7000), Talk(900), Quiet(2500)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("yes")]);
    let w = World::new(Some(&mock), "heartbeat = off", &mic).unset("PARLEY_FAST");
    two(&w);
    touch(&w.state(&format!("{SHOP}.wait"))).unwrap();
    let out = stop(&w, SID);
    assert_eq!(mock.spoken()[..2], ["Done.", "Shop is waiting on a yes."]);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("\n\nyes\n\n"), "{}", out.stderr);
    assert_eq!(front(&w), SID, "the voice stayed");
}

#[test]
fn a_session_behind_says_its_closing_line_and_leaves_the_microphone_to_the_one_in_front() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    two(&w);
    std::fs::write(w.state("front"), SHOP).unwrap();
    // The one in front is listening.
    std::fs::write(w.state("mic.holder"), format!("1 {SHOP}")).unwrap();
    let _held = hold_lock(&w.state("mic.lock"));
    let out = stop(&w, SID);
    assert_eq!(out.code, 0);
    assert_eq!(mock.spoken(), ["parley: Done."]);
    assert!(mock.stt().is_empty(), "it did not listen");
    let news: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(w.state("news")).unwrap()).unwrap();
    assert_eq!(news["sid"], SID, "\"take me there\" goes to it for a moment");
}

// ───────────────────────── from the standby ─────────────────────────

fn standby_world(mock: &Mock) -> World {
    let w = World::new(Some(mock), "standby = on", &[]);
    w.fake("whisper-cli", "args >> $T/whisper.args\nwrite {after:-of}.json {\"result\":{\"language\":\"en\"}}\nprintfile $T/whisper.say");
    std::fs::write(w.dir.join("model.bin"), "x").unwrap();
    std::fs::write(w.dir.join("config"), format!("{}\nwhisper_model = {}\n", w.read("config"), w.dir.join("model.bin").display())).unwrap();
    w
}

/// One short utterance to the standby; `n` is how many lines should have been said after it.
fn say_to(w: &World, mock: &Mock, words: &str, n: usize) {
    std::thread::sleep(Duration::from_millis(600));
    std::fs::write(w.dir.join("whisper.say"), format!("{words}\n")).unwrap();
    feed_mic(w, &audio(&[Quiet(400), Talk(900), Quiet(1500)]));
    wait_for(&format!("line {n}"), || mock.spoken().len() >= n);
}

fn end(w: &World, mut standby: Child) {
    w.run(&["off"], "");
    assert!(exited_within(&mut standby, 5).is_some(), "the standby ends: {}", w.log());
}

#[test]
fn from_the_standby_the_list_an_answer_without_the_name_and_back_to_the_last_one() {
    let mock =
        Mock::start(vec![pcm(100)], vec![h("Claude, which sessions do I have?"), h("Thank you."), h("Claude, back to the last session."), h("Thank you.")]);
    let w = standby_world(&mock);
    two(&w);
    let standby = start_standby(&w);
    say_to(&w, &mock, "Claude, which sessions do I have?", 1);
    assert_eq!(mock.spoken()[0], "You have parley, which is free, and shop, which is free. Which one?");
    // The answer needs no name, and goes no further than this question.
    say_to(&w, &mock, "shop", 2);
    assert_eq!(mock.spoken()[1], "You're with shop now.", "said by shop's own floor");
    assert_eq!(front(&w), SHOP);
    assert!(w.log().contains("an open floor without a hook"), "{}", w.log());
    // Shop's floor heard nothing for it and ended; the standby listens again.
    listening(&w);
    say_to(&w, &mock, "Claude, back to the last session.", 3);
    assert_eq!(mock.spoken()[2], "You're with parley now.");
    assert_eq!(front(&w), SID);
    end(&w, standby);
    assert!(!w.log().contains("which sessions"), "{}", w.log());
}

#[test]
fn from_the_standby_never_mind_and_an_answer_that_picks_none_ends_the_question() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, switch session."), h("Claude, switch session.")]);
    let w = standby_world(&mock);
    two(&w);
    let standby = start_standby(&w);
    say_to(&w, &mock, "Claude, switch session.", 1);
    say_to(&w, &mock, "never mind", 2);
    assert_eq!(mock.spoken()[1], "Okay, nothing changes.");
    say_to(&w, &mock, "Claude, switch session.", 3);
    std::thread::sleep(Duration::from_millis(600));
    std::fs::write(w.dir.join("whisper.say"), "banana bread\n").unwrap();
    feed_mic(&w, &audio(&[Quiet(400), Talk(900), Quiet(1500)]));
    wait_for("the answer", || w.log().contains("\"which session?\" got something else said: it goes on as it was"));
    assert_eq!(mock.spoken().len(), 3, "not asked again: {:?}", mock.spoken());
    assert!(!w.state("front.ask").exists());
    assert_eq!(front(&w), SID);
    end(&w, standby);
    assert!(!w.log().contains("banana"), "{}", w.log());
}

#[test]
fn from_the_standby_stop_stops_the_session_at_work_and_asks_which_when_several_work() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, stop."), h("Claude, stop.")]);
    let w = standby_world(&mock);
    two(&w);
    touch(&w.state(&format!("{SHOP}.work"))).unwrap();
    let standby = start_standby(&w);
    say_to(&w, &mock, "Claude, stop.", 1);
    assert_eq!(mock.spoken()[0], "Stopping shop at its next step.");
    assert!(w.state(&format!("{SHOP}.halt")).exists() && !w.state(&format!("{SID}.halt")).exists());
    // Two at work, and neither in front: named, and the one picked stops.
    std::fs::remove_file(w.state(&format!("{SHOP}.halt"))).unwrap();
    std::fs::write(w.state(&format!("{RECIPES}.on")), "/work/recipes").unwrap();
    present(&w, RECIPES, "/work/recipes", true);
    touch(&w.state(&format!("{RECIPES}.work"))).unwrap();
    say_to(&w, &mock, "Claude, stop.", 2);
    assert_eq!(mock.spoken()[1], "You have recipes, which is working, and shop, which is working. Which one?");
    say_to(&w, &mock, "shop", 3);
    assert_eq!(mock.spoken()[2], "Stopping shop at its next step.");
    assert!(w.state(&format!("{SHOP}.halt")).exists() && !w.state(&format!("{RECIPES}.halt")).exists());
    end(&w, standby);
}

// ───────────────────────── the microphone switched off ─────────────────────────

#[test]
fn spoken_to_by_name_with_the_microphone_off_the_user_hears_how_to_switch_it_on_once() {
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(1500), Talk(1200), Quiet(1500), Talk(900), Quiet(2500)]);
    let mock = Mock::start(
        vec![pcm(100)],
        vec![h("Claude, switch to the shop session please."), h("Claude, I want to switch to the shop session now."), h("so then we went home")],
    );
    let w = World::new(Some(&mock), "heartbeat = off", &mic);
    two(&w);
    touch(&w.state(&format!("{SID}.deaf"))).unwrap();
    let out = stop(&w, SID);
    assert_eq!(out.code, 0, "nothing reached Claude: {}", w.log());
    assert_eq!(mock.spoken(), ["Done.", "The microphone is off. Say mic on to turn it back on."], "once, and only for the name");
    assert_eq!(front(&w), SID, "nothing said with the microphone off is acted on");
    let record = w.read(&format!("state/{SID}.record"));
    assert!(!record.contains("shop session") && !record.contains("went home"), "{record}");
    let log = w.log();
    assert_eq!(log.matches("heard something with the microphone switched off: dropped").count(), 3, "{log}");
    assert!(!log.contains("shop session") && !log.contains("went home"), "{log}");
}

// ───────────────────────── words that are not for another session ─────────────────────────

#[test]
fn words_not_said_to_claude_never_reach_another_session_nor_move_the_voice() {
    for said in ["Shop, delete the old orders.", "In shop, delete the old orders.", "Tell shop to delete the old orders.", "Switch to shop."] {
        let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
        let w = World::new(Some(&mock), "heartbeat = off", &one_utterance());
        two(&w);
        touch(&w.state(&format!("{SID}.work"))).unwrap();
        let mut mine = work(&w, SID);
        assert_eq!(exited_within(&mut mine, 20), Some(0), "{said}: {}", w.log());
        assert!(!w.state(&format!("{SHOP}.steer")).exists() && !w.state(&format!("{SHOP}.inbox")).exists(), "{said}: {}", w.log());
        assert_eq!(front(&w), SID, "{said}");
    }
}

#[test]
fn coding_talk_said_to_claude_stays_with_this_session() {
    for said in ["Claude, have the other one return null instead.", "Claude, go back to the previous one.", "Claude, switch to the main branch."] {
        let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
        let w = World::new(Some(&mock), "heartbeat = off", &one_utterance());
        two(&w);
        let out = stop(&w, SID);
        assert_eq!(out.code, 2, "{said}: {}", w.log());
        assert!(out.stderr.contains(&said["Claude, ".len()..]), "{said}: {}", out.stderr);
        assert!(!w.state(&format!("{SHOP}.steer")).exists() && !w.state(&format!("{SHOP}.inbox")).exists(), "{said}");
        assert_eq!(front(&w), SID, "{said}");
    }
}

#[test]
fn the_small_model_is_never_asked_to_send_words_elsewhere_without_a_sign_from_the_rules() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, add a test for the apps page.")]);
    // Said once the small model is warm, so that it would have been asked in time.
    let w = World::new(Some(&mock), "heartbeat = off\nwake = smart", &audio(&[Quiet(3000), Talk(1200), Quiet(1500)])).unset("PARLEY_FAST");
    w.fake_lane("ignore", "case <current> => 0 tell | app | add a test for the page");
    std::fs::write(w.state(&format!("{SID}.on")), "/work/parley").unwrap();
    std::fs::write(w.state(&format!("{APP}.on")), "/work/app").unwrap();
    present(&w, SID, "/work/parley", false);
    present(&w, APP, "/work/app", false);
    std::fs::write(w.state("front"), SID).unwrap();
    let out = stop(&w, SID);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("add a test for the apps page"), "{}", out.stderr);
    assert!(!w.read("lane.stdin").contains("<current>"), "{}", w.read("lane.stdin"));
    assert!(!w.state(&format!("{APP}.steer")).exists() && !w.state(&format!("{APP}.inbox")).exists());
}

// ───────────────────────── a session at work can always be stopped ─────────────────────────

/// This session at work and shop in front, with its strip drawing but nobody listening.
fn working_behind(w: &World) {
    two(w);
    std::fs::write(w.state("front"), SHOP).unwrap();
    touch(&w.state(&format!("{SID}.work"))).unwrap();
    present(w, SID, "/work/parley", true);
}

#[test]
fn a_session_at_work_listens_when_the_one_in_front_does_not_and_claude_stop_stops_it() {
    // The one in front reached its idle cap; it sleeps (the standby is off); it was closed.
    for case in ["idle cap", "asleep", "closed"] {
        let mock = Mock::start(vec![pcm(100)], vec![h("Claude, stop.")]);
        let w = World::new(Some(&mock), "heartbeat = off", &one_utterance());
        working_behind(&w);
        match case {
            "asleep" => {
                std::fs::remove_file(w.state(&format!("{SHOP}.on"))).unwrap();
                std::fs::write(w.state(&format!("{SHOP}.offvoice")), format!("{}\n/work/shop", now() + 600_000)).unwrap();
            }
            "closed" => {
                let gone = json!({ "sid": SHOP, "cwd": "/work/shop", "surface": "terminal", "working": false, "at": now() - 60_000 });
                std::fs::write(w.state(&format!("{SHOP}.here")), gone.to_string()).unwrap();
                std::fs::write(w.state("mic.holder"), format!("999999 {SHOP}")).unwrap();
            }
            _ => {}
        }
        let mut mine = work(&w, SID);
        assert_eq!(exited_within(&mut mine, 20), Some(0), "{case}: {}", w.log());
        assert!(w.state(&format!("{SID}.halt")).exists(), "{case}: {}", w.log());
        assert_eq!(mock.spoken(), ["Stopping at the next step."], "{case}");
    }
}

#[test]
fn claude_stop_heard_where_nothing_works_stops_the_session_that_does() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, stop.")]);
    let w = World::new(Some(&mock), "heartbeat = off", &one_utterance());
    two(&w);
    touch(&w.state(&format!("{SHOP}.work"))).unwrap();
    present(&w, SHOP, "/work/shop", true);
    let out = stop(&w, SID);
    assert_eq!(out.code, 0, "nothing for this session's Claude: {}", w.log());
    assert_eq!(mock.spoken(), ["Done.", "Stopping shop at its next step."]);
    assert!(w.state(&format!("{SHOP}.halt")).exists() && !w.state(&format!("{SID}.halt")).exists());
    assert_eq!(front(&w), SID, "the voice stays");
}
