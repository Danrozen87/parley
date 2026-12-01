//! New projects by voice, as a conversation (new_project.rs): the projects folder asked for
//! and saved only after a yes, where inside it, a name asked for, a folder that is there
//! already, and "are you asking me to create a new project?" with the sentence it holds.
//!
//! The world's home folder stands in for the user's: its folders are made here, and its
//! config file is the one parley writes. The stand-in `claude` starts no session (see
//! work_jobs.rs); each test that starts one also ends it, so no watcher is left behind.

mod common;
use common::*;
use serde_json::json;
use std::path::Path;
use std::process::Child;
use std::time::Duration;

const SHORT: &str = "1a2b3c4d";
const OWNER_NO_NAME: &str =
    "Claude, I want us to create a new project, and the project, it should be my presentation for tomorrow's work. Can you set up a new project for me?";
const OWNER_LATE_NAME: &str = "Claude, I want to create a new project, and this new project, it should be called My Presentation. It is for a presentation I'm holding tomorrow. Can you set that up?";

fn fake_claude(w: &World) {
    w.fake(
        "claude",
        &format!(
            "when agents => printfile $T/agents.json
when agents => exit 0
when --bg => args >> $T/bg.args
when --bg => cwd >> $T/bg.cwd
when --bg => stdin >> $T/bg.stdin
when --bg => print backgrounded · {SHORT} · voice job
when --bg => exit 0
exit 1"
        ),
    );
}

/// Every session started here is done: their watchers say so and end.
fn finish_jobs(w: &World, count: usize) {
    let agents = |state: &str, status: &str| {
        let a = json!([{ "id": SHORT, "sessionId": format!("{SHORT}-0000-4000-8000-000000000001"), "kind": "background", "state": state, "status": status }]);
        std::fs::write(w.dir.join("agents.json"), a.to_string()).unwrap();
    };
    agents("working", "busy");
    std::thread::sleep(Duration::from_millis(600));
    agents("done", "idle");
    wait_long("the watchers to end", || w.log().matches("is done after").count() >= count);
}

fn wait_long(what: &str, mut ready: impl FnMut() -> bool) {
    let began = std::time::Instant::now();
    while !ready() {
        assert!(began.elapsed() < slow(Duration::from_secs(25)), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// Folders, in this order, so that the last made is the most recent.
fn folders(base: &Path, names: &[&str]) {
    for n in names {
        std::fs::create_dir_all(base.join(n)).unwrap();
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn set_root(w: &World, root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(w.dir.join("config"), format!("{}\nprojects_dir = {}\n", w.read("config"), root.display())).unwrap();
}

fn real(p: &Path) -> String {
    World::plain(&std::fs::canonicalize(p).unwrap())
}

// ───────────────────────── the standby ─────────────────────────

fn standby_world(mock: &Mock) -> World {
    let w = World::new(Some(mock), "standby = on\njobs = on\nwork_jobs = on", &[]);
    w.fake("whisper-cli", "args >> $T/whisper.args\nwrite {after:-of}.json {\"result\":{\"language\":\"en\"}}\nprintfile $T/whisper.say");
    std::fs::write(w.dir.join("model.bin"), "x").unwrap();
    std::fs::write(w.dir.join("config"), format!("{}\nwhisper_model = {}\n", w.read("config"), w.dir.join("model.bin").display())).unwrap();
    fake_claude(&w);
    std::fs::write(w.state(&format!("{SID}.offvoice")), format!("{}\n/work/parley", now() + 600_000)).unwrap();
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": {} }).to_string()).unwrap();
    w
}

fn start_standby(w: &World) -> Child {
    let child = w.spawn(&["standby"], "{\"why\":\"a test\"}");
    wait_for("the standby to listen", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.ends_with(" standby")));
    child
}

/// One utterance to the standby; `n` is how many lines should have been said after it.
fn say_to(w: &World, mock: &Mock, words: &str, n: usize) {
    std::thread::sleep(Duration::from_millis(600));
    std::fs::write(w.dir.join("whisper.say"), format!("{words}\n")).unwrap();
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(400), Talk(900), Quiet(1500)])).unwrap();
    wait_for(&format!("line {n}"), || mock.spoken().len() >= n);
}

fn end(w: &World, mut standby: Child) {
    w.run(&["off"], "");
    assert!(exited_within(&mut standby, 5).is_some(), "the standby ends: {}", w.log());
}

#[test]
fn the_projects_folder_is_asked_for_found_said_back_and_saved_only_after_a_yes() {
    let said = "Claude, start a new project called recipes and set up a small web app.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = standby_world(&mock);
    let root = w.dir.join("Documents/Projects");
    folders(&root, &["old-site/.git", "clients", "lab", "personal"]);
    let standby = start_standby(&w);
    say_to(&w, &mock, said, 1);
    assert_eq!(mock.spoken(), ["Where do you keep your projects?"]);
    say_to(&w, &mock, "in Documents, Projects", 2);
    assert_eq!(mock.spoken()[1], "Shall I save Documents, Projects as your projects folder?");
    assert!(!w.read("config").contains("projects_dir"), "nothing is saved before the yes");
    say_to(&w, &mock, "yes", 3);
    assert_eq!(mock.spoken()[2], "Saved. Where in Projects should recipes go: personal, lab, clients, or right at the top?", "a project is not offered");
    assert!(w.read("config").contains("projects_dir = ~/Documents/Projects"), "{}", w.read("config"));
    say_to(&w, &mock, "in personal", 4);
    assert_eq!(mock.spoken()[3], "Made the Recipes project and started work there.");
    wait_for("the session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.cwd").trim(), real(&root.join("personal/recipes")));
    assert_eq!(w.read("bg.stdin").trim(), "set up a small web app.", "the request that was asked first carried on");
    assert_eq!(std::fs::read_to_string(w.state("work.place")).unwrap(), "personal");
    finish_jobs(&w, 1);
    for never in ["recipes", "Documents", "personal", "web app"] {
        assert!(!w.log().contains(never), "{never} in the log");
    }
    end(&w, standby);
}

