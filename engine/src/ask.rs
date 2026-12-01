//! Claude Code's own prompts, answered by voice.
//!
//! Three things stop a hands-free session: a permission dialog, a plan waiting for a yes,
//! and a picker. Each has a hook that may answer in the user's place (docs/spike-2.0.md):
//!
//!   PermissionRequest   a permission dialog or a plan. Parley says what Claude wants,
//!                       listens, and answers allow or deny. The dialog stays on screen
//!                       meanwhile, a key still answers it, and with no spoken answer the
//!                       hook says nothing and the dialog is all there is.
//!   PreToolUse          for AskUserQuestion: the question and its options are read out
//!                       and the answer is handed back as the picker's own.
//!
//! "Yes" and "no" are whole utterances. Anything longer is the user telling Claude what to
//! do instead: the call is refused and Claude is given their words.

use crate::cfg::{log, t, Cfg, Msg, LANGS};
use crate::hooks::Session;
use crate::listen::Floor;
use crate::route::{self, Answer};
use crate::{live, text};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The flag that says a prompt is being asked aloud, and which.
const OPEN: &str = "prompt";

/// "One: React. Two: Vue.", in LANGS order: the number the user can answer with.
const COUNT: [[&str; 4]; 5] = [
    ["One", "Two", "Three", "Four"],
    ["Ett", "Två", "Tre", "Fyra"],
    ["Eins", "Zwei", "Drei", "Vier"],
    ["Un", "Deux", "Trois", "Quatre"],
    ["Uno", "Dos", "Tres", "Cuatro"],
];

/// Commands a misheard "yes" must not be able to start: they destroy work or reach
/// outside the project. They take the full phrase ("yes, run it").
const RISKY: &[&str] = &[
    "rm -r",
    "rm -fr",
    "rm -f",
    "git push --force",
    "git push -f",
    "--force-with-lease",
    "git reset --hard",
    "git clean",
    "git checkout -- ",
    "git restore .",
    "git branch -d",
    "drop table",
    "drop database",
    "truncate ",
    "sudo ",
    "mkfs",
    "dd if=",
    "dd of=",
    "chmod -r",
    "chown -r",
    "kill -9",
    "killall",
    "shutdown",
    "> /dev/",
];

pub fn risky(command: &str) -> bool {
    let c = format!(" {} ", command.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" "));
    RISKY.iter().any(|r| c.contains(r))
}

fn mark(v: &Value) -> String {
    format!("{}\n{:016x}", v["tool_name"].as_str().unwrap_or(""), text::fnv(&v["tool_input"].to_string()))
}

/// Is a prompt being asked aloud for this session right now? Then the notice that Claude
/// needs approval has nothing to add.
pub fn open(st: &Session) -> bool {
    st.at(OPEN).and_then(|at| at.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(600))
}

/// The session moved on: the prompt was answered some other way, or no longer matters.
pub fn close(st: &Session) {
    let _ = fs::remove_file(st.path(OPEN));
}

