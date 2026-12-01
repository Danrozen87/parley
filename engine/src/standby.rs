//! The standby: one ear for every session on this machine.
//!
//! A session's own listener ends: its idle cap ran out, the microphone failed, or voice mode
//! went off by voice. Before 2.7 that session was then out of reach until the user typed.
//! Now one process per machine (`parley standby`) holds the microphone whenever no ordinary
//! listener does, for every session with voice mode on or asleep, and waits for the name.
//!
//!   "Claude", "Claude, wake up", "wake up", "are you there"   the session in front wakes:
//!                                     voice on, microphone on, voice unmuted, a short sign
//!                                     of life, the ready sound, and an open floor
//!   "Claude, what needs me?"          answered at once from the sessions' state (fleet.rs)
//!   "Claude, tell the shop one to …"  the words go to that session as a prompt of the
//!                                     user's own, and the receipt names it
//!   "Claude, switch to shop"          the voice moves there, with a floor of its own;
//!   "Claude, which sessions do I       or the sessions are named and "Which one?" asked
//!    have?"                           (front.rs); the answer needs no name
//!   "take me there"                   without the name, right after a session's news
//!   "Claude, in the recipes repo, …"  a project nobody has open: looked into in the
//!                                     background, read-only, and the answer said (jobs.rs)
//!   anything else                     dropped: "dropped (N words)" in the log, nothing more
//!
//! Exactly one standby runs: it holds `standby.lock`, and a second one exits at once. It
//! parks while an ordinary listener holds the microphone, takes it once the microphone has
//! been free for a few seconds, and gives it up the moment a listener asks (`mic.yield`,
//! as listeners do among themselves). It ends when no session with voice mode is left, at
//! a typed `parley off`, or `standby_hours` after the user last used parley.
//!
//! Started at login (`parley standby always`, with `at_login = on`: login.rs), it does not
//! wait for a session. It runs with no session open and past `standby_hours`, parks and
//! comes back exactly as above, and ends only when it is asked to stop, at a typed `parley
//! off`, or when `at_login` or `standby` is switched off; then it exits with `NOT_WANTED`, so
//! that whatever started it does not start it again. A `parley off` given while the app or
//! systemd is about to start it again holds as well (`OFF_HOLDS`). A second one finds the
//! first and exits with `ANOTHER`; the app says so and tries again later. It listens only
//! with a local recogniser: without one it keeps the microphone closed, says so in
//! `standby.state`, and looks again every few seconds. What it can do with no session open:
//! start a job or a new project (jobs.rs, work.rs), answer "what's running?" and "what needs
//! me?", stop or open a job, and open Claude Code in a project (open.rs). Words that need a
//! session get one line that says none is open.
//!
//! Resting and full. Resting is all of the above: short utterances, the name looked for on
//! this computer. With no session to take words, only the name itself counts (`Hit::exact`):
//! a near miss ("cloud") or a wake phrase without the name ("I'm back", "mic on") is dropped
//! without a word, and the name with a wake phrase gets the one line. The name heard opens
//! the full mode (`full`), in either kind of standby, where no session takes the words
//! instead: the name alone plays the armed sound and the next sentence is taken; a sentence
//! that starts with the name is taken on past its pauses (`GAP`). One request is at most
//! `MOST_MS` of sound, pauses included: a longer one is dropped whole. It goes to the real
//! recogniser, as any turn said by name does, and where it belongs; one cut off (`parley
//! off`, a signal, a listener's request for the microphone) is dropped, never transcribed.
//! Back to resting after the request, or after `FULL_WAIT` of silence, with the sleep sound;
//! `standby.state` says `full` meanwhile. A question parley asks back (a new project's,
//! "Which one?") is answered in resting, as in 2.11.1: a short answer without the name, heard
//! on this computer, or a longer one that starts with the name. Its own sound is never taken
//! for the request: what the microphone heard of it is thrown away first (`settle`).
//!
//! Privacy is the rule here, not a setting: what the room says all day must not stream to a
//! service. The detector (`Detector`) takes only utterances of 3.6 seconds or less (an
//! energy gate), and transcribes them on this computer with whisper-cli when it is
//! installed; of a longer one, only the first two seconds, and only on this computer.
//! Without a local recogniser the standby still works, but only for `standby_cloud_minutes`
//! after the user last used parley, and short utterances go to ElevenLabs in that window;
//! `parley status` and the README say so. The standby started
//! at login never uses that window: at login nobody has used parley, and it listens all
//! day, so it needs the local recogniser. Nothing heard is kept or logged beyond "dropped
//! (N words)".

use crate::audio::{Chime, Got, Mic, Speaker};
use crate::cfg::{log, state_dir, t, Cfg, Msg, LANGS};
use crate::engines::{self, Spoke};
use crate::fleet::{self, Door, Member, Voice};
use crate::hooks::{self, Lock, Session, VOICE};
use crate::route::{self, Call};
use crate::vad::{Ev, Vad};
use crate::{lane, live, record, text};
use serde_json::json;
use std::fs;
use std::time::{Duration, Instant};

/// The name the standby goes by where a session id is expected: the microphone's holder, its lane.
pub const SID: &str = "standby";
const LOCK: &str = "standby.lock";
/// The microphone must have been free this long before the standby takes it: a listener that
/// is about to start (a turn that just began) gets it without a tug of war.
const FREE_FOR: Duration = Duration::from_secs(3);
/// Longer than this is not a call for Claude: a television, a meeting.
const SHORT_MS: usize = 3600;
/// Of a longer utterance, this much of its start is checked for the name, on this computer only.
const HEAD_MS: usize = 2000;
/// The exit code of a standby started at login that is not wanted (`parley off`, `at_login =
/// off`, `standby = off`): the app at login and systemd do not start it again.
pub const NOT_WANTED: i32 = 3;
/// The exit code of a standby started at login that found another one listening (a second
/// app, or one started by hand): the app says so and tries again later.
pub const ANOTHER: i32 = 4;
/// The standby started at login: its process id, while it runs.
const ALWAYS: &str = "standby.always";
/// What the standby started at login is doing, in one word, for the app in the menu bar and
/// `parley login status`: `listening`, `parked`, `needs-local` or `no-microphone`.
pub const STATE: &str = "standby.state";
/// `parley off` asks the standby started at login to end, with this flag. It also holds
/// while the app or systemd is about to start the standby again after it ended some other
/// way: a standby that starts finds a recent one and ends at once (`OFF_HOLDS`).
pub const OFF: &str = "standby.off";
/// How long a `parley off` holds for a standby that starts after it: longer than the
/// longest pause before the app (five minutes) or systemd (30 s) starts it again. The app
/// at login and its "Start listening", and `parley login on`, clear it first.
const OFF_HOLDS: Duration = Duration::from_secs(10 * 60);

pub fn wanted(cfg: &Cfg) -> bool {
    cfg.get("standby") != "off"
}

