//! End-to-end tests for Claude Code's own prompts answered by voice: a permission dialog,
//! a plan waiting for a yes, and a picker. Same rules as e2e.rs: the real binary, driven
//! as Claude Code drives it (docs/spike-2.0.md), and nothing real behind it.

mod common;

use common::*;
use serde_json::{json, Value};
use std::process::Child;

const ASK_EN: &str = "Claude wants your go-ahead for this: Run the full test suite. Okay?";

fn event(name: &str, extra: Value) -> String {
    let mut e = json!({ "session_id": SID, "hook_event_name": name, "cwd": "/work/proj" });
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e.to_string()
}

fn suggestions() -> Value {
    json!([
        { "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": "cargo test:*" }], "behavior": "allow", "destination": "session" },
        { "type": "setMode", "mode": "acceptEdits", "destination": "session" }
    ])
}

fn bash(command: &str, description: &str) -> String {
    event(
        "PermissionRequest",
        json!({ "tool_name": "Bash", "tool_input": { "command": command, "description": description }, "permission_suggestions": suggestions() }),
    )
}

fn tests() -> String {
    bash("cargo test --release", "Run the full test suite")
}

fn plan() -> String {
    event(
        "PermissionRequest",
        json!({ "permission_mode": "plan", "tool_name": "ExitPlanMode", "tool_input": { "plan": "1. Write hello.txt", "planFilePath": "/p/plan.md" } }),
    )
}

fn picker(questions: Value) -> String {
    event("PreToolUse", json!({ "tool_name": "AskUserQuestion", "tool_input": { "questions": questions } }))
}

fn framework() -> Value {
    json!({ "question": "Which framework?", "header": "Framework", "multiSelect": false,
            "options": [{ "label": "React", "description": "Component library" }, { "label": "Vue", "description": "Progressive framework" }, { "label": "Plain HTML", "description": "No framework" }] })
}

/// What the hook answered: the PermissionRequest decision, or None when it left the dialog alone.
fn decision(out: &Out) -> Option<Value> {
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "an answering hook never wakes or blocks Claude");
    if out.stdout.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PermissionRequest");
    Some(v["hookSpecificOutput"]["decision"].clone())
}

/// The picker's answers, or None when the hook left the picker to the screen.
fn answers(out: &Out) -> Option<Value> {
    assert_eq!((out.code, out.stderr.as_str()), (0, ""));
    if out.stdout.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(&out.stdout).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!((h["hookEventName"].as_str(), h["permissionDecision"].as_str()), (Some("PreToolUse"), Some("allow")));
    assert!(h["updatedInput"]["questions"].is_array(), "the questions travel back with their answers");
    Some(h["updatedInput"]["answers"].clone())
}

fn ask(w: &World, event: &str) -> Out {
    w.run(&["hook", "ask"], event)
}

fn asking(w: &World, event: &str) -> Child {
    w.spawn(&["hook", "ask"], event)
}

fn flag(w: &World, kind: &str) -> bool {
    w.state(&format!("{SID}.{kind}")).exists()
}

fn silence(ms: usize) -> Vec<u8> {
    audio(&[Quiet(ms)])
}

// ───────────────────────── permission dialogs ─────────────────────────

#[test]
fn a_spoken_yes_approves_the_call() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes, go ahead.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &tests())).expect("an answer");
    assert_eq!(d["behavior"], "allow");
    assert_eq!(d["updatedInput"], json!({ "command": "cargo test --release", "description": "Run the full test suite" }), "the call runs as it was asked");
    assert!(d.get("updatedPermissions").is_none(), "a plain yes is for this call only");
    assert_eq!(mock.spoken(), [ASK_EN], "asked in Claude's own description, never the command line");
    assert!(w.played() > 0);
    assert!(!flag(&w, "prompt") && !flag(&w, "wait"), "the question is closed and the work goes on");
    assert!(w.log().contains("a permission prompt was answered by voice: yes") && !w.log().contains("go ahead"), "{}", w.log());
}

