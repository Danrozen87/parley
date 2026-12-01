//! Work jobs: "Claude, in the shop project, add a dark mode toggle" for a project nobody has
//! open, and "Claude, start a new project called recipes and ..." (work.rs, jobs.rs).
//!
//! The stand-in `claude` writes down how `claude --bg` was started (its arguments, folder,
//! environment and stdin) and prints what the real one prints; `claude agents --json`
//! answers with `agents.json` in the world, which a test rewrites to move the session from
//! working to waiting to done; `claude stop` writes down its arguments. A stand-in
//! `osascript` writes down what would have opened a terminal. No real `claude` is started,
//! no window is opened, and no real project is touched.

mod common;
use common::*;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::Duration;

const SHORT: &str = "1a2b3c4d";
const SESSION: &str = "1a2b3c4d-0000-4000-8000-000000000001";
const REQUEST: &str = "add a dark mode toggle to the settings page.";
const ANSWER: &str = "🔊 The tests time out on the payment mock.";

/// The stand-in `claude`: a background session, Claude Code's list, `stop`, and a question
/// job (`-p --restricted`) that answers at once.
fn fake_claude(w: &World) {
    let result = json!({ "type": "result", "subtype": "success", "is_error": false, "result": ANSWER, "session_id": "q-1" }).to_string();
    w.fake(
        "claude",
        &format!(
            "when agents => printfile $T/agents.json
when agents => exit 0
when --bg => args >> $T/bg.args
when --bg => cwd >> $T/bg.cwd
when --bg => env CLAUDE >> $T/bg.env
when --bg => stdin > $T/bg.stdin
when --bg => print backgrounded · {SHORT} · voice job
when --bg => print   claude attach {SHORT}    open in this terminal
when --bg => exit 0
when stop => args >> $T/stop.args
when stop => exit 0
when -p --restricted => args >> $T/job.args
when -p --restricted => stdin drop
when -p --restricted => print {result}
when -p --restricted => exit 0
exit 1"
        ),
    );
}

/// Claude Code's list, with the work job's session in `state` (and `status`, `waitingFor`).
fn agents(w: &World, cwd: &Path, state: &str, status: &str, waiting_for: Option<&str>) {
    let mut a = json!({ "id": SHORT, "sessionId": SESSION, "kind": "background", "name": "voice job", "cwd": cwd.display().to_string(), "state": state, "status": status });
    if let Some(why) = waiting_for {
        a["waitingFor"] = json!(why);
    }
    std::fs::write(w.dir.join("agents.json"), json!([a]).to_string()).unwrap();
}

/// Claude Code's list of projects in the world's home: each folder, and whether it is trusted.
fn known(w: &World, projects: &[(&Path, bool)]) {
    let map: serde_json::Map<String, serde_json::Value> =
        projects.iter().map(|(p, trusted)| (p.display().to_string(), json!({ "hasTrustDialogAccepted": trusted, "lastStartTime": 10 }))).collect();
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": map }).to_string()).unwrap();
}

fn job_files(w: &World) -> Vec<PathBuf> {
    std::fs::read_dir(w.state("")).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".job")).collect()
}

