//! The Claude Code side. Every hook event enters through `run`.
//!
//! The loop is driven by the harness, not by the model remembering to call a tool:
//!
//!   Stop           Claude finished. Speak the reply, listen, and hand the user's words
//!                  back by exiting 2 (an `asyncRewake` hook: Claude wakes with stderr).
//!   PreToolUse     Claude is about to work. Read its one-line plan aloud, or say what
//!                  the tool call is doing when it wrote none (live.rs).
//!                  A second, synchronous handler (`guard`) refuses the call when the
//!                  user said stop. A third (`ask`) reads a picker aloud and answers it.
//!   PermissionRequest  A permission dialog or a plan: asked aloud, answered by voice (ask.rs).
//!   PostToolUse    Claude is working. Show the edited file in VS Code if this project
//!                  follows (follow.rs), then listen and sort what is said (listen.rs).
//!   UserPromptSubmit  `/parley on|off`, the note that rides along with a typed turn, and
//!                  a second handler (`listen`) that listens from the first moment of a turn.
//!   Notification   Claude is blocked on a permission prompt. Say so.
//!
//! Nothing here may ever block Claude or leave a microphone open: every failure path
//! exits 0, and the listener quits when its session, its parent or its turn is gone.

use crate::cfg::{self, log, state_dir, t, Cfg, Msg};
use crate::engines;
use crate::listen::{self, converse, Brief, Mode};
use crate::{ask, follow, live, record, text};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime};

/// Rides along with every voice turn so the habit survives long sessions and compaction.
pub const NOTE: &str = "Speak as you go. Begin your reply with a line that starts with 🔊: one or two short spoken sentences saying what you understood and are about to do, or the outcome when you already have it. Write another 🔊 line before anything slow, and begin your final message with a 🔊 line that says the outcome and asks what you need to know. Every 🔊 line is read aloud the moment you write it, and nothing else is: use the language the user speaks, no code, paths or markdown, and never say the same thing twice. Keep what you write for the screen short unless the user asks for detail. Write each command's and helper agent's description as what you are doing (\"Running the full test suite\"), never as an order: parley may read it aloud. A tool call refused with a reason that starts with 🎙 was answered by the user aloud: that reason is their spoken answer, so act on it without asking again. If the user asks you to turn voice mode off, say goodbye in the 🔊 line and put 🔇 alone on the line after it; never run `parley off` yourself.";

const MIC: &str = "mic.lock";
/// Who holds the microphone, as "pid session". Beside the lock, not in it: on Windows a
/// locked file cannot be read by anyone else.
const MIC_HOLDER: &str = "mic.holder";
pub const VOICE: &str = "speech.lock";
/// How long a voice waits for another to finish before it gives up its own line: longer
/// than the longest line parley reads (90 s). One voice at a time, always: a line that
/// could not get the voice in that time is not said over another.
pub const VOICE_WAIT: Duration = Duration::from_secs(120);

