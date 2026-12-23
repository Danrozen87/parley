//! End-to-end tests: the real binary, driven exactly as Claude Code drives it (one JSON
//! event on stdin), with a recorded "microphone", a file "speaker", stand-in `say` and
//! `whisper-cli` programs, and a local server playing ElevenLabs and the Anthropic API.

mod common;

use common::*;
#[cfg(unix)]
use std::process::Command;
use std::time::{Duration, Instant};

// ───────────────────────── the main loop ─────────────────────────

#[test]
fn a_finished_turn_is_spoken_then_the_answer_wakes_claude() {
    let mock = Mock::start(vec![pcm(500)], vec![h("fix the login bug")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let out = w.stop(REPLY);

    assert_eq!(out.code, 2, "exit 2 is the wake signal\nstderr: {}", out.stderr);
    assert_eq!(out.stdout, "", "an async hook must print nothing it does not mean");
    assert!(out.stderr.starts_with("🎙 The user said by voice."), "{}", out.stderr);
    assert!(out.stderr.contains("\n\nfix the login bug\n\n") && out.stderr.contains("🔊"));

    let tts = mock.tts();
    assert_eq!(tts.len(), 1);
    assert_eq!(tts[0].path, format!("/v1/text-to-speech/{VOICE}/stream?output_format=pcm_24000"));
    assert!(tts[0].head.to_lowercase().contains("xi-api-key: test-key-123"));
    assert_eq!(tts[0].json()["text"], "Done. The login bug was a missing await. Shall I run the tests?", "only the 🔊 line is read aloud");
    assert_eq!(tts[0].json()["model_id"], "eleven_v4_turbo");
    assert!(tts[0].json().get("language_code").is_none(), "language follows the speaker unless pinned");

    let stt = mock.stt();
    assert_eq!(stt.len(), 1);
    assert_eq!(stt[0].field("model_id").unwrap(), b"scribe_v3");
    assert_eq!(stt[0].field("file_format").unwrap(), b"pcm_s16le_16");
    assert_eq!(stt[0].field("tag_audio_events").unwrap(), b"false");
    assert!(stt[0].field("language_code").is_none());
    let clip = stt[0].field("file").unwrap().len() / 32;
    assert!((1300..=1800).contains(&clip), "uploaded {clip} ms: the utterance with pre-roll, not the whole recording");
    assert!(!stt[0].head.to_lowercase().contains("expect:"), "no 100-continue round trip");

    assert!(std::fs::metadata(w.dir.join("speaker.raw")).unwrap().len() > 24_000, "voice and chimes reached the speaker");
    assert_eq!(std::fs::read_to_string(w.state(&format!("{SID}.lang"))).unwrap(), "en");
    let leftovers: Vec<_> =
        std::fs::read_dir(w.state("")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("utt-")).collect();
    assert!(leftovers.is_empty(), "scratch audio was removed: {leftovers:?}");
    let log = std::fs::read_to_string(w.state("log")).unwrap();
    assert!(!log.contains("test-key-123") && !log.contains("fix the login bug"), "neither the key nor what was said is logged");
}

#[test]
fn sessions_without_voice_mode_and_bad_input_cost_nothing() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    for event in ["Stop", "PreToolUse", "PostToolUse", "Notification", "StopFailure", "SessionEnd", "UserPromptSubmit", "SomethingNew"] {
        let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": event, "prompt": "hello", "notification_type": "permission_prompt" }));
        assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (0, "", ""), "{event}");
        assert!(out.took < slow(Duration::from_millis(500)), "{event} took {:?}", out.took);
    }
    for garbage in
        ["", "not json", "{}", "[]", r#"{"session_id":"","hook_event_name":"Stop"}"#, r#"{"session_id":42}"#, "{\"session_id\":\"../../x\"", "\u{0}\u{1}"]
    {
        let out = w.run(&["hook"], garbage);
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{garbage:?}");
    }
    // A five-megabyte tool result, as PostToolUse can carry, is not even parsed.
    let big = serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse", "tool_response": { "stdout": "x".repeat(5_000_000) } });
    let out = w.hook(big);
    assert_eq!(out.code, 0);
    assert!(out.took < slow(Duration::from_millis(500)), "{:?}", out.took);
    assert!(mock.seen.lock().unwrap().is_empty(), "nothing touched the network");
    assert!(!w.dir.join("speaker.raw").exists(), "nothing touched the speaker");
}

#[test]
fn a_reply_without_a_spoken_line_is_summarised_and_code_is_never_read() {
    let mock = Mock::start(vec![pcm(100)], vec![h("ok")]);
    let w = World::new(Some(&mock), "speak_chars = 80", &one_utterance());
    w.turn_on(SID);
    assert_eq!(
        w.stop(
            "## Summary\n\nI refactored the parser. It is twice as fast now. There are three follow-ups worth doing later on.\n\n```rust\nfn main() {}\n```"
        )
        .code,
        2
    );
    assert_eq!(mock.spoken(), ["Summary. I refactored the parser. It is twice as fast now. The rest is on screen."]);

    let mock = Mock::start(vec![pcm(100)], vec![h("ok")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop("```\nonly code\n```").code, 2, "nothing to say is fine; still listen");
    assert_eq!(w.stop("").code, 2);
    assert!(mock.tts().is_empty());
}

#[test]
fn text_survives_the_trip_to_the_api_byte_for_byte() {
    let mock = Mock::start(vec![pcm(100)], vec![h("ok")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let tricky = r#"Säg "hej" till C:\temp — 100% klart; naïve façade, 日本語 & 'quotes' \n \u00e9 $HOME `x`"#;
    assert_eq!(w.stop(&format!("🔊 {tricky}")).code, 2);
    assert_eq!(mock.spoken(), [r#"Säg "hej" till C:\temp — 100% klart; naïve façade, 日本語 & 'quotes' \n \u00e9 $HOME x"#]);
}

#[test]
fn a_state_directory_with_awkward_characters_still_uploads() {
    let mock = Mock::start(vec![pcm(100)], vec![h("still works")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    // Windows forbids a few characters in a name ("final" in quotes among them); the rest are there too.
    let name = if cfg!(windows) { "my state, v2; 'final' (copy) & #1" } else { "my state, v2; \"final\" (copy)" };
    let w = w.with("PARLEY_STATE", &w.dir.join(name).display().to_string());
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(mock.stt()[0].field("file").unwrap().len() > 30_000);
}

// ───────────────────────── fallbacks ─────────────────────────

#[test]
fn a_rejected_key_falls_back_to_the_built_in_voice() {
    let mock = Mock::start(vec![(401, br#"{"detail":{"status":"invalid_api_key","message":"Invalid API key"}}"#.to_vec())], vec![h("carry on")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.fake_say();
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 2, "the loop survives a dead voice API");
    assert_eq!(w.read("say.txt").trim(), "Done. The login bug was a missing await. Shall I run the tests?");
    assert!(std::fs::read_to_string(w.state("log")).unwrap().contains("401"), "the log says why");
}

#[test]
fn an_error_page_is_never_played_as_sound() {
    let mock = Mock::start(vec![(200, br#"{"detail":"quota exceeded"}"#.to_vec())], vec![h("carry on")]);
    let w = World::new(Some(&mock), "chimes = off", &one_utterance());
    w.fake_say();
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    assert!(w.read("say.txt").contains("Done."), "fell back to the built-in voice");
    assert_eq!(std::fs::metadata(w.dir.join("speaker.raw")).map(|m| m.len()).unwrap_or(0), 0, "not one sample of the error text reached the speaker");
}

#[test]
fn odd_sized_and_tiny_audio_streams_are_handled() {
    for bytes in [1usize, 2, 3, 4801, 65_537] {
        let mock = Mock::start(vec![(200, vec![0x11; bytes])], vec![h("fine")]);
        let w = World::new(Some(&mock), "", &one_utterance());
        w.turn_on(SID);
        assert_eq!(w.stop(REPLY).code, 2, "{bytes} bytes of audio");
    }
}

#[test]
fn no_engine_at_all_still_listens() {
    let mock = Mock::start(vec![(500, vec![])], vec![h("still here")]);
    let w = World::new(Some(&mock), "", &one_utterance()); // no `say` installed either (see World::new)
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 2, "a silent reply is better than a dead loop");
    let log = w.log();
    assert!(log.contains("tts say failed: the 'say' command is not available"), "{log}");
    assert!(log.contains("no text-to-speech engine worked"), "{log}");
    assert_eq!(w.played(), 48 * (1020 + 1120), "only the two chimes (recordings of 1.02 s and 1.12 s) reached the speaker, at 48 bytes a millisecond");
}

#[test]
fn recognition_falls_back_to_local_whisper_after_one_retry() {
    let mock = Mock::start(vec![pcm(100)], vec![(503, r#"{"detail":"overloaded"}"#)]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.fake_whisper();
    let w = w.with("PARLEY_WHISPER_MODEL", &w.dir.join("model.bin").display().to_string());
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert_eq!(mock.stt().len(), 2, "a 5xx is retried once, then the next engine takes over");
    assert!(out.stderr.contains("\n\nhej från whisper\n\n"), "annotations like [BLANK_AUDIO] are stripped: {}", out.stderr);
    assert_eq!(w.read("whisper.lang").trim(), "auto");
    assert_eq!(std::fs::read_to_string(w.state(&format!("{SID}.lang"))).unwrap(), "sv", "the detected language is remembered");
}

#[test]
fn a_bad_key_is_not_retried() {
    let mock = Mock::start(vec![pcm(100)], vec![(401, r#"{"detail":{"message":"Invalid API key"}}"#)]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 0);
    assert_eq!(mock.stt().len(), 2, "one attempt per utterance: retrying a 401 only wastes time");
}

#[test]
fn when_nothing_can_transcribe_voice_mode_says_so_and_pauses() {
    let mock = Mock::start(vec![pcm(100)], vec![(500, r#"{"detail":"boom"}"#)]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "Claude is never woken with an error");
    assert_eq!(mock.spoken().last().unwrap(), "Speech recognition is unavailable. Voice mode is paused.");
    assert!(w.state(&format!("{SID}.on")).exists(), "paused, not switched off: the next turn tries again");
}

#[test]
fn a_missing_microphone_is_announced_once_and_replies_are_still_read() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = World::new(Some(&mock), "", &one_utterance()).set("PARLEY_MIC_FILE", "/nonexistent/mic");
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 0);
    assert_eq!(
        mock.spoken(),
        ["Done. The login bug was a missing await. Shall I run the tests?", "I can't hear the microphone. Check the microphone permission."]
    );
    assert_eq!(w.stop("🔊 Second reply.").code, 0);
    assert_eq!(mock.spoken().len(), 3, "the warning is not repeated every turn");
    assert_eq!(mock.spoken()[2], "Second reply.");
}

// ───────────────────────── what counts as a message ─────────────────────────

#[test]
fn recogniser_noise_is_dropped_and_the_real_sentence_goes_through() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Thank you."), h("run the tests")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nrun the tests\n\n") && !out.stderr.contains("Thank you"));
    assert_eq!(mock.stt().len(), 2);
}

#[test]
fn voice_off_in_any_language_ends_voice_mode_without_waking_claude() {
    // ("Claude, stop listening" is the microphone switched off: with the name, those words
    // mean "mic off", tests in speak.rs.)
    for (named, phrase, lang, asked, goodbye) in [
        ("Claude, voice off.", "Voice mode off.", "eng", "Switch voice mode off?", "Voice mode off."),
        ("Claude, röstläge av.", "Stäng av röstläget", "swe", "Ska jag stänga av röstläget?", "Röstläget är av."),
        ("Claude, Sprachmodus aus!", "Sprachmodus aus!", "deu", "Sprachmodus ausschalten?", "Sprachmodus aus."),
        ("Claude, quitte le mode vocal", "Désactive le mode vocal", "fra", "Je coupe le mode vocal ?", "Mode vocal désactivé."),
        ("Claude, apaga el modo de voz", "Desactiva el modo de voz", "spa", "¿Apago el modo de voz?", "Modo de voz desactivado."),
    ] {
        // By name: at once, in the language just spoken.
        let body: &'static str = Box::leak(format!(r#"{{"language_code":"{lang}","text":"{named}"}}"#).into_boxed_str());
        let mock = Mock::start(vec![pcm(100)], vec![(200, body)]);
        let w = World::new(Some(&mock), "", &one_utterance());
        w.turn_on(SID);
        let out = w.stop(REPLY);
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{phrase}");
        assert!(!w.state(&format!("{SID}.on")).exists(), "{named}: session switched off {}", w.log());
        assert_eq!(mock.spoken().last().unwrap(), goodbye, "answered in the language just spoken");
        // Without it: asked back in that language, and nothing is switched off yet.
        let body: &'static str = Box::leak(format!(r#"{{"language_code":"{lang}","text":"{phrase}"}}"#).into_boxed_str());
        let mock = Mock::start(vec![pcm(100)], vec![(200, body)]);
        let w = World::new(Some(&mock), "", &one_utterance());
        w.turn_on(SID);
        assert_eq!(w.stop(REPLY).code, 0, "{phrase}");
        assert!(w.state(&format!("{SID}.on")).exists(), "{phrase}: still on");
        assert_eq!(mock.spoken().last().unwrap(), asked, "{phrase}");
    }
}

#[test]
fn while_claude_works_only_speech_addressed_to_it_interrupts() {
    let mock = Mock::start(vec![pcm(100)], vec![h("this is just me thinking aloud"), h("Hey Claude, use Postgres instead.")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse", "tool_name": "Bash" }));
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("while you were working") && out.stderr.contains("\n\nuse Postgres instead.\n\n"), "{}", out.stderr);
    assert!(!out.stderr.contains("thinking aloud") && !out.stderr.contains("Hey Claude"));
    assert!(w.state(&format!("{SID}.work")).exists());
    // The receipt comes from the companion, after the exit that wakes Claude.
    wait_for("the receipt", || mock.spoken() == ["Passing that on now."]);
}

#[test]
fn listening_while_claude_works_can_be_switched_off() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, stop")]);
    let w = World::new(Some(&mock), "interrupt = off", &one_utterance());
    w.turn_on(SID);
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse" }));
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert!(mock.stt().is_empty() && !w.state("mic.lock").exists(), "the microphone was never opened");
    assert!(w.state(&format!("{SID}.work")).exists());
}

#[test]
fn saying_just_the_name_arms_the_next_sentence() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude."), h("use Postgres instead")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse" }));
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nuse Postgres instead\n\n"));
}

#[test]
fn wake_word_policy_is_configurable() {
    // always: even when it is the user's turn, speech must be addressed.
    let mock = Mock::start(vec![pcm(100)], vec![h("someone else talking"), h("Clawed, run the tests")]);
    let w = World::new(Some(&mock), "wake = always", &two_utterances());
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nrun the tests\n\n"), "a misheard name still counts: {}", out.stderr);

    // never: while working, anything interrupts, and nothing is stripped.
    let mock = Mock::start(vec![pcm(100)], vec![h("Cloud functions are failing")]);
    let w = World::new(Some(&mock), "wake = never", &one_utterance());
    w.turn_on(SID);
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse" }));
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nCloud functions are failing\n\n"));

    // default: on the user's own turn the words pass through untouched.
    let mock = Mock::start(vec![pcm(100)], vec![h("Cloud functions are failing")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    assert!(w.stop(REPLY).stderr.contains("\n\nCloud functions are failing\n\n"));
}

#[test]
fn talking_over_the_voice_stops_it_and_keeps_your_words() {
    let mock = Mock::start(vec![pcm(8000)], vec![h("no wait, do it differently")]);
    let w = World::new(Some(&mock), "barge_in = on\nchimes = off", &audio(&[Talk(1200), Quiet(1500)]));
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("do it differently"));
    let played = std::fs::metadata(w.dir.join("speaker.raw")).map(|m| m.len()).unwrap_or(0);
    assert!(played < 8000 * 48 / 2, "the voice was cut off ({played} bytes reached the speaker)");
    assert_eq!(mock.stt().len(), 1, "words heard over the voice are transcribed once");
    assert!(w.log().contains("the user spoke over the reply: it stopped"), "{}", w.log());
}

#[test]
fn a_click_over_the_voice_does_not_end_the_reply() {
    let mock = Mock::start(vec![pcm(8000)], vec![h("never asked for")]);
    let w = World::new(Some(&mock), "barge_in = on\nchimes = off", &audio(&[Quiet(200), Talk(180), Quiet(1500)]));
    w.turn_on(SID);
    let out = w.stop(REPLY);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(w.played() >= 8000 * 48, "all of the reply was played ({} bytes)", w.played());
    assert!(w.log().contains("it read on: too short for a word"), "{}", w.log());
    assert!(mock.stt().is_empty(), "a click is not transcribed");
}

#[test]
fn a_sound_without_words_over_the_voice_does_not_end_the_reply() {
    let mock = Mock::start(vec![pcm(8000)], vec![h("Hmm.")]);
    let w = World::new(Some(&mock), "barge_in = on\nchimes = off", &audio(&[Talk(1200), Quiet(1500)]));
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 0);
    assert!(w.played() >= 8000 * 48, "all of the reply was played ({} bytes)", w.played());
    assert!(w.log().contains("it read on: no words in it"), "{}", w.log());
}

/// Words over a reply that is still coming in, with a small model that gives `verdict`.
fn words_over_the_voice(verdict: &str, said: &'static str) -> (Mock, World, Out) {
    let mock = Mock::start(vec![pcm(8000)], vec![h(said)]);
    *mock.tts_pace.lock().unwrap() = Duration::from_millis(250);
    let mic = audio(&[Quiet(2500), Talk(1000), Quiet(1500)]);
    let w = World::new(Some(&mock), "barge_in = on\nchimes = off", &mic).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    w.fake_lane("ignore", &format!("case <over> => 0 {verdict}"));
    w.turn_on(SID);
    let out = w.stop(REPLY);
    (mock, w, out)
}

#[test]
fn words_for_somebody_else_only_pause_the_voice() {
    let (_mock, w, out) = words_over_the_voice("on", "dinner is at seven tonight");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(w.played() >= 8000 * 48, "all of the reply was played ({} bytes)", w.played());
    let log = w.log();
    assert!(log.contains("it read on: words that were not for Claude"), "{log}");
    assert!(!log.contains("dinner"), "what was said never reaches the log: {log}");
    assert!(w.read("lane.stdin").contains("<over>\\ndinner is at seven tonight\\n</over>"), "{}", w.read("lane.stdin"));
    w.run(&["off"], "");
}

#[test]
fn words_for_claude_stop_the_voice_after_a_second_look() {
    let (mock, w, out) = words_over_the_voice("stop", "use the other table instead");
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("use the other table instead"), "{}", out.stderr);
    assert!(w.played() < 8000 * 48, "the voice was cut off");
    assert_eq!(mock.stt().len(), 1);
    assert!(!w.log().contains("other table"), "{}", w.log());
    w.run(&["off"], "");
}

#[test]
fn the_open_floor_closes_after_the_reply_window() {
    // Two seconds after the reply, the floor has closed: plain speech is no longer taken
    // as an answer, but speech addressed to Claude still is.
    let mock = Mock::start(vec![pcm(100)], vec![h("this was a phone call"), h("Claude, run the tests")]);
    let late = audio(&[Quiet(2600), Talk(1000), Quiet(1500), Talk(1000), Quiet(1500)]);
    let w = World::new(Some(&mock), "reply_window_s = 1", &late).unset("PARLEY_FAST");
    w.turn_on(SID);
    let out = w.stop("");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\nrun the tests\n\n") && !out.stderr.contains("phone call"), "{}", out.stderr);
    assert_eq!(mock.stt().len(), 2);

    // Someone who is mid-sentence when the window ends is still heard out.
    let mock = Mock::start(vec![pcm(100)], vec![h("let me finish this thought")]);
    let spanning = audio(&[Quiet(400), Talk(1500), Quiet(1500)]);
    let w = World::new(Some(&mock), "reply_window_s = 1", &spanning).unset("PARLEY_FAST");
    w.turn_on(SID);
    let out = w.stop("");
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("let me finish this thought"));
}

// ───────────────────────── languages ─────────────────────────

#[test]
fn a_pinned_language_is_sent_to_both_engines_and_picks_the_right_built_in_voice() {
    let mock = Mock::start(vec![pcm(100), (500, vec![])], vec![(200, r#"{"language_code":"swe","text":"kör testerna"}"#)]);
    let w = World::new(Some(&mock), "lang = sv\nspeed = 1.1", &one_utterance());
    w.fake_say();
    w.turn_on(SID);
    let out = w.stop("🔊 Klart. Ska jag köra testerna?");
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("\n\nkör testerna\n\n"));
    assert_eq!(mock.tts()[0].json()["language_code"], "sv");
    assert_eq!(mock.tts()[0].json()["voice_settings"]["speed"], 1.1);
    assert_eq!(mock.stt()[0].field("language_code").unwrap(), b"sv");
    // The second TTS call fails, so the notice below must come from the Swedish `say` voice.
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "Notification", "notification_type": "permission_prompt", "message": "Claude needs your permission to use Bash" }));
    assert_eq!(out.code, 0);
    assert_eq!(w.read("say.txt").trim(), "Claude behöver ditt godkännande.");
    assert_eq!(w.read("say.args").trim(), "-v Alva (Enhanced) -r 198");
}

#[test]
fn the_language_follows_the_speaker_from_turn_to_turn() {
    let mock = Mock::start(vec![(500, vec![])], vec![(200, r#"{"language_code":"deu","text":"mach weiter"}"#)]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.fake_say();
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Fertig.").code, 2);
    assert_eq!(w.read("say.args").trim(), "", "language not known yet: the system voice speaks");
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "Notification", "notification_type": "permission_prompt" }));
    assert_eq!(out.code, 0);
    assert!(w.read("say.txt").contains("Claude braucht deine Freigabe."), "{}", w.read("say.txt"));
    assert!(w.read("say.args").contains("-v Anna"));
}

#[test]
fn espeak_ng_is_a_local_voice_of_its_own_with_text_on_stdin_and_a_voice_by_language() {
    // Linux has no `say`: eSpeak NG speaks instead. Which one a program is follows from its
    // name, so this runs the same on every platform.
    let mock = Mock::start(vec![(500, vec![])], vec![h("x")]);
    let w = World::new(Some(&mock), "lang = sv\nspeed = 1.1", &[]);
    let espeak = w.dir.join("bin/espeak-ng").display().to_string();
    let w = w.set("PARLEY_SAY_CMD", &espeak);
    w.fake(
        "espeak-ng",
        "when --voices => print Pty Language       Age/Gender VoiceName          File                 Other Languages
when --voices => print  5  de              --/M      German             gmw/de
when --voices => print  5  sv              --/M      Swedish            gmw/sv
when --voices => exit 0
args >> $T/espeak.args
stdin >> $T/espeak.txt",
    );
    w.turn_on(SID);
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "Notification", "notification_type": "permission_prompt" }));
    assert_eq!(out.code, 0);
    assert_eq!(w.read("espeak.txt").trim(), "Claude behöver ditt godkännande.");
    assert_eq!(w.read("espeak.args").trim(), "-v sv -s 193 --stdin", "the text never on the command line");
}

#[test]
fn a_click_on_the_strips_link_switches_and_nothing_else_does() {
    let w = World::new(None, "", &[]);
    w.turn_on(SID);
    assert_eq!(w.run(&["url", &format!("parley://switch/{SID}/mute")], "").code, 0);
    assert!(w.state(&format!("{SID}.mute")).exists());
    assert_eq!(w.run(&["url", &format!("parley://switch/{SID}/mic-off")], "").code, 0);
    assert!(w.state(&format!("{SID}.deaf")).exists());
    for bad in [format!("parley://switch/{SID}/rm"), format!("parley://other/{SID}/off"), format!("https://switch/{SID}/off"), String::new()] {
        assert_eq!(w.run(&["url", &bad], "").code, 1, "{bad}");
    }
    assert!(w.state(&format!("{SID}.on")).exists(), "no bad link switched voice mode off");
    assert_eq!(w.run(&["url"], "").code, 1);
    assert!(w.log().contains("a link that is not one of the strip's was ignored"));
}

#[test]
fn the_strip_can_ask_where_the_state_is() {
    let w = World::new(None, "", &[]);
    let out = w.run(&["where", "state"], "");
    assert_eq!((out.code, out.stdout.trim()), (0, w.state("").display().to_string().trim_end_matches(['/', '\\'])));
    assert_eq!(w.run(&["where", "config"], "").stdout.trim(), w.dir.join("config").display().to_string());
    assert_eq!(w.run(&["where", "else"], "").code, 1);
}

// ───────────────────────── the other hooks ─────────────────────────

#[test]
fn slash_parley_switches_voice_mode_and_typed_turns_get_the_reminder() {
    let w = World::new(None, "", &[]);
    let prompt = |text: &str| w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "UserPromptSubmit", "cwd": "/work/proj", "prompt": text }));
    let context =
        |out: &Out| serde_json::from_str::<serde_json::Value>(&out.stdout).unwrap()["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string();
    let on = || w.state(&format!("{SID}.on")).exists();

    assert_eq!(prompt("fix the bug").stdout, "", "voice off: typed prompts pass untouched");
    for (typed, expect_on) in [("/parley", true), ("/parley off", false), ("  /PARLEY ON  ", true), ("/parley:parley off", false), ("/parley:parley", true)] {
        let out = prompt(typed);
        assert_eq!(out.code, 0);
        assert_eq!(on(), expect_on, "{typed}");
        assert_eq!(context(&out), format!("parley: voice mode is {} for this session.", if expect_on { "ON" } else { "OFF" }));
    }
    assert_eq!(std::fs::read_to_string(w.state(&format!("{SID}.on"))).unwrap(), "/work/proj");
    let out = prompt("now fix the tests");
    assert!(context(&out).starts_with("🎙 Voice mode is on.") && context(&out).contains("🔊"));
    assert!(w.state(&format!("{SID}.work")).exists(), "Claude is now working: speech needs the wake word");
    for not_a_switch in ["/parleyvous", "/parley status", "tell me about /parley off"] {
        prompt(not_a_switch);
        assert!(on(), "{not_a_switch}");
    }
}

fn tool_use(at: &str) -> serde_json::Value {
    serde_json::json!({ "type": "assistant", "timestamp": at, "message": { "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "Read", "input": {} }] } })
}

#[test]
fn claudes_plan_is_narrated_once_before_it_acts() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = World::new(Some(&mock), "", &[]);
    w.turn_on(SID);
    let path = transcript(
        &w,
        &[
            serde_json::json!({ "type": "user", "message": { "content": "fix it" } }),
            said("I'll check the auth module first. Then I will fix the bug.", &now_iso(-1)),
            tool_use(&now_iso(0)),
        ],
    );
    let pre = |extra: serde_json::Value| {
        let mut e = serde_json::json!({ "session_id": SID, "hook_event_name": "PreToolUse", "tool_name": "Read", "transcript_path": path });
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        w.hook(e)
    };
    let out = pre(serde_json::json!({}));
    assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (0, "", ""));
    assert_eq!(mock.spoken(), ["I'll check the auth module first."]);
    assert!(w.state(&format!("{SID}.work")).exists());

    std::fs::remove_file(w.state(&format!("{SID}.narr"))).unwrap(); // step past the rate limit
    pre(serde_json::json!({}));
    assert_eq!(mock.spoken().len(), 1, "the same note is never read twice");
}

#[test]
fn narration_skips_stale_notes_subagents_the_reply_itself_and_respects_the_switch() {
    let quiet = |config: &str, lines: &[serde_json::Value], extra: serde_json::Value, before: &dyn Fn(&World)| {
        let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
        let w = World::new(Some(&mock), config, &one_utterance());
        w.turn_on(SID);
        before(&w);
        let already = mock.tts().len();
        let mut e = serde_json::json!({ "session_id": SID, "hook_event_name": "PreToolUse", "transcript_path": transcript(&w, lines) });
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert_eq!(w.hook(e).code, 0);
        mock.tts().len() - already
    };
    let fresh = [said("I will look at the failing test now.", &now_iso(0))];
    let none = serde_json::json!({});
    assert_eq!(quiet("", &fresh, none.clone(), &|_| {}), 1, "the baseline does narrate");
    assert_eq!(quiet("", &[said("I will look at the failing test now.", &now_iso(-7200))], none.clone(), &|_| {}), 0, "a note from two hours ago");
    assert_eq!(quiet("", &fresh, serde_json::json!({ "agent_id": "sub-1" }), &|_| {}), 0, "a subagent's tool call");
    assert_eq!(quiet("narrate = off", &fresh, none.clone(), &|_| {}), 0, "narrate = off");
    assert_eq!(quiet("", &[said("```\ncode only\n```", &now_iso(0))], none.clone(), &|_| {}), 0, "nothing sayable");
    assert_eq!(quiet("", &[said("Ok.", &now_iso(0))], none.clone(), &|_| {}), 0, "too short to bother");
    assert_eq!(quiet("", &[], none.clone(), &|_| {}), 0, "empty transcript");
    assert_eq!(quiet("", &fresh, serde_json::json!({ "transcript_path": "/nonexistent" }), &|_| {}), 0, "missing transcript");
    // The reply Claude just finished must not come back as "narration" on the next tool call.
    let reply = "I will look at the failing test now. It was a typo.\n\n🔊 Fixed the typo.";
    assert_eq!(quiet("", &[said(reply, &now_iso(0))], none, &|w| assert_eq!(w.stop(reply).code, 2)), 0, "the previous reply's opening");
}

#[test]
fn pickers_are_refused_only_when_they_cannot_be_answered_by_voice() {
    let w = World::new(None, "approve_by_voice = off", &[]);
    let guard =
        |tool: &str| w.run(&["hook", "guard"], &serde_json::json!({ "session_id": SID, "hook_event_name": "PreToolUse", "tool_name": tool }).to_string());
    assert_eq!(guard("AskUserQuestion").stdout, "", "voice off: no opinion");
    w.turn_on(SID);
    let out = guard("AskUserQuestion");
    let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert!(v["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("🔊"));
    assert_eq!(guard("Bash").stdout, "");
}

#[test]
fn an_api_failure_is_announced_and_the_user_can_still_answer() {
    let mock = Mock::start(vec![pcm(100)], vec![h("try again")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "StopFailure", "error": "rate_limit", "last_assistant_message": "API Error: Rate limit reached" }));
    assert_eq!(out.code, 2);
    assert_eq!(mock.spoken(), ["Claude hit an error and stopped."]);
    assert!(out.stderr.contains("\n\ntry again\n\n"));
}

#[test]
fn an_older_claude_code_without_the_reply_field_falls_back_to_the_transcript() {
    let mock = Mock::start(vec![pcm(100)], vec![h("ok")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let path = transcript(&w, &[said("Details on screen.\n\n🔊 Read from the transcript.", &now_iso(0))]);
    let out = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "Stop", "transcript_path": path }));
    assert_eq!(out.code, 2);
    assert_eq!(mock.spoken(), ["Read from the transcript."]);
}

#[test]
fn audio_left_behind_by_a_killed_listener_is_swept_away() {
    let mock = Mock::start(vec![pcm(100)], vec![h("ok")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    for (name, secs) in [("utt-999.pcm", 3600), ("utt-998.wav", 400), ("utt-997.pcm", 5)] {
        std::fs::write(w.state(name), "someone's voice").unwrap();
        age(&w.state(name), secs);
    }
    assert_eq!(w.stop(REPLY).code, 2);
    assert!(!w.state("utt-999.pcm").exists() && !w.state("utt-998.wav").exists(), "stale clips are gone");
    assert!(w.state("utt-997.pcm").exists(), "a clip another listener is transcribing right now is left alone");
}

#[test]
fn sessions_that_crashed_days_ago_are_forgotten() {
    let w = World::new(None, "", &[]);
    w.turn_on(SID);
    w.turn_on("crashed-last-week");
    age(&w.state("crashed-last-week.on"), 4 * 86_400);
    let status = w.run(&["status"], "").stdout;
    assert!(status.contains("on in 1 session") && !status.contains("crashed-last-week"), "{status}");
    assert!(!w.state("crashed-last-week.on").exists() && w.state(&format!("{SID}.on")).exists());
}

#[test]
fn with_two_sessions_talking_each_reply_names_its_project() {
    let mock = Mock::start(vec![pcm(100)], vec![h("ok")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    std::fs::write(w.state("another-session.on"), "/work/shop").unwrap();
    // The other one was spoken to last: this one is not in front, and says its name.
    std::fs::write(w.state("front"), "another-session").unwrap();
    assert_eq!(w.stop("🔊 Build is green.").code, 2);
    assert_eq!(mock.spoken(), ["proj: Build is green."]);
}

// ───────────────────────── while Claude works: acknowledgement, narration, pulse ─────────────────────────

fn gone_within(pid: i32, ms: u64) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(ms) {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

const ASKED: &str = "the login test is flaky, find out why and fix it";

#[test]
fn what_was_understood_is_said_back_within_a_second_and_the_wake_waits_for_nothing() {
    let ack = "Chasing down why the login test flakes.";
    // The stand-ins take as long as the real services plausibly do: 350 ms for the fast
    // model to write a line, 150 ms for the voice to send its first sound.
    let mock = Mock::start(vec![pcm(400)], vec![h(ASKED)]);
    mock.script(vec![line(ack, 350)]);
    *mock.tts_delay.lock().unwrap() = Duration::from_millis(150);
    let w = World::live(&mock, "", &one_utterance());
    w.turn_on(SID);
    let out = w.stop(REPLY);
    let exited = Instant::now();
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains(&format!("\n\n{ASKED}\n\n")) && out.stdout.is_empty());

    // The mock answers the transcription at once, so its arrival is "the transcript is ready".
    let transcribed = mock.stt()[0].at;
    let before = w.played();
    let sound = when("the acknowledgement's first sound", || w.played() > before);
    let asked = mock.asked();
    assert_eq!(asked.len(), 1, "one request to the fast model");
    let (to_exit, to_ask, to_sound) = (exited - transcribed, asked[0].at - transcribed, sound - transcribed);
    assert!(exited < asked[0].at + Duration::from_millis(350), "Claude was woken while the line was still being written");
    assert!(to_exit < slow(Duration::from_millis(250)), "exit 2 came {to_exit:?} after the transcript");
    assert!(to_ask < slow(Duration::from_millis(250)), "the fast model was asked {to_ask:?} after the transcript");
    assert!(to_sound >= Duration::from_millis(500), "the stand-ins alone take 500 ms: {to_sound:?}");
    assert!(to_sound < slow(Duration::from_millis(1000)), "first sound {to_sound:?} after the transcript: the target is one second");

    wait_for("the acknowledgement to be logged", || w.log().contains("acknowledged:"));
    assert_eq!(mock.spoken(), [SPOKEN_REPLY, ack], "the reply, then the acknowledgement, through the same voice");
    let log = w.log();
    let said = log.lines().find(|l| l.contains("acknowledged:")).unwrap();
    let number_before = |unit: &str| said.split(unit).next().unwrap().split_whitespace().last().unwrap().parse::<u64>().unwrap();
    let (words_ms, voice_ms) = (number_before(" ms after the transcript"), number_before(" ms after it"));
    let ceiling = |ms: u64| slow(Duration::from_millis(ms)).as_millis() as u64;
    assert!((350..ceiling(900)).contains(&words_ms) && (500..ceiling(1000)).contains(&voice_ms) && voice_ms >= words_ms, "{said}");
    println!(
        "TIMING ack: exit 2 at {} ms, fast model asked at {} ms, first sound at {} ms after the transcript (parley's own clock: words {words_ms} ms, voice {voice_ms} ms; 500 ms of that is the stand-ins)",
        millis(to_exit),
        millis(to_ask),
        millis(to_sound)
    );

    // The request is the documented Messages shape, for a Haiku that does not deliberate.
    let (head, body) = (asked[0].head.to_lowercase(), asked[0].json());
    assert_eq!(asked[0].path, "/v1/messages");
    for header in ["x-api-key: ant-key-789", "anthropic-version: 2026-10-21", "content-type: application/json"] {
        assert!(head.contains(header), "{header} missing in {head}");
    }
    assert_eq!(body["model"], "claude-haiku-5-5");
    assert_eq!(body["thinking"], serde_json::json!({ "type": "disabled" }));
    assert_eq!(body["output_config"], serde_json::json!({ "effort": "low" }));
    assert_eq!(body["max_tokens"], 120);
    assert!(["temperature", "top_p", "top_k", "stream"].iter().all(|k| body.get(k).is_none()), "{body}");
    let system = body["system"].as_str().unwrap();
    for rule in ["at most 12 words", "language the user spoke", "never promise or predict a result", "never answer their question", "This time, "] {
        assert!(system.contains(rule), "{rule}");
    }
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(mock.prompts(), [format!("<previous_reply>\n{SPOKEN_REPLY}\n</previous_reply>\n<user_said>\n{ASKED}\n</user_said>")]);
}

#[test]
fn the_wake_is_no_later_with_the_acknowledgement_than_without() {
    let turn = |config: &str| {
        let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
        mock.script(vec![line("Looking into the flaky login test.", 300)]);
        let w = World::live(&mock, config, &one_utterance());
        w.turn_on(SID);
        let out = w.stop(REPLY);
        let exited = Instant::now();
        assert_eq!(out.code, 2);
        exited - mock.stt()[0].at
    };
    let median = |config: &str| {
        let mut all: Vec<Duration> = (0..5).map(|_| turn(config)).collect();
        all.sort();
        all[2]
    };
    let (with, without) = (median(""), median("ack = off\nheartbeat = off"));
    println!("TIMING wake: transcript to exit 2 is {} ms with the companion, {} ms with it switched off (medians of 5)", millis(with), millis(without));
    assert!(with < without + slow(Duration::from_millis(40)), "{with:?} with, {without:?} without");
    assert!(with < slow(Duration::from_millis(150)), "{with:?}");
}

#[test]
fn a_late_acknowledgement_is_dropped_whole() {
    // The line would take 1.5 s; the budget here is 400 ms.
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    mock.script(vec![line("Too late to be worth saying.", 1500)]);
    let w = World::live(&mock, "ack_budget_ms = 400", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    let transcribed = mock.stt()[0].at;
    let before = w.played();
    let dropped = when("the drop to be logged", || w.log().contains("acknowledgement dropped:")) - transcribed;
    assert!(dropped >= Duration::from_millis(400) && dropped < slow(Duration::from_millis(800)), "gave up {dropped:?} after the transcript");
    println!("TIMING drop: with a 400 ms budget and a 1500 ms model, the acknowledgement was abandoned {} ms after the transcript", millis(dropped));
    std::thread::sleep(Duration::from_millis(1500)); // well past the moment the line would have arrived
    assert_eq!(mock.spoken(), [SPOKEN_REPLY], "nothing was said late");
    assert_eq!(w.played(), before, "not one sample");
    assert!(!w.log().contains("acknowledged:"));
}

#[test]
fn an_acknowledgement_never_lands_on_claudes_own_voice() {
    let run = |before_the_line: &dyn Fn(&World)| {
        let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
        mock.script(vec![line("Looking into the flaky login test.", 400)]);
        let w = World::live(&mock, "", &one_utterance());
        w.turn_on(SID);
        assert_eq!(w.stop(REPLY).code, 2);
        wait_for("the fast model to be asked", || mock.asked().len() == 1);
        before_the_line(&w);
        wait_for("the outcome", || w.log().contains("acknowledgement dropped:") || w.log().contains("acknowledged:"));
        std::thread::sleep(Duration::from_millis(100));
        (mock.spoken().len(), w.log())
    };
    // Claude's narration (or its reply) started while the line was being written.
    let (spoken, log) = run(&|w| touch(&w.state(&format!("{SID}.spoke"))).unwrap());
    assert!(spoken == 1 && log.contains("dropped: Claude's own words came first"), "{log}");
    // Another parley voice holds the floor at the moment the line is ready.
    let held = std::cell::RefCell::new(None);
    let (spoken, log) = run(&|w| {
        *held.borrow_mut() = Some(hold_lock(&w.state("speech.lock")));
    });
    assert!(spoken == 1 && log.contains("dropped: another voice was speaking"), "{log}");
    // The session was switched off meanwhile: silence, and nothing to log.
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    mock.script(vec![line("Looking into the flaky login test.", 300)]);
    let w = World::live(&mock, "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    wait_for("the fast model to be asked", || mock.asked().len() == 1);
    assert_eq!(w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "SessionEnd" })).code, 0);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(mock.spoken().len(), 1);
}

#[test]
fn without_a_key_or_with_nothing_to_paraphrase_there_is_no_acknowledgement() {
    let turn = |w: &World, mock: &Mock| {
        w.turn_on(SID);
        assert_eq!(w.stop(REPLY).code, 2);
        std::thread::sleep(Duration::from_millis(500));
        (mock.asked().len(), mock.spoken().len(), w.log().contains("acknowledg"))
    };
    // No Anthropic key: no request, no canned phrase, nothing in the log about it.
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    mock.script(vec![line("Never asked for.", 0)]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.fake_say();
    assert_eq!(turn(&w, &mock), (0, 1, false));
    assert_eq!(w.read("say.txt"), "", "and the built-in voice said nothing either");
    // A key, but switched off.
    let w = World::live(&mock, "ack = off", &one_utterance());
    assert_eq!(turn(&w, &mock), (0, 2, false));
    // A key, but "yes" has nothing to say back: the chime is the acknowledgement.
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes.")]);
    mock.script(vec![line("Never asked for.", 0)]);
    assert_eq!(turn(&World::live(&mock, "", &one_utterance()), &mock), (0, 1, false));
    // The key can come from the environment, as the ElevenLabs one can.
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    mock.script(vec![line("Looking into the flaky login test.", 0)]);
    let w = World::new(Some(&mock), &format!("anthropic_base = http://127.0.0.1:{}", mock.port), &one_utterance()).set("ANTHROPIC_API_KEY", "from-env-321");
    assert_eq!(turn(&w, &mock), (1, 2, true));
    assert!(mock.asked()[0].head.to_lowercase().contains("x-api-key: from-env-321"));
}

#[test]
fn a_failing_fast_model_costs_only_the_acknowledgement() {
    let bodies = [
        (401, r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#, "HTTP 401 authentication_error"),
        (529, r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#, "HTTP 529 overloaded_error"),
        (
            200,
            r#"{"type":"message","content":[],"stop_reason":"refusal","stop_details":{"type":"refusal","category":"general_harms"}}"#,
            "the model stopped with refusal",
        ),
        (200, r#"{"type":"message","content":[{"type":"text","text":"Looking into the"}],"stop_reason":"max_tokens"}"#, "the model stopped with max_tokens"),
        (
            200,
            r#"{"type":"message","content":[{"type":"thinking","thinking":"","signature":"x"}],"stop_reason":"end_turn"}"#,
            "the model wrote no line that can be spoken",
        ),
        (200, "<html>bad gateway</html>", "the model stopped with nothing"),
    ];
    for (code, body, logged) in bodies {
        let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
        mock.script(vec![(code, body.to_string(), Duration::ZERO)]);
        let w = World::live(&mock, "", &one_utterance());
        w.turn_on(SID);
        let out = w.stop(REPLY);
        assert_eq!(out.code, 2, "{logged}: Claude is woken all the same");
        wait_for(logged, || w.log().contains("acknowledgement dropped:"));
        assert!(w.log().contains(&format!("acknowledgement dropped: {logged}")), "{}", w.log());
        assert_eq!(mock.spoken().len(), 1, "{logged}: nothing is said in its place");
        assert!(!w.log().contains("invalid x-api-key") && !w.log().contains("bad gateway"), "an API's own words are not logged");
    }
    // A thinking block before the text is skipped, not read out.
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    let body = r#"{"content":[{"type":"thinking","thinking":"hm","signature":"x"},{"type":"text","text":"\"Looking into the flaky login test.\""}],"stop_reason":"end_turn"}"#;
    mock.script(vec![(200, body.to_string(), Duration::ZERO)]);
    let w = World::live(&mock, "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    wait_for("the acknowledgement", || mock.spoken().len() == 2);
    assert_eq!(mock.spoken()[1], "Looking into the flaky login test.");
}

#[test]
fn what_was_said_never_reaches_a_log_a_file_or_a_command_line() {
    // With `record = off` nothing anywhere holds the words; with the record kept, the record
    // alone does, and only its owner can read it.
    for config in ["record = off", ""] {
        what_was_said_reaches_the_record_alone(config);
    }
}

fn what_was_said_reaches_the_record_alone(config: &str) {
    let said = "rotate the staging database password tonight";
    let ack = "Rotating the staging database password tonight.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    mock.script(vec![line(ack, 400)]);
    let w = World::live(&mock, config, &one_utterance());
    w.fake("curl", &format!("args >> $T/curl.args\nexec {}", real_curl().display()));
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);

    // While the line is being written: what does `ps` show?
    wait_for("the fast model to be asked", || mock.asked().len() == 1);
    let pid = w.companion(SID).expect("the companion is alive");
    #[cfg(unix)]
    let ps = |args: &[&str]| String::from_utf8_lossy(&Command::new("/bin/ps").args(args).output().unwrap().stdout).to_string();
    // A process listing (`ps`) is a Unix tool; on Windows the curl arguments below still show it.
    #[cfg(unix)]
    {
        assert_eq!(ps(&["-o", "command=", "-p", &pid.to_string()]).trim(), format!("{} ack", env!("CARGO_BIN_EXE_parley")), "its command line says nothing");
        // Every parley and curl process on the machine, this test's and its neighbours'.
        let everything = ps(&["-axww", "-o", "command="]);
        let program = |l: &str| l.split_whitespace().next().unwrap_or("").to_string();
        let ours: Vec<&str> = everything.lines().filter(|l| program(l) == env!("CARGO_BIN_EXE_parley") || program(l).ends_with("curl")).collect();
        assert!(ours.iter().any(|l| l.ends_with(" ack")), "{ours:?}");
        for secret in ["staging database", "ant-key-789", "test-key-123"] {
            assert!(!ours.iter().any(|l| l.contains(secret)), "{secret} is visible in a process listing: {ours:?}");
        }
    }
    let _ = pid;
    wait_for("the acknowledgement", || w.log().contains("acknowledged:"));
    assert_eq!(mock.spoken().last().unwrap(), ack);

    let args = w.read("curl.args");
    assert!(args.matches("-q -sS -K -").count() >= 4, "every request went through the wrapper: {args}");
    for secret in ["staging", "database", "Rotating", "ant-key-789", "test-key-123"] {
        assert!(!args.contains(secret), "{secret} was on a curl command line: {args}");
    }
    // Every file parley can write to. Only the mock's own recordings may hold the words.
    let mut files = vec![];
    let mut dirs = vec![w.dir.clone()];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                dirs.push(e.path());
            } else {
                files.push(e.path());
            }
        }
    }
    assert!(files.len() >= 8, "{files:?}");
    let record = w.state(&format!("{SID}.record"));
    if config.is_empty() {
        let kept = std::fs::read_to_string(&record).unwrap();
        assert!(kept.contains(said) && !kept.contains("Rotating"), "{kept}");
        assert_eq!(mode(&record), 0o600);
    } else {
        assert!(!record.exists());
    }
    // What is on its way to Claude is shown in the strip from a file of its own, private to
    // the user, until it arrives (pending.rs).
    let pending = w.state(&format!("{SID}.pending"));
    if pending.exists() {
        assert_eq!(mode(&pending), 0o600);
    }
    for file in files.iter().filter(|f| **f != record && **f != pending) {
        let bytes = std::fs::read(file).unwrap();
        for words in ["staging database", "Rotating the staging"] {
            assert!(find(&bytes, words.as_bytes()).is_none(), "{words:?} was written to {}", file.display());
        }
    }
    for file in files.iter().filter(|f| f.starts_with(w.state(""))) {
        let bytes = std::fs::read(file).unwrap();
        assert!(find(&bytes, b"ant-key-789").is_none() && find(&bytes, b"test-key-123").is_none(), "a key was written to {}", file.display());
    }
}

/// A PreToolUse event with a transcript in which Claude wrote no note.
fn pre(w: &World, tool: &str, input: serde_json::Value, extra: serde_json::Value) -> Out {
    let path = w.dir.join("silent.jsonl");
    std::fs::write(&path, tool_use(&now_iso(0)).to_string() + "\n").unwrap();
    let mut e = serde_json::json!({ "session_id": SID, "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input, "transcript_path": path });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    w.hook(e)
}

fn bash(description: &str) -> serde_json::Value {
    serde_json::json!({ "command": "cargo test --release -- --secret-flag", "description": description })
}

#[test]
fn a_tool_call_is_narrated_when_claude_wrote_no_note_but_sparingly() {
    let none = || serde_json::json!({});
    let mock = Mock::start(vec![pcm(100)], vec![]);
    mock.script(vec![line("Running the full test suite now.", 0), line("Editing the hooks file.", 0), line("Never needed.", 0)]);
    let w = World::live(&mock, "narrate_gap_s = 1\nlang = sv", &[]);
    w.turn_on(SID);

    let out = pre(&w, "Bash", bash("Run the full test suite"), none());
    assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (0, "", ""));
    assert_eq!(mock.spoken(), ["Running the full test suite now."]);
    assert_eq!(mock.prompts(), ["Tool: Bash\nStep: run a command: Run the full test suite"], "the description, never the command");
    let system = mock.asked()[0].json()["system"].as_str().unwrap().to_string();
    assert!(system.contains("at most 10 words") && system.ends_with("Speak Swedish."), "{system}");
    assert!(w.log().contains("narrated a tool call (Bash)") && !w.log().contains("test suite"), "the log says that, not what");

    // Inside the gap: nothing, and the fast model is not even asked.
    pre(&w, "Edit", serde_json::json!({ "file_path": "/work/proj/src/hooks.rs" }), none());
    assert_eq!(mock.asked().len(), 1, "one line a second at most (ten by default)");
    std::thread::sleep(Duration::from_millis(1100));
    // The same step again is not news.
    pre(&w, "Bash", bash("Run the full test suite"), none());
    assert_eq!(mock.asked().len(), 1, "the same step twice in a row is said once");
    // A subagent's tool call is not this conversation's.
    pre(&w, "Edit", serde_json::json!({ "file_path": "/work/proj/src/hooks.rs" }), serde_json::json!({ "agent_id": "sub-1" }));
    // The user is speaking.
    touch(&w.state("talking")).unwrap();
    pre(&w, "Edit", serde_json::json!({ "file_path": "/work/proj/src/hooks.rs" }), none());
    std::fs::remove_file(w.state("talking")).unwrap();
    // Another parley voice is speaking.
    {
        let _lock = hold_lock(&w.state("speech.lock"));
        pre(&w, "Edit", serde_json::json!({ "file_path": "/work/proj/src/hooks.rs" }), none());
    }
    // A tool with nothing sayable about it, and a command with no description.
    pre(&w, "TodoWrite", serde_json::json!({ "todos": [] }), none());
    pre(&w, "Bash", serde_json::json!({ "command": "rm -rf build" }), none());
    assert_eq!(mock.asked().len(), 1, "none of those reached the fast model");
    // A different step, after the gap: narrated.
    pre(&w, "Edit", serde_json::json!({ "file_path": "/work/proj/src/hooks.rs", "old_string": "let secret = 1;" }), none());
    assert_eq!(mock.spoken(), ["Running the full test suite now.", "Editing the hooks file."]);
    assert_eq!(mock.prompts()[1], "Tool: Edit\nStep: edit a file: hooks.rs", "the file's name, not its path or contents");

    // Claude's own note always wins: it is read as written and the fast model stays out of it.
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::remove_file(w.state(&format!("{SID}.narr"))).ok();
    let noted = transcript(&w, &[said("I'll rerun the suite to confirm the fix.", &now_iso(0)), tool_use(&now_iso(0))]);
    pre(&w, "Bash", bash("Rerun the suite"), serde_json::json!({ "transcript_path": noted }));
    assert_eq!(mock.spoken().last().unwrap(), "I'll rerun the suite to confirm the fix.");
    assert_eq!(mock.asked().len(), 2);
}

#[test]
fn tool_narration_needs_no_key_for_claudes_own_words_and_can_be_switched_off() {
    let none = || serde_json::json!({});
    let mock = Mock::start(vec![pcm(100)], vec![]);
    mock.script(vec![line("Running the full test suite now.", 0)]);
    // No key and no lane: Claude's own description of a command is said as it is when it
    // says what is under way. No model is asked, and a call that comes without such a
    // sentence (a file being read) is not narrated.
    let w = World::new(Some(&mock), "narrate_gap_s = 0", &[]);
    w.turn_on(SID);
    assert_eq!(pre(&w, "Bash", bash("Running the full test suite"), none()).code, 0);
    assert_eq!(pre(&w, "Read", serde_json::json!({ "file_path": "/a/b/hooks.rs" }), none()).code, 0);
    assert!(mock.asked().is_empty(), "no model wrote this");
    assert_eq!(mock.spoken(), ["Running the full test suite."]);
    assert_eq!(w.read(&format!("state/{SID}.step")), "Running the full test suite", "and a later check-in can say which step it is on");
    // In the order form it would sound like an instruction to the listener: with no model to
    // put it as something under way, nothing is said, and no check-in quotes it.
    assert_eq!(pre(&w, "Bash", bash("Run the linter"), none()).code, 0);
    assert_eq!(mock.spoken(), ["Running the full test suite."]);
    assert!(!w.state(&format!("{SID}.step")).exists());
    assert!(w.log().contains("tool narration skipped: no line from the lane in time"), "{}", w.log());
    // The same in Swedish: the present tense is said, the order is not.
    let w = World::new(Some(&mock), "narrate_gap_s = 0\nlang = sv", &[]);
    w.turn_on(SID);
    pre(&w, "Bash", bash("Letar efter felet i inloggningen"), none());
    pre(&w, "Bash", bash("Kör testerna"), none());
    pre(&w, "Agent", serde_json::json!({ "description": "Leta efter minnesläckan", "prompt": "long" }), none());
    assert_eq!(mock.spoken(), ["Running the full test suite.", "Letar efter felet i inloggningen."]);
    assert!(mock.asked().is_empty());
    let mock = Mock::start(vec![pcm(100)], vec![]);
    mock.script(vec![line("Running the full test suite now.", 0)]);
    // A key, but switched off.
    let w = World::live(&mock, "narrate_tools = off", &[]);
    w.turn_on(SID);
    pre(&w, "Bash", bash("Run the full test suite"), none());
    assert!(mock.asked().is_empty() && mock.tts().is_empty());
    // `narrate = off` silences Claude's own notes only; the tool call is still described.
    let w = World::live(&mock, "narrate = off", &[]);
    w.turn_on(SID);
    let noted = transcript(&w, &[said("I'll rerun the suite to confirm the fix.", &now_iso(0))]);
    pre(&w, "Bash", bash("Run the full test suite"), serde_json::json!({ "transcript_path": noted }));
    assert_eq!(mock.spoken(), ["Running the full test suite now."]);
    // A fast model that fails or dawdles costs the narration and nothing else.
    let mock = Mock::start(vec![pcm(100)], vec![]);
    mock.script(vec![(500, r#"{"type":"error","error":{"type":"api_error","message":"boom"}}"#.to_string(), Duration::ZERO)]);
    let w = World::live(&mock, "", &[]);
    w.turn_on(SID);
    assert_eq!(pre(&w, "Bash", bash("Run the full test suite"), none()).code, 0);
    assert!(mock.tts().is_empty() && w.log().contains("tool narration skipped: HTTP 500 api_error"), "{}", w.log());
}

#[test]
fn tool_narration_keeps_its_distance() {
    // Claude calls one tool after another for four seconds; the gap is one second.
    let mock = Mock::start(vec![pcm(100)], vec![]);
    mock.script(vec![line("Working on the next step.", 50)]);
    let w = World::live(&mock, "narrate_gap_s = 1", &[]);
    w.turn_on(SID);
    let (began, mut calls, mut slowest) = (Instant::now(), 0, Duration::ZERO);
    // At least four seconds and at least eight calls, however slow the machine is today.
    while began.elapsed() < Duration::from_secs(4) || (calls < 8 && began.elapsed() < Duration::from_secs(30)) {
        calls += 1;
        slowest = slowest.max(pre(&w, "Bash", bash(&format!("Step number {calls}")), serde_json::json!({})).took);
    }
    let lasted = began.elapsed();
    let at: Vec<Instant> = mock.tts().iter().map(|r| r.at).collect();
    let gaps: Vec<u128> = at.windows(2).map(|p| millis(p[1] - p[0])).collect();
    println!(
        "TIMING narration: {calls} tool calls in {} ms with narrate_gap_s = 1 gave {} spoken lines, {gaps:?} ms apart (slowest hook {} ms)",
        millis(lasted),
        at.len(),
        millis(slowest)
    );
    assert!(calls >= 8, "{calls} tool calls");
    assert!(at.len() >= 3, "{} narrations in {lasted:?}", at.len());
    assert!(at.len() as u64 <= lasted.as_secs() + 1, "{} narrations in {lasted:?}: more than one a second", at.len());
    assert!(gaps.iter().all(|g| *g >= 1000), "{gaps:?}");
    assert_eq!(mock.asked().len(), at.len(), "the fast model is asked only for lines that can be spoken");
}

/// Watch the speaker for `ms` and return when each burst of sound began, relative to `since`, with its size.
/// Growth within `JOINED` of the last growth belongs to the same burst: one sound can reach
/// the file in more than one write (on Windows a 4800-byte line was seen as 4096 + 704).
fn bursts(w: &World, since: Instant, ms: u64) -> Vec<(u128, u64)> {
    const JOINED: Duration = Duration::from_millis(50);
    let (began, mut size, mut seen, mut last) = (Instant::now(), w.played(), Vec::<(u128, u64)>::new(), None::<Instant>);
    while began.elapsed() < Duration::from_millis(ms) {
        std::thread::sleep(Duration::from_millis(2));
        let now = w.played();
        if now > size {
            match seen.last_mut() {
                Some(burst) if last.is_some_and(|l| l.elapsed() < JOINED) => burst.1 += now - size,
                _ => seen.push((millis(since.elapsed()), now - size)),
            }
            (size, last) = (now, Some(Instant::now()));
        }
    }
    seen
}

const PULSE_BYTES: u64 = 48 * (80 + 110);

#[test]
fn a_quiet_pulse_marks_the_silence_while_claude_works() {
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    let w = World::new(Some(&mock), "waiting = pulse\nheartbeat_after_s = 0.6\nheartbeat_every_s = 0.8\nheartbeat_say_every = 0", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    let heard = mock.stt()[0].at;
    assert!(w.state(&format!("{SID}.work")).exists(), "Claude has been woken: it is working");
    // The companion is alive and has nothing of the listener's: not its pipes (or `stop` above
    // would still be waiting for them to close), and not the microphone.
    let pid = w.companion(SID).expect("the companion outlives the hook");
    assert!(w.run(&["status"], "").stdout.contains("listening    nobody (the microphone is free)"));
    #[cfg(unix)]
    {
        assert_eq!(unsafe { libc::getsid(pid) }, pid, "it leads a session of its own");
        assert_ne!(unsafe { libc::getsid(pid) }, unsafe { libc::getsid(0) });
    }

    // Nothing has been said since the user spoke: first pulse after 0.6 s, then every 0.8 s.
    // The floors are counted from the user's words, which come before everything else, so
    // they need no slack: pulse n can never come before 600 + 800 n ms. A gap between two
    // pulses is measured with the delay of two writes in it, so only its ceiling is checked.
    // The window ends just before a fourth pulse could come (3000 ms).
    let seen = bursts(&w, heard, 2990 - millis(heard.elapsed()) as u64);
    let at: Vec<u128> = seen.iter().map(|b| b.0).collect();
    println!("TIMING pulse: with heartbeat_after_s = 0.6 and heartbeat_every_s = 0.8, pulses came {at:?} ms after the user's words");
    assert_eq!(at.len(), 3, "{at:?}");
    assert!(seen.iter().all(|b| b.1 == PULSE_BYTES), "each is the two-note pulse and nothing else: {seen:?}");
    assert!(at.iter().enumerate().all(|(n, &ms)| ms >= 600 + 800 * n as u128), "a pulse came early: {at:?}");
    assert!(at[0] < millis(slow(Duration::from_millis(900))), "first pulse after {} ms", at[0]);
    assert!(at.windows(2).all(|p| p[1] - p[0] < millis(slow(Duration::from_millis(1100)))), "{at:?}");
    assert!(mock.asked().is_empty() && mock.spoken().len() == 1, "the pulse needs no key and says nothing");

    // A voice resets the silence: half a second after a pulse something is said, so the next
    // pulse comes 0.6 s after that, not 0.8 s after the last one.
    let size = w.played();
    let pulse = when("the next pulse", || w.played() > size);
    std::thread::sleep(Duration::from_millis(500));
    touch(&w.state(&format!("{SID}.spoke"))).unwrap();
    // (Watched until about 1.7 s after that pulse: the one after the next is due at 1.9 s.)
    let next = bursts(&w, pulse, 1200);
    assert!(next.len() == 1 && (1100..millis(slow(Duration::from_millis(1400)))).contains(&next[0].0), "{next:?}");
    // Waiting for the user's approval is not working: the permission notice silences the pulse...
    assert_eq!(w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "Notification", "notification_type": "permission_prompt" })).code, 0);
    assert_eq!(mock.spoken().last().unwrap(), "Claude needs your approval.");
    assert_eq!(bursts(&w, heard, 1500), [], "no pulse while Claude waits for approval");
    // ...until the tool runs.
    assert_eq!(w.with("PARLEY_INTERRUPT", "off").hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse" })).code, 0);
    // (A second of grace: the first run of a freshly built binary starts slowly on macOS.)
    assert!((1..=2).contains(&bursts(&w, heard, 1000).len()), "work resumed, and a pulse was overdue");
    // The user is speaking: not now.
    let talking = Instant::now();
    while talking.elapsed() < Duration::from_millis(1500) {
        touch(&w.state("talking")).unwrap();
        assert_eq!(bursts(&w, heard, 100), [], "no pulse over the user");
    }
    std::fs::remove_file(w.state("talking")).unwrap();
    // Watched for at most 750 ms: the pulse after the overdue one comes 800 ms later.
    assert_eq!(bursts(&w, heard, millis(slow(Duration::from_millis(500))).min(750) as u64).len(), 1, "it was overdue");

    // The turn ends: the reply is spoken, the pulse stops, the companion is gone.
    assert_eq!(w.companion(SID), Some(pid), "one companion for the whole turn");
    assert_eq!(w.with("PARLEY_MIC_FILE", "/nonexistent").stop("🔊 All done.").code, 0);
    assert!(gone_within(pid, 500), "the companion ends with the turn");
    let settled = w.played();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(w.played(), settled, "no pulse after the turn");
}

#[test]
fn on_headphones_a_soft_loop_plays_while_claude_works_and_yields_to_the_user() {
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    let w = World::new(Some(&mock), "waiting = auto\nheadphones = on\nheartbeat_say_every = 0", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    let pid = w.companion(SID).expect("the companion outlives the hook");
    // The reply's voice ends, and after a moment's quiet the loop fades in and keeps going:
    // about a second of sound a second (48 bytes a millisecond).
    std::thread::sleep(Duration::from_millis(2500));
    let rate = |ms: u64| {
        let before = w.played();
        std::thread::sleep(Duration::from_millis(ms));
        w.played() - before
    };
    let playing = rate(1000);
    assert!((40_000..=56_000).contains(&playing), "the loop plays in real time: {playing} bytes in a second");
    // The user starts talking: within a fade it stops, and nothing more is queued.
    let talking = std::thread::spawn({
        let path = w.state("talking");
        move || {
            for _ in 0..30 {
                touch(&path).unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(rate(600), 0, "quiet while the user talks");
    talking.join().unwrap();
    std::fs::remove_file(w.state("talking")).unwrap();
    // Free again: it comes back.
    std::thread::sleep(Duration::from_millis(1200));
    assert!(rate(500) > 10_000, "the loop returns after the user");
    // Nothing said over it (the spoken pulse is off here).
    assert!(!mock.spoken().iter().any(|s| s == "Still working on it."), "{:?}", mock.spoken());
    // The turn ends: it fades and is gone.
    assert_eq!(w.with("PARLEY_MIC_FILE", "/nonexistent").stop("🔊 All done.").code, 0);
    assert!(gone_within(pid, 1000), "the companion ends with the turn");
    let settled = w.played();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(w.played(), settled, "silence after the turn");
}

#[test]
fn the_first_pulse_of_a_turn_and_every_third_after_it_is_said_in_words() {
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    let w = World::new(Some(&mock), "waiting = pulse\nheartbeat_after_s = 0.6\nheartbeat_every_s = 0.8", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    let heard = mock.stt()[0].at;
    let pid = w.companion(SID).expect("the companion outlives the hook");
    // Pulses 1 and 4 are words (the stand-in voice: 100 ms), 2, 3 and 5 the two notes.
    let words = 48 * 100;
    let seen: Vec<u64> = bursts(&w, heard, 4800 - millis(heard.elapsed()) as u64).iter().map(|b| b.1).collect();
    assert!(seen.len() >= 5, "{seen:?}");
    assert_eq!(seen[..5], [words, PULSE_BYTES, PULSE_BYTES, words, PULSE_BYTES], "{seen:?}");
    // Two plain check-ins from the pool, never the same twice in a turn; no model is asked.
    let said: Vec<String> = mock.spoken().into_iter().skip(1).collect();
    assert!(said.len() >= 2 && said[0] != said[1], "{said:?}");
    assert!(w.log().matches("check-in said, from the pool").count() >= 2, "{}", w.log());
    assert!(mock.asked().is_empty());
    assert_eq!(w.with("PARLEY_MIC_FILE", "/nonexistent").stop("🔊 All done.").code, 0);
    assert!(gone_within(pid, 500), "the companion ends with the turn");
}

#[test]
fn the_pulse_follows_typed_turns_too_and_knows_when_to_stay_away() {
    let fast = "waiting = pulse\nheartbeat_after_s = 0.3\nheartbeat_every_s = 0.4\nheartbeat_say_every = 0";
    let typed = |w: &World, extra: serde_json::Value| {
        let mut e = serde_json::json!({ "session_id": SID, "hook_event_name": "UserPromptSubmit", "prompt": "now fix the tests" });
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let out = w.hook(e);
        assert!(out.code == 0 && out.stdout.contains("Voice mode is on"), "{}", out.stdout);
        assert!(out.took < slow(Duration::from_millis(500)), "starting the companion does not hold the prompt up: {:?}", out.took);
    };
    let w = World::new(None, fast, &[]);
    w.turn_on(SID);
    typed(&w, serde_json::json!({}));
    let first = when("the companion", || w.companion(SID).is_some());
    let seen = bursts(&w, first, 1000);
    assert!(seen.len() >= 2 && seen.iter().all(|b| b.1 == PULSE_BYTES), "{seen:?}");
    // A second prompt brings a second companion; the first steps aside.
    let old = w.companion(SID).unwrap();
    typed(&w, serde_json::json!({}));
    assert!(gone_within(old, 500), "one companion per session");
    let new = w.companion(SID).expect("the newer one");
    assert_ne!(old, new);
    // `parley off` in a terminal ends it.
    assert_eq!(w.run(&["off"], "").code, 0);
    assert!(gone_within(new, 500));
    assert!(w.session_files(".aside").is_empty() && w.session_files(".spoke").is_empty(), "and leaves no session file behind");

    // Esc: the transcript ends with the interruption, there is no Stop hook, and the pulse must not go on.
    let w = World::new(None, fast, &[]);
    w.turn_on(SID);
    let esc = serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "text", "text": "[Request interrupted by user]" }] } });
    let path = transcript(&w, &[tool_use(&now_iso(0)), esc.clone()]);
    typed(&w, serde_json::json!({ "transcript_path": path }));
    assert_eq!(bursts(&w, Instant::now(), 1200), [], "an interrupted turn is not work");
    // Work that resumes is work again.
    transcript(&w, &[esc, tool_use(&now_iso(0))]);
    assert!(!bursts(&w, Instant::now(), 1000).is_empty());

    // Switched off, alone or with all chimes: no pulse, and with nothing to do, no companion at all.
    for config in ["heartbeat = off", "chimes = off"] {
        let w = World::new(None, &format!("{fast}\n{config}"), &[]);
        w.turn_on(SID);
        typed(&w, serde_json::json!({}));
        assert_eq!(bursts(&w, Instant::now(), 900), [], "{config}");
        assert_eq!(w.played(), 0);
        assert!(w.session_files(".aside").is_empty(), "{config}: nothing was started");
    }
}

// ───────────────────────── which microphone ─────────────────────────

#[test]
fn a_wireless_headset_keeps_its_quality_and_the_user_is_told_when_it_cannot() {
    const BOTH: &str = "Sam's AirPods Pro|bluetooth|default; MacBook Pro Microphone|builtin";
    const SPARED: &str = "MacBook Pro Microphone, not the default Sam's AirPods Pro: a headset's own microphone would drop it to call quality";
    let notice = "The headset's own microphone is the only one, so sound is in call quality.";
    let world = |config: &str, inputs: &str| {
        let mock = Mock::start(vec![pcm(100)], vec![h("carry on with it")]);
        let w = World::new(Some(&mock), config, &one_utterance()).set("PARLEY_INPUTS", inputs);
        w.fake_say();
        w.fake("claude", "print parley");
        (mock, w)
    };

    // AirPods are the default input and the Mac has its own microphone: that one is used, silently.
    let (mock, w) = world("", BOTH);
    let status = w.run(&["status"], "").stdout;
    assert!(status.contains(&format!("microphone   {SPARED}")) && !status.contains("WARNING"), "{status}");
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    assert_eq!(w.stop(REPLY).code, 2);
    assert_eq!(mock.spoken(), [SPOKEN_REPLY, SPOKEN_REPLY], "nothing to announce");
    assert_eq!(w.log().matches(&format!("microphone: {SPARED}")).count(), 1, "logged once, not every turn: {}", w.log());
    let doctor = w.run(&["doctor"], "").stdout;
    assert!(doctor.contains(&format!("ok    microphone  {SPARED}")) && !doctor.contains("WARN"), "{doctor}");

    // The headset's microphone is the only one: it is used, and the user hears why, once.
    let (mock, w) = world("", "Sam's AirPods Pro|bluetooth|default");
    let status = w.run(&["status"], "").stdout;
    assert!(status.contains("microphone   Sam's AirPods Pro (a headset's own microphone, and no other microphone was found)"), "{status}");
    assert!(
        status.contains("WARNING: this is a wireless headset's microphone and no other was found: while parley listens, the headset drops to call quality."),
        "{status}"
    );
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    assert_eq!(mock.spoken(), [SPOKEN_REPLY, notice], "said after the reply, before listening");
    assert_eq!(w.stop(REPLY).code, 2);
    assert_eq!(mock.spoken().iter().filter(|s| *s == notice).count(), 1, "once per session");
    assert_eq!(w.log().matches("is the only microphone, so the headset runs in call quality").count(), 1, "{}", w.log());
    let doctor = w.run(&["doctor"], "");
    assert!(doctor.stdout.contains("WARN  microphone  this is a wireless headset's microphone and no other was found"), "{}", doctor.stdout);
    assert_eq!(doctor.code, 0, "a warning, not a failure: {}", doctor.stdout);
    // A new session is told again; a listener in the background never speaks up about it.
    w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "SessionEnd" }));
    w.turn_on(SID);
    let (already, heard) = (mock.tts().len(), mock.stt().len());
    assert_eq!(w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse" })).code, 0);
    assert_eq!(mock.stt().len(), heard + 1, "it did listen, on the headset's microphone");
    assert_eq!(mock.tts().len(), already, "not from a background listener");
    assert_eq!(w.stop(REPLY).code, 2);
    // Told again, this time from the sound kept the first time: no second request for it.
    assert_eq!(w.log().matches("is the only microphone, so the headset runs in call quality").count(), 2, "{}", w.log());
    assert_eq!(mock.spoken().iter().filter(|s| *s == notice).count(), 1);

    // An explicit input_device always wins, and is the user's own decision: warned about, not announced.
    let (mock, w) = world("input_device = airpods", BOTH);
    let status = w.run(&["status"], "").stdout;
    assert!(
        status.contains("microphone   Sam's AirPods Pro (set as input_device)") && status.contains("WARNING: this is a wireless headset's microphone: while"),
        "{status}"
    );
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    assert_eq!(mock.spoken(), [SPOKEN_REPLY]);
    let own = if cfg!(target_os = "macos") { "the Mac's own" } else { "the computer's own" };
    assert!(w.run(&["doctor"], "").stdout.contains(&format!("Set input_device = auto to use {own} microphone instead.")));
    // A configured device that is not there: the automatic choice, and the doctor says so.
    let (_mock, w) = world("input_device = Scarlett", BOTH);
    let doctor = w.run(&["doctor"], "").stdout;
    assert!(
        doctor.contains(&format!("ok    microphone  {SPARED}")) && doctor.contains("WARN  microphone  input_device = Scarlett matches no microphone"),
        "{doctor}"
    );
    // Nothing to choose from.
    let (_mock, w) = world("", "");
    assert!(w.run(&["status"], "").stdout.contains("microphone   no microphone found"));
}

// ───────────────────────── a reader that has gone ─────────────────────────

#[test]
fn a_hook_whose_reader_has_gone_exits_quietly() {
    let w = World::new(None, "", &[]);
    let prompt = |text: &str| serde_json::json!({ "session_id": SID, "hook_event_name": "UserPromptSubmit", "cwd": "/work/proj", "prompt": text }).to_string();
    // Each of these writes to stdout; with nobody reading, the write fails with EPIPE.
    assert_eq!(w.run_unheard(&["hook"], &prompt("/parley")), 0);
    assert!(w.state(&format!("{SID}.on")).exists(), "the switch still happened");
    assert_eq!(w.run_unheard(&["hook"], &prompt("fix the tests")), 0);
    let guard = serde_json::json!({ "session_id": SID, "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion" }).to_string();
    assert_eq!(w.run_unheard(&["hook", "guard"], &guard), 0);
    for command in [&["status"][..], &["log"], &["version"], &["help"], &["doctor"], &["voices"], &["nonsense"]] {
        w.run_unheard(command, "");
    }
    assert!(!w.log().contains("internal error") && !w.log().contains("panicked"), "a closed pipe is not an error: {}", w.log());
}

// ───────────────────────── lifecycle: who holds the microphone ─────────────────────────

fn slow_listener(mock: &Mock, config: &str) -> World {
    // Real-time pacing and 40 s of room noise: a listener that is still listening.
    World::new(Some(mock), config, &audio(&[Quiet(40_000)])).unset("PARLEY_FAST")
}

fn stop_event(sid: &str) -> String {
    serde_json::json!({ "session_id": sid, "hook_event_name": "Stop", "last_assistant_message": "" }).to_string()
}

#[test]
fn the_newest_turn_takes_the_microphone_and_the_old_listener_leaves_quietly() {
    let mock = Mock::start(vec![pcm(100)], vec![h("for the new turn")]);
    let w = slow_listener(&mock, "");
    w.turn_on(SID);
    let mut old = w.spawn(&["hook"], &stop_event(SID));
    wait_for("the first listener to hold the microphone", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.contains(SID)));

    // While it listens, a background (working) listener for the same session must not pile up.
    let extra = w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse" }));
    assert_eq!((extra.code, extra.stderr.as_str()), (0, ""));
    assert!(extra.took < slow(Duration::from_secs(1)), "it left at once: {:?}", extra.took);
    assert!(old.try_wait().unwrap().is_none(), "and did not disturb the listener");

    std::fs::write(w.dir.join("mic.raw"), one_utterance()).unwrap();
    let out = w.with("PARLEY_FAST", "1").run(&["hook"], &stop_event(SID));
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("for the new turn"));
    assert_eq!(exited_within(&mut old, 3), Some(0), "the superseded listener exits 0 without waking Claude");
}

#[test]
fn ending_or_switching_off_a_session_releases_the_microphone() {
    for how in ["SessionEnd", "/parley off", "parley off"] {
        let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
        let w = slow_listener(&mock, "");
        w.turn_on(SID);
        let mut listener = w.spawn(&["hook"], &stop_event(SID));
        wait_for("the listener", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.contains(SID)));
        let out = match how {
            "SessionEnd" => w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "SessionEnd", "reason": "other" })),
            "/parley off" => w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "UserPromptSubmit", "prompt": "/parley off" })),
            _ => w.run(&["off"], ""),
        };
        assert_eq!(out.code, 0, "{how}");
        assert_eq!(exited_within(&mut listener, 3), Some(0), "{how}: the listener let go");
        let left: Vec<_> =
            std::fs::read_dir(w.state("")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with(SID)).collect();
        assert!(left.is_empty(), "{how}: session files removed, found {left:?}");
    }
}

#[test]
fn a_reply_is_spoken_even_when_the_microphone_cannot_be_had() {
    // Something outside parley's cooperation holds the microphone lock and will not yield.
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    std::fs::write(w.state("mic.holder"), "1 someone-else").unwrap();
    let _held = hold_lock(&w.state("mic.lock"));
    let out = w.stop("🔊 Still worth hearing.");
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert_eq!(mock.spoken(), ["Still worth hearing."]);
    assert!(mock.stt().is_empty(), "it never listened");
    assert!(
        out.took > Duration::from_secs(3) && out.took < slow(Duration::from_secs(8)),
        "it waited a few seconds for the microphone, then moved on: {:?}",
        out.took
    );
}

#[test]
fn another_sessions_end_does_not_disturb_this_listener() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = slow_listener(&mock, "");
    w.turn_on(SID);
    let mut listener = w.spawn(&["hook"], &stop_event(SID));
    wait_for("the listener", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.contains(SID)));
    w.hook(serde_json::json!({ "session_id": "someone-else", "hook_event_name": "SessionEnd" }));
    std::thread::sleep(Duration::from_millis(700));
    assert!(listener.try_wait().unwrap().is_none());
    let _ = listener.kill();
}