fn job(w: &World) -> serde_json::Value {
    job_files(w).first().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn wait_long(what: &str, mut ready: impl FnMut() -> bool) {
    let began = std::time::Instant::now();
    while !ready() {
        assert!(began.elapsed() < slow(Duration::from_secs(25)), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// A session's own listener hears one sentence after Claude's reply: the world, ready.
fn listener_world(mock: &Mock, config: &str) -> World {
    let w = World::new(Some(mock), &format!("heartbeat = off\njobs = on\n{config}"), &one_utterance());
    fake_claude(&w);
    w.turn_on(SID);
    w
}

/// `projects_dir` set to a folder in the world, made here: parley never makes it from speech.
fn projects_dir(w: &World) -> PathBuf {
    let place = w.dir.join("projects");
    std::fs::create_dir_all(&place).unwrap();
    std::fs::write(w.dir.join("config"), format!("{}\nprojects_dir = {}\n", w.read("config"), place.display())).unwrap();
    place
}

/// A job record as `parley work` leaves it once its session is known: for open and stop.
fn work_job(w: &World, id: &str, name: &str, cwd: &Path, short: &str, state: &str) {
    let record = json!({ "id": id, "kind": "work", "name": name, "cwd": cwd.display().to_string(), "started": now(), "state": state, "short": short,
                         "record": id });
    std::fs::write(w.state(&format!("{id}.job")), record.to_string()).unwrap();
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

// ───────────────────────── through the standby ─────────────────────────

fn hears(w: &World, words: &str) {
    std::fs::write(w.dir.join("whisper.say"), format!("{words}\n")).unwrap();
}

fn speak(w: &World, words: &str) {
    hears(w, words);
    std::fs::write(w.dir.join("mic.raw"), audio(&[Quiet(400), Talk(900), Quiet(1500)])).unwrap();
}

fn standby_world(mock: &Mock, config: &str) -> World {
    let w = World::new(Some(mock), &format!("standby = on\njobs = on\n{config}"), &[]);
    w.fake("whisper-cli", "args >> $T/whisper.args\nwrite {after:-of}.json {\"result\":{\"language\":\"en\"}}\nprintfile $T/whisper.say");
    std::fs::write(w.dir.join("model.bin"), "x").unwrap();
    std::fs::write(w.dir.join("config"), format!("{}\nwhisper_model = {}\n", w.read("config"), w.dir.join("model.bin").display())).unwrap();
    fake_claude(&w);
    let until = now() + 600_000;
    std::fs::write(w.state(&format!("{SID}.offvoice")), format!("{until}\n/work/parley")).unwrap();
    w
}

fn start_standby(w: &World) -> Child {
    let child = w.spawn(&["standby"], "{\"why\":\"a test\"}");
    wait_for("the standby to listen", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.ends_with(" standby")));
    child
}

#[test]
fn a_request_for_work_starts_a_background_session_that_says_when_it_waits_and_when_it_is_done() {
    let said = format!("Claude, in the shop project, {REQUEST}");
    let mock = Mock::start(vec![pcm(100)], vec![h(&said), h("Claude, what's running?"), h("Claude, stop the shop job.")]);
    let w = standby_world(&mock, "work_jobs = on").set("CLAUDECODE", "1").set("CLAUDE_CODE_SESSION_ID", SID);
    let shop = w.project("shop");
    known(&w, &[(&shop, true)]);
    let mut standby = start_standby(&w);
    speak(&w, &said);
    wait_for("the receipt", || !mock.spoken().is_empty());
    assert_eq!(mock.spoken(), ["Started work in Shop."], "said at once, naming the project");

    // A background session in the project's folder, with the request on stdin, in
    // acceptEdits mode, and nothing that bypasses a permission.
    wait_for("the session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.cwd").trim(), World::plain(&shop));
    assert_eq!(w.read("bg.stdin"), format!("{REQUEST}\n"));
    let args = w.read("bg.args");
    for flag in ["--bg", "--permission-mode acceptEdits", "--append-system-prompt You were started by voice"] {
        assert!(args.contains(flag), "{flag} missing in: {args}");
    }
    for never in ["bypass", "skip-permissions", "dangerously", "dontAsk", "--restricted", "-p ", "dark mode", "--allowedTools"] {
        assert!(!args.contains(never), "{never} in: {args}");
    }
    assert_eq!(w.read("bg.env"), "", "not started as a child of any session");
    assert!(w.read("job.args").is_empty(), "no read-only question was started");

    // At work: "what's running?" names it as a job.
    agents(&w, &shop, "working", "busy", None);
    wait_long("the session's id", || job(&w)["short"] == SHORT && job(&w)["session"] == SESSION);
    std::thread::sleep(Duration::from_millis(600));
    speak(&w, "Claude, what's running?");
    wait_for("the fleet answer", || mock.spoken().len() >= 2);
    assert_eq!(mock.spoken()[1], "Parley is asleep. Shop is working on your job.");

    // It needs a permission: said once, and nothing is answered for the user.
    agents(&w, &shop, "blocked", "waiting", Some("permission prompt"));
    wait_long("the waiting line", || mock.spoken().len() >= 3);
    assert_eq!(mock.spoken()[2], "Shop is waiting for your go-ahead.");
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(mock.spoken().len(), 3, "said once: {:?}", mock.spoken());

    // The user said yes in the session; it works on and is done. Its last line is said.
    agents(&w, &shop, "working", "busy", None);
    let transcript = w.dir.join(".claude/projects/-work-shop");
    std::fs::create_dir_all(&transcript).unwrap();
    let last = json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "I added the toggle.\n\n🔊 Added a dark mode switch to the settings page." }] } });
    std::fs::write(transcript.join(format!("{SESSION}.jsonl")), format!("{last}\n")).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    agents(&w, &shop, "done", "idle", None);
    wait_long("the done line", || mock.spoken().len() >= 4);
    assert_eq!(mock.spoken()[3], "Shop is done: Added a dark mode switch to the settings page.");
    wait_long("the job to be heard", || job(&w)["heard"] == true);
    let record = std::fs::read_to_string(w.state("").join(format!("{}.record", job(&w)["id"].as_str().unwrap()))).unwrap();
    assert!(record.contains(&format!("in the shop project, {REQUEST}")) && record.contains("I added the toggle."), "{record}");

    // Stopped by voice: `claude stop` with its id.
    std::thread::sleep(Duration::from_millis(600));
    speak(&w, "Claude, stop the shop job.");
    wait_for("the stop", || mock.spoken().len() >= 5);
    assert_eq!(mock.spoken()[4], "Stopped the job in Shop.");
    assert_eq!(w.read("stop.args").trim(), format!("stop {SHORT}"));
    assert_eq!(job(&w)["state"], "stopped");

    // Neither the words, the project nor what it did is in the log.
    let log = w.log();
    assert!(log.contains("a work job was started") && log.contains("is done after"), "{log}");
    for never in ["dark mode", "settings", "Shop", "shop"] {
        assert!(!log.contains(never), "{never} in the log: {log}");
    }
    w.run(&["off"], "");
    assert!(exited_within(&mut standby, 5).is_some(), "the standby ends with a typed off for all: {}", w.log());
}