/// An exclusive lock, released by the kernel even if the process is killed (os.rs).
pub struct Lock(#[allow(dead_code)] fs::File);

impl Lock {
    pub fn try_take(name: &str) -> Option<Lock> {
        let f = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(state_dir().join(name)).ok()?;
        crate::os::try_lock(&f).then_some(Lock(f))
    }

    pub fn wait(name: &str, patience: Duration) -> Option<Lock> {
        let deadline = Instant::now() + patience;
        loop {
            if let Some(l) = Lock::try_take(name) {
                return Some(l);
            }
            if Instant::now() > deadline || crate::stopping() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn busy(name: &str) -> bool {
        Lock::try_take(name).is_none()
    }
}

/// True in the one process that currently owns the microphone.
static HOLDER: AtomicBool = AtomicBool::new(false);

/// Whoever is listening right now, as (pid, session).
pub fn mic_holder() -> Option<(String, String)> {
    let label = fs::read_to_string(state_dir().join(MIC_HOLDER)).ok()?;
    let (pid, sid) = label.trim().split_once(' ')?;
    Lock::busy(MIC).then(|| (pid.to_string(), sid.to_string()))
}

/// Ask the current listener to step aside. Cooperative on purpose: a note it reads,
/// never a signal to a process id that might have been reused.
pub fn ask_to_yield(only_session: Option<&str>) {
    if let Some((pid, sid)) = mic_holder() {
        if only_session.is_none_or(|s| s == sid) {
            let _ = fs::write(state_dir().join("mic.yield"), pid);
        }
    }
}

/// The listener's side of `ask_to_yield`.
pub fn yielded() -> bool {
    HOLDER.load(Relaxed) && fs::read_to_string(state_dir().join("mic.yield")).is_ok_and(|s| s.trim() == std::process::id().to_string())
}

/// The listener marks the moments the user is speaking, so that no other parley process
/// starts a voice or a pulse on top of them.
pub fn mark_talking() {
    let _ = crate::os::touch(&state_dir().join("talking"));
}

/// Is the user speaking right now, as far as any listener can tell?
pub fn user_talking() -> bool {
    fs::metadata(state_dir().join("talking")).and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|e| e < Duration::from_secs(1)))
}

fn hold(lock: Lock, sid: &str) -> Lock {
    let _ = fs::write(state_dir().join(MIC_HOLDER), format!("{} {sid}", std::process::id()));
    let _ = fs::remove_file(state_dir().join("mic.yield"));
    HOLDER.store(true, Relaxed);
    lock
}

/// Take the microphone only if nobody has it.
pub fn try_mic(sid: &str) -> Option<Lock> {
    Lock::try_take(MIC).map(|l| hold(l, sid))
}

/// Give the microphone up and stop answering for it: a listener that lives on without it
/// (to keep a held message) must not mistake an old request to yield for a reason to stop.
pub fn release(lock: Option<Lock>) {
    HOLDER.store(false, Relaxed);
    drop(lock);
}

/// Take the microphone, asking whoever has it to step aside. The newest finished turn
/// always wins: you answer whoever spoke last.
pub fn take_mic(sid: &str) -> Option<Lock> {
    for _ in 0..80 {
        if let Some(l) = Lock::try_take(MIC) {
            return Some(hold(l, sid));
        }
        ask_to_yield(None);
        if crate::stopping() {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    log("the microphone is held by a listener that will not yield");
    None
}

/// Per-session flags, one tiny file each so concurrent hooks never clobber one another.
pub struct Session {
    pub sid: String,
}

impl Session {
    pub fn new(id: &str) -> Option<Session> {
        let sid: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(80).collect();
        (!sid.is_empty()).then_some(Session { sid })
    }

    pub fn path(&self, kind: &str) -> PathBuf {
        state_dir().join(format!("{}.{kind}", self.sid))
    }

    /// When the flag of this kind was last written.
    pub fn at(&self, kind: &str) -> Option<SystemTime> {
        fs::metadata(self.path(kind)).and_then(|m| m.modified()).ok()
    }

    /// Parley is speaking for this session, or just has. The acknowledgement, the tool
    /// narration and the pulse all time themselves by this.
    pub fn voiced(&self) {
        let _ = crate::os::touch(&self.path("spoke"));
    }

    pub fn on(&self) -> bool {
        self.path("on").exists()
    }

    /// What this session reported for the fleet (fleet.rs): gone with a typed off or its end.
    pub fn forget(&self) {
        for kind in ["here", "asked", "replied", "seen", "steer", "pid"] {
            let _ = fs::remove_file(self.path(kind));
        }
    }

    /// Which Claude Code process this session runs in, when Claude Code says (CLAUDE_PID):
    /// the one sure sign that a session is still open (fleet.rs).
    pub fn note_pid(&self) {
        if let Some(pid) = std::env::var("CLAUDE_PID").ok().and_then(|p| p.trim().parse::<u32>().ok()) {
            let _ = fs::write(self.path("pid"), pid.to_string());
        }
    }

    pub fn set_on(&self, on: bool, cwd: &str) {
        if on {
            let _ = fs::write(self.path("on"), cwd);
            self.note_pid();
            let _ = fs::remove_file(self.path("offvoice"));
        } else {
            let kinds = [
                "on",
                "work",
                "wait",
                "lang",
                "langs",
                "said",
                "narr",
                "spoke",
                "act",
                "ack",
                "aside",
                "narrating",
                "mic",
                "micwarn",
                "callwarn",
                "halt",
                "inbox",
                "taken",
                "strip",
                "mute",
                "replies",
                "compacted",
                "deaf",
                "held",
                "deliver",
                "bye",
                "asking",
                "prompt",
                "heard",
                "say",
                "sayat",
                "saying",
                "part",
                "msg",
                "md",
                "floor",
                "step",
                "agents",
                "agentsat",
                "relief",
                "agentslock",
                "lane",
                "lanelock",
                // Kept by the record's side: what was held with no record, where the
                // transcript is, a recap under way. The record itself and the last recap
                // stay (record.rs).
                "missed",
                "transcript",
                "recapping",
                // The strip's way back after voice mode went off by voice, written after this
                // by the one who switched it off that way (listen.rs, `voice_off`).
                "offvoice",
                "checkin",
                // Words another session's listener left for this one (fleet.rs), what is
                // on its way to Claude and shown in grey (pending.rs), and a drop asked for.
                "steer",
                "pending",
                "drop",
                // The strip's list of sessions, news said (fleet.rs), words from another
                // session on their way in, and the last "the microphone is off" (front.rs,
                // listen.rs).
                "picker",
                "told",
                "elsewhere",
                "deafhint",
            ];
            for kind in kinds {
                let _ = fs::remove_file(self.path(kind));
            }
        }
    }

    /// Claude is mid-task (as opposed to waiting for the user).
    pub fn working(&self) -> bool {
        self.path("work").exists()
    }

    /// The user said stop: the guard refuses tool calls until the turn ends. The end of the
    /// turn, a typed prompt and new spoken words all lift it. Should none of those ever come
    /// (the session was closed mid-turn), it stops meaning anything after two hours: longer
    /// than any command the stop could be waiting for.
    pub fn halted(&self) -> bool {
        self.at("halt").and_then(|at| at.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(2 * 3600))
    }

    /// A side question is being answered: no other voice may start. Some(true) once its
    /// answer is ready, when a narration in progress should stop to let it through.
    pub fn asking(&self) -> Option<bool> {
        let fresh = self.at("asking").and_then(|at| at.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(30));
        fresh.then(|| fs::read_to_string(self.path("asking")).is_ok_and(|s| s == "ready"))
    }

    /// Every tool call rewrites the flag, so its age is how long Claude has been quiet.
    pub fn set_working(&self, working: bool) {
        let _ = if working { crate::os::touch(&self.path("work")) } else { fs::remove_file(self.path("work")) };
        let _ = fs::remove_file(self.path("wait"));
    }

    /// A helper agent's tool call: a sign of life for a turn that is in progress, and nothing
    /// when there is none. A helper can go on working in the background after the turn has
    /// ended, and the session is then waiting for the user, whatever the helper does. So
    /// the flag is refreshed if it is there and never made: opened, not written, because
    /// the turn may end between a look at the flag and a write to it.
    pub fn still_working(&self) -> bool {
        let fresh = fs::OpenOptions::new().append(true).open(self.path("work")).and_then(|f| f.set_modified(SystemTime::now())).is_ok();
        if fresh {
            let _ = fs::remove_file(self.path("wait"));
        }
        fresh
    }

    /// The language the user last spoke, when it follows them.
    pub fn lang(&self) -> Option<&'static str> {
        fs::read_to_string(self.path("lang")).ok().and_then(|s| text::lang2(s.trim()))
    }

    /// Claim a line Claude wrote for the ear, for this turn: true for the first to ask,
    /// who is then the one to speak it. The reply's last line reaches two hooks at the
    /// same moment (MessageDisplay and Stop), and it must be said once.
    pub fn claim(&self, line: &str) -> bool {
        let Ok(mut f) = fs::OpenOptions::new().create(true).truncate(false).read(true).append(true).open(self.path("heard")) else { return true };
        if !crate::os::lock(&f) {
            return true;
        }
        let (mut seen, mark) = (String::new(), format!("{:016x}", text::fnv(line)));
        let _ = f.read_to_string(&mut seen);
        !seen.lines().any(|l| l == mark) && writeln!(f, "{mark}").is_ok()
    }

    /// A turn begins: nothing in it has been said yet, and nothing of the last one is owed.
    pub fn new_turn(&self) {
        for kind in ["heard", "say", "sayat", "part", "step", "relief"] {
            let _ = fs::remove_file(self.path(kind));
        }
    }

    fn seen(&self, spoken: &str) -> bool {
        fs::read_to_string(self.path("said")).is_ok_and(|s| s.contains(&format!("{:016x}", text::fnv(spoken))))
    }

    /// Remember that this text was spoken; true if it already had been.
    fn said(&self, spoken: &str) -> bool {
        if spoken.is_empty() || self.seen(spoken) {
            return true;
        }
        let path = self.path("said");
        if fs::metadata(&path).is_ok_and(|m| m.len() > 16 * 1024) {
            let _ = fs::remove_file(&path);
        }
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{:016x}", text::fnv(spoken));
        }
        false
    }
}

/// Sessions with voice mode on, as (id, project directory). A session that has not ended
/// a turn in three days crashed without saying goodbye; it is cleaned up here.
pub fn sessions_on() -> Vec<(String, String)> {
    let Ok(dir) = fs::read_dir(state_dir()) else { return Vec::new() };
    let on = dir.flatten().filter_map(|e| {
        let name = e.file_name().to_string_lossy().to_string();
        let st = Session::new(name.strip_suffix(".on")?)?;
        if e.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > Duration::from_secs(72 * 3600))) {
            st.set_on(false, "");
            return None;
        }
        Some((st.sid, fs::read_to_string(e.path()).unwrap_or_default()))
    });
    on.collect()
}