#[cfg(unix)] // a parent that dies under a shell; Windows has no shell to do it with here
#[test]
fn a_listener_never_outlives_claude() {
    // Parent gone: the hook's parent process dies while it listens.
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = slow_listener(&mock, "");
    w.turn_on(SID);
    std::fs::write(w.dir.join("event.json"), stop_event(SID)).unwrap();
    let script = format!(
        "'{}' hook < '{}' > /dev/null 2>&1 & echo $! > '{}'; sleep 1.5",
        env!("CARGO_BIN_EXE_parley"),
        w.dir.join("event.json").display(),
        w.dir.join("pid").display()
    );
    let mut parent = Command::new("/bin/sh").args(["-c", &script]).env_clear().envs(w.vars.iter().cloned()).spawn().unwrap();
    wait_for("the orphan-to-be", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.contains(SID)));
    let pid: i32 = w.read("pid").trim().parse().unwrap();
    assert!(pid > 1);
    parent.wait().unwrap();
    wait_for("the orphaned listener to let go of the microphone", || w.run(&["status"], "").stdout.contains("the microphone is free"));
}

/// Pipe gone: Claude Code closed its end of the hook's stderr. On Windows this is the
/// zero-byte write of `orphaned` (src/os/windows.rs).
#[test]
fn a_listener_leaves_when_nobody_can_receive_its_message() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = slow_listener(&mock, "");
    w.turn_on(SID);
    let mut child = w.spawn(&["hook"], &stop_event(SID));
    wait_for("the second listener", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.contains(&child.id().to_string())));
    drop(child.stderr.take());
    assert_eq!(exited_within(&mut child, 3), Some(0), "exits when nobody can receive its message");
}