#[test]
fn without_a_yes_or_with_no_folder_or_two_that_fit_nothing_is_saved() {
    let said = "Claude, start a new project called recipes.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said), h(said), h(said)]);
    let w = standby_world(&mock);
    folders(&w.dir, &["Documents/Projects", "Code/Projects"]);
    let standby = start_standby(&w);
    say_to(&w, &mock, said, 1);
    say_to(&w, &mock, "in Documents, Projects", 2);
    say_to(&w, &mock, "no", 3);
    assert_eq!(mock.spoken()[2], "Nothing is saved. You can set projects_dir in Parley's config by hand.");
    say_to(&w, &mock, said, 4);
    say_to(&w, &mock, "Projects", 5);
    assert_eq!(mock.spoken()[4], "That fits more than one folder, so nothing is saved. You can set projects_dir in Parley's config by hand.");
    say_to(&w, &mock, said, 6);
    // A folder that is not there: asked again twice, since it may have been misheard, then let go.
    say_to(&w, &mock, "in Dropbox, clients", 7);
    assert_eq!(mock.spoken()[6], "Sorry, I didn't catch that. Where do you keep your projects?");
    say_to(&w, &mock, "in Dropbox, clients", 8);
    say_to(&w, &mock, "in Dropbox, clients", 9);
    assert_eq!(mock.spoken()[8], "I couldn't find that folder, so nothing is saved. You can set projects_dir in Parley's config by hand.");
    assert!(!w.read("config").contains("projects_dir") && w.read("bg.args").is_empty());
    assert!(!w.dir.join("Dropbox").exists(), "the folder itself is never made from speech");
    end(&w, standby);
}

