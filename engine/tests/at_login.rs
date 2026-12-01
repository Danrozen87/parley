//! The standby started at login (`parley standby always`, login.rs): resting with no session
//! open and past `standby_hours`, parking for a listener, the full mode a name opens (one
//! request taken whole, then back to resting), a new project opened in a terminal, the
//! session parley opened switching voice mode on from its start, and `parley login`.
//!
//! The world's home folder stands in for the user's: the login item is written there, and
//! `launchctl`, `systemctl`, `osascript` and `claude` are stand-ins that write down how they
//! were called. Nothing is registered on this computer and no window opens.

mod common;
use common::*;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

const NEW: &str = "7d3e2b1a-0000-4000-8000-0000000opened";
const OWNER: &str = "Claude, create a project, name it Presentation, open it in my Terminal, with the session booted up in a new tab.";

/// A world where the standby may start at login: a local recogniser that hears `whisper.say`,
/// question and work jobs on, a `claude`, a `projects_dir`, and a terminal that opens.
fn login_world(mock: &Mock, config: &str) -> World {
    let w = World::new(Some(mock), &format!("standby = on\nat_login = on\njobs = on\nwork_jobs = on\n{config}"), &[]);
    w.fake("whisper-cli", "args >> $T/whisper.args\nwrite {after:-of}.json {\"result\":{\"language\":\"en\"}}\nprintfile $T/whisper.say");
    std::fs::write(w.dir.join("model.bin"), "x").unwrap();
    let projects = w.dir.join("projects");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(
        w.dir.join("config"),
        format!("{}\nwhisper_model = {}\nprojects_dir = {}\n", w.read("config"), w.dir.join("model.bin").display(), projects.display()),
    )
    .unwrap();
    w.fake(
        "claude",
        "when agents => print []\nwhen agents => exit 0\nwhen --bg => args >> $T/bg.args\nwhen --bg => cwd >> $T/bg.cwd\nwhen --bg => stdin > $T/bg.stdin\nwhen --bg => print backgrounded · 1a2b3c4d · voice job\nwhen --bg => exit 0\nexit 1",
    );
    w.fake("osascript", "args >> $T/osascript.args\nexit 0");
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": {} }).to_string()).unwrap();
    w
}

/// The standby as the app at login starts it.
fn start_always(w: &World) -> Child {
    w.spawn(&["standby", "always"], "")
}

fn state_word(w: &World) -> String {
    std::fs::read_to_string(w.state("standby.state")).unwrap_or_default()
}

/// A long utterance: a request said in one go, longer than the standby takes while it rests.
fn long_speech() -> Vec<u8> {
    audio(&[Quiet(400), Talk(5200), Quiet(1500)])
}

/// `parley off`, and the standby started at login ends, not to be started again (exit 3).
fn end_always(w: &World, standby: &mut Child) {
    w.run(&["off"], "");
    assert_eq!(exited_within(standby, 8), Some(3), "the standby at login ends with a typed off and is not started again: {}", w.log());
}

#[test]
fn at_login_it_stays_up_with_no_session_and_past_the_hours_and_ends_with_a_typed_off() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = login_world(&mock, "standby_hours = 0.0015");
    let mut standby = start_always(&w);
    listening(&w);
    std::thread::sleep(Duration::from_secs(8)); // past standby_hours (5.4 s), with no session
    assert!(standby.try_wait().unwrap().is_none(), "still running: {}", w.log());
    assert!(!w.log().contains("standby: ended"), "{}", w.log());
    assert_eq!(state_word(&w), "listening");
    let status = w.run(&["login", "status"], "").stdout;
    // Windows has no login item yet, and says so; the standby itself runs there all the same.
    assert!(cfg!(windows) || status.contains("now: resting: listening for the name, on this computer only"), "{status}");
    // A standby a voice session starts finds the one from login there, and leaves.
    let mut second = w.spawn(&["standby"], "{\"why\":\"a test\"}");
    assert_eq!(exited_within(&mut second, 5), Some(0), "one standby per machine");
    // And a second one at login finds it there, and says so (the app tries again later).
    let mut again = start_always(&w);
    assert_eq!(exited_within(&mut again, 5), Some(4), "one standby at login");
    assert!(w.read("state/mic.holder").starts_with(&format!("{} ", standby.id())), "the first one still holds the microphone");
    end_always(&w, &mut standby);
    assert!(w.log().contains("standby: ended (parley off)"), "{}", w.log());
    assert!(!w.state("standby.always").exists() && !w.state("standby.state").exists());
}