/// Is a standby running on this machine?
pub fn running() -> bool {
    Lock::busy(LOCK)
}

/// The standby started at login, if it runs: its process id.
pub fn always_pid() -> Option<u32> {
    let path = state_dir().join(ALWAYS);
    let pid = fs::read_to_string(&path).ok()?.trim().parse::<u32>().ok()?;
    let written = fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    crate::os::alive_since(pid, written).then_some(pid)
}

/// What the standby started at login is doing, when it runs (`STATE`).
pub fn always_state() -> Option<String> {
    always_pid()?;
    fs::read_to_string(state_dir().join(STATE)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// `parley off` and `parley login off`: the standby started at login ends, and is not started
/// again until the next login or until it is started by hand. Written whether or not it runs
/// right now: between two runs, the app or systemd is about to start it again.
pub fn end_always() {
    let _ = crate::os::touch(&state_dir().join(OFF));
}

/// A fresh start (`parley login on`): an earlier `parley off` no longer holds.
pub fn clear_off() {
    let _ = fs::remove_file(state_dir().join(OFF));
}

/// Does a `parley off` hold for a standby starting now? One written in the last
/// `OFF_HOLDS` does; an older one is from before, and is removed.
fn off_holds() -> bool {
    let path = state_dir().join(OFF);
    let Ok(at) = fs::metadata(&path).and_then(|m| m.modified()) else { return false };
    if at.elapsed().is_ok_and(|age| age > OFF_HOLDS) {
        let _ = fs::remove_file(&path);
        return false;
    }
    true
}

/// Write what the standby started at login is doing, when it changed.
fn note_state(word: &str) {
    let path = state_dir().join(STATE);
    if fs::read_to_string(&path).ok().as_deref() != Some(word) {
        let _ = fs::write(path, word);
    }
}

/// The language the standby last heard, for the strip's label and its own words.
pub fn lang() -> Option<&'static str> {
    fs::read_to_string(state_dir().join("standby.lang")).ok().and_then(|l| text::lang2(l.trim()))
}

/// The sessions the standby is there for: voice mode on, or asleep after it went off by voice.
pub fn reachable(all: &[Member]) -> Vec<&Member> {
    all.iter().filter(|m| m.voice != Voice::Off).collect()
}

/// Start the standby, unless it runs already, is switched off, or nobody is left to wake.
/// Returns at once.
pub fn start(why: &str) {
    let cfg = Cfg::load();
    if !wanted(&cfg) || running() || reachable(&fleet::members()).is_empty() {
        return;
    }
    log(&format!("standby: starting ({why})"));
    live::detach("standby", &json!({ "why": why }), |_| {});
}

/// Is there a recogniser on this computer (whisper-cli and its model)?
pub fn local(cfg: &Cfg) -> bool {
    engines::which(cfg.get("whisper_cmd")).is_some() && crate::cfg::expand(cfg.get("whisper_model")).is_file()
}

/// How the standby recognises the name, in words for `status` and the log.
pub fn how(cfg: &Cfg) -> String {
    if local(cfg) {
        "on this computer (whisper-cli): nothing it hears leaves the machine unless it starts with the name".to_string()
    } else {
        format!(
            "in the cloud: no local recogniser, so short utterances (about 3 s) go to ElevenLabs, and only for {} minutes after you last used parley",
            cfg.num("standby_cloud_minutes", 0.05, 1440.0) as u64
        )
    }
}

// ───────────────────────── the detector ─────────────────────────

/// A call for Claude, heard.
pub struct Hit {
    pub call: Call,
    /// How sure the detector is: 1.0 for the name as written, less for a near miss.
    pub confidence: f32,
    /// The whole utterance, for the real recogniser when the name came with a sentence.
    pub pcm: Vec<i16>,
    pub lang: Option<&'static str>,
    /// When the utterance ended.
    pub ended: Instant,
    /// Said with the name. Without it, an utterance gets through only as the answer to a
    /// question parley just asked ("shop or shop admin?", jobs.rs), and as nothing else.
    pub named: bool,
    /// The name itself was heard (`route::exact_name`), not a near miss such as "cloud" and
    /// not a wake phrase without it ("I'm back"). With no session open, nothing less counts.
    pub exact: bool,
    /// The name and nothing more ("Claude", "hey Claude"): the request follows.
    pub alone: bool,
}

/// What waits for the name: frames in, a hit with a confidence out. One implementation for
/// now (`Gate`); a keyword spotter can take its place behind the same two calls.
pub trait Detector {
    /// One 20 ms frame of 16 kHz mono audio.
    fn push(&mut self, frame: &[f32]) -> Option<Hit>;
    /// Forget what was heard so far (parley's own voice was playing).
    fn reset(&mut self);
}

/// The first detector: an energy gate that lets through only short utterances, and a
/// recogniser for those, on this computer when there is one.
pub struct Gate {
    vad: Vad,
    cfg: Cfg,
    local: bool,
    wake: Vec<String>,
}

impl Gate {
    pub fn new(cfg: &Cfg) -> Gate {
        let hint = cfg.fixed_lang().or_else(lang).unwrap_or("en");
        Gate { vad: Vad::from_cfg(cfg, None), cfg: cfg.with("lang", hint), local: local(cfg), wake: cfg.list("wake_words") }
    }

    fn recognise(&self, pcm: &[i16]) -> Option<(String, Option<&'static str>)> {
        let engine = if self.local { "whisper" } else { "elevenlabs" };
        match engines::transcribe_with(&self.cfg, engine, pcm) {
            Ok(heard) => Some(heard),
            Err(e) => {
                log(&format!("standby: could not transcribe ({engine}): {e}"));
                None
            }
        }
    }
}

/// How sure a call is, from the words that carried it.
fn confidence(heard: &str, wake: &[String]) -> f32 {
    let folded = text::fold(heard);
    if folded.split(' ').any(|w| w == "claude") {
        1.0
    } else if folded.split(' ').any(|w| wake.iter().any(|k| k == w)) {
        0.8
    } else {
        0.6
    }
}

impl Detector for Gate {
    fn push(&mut self, frame: &[f32]) -> Option<Hit> {
        let Ev::End(pcm) = self.vad.push(frame) else { return None };
        let ended = Instant::now();
        let ms = pcm.len() / 16;
        let (heard, lang) = if ms <= SHORT_MS {
            self.recognise(&pcm)?
        } else if self.local {
            // A longer one may still begin with the name: its start is checked here, and
            // nothing of it leaves the machine unless it does.
            let (head, lang) = self.recognise(&pcm[..HEAD_MS * 16])?;
            match route::wake_call(&head, &self.wake) {
                Some(Call::Sentence(_)) => (head, lang),
                _ => {
                    log(&format!("standby: dropped ({} ms of speech, too long for a call)", ms));
                    return None;
                }
            }
        } else {
            log(&format!("standby: dropped ({ms} ms of speech, too long to send for a call)"));
            return None;
        };
        let words = text::word_count(&heard);
        // "Open Claude in shop" has the name inside it, not in front (open.rs). Without the
        // name, it is no call.
        let named_inside = text::fold(&heard).split(' ').any(|w| self.wake.iter().any(|k| k == w));
        let call = route::wake_call(&heard, &self.wake)
            .or_else(|| crate::open::read(&heard, &self.wake).filter(|_| named_inside).map(|_| Call::Sentence(heard.clone())));
        let (exact, alone) = (route::exact_name(&heard, &self.wake), route::name_alone(&heard, &self.wake));
        match call {
            Some(call) => Some(Hit { confidence: confidence(&heard, &self.wake), call, pcm, lang, ended, named: true, exact, alone }),
            None if crate::jobs::awaiting() || crate::front::standby_asking() || fleet::news().is_some() => {
                Some(Hit { confidence: 0.5, call: Call::Sentence(heard), pcm, lang, ended, named: false, exact: false, alone: false })
            }
            None => {
                log(&format!("standby: dropped ({words} words)"));
                None
            }
        }
    }

    fn reset(&mut self) {
        self.vad.reset();
    }
}

// ───────────────────────── waking a session ─────────────────────────

/// Signs of life when the lane has none in time, per language: short, and never the same
/// twice in a row.
const ALIVE: [[&str; 4]; 5] = [
    ["I'm here.", "Back with you.", "Here. Go ahead.", "I'm listening."],
    ["Jag är här.", "Tillbaka.", "Här. Varsågod.", "Jag lyssnar."],
    ["Bin da.", "Wieder da.", "Ich höre.", "Da bin ich. Schieß los."],
    ["Je suis là.", "De retour.", "Je t'écoute.", "Me voilà. Vas-y."],
    ["Aquí estoy.", "De vuelta.", "Te escucho.", "Aquí. Dime."],
];

/// A sign of life from the pool: not the one said last.
pub fn alive_line(lang: Option<&str>) -> &'static str {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    let last = fs::read_to_string(state_dir().join("woke")).ok().and_then(|n| n.trim().parse::<usize>().ok());
    let next = last.map_or((record::now_ms() / 1000) as usize % ALIVE[i].len(), |n| (n + 1) % ALIVE[i].len());
    let _ = fs::write(state_dir().join("woke"), next.to_string());
    ALIVE[i][next]
}

