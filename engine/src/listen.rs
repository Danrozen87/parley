//! The listener: speak a reply, then hear the user out and decide where their words go.
//!
//! When it is the user's turn, whatever they say is their answer and goes to Claude. While
//! Claude works, `route.rs` sorts each sentence: a side question is answered aloud, a
//! steer wakes Claude at its next step, a "when you're done" is held in this process's
//! memory until the turn ends, and a "stop" makes the guard refuse Claude's next tool call.
//! Each of those is confirmed by a short spoken receipt, and for a few seconds after it a
//! word such as "now" or "cancel" moves or drops what was just said.
//!
//! A message held for the end of the turn lives in memory only, and is handed over by this
//! process exiting with code 2 when the Stop hook asks for it. What was said, and where it
//! went, is kept in the session's record (record.rs) unless `record = off`. A sentence that
//! is held back as not meant for Claude gets a soft sound and a mark in the strip, and can
//! be sent after all: the name or a "yes" right after it, "you missed that" later, or a
//! click on the mark.

use crate::audio::{self, Chime, Got, Mic, Speaker, Why};
use crate::cfg::{log, state_dir, t, Cfg, Msg};
use crate::engines::{self, Spoke};
use crate::hooks::{self, Lock, Session, NOTE, VOICE};
use crate::route::{self, Local, Reply, Route};
use crate::stream::Turn;
use crate::vad::{Deaf, Ev, Vad};
use crate::{ask, follow, lane, live, record, side, text};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// Say one of parley's own notices, never over another voice.
pub fn notice(st: &Session, cfg: &Cfg, spk: &mut Option<Speaker>, lang: Option<&str>, msg: Msg) {
    say_fixed(st, cfg, spk, lang, msg, "notice");
}

/// One of parley's fixed phrases, said and kept in the record as what it was (record.rs).
/// An empty `kind` keeps nothing.
fn say_fixed(st: &Session, cfg: &Cfg, spk: &mut Option<Speaker>, lang: Option<&str>, msg: Msg, kind: &str) {
    let Some(_voice) = Lock::wait(VOICE, hooks::VOICE_WAIT) else { return log("a notice was not said: another voice did not finish") };
    st.voiced();
    let spoke = engines::speak_fixed(cfg, spk, t(lang, msg), lang, &mut crate::stopping);
    st.voiced();
    if spoke != Spoke::Failed && !kind.is_empty() {
        record::parley(st, cfg, kind, t(lang, msg));
    }
}

/// Voice mode off, by voice: kept with the words that did it, named in the log with how it
/// came, and said aloud on a speaker opened afresh, so that an output that slept through a
/// long quiet is woken first (`Speaker::lead_in`). For ten minutes the strip then offers the
/// way back on (`<session>.offvoice`: until when, and the session's directory).
fn voice_off(st: &Session, cfg: &Cfg, spk: &mut Option<Speaker>, lang: Option<&str>, said: &str, how: &str) -> i32 {
    let cwd = fs::read_to_string(st.path("on")).unwrap_or_default();
    record::switch_heard(st, cfg, "voice-off", "voice", said);
    log(&format!("voice mode switched off by voice, {how}"));
    st.set_on(false, "");
    *spk = None;
    let spoke = {
        let _voice = Lock::wait(VOICE, hooks::VOICE_WAIT);
        st.voiced();
        let spoke = engines::speak_fixed(cfg, spk, t(lang, Msg::Off), lang, &mut crate::stopping);
        st.voiced();
        spoke
    };
    if spoke != Spoke::Failed {
        record::parley(st, cfg, "notice", t(lang, Msg::Off));
    }
    log(if spoke == Spoke::Failed { "\"voice mode off\" could not be said: no voice worked" } else { "\"voice mode off\" was said" });
    st.set_on(false, ""); // the notice left its own mark
    let until = record::now_ms() + OFF_SHOWN.as_millis() as u64;
    let _ = fs::write(st.path("offvoice"), format!("{until}\n{}", cwd.trim()));
    // Asleep, not gone: the standby listens for "Claude, wake up" (standby.rs).
    crate::standby::start("voice mode went off by voice");
    0
}

/// "Switch voice mode off?", in the user's language: worded by the small model when it
/// answers in time, the fixed question otherwise.
fn ask_off(st: &Session, cfg: &Cfg, ears: &mut Ears, lang: Option<&str>, said: &str) {
    let budget = lane::budget(cfg).min(Duration::from_millis(1200));
    let written = if lane::wanted(cfg) { lane::off_question(st, said, lang, budget) } else { None };
    log(&format!(
        "heard \"voice off\" without the name: asked whether to switch off, {}",
        if written.is_some() { "in the model's words" } else { "in the fixed words" }
    ));
    let line = written.unwrap_or_else(|| t(lang, Msg::OffAsk).to_string());
    let Some(_voice) = Lock::wait(VOICE, hooks::VOICE_WAIT) else { return };
    st.voiced();
    let spoke = engines::speak(cfg, &mut ears.spk, &line, lang, &mut crate::stopping);
    st.voiced();
    if spoke != Spoke::Failed {
        record::parley(st, cfg, "notice", &line);
    }
    ears.settle();
}

/// One utterance's row in the record: the words as they were transcribed, and where they
/// went. Written when the pass of the loop that heard them is done with them, whichever way
/// it left; `route` empty means the row is written elsewhere (held back, or still waiting
/// for a second look) or not at all.
struct Said<'a> {
    st: &'a Session,
    cfg: &'a Cfg,
    text: String,
    route: &'static str,
}

impl Said<'_> {
    /// Write the row now, before what it sets off is recorded (a switch, say).
    fn keep(&mut self) {
        if !self.route.is_empty() {
            record::user(self.st, self.cfg, "spoken", &self.text, self.route);
            self.route = "";
        }
    }
}

impl Drop for Said<'_> {
    fn drop(&mut self) {
        self.keep();
    }
}

/// Where a route takes the words, as the record names it.
fn route_named(route: &Route) -> &'static str {
    match route {
        Route::Ignore => "",
        Route::Arm | Route::ArmAside => record::route::WAKE,
        Route::Steer(_) => record::route::DELIVERED,
        Route::Queue(_) => record::route::QUEUED,
        Route::Aside(_) => record::route::SIDE,
        Route::Stop => record::route::STOP,
    }
}

/// Record which microphone this session listens on, once per change, and say so once per
/// session when it is a headset's own: the user should know why everything sounds like a
/// call. `aloud` is false where a notice would be out of place (a background listener, or
/// a user who is already talking).
fn note_mic(st: &Session, cfg: &Cfg, spk: &mut Option<Speaker>, lang: Option<&str>, mic: &Mic, aloud: bool) {
    let story = mic.plan.story();
    if fs::read_to_string(st.path("mic")).ok().as_deref() != Some(story.as_str()) {
        let _ = fs::write(st.path("mic"), &story);
        log(&format!("microphone: {story}"));
    }
    if mic.plan.why == Why::HeadsetOnly && aloud && !st.path("callwarn").exists() {
        let _ = crate::os::touch(&st.path("callwarn"));
        log(&format!("{} is the only microphone, so the headset runs in call quality while parley listens", mic.plan.name));
        notice(st, cfg, spk, lang, Msg::CallQuality);
    }
}

fn chime(cfg: &Cfg, spk: &mut Option<Speaker>, kind: Chime) {
    if cfg.on("chimes") {
        if let Some(s) = engines::speaker(spk, cfg) {
            s.chime(kind);
        }
    }
}

/// Wait out any sound parley is still making, then forget what the microphone heard of it.
fn settle(spk: &Option<Speaker>, mic: &Option<Mic>, vad: &mut Vad) {
    if let Some(s) = spk {
        s.finish(&mut || false);
    }
    if let Some(m) = mic {
        m.drain();
    }
    vad.reset();
}

fn chime_and_settle(cfg: &Cfg, spk: &mut Option<Speaker>, kind: Chime, mic: &Option<Mic>, vad: &mut Vad) {
    chime(cfg, spk, kind);
    settle(spk, mic, vad);
}

/// True when the hook this process serves has nobody left to report to: its parent is
/// gone, or nobody holds the other end of stderr (os.rs).
fn orphaned(parent: u32) -> bool {
    !FREE.load(std::sync::atomic::Ordering::Relaxed) && crate::os::orphaned(parent)
}

/// This listener has no hook behind it (`parley floor`): nobody's leaving orphans it, and
/// what it hears can reach Claude only through the strip.
static FREE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Entry point for `parley floor`: an open floor for a session whose voice mode was just
/// switched back on from the strip (`parley switch <session> on`), while Claude waits and
/// no hook is there to listen. It says that voice mode is on, and what the user says next
/// goes to Claude as a message of their own, through the strip's inbox. It ends as any
/// open floor does (`idle_minutes`), or when the words have gone.
pub fn floor_run() -> i32 {
    let mut input = String::new();
    if std::io::Read::read_to_string(&mut std::io::stdin(), &mut input).is_err() {
        return 0;
    }
    let Some(st) = serde_json::from_str::<serde_json::Value>(&input).ok().and_then(|v| v["sid"].as_str().and_then(Session::new)) else { return 0 };
    if !st.on() {
        return 0;
    }
    FREE.store(true, std::sync::atomic::Ordering::Relaxed);
    crate::os::watchdog(Duration::from_secs(12 * 3600)); // whatever else happens, this process ends
    let cfg = Cfg::load();
    let v: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    let lang = cfg.fixed_lang().or_else(|| v["lang"].as_str().and_then(text::lang2)).or_else(|| st.lang());
    if let Some(l) = lang.filter(|_| cfg.fixed_lang().is_none()) {
        let _ = fs::write(st.path("lang"), l);
    }
    let cwd = fs::read_to_string(st.path("on")).unwrap_or_default();
    // Woken from the standby, with its sign of life; or switched back on from the strip.
    let say = match v["say"].as_str().filter(|s| !s.trim().is_empty()) {
        Some(line) => {
            log("an open floor without a hook, for a session woken by voice");
            line.to_string()
        }
        None => {
            log("an open floor without a hook, after voice mode was switched on from the strip");
            t(lang, Msg::BackOn).to_string()
        }
    };
    let brief = Brief {
        transcript: fs::read_to_string(st.path("transcript")).ok().as_deref().map(|_| ""),
        cwd: cwd.trim(),
        bye: false,
        ask_follow: false,
        heard: false,
    };
    let brief = Brief { transcript: None, ..brief };
    let code = converse(&st, &cfg, Mode::Turn, Some(say), &brief);
    crate::standby::start("an open floor ended");
    code
}

/// Words another session's listener left for this one (fleet.rs, `deliver`), handed to
/// Claude at its next step as the user's, the way a steer by name is.
pub fn steer_now(st: &Session, cfg: &Cfg, words: &str, transcript: Option<&str>) -> i32 {
    log("words left for this session by voice went to Claude at its next step");
    let lang = cfg.fixed_lang().or_else(|| st.lang());
    let lead = if st.working() { Lead::Steer } else { Lead::Turn };
    deliver(st, cfg, lead, words, &[], &live::Job::pulse(st, lang, transcript))
}

/// True when this listener has no reason to exist any more: told to stop, superseded, or orphaned.
fn gone(parent: u32) -> bool {
    crate::stopping() || orphaned(parent)
}

/// Scratch audio is deleted the moment it has been transcribed. If a listener was killed
/// in that instant, its clip is still there: remove anything older than a transcription
/// could take.
fn sweep(cfg: &Cfg) {
    record::sweep(cfg);
    let Ok(dir) = fs::read_dir(state_dir()) else { return };
    for e in dir.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("utt-")) {
        if e.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > Duration::from_secs(300))) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// The room's noise floor, carried from one listener to the next for an hour.
fn remembered_floor() -> Option<f32> {
    let path = state_dir().join("floor");
    let fresh = fs::metadata(&path).and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|e| e < Duration::from_secs(3600)));
    fresh.then(|| fs::read_to_string(path).ok()?.trim().parse().ok()).flatten()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// Claude is waiting: anything the user says is their turn.
    Turn,
    /// Claude is busy: what the user says is sorted by `route.rs`.
    Work,
}

/// How the words reach Claude.
#[derive(Clone, Copy, PartialEq)]
enum Lead {
    /// The user's own turn.
    Turn,
    /// Said by name while Claude works: for now.
    Steer,
    /// Held until the turn ended.
    Held,
    /// Held back as not meant for Claude, and sent after all at the user's word.
    Missed,
}

