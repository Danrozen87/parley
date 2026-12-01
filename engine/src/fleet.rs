//! Every session on this machine, as voice sees them: which are open, which one is in
//! front, and what needs the user.
//!
//! Each session that runs parley's strip announces itself: the strip writes a presence
//! record, `<session>.here`, every second (its folder, the surface it is drawn on, whether
//! the layout is fullscreen, whether Claude is at work), and the hooks add the moments that
//! matter: `<session>.asked` when the user last typed or spoke a prompt, `<session>.replied`
//! when Claude last answered and its first words, `<session>.wait` while a prompt waits for
//! the user. From these, and from Claude Code's own list of its sessions (`claude agents
//! --json`, about a quarter of a second, kept for a few seconds), this module answers "what
//! needs me?" without a model, finds the session a sentence names ("tell the shop one to
//! ..."), and hands words to another session through the door it has open.
//!
//! Whether the terminal of a session has the keyboard is not something the strip can know
//! (the mods API has no window focus); the front session is the one last spoken to or typed
//! in (`front`), or the one the voice was moved to (front.rs). A session behind it leaves
//! the microphone to it (`behind`), and its news is said once (`announced`, `untold`).

use crate::cfg::{log, state_dir, t, Cfg, Msg, LANGS};
use crate::hooks::Session;
use crate::record::now_ms;
use crate::route::{addressed, after_words, distance, trimmed};
use crate::text::{self, fold};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::time::Duration;

/// A presence record older than this is a strip that stopped: the session is asleep or closed.
const FRESH_MS: u64 = 5_000;
/// A session that has not shown itself for this long, and has no voice mode, is forgotten.
const FORGET_MS: u64 = 24 * 3600 * 1000;
/// How long Claude Code's own list of sessions is kept before it is asked again.
const AGENTS_TTL: Duration = Duration::from_secs(5);
/// A reply after the user's last prompt is news for this long.
const NEWS_MS: u64 = 12 * 3600 * 1000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Voice {
    On,
    /// Voice mode went off by voice: the standby can wake it.
    Asleep,
    Off,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Working,
    /// A prompt waits for the user: a permission, a plan or a question. `true` when it is a
    /// permission, which a yes answers.
    Waiting(bool),
    /// Claude answered after the user's last prompt, and the answer was not heard.
    Finished,
}

#[derive(Clone, Debug)]
pub struct Member {
    pub sid: String,
    pub cwd: String,
    /// The folder's own name, as it is said: "shop", "parley".
    pub name: String,
    pub voice: Voice,
    pub state: State,
    /// When the user last typed or spoke to it (ms since the epoch).
    pub asked: Option<u64>,
    /// When Claude last answered, and the first words of what it said aloud.
    pub replied: Option<(u64, String)>,
    /// When it waited for the user since.
    pub waiting_since: Option<u64>,
    /// When its strip last showed itself.
    pub here: Option<u64>,
    pub surface: String,
    pub fullscreen: Option<bool>,
    /// Claude Code still has it open, as far as its own list says; None when it was not asked.
    pub alive: Option<bool>,
}

impl Member {
    pub fn session(&self) -> Option<Session> {
        Session::new(&self.sid)
    }

    /// Its strip has shown itself in the last few seconds.
    pub fn present(&self) -> bool {
        self.here.is_some_and(|at| now_ms().saturating_sub(at) < FRESH_MS)
    }

    /// Open, as far as anyone can tell: its strip is drawing, Claude Code lists it, or voice
    /// mode is on in it. A session whose strip went quiet with voice mode on is asleep, not gone.
    pub fn live(&self) -> bool {
        self.alive != Some(false) && (self.present() || self.alive == Some(true) || self.voice != Voice::Off)
    }

    pub fn needs_user(&self) -> bool {
        matches!(self.state, State::Waiting(_) | State::Finished)
    }
}