#[test]
fn the_where_question_lists_the_folders_and_takes_the_top_a_new_folder_or_none_when_the_sentence_says() {
    let first = "Claude, start a new project called recipes and add a readme.";
    let second = "Claude, start a new project called talks app and add a readme.";
    let third = "Claude, start a new project called notes in lab and add a readme.";
    let mock = Mock::start(vec![pcm(100)], vec![h(first), h(second), h(third)]);
    let w = standby_world(&mock);
    let root = w.dir.join("Projects");
    folders(&root, &["clients", "lab", "personal"]);
    set_root(&w, &root);
    let standby = start_standby(&w);
    say_to(&w, &mock, first, 1);
    assert_eq!(mock.spoken()[0], "Where in Projects should recipes go: personal, lab, clients, or right at the top?");
    say_to(&w, &mock, "right at the top", 2);
    assert_eq!(mock.spoken()[1], "Made the Recipes project and started work there.");
    assert!(root.join("recipes").is_dir());
    // The top was chosen last: it is offered first.
    say_to(&w, &mock, second, 3);
    assert_eq!(mock.spoken()[2], "Where in Projects should talks app go: right at the top, or personal, lab, clients?");
    say_to(&w, &mock, "a new folder called slides", 4);
    assert!(root.join("slides/talks-app").is_dir(), "the new folder first, then the project in it");
    // Said in the sentence: no question.
    say_to(&w, &mock, third, 5);
    assert_eq!(mock.spoken()[4], "Made the Notes project and started work there.");
    assert!(root.join("lab/notes").is_dir());
    // Each session is started by its own `parley work`, a moment after the line is said.
    wait_for("the three sessions", || w.read("bg.cwd").lines().count() >= 3);
    let cwds = w.read("bg.cwd");
    for made in ["recipes", "slides/talks-app", "lab/notes"] {
        assert!(cwds.contains(&real(&root.join(made))), "{made} not in {cwds}");
    }
    finish_jobs(&w, 3);
    end(&w, standby);
}

#[test]
fn a_folder_is_found_in_a_whole_sentence_and_an_answer_that_names_none_is_asked_for_again() {
    let first = "Claude, start a new project called my presentation and add a readme.";
    let second = "Claude, start a new project called notes and add a readme.";
    let mock = Mock::start(vec![pcm(100)], vec![h(first), h(second)]);
    let w = standby_world(&mock);
    let root = w.dir.join("Projects");
    folders(&root, &["lab", "side-work"]);
    set_root(&w, &root);
    let standby = start_standby(&w);
    let question = "Where in Projects should my presentation go: side work, lab, or right at the top?";
    say_to(&w, &mock, first, 1);
    assert_eq!(mock.spoken()[0], question);
    // Said the way people say it, and the folder's dash is not in the words.
    say_to(&w, &mock, "Let's put it inside of Side Work.", 2);
    assert_eq!(mock.spoken()[1], "Made the My presentation project and started work there.");
    assert!(root.join("side-work/my-presentation").is_dir());
    // An answer with no place in it: the question again, and the request is still there.
    say_to(&w, &mock, second, 3);
    say_to(&w, &mock, "well I am not really sure about that one to be honest", 4);
    assert!(mock.spoken()[3].starts_with("Sorry, I didn't catch that. Where in Projects should notes go:"), "{:?}", mock.spoken());
    say_to(&w, &mock, "in lab", 5);
    assert!(root.join("lab/notes").is_dir(), "{:?}", mock.spoken());
    finish_jobs(&w, 2);
    end(&w, standby);
}

#[test]
fn an_answer_after_the_wait_is_not_taken_and_never_mind_drops_the_request() {
    let said = "Claude, start a new project called recipes and add a readme.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said), h(said)]);
    let w = standby_world(&mock);
    let root = w.dir.join("Projects");
    folders(&root, &["lab", "personal"]);
    set_root(&w, &root);
    let standby = start_standby(&w);
    say_to(&w, &mock, said, 1);
    // The question was asked long ago.
    let path = w.state("work.ask");
    let mut asked: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    asked["at"] = json!(now() - 60_000);
    std::fs::write(&path, asked.to_string()).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    std::fs::write(w.dir.join("whisper.say"), "personal\n").unwrap();
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(400), Talk(900), Quiet(1500)])).unwrap();
    wait_for("the late answer to be heard", || w.log().contains("was not answered in time"));
    assert!(!root.join("personal/recipes").exists() && mock.spoken().len() == 1);
    say_to(&w, &mock, said, 2);
    say_to(&w, &mock, "never mind", 3);
    assert_eq!(mock.spoken()[2], "Okay, dropped.");
    assert!(std::fs::read_dir(&root).unwrap().count() == 2 && w.read("bg.args").is_empty());
    end(&w, standby);
}

// ───────────────────────── a session's own listener ─────────────────────────

