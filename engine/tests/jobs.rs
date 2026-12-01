//! Question jobs: "Claude, in the shop repo, ..." for a project nobody has open (jobs.rs).
//!
//! The projects come from a `.claude.json` in the world's home, as Claude Code keeps it. The
//! job is the stand-in `claude`, which writes down its arguments, the folder it was started
//! in, its environment and what it was asked on stdin, and answers the way `claude -p`
//! streams an answer. No real `claude` is ever started, and no real project is touched.

mod common;
use common::*;
use serde_json::json;
use std::path::PathBuf;
use std::process::Child;
use std::time::Duration;

const REQUEST: &str = "check why the tests failed and tell me.";
const ANSWER: &str =
    "The tests failed because the payment mock timed out after the Node upgrade.\n\n🔊 The test run timed out on the payment mock; the code itself is fine.";

/// A world with the standby on, a local recogniser that hears `whisper.say`, one session
/// asleep in /work/parley, and Claude Code's list of projects in the home folder.
fn jobs_world(mock: &Mock, config: &str, job_secs: f64) -> (World, Projects) {
    let w = World::new(Some(mock), &format!("standby = on\n{config}"), &[]);
    w.fake("whisper-cli", "args >> $T/whisper.args\nwrite {after:-of}.json {\"result\":{\"language\":\"en\"}}\nprintfile $T/whisper.say");
    std::fs::write(w.dir.join("model.bin"), "x").unwrap();
    std::fs::write(w.dir.join("config"), format!("{}\nwhisper_model = {}\n", w.read("config"), w.dir.join("model.bin").display())).unwrap();
    fake_job(&w, job_secs, "");
    let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() + 600_000;
    std::fs::write(w.state(&format!("{SID}.offvoice")), format!("{until}\n/work/parley")).unwrap();
    let p = Projects { shop: w.project("shop"), drafts: w.project("drafts"), lab_notes: w.project("lab/notes"), home_notes: w.project("home/notes") };
    let list = json!({ "numStartups": 12, "projects": {
        p.shop.display().to_string(): { "hasTrustDialogAccepted": true, "lastStartTime": 40, "allowedTools": [] },
        p.drafts.display().to_string(): { "hasTrustDialogAccepted": false, "lastStartTime": 30 },
        p.lab_notes.display().to_string(): { "hasTrustDialogAccepted": true, "lastStartTime": 20 },
        p.home_notes.display().to_string(): { "hasTrustDialogAccepted": true, "lastStartTime": 10 },
        "/nowhere/gone": { "hasTrustDialogAccepted": true },
    }});
    std::fs::write(w.dir.join(".claude.json"), list.to_string()).unwrap();
    (w, p)
}

struct Projects {
    shop: PathBuf,
    drafts: PathBuf,
    lab_notes: PathBuf,
    home_notes: PathBuf,
}

/// The stand-in `claude`: a job (its arguments begin `-p --restricted`) writes down what it
/// was given and answers after `secs`; `lane` adds the lines of a warm lane (lane.rs).
/// `claude agents` has nothing to say.
fn fake_job(w: &World, secs: f64, lane: &str) {
    let result = json!({ "type": "result", "subtype": "success", "is_error": false, "result": ANSWER, "session_id": "job-session-1" }).to_string();
    w.fake(
        "claude",
        &format!(
            "when agents => exit 1
when -p --restricted => args >> $T/job.args
when -p --restricted => cwd >> $T/job.cwd
when -p --restricted => env CLAUDE >> $T/job.env
when -p --restricted => stdin > $T/job.stdin
when -p --restricted => print {{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"job-session-1\"}}
when -p --restricted => sleep {secs}
when -p --restricted => print {result}
when -p --restricted => exit 0
{lane}"
        ),
    );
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
    let child = w.spawn(&["standby"], "{\"why\":\"a test\"}");
    wait_for("the standby to listen", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.ends_with(" standby")));
    child
}

/// A moment for the standby to finish the recording it heard last, before the next one.
fn listening_again() {
    std::thread::sleep(Duration::from_millis(600));
}

fn end_all(w: &World, standby: &mut Child) {
    w.run(&["off"], "");
    assert!(exited_within(standby, 5).is_some(), "the standby ends with a typed off for all: {}", w.log());
}

fn job_files(w: &World, suffix: &str) -> Vec<PathBuf> {
    std::fs::read_dir(w.state("")).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(suffix)).collect()
}

