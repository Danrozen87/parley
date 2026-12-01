//! End-to-end tests for transcription while the user speaks, and the turn that ends when
//! the sentence does (stream.rs). The microphone is paced as a real one here, because the
//! point of all this is time. Same rules as e2e.rs otherwise.

mod common;

use common::*;
use serde_json::json;
use std::time::Duration;

fn live(mock: &Mock, config: &str, mic: &[u8]) -> World {
    World::new(Some(mock), &format!("heartbeat = off\n{config}"), mic).unset("PARLEY_FAST").set("PARLEY_STT_LIVE", "on")
}

fn live_sessions(mock: &Mock) -> usize {
    mock.stt().iter().filter(|r| r.path.contains("/speech-to-text/realtime")).count()
}

#[test]
fn a_finished_sentence_ends_the_turn_without_waiting_out_the_pause() {
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests again")]);
    let w = live(&mock, "", &audio(&[Quiet(400), Talk(1200), Quiet(4000)]));
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\nrun the tests again\n\n"));
    let request = &mock.stt()[0];
    assert!(
        request.path.contains("model_id=scribe_v3_live") && request.path.contains("commit_strategy=manual") && request.path.contains("audio_format=pcm_16000"),
        "{}",
        request.path
    );
    assert!(request.head.to_lowercase().contains("xi-api-key: test-key-123"));
    assert_eq!((live_sessions(&mock), mock.stt().len()), (1, 1), "the words came from the stream: nothing was uploaded afterwards");
    let log = w.log();
    let pause: u32 =
        log.split("the turn ended after a pause of ").nth(1).and_then(|r| r.split(' ').next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{log}"));
    println!("TIMING live: a complete sentence ended the turn after a pause of {pause} ms (the fixed pause is 900)");
    assert!((300..700).contains(&pause), "{pause}");
    assert!(log.contains("via elevenlabs live") && !log.contains("run the tests"), "{log}");
    let sent = mock.live_ms.lock().unwrap()[0];
    assert!((1500..2400).contains(&sent), "the utterance from its pre-roll to its end, and no more: {sent} ms");
}

#[test]
fn an_unfinished_sentence_is_given_longer_than_the_fixed_pause() {
    // 1.3 s of thinking in the middle of a sentence: longer than the pause that ends a turn.
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(1300), Talk(900), Quiet(4000)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("I think we should look at the session timeout")]);
    *mock.live_p.lock().unwrap() = 0.02;
    let w = live(&mock, "", &mic);
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2);
    assert_eq!(live_sessions(&mock), 1, "one utterance, not two halves");
    assert!(mock.live_ms.lock().unwrap()[0] > 3400, "both halves were heard: {:?}", mock.live_ms.lock().unwrap());
    assert!(!w.log().contains("the words were complete"), "it ended on the long pause, not on the words");
    // The same sound with the fixed pause: cut in two, and the first half sent off alone.
    let mock = Mock::start(vec![pcm(100)], vec![h("I think we should")]);
    let w = live(&mock, "", &mic).set("PARLEY_STT_LIVE", "off");
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    assert!(mock.stt()[0].body.len() < 2400 * 32, "only the first 1.2 s went up");
}