/// A session's listener hears `said`, and then, after parley has spoken, `answer`.
fn listener(mock_lines: &[&str], config: &str, answer: bool) -> (Mock, World) {
    let mock = Mock::start(vec![pcm(100)], mock_lines.iter().map(|l| h(l)).collect());
    let mic = if answer { audio(&[Quiet(400), Talk(1200), Quiet(3500), Talk(700), Quiet(2500)]) } else { one_utterance() };
    let w = World::new(Some(&mock), &format!("heartbeat = off\njobs = on\nwork_jobs = on\n{config}"), &mic);
    fake_claude(&w);
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": {} }).to_string()).unwrap();
    w.turn_on(SID);
    (mock, w)
}

#[test]
fn the_owners_own_words_start_a_new_project_with_or_without_a_name() {
    let (mock, w) = listener(&[OWNER_NO_NAME, "yes"], "", true);
    let root = w.dir.join("Projects");
    set_root(&w, &root);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "nothing for this session: {}", out.stderr);
    assert_eq!(mock.spoken(), ["Done.", "What shall I call it? Presentation?", "Made the Presentation project and started work there."]);
    wait_for("the session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.cwd").trim(), real(&root.join("presentation")), "no folders to choose from: at the top");
    assert!(w.read("bg.stdin").starts_with("I want us to create a new project"), "what it is for, as said: {}", w.read("bg.stdin"));
    assert!(w.read("bg.args").contains("Set the project up from what they said"), "{}", w.read("bg.args"));
    finish_jobs(&w, 1);
    w.run(&["off"], "");

    let (mock, w) = listener(&[OWNER_LATE_NAME], "", false);
    let root = w.dir.join("Projects");
    set_root(&w, &root);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Made the My presentation project and started work there."]);
    wait_for("the session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.cwd").trim(), real(&root.join("my-presentation")));
    finish_jobs(&w, 1);
    w.run(&["off"], "");

    let (mock, w) = listener(&["Claude, jag vill skapa ett nytt projekt för min presentation.", "ja"], "", true);
    set_root(&w, &w.dir.join("Projects"));
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "What shall I call it? Presentation?", "Made the Presentation project and started work there."]);
    finish_jobs(&w, 1);
    w.run(&["off"], "");
}

#[test]
fn a_name_that_is_a_folder_there_is_that_project_and_a_folder_claude_code_does_not_trust_is_refused() {
    let said = "Claude, start a new project called shop and add a readme.";
    let (mock, w) = listener(&[said], "", false);
    let root = w.dir.join("Projects");
    folders(&root, &["personal/shop"]);
    set_root(&w, &root);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "I can't work in Shop yet: open it once in Claude Code, then ask again."]);
    assert!(w.read("bg.args").is_empty() && std::fs::read_dir(root.join("personal/shop")).unwrap().count() == 0);
    w.run(&["off"], "");

    let (mock, w) = listener(&[said], "", false);
    let root = w.dir.join("Projects");
    folders(&root, &["personal/shop"]);
    set_root(&w, &root);
    let shop = std::fs::canonicalize(root.join("personal/shop")).unwrap();
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": { shop.display().to_string(): { "hasTrustDialogAccepted": true } } }).to_string()).unwrap();
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Started work in Shop."]);
    wait_for("the session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.cwd").trim(), World::plain(&shop));
    assert!(!w.read("bg.args").contains("made a moment ago"), "a project that was there");
    finish_jobs(&w, 1);
    w.run(&["off"], "");
}

#[cfg(unix)]
#[test]
fn a_folder_that_leads_outside_the_projects_folder_is_never_used() {
    let (mock, w) = listener(&["Claude, start a new project called recipes in outside and add a readme."], "", false);
    let root = w.dir.join("Projects");
    folders(&root, &["personal"]);
    std::fs::create_dir_all(w.dir.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(w.dir.join("elsewhere"), root.join("outside")).unwrap();
    set_root(&w, &root);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "That folder leads outside your projects folder, so I left it alone."]);
    assert_eq!(std::fs::read_dir(w.dir.join("elsewhere")).unwrap().count(), 0);
    assert!(w.read("bg.args").is_empty());
    w.run(&["off"], "");
}