#[test]
fn at_login_it_parks_while_a_listener_holds_the_microphone_and_takes_it_back_after() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = login_world(&mock, "");
    let mut standby = start_always(&w);
    listening(&w);
    // A session's listener takes the microphone, as listeners do: it asks the standby to step
    // aside, then holds the lock under its own name.
    std::fs::write(w.state("mic.yield"), standby.id().to_string()).unwrap();
    wait_for("the standby to let go", || w.log().contains("standby: a listener took the microphone; parked"));
    let lock = hold_lock(&w.state("mic.lock"));
    std::fs::write(w.state("mic.holder"), format!("{} {SID}", std::process::id())).unwrap();
    wait_for("the standby to park", || state_word(&w) == "parked");
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(state_word(&w), "parked", "it stays parked while the listener holds the microphone");
    drop(lock);
    listening(&w);
    wait_for("the standby to rest again", || state_word(&w) == "listening");
    end_always(&w, &mut standby);
}

#[test]
fn without_a_local_recogniser_it_keeps_the_microphone_closed_and_sends_nothing() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, what's running?")]);
    let w = World::new(Some(&mock), "standby = on\nat_login = on", &[]);
    let mut standby = start_always(&w);
    wait_for("the state", || state_word(&w) == "needs-local");
    speak(&w, "Claude, what's running?");
    std::thread::sleep(Duration::from_secs(3));
    assert!(mock.stt().is_empty() && mock.tts().is_empty(), "nothing went to the cloud");
    assert!(!w.read("state/mic.holder").ends_with(" standby"), "the microphone was never opened");
    assert!(w.log().contains("keeps the microphone closed"), "{}", w.log());
    // `parley login on` says why it cannot.
    let out = w.run(&["login", "on"], "");
    assert_eq!(out.code, 1);
    assert!(cfg!(windows) || out.stderr.contains("needs whisper-cli and its model"), "{}", out.stderr);
    assert!(w.session_files(".plist").is_empty() && w.session_files(".service").is_empty(), "nothing was registered");
    end_always(&w, &mut standby);
}

#[test]
fn the_name_alone_opens_a_full_turn_and_his_sentence_makes_the_project_and_opens_it_in_a_terminal() {
    let mock = Mock::start(vec![pcm(100)], vec![h(OWNER)]);
    let w = login_world(&mock, "");
    let mut standby = start_always(&w);
    listening(&w);
    speak(&w, "Claude.");
    wait_for("the full mode", || w.log().contains("standby: the name alone; taking the request that follows"));
    assert_eq!(state_word(&w), "full");
    assert!(mock.stt().is_empty(), "the name was heard on this computer: nothing went out while resting");
    let played = w.played();
    assert!(played > 0, "the armed sound marks the change");
    // A long request, said after the name: taken whole, by the real recogniser.
    std::thread::sleep(Duration::from_millis(300));
    feed_mic(&w, &long_speech());
    wait_for("the line", || !mock.spoken().is_empty());
    assert_eq!(mock.stt().len(), 1, "one request, one transcription");
    let folder = w.dir.join("projects/presentation");
    assert!(folder.is_dir(), "the folder was made: {}", w.log());
    opened_in_a_terminal(&w, &mock, &folder);
    wait_for("resting again", || state_word(&w) == "listening");
    end_always(&w, &mut standby);
}

/// The notes of the opens that wait for their session: one file per token.
fn opened_notes(w: &World) -> Vec<serde_json::Value> {
    let mut notes: Vec<serde_json::Value> = std::fs::read_dir(w.state(""))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("opened."))
        .map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap())
        .collect();
    notes.sort_by_key(|n| n["at"].as_u64());
    notes
}