pub fn all_off() {
    for (sid, _) in sessions_on() {
        if let Some(s) = Session::new(&sid) {
            s.set_on(false, "");
            s.forget();
        }
    }
    // Asleep sessions too: a typed off for all ends the standby (standby.rs).
    for m in crate::fleet::members() {
        if let Some(s) = m.session() {
            s.set_on(false, "");
        }
    }
    // And the one started at login, until the next login or until it is started again.
    crate::standby::end_always();
    ask_to_yield(None);
}

/// Entry point for `parley hook [guard|listen]`: one JSON event on stdin. With `trace = on`
/// the log says when each hook began and how it ended: the event, the role, the parent
/// process and the exit code, never what was said.
pub fn run(role: Option<&str>) -> i32 {
    let traced = std::cell::Cell::new(None::<(String, Instant)>);
    let code = handle(role, &traced);
    if let Some((event, began)) = traced.take() {
        let words = if listen::left_as_prompt() { " (its words left as a prompt)" } else { "" };
        log(&format!("trace: hook {event} ended with exit code {code} after {} ms{words}", began.elapsed().as_millis()));
    }
    code
}

fn handle(role: Option<&str>, traced: &std::cell::Cell<Option<(String, Instant)>>) -> i32 {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    // The common case, voice mode off everywhere: leave before parsing what may be a
    // multi-megabyte tool result. Only a typed `/parley` can change that state. The one
    // other reason to stay is an edit in a project that follows in VS Code.
    // A session parley opened by voice in a terminal: voice mode on from its start (open.rs).
    // Only such a session has `PARLEY_OPENED`; one the user starts never does. The event is
    // read from its name, never from the text: a prompt or a reply may quote the word.
    if role.is_none() && input.contains("SessionStart") {
        if let Ok(v) = serde_json::from_str::<Value>(&input) {
            if v["hook_event_name"] == "SessionStart" {
                return std::env::var("PARLEY_OPENED").map_or(0, |nonce| crate::open::arrived(&v, &nonce));
            }
        }
    }
    let names: Vec<String> = fs::read_dir(state_dir()).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
    // A session asleep after voice mode went off by voice still reports what it does, so
    // that "what needs me?" knows (fleet.rs).
    let any_on = names.iter().any(|n| n.ends_with(".on") || n.ends_with(".offvoice"));
    if !any_on && !input.contains("UserPromptSubmit") {
        let edit = role.is_none()
            && input.contains("\"PostToolUse\"")
            && ["\"Edit\"", "\"Write\"", "\"MultiEdit\"", "\"NotebookEdit\""].iter().any(|t| input.contains(t));
        if !edit || !(names.iter().any(|n| n == follow::ANY) || Cfg::load().get("follow") == "on") {
            return 0;
        }
    }
    let Ok(v) = serde_json::from_str::<Value>(&input) else { return 0 };
    let Some(st) = v["session_id"].as_str().and_then(Session::new) else { return 0 };
    let event = v["hook_event_name"].as_str().unwrap_or("");
    if Cfg::load().on("trace") {
        let name = format!("{event}{}", role.map(|r| format!(" ({r})")).unwrap_or_default());
        log(&format!("trace: hook {name} began, parent process {}", crate::os::parent()));
        traced.set(Some((name, Instant::now())));
    }
    let brief = Brief { transcript: v["transcript_path"].as_str(), cwd: v["cwd"].as_str().unwrap_or(""), bye: false, ask_follow: false, heard: false };
    match (event, role) {
        ("UserPromptSubmit", None) => return prompt(&st, &v),
        ("SessionEnd", None) => {
            ask_to_yield(Some(&st.sid));
            st.set_on(false, "");
            st.forget();
            return 0;
        }
        ("PostToolUse", None) => follow::after_tool(&Cfg::load(), &v),
        _ => {}
    }
    if role.is_none() && !helper(&v) {
        presence(&st, event, &v);
    }
    if !st.on() {
        return 0;
    }
    // Where this session's transcript is, for a recap asked from the strip (recap.rs).
    if let Some(path) = v["transcript_path"].as_str().filter(|p| !p.is_empty()) {
        if fs::read_to_string(st.path("transcript")).ok().as_deref() != Some(path) {
            let _ = fs::write(st.path("transcript"), path);
        }
    }
    if role == Some("guard") {
        return if event == "PreToolUse" { guard(&st, &v) } else { 0 };
    }
    let cfg = Cfg::load();
    // Claude Code's own prompts, read aloud and answered by voice (ask.rs).
    if role == Some("ask") {
        return match event {
            _ if !cfg.on("approve_by_voice") => 0,
            "PermissionRequest" => ask::permission(&st, &cfg, &v),
            "PreToolUse" => ask::picker(&st, &cfg, &v),
            _ => 0,
        };
    }
    match (event, role) {
        ("MessageDisplay", None) => display(&st, &v),
        ("SubagentStart" | "SubagentStop", None) => live::helpers(&st, &cfg, &v, event == "SubagentStart"),
        ("PreToolUse", None) => narrate(&st, &cfg, &v),
        // A turn has begun (typed, or woken by voice): listen from its first moment, not
        // from the end of its first tool call. `/parley` itself is not a turn to listen to.
        ("UserPromptSubmit", Some("listen")) | ("PostToolUse", None) => {
            if v["prompt"].as_str().is_some_and(|p| p.trim().to_lowercase().starts_with("/parley")) {
                return 0;
            }
            if event == "PostToolUse" {
                ask::settled(&st, &v); // a prompt answered with a key needs no spoken answer any more
            }
            // A helper agent's tool call says nothing about whose turn it is: after the
            // turn has ended it must not make the session look busy again, or the user,
            // who has the floor, would need the name to be heard.
            if helper(&v) {
                if !st.still_working() {
                    return 0;
                }
            } else {
                st.set_working(true);
            }
            // Words another session's listener left for this one while it works (fleet.rs).
            if let Some(words) = crate::fleet::take_steer(&st) {
                return listen::steer_now(&st, &cfg, &words, brief.transcript);
            }
            if cfg.on("interrupt") {
                converse(&st, &cfg, Mode::Work, None, &brief)
            } else {
                0
            }
        }
        ("Stop" | "StopFailure", None) => turn(&st, &cfg, &v, event == "StopFailure"),
        ("Notification", None) if v["notification_type"] == "permission_prompt" => {
            let _ = crate::os::touch(&st.path("wait")); // blocked on the user: the pulse rests until the next tool call
            if ask::open(&st) {
                return 0; // the prompt is being asked aloud already
            }
            let lang = cfg.fixed_lang().or_else(|| st.lang());
            // A session not in front says so with its name: a decision always passes.
            match crate::fleet::prefix(&st) {
                Some(name) => {
                    let Some(_voice) = Lock::wait(VOICE, VOICE_WAIT) else { return 0 };
                    st.voiced();
                    // Said once: the session in front does not say it again, and "take me
                    // there" goes there for a moment (front.rs).
                    crate::fleet::announced(&st.sid);
                    engines::speak(&cfg, &mut None, &format!("{name}: {}", t(lang, Msg::Approval)), lang, &mut crate::stopping);
                    st.voiced();
                }
                None => listen::notice(&st, &cfg, &mut None, lang, Msg::Approval),
            }
            0
        }
        _ => 0,
    }
}