/// The message Claude wakes to. `held` are earlier requests that were waiting for the turn
/// to end and travel along, because the process that kept them is about to exit.
fn wake_message(lead: Lead, said: &str, held: &[String]) -> String {
    let opening = match lead {
        Lead::Turn => "🎙 The user said by voice",
        Lead::Steer => "🎙 The user said by voice while you were working (adjust course now if this changes what you should do)",
        Lead::Held => "🎙 The user said by voice while you were working, and asked for it to be handled once that work was done, which is now",
        Lead::Missed => "🎙 The user said this by voice a little earlier. Parley heard it and held it back as possibly not meant for you, and the user has now said it was. Some of it may be room talk or another voice, so act only on what is plainly meant for you",
    };
    let mut m = format!("{opening}. Speech-to-text can mishear; if this is unclear or would trigger something destructive, ask before acting.\n\n{said}\n\n");
    if !held.is_empty() {
        m += &format!("Earlier, also by voice, the user asked for this to be handled when your current work is done:\n\n{}\n\n", held.join("\n\n"));
    }
    m + NOTE + "\n"
}

/// What the guard tells Claude when the user said stop.
pub const HALT: &str = "The user said \"stop\" by voice, so this tool call was not run. Do not call any more tools and do not retry this one. Say in one short line what is done and what is not, end with the 🔊 line as usual, and wait for the user.";

/// A question parley has open: for a few seconds, a short answer is taken without the name.
enum Open {
    /// "Queued for after this." Now, or cancel?
    Queued,
    /// "Stopping at the next step." Continue?
    Stopped,
    /// "Now, or after this?" With no answer, after.
    Asked(String),
    /// "Want me to open files in VS Code as I work?"
    Follow,
    /// "Switch voice mode off?", after "voice off" heard without the name: what was heard.
    Off(String),
    /// "Mute my voice?" or "Switch the microphone off?", after "be quiet" or "mic off" heard
    /// on the open floor without the name.
    Switch(Local),
    /// "Shop is waiting for you.", said here in a quiet moment: "take me there" or "switch"
    /// moves the voice to that session (front.rs, `goes`).
    News(String),
}

/// How long after another session's news, said here, "take me there" moves the voice there.
const NEWS_WAIT: Duration = Duration::from_secs(10);
/// How often "the microphone is off" is said at most, when the name is heard with it off.
const DEAF_HINT_EVERY: Duration = Duration::from_secs(120);

/// What came of a request about the sessions (front.rs): its line is said, or with this
/// session muted a sound stands for it. True when the voice moved to another session, and
/// this listener lets go (`let_go`).
fn front_done(st: &Session, cfg: &Cfg, ears: &mut Ears, lang: Option<&str>, done: &crate::front::Done) -> bool {
    if let Some(line) = &done.line {
        if crate::surface::muted(st) && !done.asks {
            ears.chime(cfg, Chime::Heard);
        } else {
            speak_line(st, cfg, ears, lang, line);
        }
        record::parley(st, cfg, "receipt", line);
    }
    done.moved
}

/// What came of a request for a project nobody has open (jobs.rs): it is acted on, and its
/// line said, or with this session muted a sound stands for it.
fn job_done(st: &Session, cfg: &Cfg, ears: &mut Ears, plan: &crate::jobs::Plan, said: &str, lang: Option<&str>) {
    let line = crate::jobs::act(cfg, plan, lang, Some(st), said);
    if crate::surface::muted(st) {
        ears.chime(cfg, Chime::Heard);
    } else {
        speak_line(st, cfg, ears, lang, &line);
    }
}

/// The voice is with another session now: this listener goes quiet and gives up the
/// microphone. Messages held for the end of the turn stay held (`keep`). A sentence held for
/// "a new project?" and let go a moment ago (`released`) goes on now, as it would have, so
/// that moving the voice never loses it.
#[allow(clippy::too_many_arguments)]
fn let_go(
    st: &Session,
    cfg: &Cfg,
    ears: Ears,
    lock: Option<Lock>,
    mut queue: Queue,
    released: Option<String>,
    working: bool,
    parent: u32,
    lang: Option<&str>,
    transcript: Option<&str>,
) -> i32 {
    log("the voice moved to another session: this listener lets go of the microphone");
    drop(ears);
    hooks::release(lock);
    if let Some(text) = released.filter(|t| queue.remove(t)) {
        let lead = if working { Lead::Steer } else { Lead::Turn };
        let held = queue.take();
        return deliver(st, cfg, lead, &text, &held, &live::Job::pulse(st, lang, transcript));
    }
    if queue.items.is_empty() {
        return 0;
    }
    keep(st, cfg, queue, parent, lang, transcript)
}

/// How long a "Switch voice mode off?" waits for its yes. With none, voice mode stays on.
const OFF_WAIT: Duration = Duration::from_secs(6);
/// How long after voice mode went off by voice the strip offers the way back on.
const OFF_SHOWN: Duration = Duration::from_secs(10 * 60);

/// Everything one listener has open: the speaker, the microphone and the turn detector.
struct Ears {
    spk: Option<Speaker>,
    mic: Option<Mic>,
    vad: Vad,
    /// The utterance being transcribed while it is spoken (stream.rs).
    turn: Turn,
}

impl Ears {
    fn settle(&mut self) {
        settle(&self.spk, &self.mic, &mut self.vad);
    }

    fn chime(&mut self, cfg: &Cfg, kind: Chime) {
        chime_and_settle(cfg, &mut self.spk, kind, &self.mic, &mut self.vad);
    }

    /// A spoken receipt, after which the microphone starts from a clean slate.
    fn say(&mut self, st: &Session, cfg: &Cfg, lang: Option<&str>, msg: Msg) {
        if cfg.on("receipts") {
            say_fixed(st, cfg, &mut self.spk, lang, msg, "receipt");
        }
        self.settle();
    }
}

/// What a hook hands the listener about its event.
pub struct Brief<'a> {
    pub transcript: Option<&'a str>,
    /// The session's working directory, which names the project for "follow".
    pub cwd: &'a str,
    /// The reply ends voice mode: speak it, then switch off instead of listening.
    pub bye: bool,
    /// Ask once, after the reply, whether to follow in VS Code.
    pub ask_follow: bool,
    /// The reply's spoken lines were read aloud as Claude wrote them.
    pub heard: bool,
}

/// The messages this listener keeps for the end of the turn, announced by a marker that
/// holds no words: the Stop hook only needs to know that somebody has something.
struct Queue<'a> {
    st: &'a Session,
    items: Vec<String>,
}

impl Queue<'_> {
    fn mark(&self) {
        let _ = if self.items.is_empty() { fs::remove_file(self.st.path("held")) } else { fs::write(self.st.path("held"), std::process::id().to_string()) };
    }

    fn push(&mut self, text: String) {
        crate::pending::add(self.st, "queued", &text);
        self.items.push(text);
        self.mark();
    }

    fn pop(&mut self) -> Option<String> {
        let last = self.items.pop();
        if let Some(text) = &last {
            crate::pending::remove_text(self.st, text);
        }
        self.mark();
        last
    }

    /// Take one message out, to go on its own. False when it is not held here.
    fn remove(&mut self, text: &str) -> bool {
        let Some(i) = self.items.iter().position(|t| t == text) else { return false };
        self.items.remove(i);
        crate::pending::remove_text(self.st, text);
        self.mark();
        true
    }

    /// Dropped without being delivered: nothing of it is pending any more.
    fn drop_all(&mut self) {
        for text in std::mem::take(&mut self.items) {
            crate::pending::remove_text(self.st, &text);
        }
        self.mark();
    }

    /// The Stop hook has spoken the reply and wants what was held.
    fn wanted(&self) -> bool {
        !self.items.is_empty() && self.st.path("deliver").exists()
    }

    fn take(&mut self) -> Vec<String> {
        let items = std::mem::take(&mut self.items);
        self.mark();
        let _ = fs::remove_file(self.st.path("deliver"));
        items
    }
}

/// The listener of this session that holds messages for the end of the turn, if it is alive.
fn holder(st: &Session) -> Option<u32> {
    let pid: u32 = fs::read_to_string(st.path("held")).ok()?.trim().parse().ok()?;
    let written = st.at("held").unwrap_or_else(std::time::SystemTime::now);
    let alive = pid != std::process::id() && crate::os::alive_since(pid, written);
    if !alive {
        let _ = fs::remove_file(st.path("held"));
    }
    alive.then_some(pid)
}

/// The turn is over and its reply has been spoken. If a listener holds messages for this
/// moment, ask for them and stand back: its exit is what wakes Claude, not ours.
fn handed_over(st: &Session) -> bool {
    if holder(st).is_none() {
        let _ = fs::remove_file(st.path("deliver"));
        return false;
    }
    let _ = crate::os::touch(&st.path("deliver"));
    let began = Instant::now();
    while st.path("held").exists() && began.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let done = !st.path("held").exists();
    if !done {
        log("a listener holds a message for the end of the turn but did not hand it over");
        let _ = fs::remove_file(st.path("deliver"));
    }
    done
}

/// Set when the user's words left as a prompt of their own (`as_prompt`): the hook then
/// ends without the exit code that would push them in a second time as its feedback.
static AS_PROMPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn left_as_prompt() -> bool {
    AS_PROMPT.load(std::sync::atomic::Ordering::Relaxed)
}