/// What follows a request to open a project in a terminal: the line, the terminal asked for
/// `claude` in the folder with the one-time token, and no background job.
fn opened_in_a_terminal(w: &World, mock: &Mock, folder: &Path) {
    let real = World::plain(&std::fs::canonicalize(folder).unwrap());
    if !cfg!(target_os = "macos") {
        assert_eq!(mock.spoken(), ["I can only open Claude in a terminal on a Mac for now."]);
        return;
    }
    assert_eq!(mock.spoken(), ["Opening Presentation in a new Terminal window. Claude Code will ask once whether you trust the folder."]);
    let args = w.read("osascript.args");
    let notes = opened_notes(w);
    assert_eq!(notes.len(), 1, "one token for one open");
    let opened = &notes[0];
    let nonce = opened["nonce"].as_str().unwrap();
    let claude = w.dir.join("bin/claude").display().to_string();
    // Always in the default permission mode, whatever the user's own default is.
    assert!(args.contains(&format!("cd {real} && /usr/bin/env PARLEY_OPENED={nonce} {claude} --permission-mode default")), "{args}");
    assert!(args.contains("tell application \"Terminal\""), "{args}");
    assert!(!args.contains("Presentation,") && !args.contains("open it"), "the words never go on a command line: {args}");
    assert_eq!(opened["first"].as_str(), Some(OWNER.trim_start_matches("Claude, ")), "the words wait for the session");
    assert!(!w.dir.join("bg.args").exists(), "an interactive session, not a background job");
}

#[test]
fn his_sentence_in_one_breath_after_the_name_is_taken_whole() {
    let mock = Mock::start(vec![pcm(100)], vec![h(OWNER)]);
    let w = login_world(&mock, "");
    let mut standby = start_always(&w);
    listening(&w);
    // Longer than the standby takes while it rests: its first two seconds carry the name.
    hears(&w, OWNER);
    feed_mic(&w, &long_speech());
    wait_for("the line", || !mock.spoken().is_empty());
    assert!(w.log().contains("standby: heard a sentence by name"), "{}", w.log());
    assert_eq!(mock.stt().len(), 1);
    let folder = w.dir.join("projects/presentation");
    assert!(folder.is_dir(), "{}", w.log());
    opened_in_a_terminal(&w, &mock, &folder);
    end_always(&w, &mut standby);
}

#[test]
fn after_the_name_silence_brings_it_back_to_resting() {
    let mock = Mock::start(vec![pcm(100)], vec![h("never")]);
    let w = login_world(&mock, "");
    let mut standby = start_always(&w);
    listening(&w);
    speak(&w, "Claude.");
    wait_for("the full mode", || state_word(&w) == "full");
    let began = Instant::now();
    wait_long("resting again", || w.log().contains("nothing followed the name; resting again"));
    assert!(began.elapsed() > Duration::from_secs(6), "it waited for the request");
    wait_for("the state", || state_word(&w) == "listening");
    assert!(mock.stt().is_empty() && mock.tts().is_empty(), "nothing went out");
    end_always(&w, &mut standby);
}

#[test]
fn with_no_session_open_a_job_starts_whats_running_is_answered_and_words_for_a_session_get_one_line() {
    let said = "Claude, in the shop project, add a dark mode toggle.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said), h("Claude, run the tests.")]);
    let w = login_world(&mock, "");
    let shop = w.project("shop");
    std::fs::write(
        w.dir.join(".claude.json"),
        json!({ "projects": { shop.display().to_string(): { "hasTrustDialogAccepted": true, "lastStartTime": 10 } } }).to_string(),
    )
    .unwrap();
    let mut standby = start_always(&w);
    listening(&w);
    speak(&w, said);
    wait_for("the receipt", || !mock.spoken().is_empty());
    assert_eq!(mock.spoken(), ["Started work in Shop."]);
    wait_for("the background session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.stdin").trim(), "add a dark mode toggle.");
    wait_for("resting", || state_word(&w) == "listening");
    speak(&w, "Claude, run the tests.");
    wait_for("the line", || mock.spoken().len() >= 2);
    let line = if cfg!(target_os = "macos") {
        "No session is open. I can open Claude in a project for you."
    } else {
        "No session is open. Start Claude Code and type /parley there."
    };
    assert_eq!(mock.spoken()[1], line);
    end_always(&w, &mut standby);
}