/// The moments a session reports for the fleet (fleet.rs), whether voice mode is on in it
/// or it sleeps: Claude's last answer and its first words, and a prompt that waits for the user.
fn presence(st: &Session, event: &str, v: &Value) {
    match event {
        "Stop" => {
            let reply = v["last_assistant_message"].as_str().unwrap_or("");
            let lines = text::spoken_lines(reply);
            let first = crate::cues::bare(&if lines.is_empty() { text::plain(reply) } else { lines.join(" ") });
            crate::fleet::replied(st, &first);
            let _ = fs::remove_file(st.path("wait"));
        }
        "Notification" if v["notification_type"] == "permission_prompt" => {
            let _ = crate::os::touch(&st.path("wait"));
        }
        "PostToolUse" | "UserPromptSubmit" | "StopFailure" => {
            let _ = fs::remove_file(st.path("wait"));
        }
        _ => {}
    }
}

pub fn context(event: &str, text: &str) -> i32 {
    out!("{}", json!({ "hookSpecificOutput": { "hookEventName": event, "additionalContext": text } }));
    0
}

/// A turn that Claude Code starts by itself: a background task or a helper agent handing
/// back, or parley's own exit-2 message waking Claude. A `<task-notification>`, at times
/// with a notice in square brackets before it.
fn notification(raw: &str) -> bool {
    raw.starts_with("<task-notification>") || (raw.starts_with('[') && raw.contains("<task-notification>"))
}