/// A folder's name as it is said: its last part, with dashes and underscores as spaces.
pub fn short_name(cwd: &str) -> String {
    let last = Path::new(cwd.trim()).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let spoken = last.replace(['-', '_', '.'], " ");
    let spoken = spoken.split_whitespace().collect::<Vec<_>>().join(" ");
    if spoken.is_empty() {
        "Claude".to_string()
    } else {
        spoken
    }
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn mtime_ms(path: &Path) -> Option<u64> {
    let at = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// The session ids parley knows of: a presence record, voice mode on, or asleep.
fn known() -> Vec<String> {
    let Ok(dir) = fs::read_dir(state_dir()) else { return Vec::new() };
    let mut ids: Vec<String> = dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let sid = name.strip_suffix(".here").or_else(|| name.strip_suffix(".on")).or_else(|| name.strip_suffix(".offvoice"))?;
            (sid != crate::standby::SID).then(|| sid.to_string())
        })
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Every session parley knows of, from its files alone: quick, and no process is started.
pub fn members() -> Vec<Member> {
    let now = now_ms();
    let mut all = Vec::new();
    for sid in known() {
        let Some(st) = Session::new(&sid) else { continue };
        let here: Option<Value> = read(&st.path("here")).and_then(|s| serde_json::from_str(&s).ok());
        let here_at = here.as_ref().and_then(|h| h["at"].as_u64()).or_else(|| here.as_ref().and(mtime_ms(&st.path("here"))));
        let voice = if st.on() {
            Voice::On
        } else if st.path("offvoice").exists() {
            Voice::Asleep
        } else {
            Voice::Off
        };
        if voice == Voice::Off && here_at.is_none_or(|at| now.saturating_sub(at) > FORGET_MS) {
            let _ = fs::remove_file(st.path("here"));
            continue;
        }
        let cwd = here
            .as_ref()
            .and_then(|h| h["cwd"].as_str().map(str::to_string))
            .filter(|c| !c.is_empty())
            .or_else(|| read(&st.path("on")).map(|c| c.trim().to_string()).filter(|c| !c.is_empty()))
            .or_else(|| read(&st.path("offvoice")).and_then(|f| f.lines().nth(1).map(|c| c.trim().to_string())))
            .unwrap_or_default();
        let asked = read(&st.path("asked")).and_then(|s| s.split_whitespace().next()?.parse().ok());
        let replied = read(&st.path("replied")).and_then(|s| {
            let (at, words) = s.split_once('\n').unwrap_or((s.as_str(), ""));
            Some((at.trim().parse::<u64>().ok()?, words.trim().to_string()))
        });
        let seen = mtime_ms(&st.path("seen"));
        let waiting_since = mtime_ms(&st.path("wait")).or_else(|| crate::ask::open(&st).then(|| mtime_ms(&st.path("prompt"))).flatten());
        let working = st.working() || here.as_ref().is_some_and(|h| h["working"] == true && here_at.is_some_and(|at| now.saturating_sub(at) < FRESH_MS));
        let fresh_reply = replied.as_ref().is_some_and(|(at, _)| asked.is_none_or(|a| *at >= a) && now.saturating_sub(*at) < NEWS_MS);
        let state = if waiting_since.is_some() {
            State::Waiting(st.path("wait").exists())
        } else if working {
            State::Working
        } else if fresh_reply && seen.is_none_or(|s| s < replied.as_ref().map_or(0, |r| r.0)) {
            State::Finished
        } else {
            State::Idle
        };
        all.push(Member {
            name: short_name(&cwd),
            cwd,
            voice,
            state,
            asked,
            replied,
            waiting_since,
            here: here_at,
            surface: here.as_ref().and_then(|h| h["surface"].as_str().map(str::to_string)).unwrap_or_else(|| "terminal".to_string()),
            fullscreen: here.as_ref().and_then(|h| h["fullscreen"].as_bool()),
            alive: None,
            sid,
        });
    }
    // Two folders with the same name: the parent folder's name goes in front.
    let named: Vec<(String, String)> = all.iter().map(|m| (m.name.clone(), m.cwd.clone())).collect();
    for m in all.iter_mut() {
        if named.iter().any(|(n, cwd)| *n == m.name && *cwd != m.cwd) {
            if let Some(parent) = Path::new(&m.cwd).parent().map(|p| short_name(&p.display().to_string())) {
                m.name = format!("{parent} {}", m.name);
            }
        }
    }
    // The work jobs' records are read only when two sessions share a folder: this runs ten
    // times a second in the standby.
    let live: Vec<String> = all.iter().filter(|m| m.live()).map(|m| m.cwd.trim().trim_end_matches(['/', '\\']).to_string()).collect();
    if live.iter().enumerate().any(|(i, c)| live[..i].contains(c)) {
        number_twins(&mut all, &crate::jobs::work_sessions());
    }
    all
}

/// Two sessions open in one folder (a second terminal, or a background session of Claude
/// Code there) would be said with the same name twice, "Shop finished. Shop finished.", and
/// could not be told apart. The second and later get a number after the name: "shop 2".
/// Work jobs' sessions (`work`) come last, so a session the user opened keeps the plain
/// name; the rest go by id, which does not change while they are open.
fn number_twins(all: &mut [Member], work: &[String]) {
    let mut order: Vec<usize> = (0..all.len()).filter(|i| all[*i].live()).collect();
    order.sort_by_key(|i| (crate::jobs::is_work(&all[*i].sid, work), all[*i].sid.clone()));
    let mut seen: Vec<(String, usize)> = Vec::new();
    for i in order {
        let folder = all[i].cwd.trim().trim_end_matches(['/', '\\']).to_string();
        match seen.iter_mut().find(|(cwd, _)| *cwd == folder) {
            Some((_, n)) => {
                *n += 1;
                all[i].name = format!("{} {n}", all[i].name);
            }
            None => seen.push((folder, 1)),
        }
    }
}

/// The same, checked against Claude Code's own list: which are open, and which are busy.
pub fn members_checked(cfg: &Cfg) -> Vec<Member> {
    let mut all = members();
    if let Some(agents) = agents(cfg) {
        for m in all.iter_mut() {
            let found = agents.iter().find(|a| a["sessionId"].as_str() == Some(m.sid.as_str()));
            // Claude Code's list leaves some open sessions out (seen with a resumed one), so
            // a session it does not name is closed only when its own process is gone. With
            // no process on file nothing is concluded, and the standby's hours end it.
            let pid = m.session().and_then(|st| fs::read_to_string(st.path("pid")).ok()).and_then(|p| p.trim().parse::<u32>().ok());
            m.alive = if found.is_some() { Some(true) } else { pid.filter(|p| !crate::os::alive(*p)).map(|_| false) };
            if let Some(a) = found {
                match a["status"].as_str().or(a["state"].as_str()) {
                    Some("busy") if m.state == State::Idle => m.state = State::Working,
                    Some("waiting" | "blocked") if !matches!(m.state, State::Waiting(_)) => m.state = State::Waiting(false),
                    _ => {}
                }
            }
        }
    }
    all
}

/// Claude Code's list of its sessions (`claude agents --json`: interactive sessions carry
/// `sessionId`, `cwd`, `pid` and `status` busy or idle; background ones `state`). Kept in
/// `agents.json` for a few seconds, since each call starts a process. None when there is no
/// `claude`, or it did not answer.
pub fn agents(cfg: &Cfg) -> Option<Vec<Value>> {
    agents_within(cfg, AGENTS_TTL)
}

/// The same, asked again when what is kept is older than `ttl` (work.rs watches a session
/// more closely than the fleet needs).
pub fn agents_within(cfg: &Cfg, ttl: Duration) -> Option<Vec<Value>> {
    let cache = state_dir().join("agents.json");
    let fresh = fs::metadata(&cache).and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age < ttl));
    if fresh {
        if let Some(list) = read(&cache).and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok()) {
            return Some(list);
        }
    }
    let exe = crate::engines::which(cfg.get("claude_cmd"))?;
    let began = std::time::Instant::now();
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["agents", "--json"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    for var in crate::side::SESSION_ENV {
        cmd.env_remove(var);
    }
    let child = cmd.spawn().ok()?;
    let (ok, out, _) = crate::engines::collect(child, Duration::from_secs(4)).ok()?;
    let list: Vec<Value> = serde_json::from_slice(&out).ok().filter(|_| ok)?;
    // Only what this module and work.rs read is kept: no names, no paths beyond the folder.
    let kept: Vec<Value> = list
        .iter()
        .map(|a| {
            json!({ "id": a["id"], "sessionId": a["sessionId"], "kind": a["kind"], "status": a["status"], "state": a["state"],
                    "waitingFor": a["waitingFor"], "cwd": a["cwd"] })
        })
        .collect();
    if let Ok(mut f) = crate::os::private_file(&cache, false) {
        use std::io::Write as _;
        let _ = f.write_all(Value::Array(kept.clone()).to_string().as_bytes());
    }
    // A work job's watcher asks every few seconds for hours: only the fleet's asking is noted.
    if ttl >= AGENTS_TTL {
        log(&format!("asked Claude Code for its sessions: {} in {} ms", kept.len(), began.elapsed().as_millis()));
    }
    Some(kept)
}