/// The user's own turn as a real message in the conversation. Where the control strip
/// runs (plugin/hooks/strip.tsx, which marks `<session>.strip` every quarter second), the
/// words are left in `<session>.inbox` under an id, and the strip submits them as a prompt
/// and answers with that id in `<session>.taken`. No strip, or no answer in a second and a
/// half (a dialog is in the way, the add-on was switched off): false, and the words go the
/// way they always did.
pub fn as_prompt(st: &Session, said: &str) -> bool {
    let fresh = st.at("strip").and_then(|at| at.elapsed().ok()).is_some_and(|age| age < Duration::from_millis(1500));
    if !fresh || said.trim().is_empty() {
        return false;
    }
    let id = format!("{:016x}", text::fnv(&format!("{:?}{}{said}", std::time::SystemTime::now(), std::process::id())));
    let _ = fs::remove_file(st.path("taken"));
    if fs::write(st.path("inbox"), format!("{id}\n{}\n", said.trim())).is_err() {
        return false;
    }
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(1500) {
        if fs::read_to_string(st.path("taken")).is_ok_and(|t| t.trim() == id) {
            log("the user's words went to Claude as a message of their own");
            // The strip submits them when Claude Code is free: until then they are pending.
            crate::pending::add(st, "prompt", said);
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = fs::remove_file(st.path("inbox"));
    log("the strip did not take the user's words in time: delivered as hook feedback");
    false
}

/// Shorter than this, an utterance says too little for its language to be told.
const SHORT_MS: usize = 1500;

/// The language of a longer utterance, kept with the two before it (`<session>.langs`).
fn note_lang(st: &Session, lang: &str) {
    let mut last: Vec<String> = fs::read_to_string(st.path("langs")).unwrap_or_default().split_whitespace().map(str::to_string).collect();
    last.push(lang.to_string());
    let from = last.len().saturating_sub(3);
    let _ = fs::write(st.path("langs"), last[from..].join(" "));
}

/// Is a word of this written in letters none of parley's five languages use (Hangul,
/// Cyrillic, Arabic, ...)? The live recogniser sometimes ends with an empty answer and no
/// language, and then the script of the words it had so far is the only sign.
fn other_script(text: &str) -> bool {
    text.chars().any(|c| c.is_alphabetic() && c as u32 > 0x024F)
}

/// The language most of the last three longer utterances were in; the newest when they differ.
fn usual_lang(st: &Session) -> Option<&'static str> {
    let last: Vec<&'static str> = fs::read_to_string(st.path("langs")).unwrap_or_default().split_whitespace().filter_map(text::lang2).collect();
    let newest = *last.last()?;
    last.iter().copied().find(|l| last.iter().filter(|o| *o == l).count() >= 2).or(Some(newest))
}

/// Write the words to Claude's end of the pipe and leave everything in order for the exit
/// that wakes it. Returns the exit code: 2 if somebody was there to read them.
fn deliver(st: &Session, cfg: &Cfg, lead: Lead, said: &str, held: &[String], job: &live::Job) -> i32 {
    crate::fleet::used();
    // On the user's own turn the words can be a message of their own. The prompt they become
    // starts the turn, and its hook does what the lines below do for the other way.
    let floor = matches!(lead, Lead::Turn) || (matches!(lead, Lead::Missed) && !st.working());
    if floor && held.is_empty() && as_prompt(st, said) {
        let _ = fs::remove_file(st.path("halt"));
        AS_PROMPT.store(true, std::sync::atomic::Ordering::Relaxed);
        return 2;
    }
    // With no hook behind this listener, the strip was the only way to Claude: the words are
    // held back instead, for a click on the strip's mark or "you missed that".
    if FREE.load(std::sync::atomic::Ordering::Relaxed) {
        record::room(st, cfg, said, "no strip to take it");
        log("the user's words could not reach Claude: no hook to hand them to, and the strip did not take them; held back");
        return 0;
    }
    // If nobody holds that end any more there is nobody to wake, and that is not an error.
    // The reply mode, when there is one to state, goes at the end of the note (replies.rs).
    let message = format!("{}{}\n", wake_message(lead, said, held).trim_end(), crate::replies::note(st, cfg));
    if std::io::stderr().write_all(message.as_bytes()).is_err() {
        return 0;
    }
    // On its way: shown in grey in the strip until it arrives (pending.rs). Words held for
    // the end of the turn are there already.
    if !said.trim().is_empty() && !matches!(lead, Lead::Held) {
        crate::pending::add(st, "sent", said);
    }
    // Claude is about to work. New words replace an earlier "stop", and begin a turn in
    // which nothing has been said yet.
    let _ = fs::remove_file(st.path("halt"));
    st.new_turn();
    st.set_working(true);
    live::spawn(cfg, job);
    2
}

/// The sentences held back, as one message, oldest first.
fn joined(held: &[record::Row]) -> String {
    held.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join("\n\n")
}

fn mark_sent(st: &Session, held: &[record::Row]) {
    for r in held {
        record::mark_sent(st, &r.id);
    }
    // How many, never what.
    log(&format!("passed on {} sentence(s) that had been held back, at the user's word", held.len()));
}

/// Pass on what was held back as not meant for Claude: on an open floor as a message of
/// the user's own, while Claude works as feedback that says where it comes from. None when
/// nothing is left to pass on.
fn recover(st: &Session, cfg: &Cfg, queue: &mut Queue, lang: Option<&str>, transcript: Option<&str>) -> Option<i32> {
    let held = record::held(st, cfg, record::HELD_MINUTES);
    if held.is_empty() {
        return None;
    }
    mark_sent(st, &held);
    let items = queue.take();
    Some(deliver(st, cfg, Lead::Missed, &joined(&held), &items, &live::Job { receipt: Some(Msg::Passing), ..live::Job::pulse(st, lang, transcript) }))
}

/// The strip's `x` on a grey message (`parley switch <session> drop`): this session's
/// listener drops the newest message it holds for later; with no listener, the words
/// another session left here are dropped.
pub fn drop_asked(st: &Session, cfg: &Cfg) {
    if holder(st).is_some() {
        let _ = crate::os::touch(&st.path("drop"));
        return;
    }
    if let Some(words) = crate::fleet::take_steer(st) {
        crate::pending::remove_text(st, &words);
        record::switch_heard(st, cfg, "dropped", "strip", &words);
    }
}

/// A sentence was held back as not meant for Claude: kept in the record with why, and
/// nothing more. It is not shown and makes no sound; "Claude, you missed that" passes it on.
fn hold(st: &Session, cfg: &Cfg, said: &str, why: &str, strangers: &mut u32) {
    record::room(st, cfg, said, why);
    *strangers += 1;
}

/// The words are on their way to Claude: the got-it sound (unless it is playing already),
/// heard out before the process exits, and the room's noise floor kept for the next listener.
fn landed(cfg: &Cfg, ears: &mut Ears, chime_now: bool, code: i32) -> i32 {
    if code == 2 {
        if chime_now {
            chime(cfg, &mut ears.spk, Chime::Heard);
        }
        ears.settle(); // let the chime finish before the process exits
        if ears.vad.settled() {
            let _ = fs::write(state_dir().join("floor"), format!("{:.1}", ears.vad.floor_db()));
        }
    }
    code
}

/// Words that go on as they would have, with what was held for the end of the turn: a
/// steer while Claude works, the user's turn otherwise.
fn send_on(cfg: &Cfg, ears: &mut Ears, queue: &mut Queue, working: bool, text: &str, lang: Option<&str>, transcript: Option<&str>) -> i32 {
    let st = queue.st;
    let lead = if working { Lead::Steer } else { Lead::Turn };
    let held = queue.take();
    let code = deliver(st, cfg, lead, text, &held, &live::Job::pulse(st, lang, transcript));
    landed(cfg, ears, false, code)
}

/// Say a line in parley's own voice, never over another, and listen afresh after it.
fn speak_line(st: &Session, cfg: &Cfg, ears: &mut Ears, lang: Option<&str>, line: &str) {
    let Some(voice) = Lock::wait(VOICE, hooks::VOICE_WAIT) else { return };
    st.voiced();
    engines::speak(cfg, &mut ears.spk, line, lang, &mut crate::stopping);
    st.voiced();
    drop(voice);
    ears.settle();
}

/// Asked to give up the microphone while holding messages for the end of the turn: keep
/// them, in silence, until the Stop hook asks. A signal delivers them early rather than lose them.
fn keep(st: &Session, cfg: &Cfg, mut queue: Queue, parent: u32, lang: Option<&str>, transcript: Option<&str>) -> i32 {
    let began = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(50));
        if orphaned(parent) {
            return 0;
        }
        if fs::remove_file(st.path("drop")).is_ok() {
            if let Some(text) = queue.pop() {
                record::switch_heard(st, cfg, "dropped", "strip", &text);
            }
            if queue.items.is_empty() {
                return 0;
            }
        }
        if !st.on() || began.elapsed() > Duration::from_secs(55 * 60) {
            log("a message held for the end of the turn was dropped: voice mode went off, or the turn never ended");
            queue.drop_all();
            return 0;
        }
        if queue.wanted() || crate::stopping() {
            let items = queue.take();
            return deliver(st, cfg, Lead::Held, &items.join("\n\n"), &[], &live::Job::pulse(st, lang, transcript));
        }
    }
}