/// A prompt Claude Code or a hook wrote, never the user: a notification, a reminder, a
/// command's output, or a note in square brackets ("[Request interrupted by user]"). The
/// same rule as the backfill's (record.rs, `typed_prompt`).
fn not_the_users(raw: &str) -> bool {
    raw.is_empty() || raw.starts_with('<') || raw.starts_with('[')
}

/// Typed prompts: `/parley [on|off]` switches voice mode; anything else is a typed turn.
/// A turn that Claude Code starts by itself arrives here too (`notification`).
fn prompt(st: &Session, v: &Value) -> i32 {
    let raw = v["prompt"].as_str().unwrap_or("").trim();
    let typed = raw.to_lowercase();
    let rest = typed.strip_prefix("/parley:parley").or_else(|| typed.strip_prefix("/parley"));
    let arg = rest.filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)).map(|r| r.split_whitespace().next().unwrap_or("on"));
    // Spoken words that were on their way have arrived (pending.rs).
    crate::pending::arrived(st, raw);
    // A prompt of the user's own (typed, or spoken and submitted by the strip), not a
    // command and not Claude Code's own: this session is now the one in front (fleet.rs).
    if arg.is_none() && !not_the_users(raw) {
        let spoken = fs::read_to_string(st.path("inbox")).is_ok_and(|inbox| inbox.split_once('\n').is_some_and(|(_, said)| said.trim() == raw.trim()));
        crate::fleet::asked(st, if spoken { "spoken" } else { "typed" });
    }
    match arg {
        Some("on") => {
            st.set_on(true, v["cwd"].as_str().unwrap_or(""));
            record::switch(st, &Cfg::load(), "voice-on", "typed");
            crate::fleet::set_front(&st.sid);
            crate::standby::start("the first voice session");
            context("UserPromptSubmit", "parley: voice mode is ON for this session.")
        }
        Some("off") => {
            let (was_on, lang) = (st.on(), st.lang());
            ask_to_yield(Some(&st.sid));
            st.set_on(false, "");
            st.forget();
            if was_on {
                record::switch(st, &Cfg::load(), "voice-off", "typed");
            }
            if was_on {
                // Said by a process of its own: this hook is holding up the prompt.
                live::spawn_notice(st, Cfg::load().fixed_lang().or(lang), Msg::Off);
            }
            context("UserPromptSubmit", "parley: voice mode is OFF for this session.")
        }
        Some(_) => 0,
        None if !st.on() => 0,
        // The words parley just delivered. The listener that delivered them has already
        // started the companion and attached the note; doing either again would undo the first.
        None if notification(raw) && raw.contains("🎙 The user said by voice") => {
            crate::fleet::asked(st, "spoken");
            st.new_turn();
            st.set_working(true);
            0
        }
        None => {
            st.new_turn();
            st.set_working(true);
            let notification = notification(raw);
            if !notification {
                let _ = fs::remove_file(st.path("halt")); // typed words replace an earlier "stop"
                ask::close(st); // and end any question parley still had open
            }
            // The working pulse for this turn too; there are no spoken words to say back. A
            // notification arrives in the middle of a turn as well, where a companion is at work already.
            if !(notification && live::companion_alive(st)) {
                live::spawn(&Cfg::load(), &live::Job::pulse(st, None, v["transcript_path"].as_str()));
            }
            // A prompt the strip submitted for the listener is the user speaking (listen.rs, `as_prompt`).
            let spoken = fs::read_to_string(st.path("inbox")).is_ok_and(|inbox| inbox.split_once('\n').is_some_and(|(_, said)| said.trim() == raw.trim()));
            // A typed prompt goes into the record as typed: a slash command as the user typed
            // it, never its expansion. What parley delivered was kept when it was said, and
            // what Claude Code wrote (a helper's hand-back, a reminder) is not the user's.
            if !spoken && !not_the_users(raw) {
                record::user(st, &Cfg::load(), "typed", raw, record::route::DELIVERED);
            }
            if spoken {
                let _ = fs::remove_file(st.path("inbox"));
                // The first prompt of a session parley opened by voice is in the record from now (open.rs).
                crate::open::delivered(st, &Cfg::load(), Some(raw));
                return context("UserPromptSubmit", &format!("🎙 The user said this by voice. Speech-to-text can mishear; if it is unclear or would trigger something destructive, ask before acting. {NOTE}{}", crate::replies::note(st, &Cfg::load())));
            }
            context("UserPromptSubmit", &format!("🎙 Voice mode is on. {NOTE}{}", crate::replies::note(st, &Cfg::load())))
        }
    }
}