/// The session in front: the one last spoken to or typed in (`front`, written as it
/// happens), if it is still open; otherwise the live one asked most recently.
pub fn front(all: &[Member]) -> Option<usize> {
    let named = read(&state_dir().join("front")).map(|s| s.trim().to_string());
    if let Some(i) = named.and_then(|sid| all.iter().position(|m| m.sid == sid && m.live())) {
        return Some(i);
    }
    let live: Vec<usize> = (0..all.len()).filter(|i| all[*i].live()).collect();
    live.iter().copied().max_by_key(|i| (all[*i].asked.unwrap_or(0), all[*i].present(), all[*i].here.unwrap_or(0)))
}

/// This session is now the one in front. The one that was is kept as the one before
/// ("back to the last one", front.rs).
pub fn set_front(sid: &str) {
    let path = state_dir().join("front");
    if let Some(was) = read(&path).map(|s| s.trim().to_string()).filter(|was| !was.is_empty() && was != sid) {
        let _ = fs::write(state_dir().join("front.last"), was);
    }
    let _ = fs::write(path, sid);
}

/// The session that was in front before the one in front now, if any.
pub fn last_front() -> Option<String> {
    read(&state_dir().join("front.last")).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Should this session speak as the one in front? Yes when it is, and when it is the only
/// one open.
pub fn in_front(st: &Session) -> bool {
    let all = members();
    let live = all.iter().filter(|m| m.live()).count();
    live < 2 || front(&all).is_none_or(|i| all[i].sid == st.sid)
}

/// Is another open session in front, and is its own listener holding the microphone right
/// now? The words then go to that one, and this one leaves the microphone to it (listen.rs,
/// `converse`). Only then: with nobody listening (the one in front reached its idle cap,
/// sleeps while the standby listens, or was closed), a session at work listens as it always
/// did, so that "Claude, stop" can always reach it.
pub fn behind(st: &Session) -> bool {
    let Some((_, holder)) = crate::hooks::mic_holder() else { return false };
    let all = members();
    let live = all.iter().filter(|m| m.live()).count();
    live >= 2 && front(&all).is_some_and(|i| all[i].sid != st.sid && all[i].voice != Voice::Off && all[i].sid == holder)
}

/// The name to put before a line from a session that is not in front.
pub fn prefix(st: &Session) -> Option<String> {
    if in_front(st) {
        return None;
    }
    members().into_iter().find(|m| m.sid == st.sid).map(|m| m.name)
}

/// At most one line a session says on its own, unasked, every 20 seconds across all
/// sessions. True when this one may be said now; the moment is taken.
pub fn unprompted_slot() -> bool {
    let path = state_dir().join("unprompted");
    let lock = crate::hooks::Lock::wait("unprompted.lock", Duration::from_millis(500));
    let recent = fs::metadata(&path).and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|e| e < Duration::from_secs(20)));
    if !recent {
        let _ = crate::os::touch(&path);
    }
    drop(lock);
    !recent
}

/// The user typed or spoke a prompt to this session: it is in front, and has been asked.
/// Not the first prompt of a work job's background session, which parley gave it and the
/// user is not in (work.rs); its hooks note it like any other when the plugin runs there.
/// Nor words handed to it from another session's listener ("tell shop to ...", front.rs):
/// the voice stays where it was (`<session>.elsewhere`, written by `deliver`).
pub fn asked(st: &Session, how: &str) {
    let from_elsewhere = st.at("elsewhere").and_then(|at| at.elapsed().ok()).is_some_and(|age| age < ELSEWHERE_FOR);
    let _ = fs::remove_file(st.path("elsewhere"));
    note_asked(st, how, !from_elsewhere);
}

/// How long the mark lasts that a session's next prompt came from another session: the
/// strip submits the words within a second or two.
const ELSEWHERE_FOR: Duration = Duration::from_secs(20);

fn note_asked(st: &Session, how: &str, front: bool) {
    let _ = fs::write(st.path("asked"), format!("{} {how}", now_ms()));
    st.note_pid();
    if front && !crate::jobs::just_started_work(&st.sid) {
        set_front(&st.sid);
    }
}

/// Claude answered: when, and the first words of what it said aloud.
pub fn replied(st: &Session, spoken: &str) {
    let first = text::first_sentence(spoken, 140);
    let _ = fs::write(st.path("replied"), format!("{}\n{}", now_ms(), first.replace('\n', " ")));
}

/// Its answer was heard: it is not news any more.
pub fn seen(st: &Session) {
    let _ = crate::os::touch(&st.path("seen"));
}

/// The user spoke to parley: the standby's clocks start again (standby.rs).
pub fn used() {
    let _ = crate::os::touch(&state_dir().join("used"));
}

/// How long since the user last spoke to parley or woke it.
pub fn since_used() -> Duration {
    fs::metadata(state_dir().join("used")).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok()).unwrap_or(Duration::MAX)
}

// ───────────────────────── questions about the sessions ─────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    /// "What's running?"
    Running,
    /// "What needs me?"
    Needs,
    /// "What finished?"
    Done,
}

const NEEDS: &[&str] = &[
    "what needs me",
    "what needs my attention",
    "what needs attention",
    "what needs my input",
    "does anything need me",
    "anything need me",
    "is anything waiting for me",
    "anything for me",
    "who needs me",
    "what is waiting for me",
    "what s waiting for me",
    "whats waiting for me",
    "what s waiting",
    "is anyone waiting for me",
    "vad behover mig",
    "vad behover min uppmarksamhet",
    "behover nagot mig",
    "vem behover mig",
    "vad vantar pa mig",
    "vantar nagot pa mig",
    "was braucht mich",
    "braucht mich etwas",
    "wer braucht mich",
    "was wartet auf mich",
    "wartet etwas auf mich",
    "qu est ce qui a besoin de moi",
    "qui a besoin de moi",
    "qu est ce qui m attend",
    "quelque chose m attend",
    "que me necesita",
    "quien me necesita",
    "que me espera",
    "algo me necesita",
    "hay algo esperandome",
];