/// One prompt asked aloud at a time, on the whole machine: a second one, from a helper agent
/// of this session or from another session, waits for the first to be answered and is then
/// asked in its turn. None when it was answered by a key meanwhile, or waited too long: the
/// dialog is then left on the screen.
fn wait_turn(st: &Session, v: &Value) -> Option<crate::hooks::Lock> {
    let mine = format!("{:016x}", text::fnv(&mark(v)));
    let began = Instant::now();
    let mut said = false;
    loop {
        if let Some(turn) = crate::hooks::Lock::try_take("ask.lock") {
            if said {
                log(&format!("a prompt waited {} ms for another one to be answered, and is asked now", began.elapsed().as_millis()));
            }
            return Some(turn);
        }
        if !said {
            said = true;
            log("a prompt waits for the one being asked aloud");
        }
        let answered = fs::read_to_string(st.path("settled")).is_ok_and(|done| done.lines().any(|l| l == mine));
        if answered || crate::stopping() || began.elapsed() > Duration::from_secs(240) {
            log("a prompt waiting its turn was answered on the screen, or waited too long: left there");
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A tool call finished. If it is the one being asked about, a key answered the dialog.
/// Every finished call is noted (as a hash), so that a prompt still waiting its turn knows.
pub fn settled(st: &Session, v: &Value) {
    let path = st.path("settled");
    if fs::metadata(&path).is_ok_and(|m| m.len() > 4096) {
        let _ = fs::remove_file(&path);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = std::io::Write::write_all(&mut f, format!("{:016x}\n", text::fnv(&mark(v))).as_bytes());
    }
    let Ok(asked) = fs::read_to_string(st.path(OPEN)) else { return };
    let tool = v["tool_name"].as_str().unwrap_or("");
    if asked == mark(v) || (tool == "ExitPlanMode" && asked.lines().next() == Some(tool)) {
        close(st);
    }
}

/// Has the question lapsed? True once the flag is gone or is another prompt's, or the user
/// pressed Esc. Looked at four times a second, however often it is asked.
fn lapse<'a>(st: &'a Session, mine: String, transcript: Option<PathBuf>) -> impl FnMut() -> bool + 'a {
    // An interruption that was already the newest thing in the transcript is an old one.
    let stale = transcript.as_deref().is_some_and(live::interrupted);
    let (mut checked, mut lapsed) = (Instant::now(), false);
    move || {
        if !lapsed && checked.elapsed() > Duration::from_millis(250) {
            checked = Instant::now();
            lapsed = fs::read_to_string(st.path(OPEN)).map_or(true, |m| m != mine) || (!stale && transcript.as_deref().is_some_and(live::interrupted));
        }
        lapsed
    }
}

/// Begin asking: the flag, and the pulse rests as it does for any approval.
fn begin(st: &Session, v: &Value) -> String {
    let mine = mark(v);
    let _ = fs::write(st.path(OPEN), &mine);
    let _ = crate::os::touch(&st.path("wait"));
    mine
}

/// Done asking. With an answer the work goes on; without one the dialog is still up.
fn end(st: &Session, mine: &str, answered: bool) {
    if fs::read_to_string(st.path(OPEN)).is_ok_and(|m| m == mine) {
        close(st);
    }
    if answered {
        let _ = fs::remove_file(st.path("wait"));
    }
}

/// What Claude wants to do, in words it or the call already gives: its description of a
/// command, a file's name, a tool's name. Never a command line.
fn what(tool: &str, input: &Value) -> String {
    let detail = live::activity(tool, input).map_or_else(|| tool.to_string(), |(_, detail)| detail);
    let detail = detail.trim().trim_end_matches(['.', '!', '?', ':', ';', ',']);
    format!("{detail}.")
}

/// A prompt from a helper agent says so before its question, so the listener knows the
/// main thread is not the one asking: "A helper asks (code-reviewer):".
fn from_helper(v: &Value, lang: Option<&str>, question: String) -> String {
    if v.get("agent_id").is_none_or(Value::is_null) || question.trim().is_empty() {
        return question;
    }
    let who = v["agent_type"].as_str().filter(|t| !t.is_empty()).map(|t| format!(" ({t})")).unwrap_or_default();
    format!("{}{who}: {question}", t(lang, Msg::FromHelper))
}

fn decide(decision: Value) -> i32 {
    out!("{}", json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision } }));
    0
}