fn deny(why: &str) -> i32 {
    out!("{}", json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": why } }));
    0
}

/// The one synchronous word parley has in Claude's work: refusing a tool call. After the
/// user said stop, every call is refused until the turn ends. And a picker cannot be
/// answered by voice, so the question has to come as speech.
fn guard(st: &Session, v: &Value) -> i32 {
    if st.halted() {
        return deny(listen::HALT);
    }
    // A picker is read aloud and answered by voice (ask.rs). With that switched off it
    // cannot be answered at all, so the question has to come as speech.
    if v["tool_name"] == "AskUserQuestion" && !Cfg::load().on("approve_by_voice") {
        return deny("Voice mode is on and the user cannot use a picker. Ask one plain question in the 🔊 line of your reply instead.");
    }
    0
}

/// Seconds since the epoch for a transcript timestamp like `2026-11-28T11:45:12.345Z`.
fn epoch(iso: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (y, mp) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + d - 1 - 719_468;
    Some(days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?)
}

/// The end of a file. Read mid-file, its first line is a fragment that will not parse.
pub fn tail(path: &Path, bytes: u64) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let start = f.metadata().ok()?.len().saturating_sub(bytes);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail).ok()?;
    Some(String::from_utf8_lossy(&tail).to_string())
}

/// Claude's most recent note to the user, if it was written in the last minute.
fn last_note(transcript: &Path) -> Option<String> {
    let tail = tail(transcript, 256 * 1024)?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
    for line in tail.lines().rev() {
        if !line.contains("\"assistant\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["type"] != "assistant" || v["isSidechain"] == true {
            continue;
        }
        let content = &v["message"]["content"];
        let blocks = content.as_array().map(|a| a.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"));
        let note = blocks.or_else(|| content.as_str().map(str::to_string)).unwrap_or_default();
        if note.trim().is_empty() {
            continue; // a tool call with no words; the note, if any, is just before it
        }
        let fresh = v["timestamp"].as_str().and_then(epoch).is_none_or(|at| now - at < 60);
        return fresh.then_some(note);
    }
    None
}

/// The first sentence of what Claude just wrote, if it is fresh and has not been spoken.
fn fresh_note(st: &Session, v: &Value) -> Option<String> {
    let transcript = v["transcript_path"].as_str().map(cfg::expand)?;
    // The transcript is written asynchronously, so give a just-written note one more chance.
    for attempt in 0..2 {
        let sentence = last_note(&transcript).map(|n| text::first_sentence(&n, 160)).unwrap_or_default();
        if !sentence.is_empty() && !st.seen(&sentence) {
            return Some(sentence);
        }
        if attempt == 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    None
}

/// Claude's text as it appears on screen, a paragraph or so at a time (docs/spike-2.0.md).
/// Every line it wrote for the ear is handed on to be spoken at once, long before the turn
/// ends, and shown without its delivery cues. A line can arrive in two pieces, so what is unfinished is kept until its end comes.
fn display(st: &Session, v: &Value) -> i32 {
    if helper(v) {
        return 0; // a subagent's words are for Claude, not for the user
    }
    let _ = fs::write(st.path("md"), ""); // this Claude Code shows its text to hooks
    let (id, delta) = (v["message_id"].as_str().unwrap_or(""), v["delta"].as_str().unwrap_or(""));
    // The cues in a spoken line are for the voice: the screen shows the line without them,
    // while it streams too (cues.rs). Every other piece of text is shown as it was written.
    let shown = crate::cues::hide(delta);
    if shown != delta {
        out!("{}", json!({ "hookSpecificOutput": { "hookEventName": "MessageDisplay", "displayContent": shown } }));
    }
    let kept = fs::read_to_string(st.path("part")).unwrap_or_default();
    let mut text = kept.split_once('\n').filter(|(of, _)| *of == id).map_or(String::new(), |(_, part)| part.to_string());
    text.push_str(delta);
    let whole = if v["final"] == true { text.len() } else { text.rfind('\n').map_or(0, |i| i + 1) };
    let _ = if whole == text.len() { fs::remove_file(st.path("part")) } else { fs::write(st.path("part"), format!("{id}\n{}", &text[whole..])) };
    // A session not in front is silent while it works: its lines are left unclaimed, and
    // the closing one is said by the Stop hook with its name before it.
    let front = crate::fleet::in_front(st);
    let lines: Vec<String> = if front { text::spoken_lines(&text[..whole]).into_iter().filter(|l| st.claim(l)).collect() } else { Vec::new() };
    if !lines.is_empty() {
        live::say_soon(st, &lines); // first: the voice is what is waited for
    }
    keep_message(st, id, delta, v["final"] == true);
    0
}

/// Claude's message, put together from what is shown of it, a paragraph at a time, and
/// kept in the record when it is whole (record.rs). A message that never said it was whole
/// is kept as it stood when the next one began.
fn keep_message(st: &Session, id: &str, delta: &str, last: bool) {
    let cfg = Cfg::load();
    if !record::on(&cfg) {
        return;
    }
    let path = st.path("msg");
    let kept = fs::read_to_string(&path).unwrap_or_default();
    let (of, so_far) = kept.split_once('\n').unwrap_or(("", ""));
    if !of.is_empty() && of != id {
        keep_whole(st, &cfg, "display", of, so_far, None);
    }
    let text = if of == id { format!("{so_far}{delta}") } else { delta.to_string() };
    if last {
        let _ = fs::remove_file(&path);
        keep_whole(st, &cfg, "display", id, &text, None);
    } else if let Ok(mut f) = crate::os::private_file(&path, false) {
        let _ = write!(f, "{id}\n{text}");
    }
}

/// One whole message of Claude's into the record, with the lines of it read aloud: its 🔊
/// lines, or `opening` for a reply that had none and was read from its start. None while muted.
fn keep_whole(st: &Session, cfg: &Cfg, via: &str, id: &str, text: &str, opening: Option<&str>) {
    let spoken = match opening {
        _ if crate::surface::muted(st) => Vec::new(),
        Some(o) if !o.trim().is_empty() => vec![o.trim().to_string()],
        _ => text::spoken_lines(text),
    };
    // As the voice was sent them: with their cues, or without for a voice that reads none.
    let spoken: Vec<String> = spoken.iter().map(|l| engines::sent(cfg, l)).collect();
    record::assistant(st, cfg, via, id, text, &spoken);
}

/// Is this the event of a helper agent (a subagent), not of Claude itself?
fn helper(v: &Value) -> bool {
    v.get("agent_id").is_some_and(|a| !a.is_null())
}

/// Progress narration: say the first sentence of what Claude just wrote before it acts.
/// When it wrote nothing, say what the tool call itself is doing (live.rs).
fn narrate(st: &Session, cfg: &Cfg, v: &Value) -> i32 {
    // A subagent's tools fire this hook too. Its step is weighed while the turn it belongs
    // to is in progress; one that works on in the background after the turn has ended is
    // not heard at all, and does not make the session look busy (`still_working`).
    if helper(v) {
        if st.still_working() && cfg.on("narrate_tools") && st.asking().is_none() {
            live::narrate_tool(st, cfg, v);
        }
        return 0;
    }
    st.set_working(true);
    // Where Claude Code shows its text to hooks, the lines Claude wrote for the ear have
    // been spoken already (`display`), and the rest was written for the screen.
    if st.path("md").exists() {
        if cfg.on("narrate_tools") && st.asking().is_none() {
            live::narrate_tool(st, cfg, v);
        }
        return 0;
    }
    let recent = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|e| e < Duration::from_secs(4)));
    if recent(&st.path("narr")) {
        return 0; // one voice-over every few seconds is company; more is chatter
    }
    if st.asking().is_some() {
        return 0; // the answer to a side question comes before any narration
    }
    let note = if cfg.on("narrate") { fresh_note(st, v) } else { None };
    let Some(sentence) = note else {
        if cfg.on("narrate_tools") {
            live::narrate_tool(st, cfg, v);
        }
        return 0;
    };
    let event = crate::surface::Event { kind: crate::surface::Kind::Note, detail: &sentence, helper: false, weighty: false, front: crate::fleet::in_front(st) };
    if !crate::surface::wanted(st, cfg, v["transcript_path"].as_str(), &event) {
        let _ = crate::os::touch(&st.path("narr")); // not asked about again for the next few seconds
        return 0;
    }
    // Claude's own words are worth a moment's wait for an acknowledgement to finish.
    let Some(_voice) = Lock::wait(VOICE, Duration::from_secs(4)) else { return 0 };
    if st.said(&sentence) {
        return 0;
    }
    let _ = crate::os::touch(&st.path("narr"));
    st.voiced();
    // A side answer that becomes ready meanwhile cuts the narration short.
    engines::speak(cfg, &mut None, &sentence, cfg.fixed_lang().or_else(|| st.lang()), &mut || crate::stopping() || st.asking() == Some(true));
    st.voiced();
    0
}