#[test]
fn a_session_parley_opened_starts_with_voice_on_in_front_and_the_words_as_its_first_prompt() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = login_world(&mock, "");
    let folder = w.project("presentation");
    let cwd = folder.display().to_string();
    let note = json!({ "nonce": "0123456789abcdef", "cwd": cwd, "name": "presentation", "at": now(), "first": "create a project, name it Presentation", "lang": "en", "made": true });
    std::fs::write(w.state("opened.0123456789abcdef"), note.to_string()).unwrap();
    let start = |w: &World, sid: &str| w.hook(json!({ "session_id": sid, "hook_event_name": "SessionStart", "source": "startup", "cwd": cwd }));
    // A session the user starts himself, in the same folder: nothing.
    let mine = start(&w, SID);
    assert_eq!((mine.code, mine.stdout.as_str()), (0, ""));
    assert!(!flag(&w, "on"), "voice mode is never switched on in a session the user started");
    // The one parley opened carries the token.
    let opened = w.with("PARLEY_OPENED", "0123456789abcdef");
    let out = start(&opened, NEW);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("\"hookEventName\":\"SessionStart\"") && out.stdout.contains("Voice mode is on"), "{}", out.stdout);
    assert_eq!(w.read(&format!("state/{NEW}.on")), cwd, "voice mode is on in its folder");
    assert_eq!(w.read("state/front"), NEW, "and it is in front");
    assert!(w.read(&format!("state/{NEW}.inbox")).ends_with("\ncreate a project, name it Presentation\n"), "the words wait for its strip");
    assert!(!w.state("opened.0123456789abcdef").exists(), "the token is used once");
    // Not delivered yet: only once the strip has taken them are they in the record as such.
    let delivered =
        |w: &World| w.read(&format!("state/{NEW}.record")).lines().any(|l| l.contains("create a project, name it Presentation") && l.contains("\"delivered\""));
    assert!(!delivered(&w), "not in the record as delivered before the strip took them");
    // Its first prompt, submitted by the strip, is the user speaking.
    let inbox = w.read(&format!("state/{NEW}.inbox"));
    let prompt = inbox.split_once('\n').unwrap().1.trim();
    let first = opened.hook(json!({ "session_id": NEW, "hook_event_name": "UserPromptSubmit", "prompt": prompt, "cwd": cwd }));
    assert!(first.stdout.contains("The user said this by voice"), "{}", first.stdout);
    assert!(delivered(&w), "delivered once the strip submitted them: {}", w.read(&format!("state/{NEW}.record")));
    assert!(!w.state(&format!("{NEW}.opening")).exists());
    // A second session with the same token gets nothing.
    let again = start(&opened, "8e4f3c2b-0000-4000-8000-00000000again");
    assert_eq!(again.stdout, "");
    for p in [w.state(&format!("{NEW}.on")), w.state(&format!("{NEW}.inbox"))] {
        let _ = std::fs::remove_file(p);
    }
}

#[test]
fn opened_with_nothing_to_hand_on_its_floor_takes_the_microphone_and_the_standby_rests_after() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    // A quiet room, played at a real microphone's pace: the floor listens for a while.
    let w = login_world(&mock, "idle_minutes = 0.05").unset("PARLEY_FAST");
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(12000)])).unwrap();
    let mut standby = start_always(&w);
    listening(&w);
    let folder = w.project("shop");
    let cwd = folder.display().to_string();
    let note = json!({ "nonce": "fedcba9876543210", "cwd": cwd, "name": "shop", "at": now(), "first": null, "lang": "en", "made": false });
    std::fs::write(w.state("opened.fedcba9876543210"), note.to_string()).unwrap();
    let out =
        w.with("PARLEY_OPENED", "fedcba9876543210").hook(json!({ "session_id": NEW, "hook_event_name": "SessionStart", "source": "startup", "cwd": cwd }));
    assert_eq!(out.code, 0);
    // The floor says it is ready and takes the microphone: the standby parks.
    wait_for("the ready line", || mock.spoken().iter().any(|l| l == "Shop is open. Go ahead."));
    wait_for("the floor to hold the microphone", || w.read("state/mic.holder").ends_with(&format!(" {NEW}")));
    wait_for("the standby to park", || state_word(&w) == "parked");
    // The session closes; the floor ends, and the standby rests again.
    let _ = std::fs::remove_file(w.state(&format!("{NEW}.on")));
    wait_long("the standby to listen again", || w.read("state/mic.holder").ends_with(" standby"));
    wait_for("resting", || state_word(&w) == "listening");
    end_always(&w, &mut standby);
}