const RUNNING: &[&str] = &[
    "what s running",
    "whats running",
    "what is running",
    "what s going on",
    "whats going on",
    "what is going on",
    "what s open",
    "what is open",
    "which sessions are open",
    "what sessions are open",
    "what sessions are running",
    "what are you all doing",
    "status",
    "status report",
    "give me a status",
    "how are things",
    "vad kor",
    "vad kor du",
    "vad ar igang",
    "vad hander",
    "vilka sessioner ar oppna",
    "lagesrapport",
    "lage",
    "was lauft",
    "was lauft gerade",
    "was ist los",
    "welche sitzungen sind offen",
    "qu est ce qui tourne",
    "ou en est on",
    "qu est ce qui se passe",
    "quelles sessions sont ouvertes",
    "que esta corriendo",
    "que esta pasando",
    "que hay en marcha",
    "que sesiones hay",
];

const DONE: &[&str] = &[
    "what finished",
    "what s finished",
    "whats finished",
    "what is finished",
    "what s done",
    "whats done",
    "what is done",
    "what got done",
    "is anything done",
    "anything done",
    "what s ready",
    "what is ready",
    "anything finished",
    "vad ar klart",
    "vad blev klart",
    "ar nagot klart",
    "har nagot blivit klart",
    "was ist fertig",
    "ist etwas fertig",
    "was ist erledigt",
    "qu est ce qui est fini",
    "qu est ce qui est termine",
    "qu est ce qui est pret",
    "que ha terminado",
    "que esta listo",
    "que termino",
    "algo ha terminado",
];

/// A question about the sessions, as a whole utterance (the name, a greeting and "right now"
/// around it are allowed), and nothing else: one letter or two off counts in a longer one.
pub fn question(said: &str, wake: &[String]) -> Option<Ask> {
    let rest = addressed(said, wake).unwrap_or_else(|| said.to_string());
    let folded = fold(&rest);
    let core = trimmed(&folded, &["claude", "so", "right", "now", "currently", "today", "here", "then", "nu", "jetzt", "maintenant", "ahora", "just", "nagot"])
        .join(" ");
    if core.is_empty() {
        return None;
    }
    for (list, ask) in [(NEEDS, Ask::Needs), (DONE, Ask::Done), (RUNNING, Ask::Running)] {
        if list.contains(&core.as_str()) {
            return Some(ask);
        }
    }
    let joined = core.replace(' ', "");
    if joined.chars().count() < 10 {
        return None;
    }
    for (list, ask) in [(NEEDS, Ask::Needs), (DONE, Ask::Done), (RUNNING, Ask::Running)] {
        if list.iter().any(|p| distance(&joined, &p.replace(' ', "")) <= 2) {
            return Some(ask);
        }
    }
    None
}

// ───────────────────────── what the answer says ─────────────────────────

/// Per language: waiting on a yes, waiting for the user, finished with words, finished,
/// working, free, asleep, nothing needs you, nothing finished. `{n}` the name, `{t}` how
/// long (see `ago`), `{w}` Claude's first words.
const SAYS: [[&str; 9]; 5] = [
    [
        "{n} is waiting on a yes{t}.",
        "{n} is waiting for you{t}.",
        "{n} finished: {w}",
        "{n} finished.",
        "{n} is working{t}.",
        "{n} is free.",
        "{n} is asleep.",
        "Nothing needs you.",
        "Nothing has finished.",
    ],
    [
        "{n} väntar på ett ja{t}.",
        "{n} väntar på dig{t}.",
        "{n} är klar: {w}",
        "{n} är klar.",
        "{n} jobbar{t}.",
        "{n} är ledig.",
        "{n} sover.",
        "Inget behöver dig just nu.",
        "Inget har blivit klart.",
    ],
    [
        "{n} wartet{t} auf ein Ja.",
        "{n} wartet{t} auf dich.",
        "{n} ist fertig: {w}",
        "{n} ist fertig.",
        "{n} arbeitet{t}.",
        "{n} ist frei.",
        "{n} schläft.",
        "Gerade braucht dich nichts.",
        "Noch ist nichts fertig.",
    ],
    [
        "{n} attend ton feu vert{t}.",
        "{n} t'attend{t}.",
        "{n} a fini : {w}",
        "{n} a fini.",
        "{n} travaille{t}.",
        "{n} est libre.",
        "{n} dort.",
        "Rien ne t'attend.",
        "Rien n'est terminé.",
    ],
    [
        "{n} espera tu visto bueno{t}.",
        "{n} te está esperando{t}.",
        "{n} ha terminado: {w}",
        "{n} ha terminado.",
        "{n} está trabajando{t}.",
        "{n} está libre.",
        "{n} está dormida.",
        "Nada te necesita ahora.",
        "Nada ha terminado.",
    ],
];

/// How long, as said after a state: " for 12 minutes", " i 12 minuter", and nothing under two.
pub fn ago(lang: Option<&str>, ms: u64) -> String {
    let minutes = ms / 60_000;
    if !(2..48 * 60).contains(&minutes) {
        return String::new();
    }
    let (n, hours) = if minutes >= 120 { (minutes / 60, true) } else { (minutes, false) };
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    let unit = match (i, hours) {
        (1, false) => "minuter",
        (1, true) => "timmar",
        (2, false) => "Minuten",
        (2, true) => "Stunden",
        (3, false) => "minutes",
        (3, true) => "heures",
        (4, false) => "minutos",
        (4, true) => "horas",
        (_, false) => "minutes",
        (_, true) => "hours",
    };
    let lead = ["for", "sedan", "seit", "depuis", "desde hace"][i];
    format!(" {lead} {n} {unit}")
}

fn say(lang: Option<&str>, which: usize, m: &Member, t: &str) -> String {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    let mut name = m.name.clone();
    if let Some(first) = name.get(..1) {
        name = first.to_uppercase() + &name[1..];
    }
    SAYS[i][which].replace("{n}", &name).replace("{t}", t).replace("{w}", &spoken_words(m))
}

/// Claude's first words, as they can be said after "finished:".
fn spoken_words(m: &Member) -> String {
    let words = m.replied.as_ref().map(|(_, w)| w.trim().to_string()).unwrap_or_default();
    let mut words: String = words.split_whitespace().take(16).collect::<Vec<_>>().join(" ");
    if !words.ends_with(['.', '!', '?']) && !words.is_empty() {
        words.push('.');
    }
    words
}