/// Back to defaults for a session: voice mode on in its own folder, the microphone on, the
/// voice unmuted, its lane on the way. `via` names who did it, for the log and the record.
pub fn restore(m: &Member, cfg: &Cfg, via: &str) -> Option<Session> {
    let st = m.session()?;
    let was = (st.on(), crate::surface::muted(&st), crate::surface::deaf(&st));
    if !st.on() {
        st.set_on(true, &m.cwd);
    }
    let _ = fs::remove_file(st.path("mute"));
    let _ = fs::remove_file(st.path("deaf"));
    if was != (true, false, false) {
        record::switch(&st, cfg, "voice-on", via);
        log(&format!("a session was put back to defaults ({via}): voice mode on, microphone on, voice unmuted"));
    }
    lane::ensure(&st, cfg);
    Some(st)
}

/// Wake a session: back to defaults, a sign of life in the user's language (written by its
/// lane when one is warm and answers in time, from the pool otherwise), the ready sound and
/// an open floor, in a listener of its own (`parley floor`). The caller has let go of the
/// microphone. False when the session cannot be woken.
pub fn wake(m: &Member, cfg: &Cfg, lang: Option<&str>, via: &str) -> bool {
    let Some(st) = restore(m, cfg, via) else { return false };
    fleet::set_front(&st.sid);
    fleet::used();
    let budget = lane::budget(cfg).min(Duration::from_millis(900));
    let written = if lane::wanted(cfg) { lane::sign_of_life(&st, &m.name, lang, budget) } else { None };
    log(&format!("{}: woken ({via}), its sign of life {}", m.name, if written.is_some() { "in the model's words" } else { "from the pool" }));
    let line = written.unwrap_or_else(|| alive_line(lang).to_string());
    live::detach("floor", &json!({ "sid": st.sid, "say": line, "lang": lang }), |_| {});
    true
}

/// The strip's asleep label was clicked (`parley switch <session> wake`).
pub fn wake_click(st: &Session, cfg: &Cfg) {
    let all = fleet::members();
    let m = all.iter().find(|m| m.sid == st.sid).cloned().unwrap_or_else(|| Member {
        sid: st.sid.clone(),
        cwd: fs::read_to_string(st.path("on")).unwrap_or_default(),
        name: "Claude".to_string(),
        voice: Voice::Asleep,
        state: fleet::State::Idle,
        asked: None,
        replied: None,
        waiting_since: None,
        here: None,
        surface: "terminal".to_string(),
        fullscreen: None,
        alive: None,
    });
    hooks::ask_to_yield(None);
    wake(&m, cfg, cfg.fixed_lang().or_else(|| st.lang()).or_else(lang), "strip");
}

// ───────────────────────── the process ─────────────────────────

/// The microphone and what the standby has said about it.
struct Ear {
    mic: Option<Mic>,
    spk: Option<Speaker>,
    /// A recording that ended (tests): opened again only when the file changes.
    ended: Option<Option<std::time::SystemTime>>,
    /// The recording's stamp when it was opened.
    opened: Option<std::time::SystemTime>,
    /// Device lost: failed reopenings in a row, and when to try next.
    failures: u32,
    retry_at: Instant,
    last_frame: Instant,
    said_headset: bool,
    /// Started at login: what it is doing goes in `STATE`.
    always: bool,
}