// ───────────────────────── through a session's listener ─────────────────────────

#[test]
fn with_work_jobs_off_nothing_starts_and_with_them_on_a_question_still_only_looks() {
    let said = format!("Claude, in the shop project, {REQUEST}");
    let mock = Mock::start(vec![pcm(100)], vec![h(&said)]);
    let w = listener_world(&mock, "");
    let shop = w.project("shop");
    known(&w, &[(&shop, true)]);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "nothing for this session: {} {}", out.stderr, w.log());
    assert_eq!(mock.spoken(), ["Done.", "In Shop I can only look and report for now, not change anything."]);
    assert!(w.read("bg.args").is_empty() && w.read("job.args").is_empty() && job_files(&w).is_empty(), "nothing was started");
    w.run(&["off"], "");

    let asked = "Claude, in the shop project, why do the settings tests fail?";
    let mock = Mock::start(vec![pcm(100)], vec![h(asked)]);
    let w = listener_world(&mock, "work_jobs = on");
    let shop = w.project("shop");
    known(&w, &[(&shop, true)]);
    w.stop("🔊 Done.");
    wait_long("the answer", || mock.spoken().len() >= 3);
    assert_eq!(mock.spoken(), ["Done.", "Looking into it in Shop.", "Shop: The tests time out on the payment mock."]);
    assert!(w.read("job.args").starts_with("-p --restricted"), "the read-only way: {}", w.read("job.args"));
    assert!(w.read("bg.args").is_empty(), "no background session for a question");
    w.run(&["off"], "");
}