/// One member, in one sentence.
fn line_for(m: &Member, lang: Option<&str>) -> String {
    let now = now_ms();
    match &m.state {
        _ if m.voice == Voice::Asleep && !m.present() && m.state == State::Idle => say(lang, 6, m, ""),
        State::Waiting(yes) => say(lang, if *yes { 0 } else { 1 }, m, &ago(lang, m.waiting_since.map_or(0, |w| now.saturating_sub(w)))),
        State::Finished if !spoken_words(m).is_empty() => say(lang, 2, m, ""),
        State::Finished => say(lang, 3, m, ""),
        State::Working => say(lang, 4, m, &ago(lang, m.asked.map_or(0, |a| now.saturating_sub(a)))),
        State::Idle => say(lang, 5, m, ""),
    }
}

// ───────────────────────── news from a session not in front ─────────────────────────

/// News older than this is not said unasked: "what needs me?" still has it.
const NEWS_FRESH_MS: u64 = 10 * 60 * 1000;
/// How long after news was said "take me there" or "switch" goes there (front.rs).
pub const GO_FOR_MS: u64 = 25_000;

/// What a session has for the user, as a key that changes with each new thing: a wait that
/// began, a reply that came. None when it has nothing.
fn news_key(m: &Member) -> Option<String> {
    match m.state {
        State::Waiting(_) => Some(format!("w{}", m.waiting_since.unwrap_or(0))),
        State::Finished => Some(format!("f{}", m.replied.as_ref().map_or(0, |r| r.0))),
        _ => None,
    }
}

/// A session's news was said, by itself with its name in front or by the session in front:
/// it is not said again (`<session>.told`), and for a moment "take me there" goes to it
/// (`news`). Nothing of what it said is kept here, only which session and when.
pub fn announced(sid: &str) {
    if let Some(m) = members().into_iter().find(|m| m.sid == sid) {
        if let (Some(st), Some(key)) = (m.session(), news_key(&m)) {
            let _ = fs::write(st.path("told"), key);
        }
    }
    let _ = fs::write(state_dir().join("news"), json!({ "sid": sid, "at": now_ms() }).to_string());
}

/// The session whose news was said a moment ago, while "take me there" still goes to it.
pub fn news() -> Option<String> {
    let v: Value = read(&state_dir().join("news")).and_then(|s| serde_json::from_str(&s).ok())?;
    let fresh = now_ms().saturating_sub(v["at"].as_u64().unwrap_or(0)) < GO_FOR_MS;
    v["sid"].as_str().filter(|_| fresh).map(str::to_string)
}

/// News nobody has said yet, from a session other than `me`: a wait or a reply of the last
/// ten minutes. A wait first.
pub fn untold(all: &[Member], me: &str) -> Option<usize> {
    let now = now_ms();
    let work = crate::jobs::work_sessions();
    (0..all.len())
        .filter(|i| {
            let m = &all[*i];
            let since = match m.state {
                State::Waiting(_) => m.waiting_since,
                State::Finished => m.replied.as_ref().map(|r| r.0),
                _ => None,
            };
            let told = m.session().and_then(|st| read(&st.path("told")));
            m.sid != me
                && m.live()
                && !crate::jobs::is_work(&m.sid, &work)
                && since.is_some_and(|at| now.saturating_sub(at) < NEWS_FRESH_MS)
                && told.as_deref() != news_key(m).as_deref()
        })
        .min_by_key(|i| !matches!(all[*i].state, State::Waiting(_)))
}

/// A session's news in one sentence, as "what needs me?" says it: "Shop is waiting for you."
pub fn news_line(m: &Member, lang: Option<&str>) -> String {
    line_for(m, lang)
}

/// The spoken answer to a question about the sessions, composed from their state alone:
/// what needs the user first, the one in front before the others.
#[cfg(test)]
pub fn answer(all: &[Member], ask: Ask, lang: Option<&str>) -> String {
    answer_with(all, &[], ask, lang)
}

/// The same, with the lines about questions looked into in the background (jobs.rs) after
/// the sessions'.
pub fn answer_with(all: &[Member], jobs: &[String], ask: Ask, lang: Option<&str>) -> String {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    // A work job's background session is said as the job, in `jobs`, and not twice.
    let work = crate::jobs::work_sessions();
    let live: Vec<&Member> = all.iter().filter(|m| m.live() && !crate::jobs::is_work(&m.sid, &work)).collect();
    if live.is_empty() && jobs.is_empty() {
        return t(lang, if all.iter().any(Member::live) { Msg::NoSession } else { Msg::NothingOpen }).to_string();
    }
    let front = front(all).map(|f| all[f].sid.clone());
    let rank = |m: &&Member| {
        let need = match m.state {
            State::Waiting(_) => 0,
            State::Finished => 1,
            State::Working => 2,
            State::Idle => 3,
        };
        (need, front.as_deref() != Some(m.sid.as_str()), m.name.clone())
    };
    let mut chosen: Vec<&Member> = match ask {
        Ask::Needs => live.iter().copied().filter(|m| m.needs_user()).collect(),
        Ask::Done => live.iter().copied().filter(|m| matches!(m.state, State::Finished) || (m.state == State::Idle && m.replied.is_some())).collect(),
        Ask::Running => live.clone(),
    };
    chosen.sort_by_key(rank);
    if chosen.is_empty() && jobs.is_empty() {
        return SAYS[i][if ask == Ask::Done { 8 } else { 7 }].to_string();
    }
    let mut lines: Vec<String> = chosen.iter().take(4).map(|m| line_for(m, lang)).collect();
    if ask == Ask::Done {
        lines = chosen.iter().take(4).map(|m| if spoken_words(m).is_empty() { say(lang, 3, m, "") } else { say(lang, 2, m, "") }).collect();
    }
    lines.extend(jobs.iter().cloned());
    lines.join(" ")
}