fn mic_file_stamp() -> Option<std::time::SystemTime> {
    let path = std::env::var_os("PARLEY_MIC_FILE")?;
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Ear {
    /// Let go of the microphone. A recording (tests) is opened again only once it changes.
    fn close(&mut self) {
        if self.mic.take().is_some_and(|m| m.synthetic) {
            self.ended = Some(self.opened);
        }
    }

    /// Open the microphone, or schedule the next try: half a second, then doubling to half a
    /// minute; from the third failure on with `input_device = auto`. Never gives up.
    fn open(&mut self, cfg: &Cfg) {
        let tried = if self.failures >= 3 { cfg.with("input_device", "auto") } else { cfg.with("input_device", cfg.get("input_device")) };
        // A recording's stamp is taken before it is read: one written while it is being read
        // has a newer stamp, and is read again (`ended`). Taken after, such a recording was
        // never heard, and the next was waited for in vain (macOS CI under load).
        let stamp = mic_file_stamp();
        match Mic::open_standby(&tried) {
            Ok(mic) => {
                if self.failures > 0 {
                    log(&format!("standby: the microphone is back after {} attempt(s): {}", self.failures, mic.plan.story()));
                }
                let _ = fs::write(state_dir().join("standby.mic"), mic.plan.story());
                if mic.plan.call_quality && !self.said_headset {
                    self.said_headset = true;
                    log(&format!("standby: {} is the only microphone, so the headset runs in call quality while the standby listens", mic.plan.name));
                    say(cfg, &mut self.spk, None, t(lang(), Msg::CallQuality));
                }
                self.opened = stamp;
                self.mic = Some(mic);
                (self.failures, self.last_frame, self.ended) = (0, Instant::now(), None);
            }
            Err(e) => {
                self.failures += 1;
                let wait = Duration::from_millis(500 * 2u64.saturating_pow(self.failures.min(6) - 1)).min(Duration::from_secs(30));
                log(&format!("standby: the microphone could not be opened ({e}); trying again in {} ms (attempt {})", wait.as_millis(), self.failures));
                self.retry_at = Instant::now() + wait;
            }
        }
    }
}

/// Say a line in parley's own voice, never over another.
fn say(cfg: &Cfg, spk: &mut Option<Speaker>, lang: Option<&str>, line: &str) -> Spoke {
    let _voice = Lock::wait(VOICE, hooks::VOICE_WAIT);
    engines::speak(cfg, spk, line, lang, &mut crate::stopping)
}

/// Why the standby stops listening for now.
enum Pause {
    /// A listener asked for the microphone.
    Yielded,
    /// Time to end, or (started at login) to look again.
    End(End),
    /// It handed the floor to a session.
    Handed,
}

/// Why a standby stops.
#[derive(Clone, Copy)]
enum End {
    /// The process ends: asked to stop, or nobody left to wake.
    Done(&'static str),
    /// Started at login: the process ends and is not started again (`NOT_WANTED`).
    Unwanted(&'static str),
    /// Started at login: the microphone is let go and the reason looked at again (the
    /// settings changed, the local recogniser went away).
    Again(&'static str),
}

impl End {
    fn why(self) -> &'static str {
        match self {
            End::Done(w) | End::Unwanted(w) | End::Again(w) => w,
        }
    }
}

/// How this standby was started: by a voice session, or at login (`parley standby always`).
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Session,
    Always,
}

/// Entry point for `parley standby`, and for `parley standby always` at login.
pub fn run(always: bool) -> i32 {
    let mut input = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
    if always {
        return run_always();
    }
    let Some(_one) = Lock::try_take(LOCK) else { return 0 };
    let cfg = Cfg::load();
    if !wanted(&cfg) {
        return 0;
    }
    let hours = cfg.num("standby_hours", 0.001, 72.0);
    crate::os::watchdog(Duration::from_secs_f64(hours * 3600.0 + 3600.0)); // whatever else happens, this process ends
    let why = serde_json::from_str::<serde_json::Value>(&input).ok().and_then(|v| v["why"].as_str().map(str::to_string)).unwrap_or_default();
    log(&format!("standby: running ({why}); recognising {}", if local(&cfg) { "on this computer" } else { "in the cloud, short utterances only" }));
    let _ = fs::write(state_dir().join("standby"), std::process::id().to_string());
    let end = serve(&cfg, Mode::Session);
    log(&format!("standby: ended ({})", end.why()));
    let _ = fs::remove_file(state_dir().join("standby"));
    0
}

/// Started at login, the standby has no session to wait for. It waits for the local
/// recogniser and for the lock instead, and ends only when it is asked to or not wanted.
fn run_always() -> i32 {
    // One at a time: a second one (a second app at login) is not wanted, and is not started again.
    let Some(_only) = Lock::try_take("standby.always.lock") else {
        log("standby: another standby started at login runs already");
        return ANOTHER;
    };
    // A `parley off` given a moment ago, while the app or systemd was about to start this
    // one again, holds; an older one is from before (`off_holds`).
    if off_holds() {
        log("standby: started at login after a parley off; not wanted");
        return NOT_WANTED;
    }
    if let Ok(mut f) = crate::os::private_file(&state_dir().join(ALWAYS), false) {
        let _ = std::io::Write::write_all(&mut f, std::process::id().to_string().as_bytes());
    }
    log("standby: started at login");
    let mut told = false;
    let (code, why) = loop {
        if crate::stopping() {
            break (0, "asked to stop");
        }
        let cfg = Cfg::load();
        if let Some(why) = unwanted(&cfg) {
            break (NOT_WANTED, why);
        }
        if !local(&cfg) {
            if !told {
                told = true;
                log("standby: no local recogniser (whisper-cli and its model), so the standby started at login keeps the microphone closed");
            }
            note_state("needs-local");
            pause(Duration::from_secs(5));
            continue;
        }
        told = false;
        // Another standby (one a voice session started) has the lock: this one waits its turn.
        let Some(one) = Lock::try_take(LOCK) else {
            note_state(if hooks::mic_holder().is_some_and(|(_, sid)| sid == SID) { "listening" } else { "parked" });
            pause(Duration::from_secs(1));
            continue;
        };
        log("standby: running (started at login); recognising on this computer");
        let _ = fs::write(state_dir().join("standby"), std::process::id().to_string());
        let end = serve(&cfg, Mode::Always);
        let _ = fs::remove_file(state_dir().join("standby"));
        drop(one);
        match end {
            End::Again(why) => log(&format!("standby: {why}; looking again")),
            End::Unwanted(why) => break (NOT_WANTED, why),
            End::Done(why) => break (0, why),
        }
    };
    log(&format!("standby: ended ({why})"));
    let _ = fs::remove_file(state_dir().join(STATE));
    let _ = fs::remove_file(state_dir().join(ALWAYS));
    if code == NOT_WANTED {
        let _ = fs::remove_file(state_dir().join(OFF));
    }
    code
}

/// Why the standby started at login should not run at all, if it should not.
fn unwanted(cfg: &Cfg) -> Option<&'static str> {
    if state_dir().join(OFF).exists() {
        Some("parley off")
    } else if !wanted(cfg) {
        Some("standby = off")
    } else if !cfg.on("at_login") {
        Some("at_login = off")
    } else {
        None
    }
}

/// Sleep, but stop at once when asked to stop or told `parley off`.
fn pause(d: Duration) {
    let until = Instant::now() + d;
    while Instant::now() < until && !crate::stopping() && !state_dir().join(OFF).exists() {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The config file's time, to tell when the settings changed.
fn config_stamp() -> Option<std::time::SystemTime> {
    fs::metadata(crate::cfg::config_path()).and_then(|m| m.modified()).ok()
}

/// What a standby keeps track of while it runs.
struct Run {
    mode: Mode,
    began: Instant,
    /// When closed sessions were last looked for.
    checked: Instant,
    /// The config file's time when this run began.
    stamp: Option<std::time::SystemTime>,
    /// When what an open left behind was last looked after (`look_after`).
    tended: Instant,
}

/// Hold the microphone whenever nobody else does, and listen for the name, until it is
/// time to end.
fn serve(cfg: &Cfg, mode: Mode) -> End {
    let mut run = Run {
        mode,
        began: Instant::now(),
        checked: Instant::now() - Duration::from_secs(60),
        stamp: config_stamp(),
        tended: Instant::now() - Duration::from_secs(60),
    };
    let mut ear = Ear {
        mic: None,
        spk: None,
        ended: None,
        opened: None,
        failures: 0,
        retry_at: Instant::now(),
        last_frame: Instant::now(),
        said_headset: false,
        always: mode == Mode::Always,
    };
    let mut free_since: Option<Instant> = None;
    loop {
        if crate::stopping() {
            return End::Done("asked to stop");
        }
        if let Some(end) = over(cfg, &mut run) {
            return end;
        }
        look_after(cfg, &mut ear, &mut run);
        // Park while somebody else listens, and take the microphone only once it has been free a while.
        if hooks::mic_holder().is_some() {
            if mode == Mode::Always {
                note_state("parked");
            }
            free_since = None;
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        let free = *free_since.get_or_insert_with(Instant::now);
        if free.elapsed() < FREE_FOR {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let Some(lock) = hooks::try_mic(SID) else { continue };
        log("standby: listening for the name");
        let pause = listen(cfg, &mut ear, &mut run);
        ear.close();
        hooks::release(Some(lock));
        free_since = None;
        match pause {
            Pause::Yielded => log("standby: a listener took the microphone; parked"),
            Pause::Handed => {}
            Pause::End(end) => return end,
        }
    }
}

/// A reason to end, if there is one. For a standby a session started: nobody left to wake,
/// the hours are up, or the cloud window closed. For one started at login: `parley off`,
/// `at_login` or `standby` switched off, the settings changed, or the local recogniser is
/// gone. Closed sessions are cleaned up once a minute.
fn over(cfg: &Cfg, run: &mut Run) -> Option<End> {
    if run.mode == Mode::Always {
        if let Some(why) = unwanted(cfg) {
            return Some(End::Unwanted(why));
        }
        if config_stamp() != run.stamp {
            return Some(End::Again("the settings changed"));
        }
        if !local(cfg) {
            return Some(End::Again("the local recogniser is gone"));
        }
        // Closed sessions are looked for only while there are sessions to look for: asking
        // Claude Code starts a process, and this standby may run for days.
        if run.checked.elapsed() > Duration::from_secs(60) && !reachable(&fleet::members()).is_empty() {
            forget_closed(cfg, run);
        }
        return None;
    }
    if !wanted(cfg) {
        return Some(End::Done("standby = off"));
    }
    let since = fleet::since_used().min(run.began.elapsed());
    if since > Duration::from_secs_f64(cfg.num("standby_hours", 0.001, 72.0) * 3600.0) {
        return Some(End::Done("standby_hours since parley was last used"));
    }
    if !local(cfg) && since > Duration::from_secs_f64(cfg.num("standby_cloud_minutes", 0.05, 1440.0) * 60.0) {
        return Some(End::Done("standby_cloud_minutes since parley was last used, and no local recogniser"));
    }
    let all = if run.checked.elapsed() > Duration::from_secs(60) { forget_closed(cfg, run) } else { fleet::members() };
    reachable(&all).is_empty().then_some(End::Done("no session with voice mode is left"))
}

/// What a session opened by voice left behind (open.rs, `tend`), once a second: each line
/// is said once. True when something was said.
fn look_after(cfg: &Cfg, ear: &mut Ear, run: &mut Run) -> bool {
    if run.tended.elapsed() < Duration::from_secs(1) {
        return false;
    }
    run.tended = Instant::now();
    let lines = crate::open::tend(cfg);
    for (line, lang) in &lines {
        say(cfg, &mut ear.spk, *lang, line);
    }
    !lines.is_empty()
}

/// Sessions closed in Claude Code are switched off; those still open are returned.
fn forget_closed(cfg: &Cfg, run: &mut Run) -> Vec<Member> {
    run.checked = Instant::now();
    let all = fleet::members_checked(cfg);
    for m in all.iter().filter(|m| m.alive == Some(false) && m.voice != Voice::Off) {
        if let Some(st) = m.session() {
            log(&format!("standby: {} was closed in Claude Code; forgotten", m.name));
            st.set_on(false, "");
        }
    }
    all.into_iter().filter(|m| m.alive != Some(false)).collect()
}

/// Listen for the name until a listener wants the microphone, a call was handed on, or it
/// is time to end.
fn listen(cfg: &Cfg, ear: &mut Ear, run: &mut Run) -> Pause {
    let mut gate = Gate::new(cfg);
    let mut tick = Instant::now();
    let mut muted_until = Instant::now();
    if ear.mic.is_none() && ear.ended.is_none_or(|stamp| mic_file_stamp() != stamp) {
        ear.open(cfg);
    }
    loop {
        if tick.elapsed() > Duration::from_millis(100) {
            tick = Instant::now();
            if hooks::yielded() {
                return Pause::Yielded;
            }
            if crate::stopping() {
                return Pause::End(End::Done("asked to stop"));
            }
            if let Some(end) = over(cfg, run) {
                return Pause::End(end);
            }
            if run.mode == Mode::Always {
                note_state(if ear.mic.is_none() && ear.failures > 0 { "no-microphone" } else { "listening" });
            }
            // "Are you asking me to create a new project?" had no answer: the sentence it
            // held goes where it would have gone, word for word (new_project.rs). Also one a
            // session's listener held, when that listener has gone.
            if let Some((said, rest, owner)) = crate::new_project::expired(None) {
                let all = fleet::members_checked(cfg);
                match all.iter().find(|m| !owner.is_empty() && m.sid == owner) {
                    Some(m) => drop(hand(cfg, &mut ear.spk, &all, m, &rest, lang(), Instant::now())),
                    None => drop(routed(cfg, &mut ear.spk, &all, &said, lang(), Instant::now(), None)),
                }
            }
            // "Which one?" about the sessions had no answer: nothing is done (front.rs).
            crate::front::lapsed(cfg, None);
            // A session opened by voice that did not start, or did not take the words.
            if look_after(cfg, ear, run) {
                settle(ear);
                gate.reset();
            }
        }
        // No microphone: try again when it is time; a recording that ended, when it changes.
        if ear.mic.is_none() {
            let changed = ear.ended.is_some_and(|stamp| mic_file_stamp() != stamp);
            if (ear.ended.is_none() && Instant::now() >= ear.retry_at) || changed {
                ear.open(cfg);
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        let got = ear.mic.as_ref().map_or(Got::Timeout, |m| m.recv(Duration::from_millis(100)));
        let frame = match got {
            Got::Frame(f) => f,
            Got::Closed => {
                ear.close();
                gate.reset();
                continue;
            }
            Got::Timeout => {
                if ear.last_frame.elapsed() > Duration::from_secs(2) {
                    log("standby: the microphone stopped delivering audio; opening it again");
                    ear.mic = None;
                    ear.failures = ear.failures.max(1);
                    ear.retry_at = Instant::now();
                    gate.reset();
                }
                continue;
            }
        };
        ear.last_frame = Instant::now();
        if Lock::busy(VOICE) {
            gate.reset();
            muted_until = Instant::now() + Duration::from_millis(300);
            continue;
        }
        if Instant::now() < muted_until {
            continue;
        }
        let Some(hit) = gate.push(&frame) else { continue };
        if let Some(pause) = heard(cfg, ear, run, hit) {
            return pause;
        }
        if let Some(m) = &ear.mic {
            m.drain();
        }
        gate.reset();
    }
}

/// A call was heard. Some when the standby stops listening for now.
fn heard(cfg: &Cfg, ear: &mut Ear, run: &mut Run, hit: Hit) -> Option<Pause> {
    // With no session to take words, only the name itself counts: a near miss ("cloud", which
    // a television says all day) or a wake phrase without the name ("I'm back") is dropped,
    // and nothing is said or sent.
    if hit.named && !hit.exact && reachable(&fleet::members()).is_empty() {
        log(&format!("standby: dropped (a call without the name itself, confidence {:.1}, and no session to take it)", hit.confidence));
        return None;
    }
    fleet::used();
    let lang = cfg.fixed_lang().or(hit.lang).or_else(lang);
    if let Some(l) = hit.lang {
        let _ = fs::write(state_dir().join("standby.lang"), l);
    }
    let all = fleet::members_checked(cfg);
    match hit.call {
        Call::Wake => {
            log(&format!("standby: heard a call (confidence {:.1}); waking the session in front", hit.confidence));
            let Some(m) = pick(&all, None) else {
                // No session to wake: the name alone opens the full mode, where the standby
                // takes the request itself. The name with a wake phrase gets one line.
                if hit.alone {
                    return full(cfg, ear, run, Vec::new(), None, lang, hit.ended);
                }
                log("standby: the name with a wake phrase, and no session to wake");
                say(cfg, &mut ear.spk, lang, no_session(&all, lang));
                return None;
            };
            if m.alive == Some(false) {
                gone(cfg, ear, m, lang);
                return None;
            }
            ear.close(); // the floor takes the microphone next
            wake(m, cfg, lang, "voice").then_some(Pause::Handed)
        }
        // Not by name: an answer to "Which one?", "take me there" right after a session's
        // news, an answer to "shop or shop admin?", or nothing.
        Call::Sentence(rest) if !hit.named => unnamed(cfg, ear, &all, &rest, lang, hit.ended),
        Call::Sentence(rest) => {
            log(&format!("standby: heard a sentence by name (confidence {:.1})", hit.confidence));
            full(cfg, ear, run, hit.pcm, Some(rest), lang, hit.ended)
        }
    }
}

/// How long the standby waits for the request after the name alone before it rests again.
const FULL_WAIT: Duration = Duration::from_secs(8);
/// A pause this long after an utterance, on top of the one that ended it, and the turn goes
/// on when speech starts again: a long request said with pauses is one request.
const GAP: Duration = Duration::from_millis(700);
/// The most sound one request may take, from its first word to its last, the pauses between
/// its parts included. A request that runs on past this is not one: a television, a meeting.
/// It is dropped whole, and nothing of it is sent.
const MOST_MS: usize = 30_000;

/// The name was heard: the standby takes one request whole, as a session's listener takes a
/// turn (it was addressed by name, so it goes to the real recogniser like any turn), up to
/// `MOST_MS` of sound. `pcm` is what was heard with the name, if anything; with the name
/// alone the armed sound says the next sentence is taken. Back to resting when it is done,
/// after `FULL_WAIT` of silence, or when it ran too long, with the sleep sound and nothing
/// more. A question parley asks back ("What should I call it?") is answered in resting, as
/// in 2.11.1: a short answer heard on this computer, or a longer one that starts with the name.
#[allow(clippy::too_many_arguments)]
fn full(cfg: &Cfg, ear: &mut Ear, run: &mut Run, pcm: Vec<i16>, local_words: Option<String>, lang: Option<&str>, ended: Instant) -> Option<Pause> {
    if ear.always {
        note_state("full");
    }
    let alone = pcm.is_empty();
    if alone {
        chime(cfg, ear, Chime::Armed);
        log("standby: the name alone; taking the request that follows");
        // Its own sound is never the request: what the microphone heard of the chime goes.
        // After a sentence with the name nothing was played, and what the microphone has
        // queued since is the rest of that sentence, so it is kept.
        settle(ear);
    }
    let pause = match take(cfg, ear, run, pcm, if alone { FULL_WAIT } else { GAP }) {
        Took::Cut(pause) => {
            log("standby: the request was cut off before it ended; nothing of it was sent");
            Some(pause)
        }
        Took::Nothing => {
            log("standby: nothing followed the name; resting again");
            chime(cfg, ear, Chime::Sleep);
            None
        }
        Took::TooLong => {
            log(&format!("standby: the request ran past {} s; dropped, and nothing of it was sent", MOST_MS / 1000));
            chime(cfg, ear, Chime::Sleep);
            None
        }
        Took::Words(pcm) => {
            let names = cfg.list("wake_words");
            let heard = match engines::transcribe(cfg, &pcm) {
                Ok(h) => Some((route::addressed(&h.text, &names).unwrap_or(h.text), lang.or(h.lang))),
                // The words the local recogniser heard with the name, when there are any.
                Err(e) => {
                    log(&format!("standby: the real recogniser failed ({e}){}", if local_words.is_some() { "; using the local words" } else { "" }));
                    local_words.map(|w| (w, lang))
                }
            };
            match heard {
                Some((words, lang)) => {
                    let all = fleet::members_checked(cfg);
                    routed(cfg, &mut ear.spk, &all, &words, lang, ended, None).then_some(Pause::Handed)
                }
                None => {
                    say(cfg, &mut ear.spk, lang, t(lang, Msg::NotCaught));
                    None
                }
            }
        }
    };
    if ear.always && !matches!(pause, Some(Pause::End(_))) {
        note_state("listening");
    }
    pause
}

/// Wait out the standby's own sound, then forget what the microphone heard of it, as a
/// session's listener does (listen.rs, `settle`). `take` starts a voice detector of its own.
fn settle(ear: &mut Ear) {
    if let Some(s) = &ear.spk {
        s.finish(&mut || false);
    }
    if let Some(m) = &ear.mic {
        m.drain();
    }
}

/// Words without the name: an answer to "Which one?", "take me there" right after a
/// session's news, an answer to "shop or shop admin?" or a new project's question, or nothing.
fn unnamed(cfg: &Cfg, ear: &mut Ear, all: &[Member], rest: &str, lang: Option<&str>, ended: Instant) -> Option<Pause> {
    let names = cfg.list("wake_words");
    if let Some(done) = crate::front::answer(cfg, rest, &names, lang, None) {
        return say_done(cfg, &mut ear.spk, done, lang).then_some(Pause::Handed);
    }
    if let Some(i) = fleet::news().and_then(|sid| all.iter().position(|m| m.sid == sid)).filter(|_| crate::front::goes(rest, &names)) {
        log("standby: the voice moves to the session whose news was just said");
        let done = crate::front::go(cfg, &all[i], lang, None, "voice");
        return say_done(cfg, &mut ear.spk, done, lang).then_some(Pause::Handed);
    }
    match crate::jobs::request(cfg, rest, all, &names, None, lang, false) {
        // "Are you asking me to create a new project?" answered no, or with something
        // else: the sentence held goes where it would have gone, word for word. Words
        // without the name that were no answer go nowhere, as always.
        Some(crate::jobs::Plan::Release { said, .. }) => {
            if routed(cfg, &mut ear.spk, all, &said, lang, ended, None) {
                return Some(Pause::Handed);
            }
        }
        Some(plan) => {
            let line = crate::jobs::act(cfg, &plan, lang, None, rest);
            say(cfg, &mut ear.spk, lang, &line);
        }
        None => log(&format!("standby: dropped ({} words, not an answer to the question asked)", text::fold(rest).split(' ').count())),
    }
    None
}

/// A chime, when chimes are on.
fn chime(cfg: &Cfg, ear: &mut Ear, which: Chime) {
    if cfg.on("chimes") {
        if let Some(s) = engines::speaker(&mut ear.spk, cfg) {
            s.chime(which);
        }
    }
}

/// What came of listening on for a request.
enum Took {
    /// The request, whole.
    Words(Vec<i16>),
    /// Nothing was said in time.
    Nothing,
    /// It ran past `MOST_MS`: dropped.
    TooLong,
    /// Cut off: asked to stop, `parley off`, a listener wants the microphone, or the
    /// standby's reason to run is gone. What was heard is dropped, never transcribed.
    Cut(Pause),
}

/// Listen on for a request: speech that starts within `wait` is taken, and after each
/// utterance `GAP` more is waited for the next part, up to `MOST_MS` of sound in all.
/// Parley's own voice is never taken. `pcm` is what was heard already. The reasons to end
/// (`over`, a signal, a listener's request for the microphone) are looked at as it goes.
fn take(cfg: &Cfg, ear: &mut Ear, run: &mut Run, mut pcm: Vec<i16>, wait: Duration) -> Took {
    let mut vad = Vad::from_cfg(cfg, None);
    let mut until = Instant::now() + wait;
    let mut tick = Instant::now() - Duration::from_secs(1);
    // The sound of the request so far: what came with the name, then every frame once it
    // has begun, pauses included.
    let mut heard_ms = pcm.len() / 16;
    loop {
        if heard_ms > MOST_MS {
            return Took::TooLong;
        }
        if tick.elapsed() >= Duration::from_millis(100) {
            tick = Instant::now();
            // `parley off` first: it also asks every listener to yield.
            if let Some(end) = over(cfg, run) {
                return Took::Cut(Pause::End(end));
            }
            if hooks::yielded() {
                return Took::Cut(Pause::Yielded);
            }
            if crate::stopping() {
                return Took::Cut(Pause::End(End::Done("asked to stop")));
            }
        }
        let talking = vad.talking();
        if !talking && Instant::now() > until {
            return if pcm.is_empty() { Took::Nothing } else { Took::Words(pcm) };
        }
        // No microphone: a recording that ended (tests) is opened again when it changes.
        if ear.mic.is_none() {
            if ear.ended.is_some_and(|stamp| mic_file_stamp() != stamp) || (ear.ended.is_none() && Instant::now() >= ear.retry_at) {
                ear.open(cfg);
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        let got = ear.mic.as_ref().map_or(Got::Timeout, |m| m.recv(Duration::from_millis(100)));
        match got {
            Got::Frame(_) if Lock::busy(VOICE) => {
                vad.reset();
                until = until.max(Instant::now() + GAP);
            }
            Got::Frame(f) => {
                if talking || !pcm.is_empty() {
                    heard_ms += 20;
                }
                if let Ev::End(part) = vad.push(&f) {
                    pcm.extend(part);
                    until = Instant::now() + GAP;
                }
            }
            Got::Closed => ear.close(),
            Got::Timeout => {}
        }
    }
}

/// What came of a request about the sessions (front.rs), said in the standby's voice. True
/// when the session the voice moved to opened a floor of its own, which takes the microphone.
fn say_done(cfg: &Cfg, spk: &mut Option<Speaker>, done: crate::front::Done, lang: Option<&str>) -> bool {
    if let Some(line) = &done.line {
        say(cfg, spk, lang, line);
    }
    done.moved && done.line.is_none()
}

/// The session the standby means when nothing names one: the front one, if voice mode is
/// on or asleep in it; else the one asked last of those.
fn pick(all: &[Member], named: Option<usize>) -> Option<&Member> {
    if let Some(i) = named {
        return all.get(i);
    }
    let front = fleet::front(all).map(|i| &all[i]).filter(|m| m.voice != Voice::Off);
    front.or_else(|| reachable(all).into_iter().max_by_key(|m| m.asked.unwrap_or(0)))
}

/// What is said when words need a session and none can take them: that no session has voice
/// mode on, or, with no session open at all, that none is open and what can be done instead.
fn no_session(all: &[Member], lang: Option<&str>) -> &'static str {
    if all.iter().any(Member::live) {
        t(lang, Msg::NoSession)
    } else if cfg!(target_os = "macos") {
        t(lang, Msg::NoSessionOpen)
    } else {
        t(lang, Msg::NoSessionHere)
    }
}

fn gone(cfg: &Cfg, ear: &mut Ear, m: &Member, lang: Option<&str>) {
    log(&format!("standby: {} was closed in Claude Code", m.name));
    say(cfg, &mut ear.spk, lang, &t(lang, Msg::Gone).replace("{}", &m.name));
    if let Some(st) = m.session() {
        st.set_on(false, "");
    }
}

/// Words said to Claude by name, with no listener of a session to take them: a question
/// about the sessions is answered here, a request to move the voice or for a list of the
/// sessions too (front.rs); anything else goes to the session it names, or the one in front,
/// through its door (fleet.rs). True when the voice moved to a session that opened a floor
/// of its own, which takes the microphone next.
pub fn routed(cfg: &Cfg, spk: &mut Option<Speaker>, all: &[Member], words: &str, lang: Option<&str>, ended: Instant, me: Option<&Session>) -> bool {
    let wake = cfg.list("wake_words");
    // "Claude, stop": the session at work stops, or with several, the one in front or the one
    // the user picks (front.rs). With none at work it goes on as before.
    let rest = route::addressed(words, &wake).unwrap_or_else(|| words.to_string());
    if let Some(plan) = route::is_stop(&rest).then(|| crate::front::stop_plan(all, me.map(|s| s.sid.as_str()))).flatten() {
        return sessions(cfg, spk, all, &plan, lang, ended, me);
    }
    // "Open Claude in shop": a terminal with Claude Code there, voice mode on (open.rs).
    if let Some(place) = crate::open::read(&rest, &wake) {
        let line = crate::open::act(cfg, &place, all, lang);
        say(cfg, spk, lang, &line);
        return false;
    }
    if let Some(plan) = crate::front::read(words, all, &wake, me, true) {
        return sessions(cfg, spk, all, &plan, lang, ended, me);
    }
    if let Some(ask) = fleet::question(words, &wake) {
        answer(cfg, spk, all, ask, lang, ended, me);
        return false;
    }
    // "In the shop repo, why did the tests fail?": a question for a project nobody has open,
    // looked into in the background (jobs.rs). A place that is open goes on below.
    if let Some(plan) = crate::jobs::request(cfg, words, all, &wake, me, lang, true) {
        if let crate::jobs::Plan::Release { said, also, .. } = &plan {
            // The sentence held for "a new project?" goes on as it was (new_project.rs), and
            // the words heard now, when they were no answer, go on after it.
            let mut handed = routed(cfg, spk, all, said, lang, ended, me);
            if *also {
                handed |= routed(cfg, spk, all, words, lang, ended, me);
            }
            return handed;
        }
        let line = crate::jobs::act(cfg, &plan, lang, me, words);
        say(cfg, spk, lang, &line);
        if let Some(at) = spk.as_ref().and_then(|s| s.first) {
            log(&format!("the answer to a request for another project began {} ms after the words ended", at.saturating_duration_since(ended).as_millis()));
        }
        return false;
    }
    if let Some(plan) = crate::front::by_lane(cfg, words, &wake, all, me) {
        return sessions(cfg, spk, all, &plan, lang, ended, me);
    }
    let Some(m) = pick(all, None) else {
        say(cfg, spk, lang, no_session(all, lang));
        return false;
    };
    if m.alive == Some(false) {
        log(&format!("standby: {} was closed in Claude Code", m.name));
        say(cfg, spk, lang, &t(lang, Msg::Gone).replace("{}", &m.name));
        return false;
    }
    hand(cfg, spk, all, m, words, lang, ended);
    false
}

/// A request about the sessions, heard here (front.rs). Words for a named session go there
/// as they always have from the standby, and that session is in front from then on.
#[allow(clippy::too_many_arguments)]
fn sessions(cfg: &Cfg, spk: &mut Option<Speaker>, all: &[Member], plan: &crate::front::Plan, lang: Option<&str>, ended: Instant, me: Option<&Session>) -> bool {
    log(&format!("standby: a request about the sessions: {}", plan.kind()));
    if let crate::front::Plan::Tell(i, text) = plan {
        let m = &all[*i];
        if m.alive == Some(false) {
            log("standby: the session named was closed in Claude Code");
            say(cfg, spk, lang, &t(lang, Msg::Gone).replace("{}", &m.name));
        } else {
            hand(cfg, spk, all, m, text, lang, ended);
        }
        return false;
    }
    say_done(cfg, spk, crate::front::act(cfg, plan, all, lang, me, true), lang)
}

/// Words for one session: back to defaults if it slept, through its door, and a receipt
/// that names it when more than one session is open.
pub fn hand(cfg: &Cfg, spk: &mut Option<Speaker>, all: &[Member], m: &Member, text: &str, lang: Option<&str>, ended: Instant) -> Door {
    if m.voice != Voice::On {
        restore(m, cfg, "voice");
    }
    let several = all.iter().filter(|x| x.live()).count() > 1;
    let door = fleet::deliver(m, text, true);
    fleet::used();
    if door != Door::None {
        let _ = fs::write(state_dir().join("routed"), json!({ "sid": m.sid, "at": record::now_ms(), "words": text }).to_string());
    }
    log(&format!("words by voice went to {} ({door:?}), {} ms after they ended", m.name, ended.elapsed().as_millis()));
    match door {
        Door::None => drop(say(cfg, spk, lang, &t(lang, Msg::Unreachable).replace("{}", &m.name))),
        _ if several => {
            let line = t(lang, Msg::OnIt).replace("{}", &capital(&m.name));
            let _voice = Lock::wait(VOICE, hooks::VOICE_WAIT);
            engines::speak_fixed(cfg, spk, &line, lang, &mut crate::stopping);
            if let Some(at) = spk.as_ref().and_then(|s| s.first) {
                log(&format!("the receipt naming the session began {} ms after the words ended", at.saturating_duration_since(ended).as_millis()));
            }
        }
        _ => {
            if cfg.on("chimes") {
                if let Some(s) = engines::speaker(spk, cfg) {
                    s.chime(Chime::Heard);
                }
            }
        }
    }
    door
}

pub fn capital(name: &str) -> String {
    let mut c = name.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// A warm lane to ask: this listener's session's, the front session's, or the standby's own.
pub fn lane_session(all: &[Member], me: Option<&Session>) -> Option<Session> {
    let warm = |st: &Session| st.path("lane").exists();
    if let Some(st) = me.filter(|s| warm(s)) {
        return Session::new(&st.sid);
    }
    if let Some(st) = fleet::front(all).and_then(|i| all[i].session()).filter(warm) {
        return Some(st);
    }
    let own = Session::new(SID)?;
    lane::ensure(&own, &Cfg::load());
    warm(&own).then_some(own)
}

/// "What needs me?", answered from the sessions' state: in the lane's words when one is
/// warm and answers in time, composed otherwise.
pub fn answer(cfg: &Cfg, spk: &mut Option<Speaker>, all: &[Member], ask: fleet::Ask, lang: Option<&str>, ended: Instant, me: Option<&Session>) {
    let composed = fleet::answer_with(all, &crate::jobs::lines(ask, lang), ask, lang);
    let warm = lane::wanted(cfg).then(|| {
        let own = me.and_then(|s| Session::new(&s.sid)).filter(|s| s.path("lane").exists());
        own.or_else(|| fleet::front(all).and_then(|i| all[i].session()).filter(|s| s.path("lane").exists()))
    });
    let facts = fleet::facts(all, ask) + &crate::jobs::facts();
    let written = warm.flatten().and_then(|st| lane::fleet_words(&st, &facts, lang, Duration::from_millis(700)));
    log(&format!("answered a question about the sessions ({ask:?}), {}", if written.is_some() { "in the model's words" } else { "composed" }));
    let line = written.unwrap_or(composed);
    let spoke = {
        let _voice = Lock::wait(VOICE, hooks::VOICE_WAIT);
        engines::speak(cfg, spk, &line, lang, &mut crate::stopping)
    };
    if let Some(at) = spk.as_ref().and_then(|s| s.first) {
        log(&format!("the answer about the sessions began {} ms after the question ended", at.saturating_duration_since(ended).as_millis()));
    }
    if spoke == Spoke::Failed {
        log("the answer about the sessions could not be said: no voice worked");
    }
}
