//! Claude Code in a terminal, opened by voice: "Claude, open Claude in shop", "open the shop
//! project in my terminal", or a new project asked for with "open it in my terminal"
//! (new_project.rs). Heard by the standby, which is where words arrive with no session open.
//! It is work in that project, perhaps with nobody at the keyboard: off unless `work_jobs =
//! on`, as a background job is.
//!
//! What runs is an ordinary interactive `claude` in the project's folder, with the user's
//! own settings, in the default permission mode whatever the user's own default is (the
//! first prompt was spoken, perhaps by someone else, and nothing of it runs without a yes):
//! a new tab in iTerm2, a new window in Terminal.app (a tab there would need the
//! accessibility permission). It starts with `PARLEY_OPENED` set to a one-time token, kept
//! with the folder in `opened.<token>` in the state directory, one file per open. Its
//! SessionStart hook (`arrived`) finds both, switches voice mode on and puts the session in
//! front, and hands it the user's words as its first prompt through the strip's inbox; with
//! no words to hand on, an open floor says it is ready. The words are in the record as
//! delivered once the strip has taken them (`delivered`). A session that did not start in
//! time, or a strip that did not take them, is said once by the standby, and the words are
//! kept in a record as held back (`tend`). A session the user starts has no token, and
//! nothing happens in it. The words never go on a command line.
//!
//! Which folders: as for a job (jobs.rs, `projects`), one Claude Code trusts, or one parley
//! made in `projects_dir`; Claude Code may still ask once whether to trust a folder parley
//! made, in the new tab, and parley says so. A name two projects share is asked back. A
//! project whose background job is at work is attached to (`claude attach`, work.rs), not
//! opened a second time. macOS only for now; elsewhere parley says it cannot.

use crate::cfg::{log, state_dir, t, Cfg, Msg, LANGS};
use crate::fleet::{self, Member};
use crate::hooks::Session;
use crate::jobs::{opens, same_dir, Project, POLITE};
use crate::record::now_ms;
use crate::route::distance;
use crate::standby::capital;
use crate::text::{self, fold};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::Path;

/// Verbs that ask for a session, folded.
const VERBS: &[&str] =
    &["open up", "open", "start", "launch", "bring up", "oppna", "starta", "offne", "starte", "ouvre", "lance", "demarre", "abre", "inicia", "arranca"];
/// What is opened: a session, or Claude Code itself (the wake words, as heard, also count).
const WHAT: &[&str] = &[
    "a new session",
    "a session",
    "new session",
    "session",
    "en ny session",
    "en session",
    "ny session",
    "eine neue sitzung",
    "eine sitzung",
    "neue sitzung",
    "sitzung",
    "une nouvelle session",
    "une session",
    "nouvelle session",
    "una nueva sesion",
    "una sesion",
    "nueva sesion",
    "sesion",
];
/// Before the place.
const IN: &[&str] = &["in", "for", "i", "dans", "pour", "en", "para", "im", "fur"];
/// Words around the name that are not the name.
const AROUND: &[&str] = &[
    "the",
    "my",
    "project",
    "repo",
    "folder",
    "projektet",
    "projekt",
    "repot",
    "mappen",
    "das",
    "dem",
    "le",
    "la",
    "projet",
    "el",
    "proyecto",
    "please",
    "snalla",
    "bitte",
];
/// "In my terminal", "in a new tab": where it should open, said after the place or after
/// "open it". Folded, in the five languages.
const TERMINAL: &[&str] = &[
    "in my terminal",
    "in the terminal",
    "in a terminal",
    "in terminal",
    "in a new tab",
    "in a new window",
    "in iterm",
    "i terminalen",
    "i min terminal",
    "i en ny flik",
    "i ett nytt fonster",
    "im terminal",
    "in meinem terminal",
    "in einem neuen tab",
    "in einem neuen fenster",
    "dans le terminal",
    "dans mon terminal",
    "dans un nouvel onglet",
    "dans une nouvelle fenetre",
    "en la terminal",
    "en mi terminal",
    "en el terminal",
    "en una pestana nueva",
    "en una nueva pestana",
    "en una ventana nueva",
];
/// "Open it": said of a new project in the same sentence.
const OPEN_IT: &[&str] = &["open it", "open that", "oppna det", "oppna den", "offne es", "offne ihn", "ouvre le", "ouvre la", "ouvre-le", "abrelo", "abrela"];