/// The facts an answer is made of, for the lane to word (lane.rs, `fleet_words`).
pub fn facts(all: &[Member], ask: Ask) -> String {
    let now = now_ms();
    let front = front(all).map(|f| all[f].sid.clone());
    let mut out = format!(
        "<question>{}</question>\n",
        match ask {
            Ask::Needs => "what needs me",
            Ask::Done => "what finished",
            Ask::Running => "what is running",
        }
    );
    let work = crate::jobs::work_sessions();
    for m in all.iter().filter(|m| m.live() && !crate::jobs::is_work(&m.sid, &work)) {
        let state = match m.state {
            State::Waiting(true) => "waiting for the user's yes to a permission",
            State::Waiting(false) => "waiting for the user's answer",
            State::Finished => "finished, not heard yet",
            State::Working => "working",
            State::Idle if m.voice == Voice::Asleep => "asleep",
            State::Idle => "idle",
        };
        let since = |at: Option<u64>| at.map_or(String::new(), |a| format!(", for {} min", now.saturating_sub(a) / 60_000));
        let since = match m.state {
            State::Waiting(_) => since(m.waiting_since),
            State::Working => since(m.asked),
            _ => String::new(),
        };
        let said = m.replied.as_ref().map(|(_, w)| format!(", last said: {w}")).unwrap_or_default();
        let front = if front.as_deref() == Some(m.sid.as_str()) { ", in front" } else { "" };
        out += &format!("<session name=\"{}\">{state}{since}{front}{said}</session>\n", m.name);
    }
    out
}

// ───────────────────────── which session a sentence is for ─────────────────────────

/// Words that open a sentence for another session, in folded form: "tell the shop one to".
pub const TELL: &[&str] = &[
    "tell",
    "ask",
    "have",
    "get",
    "in",
    "for",
    "over in",
    "on",
    "to",
    "saga till",
    "sag till",
    "be",
    "i",
    "sag",
    "frag",
    "dis a",
    "demande a",
    "dans",
    "pour",
    "dile a",
    "di a",
    "pidele a",
    "pregunta a",
    "en",
    "para",
];
/// Words between a lead and the name.
pub const ARTICLES: &[&str] = &["the", "der", "die", "dem", "den", "das", "la", "le", "l", "el", "los", "les", "my"];
/// What a session is called after its name: "the shop one", "the parley session".
pub const KIND: &[&str] = &[
    "one",
    "session",
    "project",
    "repo",
    "repository",
    "window",
    "tab",
    "sessionen",
    "projektet",
    "repot",
    "sitzung",
    "projekt",
    "projet",
    "proyecto",
    "sesion",
];
/// Words between the name and the request.
const LINK: &[&str] = &["to", "that", "att", "dass", "sie soll", "er soll", "soll", "de", "d", "que", "please"];
/// "The other one", as the name.
pub const OTHER: &[&str] = &[
    "other one",
    "other session",
    "other",
    "andra",
    "andra sessionen",
    "den andra",
    "andere",
    "andere sitzung",
    "autre",
    "l autre",
    "otro",
    "otra",
    "la otra",
    "el otro",
];