/// PermissionRequest: a permission dialog, or a plan that waits for a yes.
pub fn permission(st: &Session, cfg: &Cfg, v: &Value) -> i32 {
    let tool = v["tool_name"].as_str().unwrap_or("");
    if tool.is_empty() || tool == "AskUserQuestion" {
        return 0; // the picker has its own hook; an empty answer here brings it up
    }
    let (input, plan) = (&v["tool_input"], tool == "ExitPlanMode");
    if crate::surface::deaf(st) {
        return 0; // the microphone is off at the user's word: the dialog on screen is the way
    }
    crate::lane::ensure(st, cfg); // warm by the time an answer needs reading
    let Some(_turn) = wait_turn(st, v) else { return 0 };
    let mine = begin(st, v);
    let Some(mut floor) = Floor::open(st, cfg) else {
        end(st, &mine, false);
        return 0;
    };
    let mut lapsed = lapse(st, mine.clone(), v["transcript_path"].as_str().map(crate::cfg::expand));
    let wake = cfg.list("wake_words");
    let wait = Duration::from_secs_f64(cfg.num("ask_wait_s", 2.0, 280.0));
    let danger = tool == "Bash" && input["command"].as_str().is_some_and(risky);
    // A plan whose gist Claude has just said aloud needs no second announcement.
    let just_said = st.at("spoke").and_then(|at| at.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(8));
    let mut question = match plan {
        true if just_said => (String::new(), true),
        true => (t(floor.lang, Msg::AskPlan).to_string(), true),
        false => (t(floor.lang, Msg::AskTool).replace("{}", &what(tool, input)), false),
    };
    if v.get("agent_id").is_some_and(|a| !a.is_null()) {
        question = (from_helper(v, floor.lang, question.0), false);
    }
    let mut decision = None;
    for _ in 0..3 {
        let Some(said) = floor.ask(&question.0, question.1, wait, &mut lapsed) else { break };
        let mut answer = route::answer(&said, &wake);
        // Words the rules do not know as a yes or a no ("I want to proceed"): the fast lane
        // reads them against what was asked. Never for a command that needs the full phrase.
        if let (Answer::Words(words), false, true) = (&answer, danger, crate::lane::wanted(cfg)) {
            let asked = if plan { "Carry out the plan that was just presented.".to_string() } else { what(tool, input) };
            let budget = Duration::from_millis(cfg.num("lane_budget_ms", 200.0, 5000.0) as u64);
            if let Some(yes) = crate::lane::consent(st, &asked, words, budget) {
                log(&format!("the answer was not in the rules; the model read it as a {}", if yes { "yes" } else { "no" }));
                answer = if yes { Answer::Yes } else { Answer::No };
            }
        }
        if danger && matches!(answer, Answer::Yes | Answer::Always) {
            question = (t(floor.lang, Msg::AskStrong).to_string(), true);
            continue;
        }
        let (kind, verdict) = match answer {
            Answer::Yes | Answer::Strong | Answer::Always if plan => ("yes", allow_plan(cfg, input)),
            Answer::Always => (
                "always",
                json!({ "behavior": "allow", "updatedInput": input, "updatedPermissions": v["permission_suggestions"].as_array().cloned().unwrap_or_default() }),
            ),
            Answer::Yes | Answer::Strong => ("yes", json!({ "behavior": "allow", "updatedInput": input })),
            Answer::No => ("no", json!({ "behavior": "deny", "message": if plan { PLAN_NO } else { TOOL_NO } })),
            Answer::Words(words) => {
                ("words for Claude", json!({ "behavior": "deny", "message": (if plan { PLAN_WORDS } else { TOOL_WORDS }).replace("{}", &words) }))
            }
        };
        log(&format!("a {} was answered by voice: {kind}", if plan { "plan" } else { "permission prompt" })); // how, never what was said
        decision = Some(verdict);
        break;
    }
    if lapsed() {
        decision = None; // a key got there first
    }
    if decision.is_some() {
        floor.heard();
    }
    drop(floor);
    end(st, &mine, decision.is_some());
    decision.map_or(0, decide)
}

fn allow_plan(cfg: &Cfg, input: &Value) -> Value {
    let mut verdict = json!({ "behavior": "allow", "updatedInput": input });
    if let mode @ ("acceptEdits" | "auto" | "default") = cfg.get("plan_accept") {
        verdict["updatedPermissions"] = json!([{ "type": "setMode", "mode": mode, "destination": "session" }]);
    }
    verdict
}

const TOOL_NO: &str = "🎙 The user was asked aloud whether this call may run and said no by voice, so it did not run. Do not retry it. Say in one short 🔊 line what you will do instead, or ask what they want.";
const TOOL_WORDS: &str = "🎙 The user was asked aloud whether this call may run, and answered by voice instead of approving it. Speech-to-text can mishear.\n\n{}\n\nThe call did not run. Do what they said. Do not retry the same call unchanged unless that is what they asked for.";
const PLAN_NO: &str = "🎙 The user was told the plan is ready and said no by voice. Stay in plan mode and ask in one short 🔊 line what they want changed.";
const PLAN_WORDS: &str = "🎙 The user was told the plan is ready and answered by voice instead of approving it. Speech-to-text can mishear.\n\n{}\n\nRevise the plan to match and present it again.";