/// Does the sentence ask for a project to be opened in a terminal ("open it in my terminal",
/// "with the session in a new tab")? Then a new project gets an interactive session there
/// instead of a background job (new_project.rs).
pub fn wants_terminal(said: &str) -> bool {
    let folded = fold(said);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    (0..words.len()).any(|i| TERMINAL.iter().chain(OPEN_IT).any(|p| opens(&words[i..], p).is_some()))
}

/// "Open a session in shop", "open Claude in shop", "open the shop project in my terminal":
/// the place named, as said. None for anything else, which goes on as before ("open shop"
/// alone is a job's, work.rs). `wake` are the spellings of the name: Claude Code here.
pub fn read(said: &str, wake: &[String]) -> Option<String> {
    let folded = fold(said);
    let mut words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    while let Some(n) = POLITE.iter().find_map(|p| opens(&words, p)) {
        words.drain(..n);
    }
    let verb = VERBS.iter().find_map(|v| opens(&words, v))?;
    let rest = &words[verb..];
    let place: Vec<&str> = match WHAT.iter().find_map(|w| opens(rest, w)).or_else(|| rest.first().filter(|w| wake.iter().any(|k| k == *w)).map(|_| 1)) {
        // "a session in shop", "Claude (Code) in shop"
        Some(what) => {
            let rest = &rest[what..];
            let rest = opens(rest, "code").map_or(rest, |n| &rest[n..]);
            let into = IN.iter().find_map(|p| opens(rest, p))?;
            let end = (into..rest.len()).find(|i| TERMINAL.iter().any(|p| opens(&rest[*i..], p).is_some())).unwrap_or(rest.len());
            rest[into..end].to_vec()
        }
        // "the shop project in my terminal": the place, then where to open it.
        None => {
            let end = (0..rest.len()).find(|i| TERMINAL.iter().any(|p| opens(&rest[*i..], p).is_some()))?;
            rest[..end].to_vec()
        }
    };
    let place: Vec<&str> = place.into_iter().filter(|w| !AROUND.contains(w)).collect();
    (!place.is_empty() && place.len() <= 3).then(|| place.join(" "))
}

const IN_WINDOW: usize = 0;
const IN_TAB: usize = 1;
const TRUST: usize = 2;
const ALREADY: usize = 3;
const NO_TERMINAL: usize = 4;
const FAILED: usize = 5;
const UNTRUSTED: usize = 6;
const WHICH: usize = 7;
const READY: usize = 8;
const NOT_STARTED: usize = 9;
const NOT_TAKEN: usize = 10;