#[test]
fn a_spoken_no_refuses_it_and_tells_claude_why() {
    let mock = Mock::start(vec![pcm(100)], vec![h("No.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &tests())).unwrap();
    assert_eq!(d["behavior"], "deny");
    let message = d["message"].as_str().unwrap();
    assert!(message.starts_with("🎙") && message.contains("said no by voice") && message.contains("Do not retry"), "{message}");
    assert!(d.get("updatedInput").is_none() && d.get("interrupt").is_none());
}

#[test]
fn anything_else_is_what_the_user_wants_instead() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes, but only the unit tests please.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &tests())).unwrap();
    assert_eq!(d["behavior"], "deny", "a yes with a condition is not an approval of this call");
    let message = d["message"].as_str().unwrap();
    assert!(message.starts_with("🎙") && message.contains("\n\nYes, but only the unit tests please.\n\n") && message.contains("did not run"), "{message}");
    assert!(w.log().contains("words for Claude") && !w.log().contains("unit tests"), "the log says how it was answered, never with what: {}", w.log());
}

#[test]
fn always_grants_what_the_dialogs_own_always_would() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes, always.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &tests())).unwrap();
    assert_eq!(d["behavior"], "allow");
    assert_eq!(d["updatedPermissions"], suggestions(), "every suggestion, as the dialog's second option applies them");
}

#[test]
fn a_command_that_cannot_be_undone_takes_the_full_phrase() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes."), h("Yes, run it.")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let d = decision(&ask(&w, &bash("rm -rf build", "Delete the build folder"))).unwrap();
    assert_eq!(d["behavior"], "allow");
    assert_eq!(
        mock.spoken(),
        ["Claude wants your go-ahead for this: Delete the build folder. Okay?", "That one is hard to undo. To confirm, say: yes, run it."]
    );

    // "Always" is never enough for such a command, and neither is a second bare yes.
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes, always."), h("Okay.")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    assert_eq!(decision(&ask(&w, &bash("git push --force", "Force-push the branch"))), None, "no full phrase: the dialog is left on screen");
    assert_eq!(mock.spoken().len(), 2, "asked, and told what to say (the second time from kept sound): {:?}", mock.spoken());
    assert_eq!(mock.stt().len(), 2, "both answers were heard, and neither was the phrase");
}

#[test]
fn with_no_answer_the_dialog_is_all_there_is() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = World::new(Some(&mock), "ask_wait_s = 2", &silence(8000)).unset("PARLEY_FAST");
    w.turn_on(SID);
    let out = ask(&w, &tests());
    assert_eq!(decision(&out), None, "no decision: Claude Code keeps its dialog");
    assert!(out.took.as_secs_f64() > 1.9 && out.took.as_secs_f64() < 6.0, "it waited for an answer, and not for ever: {:?}", out.took);
    assert_eq!(mock.spoken(), [ASK_EN]);
    assert!(mock.stt().is_empty());
    assert!(!flag(&w, "prompt"), "the question is closed");
    assert!(flag(&w, "wait"), "but Claude is still waiting for the user: the pulse rests");
    assert!(w.log().contains("left on the screen"), "{}", w.log());
}

#[test]
fn a_key_pressed_meanwhile_ends_the_question() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes.")]);
    let w = World::new(Some(&mock), "", &silence(20_000)).unset("PARLEY_FAST");
    w.turn_on(SID);
    let mut hook = asking(&w, &tests());
    wait_for("the question", || mock.spoken() == [ASK_EN] && flag(&w, "prompt"));
    // The user pressed 1: the tool ran, and its PostToolUse says so.
    let done =
        event("PostToolUse", json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test --release", "description": "Run the full test suite" } }));
    let listener = w.spawn(&["hook"], &done);
    assert_eq!(exited_within(&mut hook, 3), Some(0), "the hook stops listening within moments");
    let out = finish(hook, 1);
    assert_eq!(decision(&out), None, "and has nothing to add to an answer already given");
    assert!(!flag(&w, "prompt"));
    w.run(&["off"], "");
    finish(listener, 5);
}