/// Speak `say` if given, then listen until the user has said something for Claude.
/// Returns the process exit code: 2 delivers stderr to Claude, 0 ends quietly.
pub fn converse(st: &Session, cfg: &Cfg, mode: Mode, say: Option<String>, brief: &Brief) -> i32 {
    let transcript = brief.transcript;
    // One session is in front, and the words go to it (front.rs). While its own listener has
    // the microphone, a session behind it says its closing line and takes the microphone only
    // when nobody has it, and while it works does not listen at all, so that the voice, once
    // moved away, stays away. With nobody listening, a session at work listens as it always
    // did: "Claude, stop" must always be able to reach it (fleet.rs, `behind`).
    let behind = crate::fleet::behind(st);
    // Is Claude at work? Asked afresh each time: a turn can begin or end while this listens.
    let at_work = || mode == Mode::Work || st.working();
    let lock = match mode {
        Mode::Turn if behind => hooks::try_mic(&st.sid),
        Mode::Turn => hooks::take_mic(&st.sid),
        Mode::Work if behind => None,
        // Someone already listens: fine. The standby is not someone: it steps aside, and so
        // does a session behind this one that took the microphone while it was free, unless
        // it is asking one of Claude Code's prompts aloud.
        Mode::Work => hooks::try_mic(&st.sid).or_else(|| {
            hooks::mic_holder()
                .filter(|(_, sid)| sid == crate::standby::SID || (*sid != st.sid && Session::new(sid).is_some_and(|other| !ask::open(&other))))
                .and_then(|_| hooks::take_mic(&st.sid))
        }),
    };
    sweep(cfg);
    // A turn's reply is spoken even if the microphone cannot be had; a working listener
    // has nothing to do without it.
    if lock.is_none() && mode == Mode::Work {
        return 0;
    }
    // Words another session's listener left for this one while it waited (fleet.rs).
    if let Some(words) = crate::fleet::take_steer(st) {
        let lang = cfg.fixed_lang().or_else(|| st.lang());
        let lead = if at_work() { Lead::Steer } else { Lead::Turn };
        return deliver(st, cfg, lead, &words, &[], &live::Job::pulse(st, lang, transcript));
    }
    let parent = crate::os::parent();
    let mut lang = cfg.fixed_lang().or_else(|| st.lang());
    let mut ears = Ears { spk: None, mic: None, vad: Vad::from_cfg(cfg, remembered_floor()), turn: Turn::default() };
    let mut over: Option<Vec<i16>> = None;
    let say = say.filter(|s| !s.trim().is_empty());
    if let Some(say) = &say {
        match speak_reply(st, cfg, &mut ears, say, lang, parent, lock.is_some() && !brief.bye) {
            Some(said) => over = said,
            None => return 0,
        }
    }
    let barged = over.is_some();

    // Claude ended voice mode in its reply: the line has been heard, now the goodbye.
    if brief.bye {
        if say.is_none() && !brief.heard {
            notice(st, cfg, &mut ears.spk, lang, Msg::Off);
        }
        chime(cfg, &mut ears.spk, Chime::Sleep);
        settle(&ears.spk, &None, &mut ears.vad);
        st.set_on(false, "");
        log("voice mode was switched off by the reply's 🔇 line");
        return 0;
    }
    // Something was held for this moment: whoever holds it wakes Claude with it.
    if mode == Mode::Turn && handed_over(st) {
        return 0;
    }
    if lock.is_none() {
        return 0;
    }
    if ears.mic.is_none() {
        match Mic::open(cfg) {
            Ok(m) => ears.mic = Some(m),
            Err(e) => return mic_failed(st, cfg, &mut ears.spk, lang, &e),
        }
    }
    if let Some(m) = &ears.mic {
        note_mic(st, cfg, &mut ears.spk, lang, m, mode == Mode::Turn && !barged);
    }
    // The first time anything is kept in a record, the user hears so, once.
    if !barged && !crate::surface::muted(st) && record::first_notice(cfg, st) {
        log("told the user, once, that what is said aloud is kept in a record");
        let days = (cfg.num("record_days", 1.0, 365.0) as u32).to_string();
        speak_line(st, cfg, &mut ears, lang, &t(lang, Msg::RecordNotice).replace("{}", &days));
    }
    Turn::wanted(cfg);
    lane::ensure(st, cfg); // warm by the time a sentence needs its second look
    let root = follow::project(Path::new(brief.cwd));
    let mut window: Option<(Open, Instant)> = None;
    if brief.ask_follow && !barged {
        follow::asked(&root);
        notice(st, cfg, &mut ears.spk, lang, Msg::FollowAsk);
        window = Some((Open::Follow, Instant::now() + Duration::from_secs(20)));
    }
    if !barged && mode == Mode::Turn {
        ears.chime(cfg, Chime::Ready);
    }

    // How long to keep listening with nothing happening: since the reply for a turn
    // listener, since Claude's last tool call for a working one (an interrupted turn fires
    // no Stop hook, so a working listener has to notice by itself that the work ended).
    let limit = Some(cfg.num("idle_minutes", 0.0, 700.0)).filter(|m| *m > 0.0).map(|m| Duration::from_secs_f64(m * 60.0));
    let last_tool_call = || fs::metadata(st.path("work")).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
    // After a reply the floor is open: whatever the user says next is their answer. It does
    // not stay open for ever, or a phone call an hour later would be taken for instructions.
    let reply_window =
        Some(cfg.num("reply_window_s", 0.0, 86_400.0)).filter(|w| *w > 0.0 && mode == Mode::Turn && cfg.get("wake") != "never").map(Duration::from_secs_f64);
    let undo = Duration::from_secs_f64(cfg.num("undo_s", 0.0, 60.0));
    let follow_up = Duration::from_secs_f64(cfg.num("follow_up_s", 0.0, 120.0));
    let mut floor_open = true;
    let wake_words = cfg.list("wake_words");
    let (mut opened, mut checked, mut last_frame) = (Instant::now(), Instant::now(), Instant::now());
    let (mut deaf, mut reopened, mut stt_failures) = (Deaf::default(), 0u32, 0u32);
    let (mut muted_until, mut armed_until, mut marked) = (Instant::now(), Instant::now(), Instant::now());
    // After a bare "by the way", until when the next sentence may be the side question.
    let mut primed_until = Instant::now();
    // When the sentence being heard began: a window counts if it was open then, however
    // long the sentence that followed.
    let mut began_speaking = Instant::now();
    // When speech last ended, whatever it was: the idle cap counts from here too.
    let mut last_heard = Instant::now();
    // When the user last said something to Claude or to parley: the reply window counts
    // from here too, so a floor stays open while the user keeps talking to it.
    let mut spoke_to_us = Instant::now();
    let mut queue = Queue { st, items: Vec::new() };
    // A sentence held for "a new project?" and let go when the words heard after it were no
    // answer: in `queue`, so that it travels with those words if they go to Claude, and sent
    // on its own once the room is quiet if they did not (new_project.rs).
    let mut released: Option<String> = None;
    // Sentences in a row that were not for parley. After two, the room is a television or a
    // meeting, and the tick stays quiet until somebody speaks to parley again.
    let mut strangers = 0u32;
    // Sound checks answered in a row, and when the last one was heard: a broadcast that
    // says "hello" again and again gets two answers and no more.
    let mut checks = (0u32, Instant::now());
    // Second looks still waiting for their answer (lane.rs): a late "steer" is acted on.
    let mut pending: Vec<lane::Pending> = Vec::new();
    // The input ended (only a recording does).
    let mut ended = false;
    // Was the microphone switched off at the last look? A click on the strip switches it on
    // as the spoken "mic on" does, and is noticed here.
    let mut was_deaf = crate::surface::deaf(st);
    // The settings to transcribe with while the microphone is switched off (below).
    let mut deaf_cfg: Option<Cfg> = None;
    let mut lock = lock;
    // When another session's news was last looked for (fleet.rs, `untold`).
    let mut news_checked = Instant::now();
    loop {
        // One of Claude Code's prompts is being asked aloud and wants the microphone for its
        // answer (ask.rs). Lend it, and listen again the moment the prompt is answered: the
        // command that was just approved may run for minutes, and "Claude, stop" must be heard.
        if mode == Mode::Work && hooks::yielded() && ask::open(st) && !orphaned(parent) {
            if lend_mic(st, cfg, &mut ears, &mut lock, parent) {
                (last_frame, checked) = (Instant::now(), Instant::now());
                continue;
            }
            if queue.items.is_empty() {
                return 0;
            }
            return keep(st, cfg, queue, parent, lang, transcript);
        }
        if gone(parent) {
            // A newer turn wants the microphone. Messages held for the end of this one stay.
            if !queue.items.is_empty() && hooks::yielded() && !orphaned(parent) {
                drop(ears);
                hooks::release(lock.take());
                return keep(st, cfg, queue, parent, lang, transcript);
            }
            queue.take();
            return 0;
        }
        if queue.wanted() {
            let items = queue.take();
            return deliver(st, cfg, Lead::Held, &items.join("\n\n"), &[], &live::Job::pulse(st, lang, transcript));
        }
        // A second look that ran past its budget has its answer now. Meant for Claude: it is
        // handled as it would have been in time. Anything else, or nothing: held back.
        if let Some(i) = pending.iter_mut().position(|p| p.answered()) {
            let late = pending.remove(i);
            let said = late.said.clone();
            match late.verdict() {
                Ok(_) if crate::surface::deaf(st) => {}
                Ok(found) => {
                    strangers = 0;
                    let found = match found {
                        Route::Aside(q) if side::engine(cfg).is_none() => Route::Steer(q),
                        other => other,
                    };
                    if matches!(found, Route::Steer(_) | Route::Queue(_) | Route::Aside(_)) {
                        record::user(st, cfg, "spoken", &said, route_named(&found));
                    }
                    match found {
                        Route::Aside(question) => {
                            side::spawn(st, lang, &question, transcript);
                            ears.chime(cfg, Chime::Heard);
                        }
                        Route::Queue(text) => {
                            queue.push(text);
                            ears.say(st, cfg, lang, Msg::Queued);
                            window = Some((Open::Queued, Instant::now() + undo));
                        }
                        Route::Steer(text) => {
                            let working = at_work();
                            let (lead, receipt) = if working { (Lead::Steer, Some(Msg::Passing)) } else { (Lead::Turn, None) };
                            let held = queue.take();
                            let code = deliver(st, cfg, lead, &text, &held, &live::Job { st, lang, said: "", prev: say.as_deref(), transcript, receipt });
                            return landed(cfg, &mut ears, true, code);
                        }
                        _ => {}
                    }
                }
                Err(why) if !crate::surface::deaf(st) => {
                    log("ignored speech that was not addressed to Claude");
                    hold(st, cfg, &said, why, &mut strangers);
                }
                Err(_) => {}
            }
            continue;
        }
        if checked.elapsed() > Duration::from_millis(500) {
            checked = Instant::now();
            if !st.on() {
                queue.take();
                return 0;
            }
            // "Are you asking me to create a new project?" had no answer: the sentence it held
            // goes to Claude as it would have, word for word (new_project.rs).
            if let Some((_, rest, _)) = (!ears.vad.talking()).then(|| crate::new_project::expired(Some(&st.sid))).flatten() {
                return send_on(cfg, &mut ears, &mut queue, at_work(), &rest, lang, transcript);
            }
            // A sentence let go after words that were no answer, which did not take it along:
            // it goes on now, as it would have.
            if let Some(text) = released.take_if(|_| !ears.vad.talking()).filter(|t| queue.remove(t)) {
                return send_on(cfg, &mut ears, &mut queue, at_work(), &text, lang, transcript);
            }
            // Words another session's listener left for this one (fleet.rs).
            if let Some(words) = crate::fleet::take_steer(st) {
                return send_on(cfg, &mut ears, &mut queue, at_work(), &words, lang, transcript);
            }
            // "Mic on" from the strip: the same as saying it. The floor opens again.
            let deaf_now = crate::surface::deaf(st);
            if was_deaf && !deaf_now {
                strangers = 0;
                (floor_open, opened) = (true, Instant::now());
                log("the microphone is on again at the user's word");
                ears.chime(cfg, Chime::Ready);
            }
            if deaf_now != was_deaf {
                deaf_cfg = None;
            }
            was_deaf = deaf_now;
            // The strip's `x` on a grey message: the newest one held for later is dropped.
            if fs::remove_file(st.path("drop")).is_ok() {
                if let Some(text) = queue.pop() {
                    record::switch_heard(st, cfg, "dropped", "strip", &text);
                    log("a message held for later was dropped from the strip");
                }
            }
            // Counted from the reply, or from the last speech heard, whichever came later: a
            // user who keeps talking is not idle.
            let idle = match mode {
                Mode::Turn => opened.elapsed().min(last_heard.elapsed()),
                Mode::Work => last_tool_call().unwrap_or_else(|| opened.elapsed()),
            };
            // A working listener also stays inside its hook's one-hour timeout.
            let expired = limit.is_some_and(|l| idle > l) || (mode == Mode::Work && opened.elapsed() > Duration::from_secs(55 * 60));
            if expired && !ears.vad.talking() {
                log("nothing has happened for a long while: the microphone is released until the next turn");
                if !queue.items.is_empty() {
                    drop(ears);
                    hooks::release(lock.take());
                    return keep(st, cfg, queue, parent, lang, transcript);
                }
                drop(ears);
                hooks::release(lock.take());
                crate::standby::start("a listener reached its idle cap");
                return 0;
            }
            // Never close the floor on someone mid-sentence.
            if floor_open && reply_window.is_some_and(|w| opened.elapsed().min(spoke_to_us.elapsed()) > w) && !ears.vad.talking() {
                floor_open = false;
                ears.chime(cfg, Chime::Sleep);
            }
            // "Switch voice mode off?" (or mute, or mic off) went unanswered: nothing changes,
            // and a light sign says so.
            if !ears.vad.talking() && window.as_ref().is_some_and(|(open, until)| matches!(open, Open::Off(_) | Open::Switch(_)) && Instant::now() > *until) {
                let off = matches!(window, Some((Open::Off(_), _)));
                window = None;
                log(if off {
                    "voice mode stays on: the question whether to switch it off had no answer"
                } else {
                    "nothing was switched: the question had no answer"
                });
                ears.chime(cfg, Chime::Ready);
            }
            // "Now, or after this?" went unanswered: after.
            if !ears.vad.talking() && window.as_ref().is_some_and(|(open, until)| matches!(open, Open::Asked(_)) && Instant::now() > *until) {
                if let Some((Open::Asked(text), _)) = window.take() {
                    queue.push(text);
                    ears.say(st, cfg, lang, Msg::Queued);
                }
            }
            // "Which one?" went unanswered: nothing was done, and a light sign says so.
            if !ears.vad.talking() && crate::front::lapsed(cfg, Some(&st.sid)) {
                ears.chime(cfg, Chime::Ready);
            }
            // Another session waits for the user or finished, and nobody has said so: the
            // session in front says it once, in a quiet moment, and for a few seconds "take
            // me there" or "switch" moves the voice there (front.rs).
            let asking = window.as_ref().is_some_and(|(_, until)| Instant::now() < *until);
            let quiet_here = !ears.vad.talking() && !asking && pending.is_empty() && last_heard.elapsed() > Duration::from_secs(4);
            if news_checked.elapsed() > Duration::from_secs(2) && quiet_here && opened.elapsed() > Duration::from_secs(4) {
                news_checked = Instant::now();
                // Only "take me there" or "switch" is taken as about it; a "yes" goes where it
                // would have gone without the news, so nothing is armed by it.
                if let Some(sid) = say_news(st, cfg, &mut ears, lang) {
                    window = Some((Open::News(sid), Instant::now() + NEWS_WAIT));
                }
            }
        }
        let got = match &ears.mic {
            // What was said over the reply comes first: a silent frame carries it through.
            _ if over.is_some() => Got::Frame(vec![0.0; crate::vad::FRAME]),
            Some(m) => m.recv(Duration::from_millis(100)),
            None => {
                std::thread::sleep(Duration::from_millis(100));
                Got::Timeout
            }
        };
        let frame = match got {
            Got::Frame(f) => f,
            Got::Closed
                if queue.items.is_empty() && pending.is_empty() && !matches!(window, Some((Open::Asked(_), _))) && !crate::new_project::held_for(&st.sid) =>
            {
                return 0
            }
            Got::Closed => {
                // The input ended (only a recording does), but something is still held, asked or awaited.
                ears.mic = None;
                ended = true;
                continue;
            }
            Got::Timeout
                if ended
                    && queue.items.is_empty()
                    && pending.is_empty()
                    && !matches!(window, Some((Open::Asked(_), _)))
                    && !crate::new_project::held_for(&st.sid) =>
            {
                return 0
            }
            Got::Timeout => {
                // No audio for two seconds: the device went away (unplugged, Bluetooth
                // dropped). Take whatever the default is now, a few times, then give up.
                // A reopen that failed is tried again too: without that, one failed attempt
                // left the listener deaf until its idle cap.
                if (ears.mic.is_some() || reopened > 0) && !ended && last_frame.elapsed() > Duration::from_secs(2) {
                    reopened += 1;
                    if reopened > 5 {
                        return mic_failed(st, cfg, &mut ears.spk, lang, "the microphone stopped delivering audio");
                    }
                    ears.mic = Mic::open(cfg).map_err(|e| log(&e)).ok();
                    last_frame = Instant::now();
                    ears.vad.reset();
                }
                continue;
            }
        };
        (last_frame, reopened) = (Instant::now(), 0);
        if !ears.mic.as_ref().is_some_and(|m| m.synthetic) && deaf.push(&frame) {
            return mic_failed(st, cfg, &mut ears.spk, lang, "three seconds of pure digital silence: microphone permission is missing, or the input is muted");
        }
        // Never listen to a parley voice: narration, a notice, or another session.
        if over.is_none() && Lock::busy(VOICE) {
            ears.vad.reset();
            muted_until = Instant::now() + Duration::from_millis(300);
            continue;
        }
        if Instant::now() < muted_until {
            continue;
        }
        // With the microphone switched off, the recogniser is told the language to expect: all
        // there is to catch is "mic on" in the user's own words, and a short phrase on a
        // headset in call quality is otherwise often taken for another language ("マイクオン").
        let hearing = if was_deaf { &*deaf_cfg.get_or_insert_with(|| cfg.with("lang", lang.unwrap_or("en"))) } else { cfg };
        let ev = match over.take() {
            Some(pcm) => Ev::End(pcm),
            None => {
                let ev = ears.vad.push(&frame);
                ears.turn.follow(hearing, &mut ears.vad, ev)
            }
        };
        if ears.vad.talking() && marked.elapsed() > Duration::from_millis(250) {
            marked = Instant::now();
            hooks::mark_talking();
        }
        let working = at_work();
        if ev == Ev::Start {
            began_speaking = Instant::now();
            // Right after a line of Claude's own was read aloud, an answer needs no name.
            if st.at("floor").and_then(|at| at.elapsed().ok()).is_some_and(|quiet| quiet < follow_up) {
                armed_until = began_speaking + Duration::from_secs(1);
            }
        }
        // While Claude works, a soft tick the instant speech begins says "heard", long
        // before the words have been transcribed and sorted.
        if ev == Ev::Start && working && strangers < 2 && cfg.on("tick") && cfg.on("chimes") {
            if let Some(s) = engines::speaker(&mut ears.spk, cfg) {
                s.chime_start(Chime::Tick);
            }
        }
        let Ev::End(pcm) = ev else { continue };
        last_heard = Instant::now();

        let need_wake = match cfg.get("wake") {
            "always" => true,
            "never" => false,
            _ => working || !floor_open,
        };
        let armed = began_speaking < armed_until;
        let answering = window.as_ref().is_some_and(|(_, until)| Instant::now() < *until);
        // On an open floor the "got it" chime plays while the words are being transcribed,
        // so the acknowledgement is instant and costs the conversation no time. Not when
        // a sentence still has to be sorted, or when parley is waiting for a short answer.
        // And never with the microphone switched off: what is heard then is only looked
        // through for "mic on", and a sound would say the words were taken.
        let open_floor = !need_wake && !working && !answering && !crate::surface::deaf(st);
        if open_floor && cfg.on("chimes") {
            if let Some(s) = engines::speaker(&mut ears.spk, cfg) {
                s.chime_start(Chime::Heard);
            }
        }
        let began = Instant::now();
        let heard = match ears.turn.transcribe(hearing, &pcm) {
            Ok(h) => h,
            Err(e) => {
                if gone(parent) {
                    continue; // the top of the loop decides what becomes of anything held
                }
                stt_failures += 1;
                log(&format!("could not transcribe: {e}"));
                if stt_failures >= 2 {
                    notice(st, cfg, &mut ears.spk, lang, Msg::SttFail);
                    queue.take();
                    return 0;
                }
                ears.chime(cfg, Chime::Error);
                continue;
            }
        };
        stt_failures = 0;
        // What was said never goes to the log; only that something was (the record is record.rs).
        log(&format!("heard {} ms of speech via {} in {} ms", pcm.len() / 16, heard.engine, began.elapsed().as_millis()));
        let heard = if cfg.fixed_lang().is_none() && !was_deaf {
            let Some(heard) = in_users_lang(st, cfg, &mut ears, heard, &pcm, lang) else { continue };
            heard
        } else {
            heard
        };
        if cfg.fixed_lang().is_none() {
            if let Some(l) = heard.lang {
                lang = Some(l);
                let _ = fs::write(st.path("lang"), l);
            }
        }
        let said = heard.text.trim().to_string();
        // With the microphone switched off, only a way back on gets through (`route::wakes`).
        // Everything else is dropped here, and the log says so each time with how much was
        // heard, never what. Nothing of it is kept.
        if crate::surface::deaf(st) {
            if route::wakes(&said, &wake_words) {
                strangers = 0;
                let _ = fs::remove_file(st.path("deaf"));
                was_deaf = false;
                record::switch(st, cfg, "mic-on", "voice");
                (floor_open, opened) = (true, Instant::now());
                log("the microphone is on again at the user's word");
                ears.chime(cfg, Chime::Ready);
                continue;
            }
            let words = text::word_count(&said);
            log(&format!("heard something with the microphone switched off: dropped ({words} words, {} characters)", said.chars().count()));
            // Spoken to plainly by name, and not answered for two minutes: one short line on
            // how to switch it on, so that the silence is never all there is. Nothing of what
            // was said is acted on or kept; this is the only answer.
            let hinted = st.at("deafhint").and_then(|at| at.elapsed().ok()).is_some_and(|age| age < DEAF_HINT_EVERY);
            if route::clearly_named(&said, &wake_words) && !hinted {
                let _ = crate::os::touch(&st.path("deafhint"));
                log("the name was heard with the microphone switched off: said how to switch it on");
                notice(st, cfg, &mut ears.spk, lang, Msg::MicIsOff);
            }
            ears.settle();
            continue;
        }
        if text::is_junk(&text::fold(&said)) {
            ears.settle();
            continue;
        }
        let mut row = Said { st, cfg, text: said.clone(), route: "" };

        // 0. The answer to a question about a new project that this listener asked (or the
        // standby): it comes before every other reading, so that "that was for you" is a no to
        // "are you asking me to create a new project?" and not a call to recover something.
        if crate::new_project::asked_here(&st.sid) && crate::jobs::wanted(cfg) {
            let plan = crate::new_project::pending(&said, &wake_words, Some(&st.sid));
            if let Some(crate::jobs::Plan::Release { rest, also: true, .. }) = &plan {
                // What was just said was no answer: the sentence held travels with it, or goes
                // on its own once the room is quiet (`released`), and it goes on below as usual.
                queue.push(rest.clone());
                released = Some(rest.clone());
            } else if let Some(plan) = plan {
                (strangers, checks.0) = (0, 0);
                spoke_to_us = Instant::now();
                row.route = ""; // kept by jobs.rs, with where it went
                if let crate::jobs::Plan::Release { rest, .. } = &plan {
                    // The sentence held goes to Claude as it would have, word for word.
                    return send_on(cfg, &mut ears, &mut queue, at_work(), rest, lang, transcript);
                }
                job_done(st, cfg, &mut ears, &plan, &said, lang);
                if plan.asks() {
                    armed_until = Instant::now() + Duration::from_secs(8);
                }
                continue;
            }
        }

        // 0. The answer to "Which one?" about the sessions, asked here or by the standby
        // (front.rs). Something else said in its place goes on below as it would have.
        if crate::front::asked_here(&st.sid) {
            if let Some(done) = crate::front::answer(cfg, &said, &wake_words, lang, Some(st)) {
                (strangers, checks.0) = (0, 0);
                spoke_to_us = Instant::now();
                row.route = record::route::ANSWER;
                row.keep();
                if front_done(st, cfg, &mut ears, lang, &done) {
                    return let_go(st, cfg, ears, lock.take(), queue, released.take(), at_work(), parent, lang, transcript);
                }
                if done.asks {
                    armed_until = Instant::now() + crate::front::ANSWER_FOR;
                }
                continue;
            }
        }

        // 1. A short answer to something parley just said.
        if let Some((open, until)) = window.take() {
            let answer = if Instant::now() < until { route::reply(&said, &wake_words) } else { None };
            row.route = record::route::COMMAND; // unless it turns out to be something else, below
            match (open, answer) {
                (Open::Queued, Some(Reply::Now)) if queue.items.is_empty() => {}
                (Open::Queued, Some(Reply::Now)) => {
                    let text = queue.pop().unwrap_or_default();
                    let held = queue.take();
                    return deliver(st, cfg, Lead::Steer, &text, &held, &live::Job { receipt: Some(Msg::Passing), ..live::Job::pulse(st, lang, transcript) });
                }
                (Open::Asked(text), Some(Reply::Now)) => {
                    let held = queue.take();
                    return deliver(st, cfg, Lead::Steer, &text, &held, &live::Job { receipt: Some(Msg::Passing), ..live::Job::pulse(st, lang, transcript) });
                }
                (Open::Queued, Some(Reply::Cancel)) => {
                    if let Some(text) = queue.pop() {
                        row.keep();
                        record::switch_heard(st, cfg, "dropped", "voice", &text);
                    }
                    ears.say(st, cfg, lang, Msg::Dropped);
                    continue;
                }
                (Open::Asked(_), Some(Reply::Cancel)) => {
                    ears.say(st, cfg, lang, Msg::Dropped);
                    continue;
                }
                (Open::Asked(text), Some(Reply::Later)) => {
                    queue.push(text);
                    ears.say(st, cfg, lang, Msg::Queued);
                    window = Some((Open::Queued, Instant::now() + undo));
                    continue;
                }
                (Open::Stopped, Some(Reply::Continue | Reply::Cancel)) => {
                    let _ = fs::remove_file(st.path("halt"));
                    ears.say(st, cfg, lang, Msg::CarryOn);
                    continue;
                }
                // "Switch voice mode off?": a yes in so many words, "voice off" again, or a
                // yes the small model reads in other words ends it. Anything else keeps it on.
                (Open::Off(heard), answer) => {
                    let yes = answer == Some(Reply::Yes)
                        || (answer.is_none() && route::local(&said) == Some(Local::VoiceOff))
                        || (answer.is_none() && lane::wanted(cfg) && lane::consent(st, "Switch voice mode off?", &said, lane::budget(cfg)) == Some(true));
                    if yes {
                        row.keep();
                        return voice_off(st, cfg, &mut ears.spk, lang, &format!("{heard}\n{said}"), "without the name, after a yes");
                    }
                    log("voice mode stays on: the question whether to switch it off was answered otherwise");
                    ears.chime(cfg, Chime::Ready);
                    if answer == Some(Reply::No) {
                        continue;
                    }
                }
                // "Mute my voice?" / "Switch the microphone off?": a yes, or the same switch
                // again, does it; a yes in other words counts when the small model reads one.
                (Open::Switch(which), answer) => {
                    let asked = t(lang, if which == Local::Mute { Msg::MuteAsk } else { Msg::MicOffAsk });
                    let yes = answer == Some(Reply::Yes)
                        || (answer.is_none() && route::local(&said) == Some(which))
                        || (answer.is_none() && lane::wanted(cfg) && lane::consent(st, asked, &said, lane::budget(cfg)) == Some(true));
                    if yes {
                        row.keep();
                        strangers = 0;
                        if which == Local::Mute {
                            let _ = crate::os::touch(&st.path("mute"));
                            record::switch_heard(st, cfg, "mute", "voice", &said);
                            log("muted at the user's word, after asking");
                        } else {
                            let _ = crate::os::touch(&st.path("deaf"));
                            was_deaf = true;
                            floor_open = false;
                            record::switch_heard(st, cfg, "mic-off", "voice", &said);
                            log("the microphone is off at the user's word, after asking");
                        }
                        ears.chime(cfg, Chime::Sleep);
                        continue;
                    }
                    log("the question whether to switch was answered otherwise: nothing changed");
                    ears.chime(cfg, Chime::Ready);
                    if answer == Some(Reply::No) {
                        continue;
                    }
                }
                (Open::Follow, Some(answer @ (Reply::Yes | Reply::No))) => {
                    follow::set(&root, answer == Reply::Yes);
                    ears.say(st, cfg, lang, if answer == Reply::Yes { Msg::FollowOn } else { Msg::FollowOff });
                    continue;
                }
                // "Shop is waiting for you." and then "take me there" or "switch".
                (Open::News(sid), _) if Instant::now() < until && crate::front::goes(&said, &wake_words) => {
                    let all = crate::fleet::members();
                    if let Some(m) = all.iter().find(|m| m.sid == sid) {
                        strangers = 0;
                        row.keep();
                        log("the voice moves to the session whose news was just said");
                        let done = crate::front::go(cfg, m, lang, Some(st), "voice");
                        if front_done(st, cfg, &mut ears, lang, &done) {
                            return let_go(st, cfg, ears, lock.take(), queue, released.take(), at_work(), parent, lang, transcript);
                        }
                        continue;
                    }
                }
                // Not an answer. A message waiting on "now, or after this?" goes after.
                (Open::Asked(text), _) => queue.push(text),
                _ => {}
            }
            row.route = "";
        }

        // "Never mind", "scratch that": the newest message held for later is dropped, and
        // nothing of it reaches Claude. By name, or without it within half a minute of it.
        if route::reply(&said, &wake_words) == Some(Reply::Cancel) && !queue.items.is_empty() {
            let fresh = crate::pending::list(st).last().is_some_and(|e| record::now_ms().saturating_sub(e.at) < 30_000);
            if route::named(&said, &wake_words) || fresh {
                if let Some(text) = queue.pop() {
                    row.route = record::route::COMMAND;
                    row.keep();
                    record::switch_heard(st, cfg, "dropped", "voice", &text);
                    log("a message held for later was dropped at the user's word");
                    ears.say(st, cfg, lang, Msg::Dropped);
                    continue;
                }
            }
        }

        // 2. Who is it for?
        let primed = std::mem::replace(&mut primed_until, Instant::now()) > began_speaking;
        let routed = if working || need_wake {
            let sort = if primed { route::route_primed } else { route::route };
            sort(&said, &wake_words, armed || !need_wake, cfg.get("wake") != "always")
        } else {
            route::Routed { route: Route::Steer(said.clone()), rest: said.clone(), addressed: true, unsure: false }
        };
        // Spoken to parley: by name, or on the open floor.
        let to_us = routed.addressed || !(working || need_wake);
        // Parley's own commands: a whole utterance, by name in looser words, a switch at the
        // end of a longer utterance or asked for politely, and the one word that asks for a
        // recap, with the name or without.
        let command = route::local(&routed.rest)
            .or_else(|| (routed.addressed && text::is_off(&text::fold(&routed.rest))).then_some(Local::VoiceOff))
            .or_else(|| route::switch_in(&said))
            .or_else(|| route::replies_asked(&said, &wake_words))
            .or_else(|| route::recap_asked(&said, &wake_words).then_some(Local::Recap))
            // "Stop following" ends parley's editor follow only while it is on. Otherwise it
            // is for Claude, which may be the one showing its work (route.rs, FOLLOW_OFF).
            .filter(|c| *c != Local::Follow(false) || follow::resolve(cfg, &root).0);
        let switched = |what: &str| record::switch(st, cfg, what, "voice");
        if command.is_some() {
            row.route = record::route::COMMAND;
            spoke_to_us = Instant::now();
        }
        match command {
            // Voice off ends voice mode at once only when said by name. Heard without it, from
            // the room, a call or a television as easily as from the user, it is asked back.
            Some(Local::VoiceOff) => {
                row.keep();
                let by_name = route::named(&said, &wake_words) || ((working || need_wake) && routed.addressed);
                if by_name {
                    return voice_off(st, cfg, &mut ears.spk, lang, &said, "by name");
                }
                ask_off(st, cfg, &mut ears, lang, &said);
                window = Some((Open::Off(said.clone()), Instant::now() + OFF_WAIT));
                continue;
            }
            // Two switches, one for each direction (surface.rs). Mute is Claude's voice:
            // only a prompt that waits for an answer is still said. Mic off is the user's:
            // nothing they say reaches Claude until "mic on".
            Some(Local::MicOn) if routed.addressed => {
                row.keep();
                strangers = 0;
                let _ = fs::remove_file(st.path("deaf"));
                was_deaf = false;
                switched("mic-on");
                (floor_open, opened) = (true, Instant::now());
                log("the microphone is on again at the user's word");
                ears.chime(cfg, Chime::Ready);
                continue;
            }
            _ if crate::surface::deaf(st) => {
                log("heard something with the microphone switched off: dropped"); // and not kept anywhere
                continue;
            }
            // Mute and mic off act at once by name. Heard without it on the open floor ("be
            // quiet", "ljud av" said to someone else in the room), they are asked back first.
            Some(which @ (Local::MicOff | Local::Mute)) if to_us && !(route::named(&said, &wake_words) || ((working || need_wake) && routed.addressed)) => {
                row.keep();
                log(&format!("heard \"{}\" without the name: asked back", if which == Local::Mute { "mute" } else { "mic off" }));
                say_fixed(st, cfg, &mut ears.spk, lang, if which == Local::Mute { Msg::MuteAsk } else { Msg::MicOffAsk }, "notice");
                ears.settle();
                window = Some((Open::Switch(which), Instant::now() + OFF_WAIT));
                continue;
            }
            Some(Local::MicOff) if to_us => {
                row.keep();
                strangers = 0;
                let _ = crate::os::touch(&st.path("deaf"));
                was_deaf = true;
                switched("mic-off");
                floor_open = false;
                log("the microphone is off at the user's word: nothing reaches Claude until \"mic on\"");
                ears.chime(cfg, Chime::Sleep);
                continue;
            }
            Some(Local::Mute) if to_us => {
                row.keep();
                strangers = 0;
                let _ = crate::os::touch(&st.path("mute"));
                switched("mute");
                log("muted at the user's word: only a prompt that needs an answer is said");
                ears.chime(cfg, Chime::Sleep);
                continue;
            }
            Some(Local::Unmute) if routed.addressed || crate::surface::muted(st) => {
                row.keep();
                strangers = 0;
                let _ = fs::remove_file(st.path("mute"));
                switched("unmute");
                log("unmuted at the user's word");
                ears.chime(cfg, Chime::Ready);
                continue;
            }
            Some(Local::Mute | Local::Unmute | Local::MicOff | Local::MicOn) => row.route = "",
            // "Can you hear me?" is for parley, with the name or without, and whatever
            // Claude is doing: it is answered here and never reaches the session. The
            // floor stays as it was.
            Some(Local::Ping) => {
                row.route = record::route::PING;
                if checks.1.elapsed() > Duration::from_secs(20) {
                    checks.0 = 0;
                }
                checks = (checks.0 + 1, Instant::now());
                if checks.0 > 2 {
                    log("a sound check was not answered: two in a row already were");
                    continue;
                }
                log("a sound check was answered"); // that it was one, never the words

                // "Claude, hello?" after the floor closed is someone trying to get through:
                // like the name alone, it makes the next sentence count as said by name.
                if routed.addressed && need_wake {
                    armed_until = Instant::now() + Duration::from_secs(8);
                }
                if crate::surface::muted(st) {
                    ears.chime(cfg, Chime::Ready);
                } else {
                    answer_sound_check(st, cfg, &mut ears, &said, lang);
                }
                continue;
            }
            Some(Local::Follow(on)) => {
                strangers = 0;
                let found = follow::editor(cfg).is_some();
                if found || !on {
                    follow::set(&root, on);
                }
                ears.say(
                    st,
                    cfg,
                    lang,
                    if !on {
                        Msg::FollowOff
                    } else if found {
                        Msg::FollowOn
                    } else {
                        Msg::NoEditor
                    },
                );
                continue;
            }
            // "You missed that": what was held back goes to Claude after all. Without the
            // name only while something is held and the room is not a television (fewer than
            // three sentences in a row were held), so that a broadcast has nothing to send.
            Some(Local::Recall) if to_us || (strangers <= 2 && !record::held(st, cfg, record::HELD_MINUTES).is_empty()) => {
                strangers = 0;
                if let Some(code) = recover(st, cfg, &mut queue, lang, transcript) {
                    return landed(cfg, &mut ears, !open_floor, code);
                }
                ears.say(st, cfg, lang, Msg::NothingHeld);
                continue;
            }
            // "Recap": summed up on the side, and the main session is not touched. With the
            // name or without, on the open floor and while Claude works: the word is rare in
            // speech that is not for parley, and a misheard name must not stand in its way.
            Some(Local::Recap) => {
                strangers = 0;
                log("a recap was asked for by voice");
                crate::recap::spawn(st, lang, transcript);
                ears.chime(cfg, Chime::Heard);
                continue;
            }
            // "What did I just say?" and "say that again": read back from the record.
            Some(which @ (Local::SayMine | Local::SayAgain)) if to_us => {
                strangers = 0;
                let mine = which == Local::SayMine;
                let last = || if mine { record::last_said(st).map(|r| r.text) } else { record::last_spoken(st) };
                let line = if record::on(cfg) { last().ok_or(Msg::NothingYet) } else { Err(Msg::NoRecord) };
                log(&format!("read back the last thing {} from the record", if mine { "the user said" } else { "Claude said" }));
                match line {
                    Ok(line) => speak_line(st, cfg, &mut ears, lang, &line),
                    Err(msg) => {
                        notice(st, cfg, &mut ears.spk, lang, msg);
                        ears.settle();
                    }
                }
                continue;
            }
            // "Forget what you heard": the record goes, and the user hears that it did.
            Some(Local::Forget) if to_us => {
                strangers = 0;
                row.route = ""; // nothing of it is kept, this request included
                record::wipe(st);
                log("the session record was wiped at the user's word");
                say_fixed(st, cfg, &mut ears.spk, lang, Msg::Forgotten, "");
                ears.settle();
                continue;
            }
            Some(Local::Recall | Local::SayMine | Local::SayAgain | Local::Forget) => row.route = "",
            // "Short answers" and back (replies.rs): Claude hears of it with its next message.
            Some(which @ (Local::Compact | Local::Standard)) if to_us => {
                row.keep();
                strangers = 0;
                crate::replies::switch(st, cfg, which == Local::Compact, "voice");
                if crate::surface::muted(st) {
                    ears.chime(cfg, Chime::Ready);
                } else {
                    crate::replies::confirm(st, cfg, &mut ears.spk, lang, which == Local::Compact);
                    ears.settle();
                }
                continue;
            }
            Some(Local::Compact | Local::Standard) => row.route = "",
            None => {}
        }
        let held_before = record::held(st, cfg, record::HELD_MINUTES);
        // "You missed that" in words the list does not know, in any language: while
        // something is held, a short sentence to Claude is put to the small model first.
        let budget = lane::budget(cfg);
        let short = |s: &str| text::word_count(s) <= 8;
        let quiet_room = strangers <= 2;
        let recall = |s: &str| !held_before.is_empty() && short(s) && lane::wanted(cfg) && lane::recall(st, s, budget) == Some(true);
        if to_us && command.is_none() && recall(&routed.rest) {
            strangers = 0;
            row.route = record::route::COMMAND;
            log("the small model heard a request to pass on what was held back");
            if let Some(code) = recover(st, cfg, &mut queue, lang, transcript) {
                return landed(cfg, &mut ears, !open_floor, code);
            }
        }
        // "Switch to shop", "which sessions do I have?", "tell shop to run the tests": the open
        // sessions, moved between and spoken to from here (front.rs), never sent to Claude.
        // Only words said to Claude (by name, or on an open floor) can do that: anything else
        // heard is never an instruction for another session, nor a reason to move the voice.
        // Loose wording gets the small model's reading, when the rules saw a sign that
        // sessions are meant. "Claude, stop" with this session not at work stops the one that
        // is.
        if command.is_none() && to_us {
            let all = crate::fleet::members();
            let stop = (!working && route::bare_stop(&said, &wake_words)).then(|| crate::front::stop_plan(&all, Some(&st.sid))).flatten();
            let plan = stop.or_else(|| crate::front::read(&said, &all, &wake_words, Some(st), true));
            let plan = plan.or_else(|| crate::front::by_lane(cfg, &said, &wake_words, &all, Some(st)));
            if let Some(plan) = plan {
                (strangers, checks.0) = (0, 0);
                spoke_to_us = Instant::now();
                row.route = if plan.tells() { record::route::ELSEWHERE } else { record::route::COMMAND };
                row.keep();
                log(&format!("a request about the sessions: {}", plan.kind()));
                let done = crate::front::act(cfg, &plan, &all, lang, Some(st), false);
                if front_done(st, cfg, &mut ears, lang, &done) {
                    return let_go(st, cfg, ears, lock.take(), queue, released.take(), at_work(), parent, lang, transcript);
                }
                if done.asks {
                    armed_until = Instant::now() + crate::front::ANSWER_FOR;
                }
                continue;
            }
            // "What needs me?" with more than one session open: answered here from their
            // state, as the standby answers it, and never sent to Claude.
            if to_us && crate::fleet::question(&said, &wake_words) == Some(crate::fleet::Ask::Needs) && crate::fleet::ranked(&all).len() > 1 {
                strangers = 0;
                spoke_to_us = Instant::now();
                row.route = record::route::COMMAND;
                row.keep();
                st.voiced();
                crate::standby::answer(cfg, &mut ears.spk, &all, crate::fleet::Ask::Needs, lang, Instant::now(), Some(st));
                st.voiced();
                ears.settle();
                continue;
            }
        }
        // "Claude, in the shop repo, why did the tests fail?": a question for a project nobody
        // has open is looked into in the background (jobs.rs), and never reaches this session.
        // Only said with the name, or as the answer to "shop or shop admin?".
        let by_name = route::named(&said, &wake_words);
        if to_us && command.is_none() && (by_name || crate::jobs::awaiting()) && crate::jobs::wanted(cfg) {
            let all = crate::fleet::members();
            let mut plan = crate::jobs::request(cfg, &said, &all, &wake_words, Some(st), lang, by_name);
            if let Some(crate::jobs::Plan::Release { rest, also: true, .. }) = &plan {
                // As in 0. above: the sentence held travels with these words, read afresh.
                queue.push(rest.clone());
                released = Some(rest.clone());
                plan = crate::jobs::request(cfg, &said, &all, &wake_words, Some(st), lang, by_name);
            }
            if let Some(plan) = plan {
                (strangers, checks.0) = (0, 0);
                spoke_to_us = Instant::now();
                row.route = ""; // kept by jobs.rs, with where it went
                if let crate::jobs::Plan::Release { rest, .. } = &plan {
                    return send_on(cfg, &mut ears, &mut queue, at_work(), rest, lang, transcript);
                }
                job_done(st, cfg, &mut ears, &plan, &said, lang);
                if plan.asks() {
                    armed_until = Instant::now() + Duration::from_secs(8);
                }
                continue;
            }
        }
        let routed_addressed = routed.addressed;
        let mut route = routed.route;
        // How a sentence that is held back was judged, for the record.
        let mut why_held = "not addressed";
        // A side question needs something to answer it; without, it is a message like any other.
        if matches!(route, Route::Aside(_)) && side::engine(cfg).is_none() {
            route = if routed.addressed { Route::Steer(routed.rest.clone()) } else { Route::Ignore };
        }
        // Claude is not working: there is nothing to queue behind and nothing to stop.
        if !working && matches!(route, Route::Queue(_) | Route::Stop) {
            route = Route::Steer(routed.rest.clone());
        }
        // Said while Claude works, without its name: by the rules, not for Claude. With the
        // fast lane it gets a second look, because people do not say a name in every sentence
        // (lane.rs). After a run of sentences that were not for Claude, the room is a meeting
        // or a television, and nothing more is asked until Claude is spoken to by name. An
        // answer that is late is waited for while listening goes on.
        if working && matches!(route, Route::Ignore) && !routed_addressed && strangers < 6 && lane::wanted(cfg) {
            match lane::judge(st, transcript, &said, budget) {
                lane::Second::Route(Route::Aside(_)) if side::engine(cfg).is_none() => route = Route::Steer(said.clone()),
                lane::Second::Route(found) => route = found,
                lane::Second::Ignore(why) => why_held = why,
                lane::Second::Pending(late) => {
                    pending.push(late);
                    continue;
                }
            }
            // Not for Claude, but maybe "I was talking to you" about what was held before.
            if matches!(route, Route::Ignore) && command.is_none() && quiet_room && recall(&said) {
                strangers = 0;
                row.route = record::route::COMMAND;
                log("the small model heard a request to pass on what was held back");
                if let Some(code) = recover(st, cfg, &mut queue, lang, transcript) {
                    return landed(cfg, &mut ears, true, code);
                }
            }
        }
        // On a closed floor, a sentence without the name gets a second look too, with the last
        // exchange as context: "How is it going?" a few minutes after a reply is for Claude.
        // Only a yes delivers it; unsure or no, it is not delivered and not shown.
        if !working && !floor_open && matches!(route, Route::Ignore) && !routed_addressed && command.is_none() && strangers < 6 && lane::wanted(cfg) {
            match lane::closed_floor(st, transcript, &said, opened.elapsed(), budget) {
                Some(true) => {
                    log("a sentence without the name on a closed floor: the model read it as for Claude");
                    route = Route::Steer(said.clone());
                }
                Some(false) => why_held = "not for Claude (a second look on a closed floor)",
                None => why_held = "unsure, or no answer in time (a second look on a closed floor)",
            }
        }
        // A question, or a "later" somewhere in the sentence: the fast model gets one word.
        if working && routed.unsure && matches!(route, Route::Steer(_)) && cfg.on("route_model") && !cfg.fast_key().is_empty() {
            let budget = Duration::from_millis(cfg.num("route_budget_ms", 100.0, 5000.0) as u64);
            route = match live::classify(cfg, &routed.rest, budget) {
                Some(live::Verdict::Queue) => Route::Queue(routed.rest.clone()),
                Some(live::Verdict::Aside) if side::engine(cfg).is_some() => Route::Aside(routed.rest.clone()),
                Some(live::Verdict::Unclear) => {
                    strangers = 0;
                    row.route = record::route::QUEUED; // unless the answer to "now, or after this?" is now
                    ears.say(st, cfg, lang, Msg::NowOrLater);
                    window = Some((Open::Asked(routed.rest.clone()), Instant::now() + undo + Duration::from_secs(3)));
                    continue;
                }
                _ => route,
            };
        }
        if !matches!(route, Route::Ignore) {
            (strangers, checks.0) = (0, 0);
            spoke_to_us = Instant::now();
            log(&format!("sorted what was said as: {}", route.name())); // where it went, never what it was
        }
        // What was said and where it went, for the record (record.rs). A sentence held back
        // is kept by `hold`, which needs its id.
        row.route = route_named(&route);
        match route {
            Route::Ignore => {
                log("ignored speech that was not addressed to Claude");
                hold(st, cfg, &said, why_held, &mut strangers);
            }
            // Just the name: answer with a chime and take the next sentence as addressed.
            Route::Arm => {
                armed_until = Instant::now() + Duration::from_secs(8);
                ears.chime(cfg, Chime::Armed);
            }
            // Just "by the way": say so in the user's language, then wait for the question.
            Route::ArmAside => {
                if cfg.on("receipts") {
                    ears.say(st, cfg, lang, Msg::AskAway);
                } else {
                    ears.chime(cfg, Chime::Armed);
                }
                primed_until = Instant::now() + Duration::from_secs(8);
                if routed_addressed {
                    armed_until = primed_until;
                }
            }
            Route::Aside(question) => {
                side::spawn(st, lang, &question, transcript);
                ears.chime(cfg, Chime::Heard);
            }
            Route::Queue(text) => {
                queue.push(text);
                ears.say(st, cfg, lang, Msg::Queued);
                window = Some((Open::Queued, Instant::now() + undo));
            }
            Route::Stop => {
                let _ = crate::os::touch(&st.path("halt"));
                ears.say(st, cfg, lang, Msg::Stopping);
                window = Some((Open::Stopped, Instant::now() + undo));
            }
            Route::Steer(text) => {
                let lead = if working { Lead::Steer } else { Lead::Turn };
                // While Claude works the receipt says where the words went; on the user's own
                // turn the companion says back what it understood, if it can.
                let (words, receipt) = if working { ("", Some(Msg::Passing)) } else { (text.as_str(), None) };
                let held = queue.take();
                let code = deliver(st, cfg, lead, &text, &held, &live::Job { st, lang, said: words, prev: say.as_deref(), transcript, receipt });
                return landed(cfg, &mut ears, !open_floor, code);
            }
        }
    }
}