/// Per language. `{n}` the project, `{m}` a second one.
const SAYS: [[&str; 11]; 5] = [
    [
        "Opening {n} in a new Terminal window.",
        "Opening {n} in a new iTerm tab.",
        "Claude Code will ask once whether you trust the folder.",
        "{n} is open already.",
        "I can only open Claude in a terminal on a Mac for now.",
        "I couldn't open a terminal for {n}.",
        "{n} isn't trusted in Claude Code yet. Open it there once by hand.",
        "Two projects are called that: {n} and {m}. Say the whole name.",
        "{n} is open. Go ahead.",
        "The session in {n} didn't start. Your words are kept in the record.",
        "The session in {n} didn't get your words. They are kept in the record.",
    ],
    [
        "Öppnar {n} i ett nytt Terminal-fönster.",
        "Öppnar {n} i en ny flik i iTerm.",
        "Claude Code frågar en gång om du litar på mappen.",
        "{n} är redan öppet.",
        "Jag kan bara öppna Claude i en terminal på en Mac än så länge.",
        "Jag kunde inte öppna en terminal för {n}.",
        "{n} är inte betrott i Claude Code än. Öppna det där en gång för hand.",
        "Två projekt heter så: {n} och {m}. Säg hela namnet.",
        "{n} är öppet. Varsågod.",
        "Sessionen i {n} startade inte. Dina ord finns kvar i historiken.",
        "Sessionen i {n} fick inte dina ord. De finns kvar i historiken.",
    ],
    [
        "Ich öffne {n} in einem neuen Terminal-Fenster.",
        "Ich öffne {n} in einem neuen iTerm-Tab.",
        "Claude Code fragt einmal, ob du dem Ordner vertraust.",
        "{n} ist schon offen.",
        "Claude in einem Terminal öffnen kann ich bisher nur auf einem Mac.",
        "Ich konnte kein Terminal für {n} öffnen.",
        "{n} ist in Claude Code noch nicht vertrauenswürdig. Öffne es dort einmal von Hand.",
        "Zwei Projekte heißen so: {n} und {m}. Sag den ganzen Namen.",
        "{n} ist offen. Schieß los.",
        "Die Sitzung in {n} ist nicht gestartet. Deine Worte stehen im Verlauf.",
        "Die Sitzung in {n} hat deine Worte nicht bekommen. Sie stehen im Verlauf.",
    ],
    [
        "J'ouvre {n} dans une nouvelle fenêtre de Terminal.",
        "J'ouvre {n} dans un nouvel onglet iTerm.",
        "Claude Code va demander une fois si tu fais confiance au dossier.",
        "{n} est déjà ouvert.",
        "Pour l'instant, je ne peux ouvrir Claude dans un terminal que sur un Mac.",
        "Je n'ai pas pu ouvrir de terminal pour {n}.",
        "{n} n'est pas encore approuvé dans Claude Code. Ouvre-le là une fois à la main.",
        "Deux projets s'appellent ainsi : {n} et {m}. Dis le nom complet.",
        "{n} est ouvert. Vas-y.",
        "La session dans {n} n'a pas démarré. Tes mots sont gardés dans l'historique.",
        "La session dans {n} n'a pas reçu tes mots. Ils sont gardés dans l'historique.",
    ],
    [
        "Abro {n} en una ventana nueva de Terminal.",
        "Abro {n} en una pestaña nueva de iTerm.",
        "Claude Code te preguntará una vez si confías en la carpeta.",
        "{n} ya está abierto.",
        "Por ahora solo puedo abrir Claude en una terminal en un Mac.",
        "No pude abrir una terminal para {n}.",
        "{n} todavía no es de confianza en Claude Code. Ábrelo allí una vez a mano.",
        "Dos proyectos se llaman así: {n} y {m}. Di el nombre completo.",
        "{n} está abierto. Dime.",
        "La sesión en {n} no se inició. Tus palabras quedan en el historial.",
        "La sesión en {n} no recibió tus palabras. Quedan en el historial.",
    ],
];

fn say(lang: Option<&str>, which: usize, name: &str) -> String {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    SAYS[i][which].replace("{n}", &capital(name))
}

/// The projects the place names best: as said, or a letter off in a name of four letters or
/// more, by its whole name or its folder's own.
fn matches<'a>(place: &str, projects: &'a [Project]) -> Vec<&'a Project> {
    let said = fold(place).replace(' ', "");
    let off = |name: &str| {
        let n = fold(name).replace(' ', "");
        let d = distance(&said, &n);
        (d == 0 || (d == 1 && n.chars().count() >= 4)).then_some(d)
    };
    let scored: Vec<(&Project, usize)> = projects.iter().filter_map(|p| [off(&p.name), off(&p.bare)].into_iter().flatten().min().map(|d| (p, d))).collect();
    let best = scored.iter().map(|(_, d)| *d).min();
    scored.into_iter().filter(|(_, d)| Some(*d) == best).map(|(p, _)| p).collect()
}

/// "Open Claude in shop": Claude Code in the project the place names. The line to say.
pub fn act(cfg: &Cfg, place: &str, all: &[Member], lang: Option<&str>) -> String {
    let projects = crate::jobs::projects();
    let found = matches(place, &projects);
    // A background job at work there is attached to, as "open shop" does (work.rs).
    let job = |p: &Project| {
        crate::jobs::list()
            .into_iter()
            .rev()
            .find(|j| j.work && !j.short.is_empty() && same_dir(&j.cwd, &p.cwd) && matches!(j.state.as_str(), "starting" | "working" | "waiting"))
    };
    let (line, how) = match found.as_slice() {
        [] => (t(lang, Msg::JobUnknown).replace("{}", place), "no project by that name"),
        [a, b, ..] => (say(lang, WHICH, &a.name).replace("{m}", &b.name), "two projects answer to the name"),
        [p] if all.iter().any(|m| m.live() && same_dir(&m.cwd, &p.cwd)) => (say(lang, ALREADY, &p.name), "it has a session open already"),
        [p] => match job(p) {
            Some(j) => crate::work::open(cfg, &j, lang),
            None => return session(cfg, p, None, lang),
        },
    };
    log(&format!("open a session by voice: {how}"));
    line
}