#[test]
fn without_the_live_recogniser_everything_works_as_before() {
    // It answers with an error: the utterance ends on the fixed pause and is uploaded whole.
    let mock = Mock::start(vec![pcm(100)], vec![(401, "{}"), h("carry on with it")]);
    let w = live(&mock, "", &audio(&[Quiet(400), Talk(1200), Quiet(4000)]));
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\ncarry on with it\n\n"));
    assert_eq!((live_sessions(&mock), mock.stt().len()), (1, 2), "one attempt on the stream, then the upload");
    assert!(mock.stt()[1].field("file").is_some_and(|f| f.len() > 1200 * 32));
    assert!(w.log().contains("live transcription gave up on an utterance: the recogniser answered quota_exceeded"), "{}", w.log());
    // It heard nothing in the sound: the upload has the last word, not an empty answer.
    let mock = Mock::start(vec![pcm(100)], vec![(200, r#"{"language_code":"en","text":""}"#), h("carry on with it")]);
    let w = live(&mock, "", &audio(&[Quiet(400), Talk(1200), Quiet(4000)]));
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\ncarry on with it\n\n") && mock.stt().len() == 2, "{}", out.stderr);
    // Nobody is there at all.
    let mock = Mock::start(vec![pcm(100)], vec![h("carry on with it")]);
    let w = live(&mock, "", &audio(&[Quiet(400), Talk(1200), Quiet(4000)])).set("PARLEY_STT_LIVE_MODEL", "x&bad");
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    // Local recognition was chosen: nothing is streamed anywhere.
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = live(&mock, "stt = whisper", &audio(&[Quiet(400), Talk(1200), Quiet(2000)]));
    w.fake_whisper();
    w.turn_on(SID);
    w.stop("🔊 Done.");
    assert!(mock.stt().is_empty(), "stt = whisper keeps all audio on the Mac");
}

#[test]
fn the_language_heard_on_the_stream_is_followed_and_a_prompt_is_answered_through_it() {
    let mock = Mock::start(vec![pcm(100)], vec![(200, r#"{"language_code":"sv","text":"Ja, kör."}"#)]);
    let w = live(&mock, "", &audio(&[Quiet(400), Talk(900), Quiet(4000)]));
    w.turn_on(SID);
    let ask = json!({ "session_id": SID, "hook_event_name": "PermissionRequest", "cwd": "/work/proj", "tool_name": "Bash",
                      "tool_input": { "command": "cargo test", "description": "Run the tests" } });
    let out = w.run(&["hook", "ask"], &ask.to_string());
    assert!(out.stdout.contains("\"behavior\":\"allow\""), "{} {}", out.stdout, w.log());
    assert_eq!(w.read(&format!("state/{SID}.lang")), "sv");
    assert_eq!(live_sessions(&mock), 1);
    assert!(out.took < Duration::from_secs(8));
}

#[test]
fn a_long_utterance_that_the_service_closes_in_parts_arrives_whole() {
    // Found in real use: after half a minute of unbroken speech the service commits what it
    // has by itself. Everything said after that used to be lost.
    let script: (u16, &'static str) =
        (200, r#"{"text":"and the last thing I say is the purple elephant","early":"I have been thinking about how this should work","language_code":"eng"}"#);
    let mock = Mock::start(vec![pcm(100)], vec![script]);
    let w = live(&mock, "", &audio(&[Quiet(400), Talk(1500), Quiet(4000)]));
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\nI have been thinking about how this should work and the last thing I say is the purple elephant\n\n"), "{}", out.stderr);
    assert_eq!((live_sessions(&mock), mock.stt().len()), (1, 1), "one stream, and no upload afterwards");
}

#[test]
fn words_the_service_closed_by_itself_in_the_pause_are_the_utterance() {
    // Found in real use after 2.2.2: with the longer pause, the service at times closes the
    // words by itself before parley commits, as the words alone or with their language, and
    // then has nothing to say to the commit. The words were in hand and thrown away, and the
    // utterance was uploaded again in one piece, 0.7 to 1.4 s later.
    for plain in [true, false] {
        let script = json!({ "text": "", "early": "run the tests again", "early_plain": plain, "final": "none", "language_code": "eng" }).to_string();
        let mock = Mock::start(vec![pcm(100)], vec![(200, Box::leak(script.into_boxed_str()))]);
        let w = live(&mock, "", &audio(&[Quiet(400), Talk(1200), Quiet(4000)]));
        w.turn_on(SID);
        let out = w.stop("🔊 Done.");
        assert_eq!(out.code, 2, "{}", w.log());
        assert!(out.stderr.contains("\n\nrun the tests again\n\n"), "{}", out.stderr);
        assert_eq!((live_sessions(&mock), mock.stt().len()), (1, 1), "plain {plain}: no upload afterwards: {}", w.log());
        assert!(w.log().contains("via elevenlabs live") && !w.log().contains("in one piece"), "{}", w.log());
    }
}

/// "the turn ended after a pause of N ms instead of M", as the log has it.
fn pause_logged(log: &str) -> (u32, u32) {
    let rest = log.split("the turn ended after a pause of ").nth(1).unwrap_or_else(|| panic!("{log}"));
    let mut numbers = rest.split_whitespace().filter_map(|w| w.parse().ok());
    (numbers.next().unwrap_or_else(|| panic!("{log}")), numbers.next().unwrap_or_else(|| panic!("{log}")))
}

// Every other test world sets `end_extra_ms = 0` (common/mod.rs), which is the timing of
// 2.2.1. The tests below set it to 800, the value it has when the config does not name it
// (cfg.rs tests that default).

#[test]
fn the_extra_silence_keeps_a_one_second_pause_inside_a_sentence_from_splitting_it() {
    // A second of silence in the middle of words that already read as a complete sentence.
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(1000), Talk(900), Quiet(4000)]);
    // Without the extra silence the turn ends 300 ms into the pause: the first half goes alone.
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests")]);
    let w = live(&mock, "end_extra_ms = 0", &mic);
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    let first = mock.live_ms.lock().unwrap()[0];
    assert!(first < 2400, "only the first 1.2 s was heard as the turn: {first} ms");
    assert_eq!(pause_logged(&w.log()), (300, 900), "{}", w.log());
    // With it, both halves are one turn, and the pause that ended it is the one after the last word.
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests and then the linter")]);
    let w = live(&mock, "end_extra_ms = 800", &mic);
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\nrun the tests and then the linter\n\n"), "{}", out.stderr);
    assert_eq!((live_sessions(&mock), mock.stt().len()), (1, 1), "one utterance, not two halves");
    let whole = mock.live_ms.lock().unwrap()[0];
    assert!(whole > 3400, "both halves were heard: {whole} ms");
    let log = w.log();
    assert_eq!(log.matches("the words were complete").count(), 1, "{log}");
    assert_eq!(pause_logged(&log), (1100, 1700), "{log}");

    // The same sound on the fixed pause alone: 900 ms cuts it in two, 1700 ms does not.
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests")]);
    let w = live(&mock, "end_extra_ms = 0", &mic).set("PARLEY_STT_LIVE", "off");
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    assert!(mock.stt()[0].body.len() < 2400 * 32, "only the first 1.2 s went up");
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests and then the linter")]);
    let w = live(&mock, "end_extra_ms = 800", &mic).set("PARLEY_STT_LIVE", "off");
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    assert_eq!(mock.stt().len(), 1);
    assert!(mock.stt()[0].body.len() > 3400 * 32, "both halves went up as one utterance");
}

#[test]
fn a_complete_sentence_ends_the_turn_that_much_later_and_none_is_the_old_timing() {
    let run = |config: &str, p: f64| {
        let mock = Mock::start(vec![pcm(100)], vec![h("run the tests again")]);
        *mock.live_p.lock().unwrap() = p;
        let w = live(&mock, config, &audio(&[Quiet(400), Talk(1200), Quiet(5000)]));
        w.turn_on(SID);
        let out = w.stop("🔊 Done.");
        assert_eq!(out.code, 2, "{}", out.stderr);
        assert!(out.stderr.contains("\n\nrun the tests again\n\n"), "{}", out.stderr);
        assert_eq!((live_sessions(&mock), mock.stt().len()), (1, 1));
        (pause_logged(&w.log()), out.took)
    };
    // Plainly complete, likely complete, and merely not unfinished: each rule by itself.
    let ((sure, fixed), took_0) = run("end_extra_ms = 0", 0.9);
    assert_eq!((sure, fixed), (300, 900), "no extra silence is the timing of 2.2.1");
    assert_eq!(run("end_extra_ms = 0", 0.5).0, (560, 900));
    assert_eq!(run("end_extra_ms = 0", 0.2).0, (900, 900));
    let ((later, fixed), took_800) = run("end_extra_ms = 800", 0.9);
    assert_eq!((later, fixed), (1100, 1700), "800 ms more for a plainly complete sentence, and the log says which pause it beat");
    assert_eq!(run("end_extra_ms = 800", 0.5).0, (1360, 1700));
    assert_eq!(run("end_extra_ms = 800", 0.2).0, (1700, 1700));
    assert_eq!(run("end_extra_ms = 1000", 0.9).0, (1300, 1900));
    assert_eq!(run("end_extra_ms = 800\nend_silence_ms = 1400", 0.9).0, (1100, 2200));
    println!(
        "TIMING live: with 800 ms of extra silence the turn was handed over {} ms later ({} against {})",
        millis(took_800).saturating_sub(millis(took_0)),
        millis(took_800),
        millis(took_0)
    );
}

#[test]
fn the_extra_silence_is_added_to_the_long_wait_for_an_unfinished_sentence() {
    // 2.4 s of thinking in the middle of a sentence: more than the two seconds it had before.
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(2400), Talk(900), Quiet(5000)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("I think we should")]);
    *mock.live_p.lock().unwrap() = 0.02;
    let w = live(&mock, "end_extra_ms = 0", &mic);
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    let first = mock.live_ms.lock().unwrap()[0];
    // The pre-roll, the first half and the two seconds of silence that were streamed while waiting.
    assert!(first < 3700, "two seconds were not enough, and the second half was a turn of its own: {first} ms");
    let mock = Mock::start(vec![pcm(100)], vec![h("I think we should look at the session timeout")]);
    *mock.live_p.lock().unwrap() = 0.02;
    let w = live(&mock, "end_extra_ms = 800", &mic);
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    assert_eq!(live_sessions(&mock), 1, "one utterance, not two halves");
    let whole = mock.live_ms.lock().unwrap()[0];
    assert!(whole > 4800, "both halves were heard: {whole} ms");
    assert!(!w.log().contains("the words were complete"), "it ended on the long pause, not on the words");
}

#[test]
fn an_answer_to_a_spoken_prompt_waits_out_the_extra_silence_too() {
    // "Yes," and after most of a second, "run it": one answer, not a bare yes.
    let ask = json!({ "session_id": SID, "hook_event_name": "PermissionRequest", "cwd": "/work/proj", "tool_name": "Bash",
                      "tool_input": { "command": "cargo test", "description": "Run the tests" } });
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes, run it.")]);
    let w = live(&mock, "end_extra_ms = 800", &audio(&[Quiet(400), Talk(700), Quiet(900), Talk(700), Quiet(5000)]));
    w.turn_on(SID);
    let out = w.run(&["hook", "ask"], &ask.to_string());
    assert!(out.stdout.contains("\"behavior\":\"allow\""), "{} {}", out.stdout, w.log());
    assert_eq!(live_sessions(&mock), 1);
    let whole = mock.live_ms.lock().unwrap()[0];
    assert!(whole > 2500, "both halves of the answer were heard: {whole} ms");
    assert_eq!(pause_logged(&w.log()), (1100, 1700), "{}", w.log());
}

#[test]
fn a_final_answer_without_words_keeps_the_words_so_far() {
    // Found with real requests in 2.5.1: a short word in call quality ("recap", "mic on")
    // comes back as words so far, and the answer to the commit is empty. The words were in
    // hand and thrown away, and the utterance was uploaded again in one piece: 0.65 to
    // 0.92 s later, and no better heard.
    let script = json!({ "text": "run it again", "final_text": "", "language_code": "eng" }).to_string();
    let mock = Mock::start(vec![pcm(100)], vec![(200, Box::leak(script.into_boxed_str())), h("something else")]);
    let w = live(&mock, "", &audio(&[Quiet(400), Talk(700), Quiet(4000)]));
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("\n\nrun it again\n\n"), "{}", out.stderr);
    assert_eq!((live_sessions(&mock), mock.stt().len()), (1, 1), "no upload afterwards: {}", w.log());
    let log = w.log();
    assert!(log.contains("the live recogniser's final answer was empty: its words so far are the utterance") && !log.contains("in one piece"), "{log}");
    assert!(log.contains("via elevenlabs live") && !log.contains("run it"), "{log}");
}