#[test]
fn a_new_project_is_made_only_in_projects_dir_and_the_work_starts_there() {
    let said = "Claude, start a new project called recipes and set up a small web app for my recipes.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = listener_world(&mock, "work_jobs = on");
    let place = projects_dir(&w);
    known(&w, &[]);
    w.stop("🔊 Done.");
    wait_for("the receipt", || mock.spoken().len() >= 2);
    assert_eq!(mock.spoken(), ["Done.", "Made the Recipes project and started work there."]);
    let made = std::fs::canonicalize(place.join("recipes")).unwrap();
    let inside: Vec<_> = std::fs::read_dir(&place).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(inside, ["recipes"], "one folder, in projects_dir");
    wait_for("the session", || !w.read("bg.stdin").is_empty());
    assert_eq!(w.read("bg.cwd").trim(), World::plain(&made));
    assert_eq!(w.read("bg.stdin"), "set up a small web app for my recipes.\n");
    assert!(w.read("bg.args").contains("made a moment ago"), "{}", w.read("bg.args"));
    // As parley writes it: the folder as a process started there sees it (`World::plain`).
    assert!(std::fs::read_to_string(w.state("jobs.made")).unwrap().contains(&World::plain(&made)));
    // Done at once, with no last words to read.
    agents(&w, &made, "working", "busy", None);
    wait_long("the session's id", || job(&w)["session"] == SESSION);
    agents(&w, &made, "done", "idle", None);
    wait_long("the done line", || mock.spoken().len() >= 3);
    assert_eq!(mock.spoken()[2], "Recipes is done.");
    w.run(&["off"], "");
}

#[test]
fn with_work_jobs_off_a_new_project_sentence_goes_to_the_session_as_before() {
    let said = "Claude, start a new project called recipes and set up a small web app.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = listener_world(&mock, "");
    projects_dir(&w);
    known(&w, &[]);
    let out = w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done."], "nothing said back");
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("start a new project called recipes and set up a small web app."), "{}", out.stderr);
    assert!(w.read("bg.args").is_empty() && job_files(&w).is_empty() && !w.state("work.ask").exists());
    w.run(&["off"], "");
}

#[test]
fn a_folder_put_where_parley_made_one_needs_claude_codes_trust() {
    let made = "Claude, start a new project called recipes.";
    let asked = "Claude, in the recipes project, add a readme.";
    let mock = Mock::start(vec![pcm(100)], vec![h(made), h(asked)]);
    let w = listener_world(&mock, "work_jobs = on");
    let place = projects_dir(&w);
    known(&w, &[]);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Made the Recipes project. Tell me what to do there."]);
    // Another folder in its place: the one parley made moved aside, a new one made there.
    let recipes = place.join("recipes");
    std::fs::rename(&recipes, place.join("recipes-old")).unwrap();
    std::fs::create_dir(&recipes).unwrap();
    let recipes = std::fs::canonicalize(&recipes).unwrap();
    known(&w, &[(&recipes, false)]);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken().last().unwrap(), "I can't work in Recipes yet: open it once in Claude Code, then ask again.", "{:?}", mock.spoken());
    assert!(w.read("bg.args").is_empty() && job_files(&w).is_empty(), "nothing was started");
    w.run(&["off"], "");
}

#[test]
fn a_new_project_needs_projects_dir_and_never_takes_over_a_folder_that_is_there() {
    let said = "Claude, start a new project called shop and add a readme.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = listener_world(&mock, "work_jobs = on");
    known(&w, &[]);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Where do you keep your projects?"], "asked, never guessed");
    assert!(w.read("bg.args").is_empty() && job_files(&w).is_empty());
    w.run(&["off"], "");

    // A folder by that name is already there, and Claude Code has never trusted it.
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = listener_world(&mock, "work_jobs = on");
    let place = projects_dir(&w);
    std::fs::create_dir_all(place.join("shop")).unwrap();
    std::fs::write(place.join("shop/notes.txt"), "mine").unwrap();
    known(&w, &[]);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "I can't work in Shop yet: open it once in Claude Code, then ask again."]);
    assert_eq!(std::fs::read_to_string(place.join("shop/notes.txt")).unwrap(), "mine", "untouched");
    assert_eq!(std::fs::read_dir(place.join("shop")).unwrap().count(), 1);
    assert!(w.read("bg.args").is_empty() && job_files(&w).is_empty() && !w.state("jobs.made").exists());
    w.run(&["off"], "");
}

#[test]
fn an_existing_folder_claude_code_does_not_trust_gets_no_work() {
    let said = "Claude, in the drafts project, fix the typos in the readme.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = listener_world(&mock, "work_jobs = on");
    let drafts = w.project("drafts");
    known(&w, &[(&drafts, false)]);
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "I can't work in Drafts yet: open it once in Claude Code, then ask again."]);
    assert!(w.read("bg.args").is_empty() && job_files(&w).is_empty());
    w.run(&["off"], "");
}