#[cfg(unix)]
unsafe fn libc_kill(pid: i32, sig: i32) -> i32 {
    libc::kill(pid, sig)
}

#[cfg(unix)] // a signal; on Windows a console control event, which a test cannot send to a child without a console
#[test]
fn a_sigterm_from_the_harness_ends_it_cleanly() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = slow_listener(&mock, "");
    w.turn_on(SID);
    let mut child = w.spawn(&["hook"], &stop_event(SID));
    wait_for("the listener", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.contains(SID)));
    unsafe { libc_kill(child.id() as i32, 15) };
    assert_eq!(exited_within(&mut child, 3), Some(0), "exit 0, never 2: a timeout must not wake Claude");
}

#[test]
fn a_long_silence_puts_the_listener_to_sleep() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = slow_listener(&mock, "idle_minutes = 0.02");
    w.turn_on(SID);
    let out = w.run(&["hook"], &stop_event(SID));
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    assert!(out.took > Duration::from_millis(1100) && out.took < Duration::from_secs(5), "{:?}", out.took);
    assert!(w.state(&format!("{SID}.on")).exists(), "asleep, not off: the next turn listens again");
}

#[test]
fn a_working_listener_leaves_when_the_work_has_stopped() {
    // An interrupted turn fires no Stop hook. The listener that was waiting for
    // "Claude, ..." must notice the tool calls have ceased and release the microphone.
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = slow_listener(&mock, "idle_minutes = 0.03");
    w.turn_on(SID);
    let mut listener = w.spawn(&["hook"], &serde_json::json!({ "session_id": SID, "hook_event_name": "PostToolUse" }).to_string());
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(4) {
        touch(&w.state(&format!("{SID}.work"))).unwrap(); // Claude keeps calling tools
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(listener.try_wait().unwrap().is_none(), "still listening while the work goes on");
    assert_eq!(exited_within(&mut listener, 4), Some(0), "gone soon after the last tool call");
}

// ───────────────────────── the command line ─────────────────────────

#[test]
fn the_command_line_tools_work() {
    let mock = Mock::start(vec![pcm(100)], vec![h("hello from the microphone")]);
    let w = World::new(Some(&mock), "", &one_utterance());

    assert!(w.run(&["version"], "").stdout.starts_with("parley 2."));
    assert_eq!(w.run(&[], "").code, 0);
    assert_eq!(w.run(&["nonsense"], "").code, 1);
    assert!(w.run(&["help"], "").stdout.contains("parley doctor"));

    assert_eq!(w.run(&["on"], "").code, 1, "outside Claude Code there is no session to switch on");
    assert_eq!(w.with("CLAUDE_CODE_SESSION_ID", SID).run(&["on"], "").code, 0);
    assert!(w.state(&format!("{SID}.on")).exists());
    let status = w.run(&["status"], "").stdout;
    assert!(status.contains("on in 1 session") && status.contains(SID) && status.contains("api key      set") && !status.contains("test-key-123"), "{status}");
    w.turn_on("another-session");
    assert_eq!(w.with("CLAUDE_CODE_SESSION_ID", SID).run(&["off"], "").code, 0, "inside Claude Code: only that session");
    assert!(!w.state(&format!("{SID}.on")).exists() && w.state("another-session.on").exists());
    assert_eq!(w.run(&["off"], "").code, 0, "in a terminal: everything");
    assert!(!w.state("another-session.on").exists());

    assert_eq!(w.run(&["say", "hello", "there"], "").code, 0);
    assert_eq!(mock.spoken(), ["hello there"]);
    let heard = w.run(&["listen"], "");
    assert_eq!((heard.code, heard.stdout.trim()), (0, "hello from the microphone"));
    let voices = w.run(&["voices"], "");
    assert!(voices.stdout.contains("abc123") && voices.stdout.contains("Test Voice") && voices.stdout.contains("en,sv"), "{}", voices.stdout);
    assert_eq!(w.stop(REPLY).code, 0, "voice is off again, so a turn end does nothing");
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    assert!(w.run(&["log"], "").stdout.contains("ms of speech via elevenlabs"));
}

#[test]
fn doctor_walks_the_whole_chain_and_reports_each_engine() {
    let mock = Mock::start(vec![pcm(300)], vec![h("this is a test")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.fake_say();
    // A `claude` of the test's own, first on PATH: the doctor must not depend on (or run) a real one.
    w.fake("claude", "when plugin list => print   parley@parley  1.0.0  enabled");
    let out = w.run(&["doctor"], "");
    assert_eq!(out.code, 0, "{}", out.stdout);
    for expected in [
        "ok    claude code the parley plugin is installed",
        "then the quiet pulse that means Claude is still working",
        "ok    microphone  file ",
        "note  live lines  no Anthropic key, and none is needed: Claude says what it is doing in its own lines.",
        "ok    speaker",
        "ok    voice       elevenlabs spoke",
        "ok    voice       say spoke",
        "ok    microphone",
        "ok    heard you",
        "elevenlabs: \"this is a test\" (en,",
        "whisper (offline fallback) unavailable",
        "sv: Alva (Enhanced)",
        "All good.",
    ] {
        assert!(out.stdout.contains(expected), "missing {expected:?} in:\n{}", out.stdout);
    }

    let broken = World::new(None, "tts = say\nstt = whisper\nvioce = x", &audio(&[Quiet(3000)])).set("PARLEY_END_SILENCE_MS", "300");
    broken.fake("claude", "exit 0"); // a Claude Code that lists no plugins
    let out = broken.run(&["doctor"], "");
    assert_eq!(out.code, 1);
    for expected in [
        "FAIL  config      unknown setting(s): vioce",
        "FAIL  voice       say: the 'say' command is not available",
        "nothing could speak",
        "FAIL  heard you   the input ended",
        "FAIL  claude code the parley plugin is not installed: run install.sh",
        "5 problem(s) above",
    ] {
        assert!(out.stdout.contains(expected), "missing {expected:?} in:\n{}", out.stdout);
    }
}

#[test]
fn setup_stores_the_keys_privately_and_keeps_other_settings() {
    let w = World::new(None, "# my notes\nvoice = keepme\nlang = en", &[]);
    // Three questions: the ElevenLabs key, the optional Anthropic key, the language.
    let out = w.run(&["setup"], "sk_abc123DEF\nsk-ant-api03-XYZ_789\nsv\n");
    assert_eq!(out.code, 0, "{}", out.stderr);
    let config = w.read("config");
    assert!(config.contains("# my notes") && config.contains("voice = keepme"), "{config}");
    assert!(config.contains("api_key = sk_abc123DEF") && config.contains("lang = sv") && !config.contains("lang = en"), "{config}");
    assert!(config.contains("anthropic_key = sk-ant-api03-XYZ_789"), "{config}");
    assert_eq!(mode(&w.dir.join("config")), 0o600);
    assert!(!out.stdout.contains("sk_abc123DEF") && !out.stdout.contains("sk-ant-api03"), "a key is never echoed");
    let status = w.run(&["status"], "").stdout;
    assert!(
        status.contains("anthropic    key set")
            && status.contains("while busy   Claude's own lines, acknowledgement, every step announced (detail = high), spoken check-in"),
        "{status}"
    );
    assert!(!status.contains("sk-ant-api03"), "{status}");

    let out = w.run(&["setup"], "\n\n\n");
    assert_eq!(out.code, 0);
    assert!(
        w.read("config").contains("api_key = sk_abc123DEF") && w.read("config").contains("anthropic_key = sk-ant-api03-XYZ_789"),
        "Enter keeps what was there"
    );
    w.run(&["setup"], "not a key!\nnor this one!\nklingon\n");
    let config = w.read("config");
    assert!(
        config.contains("api_key = sk_abc123DEF") && config.contains("anthropic_key = sk-ant-api03-XYZ_789") && config.contains("lang = sv"),
        "bad input changes nothing"
    );
    // The Anthropic key is optional and independent: removing it leaves the voice key alone.
    w.run(&["setup"], "\nnone\n\n");
    let config = w.read("config");
    assert!(config.contains("api_key = sk_abc123DEF") && !config.contains("anthropic_key"), "{config}");
    let status = w.run(&["status"], "").stdout;
    assert!(
        status.contains("anthropic    key not set (none is needed)")
            && status.contains("while busy   Claude's own lines, every step announced (detail = high), spoken check-in"),
        "{status}"
    );
    w.run(&["setup"], "none\n\nauto\n");
    assert!(!w.read("config").contains("api_key") && w.read("config").contains("lang = auto"));
}

#[cfg(target_os = "macos")]
#[test]
fn with_a_keychain_both_keys_live_there_and_a_turn_finds_them() {
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    mock.script(vec![line("Looking into the flaky login test.", 0)]);
    let w = World::new(None, &format!("api_base = http://127.0.0.1:{0}\nanthropic_base = http://127.0.0.1:{0}", mock.port), &one_utterance());
    w.fake_keychain();
    let out = w.run(&["setup"], "sk_abc123DEF\nsk-ant-api03-XYZ_789\n\n");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout.matches("Stored in the macOS Keychain.").count(), 2, "{}", out.stdout);
    let config = w.read("config");
    assert!(config.contains("api_key_cmd = security find-generic-password -s parley -a elevenlabs -w"), "{config}");
    assert!(config.contains("anthropic_key_cmd = security find-generic-password -s parley -a anthropic -w"), "{config}");
    assert!(!config.contains("sk_abc123DEF") && !config.contains("sk-ant-api03"), "neither key is in the file: {config}");
    assert_eq!((w.read("keychain.elevenlabs"), w.read("keychain.anthropic")), ("sk_abc123DEF".to_string(), "sk-ant-api03-XYZ_789".to_string()));
    let status = w.run(&["status"], "").stdout;
    assert!(status.contains("api key      set") && status.contains("anthropic    key set"), "{status}");

    // A whole turn with both keys coming from the Keychain.
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    wait_for("the acknowledgement", || mock.spoken().len() == 2);
    assert!(mock.tts()[0].head.to_lowercase().contains("xi-api-key: sk_abc123def"));
    assert!(mock.asked()[0].head.to_lowercase().contains("x-api-key: sk-ant-api03-xyz_789"));
    assert!(!w.log().contains("sk_abc123DEF") && !w.log().contains("sk-ant-api03"));

    // `none` forgets where the key was kept.
    w.run(&["setup"], "\nnone\n\n");
    let config = w.read("config");
    assert!(!config.contains("anthropic_key") && config.contains("api_key_cmd"), "{config}");
}

#[test]
fn a_key_in_the_keychain_is_read_back_by_parley_key_get_and_removed_by_parley_key_delete() {
    // macOS and Linux: stand-ins for `security` and `secret-tool`. Windows: the real Credential
    // Manager, under names of this test's own (`parley-test-<pid>:elevenlabs`).
    let w = World::new(None, "", &[]).set("PARLEY_KEYSTORE", &if cfg!(windows) { format!("parley-test-{}", std::process::id()) } else { String::new() });
    if cfg!(target_os = "macos") {
        w.fake_keychain();
    } else {
        w.fake_secret_tool();
    }
    assert_eq!(w.run(&["setup"], "sk_abc123DEF\n\n\n").code, 0);
    assert!(!w.read("config").contains("sk_abc123DEF"), "kept in the keystore, not the file: {}", w.read("config"));
    let out = w.run(&["key", "get", "elevenlabs"], "");
    assert_eq!((out.code, out.stdout.trim()), (0, "sk_abc123DEF"));
    let out = w.run(&["key", "get", "anthropic"], "");
    assert_eq!((out.code, out.stdout.as_str()), (1, ""), "nothing kept, nothing printed");
    assert_eq!(w.run(&["key", "get", "../x"], "").code, 1);
    assert_eq!(w.run(&["key", "put", "elevenlabs"], "").code, 1);
    // Forgotten again, as uninstall.ps1 does it.
    let out = w.run(&["key", "delete", "elevenlabs"], "");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(w.run(&["key", "get", "elevenlabs"], "").code, 1, "gone");
    assert_eq!(w.run(&["key", "delete", "elevenlabs"], "").code, 1, "nothing left to remove");
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn with_a_desktop_keyring_both_keys_live_there_and_a_turn_finds_them() {
    let mock = Mock::start(vec![pcm(100)], vec![h(ASKED)]);
    mock.script(vec![line("Looking into the flaky login test.", 0)]);
    let w = World::new(None, &format!("api_base = http://127.0.0.1:{0}\nanthropic_base = http://127.0.0.1:{0}", mock.port), &one_utterance());
    w.fake_secret_tool();
    let out = w.run(&["setup"], "sk_abc123DEF\nsk-ant-api03-XYZ_789\n\n");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout.matches("Stored in the desktop keyring (Secret Service).").count(), 2, "{}", out.stdout);
    let config = w.read("config");
    assert!(config.contains("api_key_cmd = parley key get elevenlabs") && config.contains("anthropic_key_cmd = parley key get anthropic"), "{config}");
    assert!(!config.contains("sk_abc123DEF") && !config.contains("sk-ant-api03"), "neither key is in the file: {config}");
    assert_eq!((w.read("secret.elevenlabs"), w.read("secret.anthropic")), ("sk_abc123DEF".to_string(), "sk-ant-api03-XYZ_789".to_string()));
    // A whole turn with both keys coming from the keyring, read inside parley with no shell.
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    wait_for("the acknowledgement", || mock.spoken().len() == 2);
    assert!(mock.tts()[0].head.to_lowercase().contains("xi-api-key: sk_abc123def"));
    assert!(mock.asked()[0].head.to_lowercase().contains("x-api-key: sk-ant-api03-xyz_789"));
    assert!(!w.log().contains("sk_abc123DEF") && !w.log().contains("sk-ant-api03"));
}

#[test]
fn the_key_can_come_from_a_command_and_never_appears_in_process_arguments() {
    let mock = Mock::start(vec![pcm(100)], vec![h("ok")]);
    let w = World::new(Some(&mock), "api_key =\napi_key_cmd = echo from-keychain-456", &one_utterance());
    // A curl stand-in that records its arguments and then runs the real one.
    w.fake("curl", &format!("args >> $T/curl.args\nexec {}", real_curl().display()));
    w.turn_on(SID);
    assert_eq!(w.stop(REPLY).code, 2);
    assert!(mock.tts()[0].head.to_lowercase().contains("xi-api-key: from-keychain-456"));
    let args = w.read("curl.args");
    assert!(args.matches("-q -sS -K -").count() >= 2, "{args}");
    assert!(!args.contains("from-keychain-456") && !args.contains("Done."), "neither the key nor the text is visible to `ps`");
}

#[test]
fn with_trace_on_the_log_says_when_each_hook_began_and_how_it_ended() {
    let mock = Mock::start(vec![pcm(100)], vec![h("run the tests again")]);
    let w = World::new(Some(&mock), "trace = on", &one_utterance());
    w.turn_on(SID);
    assert_eq!(w.stop("🔊 Done.").code, 2);
    assert_eq!(w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {} })).code, 0);
    let log = w.log();
    let began = log.lines().find(|l| l.contains("trace: hook Stop began, parent process ")).unwrap_or_else(|| panic!("{log}"));
    assert!(began.rsplit(' ').next().unwrap().parse::<u32>().unwrap() > 0, "{began}");
    assert!(log.contains("trace: hook Stop ended with exit code 2 after ") && log.contains("trace: hook PreToolUse ended with exit code 0"), "{log}");
    assert!(!log.contains("run the tests"), "never what was said: {log}");
    // Off, as shipped: nothing of it.
    let w = World::new(Some(&mock), "", &[]);
    w.turn_on(SID);
    w.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {} }));
    assert!(!w.log().contains("trace:"), "{}", w.log());
}