#[test]
fn where_in_words_the_rules_do_not_know_is_read_by_the_small_model() {
    let said = "Claude, start a new project called notes and add a readme.";
    let answer = "probably the one where I keep my experiments";
    let mock = Mock::start(vec![pcm(100)], vec![h(said), h(answer)]);
    let mic = audio(&[Quiet(400), Talk(1200), Quiet(3500), Talk(700), Quiet(2500)]);
    let w = World::new(Some(&mock), "heartbeat = off\njobs = on\nwork_jobs = on\nwake = smart", &mic);
    // One `claude` for the background session and for the small model kept warm.
    w.fake(
        "claude",
        &format!(
            "when agents => printfile $T/agents.json
when agents => exit 0
when --bg => args >> $T/bg.args
when --bg => cwd >> $T/bg.cwd
when --bg => stdin >> $T/bg.stdin
when --bg => print backgrounded · {SHORT} · voice job
when --bg => exit 0
answer ignore
case <choose> => 0 lab
serve $T/lane.stdin"
        ),
    );
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": {} }).to_string()).unwrap();
    w.turn_on(SID);
    let root = w.dir.join("Projects");
    folders(&root, &["personal", "lab"]);
    set_root(&w, &root);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken()[1], "Where in Projects should notes go: lab, personal, or right at the top?");
    wait_for("the session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.cwd").trim(), real(&root.join("lab/notes")), "{:?}", mock.spoken());
    assert!(w.read("lane.stdin").contains("<options>\\nlab\\npersonal\\nright at the top\\n</options>"), "{}", w.read("lane.stdin"));
    finish_jobs(&w, 1);
    assert!(!w.log().contains("experiments"));
    w.run(&["off"], "");
}

#[test]
fn a_new_project_is_never_made_inside_another_project() {
    let (mock, w) = listener(&["Claude, start a new project called notes in shop and add a readme."], "", false);
    let root = w.dir.join("Projects");
    folders(&root, &["shop/.git", "personal"]);
    set_root(&w, &root);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Shop is a project of its own, so I won't put a new project inside it."]);
    assert!(!root.join("shop/notes").exists() && w.read("bg.args").is_empty() && !w.state("jobs.made").exists());
    w.run(&["off"], "");
}

#[test]
fn a_name_a_letter_off_from_a_project_is_a_new_project_and_never_that_one() {
    let (mock, w) = listener(&["Claude, start a new project called client B and add a readme."], "", false);
    let root = w.dir.join("Projects");
    folders(&root, &["client-a/.git"]);
    set_root(&w, &root);
    let client_a = std::fs::canonicalize(root.join("client-a")).unwrap();
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": { client_a.display().to_string(): { "hasTrustDialogAccepted": true } } }).to_string())
        .unwrap();
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Made the Client b project and started work there."]);
    wait_for("the session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.cwd").trim(), real(&root.join("client-b")), "never in client-a");
    finish_jobs(&w, 1);
    w.run(&["off"], "");
}

#[test]
fn a_yes_or_an_i_dont_know_to_where_is_asked_again_and_never_becomes_a_folder() {
    let said = "Claude, start a new project called recipes and add a readme.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = standby_world(&mock);
    let root = w.dir.join("Projects");
    folders(&root, &["lab", "personal"]);
    set_root(&w, &root);
    let standby = start_standby(&w);
    say_to(&w, &mock, said, 1);
    say_to(&w, &mock, "yes", 2);
    assert!(mock.spoken()[1].starts_with("Sorry, I didn't catch that. Where in Projects should recipes go:"), "{:?}", mock.spoken());
    say_to(&w, &mock, "I don't know", 3);
    assert!(mock.spoken()[2].starts_with("Sorry, I didn't catch that. Where in Projects"), "{:?}", mock.spoken());
    say_to(&w, &mock, "okay", 4);
    assert_eq!(mock.spoken()[3], "I didn't catch that, so I've dropped it.");
    let mut inside: Vec<String> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    inside.sort();
    assert_eq!(inside, ["lab", "personal"], "no folder was made from the answers");
    assert!(w.read("bg.args").is_empty());
    end(&w, standby);
}

const DOUBTFUL: &str = "Claude, a new project for the talk on friday.";