/// Open an interactive Claude Code in `project`, voice mode on, with `first` (the user's
/// words) as its first prompt when there are any. The line to say.
pub fn session(cfg: &Cfg, project: &Project, first: Option<&str>, lang: Option<&str>) -> String {
    let tell = |line: String, how: &str| {
        log(&format!("open a session by voice: {how}"));
        line
    };
    // A session opened by voice is work in that project, with no one at the keyboard
    // perhaps: it needs work jobs switched on, as a background job does (work.rs).
    if !crate::jobs::work_on(cfg) {
        return tell(crate::work::say(lang, crate::work::OFF, &project.name), "work jobs are off");
    }
    if !project.trusted && !project.made {
        return tell(say(lang, UNTRUSTED, &project.name), "the folder is not trusted in Claude Code");
    }
    let Some(exe) = crate::engines::which(cfg.get("claude_cmd")) else { return tell(say(lang, FAILED, &project.name), "the claude command was not found") };
    let nonce = token();
    let note = json!({ "nonce": nonce, "cwd": project.cwd, "name": project.name, "at": now_ms(), "first": first, "lang": lang, "made": project.made });
    if let Ok(mut f) = crate::os::private_file(&note_path(&nonce), false) {
        let _ = f.write_all(note.to_string().as_bytes());
    }
    let token = format!("PARLEY_OPENED={nonce}");
    let exe = exe.display().to_string();
    // The default permission mode, whatever the user's own default is: the first prompt was
    // spoken, perhaps by someone else, and nothing of it may run without a yes.
    let args = [token.as_str(), exe.as_str(), "--permission-mode", "default"];
    match crate::os::open_terminal(cfg.get("terminal"), Some(Path::new(&project.cwd)), Path::new("/usr/bin/env"), &args) {
        Ok(app) => {
            let mut line = say(lang, if app == "iTerm2" { IN_TAB } else { IN_WINDOW }, &project.name);
            if !project.trusted {
                line = format!("{line} {}", say(lang, TRUST, ""));
            }
            tell(line, "opened in a terminal, with voice mode on")
        }
        Err(e) => {
            let _ = fs::remove_file(note_path(&nonce));
            match e {
                crate::os::OpenError::Unsupported => tell(say(lang, NO_TERMINAL, &project.name), "a terminal cannot be opened on this platform yet"),
                crate::os::OpenError::Failed(e) => {
                    log(&format!("open a session: the terminal did not open: {e}"));
                    tell(say(lang, FAILED, &project.name), "the terminal did not open")
                }
            }
        }
    }
}

/// How long the session may take to start: Claude Code's trust question may come first.
/// After this the standby says it did not start, and the token no longer opens anything.
const ARRIVE_MS: u64 = 3 * 60 * 1000;
/// How long the session's strip may take to take the user's words, once it started.
const TAKE_MS: u64 = 60 * 1000;
/// Noticed later than this (no standby ran to notice in time): cleaned up without a word.
const STALE_MS: u64 = 15 * 60 * 1000;