/// Which member `words` (folded, one to three of them) names, if any: a short name exactly,
/// or one letter off for a name of four letters or more; or "the other one".
fn named_member(words: &[&str], all: &[Member], me: Option<&str>) -> Option<usize> {
    let said = words.join(" ");
    if OTHER.contains(&said.as_str()) {
        let live: Vec<usize> = (0..all.len()).filter(|i| all[*i].live()).collect();
        let front = front(all).map(|f| all[f].sid.clone());
        let mine = me.map(str::to_string).or(front);
        return live.into_iter().filter(|i| Some(all[*i].sid.as_str()) != mine.as_deref()).max_by_key(|i| all[*i].asked.unwrap_or(0));
    }
    let joined = said.replace(' ', "");
    let mut best: Option<(usize, usize)> = None;
    for (i, m) in all.iter().enumerate() {
        let name = fold(&m.name).replace(' ', "");
        let d = distance(&joined, &name);
        let ok = d == 0 || (d == 1 && name.chars().count() >= 4);
        if ok && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

/// A sentence for a named session: which one, and what is for it. "Tell the shop one to run
/// the tests", "in shop, run the tests", "shop, run the tests", "säg till parley att ...".
/// `me` is the session whose listener heard it ("the other one" is then another).
pub fn target(said: &str, all: &[Member], wake: &[String], me: Option<&str>) -> Option<(usize, String)> {
    place(said, wake, |words, _, _| named_member(words, all, me))
}

/// A sentence that opens with a place, and what follows it: a lead ("tell", "in", "over
/// in"), perhaps an article, a name of one to three words, perhaps a kind ("one", "repo"),
/// perhaps a link ("to", "att"), then the request. `name` is asked about each candidate for
/// the name, longest first, with the kind word after it, if any, and whether a lead word came
/// before it: without one, the name stands alone before a comma ("shop, run the tests").
/// Shared by sessions (`target`) and projects nobody has open (jobs.rs).
pub fn place<T>(said: &str, wake: &[String], mut name: impl FnMut(&[&str], Option<&str>, bool) -> Option<T>) -> Option<(T, String)> {
    let text = addressed(said, wake).unwrap_or_else(|| said.to_string());
    let folded = fold(&text);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    let starts = |i: usize, phrase: &str| {
        let p: Vec<&str> = phrase.split(' ').collect();
        (words.len() >= i + p.len() && words[i..i + p.len()] == p[..]).then_some(p.len())
    };
    let mut leads: Vec<usize> = TELL.iter().filter_map(|l| starts(0, l)).collect();
    // "Shop, run the tests": the name alone first, set off by a comma or a colon.
    let first_clause = text.split([',', ':']).next().map(fold).unwrap_or_default();
    if text.contains([',', ':']) && first_clause.split(' ').count() <= 4 {
        leads.push(0);
    }
    leads.sort_unstable();
    leads.dedup();
    for lead in leads {
        let mut at = lead;
        while at < words.len() && ARTICLES.contains(&words[at]) {
            at += 1;
        }
        for len in (1..=3).rev() {
            if at + len >= words.len() {
                continue;
            }
            let kind = words.get(at + len).copied().filter(|w| KIND.contains(w));
            let Some(found) = name(&words[at..at + len], kind, lead > 0) else { continue };
            let mut end = at + len;
            if end < words.len() && KIND.contains(&words[end]) {
                end += 1;
            }
            // With no lead word, the name must be the whole first clause: "shop, ...".
            if lead == 0 && fold(&first_clause).split(' ').count() != end {
                continue;
            }
            for l in LINK {
                if let Some(n) = starts(end, l) {
                    end += n;
                    break;
                }
            }
            let rest = after_words(&text, end);
            if fold(&rest).is_empty() {
                continue;
            }
            return Some((found, rest));
        }
    }
    None
}

// ───────────────────────── the doors into a session ─────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Door {
    /// A prompt of the user's own, through the strip's inbox: the session was waiting.
    Prompt,
    /// Feedback at Claude's next step, through `<session>.steer`: the session was at work.
    Steer,
    /// No way in: no strip, and Claude is not at work.
    None,
}

/// Hand `words` to another session, by the one door that fits its state: the strip's inbox
/// when it waits for the user, the steer file its own hooks read when Claude works. Never
/// both: one writer per conversation. `front`: the session is in front from now on, as it
/// is for words the standby hands on; words handed on from another session's listener leave
/// the voice where it is (front.rs).
pub fn deliver(m: &Member, words: &str, front: bool) -> Door {
    let Some(st) = m.session() else { return Door::None };
    let working = st.working() || m.state == State::Working;
    if !working {
        if !front {
            let _ = crate::os::touch(&st.path("elsewhere"));
        }
        if crate::listen::as_prompt(&st, words) {
            note_asked(&st, "spoken", front);
            crate::record::user(&st, &Cfg::load(), "spoken", words, crate::record::route::DELIVERED);
            return Door::Prompt;
        }
        let _ = fs::remove_file(st.path("elsewhere"));
    }
    if working || st.on() {
        let path = st.path("steer");
        let mut all = read(&path).map(|s| s.trim_end().to_string() + "\n\n").unwrap_or_default();
        all.push_str(words.trim());
        if crate::os::private_file(&path, false).and_then(|mut f| std::io::Write::write_all(&mut f, all.as_bytes())).is_ok() {
            crate::pending::add(&st, "steer", words);
            note_asked(&st, "spoken", front);
            crate::record::user(&st, &Cfg::load(), "spoken", words, crate::record::route::DELIVERED);
            log("words for a session at work were left for its next step");
            return Door::Steer;
        }
    }
    Door::None
}

/// Words another session's listener left for this one while it works (`deliver`): taken
/// once, by whoever reads them first.
pub fn take_steer(st: &Session) -> Option<String> {
    let path = st.path("steer");
    let claimed = st.path(&format!("steer.{}", std::process::id()));
    fs::rename(&path, &claimed).ok()?;
    let words = read(&claimed);
    let _ = fs::remove_file(&claimed);
    words.map(|w| w.trim().to_string()).filter(|w| !w.is_empty())
}

// ───────────────────────── the strip's line ─────────────────────────

/// What the strip says, after "◌", for a session that sleeps while the standby listens.
const ASLEEP: [&str; 5] = [
    "asleep · say \"Claude, wake up\"",
    "sover · säg \"Claude, vakna\"",
    "schläft · sag \"Claude, wach auf\"",
    "en veille · dis \"Claude, réveille-toi\"",
    "dormida · di \"Claude, despierta\"",
];
const SESSIONS: [&str; 5] = ["sessions", "sessioner", "Sitzungen", "sessions", "sesiones"];
const NEEDS_YOU: [&str; 5] = ["needs you", "behöver dig", "braucht dich", "t'attend", "te necesita"];
/// A session that finished is news as well, but it is not waiting for anything.
const FINISHED: [&str; 5] = ["finished", "är klar", "ist fertig", "a fini", "terminó"];
/// Where the voice is: in this session, or in the one named.
const VOICE_HERE: [&str; 5] = ["voice here", "rösten här", "Stimme hier", "voix ici", "voz aquí"];
const VOICE_IN: [&str; 5] = ["voice in {}", "rösten i {}", "Stimme in {}", "voix dans {}", "voz en {}"];
/// Each session's state in the strip's list, in a few words.
const STATES: [[&str; 6]; 5] = [
    ["waiting on a yes", "waiting for you", "finished", "working", "free", "asleep"],
    ["väntar på ett ja", "väntar på dig", "klar", "jobbar", "ledig", "sover"],
    ["wartet auf ein Ja", "wartet auf dich", "fertig", "arbeitet", "frei", "schläft"],
    ["attend ton feu vert", "t'attend", "a fini", "travaille", "libre", "dort"],
    ["espera tu visto bueno", "te espera", "ha terminado", "trabajando", "libre", "dormida"],
];

/// A member's state in the strip's words.
fn state_words(m: &Member, i: usize) -> &'static str {
    STATES[i][match m.state {
        _ if m.voice == Voice::Asleep && !m.present() && m.state == State::Idle => 5,
        State::Waiting(true) => 0,
        State::Waiting(false) => 1,
        State::Finished => 2,
        State::Working => 3,
        State::Idle => 4,
    }]
}

/// The sessions as the strip lists them and the voice names them: what needs the user first,
/// then the one in front, then by name. Work jobs' sessions are said as jobs, never here.
pub fn ranked(all: &[Member]) -> Vec<usize> {
    let work = crate::jobs::work_sessions();
    let front = front(all).map(|f| all[f].sid.clone());
    let mut live: Vec<usize> = (0..all.len()).filter(|i| all[*i].live() && !crate::jobs::is_work(&all[*i].sid, &work)).collect();
    live.sort_by_key(|i| {
        let m = &all[*i];
        let need = match m.state {
            State::Waiting(_) => 0,
            State::Finished => 1,
            State::Working => 2,
            State::Idle => 3,
        };
        (need, front.as_deref() != Some(m.sid.as_str()), m.name.clone())
    });
    live
}