#[cfg(unix)]
fn uid() -> u32 {
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
fn uid() -> u32 {
    0
}

/// The login item's place in the world's home, and the tool that registers it.
fn item(w: &World) -> Option<(PathBuf, &'static str)> {
    if cfg!(target_os = "macos") {
        Some((w.dir.join("Library/LaunchAgents/dev.parley.bridge.plist"), "launchctl"))
    } else if cfg!(windows) {
        None
    } else {
        Some((w.dir.join(".config/systemd/user/parley-standby.service"), "systemctl"))
    }
}

#[test]
fn parley_login_writes_and_removes_the_login_item_in_this_home_only() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = login_world(&mock, "");
    // The setting is off until `parley login on`: nothing is registered.
    std::fs::write(w.dir.join("config"), w.read("config").replace("at_login = on\n", "")).unwrap();
    let status = w.run(&["status"], "").stdout;
    assert!(status.contains(if cfg!(windows) { "at login     not supported on Windows yet" } else { "at login     off" }), "{status}");
    let Some((path, tool)) = item(&w) else {
        let out = w.run(&["login", "on"], "");
        assert_eq!(out.code, 1);
        assert!(out.stderr.contains("not supported on Windows yet"));
        return;
    };
    assert!(!path.exists() && !w.dir.join(format!("{tool}.args")).exists());
    w.fake(tool, &format!("args >> $T/{tool}.args\nexit 0"));
    // On a Mac, the app install.sh builds is what starts at login.
    let app = w.dir.join(".local/share/parley/Parley.app/Contents/MacOS/Parley");
    if cfg!(target_os = "macos") {
        let out = w.run(&["login", "on"], "");
        assert_eq!(out.code, 1, "no app, nothing registered");
        assert!(out.stderr.contains("the Parley app is not installed"), "{}", out.stderr);
        assert!(!path.exists() && !w.read("config").contains("at_login"));
        std::fs::create_dir_all(app.parent().unwrap()).unwrap();
        std::fs::write(&app, "").unwrap();
    }
    let out = w.run(&["login", "on"], "");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(w.read("config").contains("at_login = on"), "{}", w.read("config"));
    let text = std::fs::read_to_string(&path).unwrap();
    let calls = w.read(&format!("{tool}.args"));
    if cfg!(target_os = "macos") {
        assert!(text.contains(&format!("<string>{}</string><string>--bridge</string>", app.display())), "{text}");
        assert!(calls.contains(&format!("bootstrap gui/{} {}", uid(), path.display())), "{calls}");
    } else {
        assert!(text.contains("\" standby always\n") && text.contains("RestartSec=30"), "{text}");
        assert!(calls.contains("--user daemon-reload") && calls.contains("--user enable --now parley-standby.service"), "{calls}");
    }
    let status = w.run(&["login", "status"], "").stdout;
    assert!(status.contains("at login     on") && status.contains(&format!("registered: {}", path.display())), "{status}");
    let out = w.run(&["login", "off"], "");
    assert_eq!(out.code, 0);
    assert!(!path.exists(), "the login item is gone");
    assert!(!w.read("config").contains("at_login"), "{}", w.read("config"));
    let calls = w.read(&format!("{tool}.args"));
    assert!(calls.contains(if cfg!(target_os = "macos") { "bootout gui/" } else { "--user disable --now parley-standby.service" }), "{calls}");
}

/// How many times the log says `what`.
fn times(w: &World, what: &str) -> usize {
    w.log().matches(what).count()
}

const DROPPED: &str = "dropped (a call without the name itself";