#[test]
fn open_shows_the_jobs_session_in_a_terminal_where_the_platform_can() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, open the shop project.")]);
    let w = listener_world(&mock, "work_jobs = on").set("TERM_PROGRAM", "iTerm.app");
    let shop = w.project("shop");
    w.fake("osascript", "args >> $T/osa.args\nexit 0");
    work_job(&w, "work-0001", "shop", &shop, SHORT, "working");
    agents(&w, &shop, "working", "busy", None);
    w.stop("🔊 Done.");
    let osa = w.read("osa.args");
    if cfg!(target_os = "macos") {
        assert_eq!(mock.spoken(), ["Done.", "Opening Shop."]);
        assert!(osa.contains("tell application \"iTerm\"") && osa.trim_end().ends_with(&format!("attach {SHORT}")), "{osa}");
        assert!(osa.contains(&World::plain(&w.dir.join("bin/claude"))) || osa.contains("bin/claude"), "{osa}");
    } else {
        assert_eq!(mock.spoken(), ["Done.", "I can only open a job in a terminal on a Mac for now."]);
        assert!(osa.is_empty());
    }
    assert!(w.read("bg.args").is_empty() && w.read("stop.args").is_empty());
    w.run(&["off"], "");

    // Terminal.app when the setting says so.
    if cfg!(target_os = "macos") {
        let mock = Mock::start(vec![pcm(100)], vec![h("Claude, show me shop.")]);
        let w = listener_world(&mock, "work_jobs = on\nterminal = terminal").set("TERM_PROGRAM", "iTerm.app");
        let shop = w.project("shop");
        w.fake("osascript", "args >> $T/osa.args\nexit 0");
        work_job(&w, "work-0001", "shop", &shop, SHORT, "done");
        w.stop("🔊 Done.");
        assert_eq!(mock.spoken(), ["Done.", "Opening Shop."]);
        assert!(w.read("osa.args").contains("tell application \"Terminal\""), "{}", w.read("osa.args"));
        w.run(&["off"], "");
    }
}

#[test]
fn stop_stops_the_job_it_names_and_no_other() {
    let mock = Mock::start(vec![pcm(100)], vec![h("Claude, stop the recipes job.")]);
    let w = listener_world(&mock, "work_jobs = on");
    let (shop, recipes) = (w.project("shop"), w.project("recipes"));
    work_job(&w, "work-0001", "shop", &shop, SHORT, "working");
    work_job(&w, "work-0002", "recipes", &recipes, "5e6f7a8b", "working");
    std::fs::write(w.dir.join("agents.json"), "[]").unwrap();
    w.stop("🔊 Done.");
    assert_eq!(mock.spoken(), ["Done.", "Stopped the job in Recipes."]);
    assert_eq!(w.read("stop.args").trim(), "stop 5e6f7a8b");
    let state =
        |id: &str| serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(w.state(&format!("{id}.job"))).unwrap()).unwrap()["state"].clone();
    assert_eq!((state("work-0001"), state("work-0002")), (json!("working"), json!("stopped")));
    w.run(&["off"], "");
}

#[test]
fn a_work_jobs_own_first_prompt_never_takes_the_front_from_the_users_session() {
    let w = World::new(None, "jobs = on\nwork_jobs = on", &[]);
    let shop = w.project("shop");
    work_job(&w, "work-0001", "shop", &shop, SHORT, "working");
    std::fs::write(w.state("front"), SID).unwrap();
    let prompt = |sid: &str| {
        w.hook(json!({ "session_id": sid, "hook_event_name": "UserPromptSubmit", "prompt": "add a toggle", "cwd": shop.display().to_string() }));
    };
    prompt(SESSION);
    assert_eq!(std::fs::read_to_string(w.state("front")).unwrap(), SID, "the background session's first prompt is parley's");
    prompt("99999999-0000-4000-8000-000000000009");
    assert_eq!(std::fs::read_to_string(w.state("front")).unwrap(), "99999999-0000-4000-8000-000000000009", "another session's prompt is the user's");
}