/// A word or two is too little to tell a language by: a "yes" comes back as Portuguese, a
/// hum as Russian. When a short utterance is heard as a language parley does not speak, it is
/// transcribed again in the language of the last longer ones. None when it still is not in
/// one of them, and the user has been asked to say it again.
fn in_users_lang(st: &Session, cfg: &Cfg, ears: &mut Ears, mut heard: engines::Heard, pcm: &[i16], lang: Option<&'static str>) -> Option<engines::Heard> {
    let short = pcm.len() / 16 < SHORT_MS || heard.text.split_whitespace().count() <= 2;
    let strange = heard.lang.is_none() && (engines::stranger() || other_script(&heard.text)) && !heard.text.trim().is_empty();
    let usual = usual_lang(st);
    if short && strange {
        let usual = usual.or(lang).unwrap_or("en");
        if let Ok(again) = engines::transcribe(&cfg.with("lang", usual), pcm) {
            log(&format!("a short utterance was heard as another language: transcribed again as {usual}"));
            heard = engines::Heard { lang: Some(usual), ..again };
        }
    }
    // A short one still in another alphabet: it is not passed on as it stands. Parley says it
    // did not catch it, and the user says it again. A longer sentence is let through as heard,
    // whatever its letters: someone who speaks another language as well as one of parley's is
    // never shut out. So is anything from someone who has spoken no language parley knows in
    // this session (no usual one yet), and a sentence in a neighbouring language in the same
    // letters: Swedish is often named Norwegian, and its words are still right.
    if short && other_script(&heard.text) && usual.is_some() {
        log("what was said came back in a language the user has not been speaking: asked to say it again");
        ears.say(st, cfg, usual, Msg::NotCaught);
        return None;
    }
    if !short {
        if let Some(l) = heard.lang {
            note_lang(st, l);
        }
    }
    Some(heard)
}