fn wait_long(what: &str, mut ready: impl FnMut() -> bool) {
    let began = std::time::Instant::now();
    while !ready() {
        assert!(began.elapsed() < slow(Duration::from_secs(25)), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn a_question_for_a_project_nobody_has_open_is_looked_into_read_only_and_its_answer_said_once() {
    let said = format!("Claude, in the shop repo, {REQUEST}");
    let mock = Mock::start(vec![pcm(100)], vec![h(&said), h("Claude, what's running?"), h("Claude, in the lab notes project, what's on the todo list?")]);
    let (w, p) = jobs_world(&mock, "", 6.0);
    // Started from inside a Claude Code session: none of its variables may reach the job.
    let w = w.set("CLAUDECODE", "1").set("CLAUDE_CODE_SESSION_ID", SID);
    let mut standby = start_standby(&w);
    speak(&w, &said);
    wait_for("the receipt", || !mock.spoken().is_empty());
    assert_eq!(mock.spoken(), ["Looking into it in Shop."], "said at once, naming the project");

    // Started in the project's own folder, able only to read, with the request on stdin.
    wait_for("the job", || !w.read("job.stdin").is_empty());
    assert_eq!(w.read("job.cwd").trim(), World::plain(&p.shop));
    assert_eq!(w.read("job.stdin"), format!("{REQUEST}\n"));
    let args = w.read("job.args");
    for flag in [
        "-p --restricted",
        "--permission-mode dontAsk",
        "--permission-prompts none",
        "--tools Read,Grep,Glob",
        "--disallowedTools Bash,Edit,Write,NotebookEdit",
        "--strict-mcp-config",
        "--append-system-prompt You were started by voice",
        "--output-format stream-json",
    ] {
        assert!(args.contains(flag), "{flag} missing in: {args}");
    }
    for never in ["bypass", "skip-permissions", "acceptEdits", "auto", "--bg", "--worktree", "Bash(", "--allowedTools", "tests failed", "--resume"] {
        assert!(!args.contains(never), "{never} in: {args}");
    }
    assert_eq!(w.read("job.env"), "", "not started as a child of any session");

    // While it works, "what's running?" names it; a second question waits its turn.
    listening_again();
    speak(&w, "Claude, what's running?");
    wait_for("the fleet answer", || mock.spoken().len() >= 2);
    assert_eq!(mock.spoken()[1], "Parley is asleep. Shop is looking into your question.");
    listening_again();
    speak(&w, "Claude, in the lab notes project, what's on the todo list?");
    wait_for("the second answer", || mock.spoken().len() >= 3);
    assert_eq!(mock.spoken()[2], "I'm still looking into Shop: one question at a time.");

    // Its answer, once, named after the project, and kept.
    wait_long("the answer", || mock.spoken().len() >= 4);
    assert_eq!(mock.spoken()[3], "Shop: The test run timed out on the payment mock; the code itself is fine.");
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(mock.spoken().len(), 4, "said once: {:?}", mock.spoken());
    assert_eq!(w.read("job.args").lines().count(), 1, "one job at a time");
    let records = job_files(&w, ".record");
    assert_eq!(records.len(), 1, "heard by the standby: the job keeps its own record");
    let record = std::fs::read_to_string(&records[0]).unwrap();
    assert!(record.contains(&format!("\"text\":\"in the shop repo, {REQUEST}\"")) && record.contains("\"route\":\"job\""), "{record}");
    assert!(record.contains("\"role\":\"assistant\",\"via\":\"job\"") && record.contains("payment mock timed out after the Node upgrade"), "{record}");
    assert!(record.contains("\"job_session\":\"job-session-1\"") && record.contains("Shop: The test run timed out"), "{record}");
    wait_for("the job to be heard", || w.log().contains("its answer was said"));
    let job = std::fs::read_to_string(&job_files(&w, ".job")[0]).unwrap();
    assert!(job.contains("\"state\":\"done\"") && job.contains("\"heard\":true"), "{job}");

    // Nothing of the words, the project or the answer is in the log, and the words are
    // nowhere in parley's state but the record.
    for file in std::fs::read_dir(w.state("")).unwrap().flatten().map(|e| e.path()).filter(|p| !p.to_string_lossy().ends_with(".record")) {
        assert!(!std::fs::read(&file).is_ok_and(|b| find(&b, b"tests failed").is_some()), "the words are in {}", file.display());
    }
    let log = w.log();
    assert!(log.contains("a question job was started") && log.contains("answered in"), "{log}");
    for never in ["tests failed", "todo", "payment", "Shop", "shop"] {
        assert!(!log.contains(never), "{never} in the log: {log}");
    }
    end_all(&w, &mut standby);
}

#[test]
fn a_name_nobody_knows_or_trusts_or_that_two_folders_share_is_asked_back_never_guessed() {
    let mock = Mock::start(
        vec![pcm(100)],
        vec![
            h("Claude, in the recipes repo, what database does it use?"),
            h("Claude, in the drafts repo, what's in the readme?"),
            h("Claude, in the notes repo, what's on the todo list?"),
        ],
    );
    let (w, p) = jobs_world(&mock, "", 0.2);
    let mut standby = start_standby(&w);
    speak(&w, "Claude, in the recipes repo, what database does it use?");
    wait_for("the first answer", || !mock.spoken().is_empty());
    assert_eq!(mock.spoken(), ["I don't know a project called recipes here."]);
    listening_again();
    speak(&w, "Claude, in the drafts repo, what's in the readme?");
    wait_for("the second answer", || mock.spoken().len() >= 2);
    assert_eq!(mock.spoken()[1], "I can't look in Drafts yet: open it once in Claude Code, then ask again.");
    listening_again();
    speak(&w, "Claude, in the notes repo, what's on the todo list?");
    wait_for("the question back", || mock.spoken().len() >= 3);
    assert_eq!(mock.spoken()[2], "Lab notes or home notes?", "the one used last first");
    assert!(w.read("job.args").is_empty(), "nothing was started on a guess");

    // The answer needs no name, and starts the question that was asked.
    listening_again();
    speak(&w, "the home one");
    wait_for("the receipt", || mock.spoken().len() >= 4);
    assert_eq!(mock.spoken()[3], "Looking into it in Home notes.");
    wait_for("the job", || !w.read("job.stdin").is_empty());
    assert_eq!(w.read("job.cwd").trim(), World::plain(&p.home_notes));
    assert_eq!(w.read("job.stdin"), "what's on the todo list?\n");
    assert!(!w.read("job.cwd").contains(&World::plain(&p.drafts)) && !w.read("job.cwd").contains(&World::plain(&p.lab_notes)));
    wait_long("its answer", || mock.spoken().len() >= 5);

    // Without a question asked, words without the name are dropped as before.
    listening_again();
    speak(&w, "the lab one");
    wait_for("the drop", || w.log().contains("standby: dropped (3 words)"));
    assert_eq!(mock.spoken().len(), 5);
    end_all(&w, &mut standby);
}

#[test]
fn a_request_to_change_something_there_is_declined_in_words_and_nothing_is_started() {
    let said = "Claude, in the shop repo, fix the lint errors and push.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = World::new(Some(&mock), "heartbeat = off", &audio(&[Quiet(2000), Talk(1200), Quiet(2500)])).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    let shop = w.project("shop");
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": { shop.display().to_string(): { "hasTrustDialogAccepted": true } } }).to_string()).unwrap();
    let decline = "In shop I can only look and report for now, not change anything.";
    fake_job(
        &w,
        0.1,
        &format!("args >> $T/lane.args\nanswer ignore\ncase <start> => 0 work | shop | fix the lint errors and push | {decline}\nserve $T/lane.stdin"),
    );
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 0, "nothing for this session: {} {}", out.stderr, w.log());
    assert_eq!(mock.spoken(), ["Done.", decline], "said plainly, in the lane's words");
    assert!(w.read("job.args").is_empty() && job_files(&w, ".job").is_empty(), "nothing was started");
    // The lane was given the projects and the sentence, on stdin; the record keeps both sides.
    let asked = w.read("lane.stdin");
    assert!(
        asked.contains("<projects>\\nshop\\n</projects>") && asked.contains("<start>\\nin the shop repo, fix the lint errors and push.\\n</start>"),
        "{asked}"
    );
    assert!(!w.read("lane.args").contains("lint"), "never on a command line");
    let record = w.read(&format!("state/{SID}.record"));
    assert!(record.contains(&format!("\"text\":\"{said}\"")) && record.contains("\"route\":\"job\"") && record.contains(decline), "{record}");
    assert!(!w.log().contains("lint") && w.log().contains("only looking is possible"), "{}", w.log());
    w.run(&["off"], "");
}

#[test]
fn with_work_jobs_off_the_lanes_reading_of_a_new_project_leaves_the_words_to_the_session() {
    let said = "Claude, set up a fresh repo for my recipes.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = World::new(Some(&mock), "heartbeat = off", &audio(&[Quiet(2000), Talk(1200), Quiet(2500)])).unset("PARLEY_FAST").set("PARLEY_WAKE", "smart");
    let shop = w.project("shop");
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": { shop.display().to_string(): { "hasTrustDialogAccepted": true } } }).to_string()).unwrap();
    fake_job(&w, 0.1, "args >> $T/lane.args\nanswer ignore\ncase <start> => 0 new | recipes | | Making the recipes project.\nserve $T/lane.stdin");
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert!(w.read("lane.stdin").contains("<changes>\\nnot allowed\\n</changes>"), "the lane was asked: {}", w.read("lane.stdin"));
    assert_eq!(mock.spoken(), ["Done."], "nothing said back");
    assert_eq!(out.code, 2, "{}", w.log());
    assert!(out.stderr.contains("set up a fresh repo for my recipes."), "{}", out.stderr);
    assert!(job_files(&w, ".job").is_empty() && !w.state("work.ask").exists());
    w.run(&["off"], "");
}

#[test]
fn with_jobs_off_a_projects_name_is_just_words_for_the_session_in_front() {
    let said = format!("Claude, in the shop repo, {REQUEST}");
    let mock = Mock::start(vec![pcm(100)], vec![h(&said)]);
    let (w, _) = jobs_world(&mock, "jobs = off", 0.1);
    // A strip for the sleeping session, that takes what is left in its inbox.
    let (inbox, taken, sign) = (w.state(&format!("{SID}.inbox")), w.state(&format!("{SID}.taken")), w.state(&format!("{SID}.strip")));
    let strip = std::thread::spawn(move || {
        for _ in 0..800 {
            let _ = touch(&sign);
            if let Some((id, said)) = std::fs::read_to_string(&inbox).ok().and_then(|t| t.split_once('\n').map(|(a, b)| (a.to_string(), b.to_string()))) {
                std::fs::write(&taken, &id).unwrap();
                return said.trim().to_string();
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        String::new()
    });
    let mut standby = start_standby(&w);
    speak(&w, &said);
    assert_eq!(strip.join().unwrap(), format!("in the shop repo, {REQUEST}"), "the session in front got it, as before");
    std::thread::sleep(Duration::from_millis(500));
    assert!(w.read("job.args").is_empty() && job_files(&w, ".job").is_empty(), "nothing was started");
    assert!(!mock.spoken().iter().any(|s| s.contains("Looking into")), "{:?}", mock.spoken());
    end_all(&w, &mut standby);
}

#[test]
fn asked_in_a_sessions_own_listener_the_job_is_kept_in_that_sessions_record() {
    let said = format!("Claude, in the shop repo, {REQUEST}");
    let mock = Mock::start(vec![pcm(100)], vec![h(&said)]);
    let w = World::new(Some(&mock), "heartbeat = off", &one_utterance());
    let shop = w.project("shop");
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": { shop.display().to_string(): { "hasTrustDialogAccepted": true } } }).to_string()).unwrap();
    fake_job(&w, 0.2, "");
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!((out.code, out.stderr.as_str()), (0, ""), "nothing for this session: {}", w.log());
    wait_long("the answer", || mock.spoken().len() >= 3);
    assert_eq!(mock.spoken(), ["Done.", "Looking into it in Shop.", "Shop: The test run timed out on the payment mock; the code itself is fine."]);
    assert_eq!(w.read("job.cwd").trim(), World::plain(&shop));
    let record = w.read(&format!("state/{SID}.record"));
    for kept in [
        format!("\"text\":\"{said}\",\"route\":\"job\""),
        "\"kind\":\"job started\"".to_string(),
        "\"role\":\"assistant\",\"via\":\"job\"".to_string(),
        "payment mock timed out after the Node upgrade".to_string(),
    ] {
        assert!(record.contains(&kept), "{kept} not in {record}");
    }
    assert_eq!(job_files(&w, ".record").len(), 1, "no record of its own: the session's holds it");
    w.run(&["off"], "");
}

#[test]
fn a_place_said_without_the_word_project_or_repo_is_for_the_session_that_heard_it() {
    // "docs" is also a project nobody has open; said without "project" or "repo", it is the
    // open session's, by rule alone (wake = work: no lane to ask).
    let said = "Claude, in the docs, fix the typo in the install guide.";
    let mock = Mock::start(vec![pcm(100)], vec![h(said)]);
    let w = World::new(Some(&mock), "heartbeat = off", &one_utterance()).set("PARLEY_WAKE", "work");
    let docs = w.project("docs");
    std::fs::write(w.dir.join(".claude.json"), json!({ "projects": { docs.display().to_string(): { "hasTrustDialogAccepted": true } } }).to_string()).unwrap();
    fake_job(&w, 0.1, "");
    w.turn_on(SID);
    let out = w.stop("🔊 Done.");
    assert_eq!(out.code, 2, "the session got it: {} {}", out.stderr, w.log());
    assert!(out.stderr.contains("fix the typo in the install guide"), "{}", out.stderr);
    assert!(w.read("job.args").is_empty() && job_files(&w, ".job").is_empty(), "nothing was started");
    assert_eq!(mock.spoken(), ["Done."]);
    w.run(&["off"], "");
}