#[test]
fn with_no_session_a_wake_phrase_or_a_near_miss_opens_nothing_and_the_name_with_a_wake_phrase_gets_one_line() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = login_world(&mock, "");
    let mut standby = start_always(&w);
    listening(&w);
    // A wake phrase without the name, "mic on", and a near miss a television says all day.
    for (n, said) in ["I'm back.", "You there?", "Back to work.", "Mic on.", "Unmute.", "Cloud."].iter().enumerate() {
        speak(&w, said);
        wait_for(said, || times(&w, DROPPED) > n);
    }
    assert!(!w.log().contains("taking the request that follows") && state_word(&w) == "listening", "no full mode: {}", w.log());
    assert!(mock.stt().is_empty() && mock.tts().is_empty() && w.played() == 0, "nothing sent, said or played");
    // The name itself with a wake phrase: one line, and still no full mode.
    speak(&w, "Claude, wake up.");
    wait_for("the line", || !mock.spoken().is_empty());
    let line = if cfg!(target_os = "macos") {
        "No session is open. I can open Claude in a project for you."
    } else {
        "No session is open. Start Claude Code and type /parley there."
    };
    assert_eq!(mock.spoken(), [line]);
    assert!(mock.stt().is_empty() && !w.log().contains("taking the request that follows"), "{}", w.log());
    end_always(&w, &mut standby);
}

#[test]
fn a_request_that_runs_past_thirty_seconds_is_dropped_whole_and_nothing_of_it_is_sent() {
    let mock = Mock::start(vec![pcm(100)], vec![h(OWNER)]);
    let w = login_world(&mock, "");
    let mut standby = start_always(&w);
    listening(&w);
    speak(&w, "Claude.");
    wait_for("the full mode", || state_word(&w) == "full");
    let armed = w.played();
    // A television after the name: talk with short pauses, 36 s of it.
    let mut tv = vec![Quiet(300)];
    for _ in 0..4 {
        tv.extend([Talk(9000), Quiet(300)]);
    }
    tv.push(Quiet(1500));
    feed_mic(&w, &audio(&tv));
    wait_long("the request to be dropped", || w.log().contains("the request ran past 30 s"));
    wait_for("resting again", || state_word(&w) == "listening");
    assert!(mock.stt().is_empty(), "nothing of it went to the recogniser");
    assert!(mock.tts().is_empty(), "nothing was said");
    assert!(w.played() > armed, "the sleep sound, and nothing more");
    end_always(&w, &mut standby);
}

#[test]
fn a_typed_off_while_a_request_is_being_taken_ends_the_standby_at_once_and_sends_nothing() {
    let mock = Mock::start(vec![pcm(100)], vec![h(OWNER)]);
    // At a real microphone's pace, so that the request is still being said when off comes.
    let w = login_world(&mock, "").unset("PARLEY_FAST");
    let mut standby = start_always(&w);
    listening(&w);
    speak(&w, "Claude.");
    wait_for("the full mode", || state_word(&w) == "full");
    feed_mic(&w, &audio(&[Quiet(200), Talk(20000), Quiet(1000)]));
    std::thread::sleep(Duration::from_millis(1500));
    w.run(&["off"], "");
    assert_eq!(exited_within(&mut standby, 3), Some(3), "it ends at once: {}", w.log());
    assert!(mock.stt().is_empty(), "the request cut off was dropped, never transcribed");
    assert!(w.log().contains("cut off before it ended"), "{}", w.log());
}

#[test]
fn a_long_answer_without_the_name_to_its_own_question_is_not_taken() {
    let mock = Mock::start(vec![pcm(100)], vec![h("create a new project"), h("it is for my talk tomorrow, call it slides")]);
    let w = login_world(&mock, "");
    let mut standby = start_always(&w);
    listening(&w);
    speak(&w, "Claude, create a new project.");
    wait_for("its question", || !mock.spoken().is_empty());
    assert_eq!(mock.stt().len(), 1);
    // An answer longer than a call, without the name: as in resting, it needs the name.
    hears(&w, "it is for my talk tomorrow, call it slides");
    feed_mic(&w, &long_speech());
    wait_for("the answer to be dropped", || w.log().contains("too long for a call"));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(mock.stt().len(), 1, "nothing more went to the recogniser");
    // A short one is heard on this computer, and answers it.
    speak(&w, "Slides.");
    wait_for("the answer", || mock.spoken().len() >= 2);
    assert_eq!(mock.stt().len(), 1, "a short answer is heard on this computer");
    end_always(&w, &mut standby);
}