/// The answer to a sound check: in the user's own language and in new words each time when
/// the small model is there to write them, the fixed phrase otherwise.
fn answer_sound_check(st: &Session, cfg: &Cfg, ears: &mut Ears, said: &str, lang: Option<&str>) {
    let line = if lane::wanted(cfg) { lane::heard(st, said, lang, lane::budget(cfg)) } else { None };
    let Some(voice) = Lock::wait(VOICE, hooks::VOICE_WAIT) else { return };
    st.voiced();
    let (spoke, line) = match line {
        Some(line) => (engines::speak(cfg, &mut ears.spk, &line, lang, &mut crate::stopping), line),
        None => (engines::speak_fixed(cfg, &mut ears.spk, t(lang, Msg::HearYou), lang, &mut crate::stopping), t(lang, Msg::HearYou).to_string()),
    };
    st.voiced();
    drop(voice);
    if spoke != Spoke::Failed {
        record::parley(st, cfg, "sound check", &line);
    }
    ears.settle();
}

/// Another session's news, said here when this session is in front and nothing else is
/// being said: the session it was about, or None when there was nothing to say.
fn say_news(st: &Session, cfg: &Cfg, ears: &mut Ears, lang: Option<&str>) -> Option<String> {
    let free = !crate::surface::muted(st) && !crate::surface::deaf(st) && !Lock::busy(VOICE) && crate::jobs::quiet();
    let all = if free && crate::fleet::in_front(st) { crate::fleet::members() } else { Vec::new() };
    let i = crate::fleet::untold(&all, &st.sid).filter(|_| crate::fleet::unprompted_slot())?;
    let line = crate::fleet::news_line(&all[i], lang);
    log("said another session's news in a quiet moment"); // that it was said, never whose or its words
    crate::fleet::announced(&all[i].sid);
    speak_line(st, cfg, ears, lang, &line);
    record::parley(st, cfg, "notice", &line);
    Some(all[i].sid.clone())
}