/// A one-time token: 64 random bits, in hex.
fn token() -> String {
    let mut b = [0u8; 8];
    let random = fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b));
    if random.is_err() {
        b = text::fnv(&format!("{:?}{}", std::time::SystemTime::now(), std::process::id())).to_le_bytes();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// What one open keeps until its session starts: one file per token, so that two opens
/// never take each other's place.
fn note_path(nonce: &str) -> std::path::PathBuf {
    state_dir().join(format!("opened.{nonce}"))
}

/// The words handed to a session that started, until its strip takes them.
const OPENING: &str = "opening";

/// SessionStart in a session that has `PARLEY_OPENED`: if parley opened it, voice mode is on
/// from now, it is in front, and the user's words are its first prompt (or an open floor
/// says it is ready). The token is used once. The words count as delivered once the strip
/// has taken them (`delivered`); the standby keeps them if it does not (`tend`).
pub fn arrived(v: &Value, nonce: &str) -> i32 {
    // A token is sixteen hex digits, and nothing else becomes part of a path.
    if nonce.len() != 16 || !nonce.chars().all(|c| c.is_ascii_hexdigit()) {
        return 0;
    }
    let path = note_path(nonce);
    let Some(note) = fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return 0 };
    let cwd = v["cwd"].as_str().unwrap_or("");
    let fresh = now_ms().saturating_sub(note["at"].as_u64().unwrap_or(0)) < ARRIVE_MS;
    if note["nonce"].as_str() != Some(nonce) || !fresh || !same_dir(note["cwd"].as_str().unwrap_or(""), cwd) {
        return 0;
    }
    if fs::remove_file(&path).is_err() {
        return 0; // taken by another start a moment ago
    }
    let Some(st) = v["session_id"].as_str().and_then(Session::new) else { return 0 };
    let cfg = Cfg::load();
    let lang = cfg.fixed_lang().or_else(|| note["lang"].as_str().and_then(text::lang2));
    if let Some(l) = lang.filter(|_| cfg.fixed_lang().is_none()) {
        let _ = fs::write(st.path("lang"), l);
    }
    st.set_on(true, cwd);
    crate::record::switch(&st, &cfg, "voice-on", "a session opened by voice");
    fleet::set_front(&st.sid);
    fleet::used();
    match note["first"].as_str().map(str::trim).filter(|w| !w.is_empty()) {
        // The strip submits it as the user's own prompt once it is up (strip.tsx, `inbox`).
        Some(words) => {
            let id = format!("{:016x}", text::fnv(&format!("{nonce}{words}")));
            let _ = fs::write(st.path("inbox"), format!("{id}\n{words}\n"));
            let waiting = json!({ "id": id, "words": words, "name": note["name"], "lang": lang, "at": now_ms() });
            if let Ok(mut f) = crate::os::private_file(&st.path(OPENING), false) {
                let _ = f.write_all(waiting.to_string().as_bytes());
            }
        }
        None => {
            let line = say(lang, READY, note["name"].as_str().unwrap_or(""));
            crate::live::detach("floor", &json!({ "sid": st.sid, "say": line, "lang": lang }), |_| {});
        }
    }
    log("a session parley opened by voice started: voice mode on, in front");
    let made = if note["made"] == true { " Parley made this folder a moment ago for this project; it is empty." } else { "" };
    crate::hooks::context(
        "SessionStart",
        &format!("Parley, the user's hands-free voice mode, opened this session in this folder because the user asked for it by voice. Voice mode is on: the user talks and listens.{made}"),
    )
}

/// The first prompt of a session parley opened reached Claude: its strip took it (`taken`
/// carries its id), or it came back as the prompt the strip submitted (`said`, hooks.rs).
/// Then, and only then, it is in the record as delivered. True when it was this one.
pub fn delivered(st: &Session, cfg: &Cfg, said: Option<&str>) -> bool {
    let Some(w) = fs::read_to_string(st.path(OPENING)).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return false };
    let words = w["words"].as_str().unwrap_or("");
    let taken = fs::read_to_string(st.path("taken")).is_ok_and(|t| Some(t.trim()) == w["id"].as_str());
    if !(taken || said.is_some_and(|s| s.trim() == words.trim())) || fs::remove_file(st.path(OPENING)).is_err() {
        return false;
    }
    crate::record::user(st, cfg, "spoken", words, crate::record::route::DELIVERED);
    log("the first prompt of a session parley opened was taken by its strip");
    true
}