#[test]
fn its_own_question_heard_back_through_the_microphone_is_never_the_answer() {
    // A voice long enough to be a turn, and a microphone that hears the speaker, as on a
    // laptop with no headset: what the standby says comes back in.
    let mock = Mock::start(vec![(200, audio(&[Talk(2500)]))], vec![h("create a new project"), h("x")]);
    let w = login_world(&mock, "").unset("PARLEY_FAST").set("PARLEY_MIC_ECHO", "1");
    let mut standby = start_always(&w);
    listening(&w);
    hears(&w, "Claude, create a new project.");
    feed_mic(&w, &audio(&[Quiet(400), Talk(900), Quiet(20000)]));
    wait_for("its question", || !mock.spoken().is_empty());
    std::thread::sleep(Duration::from_secs(5));
    let calls = w.read("whisper.args").lines().count();
    assert_eq!(calls, 1, "only the name was recognised; its own question was not: {}", w.log());
    assert_eq!(mock.stt().len(), 1);
    end_always(&w, &mut standby);
}

/// A world with two projects Claude Code trusts.
fn trusted(w: &World, names: &[&str]) {
    let projects: serde_json::Map<String, serde_json::Value> =
        names.iter().map(|n| (w.project(n).display().to_string(), json!({ "hasTrustDialogAccepted": true, "lastStartTime": 10 }))).collect();
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": projects }).to_string()).unwrap();
}

#[test]
fn opening_a_session_by_voice_is_work_and_needs_work_jobs_on() {
    let mock = Mock::start(vec![pcm(100)], vec![h("open Claude in shop"), h("x")]);
    let w = login_world(&mock, "");
    std::fs::write(w.dir.join("config"), w.read("config").replace("work_jobs = on\n", "work_jobs = off\n")).unwrap();
    trusted(&w, &["shop"]);
    let mut standby = start_always(&w);
    listening(&w);
    speak(&w, "Claude, open Claude in shop.");
    wait_for("the line", || !mock.spoken().is_empty());
    assert_eq!(mock.spoken(), ["Starting work by voice is off. Turn on work_jobs in Parley's config to use it."]);
    assert!(!w.dir.join("osascript.args").exists() && opened_notes(&w).is_empty(), "no terminal, no token");
    end_always(&w, &mut standby);
}

#[test]
fn two_opens_close_together_each_keep_their_own_token() {
    if !cfg!(target_os = "macos") {
        return; // a terminal opens on a Mac only
    }
    let mock = Mock::start(vec![pcm(100)], vec![h("open Claude in shop"), h("open Claude in lab")]);
    let w = login_world(&mock, "");
    trusted(&w, &["shop", "lab"]);
    let mut standby = start_always(&w);
    listening(&w);
    speak(&w, "Claude, open Claude in shop.");
    wait_for("the first", || mock.spoken().len() == 1);
    wait_for("resting", || state_word(&w) == "listening");
    speak(&w, "Claude, open Claude in lab.");
    wait_for("the second", || mock.spoken().len() == 2);
    let notes = opened_notes(&w);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[0]["cwd"].as_str().unwrap().ends_with("shop") && notes[1]["cwd"].as_str().unwrap().ends_with("lab"), "{notes:?}");
    assert_ne!(notes[0]["nonce"], notes[1]["nonce"]);
    end_always(&w, &mut standby);
}