/// PreToolUse for AskUserQuestion: read the question and its options out, and hand the
/// answer back as the picker's own. With no answer nothing is printed and the picker shows.
pub fn picker(st: &Session, cfg: &Cfg, v: &Value) -> i32 {
    let input = &v["tool_input"];
    let questions = input["questions"].as_array().map(Vec::as_slice).unwrap_or_default();
    if v["tool_name"] != "AskUserQuestion" || questions.is_empty() || crate::surface::deaf(st) {
        return 0;
    }
    let Some(_turn) = wait_turn(st, v) else { return 0 };
    let mine = begin(st, v);
    let Some(mut floor) = Floor::open(st, cfg) else {
        end(st, &mine, false);
        return 0;
    };
    let mut lapsed = lapse(st, mine.clone(), v["transcript_path"].as_str().map(crate::cfg::expand));
    let wake = cfg.list("wake_words");
    let wait = Duration::from_secs_f64(cfg.num("ask_wait_s", 2.0, 280.0));
    let mut answers = Map::new();
    let mut first = true;
    for q in questions {
        let asked = q["question"].as_str().unwrap_or("").trim();
        let options = q["options"].as_array().map(Vec::as_slice).unwrap_or_default();
        let labels: Vec<&str> = options.iter().filter_map(|o| o["label"].as_str()).collect();
        let count = COUNT[floor.lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0)];
        let mut aloud = text::plain(asked);
        for (i, label) in labels.iter().enumerate().take(count.len()) {
            aloud += &format!(" {}: {}.", count[i], text::plain(label).trim_end_matches('.'));
        }
        if std::mem::take(&mut first) {
            aloud = from_helper(v, floor.lang, aloud);
        }
        let Some(said) = floor.ask(&aloud, false, wait, &mut lapsed) else {
            drop(floor);
            end(st, &mine, false);
            return 0;
        };
        let picked = route::choose(&said, &labels, q["multiSelect"] == true, &wake);
        let answer = if picked.is_empty() { said } else { picked.iter().map(|i| labels[*i]).collect::<Vec<_>>().join(", ") };
        log(&format!("a picker was answered by voice: {}", if picked.is_empty() { "in the user's own words" } else { "an option" }));
        answers.insert(asked.to_string(), Value::String(answer));
        floor.heard();
    }
    drop(floor);
    end(st, &mine, true);
    let mut answered = input.clone();
    answered["answers"] = Value::Object(answers);
    out!("{}", json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow", "updatedInput": answered } }));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_cannot_be_undone_are_recognised() {
        for cmd in [
            "rm -rf node_modules",
            "cd x && rm  -r  build",
            "git push --force origin main",
            "git push -f",
            "git reset --hard HEAD~1",
            "sudo make install",
            "psql -c 'DROP TABLE users'",
            "git clean -fd",
        ] {
            assert!(risky(cmd), "{cmd}");
        }
        for cmd in ["cargo test --release", "git push origin main", "ls -la", "npm run format", "git status", "rmdir empty", "touch a.txt"] {
            assert!(!risky(cmd), "{cmd}");
        }
    }

    #[test]
    fn what_claude_wants_is_said_in_its_own_words_and_never_as_a_command() {
        assert_eq!(what("Bash", &json!({ "command": "cargo test", "description": "Run the full test suite" })), "Run the full test suite.");
        assert_eq!(what("Bash", &json!({ "command": "curl -H 'x-api-key: secret' https://x" })), "Bash.", "no description: the tool's name, never the line");
        assert_eq!(what("Edit", &json!({ "file_path": "/a/b/hooks.rs" })), "hooks.rs.");
        assert_eq!(what("Bash", &json!({ "description": "Push the branch." })), "Push the branch.");
        for said in [TOOL_NO, TOOL_WORDS, PLAN_NO, PLAN_WORDS] {
            assert!(said.starts_with("🎙") && !said.contains('—'));
        }
        for lang in LANGS {
            assert!(t(Some(lang), Msg::AskTool).contains("{}"), "{lang}");
        }
    }
}