#[test]
fn another_tool_finishing_does_not_end_the_question() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes.")]);
    let w = World::new(Some(&mock), "", &audio(&[Quiet(2500), Talk(1000), Quiet(1500)])).unset("PARLEY_FAST");
    w.turn_on(SID);
    let hook = asking(&w, &tests());
    wait_for("the question", || flag(&w, "prompt"));
    // A subagent's command ends meanwhile: not the call that is being asked about.
    let other = event("PostToolUse", json!({ "tool_name": "Bash", "tool_input": { "command": "ls", "description": "List files" }, "agent_id": "a1" }));
    let listener = w.spawn(&["hook"], &other);
    assert_eq!(decision(&finish(hook, 15)).unwrap()["behavior"], "allow", "the question stayed open and was answered");
    w.run(&["off"], "");
    finish(listener, 5);
}

#[test]
fn the_approval_notice_stays_quiet_while_the_question_is_open() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes.")]);
    let w = World::new(Some(&mock), "", &audio(&[Quiet(2500), Talk(1000), Quiet(1500)])).unset("PARLEY_FAST");
    w.turn_on(SID);
    let hook = asking(&w, &tests());
    wait_for("the question", || flag(&w, "prompt") && mock.spoken().len() == 1);
    // Claude Code's own notification comes six seconds into every prompt.
    let note = w.hook(json!({ "session_id": SID, "hook_event_name": "Notification", "notification_type": "permission_prompt" }));
    assert_eq!(note.code, 0);
    assert!(decision(&finish(hook, 15)).is_some());
    assert_eq!(mock.spoken(), [ASK_EN], "\"Claude needs your approval\" would only talk over the question");
    // With no question open, the notice is spoken as before.
    w.hook(json!({ "session_id": SID, "hook_event_name": "Notification", "notification_type": "permission_prompt" }));
    assert_eq!(mock.spoken(), [ASK_EN, "Claude needs your approval."]);
}

#[test]
fn asked_in_the_language_the_user_speaks() {
    let mock = Mock::start(vec![pcm(100)], vec![(200, r#"{"language_code":"swe","text":"Ja, alltid."}"#)]);
    let w = World::new(Some(&mock), "lang = sv", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &tests())).unwrap();
    assert_eq!(mock.spoken(), ["Claude vill ha klartecken för det här: Run the full test suite. Okej?"]);
    assert_eq!((d["behavior"].as_str(), d["updatedPermissions"].is_array()), (Some("allow"), true));
}

#[test]
fn nothing_is_asked_when_voice_is_off_or_the_setting_is() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    assert_eq!(decision(&ask(&w, &tests())), None, "voice mode off");
    let w = World::new(Some(&mock), "approve_by_voice = off", &one_utterance());
    w.turn_on(SID);
    assert_eq!(decision(&ask(&w, &tests())), None);
    assert_eq!(answers(&ask(&w, &picker(json!([framework()])))), None);
    assert!(mock.spoken().is_empty() && mock.stt().is_empty() && w.played() == 0);
    // And then a picker is refused as before, because nothing could answer it.
    let guard = w.run(&["hook", "guard"], &picker(json!([framework()])));
    assert!(guard.stdout.contains("\"deny\"") && guard.stdout.contains("🔊"), "{}", guard.stdout);
}

#[test]
fn a_listener_that_holds_a_message_gives_up_the_microphone_and_keeps_the_message() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, when you're done, run the full suite."), h("Yes.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let listener = w.spawn(&["hook"], &event("PostToolUse", json!({})));
    wait_for("the receipt", || mock.spoken() == ["Queued for after this."] && flag(&w, "held"));
    let d = decision(&ask(&w, &tests())).unwrap();
    assert_eq!(d["behavior"], "allow", "the prompt took the microphone and got its answer");
    assert!(flag(&w, "held"), "and what was queued is still held");
    let stop = w.stop(REPLY);
    assert_eq!(stop.code, 0);
    let out = finish(listener, 10);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("\n\nwhen you're done, run the full suite.\n\n"), "{}", out.stderr);
}