/// Lend the microphone to a prompt asked aloud, and take it back once the prompt is
/// answered. True when this listener has it again; false when it has let go for good.
fn lend_mic(st: &Session, cfg: &Cfg, ears: &mut Ears, lock: &mut Option<Lock>, parent: u32) -> bool {
    ears.mic = None;
    hooks::release(lock.take());
    let lent = Instant::now();
    while ask::open(st) && st.on() && !orphaned(parent) && !crate::stopping() && lent.elapsed() < Duration::from_secs(330) {
        std::thread::sleep(Duration::from_millis(40));
    }
    *lock = hooks::try_mic(&st.sid);
    ears.mic = lock.as_ref().and_then(|_| Mic::open(cfg).map_err(|e| log(&e)).ok());
    if ears.mic.is_some() && st.on() && !orphaned(parent) {
        ears.vad.reset();
        return true;
    }
    hooks::release(lock.take());
    false
}

/// What a sound heard over a reply turned out to be.
enum Over {
    /// Not for Claude, and why: the voice reads on where it paused.
    Nothing(&'static str),
    /// The user speaks to Claude: the voice stops, and this is what they said.
    Words(Vec<i16>),
    /// The listener is not wanted any more.
    Gone,
}

/// Something was heard over the reply, and the voice has paused. Hear it out and find out
/// what it is: no words, words for somebody else, or the user speaking to Claude. When in
/// doubt it is the user.
fn heard_over(st: &Session, cfg: &Cfg, mic: &Mic, vad: &mut Vad, turn: &mut Turn, reply: &str, parent: u32) -> Over {
    let mut last_frame = Instant::now();
    let mut ev = turn.follow(cfg, vad, Ev::Start);
    let pcm = loop {
        if let Ev::End(pcm) = ev {
            break pcm;
        }
        if gone(parent) {
            return Over::Gone;
        }
        let deaf = last_frame.elapsed() > Duration::from_secs(2); // the device went away
        if !vad.talking() || vad.only_a_click() || deaf {
            vad.reset();
            turn.follow(cfg, vad, Ev::None);
            return Over::Nothing(if deaf { "the microphone went silent" } else { "too short for a word" });
        }
        ev = match mic.recv(Duration::from_millis(100)) {
            Got::Frame(f) => {
                last_frame = Instant::now();
                let ev = vad.push(&f);
                turn.follow(cfg, vad, ev)
            }
            Got::Closed => vad.end_now(),
            Got::Timeout => Ev::None,
        };
    };
    let heard = match turn.transcribe(cfg, &pcm) {
        Ok(heard) => heard,
        Err(e) => {
            log(&format!("could not transcribe what was said over the reply: {e}"));
            return Over::Words(pcm);
        }
    };
    let said = heard.text.trim().to_string();
    let wake_words = cfg.list("wake_words");
    if text::is_junk(&text::fold(&said)) {
        return Over::Nothing("no words in it");
    }
    // With the microphone switched off, only the way back on counts, and nothing is kept.
    if crate::surface::deaf(st) {
        if !route::wakes(&said, &wake_words) {
            return Over::Nothing("the microphone is switched off");
        }
    } else if !route::named(&said, &wake_words) && !route::is_stop(&said) {
        let not_for_us = if cfg.get("wake") == "always" {
            Some("the name was not in it")
        } else {
            (lane::wanted(cfg) && lane::over(st, reply, &said, lane::budget(cfg)) == Some(false)).then_some("not for Claude (said over a reply)")
        };
        if let Some(why) = not_for_us {
            hold(st, cfg, &said, why, &mut 0);
            return Over::Nothing("words that were not for Claude");
        }
    }
    turn.known = Some(heard);
    Over::Words(pcm)
}

/// Speak Claude's reply. Talking over it stops it, which only works when the microphone
/// cannot hear the speaker (`barge_in`) and there is a microphone to hear with
/// (`listening`). A sound alone only pauses it (`heard_over`). Returns what the user said
/// over it, if they did; None when the listener is gone meanwhile.
fn speak_reply(st: &Session, cfg: &Cfg, ears: &mut Ears, say: &str, lang: Option<&str>, parent: u32, listening: bool) -> Option<Option<Vec<i16>>> {
    let setting = cfg.get("barge_in");
    let barge = audio::barge_in(setting, !matches!(setting, "on" | "off") && engines::speaker(&mut ears.spk, cfg).is_some_and(|s| s.headphones));
    if barge && listening {
        ears.mic = Mic::open(cfg).map_err(|e| log(&e)).ok();
        ears.vad.over_voice(true);
        lane::ensure(st, cfg); // warm by the time somebody speaks over the voice
    }
    let mut over = None;
    let mut paused = None;
    let voice = Lock::wait(VOICE, hooks::VOICE_WAIT);
    st.voiced();
    let (mic, vad, turn) = (&ears.mic, &mut ears.vad, &mut ears.turn);
    let spoke = engines::speak(cfg, &mut ears.spk, say, lang, &mut || {
        if gone(parent) {
            return true;
        }
        let Some(mic) = mic else { return false };
        while let Got::Frame(f) = mic.recv(Duration::ZERO) {
            if vad.push(&f) != Ev::Start {
                continue;
            }
            let began = Instant::now();
            let hold = audio::Hold::new();
            match heard_over(st, cfg, mic, vad, turn, say, parent) {
                Over::Nothing(what) => {
                    log(&format!("a sound over the reply paused it for {} ms and it read on: {what}", began.elapsed().as_millis()));
                }
                Over::Words(pcm) => {
                    log("the user spoke over the reply: it stopped");
                    over = Some(pcm);
                    paused = Some(hold); // until what was queued is gone
                    return true;
                }
                Over::Gone => {
                    paused = Some(hold);
                    return true;
                }
            }
        }
        false
    });
    drop(paused);
    st.voiced();
    drop(voice);
    ears.vad.over_voice(false);
    if gone(parent) {
        return None;
    }
    if spoke == Spoke::Failed {
        log("could not speak the reply: no text-to-speech engine worked");
    }
    Some(over)
}

/// The floor, opened for a question of parley's own: one of Claude Code's prompts read
/// aloud, and one spoken answer at a time. The microphone is this process's for as long as
/// the floor exists, and no name is needed: whoever is asked answers.
pub struct Floor<'a> {
    st: &'a Session,
    cfg: &'a Cfg,
    ears: Ears,
    mic: Option<Lock>,
    parent: u32,
    pub lang: Option<&'static str>,
}