/// A short answer heard as a language parley does not speak ("yes" as Portuguese) is asked
/// for again in the language of the last longer sentence, and that is what reaches Claude.
#[test]
fn words_that_stay_in_another_alphabet_are_not_passed_on_and_the_user_is_asked_again() {
    let mock = Mock::start(
        vec![pcm(100)],
        vec![
            (200, r#"{"language_code":"swe","text":"Claude, kör testerna en gång till"}"#),
            (200, r#"{"language_code":"kor","text":"네."}"#),
            (200, r#"{"language_code":"swe","text":"네."}"#),
        ],
    );
    let w = World::new(Some(&mock), "", &audio(&[Quiet(400), Talk(2500), Quiet(1500)]));
    w.turn_on(SID);
    let first = w.stop("🔊 Klart. Vad nu?");
    assert!(first.stderr.contains("kör testerna"), "{}", first.stderr);
    let second = w.stop("🔊 Ska jag köra dem?");
    assert!(!second.stderr.contains("네"), "{}", second.stderr);
    assert_eq!(mock.spoken().last().unwrap(), "Förlåt, det där uppfattade jag inte.");
    assert!(w.log().contains("asked to say it again"));
}

/// A longer sentence in another alphabet is passed on as heard, after any number of
/// sentences in one of parley's languages: someone who speaks two languages is never shut out.
#[test]
fn a_longer_sentence_in_another_alphabet_is_passed_on_as_heard() {
    let mock = Mock::start(
        vec![pcm(100)],
        vec![
            (200, r#"{"language_code":"swe","text":"Claude, kör testerna en gång till"}"#),
            (200, r#"{"language_code":"rus","text":"Запусти тесты ещё раз и скажи, что упало."}"#),
        ],
    );
    let w = World::new(Some(&mock), "", &audio(&[Quiet(400), Talk(2500), Quiet(1500)]));
    w.turn_on(SID);
    let first = w.stop("🔊 Klart. Vad nu?");
    assert!(first.stderr.contains("kör testerna"), "{}", first.stderr);
    let second = w.stop("🔊 Ska jag köra dem?");
    assert!(second.stderr.contains("Запусти тесты ещё раз"), "{}", second.stderr);
    assert_eq!(mock.stt().len(), 2, "transcribed once");
    assert!(!w.log().contains("asked to say it again"));
}

#[test]
fn a_short_utterance_heard_as_a_stranger_language_is_transcribed_again_in_the_usual_one() {
    let mock = Mock::start(
        vec![pcm(100)],
        vec![
            (200, r#"{"language_code":"swe","text":"Claude, kör testerna en gång till"}"#),
            (200, r#"{"language_code":"por","text":"Isso."}"#),
            (200, r#"{"language_code":"swe","text":"Ja."}"#),
        ],
    );
    let w = World::new(Some(&mock), "", &audio(&[Quiet(400), Talk(2500), Quiet(1500)]));
    w.turn_on(SID);
    let first = w.stop("🔊 Klart. Vad nu?");
    assert!(first.stderr.contains("kör testerna"), "{}", first.stderr);
    let second = w.stop("🔊 Ska jag köra dem?");
    assert!(second.stderr.contains("Ja.") && !second.stderr.contains("Isso"), "{}", second.stderr);
    let stt = mock.stt();
    assert_eq!(stt.len(), 3, "the short one was sent twice");
    assert!(stt[1].field("language_code").is_none());
    assert_eq!(stt[2].field("language_code").unwrap(), b"sv");
}