/// Claude finished (or failed): speak the outcome, then listen for the answer.
fn turn(st: &Session, cfg: &Cfg, v: &Value, failed: bool) -> i32 {
    st.set_working(false);
    ask::close(st);
    let _ = fs::remove_file(st.path("halt")); // a "stop" is over when the turn is
    let cwd = v["cwd"].as_str().unwrap_or("");
    st.set_on(true, cwd); // also marks the session as alive
    let lang = cfg.fixed_lang().or_else(|| st.lang());
    // Older Claude Code versions do not pass the reply; the transcript usually has it.
    let from_transcript = || v["transcript_path"].as_str().and_then(|p| last_note(&cfg::expand(p)));
    let reply = v["last_assistant_message"].as_str().map(str::to_string).or_else(from_transcript).unwrap_or_default();
    let reply = reply.as_str();
    // The lines Claude wrote for the ear. Those spoken while the reply was still being
    // written are not said again; a reply with none is read from its opening, as before.
    let lines = text::spoken_lines(reply);
    let heard = !failed && !lines.is_empty();
    let mut say = if failed {
        t(lang, Msg::ApiError).to_string()
    } else if lines.is_empty() {
        text::spoken(reply, cfg.num("speak_chars", 80.0, 2000.0) as usize, t(lang, Msg::More))
    } else {
        // Lines said as one utterance get a beat between them; a voice that reads no cues
        // hears the sentence break instead (cues.rs).
        let claimed: Vec<String> = lines.into_iter().filter(|l| st.claim(l)).collect();
        claimed.join(&format!(" {} ", crate::cues::PAUSE))
    };
    // The reply, whole, into the record. Read from its opening when it had no line for the ear.
    if !failed {
        keep_whole(st, cfg, "stop", "", reply, (!heard).then_some(say.as_str()));
    }
    if !failed {
        st.said(&text::first_sentence(reply, 160)); // so narration never repeats the reply's opening
    }
    // A session not in front says only its closing line, with its name before it, and only
    // when no other session spoke up unasked in the last 20 seconds (fleet.rs). The front
    // session is not named. A line not said stays news for "what needs me?", and the session
    // in front says it in a quiet moment (listen.rs). Said or not, the microphone stays
    // where it is: "take me there" moves the voice here (front.rs).
    let prefix = crate::fleet::prefix(st);
    if let Some(name) = &prefix {
        if !say.is_empty() && crate::fleet::unprompted_slot() {
            say = format!("{name}: {say}");
            crate::fleet::announced(&st.sid);
        } else {
            say.clear();
        }
    }
    crate::standby::start("a voice session finished a turn");
    // Voice mode ends with this reply: Claude wrote the 🔇 line, or ran `parley off` mid-turn.
    let bye = !failed && (text::wants_off(reply) || st.path("bye").exists());
    // (A reply that ends voice mode is never followed by a question: the listener leaves first.)
    let ask_follow = !failed && !cwd.is_empty() && follow::should_ask(cfg, &follow::project(Path::new(cwd)));
    live::said_all(st); // whatever is still being read aloud comes before the reply's end and the user's turn
    let say = if crate::surface::muted(st) { String::new() } else { say };
    if crate::cues::has(&say) && engines::cues_heard(cfg) {
        log("the reply's closing words carry a cue"); // that one was used, never the words
    }
    if !say.is_empty() {
        crate::fleet::seen(st);
    }
    // Not in front and nothing said: the floor stays with the session in front, or the standby.
    if prefix.is_some() && say.is_empty() && !bye {
        log("a session not in front finished: its closing line waits for \"what needs me?\"");
        return 0;
    }
    converse(st, cfg, Mode::Turn, Some(say), &Brief { transcript: v["transcript_path"].as_str(), cwd, bye, ask_follow, heard })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_timestamps() {
        assert_eq!(epoch("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(epoch("2026-11-28T11:45:12.345Z"), Some(1_795_866_312));
        assert_eq!(epoch("2024-02-29T23:59:59Z"), Some(1_709_251_199));
        assert_eq!(epoch("not a date"), None);
        assert_eq!(epoch(""), None);
    }

    #[test]
    fn session_ids_cannot_escape_the_state_directory() {
        assert_eq!(Session::new("../../etc/passwd").unwrap().sid, "etcpasswd");
        assert_eq!(Session::new("00893aaf-19fa-41d2-8238-13269b9b3ca0").unwrap().sid, "00893aaf-19fa-41d2-8238-13269b9b3ca0");
        assert!(Session::new("").is_none() && Session::new("/// ..").is_none());
    }
}