impl<'a> Floor<'a> {
    /// Take the microphone from whoever listens for this or any other session. None when
    /// it cannot be had: then the prompt stays what it was, a dialog on the screen.
    pub fn open(st: &'a Session, cfg: &'a Cfg) -> Option<Floor<'a>> {
        let mic = hooks::take_mic(&st.sid)?;
        let ears = Ears { spk: None, mic: None, vad: Vad::from_cfg(cfg, remembered_floor()), turn: Turn::default() };
        Some(Floor { st, cfg, ears, mic: Some(mic), parent: crate::os::parent(), lang: cfg.fixed_lang().or_else(|| st.lang()) })
    }

    /// Say `question` (`fixed` when it is one of parley's own phrases, whose sound is kept)
    /// and return what the user answers. None when nobody answered within `patience`, when
    /// the question lapsed (`lapsed`: a key answered it, or the turn ended), or when the
    /// microphone or the recogniser failed.
    pub fn ask(&mut self, question: &str, fixed: bool, patience: Duration, lapsed: &mut dyn FnMut() -> bool) -> Option<String> {
        let (st, cfg, parent) = (self.st, self.cfg, self.parent);
        let setting = cfg.get("barge_in");
        let barge = audio::barge_in(setting, !matches!(setting, "on" | "off") && engines::speaker(&mut self.ears.spk, cfg).is_some_and(|s| s.headphones));
        if barge && self.ears.mic.is_none() {
            self.ears.mic = Mic::open(cfg).map_err(|e| log(&e)).ok();
        }
        let mut barged = false;
        // A session not in front puts its name before its question: a decision always passes.
        let named = crate::fleet::prefix(st).filter(|_| !question.trim().is_empty()).map(|n| format!("{n}: {question}"));
        let (question, fixed) = match &named {
            Some(q) => (q.as_str(), false),
            None => (question, fixed),
        };
        if !question.trim().is_empty() {
            // One voice at a time: the question waits for a line being said to end (Claude's
            // own, or another prompt's), and is never said over it. Lapsed meanwhile, or no
            // voice within two minutes, it is left on the screen.
            let waited = Instant::now();
            let voice = loop {
                if let Some(v) = Lock::try_take(VOICE) {
                    break v;
                }
                if gone(parent) || lapsed() || waited.elapsed() > hooks::VOICE_WAIT {
                    log("a prompt was not asked aloud: another voice did not finish in time");
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            if waited.elapsed() > Duration::from_millis(300) {
                log(&format!("a prompt waited {} ms for another voice to finish", waited.elapsed().as_millis()));
            }
            // Asked with the session's name in front: the session in front does not say again
            // that this one waits (fleet.rs, `untold`).
            if named.is_some() {
                crate::fleet::announced(&st.sid);
            }
            st.voiced();
            self.ears.vad.onset_db = 18.0;
            let (mic, vad) = (&self.ears.mic, &mut self.ears.vad);
            let mut tick = || {
                if gone(parent) || lapsed() {
                    return true;
                }
                while let Some(Got::Frame(f)) = mic.as_ref().filter(|_| barge).map(|m| m.recv(Duration::ZERO)) {
                    if vad.push(&f) == Ev::Start {
                        barged = true;
                        return true;
                    }
                }
                false
            };
            if fixed {
                engines::speak_fixed(cfg, &mut self.ears.spk, question, self.lang, &mut tick);
            } else {
                engines::speak(cfg, &mut self.ears.spk, question, self.lang, &mut tick);
            }
            st.voiced();
            drop(voice);
            self.ears.vad.onset_db = 10.0;
        }
        if gone(parent) || lapsed() {
            return None;
        }
        if self.ears.mic.is_none() {
            self.ears.mic = Some(Mic::open(cfg).map_err(|e| log(&format!("a prompt could not be answered by voice: {e}"))).ok()?);
        }
        if !barged {
            self.ears.chime(cfg, Chime::Ready);
        }
        let deadline = Instant::now() + patience;
        let (mut checked, mut last_frame, mut marked, mut muted_until) = (Instant::now(), Instant::now(), Instant::now(), Instant::now());
        let mut failures = 0u32;
        loop {
            if checked.elapsed() > Duration::from_millis(100) {
                checked = Instant::now();
                if gone(parent) || !st.on() || lapsed() {
                    return None;
                }
                if Instant::now() > deadline && !self.ears.vad.talking() {
                    log("a prompt read aloud got no spoken answer: it is left on the screen");
                    return None;
                }
            }
            let frame = match self.ears.mic.as_ref()?.recv(Duration::from_millis(100)) {
                Got::Frame(f) => f,
                Got::Closed => return None,
                Got::Timeout if last_frame.elapsed() > Duration::from_secs(2) => return None,
                Got::Timeout => continue,
            };
            last_frame = Instant::now();
            // Another session's voice, or a narration: not an answer.
            if Lock::busy(VOICE) {
                self.ears.vad.reset();
                muted_until = Instant::now() + Duration::from_millis(300);
                continue;
            }
            if Instant::now() < muted_until {
                continue;
            }
            let ev = self.ears.vad.push(&frame);
            let ev = self.ears.turn.follow(cfg, &mut self.ears.vad, ev);
            if self.ears.vad.talking() && marked.elapsed() > Duration::from_millis(250) {
                marked = Instant::now();
                hooks::mark_talking();
            }
            let Ev::End(pcm) = ev else { continue };
            let began = Instant::now();
            let heard = match self.ears.turn.transcribe(cfg, &pcm) {
                Ok(h) => h,
                Err(e) => {
                    log(&format!("could not transcribe: {e}"));
                    failures += 1;
                    if failures >= 2 || gone(parent) {
                        return None;
                    }
                    self.ears.chime(cfg, Chime::Error);
                    continue;
                }
            };
            log(&format!("heard {} ms of speech via {} in {} ms", pcm.len() / 16, heard.engine, began.elapsed().as_millis()));
            if cfg.fixed_lang().is_none() {
                if let Some(l) = heard.lang {
                    self.lang = Some(l);
                    let _ = fs::write(st.path("lang"), l);
                }
            }
            let said = heard.text.trim();
            if text::is_junk(&text::fold(said)) {
                self.ears.settle();
                continue;
            }
            record::user(st, cfg, "spoken", said, record::route::ANSWER);
            return Some(said.to_string());
        }
    }

    /// The got-it sound, heard out before anything else happens.
    pub fn heard(&mut self) {
        self.ears.chime(self.cfg, Chime::Heard);
    }
}

impl Drop for Floor<'_> {
    fn drop(&mut self) {
        hooks::release(self.mic.take());
    }
}

/// No usable microphone. Replies are still read aloud; the user is told once per session.
fn mic_failed(st: &Session, cfg: &Cfg, spk: &mut Option<Speaker>, lang: Option<&str>, why: &str) -> i32 {
    log(&format!("microphone unavailable: {why}"));
    crate::standby::start("a listener lost its microphone");
    if !st.path("micwarn").exists() {
        let _ = crate::os::touch(&st.path("micwarn"));
        chime(cfg, spk, Chime::Error);
        notice(st, cfg, spk, lang, Msg::MicFail);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_in_another_alphabet_are_told_from_the_five_languages() {
        for other in ["음.", "네.", "Угу.", "إيه."] {
            assert!(other_script(other), "{other}");
        }
        for ours in ["Yes.", "Ja, precis.", "Größer", "Ça va", "¿Qué?", "Mhm", "42"] {
            assert!(!other_script(ours), "{ours}");
        }
    }

    #[test]
    fn the_message_claude_wakes_to_carries_the_words_and_the_rule() {
        let m = wake_message(Lead::Turn, "kör testerna", &[]);
        assert!(m.starts_with("🎙 The user said by voice.") && m.contains("\n\nkör testerna\n\n") && m.contains("🔊"));
        assert!(wake_message(Lead::Steer, "stop", &[]).contains("while you were working (adjust course now"));
        let held = wake_message(Lead::Held, "run the full suite", &[]);
        assert!(held.contains("once that work was done, which is now") && held.contains("\n\nrun the full suite\n\n"));
        // A steer takes along what was waiting, so nothing dies with the listener.
        let both = wake_message(Lead::Steer, "use Postgres", &["update the changelog".to_string(), "bump the version".to_string()]);
        assert!(both.contains("\n\nuse Postgres\n\n") && both.contains("when your current work is done:\n\nupdate the changelog\n\nbump the version\n\n"));
        assert!(both.find("use Postgres") < both.find("update the changelog") && both.trim_end().ends_with(NOTE));
        for text in [m.as_str(), held.as_str(), both.as_str(), HALT] {
            assert!(!text.contains('—'), "no em-dashes in what Claude or the user reads");
        }
        assert!(HALT.contains("Do not call any more tools") && HALT.contains("🔊"));
    }
}