/// `parley fleet line <session>`: what the strip draws for this session, as one JSON line:
/// how many sessions are open and where the voice is (`label`), the one that needs the user
/// (`news`), each session with its state for the strip's list (`sessions`), whether this one
/// is in front, and the asleep label when the standby listens for it. `segment` is the label
/// and the news in one, for a strip from before the list.
pub fn line(sid: Option<&str>) -> i32 {
    let cfg = Cfg::load();
    let all = members();
    let me = sid.and_then(Session::new);
    let lang = cfg.fixed_lang().or_else(|| me.as_ref().and_then(Session::lang)).or_else(|| crate::standby::lang());
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    let listed = ranked(&all);
    let live: Vec<&Member> = all.iter().filter(|m| m.live()).collect();
    let front = front(&all).map(|f| all[f].sid.clone());
    let needs = live.iter().filter(|m| m.needs_user() && Some(m.sid.as_str()) != sid).min_by_key(|m| !matches!(m.state, State::Waiting(_)));
    let (label, news) = if live.len() > 1 {
        let voice = match all.iter().find(|m| front.as_deref() == Some(m.sid.as_str())) {
            Some(m) if Some(m.sid.as_str()) != sid => VOICE_IN[i].replace("{}", &m.name),
            _ => VOICE_HERE[i].to_string(),
        };
        let news = needs.map(|m| format!("{} {}", m.name, if m.state == State::Finished { FINISHED[i] } else { NEEDS_YOU[i] })).unwrap_or_default();
        (format!("⇄ {} {} · {voice}", live.len(), SESSIONS[i]), news)
    } else {
        (String::new(), String::new())
    };
    let segment = if news.is_empty() { label.clone() } else { format!("{label} · {news}") };
    let sessions: Vec<Value> = if live.len() > 1 {
        listed
            .iter()
            .map(|n| {
                let m = &all[*n];
                json!({ "sid": m.sid, "name": m.name, "state": state_words(m, i), "front": front.as_deref() == Some(m.sid.as_str()), "me": Some(m.sid.as_str()) == sid })
            })
            .collect()
    } else {
        Vec::new()
    };
    let is_front = live.len() < 2 || sid.is_none_or(|s| front.as_deref().is_none_or(|f| f == s));
    let standby = crate::standby::wanted(&cfg) && crate::standby::running();
    out!(
        "{}",
        json!({ "count": live.len(), "segment": segment, "label": label, "news": news, "sessions": sessions, "front": is_front, "standby": standby, "asleep": ASLEEP[i] })
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(sid: &str, name: &str, state: State) -> Member {
        Member {
            sid: sid.to_string(),
            cwd: format!("/work/{name}"),
            name: name.to_string(),
            voice: Voice::On,
            state,
            asked: Some(now_ms()),
            replied: None,
            waiting_since: None,
            here: None,
            surface: "terminal".to_string(),
            fullscreen: None,
            alive: Some(true),
        }
    }

    #[test]
    fn a_question_about_the_sessions_is_known_in_five_languages_and_nothing_else_is() {
        let wake = vec!["claude".to_string()];
        for (said, ask) in [
            ("Claude, what needs me?", Ask::Needs),
            ("what needs me right now", Ask::Needs),
            ("Vad behöver mig?", Ask::Needs),
            ("Was braucht mich?", Ask::Needs),
            ("Qu'est-ce qui a besoin de moi ?", Ask::Needs),
            ("¿Qué me necesita?", Ask::Needs),
            ("What's running?", Ask::Running),
            ("Claude, status.", Ask::Running),
            ("Vad är igång?", Ask::Running),
            ("What finished?", Ask::Done),
            ("Vad är klart?", Ask::Done),
            ("what needs my atention", Ask::Needs),
        ] {
            assert_eq!(question(said, &wake), Some(ask), "{said}");
        }
        for said in ["what needs fixing in the login code", "run the tests", "is the build running", "what is done in this function", "status of the migration"]
        {
            assert_eq!(question(said, &wake), None, "{said}");
        }
    }

    #[test]
    fn a_sentence_names_its_session_by_folder_one_letter_off_or_as_the_other_one() {
        let wake = vec!["claude".to_string()];
        let all = vec![member("a", "parley", State::Idle), member("b", "shop", State::Working)];
        let found = |s: &str| target(s, &all, &wake, Some("a")).map(|(i, rest)| (all[i].sid.clone(), rest));
        assert_eq!(found("Tell the parley one to run the tests"), Some(("a".into(), "run the tests".into())));
        assert_eq!(found("Claude, in shop, run the tests."), Some(("b".into(), "run the tests.".into())));
        assert_eq!(found("Shop: bump the version"), Some(("b".into(), "bump the version".into())));
        assert_eq!(found("ask the shopp session to deploy"), Some(("b".into(), "deploy".into())), "one letter off");
        assert_eq!(found("säg till parley att köra testerna"), Some(("a".into(), "köra testerna".into())));
        assert_eq!(found("tell the other one to stop"), Some(("b".into(), "stop".into())));
        for none in ["run the tests in the shop folder", "tell me what failed", "in production, the cache is cold", "shopping list, milk"] {
            assert_eq!(found(none), None, "{none}");
        }
    }

    #[test]
    fn two_sessions_in_one_folder_get_names_that_tell_them_apart_and_a_work_session_comes_last() {
        let mut all = vec![
            member("b-bg", "shop", State::Finished),
            member("a-mine", "shop", State::Working),
            member("c", "parley", State::Idle),
            member("d-closed", "shop", State::Idle),
        ];
        all[3].alive = Some(false);
        number_twins(&mut all, &["b-bg".to_string()]);
        let names: Vec<&str> = all.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["shop 2", "shop", "parley", "shop"], "the work job's session is the second; a closed one is not counted");
        assert_eq!(answer(&all[..3], Ask::Running, None).matches("Shop").count(), 2);
        assert!(answer(&all[..3], Ask::Running, None).contains("Shop 2 finished."), "{}", answer(&all[..3], Ask::Running, None));
    }

    #[test]
    fn the_answer_puts_what_needs_the_user_first_in_their_language() {
        let mut shop = member("b", "shop", State::Waiting(true));
        shop.waiting_since = Some(now_ms() - 12 * 60_000);
        let mut parley = member("a", "parley", State::Finished);
        parley.replied = Some((now_ms(), "All green, the tests pass".to_string()));
        let all = vec![parley, shop, member("c", "notes", State::Working)];
        assert_eq!(answer(&all, Ask::Needs, None), "Shop is waiting on a yes for 12 minutes. Parley finished: All green, the tests pass.");
        assert_eq!(answer(&all, Ask::Needs, Some("sv")), "Shop väntar på ett ja sedan 12 minuter. Parley är klar: All green, the tests pass.");
        assert!(answer(&all, Ask::Running, None).ends_with("Notes is working."), "{}", answer(&all, Ask::Running, None));
        assert_eq!(answer(&[member("c", "notes", State::Working)], Ask::Needs, None), "Nothing needs you.");
        assert_eq!(short_name("/Users/sam/Documents/my-shop_app"), "my shop app");
    }
}