#[test]
fn a_doubtful_sentence_is_asked_about_and_a_no_sends_it_on_word_for_word() {
    // An open floor: the sentence becomes Claude's next prompt, as it would have.
    for no in ["no", "nej, det var till dig"] {
        let (mock, w) = listener(&[DOUBTFUL, no], "", true);
        let out = w.stop("🔊 Done.");
        assert_eq!(mock.spoken(), ["Done.", "Are you asking me to create a new project?"]);
        assert_eq!(out.code, 2, "{}", w.log());
        assert!(out.stderr.contains("a new project for the talk on friday."), "{}", out.stderr);
        assert!(!out.stderr.contains("till dig") && w.read("bg.args").is_empty() && !w.state("work.ask").exists());
        w.run(&["off"], "");
    }
    // While Claude works: a steer at its next step, as it would have been.
    let (mock, w) = listener(&[DOUBTFUL, "no"], "", true);
    let event = json!({ "session_id": SID, "hook_event_name": "PostToolUse", "cwd": "/work/proj", "tool_name": "Bash" });
    let out = finish(w.spawn(&["hook"], &event.to_string()), 30);
    assert_eq!(mock.spoken(), ["Are you asking me to create a new project?"]);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("\n\na new project for the talk on friday.\n\n"), "{}", out.stderr);
    w.run(&["off"], "");
}

#[test]
fn a_doubtful_sentence_with_no_answer_goes_on_and_with_a_yes_starts_the_project_flow() {
    let (mock, w) = listener(&[DOUBTFUL], "", false);
    let event = json!({ "session_id": SID, "hook_event_name": "Stop", "cwd": "/work/proj", "last_assistant_message": "🔊 Done.", "stop_hook_active": false });
    let child = w.spawn(&["hook"], &event.to_string());
    wait_for("the question", || mock.spoken().len() >= 2);
    // The wait is over: as if twenty seconds had gone by with nothing said.
    let path = w.state("work.ask");
    let mut asked: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    asked["at"] = json!(now() - 25_000);
    std::fs::write(&path, asked.to_string()).unwrap();
    let out = finish(child, 15);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("a new project for the talk on friday."), "{}", out.stderr);
    w.run(&["off"], "");

    let (mock, w) = listener(&[DOUBTFUL, "ja"], "", true);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Are you asking me to create a new project?", "What shall I call it? Talk?"], "the flow, with what was said kept");
    w.run(&["off"], "");
}

#[test]
fn words_that_are_no_answer_to_a_doubt_go_on_with_the_sentence_it_held() {
    let (mock, w) = listener(&[DOUBTFUL, "run the tests again please"], "", true);
    let out = w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Are you asking me to create a new project?"]);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("a new project for the talk on friday."), "the sentence held: {}", out.stderr);
    assert!(out.stderr.contains("run the tests again please"), "and the words heard after it: {}", out.stderr);
    assert!(w.read("bg.args").is_empty() && !w.state("work.ask").exists());
    w.run(&["off"], "");
}

/// A held sentence as a listener leaves it: asked `ago_ms` before now, by `sid`.
fn held_sentence(w: &World, sid: &str, ago_ms: u64) {
    let asked = json!({ "name": null, "place": null, "request": "a new project for the talk on friday.", "setup": true, "step": "doubt",
                        "at": now() - ago_ms, "lang": "en", "sid": sid, "said": DOUBTFUL, "rest": "a new project for the talk on friday." });
    std::fs::write(w.state("work.ask"), asked.to_string()).unwrap();
}

#[test]
fn a_held_sentence_is_never_sent_long_after_nor_taken_by_another_sessions_listener() {
    // Long after: the listener that held it went away. It is dropped, and swallows nothing.
    let (mock, w) = listener(&["Claude, run the tests again."], "", false);
    held_sentence(&w, SID, 120_000);
    let out = w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done."]);
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("run the tests again.") && !out.stderr.contains("talk on friday"), "{}", out.stderr);
    assert!(!w.state("work.ask").exists() && w.log().contains("was found long after: dropped"));
    w.run(&["off"], "");

    // Another session's: its own listener's to answer, and this one's words go on as usual.
    let (_mock, w) = listener(&["Claude, run the tests again."], "", false);
    held_sentence(&w, "99999999-0000-4000-8000-000000000009", 0);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("run the tests again.") && !out.stderr.contains("talk on friday"), "{}", out.stderr);
    assert!(w.state("work.ask").exists(), "left for the listener that asked");
    w.run(&["off"], "");
}

#[test]
fn a_passing_mention_of_a_new_project_is_not_asked_about() {
    let (mock, w) = listener(&["Claude, the new project is going well."], "", false);
    let out = w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done."]);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("the new project is going well."), "{}", out.stderr);
    w.run(&["off"], "");
}