#[test]
fn words_for_a_session_that_did_not_start_or_did_not_take_them_are_kept_and_said_once() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = login_world(&mock, "");
    let folder = w.project("presentation");
    let cwd = folder.display().to_string();
    // Opened four minutes ago, and its session never started (the trust question declined).
    let late = now() - 4 * 60 * 1000;
    let never = json!({ "nonce": "1111222233334444", "cwd": cwd, "name": "presentation", "at": late, "first": "make me a deck", "lang": "en", "made": true });
    std::fs::write(w.state("opened.1111222233334444"), never.to_string()).unwrap();
    // Started two minutes ago, but no strip took its words.
    let gone = "9a9a9a9a-0000-4000-8000-0000000nostrip";
    std::fs::write(w.state(&format!("{gone}.inbox")), "abc\nwrite the outline\n").unwrap();
    let waiting = json!({ "id": "abc", "words": "write the outline", "name": "shop", "lang": "en", "at": now() - 2 * 60 * 1000 });
    std::fs::write(w.state(&format!("{gone}.opening")), waiting.to_string()).unwrap();
    // And one whose strip took them a moment ago.
    let took = "7b7b7b7b-0000-4000-8000-00000000taken";
    let fresh = json!({ "id": "def", "words": "run the tests", "name": "lab", "lang": "en", "at": now() });
    std::fs::write(w.state(&format!("{took}.opening")), fresh.to_string()).unwrap();
    std::fs::write(w.state(&format!("{took}.taken")), "def").unwrap();
    let mut standby = start_always(&w);
    listening(&w);
    wait_for("both lines", || mock.spoken().len() >= 2);
    std::thread::sleep(Duration::from_secs(3));
    let mut said = mock.spoken();
    said.sort();
    assert_eq!(
        said,
        [
            "The session in Presentation didn't start. Your words are kept in the record.",
            "The session in Shop didn't get your words. They are kept in the record."
        ],
        "each said once"
    );
    let held = |sid: &str, words: &str| w.read(&format!("state/{sid}.record")).lines().any(|l| l.contains(words) && l.contains("\"held back\""));
    assert!(held("standby", "make me a deck"), "{}", w.read("state/standby.record"));
    assert!(held(gone, "write the outline"), "{}", w.read(&format!("state/{gone}.record")));
    assert!(w.read(&format!("state/{took}.record")).lines().any(|l| l.contains("run the tests") && l.contains("\"delivered\"")), "taken: delivered");
    assert!(!w.state("opened.1111222233334444").exists() && !w.state(&format!("{gone}.opening")).exists() && !w.state(&format!("{took}.opening")).exists());
    assert!(!w.state(&format!("{gone}.inbox")).exists(), "a strip that turns up later finds nothing to send twice");
    end_always(&w, &mut standby);
}

#[test]
fn a_prompt_or_a_reply_that_quotes_the_word_sessionstart_is_handled_as_any_other() {
    let w = World::new(None, "", &[]);
    w.turn_on(SID);
    // The word as a whole value, as a prompt or a search for it carries it: `"SessionStart"`.
    let out = w.hook(json!({ "session_id": SID, "hook_event_name": "UserPromptSubmit", "prompt": "SessionStart", "cwd": "/work/proj" }));
    assert_eq!(out.code, 0);
    assert!(out.stdout.contains("Voice mode is on"), "the turn is a voice turn as usual: {}", out.stdout);
}

#[test]
fn a_typed_off_given_while_it_is_about_to_be_started_again_holds_and_an_old_one_does_not() {
    let mock = Mock::start(vec![pcm(100)], vec![h("x")]);
    let w = login_world(&mock, "");
    // Between two runs (the app's pause before it starts the standby again): `parley off`.
    w.run(&["off"], "");
    let mut first = start_always(&w);
    assert_eq!(exited_within(&mut first, 5), Some(3), "the off holds: {}", w.log());
    // An off from long before is not meant for a standby started now.
    let off = w.state("standby.off");
    assert!(off.exists());
    age(&off, 20 * 60);
    let mut standby = start_always(&w);
    listening(&w);
    end_always(&w, &mut standby);
}

#[test]
fn a_world_ends_only_its_own_processes() {
    let (a, b) = (World::new(None, "standby = on\nat_login = on", &[]), World::new(None, "", &[]));
    // No local recogniser: it waits with the microphone closed.
    let mut standby = start_always(&a);
    wait_for("the state", || std::fs::read_to_string(a.state("standby.state")).is_ok_and(|s| s == "needs-local"));
    assert!(a.ours(standby.id()), "its own");
    // On Windows the environment of another process cannot be read: there the name decides.
    assert!(cfg!(windows) || !b.ours(standby.id()), "a parallel test's parley is not this world's");
    assert!(!a.ours(std::process::id()), "nor is the test itself");
    a.run(&["off"], "");
    assert_eq!(exited_within(&mut standby, 8), Some(3));
}