// ───────────────────────── plans ─────────────────────────

#[test]
fn a_spoken_yes_approves_the_plan() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes, go ahead.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &plan())).unwrap();
    assert_eq!(d["behavior"], "allow");
    assert_eq!(d["updatedInput"]["plan"], "1. Write hello.txt", "an approval has to carry the plan back");
    assert!(d.get("updatedPermissions").is_none(), "by default the session returns to the mode it was in");
    assert_eq!(mock.spoken(), ["The plan is ready. Shall I go ahead?"]);
    assert!(w.log().contains("a plan was answered by voice: yes"));

    let mock = Mock::start(vec![pcm(100)], vec![h("Kör.")]);
    let w = World::new(Some(&mock), "plan_accept = acceptEdits", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &plan())).unwrap();
    assert_eq!(d["updatedPermissions"], json!([{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }]));
}

#[test]
fn anything_but_a_yes_sends_the_plan_back_with_the_users_words() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Call the file banana instead.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &plan())).unwrap();
    let message = d["message"].as_str().unwrap();
    assert_eq!(d["behavior"], "deny");
    assert!(message.contains("\n\nCall the file banana instead.\n\n") && message.contains("Revise the plan"), "{message}");

    let mock = Mock::start(vec![pcm(100)], vec![h("No.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let d = decision(&ask(&w, &plan())).unwrap();
    assert!(d["message"].as_str().unwrap().contains("ask in one short 🔊 line what they want changed"));
}

#[test]
fn a_plan_claude_has_just_described_aloud_is_not_announced_twice() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    touch(&w.state(&format!("{SID}.spoke"))).unwrap();
    assert_eq!(decision(&ask(&w, &plan())).unwrap()["behavior"], "allow");
    assert!(mock.spoken().is_empty(), "the go-ahead sound is the question: {:?}", mock.spoken());
}

// ───────────────────────── the picker ─────────────────────────

#[test]
fn a_picker_is_read_aloud_and_answered_with_an_option() {
    let mock = Mock::start(vec![pcm(100)], vec![h("The second one.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let a = answers(&ask(&w, &picker(json!([framework()])))).expect("an answer");
    assert_eq!(a, json!({ "Which framework?": "Vue" }), "the option's own label, as the picker would give it");
    assert_eq!(mock.spoken(), ["Which framework? One: React. Two: Vue. Three: Plain HTML."]);
    assert!(!flag(&w, "prompt") && w.log().contains("a picker was answered by voice: an option"));
    assert_eq!(w.run(&["hook", "guard"], &picker(json!([framework()]))).stdout, "", "the guard no longer refuses a picker");
}

#[test]
fn an_answer_that_is_no_option_is_given_in_the_users_words() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Neither, use Svelte.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    assert_eq!(answers(&ask(&w, &picker(json!([framework()])))).unwrap(), json!({ "Which framework?": "Neither, use Svelte." }));
    assert!(!w.log().contains("Svelte"));
}

#[test]
fn several_questions_are_asked_in_turn_and_several_options_can_be_named() {
    let colours = json!({ "question": "Which colours?", "header": "Colours", "multiSelect": true,
                          "options": [{ "label": "Red", "description": "" }, { "label": "Green", "description": "" }, { "label": "Blue", "description": "" }] });
    let mock = Mock::start(vec![pcm(100)], vec![(200, r#"{"language_code":"swe","text":"React."}"#), h("Ettan och trean.")]);
    let w = World::new(Some(&mock), "", &two_utterances());
    w.turn_on(SID);
    let a = answers(&ask(&w, &picker(json!([framework(), colours])))).unwrap();
    assert_eq!(a, json!({ "Which framework?": "React", "Which colours?": "Red, Blue" }));
    assert_eq!(
        mock.spoken(),
        ["Which framework? One: React. Two: Vue. Three: Plain HTML.", "Which colours? Ett: Red. Två: Green. Tre: Blue."],
        "the count follows the language just heard"
    );
}

#[test]
fn an_unanswered_picker_is_left_to_the_screen() {
    let mock = Mock::start(vec![pcm(100)], vec![]);
    let w = World::new(Some(&mock), "ask_wait_s = 2", &silence(8000)).unset("PARLEY_FAST");
    w.turn_on(SID);
    assert_eq!(answers(&ask(&w, &picker(json!([framework()])))), None);
    assert!(!flag(&w, "prompt"));
}

#[test]
fn the_listener_lends_the_microphone_for_the_answer_and_takes_it_back() {
    // The same recording is the microphone of both: the prompt hears its first sentence as
    // the answer, and the listener, back at work afterwards, hears it as "Claude, stop."
    let mic = audio(&[Quiet(600), Talk(1000), Quiet(5000)]);
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes."), h("Claude, stop.")]);
    let w = World::new(Some(&mock), "", &mic).unset("PARLEY_FAST");
    w.turn_on(SID);
    let listener = w.spawn(&["hook"], &event("PostToolUse", json!({ "tool_name": "Read" })));
    wait_for("the listener", || w.run(&["status"], "").stdout.contains(&format!("process {}", listener.id())));
    let d = decision(&ask(&w, &tests())).unwrap();
    assert_eq!(d["behavior"], "allow");
    // The approved command now runs, perhaps for minutes. Somebody is listening again.
    wait_for("the listener to be back", || w.run(&["status"], "").stdout.contains(&format!("process {}", listener.id())));
    wait_for("the stop to be heard", || flag(&w, "halt"));
    wait_for("the receipt", || mock.spoken().last().is_some_and(|s| s == "Stopping at the next step."));
    w.run(&["off"], "");
    assert_eq!(finish(listener, 10).code, 0);
}

#[test]
fn an_answer_that_comes_after_a_key_was_pressed_changes_nothing() {
    // The user says yes and presses a key in the same breath. The words take a second and
    // a half to come back from the recogniser; by then the dialog has its answer.
    let mock = Mock::start(vec![pcm(100)], vec![h("No.")]);
    *mock.stt_delay.lock().unwrap() = std::time::Duration::from_millis(1500);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    let hook = asking(&w, &tests());
    wait_for("the answer to be on its way", || mock.stt().len() == 1);
    let done =
        event("PostToolUse", json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test --release", "description": "Run the full test suite" } }));
    let listener = w.spawn(&["hook"], &done);
    let out = finish(hook, 10);
    assert_eq!(decision(&out), None, "the tool has run: a spoken no must not be reported as its answer");
    w.run(&["off"], "");
    finish(listener, 5);
}

// ───────────────────────── a yes in words the rules do not know ─────────────────────────

#[test]
fn an_answer_the_rules_do_not_know_is_read_by_the_small_model_but_never_for_a_dangerous_command() {
    let lane = |word: &str, said: &'static str, event: String| {
        let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
        let w = World::new(Some(&mock), "heartbeat = off", &audio(&[Quiet(2500), Talk(1200), Quiet(2500)])).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
        w.fake("claude", &format!("answer {word}\nserve $T/lane.stdin"));
        w.turn_on(SID);
        let out = ask(&w, &event);
        let (asked, log) = (w.read("lane.stdin"), w.log());
        w.run(&["off"], "");
        (decision(&out), asked, log)
    };
    let (verdict, asked, log) = lane("yes", "I want to proceed", tests());
    assert_eq!(verdict.unwrap()["behavior"], "allow", "{log}");
    assert!(asked.contains("<asked>\\nRun the full test suite.\\n</asked>") && asked.contains("<answer>\\nI want to proceed\\n</answer>"), "{asked}");
    assert!(log.contains("the model read it as a yes") && !log.contains("proceed"), "{log}");
    // Anything but a yes or a no from the model: the words go to Claude, as before.
    let (verdict, _, _) = lane("other", "use the staging database instead", tests());
    let verdict = verdict.unwrap();
    assert_eq!(verdict["behavior"], "deny");
    assert!(verdict["message"].as_str().unwrap().contains("use the staging database instead"));
    // A command on the danger list is never approved on a model's reading.
    let (verdict, asked, _) = lane("yes", "I want to proceed", bash("git push --force origin main", "Force-push the branch"));
    assert_eq!(verdict.unwrap()["behavior"], "deny");
    // (The lane warms each model with a made-up question of its own when it starts.)
    assert!(!asked.contains("I want to proceed") && !asked.contains("Force-push"), "{asked}");
}

// ───────────────────────── one voice at a time (2.7.0) ─────────────────────────

#[test]
fn a_prompt_that_comes_while_a_line_is_said_is_asked_after_it_never_during() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes.")]);
    let w = World::new(Some(&mock), "", &one_utterance());
    w.turn_on(SID);
    // Claude's own line is being read aloud: another process holds the voice.
    let line = hold_lock(&w.state("speech.lock"));
    let mut prompt = asking(&w, &tests());
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(mock.tts().is_empty() && w.played() == 0, "nothing is said over the line");
    let ended = std::time::Instant::now();
    drop(line);
    let out = finish(prompt_take(&mut prompt), 20);
    assert_eq!(decision(&out).expect("answered")["behavior"], "allow");
    assert!(mock.tts()[0].at > ended, "the question came after the line ended");
    assert!(w.log().contains("a prompt waited") && w.log().contains("for another voice to finish"), "{}", w.log());
}

fn prompt_take(child: &mut Child) -> Child {
    std::mem::replace(
        child,
        std::process::Command::new(env!("CARGO_BIN_EXE_parley"))
            .arg("version")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

#[test]
fn two_prompts_at_once_are_asked_one_after_the_other_and_a_helpers_says_so() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes."), h("Yes.")]);
    // At a real microphone's pace, so the first is still waiting for its answer.
    let w = World::new(Some(&mock), "", &audio(&[Quiet(2000), Talk(700), Quiet(1500)])).unset("PARLEY_FAST");
    w.turn_on(SID);
    let first = asking(&w, &tests());
    wait_for("the first question", || mock.tts().len() == 1);
    let helper = event(
        "PermissionRequest",
        json!({ "tool_name": "Bash", "tool_input": { "command": "npm run lint", "description": "Run the linter" }, "agent_id": "a1", "agent_type": "code-reviewer" }),
    );
    let second = asking(&w, &helper);
    let one = finish(first, 20);
    assert_eq!(decision(&one).expect("the first was answered")["behavior"], "allow", "the second did not take its floor away");
    let two = finish(second, 30);
    assert_eq!(decision(&two).expect("the second was answered in its turn")["behavior"], "allow");
    assert_eq!(mock.spoken(), [ASK_EN.to_string(), "A helper asks (code-reviewer): Claude wants your go-ahead for this: Run the linter. Okay?".to_string()]);
    assert!(w.log().contains("a prompt waits for the one being asked aloud"), "{}", w.log());
}

#[test]
fn a_key_command_is_not_cut_short_when_the_microphone_is_asked_for() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Yes.")]);
    let w = World::new(Some(&mock), "api_key =\napi_key_cmd = keycmd", &one_utterance());
    w.fake("keycmd", "sleep 0.8\nprint test-key-123");
    w.turn_on(SID);
    let prompt = asking(&w, &tests());
    // While its key is being read, another listener asks for the microphone, as a second
    // hook does: the lookup runs to its end, and the question is said in the ElevenLabs voice.
    wait_for("the prompt to hold the microphone", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.contains(SID)));
    std::fs::write(w.state("mic.yield"), prompt.id().to_string()).unwrap();
    let _ = finish(prompt, 20);
    let log = w.log();
    assert!(
        !log.contains("api_key_cmd failed") && !log.contains("no API key") && !log.contains("tts say"),
        "never \"no key\", never the fallback voice: {log}"
    );
}