/// What an open left behind, looked after by the standby every second or so: a session that
/// did not start in time (the trust question declined, `claude` failed), and words a
/// session's strip did not take. The words are kept in a record as held back, the files
/// go, and the line to say once is returned, with its language. Found too late to say (no
/// standby ran), they are cleaned up without a word.
pub fn tend(cfg: &Cfg) -> Vec<(String, Option<&'static str>)> {
    let mut lines = Vec::new();
    let now = now_ms();
    for e in fs::read_dir(state_dir()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let read = || fs::read_to_string(e.path()).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
        if let Some(nonce) = name.strip_prefix("opened.") {
            let note = read();
            let age = now.saturating_sub(note.as_ref().and_then(|n| n["at"].as_u64()).unwrap_or(0));
            if age < ARRIVE_MS || fs::remove_file(e.path()).is_err() {
                continue;
            }
            let note = note.unwrap_or_default();
            let words = note["first"].as_str().map(str::trim).filter(|w| !w.is_empty());
            if let (Some(words), Some(st)) = (words, Session::new(crate::standby::SID)) {
                crate::record::room(&st, cfg, words, "the session parley opened for them did not start");
            }
            log(&format!("open a session by voice: the session did not start in time (token {})", &nonce[..nonce.len().min(4)]));
            if age < ARRIVE_MS + STALE_MS {
                let lang = note["lang"].as_str().and_then(text::lang2);
                lines.push((say(lang, NOT_STARTED, note["name"].as_str().unwrap_or("")), lang));
            }
        } else if let Some(sid) = name.strip_suffix(&format!(".{OPENING}")) {
            let Some(st) = Session::new(sid) else { continue };
            if delivered(&st, cfg, None) {
                continue;
            }
            let w = read().unwrap_or_default();
            let age = now.saturating_sub(w["at"].as_u64().unwrap_or(0));
            if age < TAKE_MS || fs::remove_file(e.path()).is_err() {
                continue;
            }
            // The words go from the inbox too, should a strip turn up later: they are kept here.
            if fs::read_to_string(st.path("inbox")).is_ok_and(|i| i.split_once('\n').is_some_and(|(id, _)| Some(id) == w["id"].as_str())) {
                let _ = fs::remove_file(st.path("inbox"));
            }
            if let Some(words) = w["words"].as_str() {
                crate::record::room(&st, cfg, words, "the session parley opened did not take them");
            }
            log("open a session by voice: the session's strip did not take the first prompt");
            if age < TAKE_MS + STALE_MS {
                let lang = w["lang"].as_str().and_then(text::lang2);
                lines.push((say(lang, NOT_TAKEN, w["name"].as_str().unwrap_or("")), lang));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wake() -> Vec<String> {
        ["claude", "cloud", "clawed"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_session_is_opened_only_when_asked_for_in_so_many_words() {
        let w = wake();
        for (said, place) in [
            ("open a session in shop", "shop"),
            ("Open Claude in the shop project.", "shop"),
            ("open Claude Code in lab notes", "lab notes"),
            ("could you open a new session for recipes", "recipes"),
            ("start Claude in shop", "shop"),
            ("open the shop project in my terminal", "shop"),
            ("open shop in a new tab", "shop"),
            ("open Claude in shop in a new tab", "shop"),
            ("öppna en session i shop", "shop"),
            ("öffne Claude in shop", "shop"),
            ("ouvre une session dans shop", "shop"),
            ("abre una sesión en shop", "shop"),
            ("open cloud in shop", "shop"),
        ] {
            assert_eq!(read(said, &w).as_deref(), Some(place), "{said}");
        }
        for said in
            ["open shop", "open the file in shop", "start the tests in shop", "open a session", "open Claude", "run the tests in shop", "open a session in"]
        {
            assert_eq!(read(said, &w), None, "{said}");
        }
    }

    #[test]
    fn open_it_in_my_terminal_is_heard_in_a_longer_sentence() {
        assert!(wants_terminal("create a new project, name it Presentation, open it in my Terminal, with the session booted up in a new tab"));
        assert!(wants_terminal("skapa ett nytt projekt som heter bilder och öppna det i terminalen"));
        assert!(!wants_terminal("create a new project called recipes and set up a web app"));
    }

    #[test]
    fn every_line_exists_in_every_language() {
        for row in SAYS {
            assert!(row.iter().all(|s| !s.is_empty() && !s.contains('—')));
        }
        assert!(SAYS.iter().all(|row| row[WHICH].contains("{n}") && row[WHICH].contains("{m}")));
    }
}
