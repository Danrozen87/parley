//! Work jobs: "Claude, in the shop project, add a dark mode", or "Claude, start a new project
//! called recipes and set up a small web app", said with the name, for a project nobody has
//! open. jobs.rs reads the words; this file starts the work and keeps track of it.
//!
//! The work runs in a background session of Claude Code (`claude --bg`), started in the
//! project's folder with the request on stdin, on the user's own login. It runs with the
//! user's own settings and permission rules, in `acceptEdits` mode: edits inside the folder
//! go ahead, and anything that would ask for permission waits for the user, who is told. No
//! permission is bypassed and nothing is approved on the user's behalf. In that mode Claude
//! Code also lets plain file commands inside the folder go ahead without asking (seen with
//! `rm` on 2.1.322); a command that reaches further, such as `curl`, waits.
//!
//! `parley work`, a process of its own, starts the session and then watches it in Claude
//! Code's own list (`claude agents --json`), not through parley's strip, which runs in such
//! a session only when the plugin is installed: when it waits for the user, and when it is
//! done, that is said once the room is quiet, named after the project, the way a question's
//! answer is (jobs.rs, `say_when_quiet`). "Open shop" opens a terminal tab on the session
//! (`claude attach`, macOS only for now), "stop the shop job" stops it (`claude stop`); its
//! conversation is kept either way, and `claude agents` lists it like any other.
//!
//! Off unless `work_jobs = on` (with `jobs = on`). Only in folders Claude Code trusts, or in
//! one parley made itself inside `projects_dir` (new_project.rs, which also holds the short
//! conversation a new project takes): Claude Code shows no trust prompt to a background
//! session, so the check is parley's. One job per project, three at once at most.

use crate::cfg::{log, Cfg, LANGS};
use crate::fleet::{self, Ask};
use crate::hooks::{self, Session};
use crate::jobs::{self, keep, Job, Plan, Project};
use crate::record::{self, now_ms};
use crate::route::distance;
use crate::standby::capital;
use crate::text::{self, fold};
use crate::{engines, live, side};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How many work jobs may run at once.
const AT_ONCE: usize = 3;
/// A job is watched for at most this long; after that "what's running?" asks Claude Code.
const WATCH_FOR: Duration = Duration::from_secs(24 * 3600);
/// A session that is done or gone this soon after its start, before it was seen at work, is
/// taken as not listed yet.
const SETTLE_MS: u64 = 30_000;
/// With no answer from Claude Code's list for this long, the watching ends.
const BLIND_FOR: Duration = Duration::from_secs(600);

// ───────────────────────── what parley says ─────────────────────────

const STARTED: usize = 0;
const MADE: usize = 1;
pub const MADE_EMPTY: usize = 2;
const WORKING: usize = 3;
const WAITING_YES: usize = 4;
const WAITING: usize = 5;
const DONE_WORDS: usize = 6;
const DONE: usize = 7;
const ENDED: usize = 8;
const FAILED: usize = 9;
const STOPPED: usize = 10;
const NOT_STOPPED: usize = 11;
const OPENING: usize = 12;
const NO_OPEN: usize = 13;
const OPEN_FAILED: usize = 14;
const BUSY: usize = 15;
const FULL: usize = 16;
const UNTRUSTED: usize = 17;
pub const ROOT_MISSING: usize = 18;
pub const OFF: usize = 19;
pub const BAD_NAME: usize = 20;
pub const EXISTS: usize = 21;

/// Per language. `{n}` the project, `{t}` how long (fleet.rs, `ago`), `{w}` what it said.
const SAYS: [[&str; 22]; 5] = [
    [
        "Started work in {n}.",
        "Made the {n} project and started work there.",
        "Made the {n} project. Tell me what to do there.",
        "{n} is working on your job{t}.",
        "{n} is waiting for your go-ahead.",
        "{n} is waiting for you.",
        "{n} is done: {w}",
        "{n} is done.",
        "The job in {n} ended.",
        "The job in {n} didn't start.",
        "Stopped the job in {n}.",
        "I couldn't stop the job in {n}.",
        "Opening {n}.",
        "I can only open a job in a terminal on a Mac for now.",
        "I couldn't open a terminal for {n}.",
        "{n} already has a job running.",
        "Three jobs are running already. Stop one first.",
        "I can't work in {n} yet: open it once in Claude Code, then ask again.",
        "The projects_dir folder in Parley's config isn't there.",
        "Starting work by voice is off. Turn on work_jobs in Parley's config to use it.",
        "I couldn't make a folder called {n}.",
        "There is already a project called {n}. Tell me what to do there.",
    ],
    [
        "Jag har satt igång jobbet i {n}.",
        "Projektet {n} är skapat och jobbet har börjat.",
        "Projektet {n} är skapat. Säg vad jag ska göra där.",
        "{n} jobbar på ditt jobb{t}.",
        "{n} väntar på ditt klartecken.",
        "{n} väntar på dig.",
        "{n} är klar: {w}",
        "{n} är klar.",
        "Jobbet i {n} avslutades.",
        "Jobbet i {n} kom inte igång.",
        "Jobbet i {n} är stoppat.",
        "Jag kunde inte stoppa jobbet i {n}.",
        "Öppnar {n}.",
        "Jag kan bara öppna ett jobb i en terminal på en Mac än så länge.",
        "Jag kunde inte öppna en terminal för {n}.",
        "{n} har redan ett jobb igång.",
        "Tre jobb är redan igång. Stoppa ett först.",
        "Jag kan inte jobba i {n} än: öppna det en gång i Claude Code och fråga igen.",
        "Mappen i projects_dir i Parleys inställningar finns inte.",
        "Att starta jobb med rösten är avstängt. Slå på work_jobs i Parleys inställningar för att använda det.",
        "Jag kunde inte skapa en mapp som heter {n}.",
        "Det finns redan ett projekt som heter {n}. Säg vad jag ska göra där.",
    ],
    [
        "Die Arbeit in {n} läuft.",
        "Das Projekt {n} ist angelegt, die Arbeit läuft.",
        "Das Projekt {n} ist angelegt. Sag mir, was dort zu tun ist.",
        "{n} arbeitet{t} an deinem Auftrag.",
        "{n} wartet auf dein Okay.",
        "{n} wartet auf dich.",
        "{n} ist fertig: {w}",
        "{n} ist fertig.",
        "Der Auftrag in {n} ist beendet.",
        "Der Auftrag in {n} ist nicht gestartet.",
        "Der Auftrag in {n} ist gestoppt.",
        "Ich konnte den Auftrag in {n} nicht stoppen.",
        "Ich öffne {n}.",
        "Einen Auftrag kann ich bisher nur auf einem Mac in einem Terminal öffnen.",
        "Ich konnte kein Terminal für {n} öffnen.",
        "In {n} läuft schon ein Auftrag.",
        "Es laufen schon drei Aufträge. Stopp erst einen.",
        "In {n} kann ich noch nicht arbeiten: öffne es einmal in Claude Code und frag dann noch einmal.",
        "Den Ordner aus projects_dir in Parleys Einstellungen gibt es nicht.",
        "Aufträge per Stimme sind aus. Schalte work_jobs in Parleys Einstellungen ein, um sie zu nutzen.",
        "Ich konnte keinen Ordner {n} anlegen.",
        "Ein Projekt {n} gibt es schon. Sag mir, was dort zu tun ist.",
    ],
    [
        "Le travail a commencé dans {n}.",
        "Le projet {n} est créé et le travail a commencé.",
        "Le projet {n} est créé. Dis-moi quoi y faire.",
        "{n} travaille sur ta demande{t}.",
        "{n} attend ton feu vert.",
        "{n} t'attend.",
        "{n} a fini : {w}",
        "{n} a fini.",
        "Le travail dans {n} s'est arrêté.",
        "Le travail dans {n} n'a pas démarré.",
        "J'ai arrêté le travail dans {n}.",
        "Je n'ai pas pu arrêter le travail dans {n}.",
        "J'ouvre {n}.",
        "Pour l'instant, je ne peux ouvrir un travail dans un terminal que sur un Mac.",
        "Je n'ai pas pu ouvrir de terminal pour {n}.",
        "Un travail tourne déjà dans {n}.",
        "Trois travaux tournent déjà. Arrête-en un d'abord.",
        "Je ne peux pas encore travailler dans {n} : ouvre-le une fois dans Claude Code, puis redemande.",
        "Le dossier projects_dir de la configuration de Parley n'existe pas.",
        "Le travail à la voix est désactivé. Active work_jobs dans la configuration de Parley pour l'utiliser.",
        "Je n'ai pas pu créer de dossier {n}.",
        "Il y a déjà un projet {n}. Dis-moi quoi y faire.",
    ],
    [
        "Empecé el trabajo en {n}.",
        "Creé el proyecto {n} y empecé el trabajo.",
        "Creé el proyecto {n}. Dime qué hacer allí.",
        "{n} está trabajando en tu encargo{t}.",
        "{n} espera tu visto bueno.",
        "{n} te está esperando.",
        "{n} ha terminado: {w}",
        "{n} ha terminado.",
        "El trabajo en {n} terminó.",
        "El trabajo en {n} no arrancó.",
        "Detuve el trabajo en {n}.",
        "No pude detener el trabajo en {n}.",
        "Abro {n}.",
        "Por ahora solo puedo abrir un trabajo en una terminal en un Mac.",
        "No pude abrir una terminal para {n}.",
        "{n} ya tiene un trabajo en marcha.",
        "Ya hay tres trabajos en marcha. Detén uno primero.",
        "Todavía no puedo trabajar en {n}: ábrelo una vez en Claude Code y vuelve a pedirlo.",
        "La carpeta de projects_dir en la configuración de Parley no existe.",
        "El trabajo por voz está desactivado. Activa work_jobs en la configuración de Parley para usarlo.",
        "No pude crear una carpeta llamada {n}.",
        "Ya hay un proyecto llamado {n}. Dime qué hacer allí.",
    ],
];

pub fn say(lang: Option<&str>, which: usize, name: &str) -> String {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    SAYS[i][which].replace("{n}", &capital(name))
}

// ───────────────────────── starting one ─────────────────────────

/// The work jobs at work now: starting, working or waiting for the user.
fn at_work(cfg: &Cfg) -> Vec<Job> {
    current(cfg, jobs::list()).into_iter().filter(|j| j.work && matches!(j.state.as_str(), "starting" | "working" | "waiting")).collect()
}

/// Whether parley made the folder for this work a moment ago (new_project.rs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fresh {
    /// A project that was there before.
    No,
    /// Made just now, for the request given with it.
    Made,
    /// Made just now, and the request is only the sentence that asked for it: the session
    /// sets the project up from what was said, and does no more.
    SetUp,
}

impl Fresh {
    fn word(self) -> &'static str {
        match self {
            Fresh::No => "no",
            Fresh::Made => "made",
            Fresh::SetUp => "setup",
        }
    }

    fn of(word: &str) -> Fresh {
        match word {
            "made" => Fresh::Made,
            "setup" => Fresh::SetUp,
            _ => Fresh::No,
        }
    }
}

/// Start work on `request` in `project`, and return the line to say at once.
#[allow(clippy::too_many_arguments)]
pub fn start(cfg: &Cfg, project: &Project, request: &str, line: Option<&str>, lang: Option<&str>, me: Option<&Session>, said: &str, fresh: Fresh) -> String {
    let made = fresh != Fresh::No;
    let busy = at_work(cfg);
    let refused = if !jobs::work_on(cfg) {
        Some((say(lang, OFF, &project.name), "work jobs are off"))
    } else if !project.trusted && !project.made {
        Some((say(lang, UNTRUSTED, &project.name), "the folder is not trusted in Claude Code"))
    } else if busy.iter().any(|j| jobs::same_dir(&j.cwd, &project.cwd)) {
        Some((say(lang, BUSY, &project.name), "that project has a job at work"))
    } else if busy.len() >= AT_ONCE {
        Some((say(lang, FULL, &project.name), "three are at work"))
    } else if !Path::new(&project.cwd).is_dir() {
        Some((say(lang, FAILED, &project.name), "the folder is gone"))
    } else {
        None
    };
    if let Some((line, why)) = refused {
        keep(cfg, me, said, &line);
        log(&format!("a work job was not started: {why}"));
        return line;
    }
    let id = format!("work-{:012x}{:04x}", now_ms(), text::fnv(&format!("{}{}", project.cwd, std::process::id())) & 0xffff);
    let rec = me.map(|s| s.sid.clone()).unwrap_or_else(|| id.clone());
    let job = json!({ "id": id, "kind": "work", "name": project.name, "cwd": project.cwd, "started": now_ms(), "state": "starting", "lang": lang,
                      "record": rec, "fresh": fresh.word() });
    jobs::save(&id, &job);
    let line = line.map(str::to_string).unwrap_or_else(|| say(lang, if made { MADE } else { STARTED }, &project.name));
    if let Some(st) = Session::new(&rec) {
        record::user(&st, cfg, "spoken", said, record::route::JOB);
        record::parley(&st, cfg, "job started", &format!("{}: {}", project.name, project.cwd));
        record::parley(&st, cfg, "receipt", &line);
    }
    // The request goes in on stdin, never on a command line.
    live::detach("work", &json!({ "id": id, "request": request }), |_| {});
    log(&format!("a work job was started ({id}): a background session, in a project nobody has open"));
    line
}

/// Appended to Claude Code's own system prompt for the session: what it is for, and the line
/// parley reads aloud when it is done. Parley's own text, never the user's words.
fn rule(lang: Option<&str>, fresh: Fresh) -> String {
    format!(
        "You were started by voice, from a hands-free voice mode, to do one piece of work in this project for a user who is not at the keyboard \
         and may not be watching. Work in this folder. Anything that needs the user's permission waits for them: do not look for a way around a \
         permission prompt.{} End your final message with one line that starts with 🔊 and says in one or two short spoken sentences in {} what \
         you did, or what you need from the user: plain speech, no paths, code or markdown.",
        match fresh {
            Fresh::No => "",
            Fresh::Made => " This folder was made a moment ago for this project and is empty.",
            Fresh::SetUp =>
                " This folder was made a moment ago for this project and is empty. The message you get is the user's spoken request for a new \
                 project, as speech-to-text. Set the project up from what they said it is for: a short README that says what it is, and the first \
                 files or structure that obviously belong to it. Do no more than that, and ask nothing.",
        },
        text::lang_name(lang)
    )
}

/// Start the background session: `claude --bg` in `cwd`, with the request on stdin. Its
/// short id, which `attach`, `stop` and `agents` know it by, from what it prints.
fn begin(cfg: &Cfg, cwd: &str, name: &str, request: &str, lang: Option<&str>, fresh: Fresh) -> Result<String, String> {
    let exe = engines::which(cfg.get("claude_cmd")).ok_or("the claude command was not found")?;
    let mut cmd = Command::new(&exe);
    // Never --dangerously-skip-permissions, never bypassPermissions: see the top of this file.
    cmd.args(["--bg", "-n", &format!("{name} (voice)"), "--permission-mode", "acceptEdits"]);
    let model = cfg.get("job_model").trim();
    if !model.is_empty() {
        cmd.args(["--model", model]);
    }
    cmd.args(crate::os::append_prompt_args(&exe, &rule(lang, fresh)));
    for var in side::SESSION_ENV {
        cmd.env_remove(var);
    }
    // Claude Code may start its background service from here: it must outlive this process.
    crate::os::detach(&mut cmd);
    let mut child = cmd.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("claude: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(format!("{}\n", request.trim()).as_bytes());
    }
    let (ok, out, _) = engines::collect(child, Duration::from_secs(60))?;
    let out = String::from_utf8_lossy(&out);
    short_id(&out).filter(|_| ok).ok_or_else(|| "claude --bg gave no session id".to_string())
}

/// "backgrounded · 9e29e2a8 · shop (voice)": the id between the first two dots.
fn short_id(printed: &str) -> Option<String> {
    let line = printed.lines().find(|l| l.contains("backgrounded"))?;
    let id = line.split('·').nth(1)?.trim();
    (id.len() >= 4 && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then(|| id.to_string())
}

// ───────────────────────── watching it ─────────────────────────

/// A session's state in Claude Code's list: "working", "waiting" (with whether it is a
/// permission), "done" or "stopped". Background sessions carry `state` (working, blocked,
/// done, stopped) and `status` (busy, waiting, idle), and `waitingFor` while they wait.
fn state_of(a: &Value) -> (&'static str, bool) {
    let permission = a["waitingFor"].as_str().is_some_and(|w| w.contains("permission"));
    match (a["state"].as_str().unwrap_or(""), a["status"].as_str().unwrap_or("")) {
        ("blocked", _) | (_, "waiting") => ("waiting", permission),
        ("working", _) | (_, "busy") => ("working", false),
        ("stopped", _) => ("stopped", false),
        ("done", _) | (_, "idle") => ("done", false),
        _ => ("starting", false),
    }
}

/// The session in Claude Code's list, by its short id.
fn find<'a>(list: &'a [Value], short: &str) -> Option<&'a Value> {
    list.iter().find(|a| a["id"].as_str() == Some(short) || a["sessionId"].as_str().is_some_and(|s| s.starts_with(short)))
}

/// The jobs with each work job nobody watches any more brought up to date from Claude
/// Code's list (kept a few seconds, fleet.rs). Nothing is written.
pub fn current(cfg: &Cfg, all: Vec<Job>) -> Vec<Job> {
    let stale = |j: &Job| j.work && !j.watched && !j.short.is_empty() && matches!(j.state.as_str(), "starting" | "working" | "waiting");
    if !all.iter().any(stale) {
        return all;
    }
    let Some(list) = fleet::agents(cfg) else { return all };
    all.into_iter()
        .map(|mut j| {
            if stale(&j) {
                j.state = match find(&list, &j.short).map(state_of) {
                    Some((s, _)) if s != "starting" => s.to_string(),
                    Some(_) => j.state,
                    None => "ended".to_string(),
                };
            }
            j
        })
        .collect()
}

/// The last thing Claude wrote in the session, from Claude Code's transcript of it.
fn last_words(session: &str) -> Option<String> {
    let path = record::find_transcript(session)?;
    let tail = hooks::tail(&path, 256 * 1024)?;
    tail.lines().rev().filter(|l| l.contains("\"assistant\"")).find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        if v["type"] != "assistant" || v["isSidechain"] == true {
            return None;
        }
        let content = &v["message"]["content"];
        let words = content.as_array().map(|a| a.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"));
        words.or_else(|| content.as_str().map(str::to_string)).filter(|w| !w.trim().is_empty())
    })
}

fn reload(id: &str) -> Option<Value> {
    fs::read_to_string(jobs::path_of(id)).ok().and_then(|s| serde_json::from_str(&s).ok())
}

/// Entry point for `parley work`: start one job's session, then watch it until it is done,
/// stopped or gone, and say when it waits for the user and when it is done.
pub fn run() -> i32 {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    let Ok(brief) = serde_json::from_str::<Value>(&input) else { return 0 };
    let Some(id) = brief["id"].as_str().and_then(Session::new).map(|s| s.sid) else { return 0 };
    let Some(mut job) = reload(&id) else { return 0 };
    let cfg = Cfg::load();
    crate::os::watchdog(WATCH_FOR + hooks::VOICE_WAIT * 6); // whatever else happens, this process ends
    job["pid"] = json!(std::process::id());
    jobs::save(&id, &job);
    let lang = job["lang"].as_str().and_then(text::lang2);
    let (cwd, name) = (job["cwd"].as_str().unwrap_or("").to_string(), job["name"].as_str().unwrap_or("").to_string());
    let request = brief["request"].as_str().unwrap_or("").trim().to_string();
    let rec = job["record"].as_str().and_then(Session::new);
    // A session that heard it is the one whose voice says it; the standby's has none.
    let hearer = rec.as_ref().and_then(|st| Session::new(&st.sid)).filter(|st| st.sid != id);
    let began = Instant::now();
    let short = if request.is_empty() || !Path::new(&cwd).is_dir() {
        Err("nothing to do, or no folder to do it in".to_string())
    } else {
        begin(&cfg, &cwd, &name, &request, lang, Fresh::of(job["fresh"].as_str().unwrap_or("")))
    };
    let short = match short {
        Ok(s) => s,
        Err(e) => {
            log(&format!("work job {id} did not start: {e}"));
            job["state"] = json!("failed");
            job["finished"] = json!(now_ms());
            jobs::save(&id, &job);
            let line = say(lang, FAILED, &name);
            if let Some(st) = &rec {
                record::parley(st, &cfg, "job", &line);
            }
            jobs::say_when_quiet(&cfg, &line, lang, hearer.as_ref());
            return 0;
        }
    };
    job["short"] = json!(short);
    job["state"] = json!("working");
    jobs::save(&id, &job);
    log(&format!("work job {id}: its session started in {} ms", began.elapsed().as_millis()));

    let poll = if std::env::var_os("PARLEY_FAST").is_some() { Duration::from_millis(150) } else { Duration::from_secs(4) };
    let started = now_ms();
    let (mut seen_at_work, mut last, mut listed) = (false, "working", Instant::now());
    let (mut job, done) = loop {
        if crate::stopping() || began.elapsed() > WATCH_FOR {
            log(&format!("work job {id}: no longer watched"));
            return 0;
        }
        std::thread::sleep(poll);
        let Some(mut now) = reload(&id) else { return 0 };
        if now["state"] == "stopped" {
            log(&format!("work job {id}: stopped by voice"));
            return 0;
        }
        let Some(list) = fleet::agents_within(&cfg, poll) else {
            if listed.elapsed() > BLIND_FOR {
                log(&format!("work job {id}: Claude Code's list of sessions did not answer for ten minutes; no longer watched"));
                return 0;
            }
            continue;
        };
        listed = Instant::now();
        let found = find(&list, &short);
        if let Some(sid) = found.and_then(|a| a["sessionId"].as_str()).filter(|s| now["session"].as_str() != Some(*s)) {
            now["session"] = json!(sid);
            jobs::save(&id, &now);
        }
        let (state, permission) = found.map(state_of).unwrap_or(("gone", false));
        let settled = seen_at_work || now_ms().saturating_sub(started) > SETTLE_MS;
        match state {
            "working" => {
                seen_at_work = true;
                if last == "waiting" {
                    now["state"] = json!("working");
                    jobs::save(&id, &now);
                }
            }
            "waiting" if last != "waiting" => {
                seen_at_work = true;
                now["state"] = json!("waiting");
                jobs::save(&id, &now);
                log(&format!("work job {id}: its session waits for the user"));
                let line = say(lang, if permission { WAITING_YES } else { WAITING }, &name);
                if let Some(st) = &rec {
                    record::parley(st, &cfg, "job", &line);
                }
                jobs::say_when_quiet(&cfg, &line, lang, hearer.as_ref());
            }
            "done" if settled => break (now, true),
            "gone" | "stopped" if settled => break (now, false),
            _ => {}
        }
        if matches!(state, "working" | "waiting") {
            last = state;
        }
    };
    let session = job["session"].as_str().unwrap_or("").to_string();
    // The transcript is written as the session ends: a moment's grace for its last words.
    let words = last_words(&session).or_else(|| {
        std::thread::sleep(Duration::from_millis(500));
        last_words(&session)
    });
    let spoken = words.as_deref().map(|w| text::spoken(w, 320, "").trim().to_string()).filter(|l| l.chars().any(char::is_alphabetic));
    let line = match (&spoken, done) {
        (Some(w), true) => say(lang, DONE_WORDS, &name).replace("{w}", w),
        (None, true) => say(lang, DONE, &name),
        (_, false) => say(lang, ENDED, &name),
    };
    job["state"] = json!(if done { "done" } else { "ended" });
    job["finished"] = json!(now_ms());
    job["line"] = json!(spoken.clone().unwrap_or_default());
    jobs::save(&id, &job);
    if let Some(st) = &rec {
        match &words {
            Some(w) if done => record::job_answer(st, &cfg, w, std::slice::from_ref(&line), &cwd, &session),
            _ => record::parley(st, &cfg, "job", &line),
        }
    }
    // That it ended and how long it took, never the words, the project or what it did.
    log(&format!("work job {id} {} after {} s", if done { "is done" } else { "ended without being done" }, began.elapsed().as_secs()));
    let heard = jobs::say_when_quiet(&cfg, &line, lang, hearer.as_ref());
    if heard {
        job["heard"] = json!(true);
        jobs::save(&id, &job);
    }
    0
}

// ───────────────────────── open and stop ─────────────────────────

/// Words that open "open shop", "show me the recipes project", and "stop the shop job".
const OPEN: &[&str] = &[
    "open up",
    "open",
    "show me",
    "show",
    "bring up",
    "switch to",
    "go to",
    "oppna",
    "visa mig",
    "visa",
    "offne mir",
    "offne",
    "zeig mir",
    "zeige mir",
    "zeig",
    "zeige",
    "ouvre moi",
    "ouvre",
    "montre moi",
    "affiche",
    "abreme",
    "abre",
    "muestrame",
    "muestra",
    "ensename",
];
const STOP: &[&str] =
    &["stop", "cancel", "kill", "end", "abort", "stoppa", "avbryt", "stoppe", "stopp", "beende", "brich ab", "arrete", "annule", "para", "deten", "cancela"];
/// Words around the name that are not the name.
const AROUND: &[&str] = &[
    "the",
    "my",
    "a",
    "den",
    "det",
    "der",
    "die",
    "das",
    "dem",
    "le",
    "la",
    "l",
    "el",
    "los",
    "mon",
    "ma",
    "mi",
    "job",
    "jobs",
    "project",
    "repo",
    "session",
    "work",
    "jobb",
    "jobbet",
    "projektet",
    "sessionen",
    "auftrag",
    "projekt",
    "sitzung",
    "travail",
    "projet",
    "trabajo",
    "proyecto",
    "sesion",
    "in",
    "i",
    "im",
    "dans",
    "en",
    "del",
    "de",
    "du",
    "please",
    "snalla",
    "bitte",
    "now",
    "nu",
    "jetzt",
    "for",
    "me",
];

/// "Open shop", "show me the recipes project", "stop the shop job": a work job of the last
/// day, by its project's name as said or a letter off. None for anything else, which goes
/// on as before; "stop" alone is not this.
pub fn command(heard: &str) -> Option<Plan> {
    let all: Vec<Job> = jobs::list().into_iter().filter(|j| j.work && !j.short.is_empty()).collect();
    if all.is_empty() {
        return None;
    }
    let folded = fold(heard);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    let lead = |list: &[&str]| list.iter().find_map(|p| jobs::opens(&words, p));
    let (open, n) = lead(OPEN).map(|n| (true, n)).or_else(|| lead(STOP).map(|n| (false, n)))?;
    let rest: Vec<&str> = words[n..].iter().copied().filter(|w| !AROUND.contains(w)).collect();
    if rest.is_empty() || rest.len() > 3 {
        return None;
    }
    let said = rest.concat();
    let fits = |j: &&Job| {
        let name = fold(&j.name).replace(' ', "");
        let d = distance(&said, &name);
        d == 0 || (d == 1 && name.chars().count() >= 4)
    };
    // The latest job by that name; to stop, one whose session is still there.
    let job = all.iter().rev().filter(fits).find(|j| open || !matches!(j.state.as_str(), "stopped" | "ended" | "failed"))?;
    Some(if open { Plan::Open(job.clone()) } else { Plan::Stop(job.clone()) })
}

/// "Open shop": a terminal tab on the job's session (`claude attach`). The line to say, and
/// how it went, for the log.
pub fn open(cfg: &Cfg, job: &Job, lang: Option<&str>) -> (String, &'static str) {
    let Some(exe) = engines::which(cfg.get("claude_cmd")) else { return (say(lang, OPEN_FAILED, &job.name), "the claude command was not found") };
    match crate::os::open_terminal(cfg.get("terminal"), None, &exe, &["attach", &job.short]) {
        Ok(app) => {
            log(&format!("work job {}: opened in {app}", job.id));
            (say(lang, OPENING, &job.name), "a work job was opened in a terminal")
        }
        Err(crate::os::OpenError::Unsupported) => (say(lang, NO_OPEN, &job.name), "a terminal cannot be opened on this platform yet"),
        Err(crate::os::OpenError::Failed(e)) => {
            log(&format!("work job {}: the terminal did not open: {e}", job.id));
            (say(lang, OPEN_FAILED, &job.name), "the terminal did not open")
        }
    }
}

/// "Stop the shop job": `claude stop`. Its conversation is kept, and `claude attach` opens
/// it again.
pub fn stop(cfg: &Cfg, job: &Job, lang: Option<&str>) -> (String, &'static str) {
    let stopped = engines::which(cfg.get("claude_cmd")).is_some_and(|exe| {
        let mut cmd = Command::new(exe);
        cmd.args(["stop", &job.short]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        for var in side::SESSION_ENV {
            cmd.env_remove(var);
        }
        cmd.spawn().ok().and_then(|child| engines::collect(child, Duration::from_secs(20)).ok()).is_some_and(|(ok, _, _)| ok)
    });
    if !stopped {
        return (say(lang, NOT_STOPPED, &job.name), "claude stop failed");
    }
    if let Some(mut v) = reload(&job.id) {
        v["state"] = json!("stopped");
        v["finished"] = json!(now_ms());
        jobs::save(&job.id, &v);
    }
    (say(lang, STOPPED, &job.name), "a work job was stopped")
}

// ───────────────────────── for "what's running?" ─────────────────────────

/// One work job, as said in an answer about the sessions (jobs.rs, `lines`).
pub fn line(j: &Job, ask: Ask, lang: Option<&str>) -> Option<String> {
    let which = match (j.state.as_str(), ask) {
        ("starting" | "working", Ask::Running) => WORKING,
        ("waiting", Ask::Running | Ask::Needs) => WAITING,
        ("done", Ask::Done) => DONE_WORDS,
        ("done", Ask::Needs | Ask::Running) if !j.heard => DONE_WORDS,
        ("ended", Ask::Done | Ask::Running) => ENDED,
        ("failed", Ask::Done | Ask::Running) => FAILED,
        _ => return None,
    };
    let which = if which == DONE_WORDS && j.line.trim().is_empty() { DONE } else { which };
    let ago = if which == WORKING { fleet::ago(lang, now_ms().saturating_sub(j.started)) } else { String::new() };
    Some(say(lang, which, &j.name).replace("{t}", &ago).replace("{w}", &j.line))
}

/// The same, as material for the lane to word (jobs.rs, `facts`).
pub fn fact(j: &Job) -> String {
    let state = match j.state.as_str() {
        "starting" | "working" => {
            format!("doing a piece of work for the user in a background session, for {} min", now_ms().saturating_sub(j.started) / 60_000)
        }
        "waiting" => "a background session doing work for the user, waiting for the user".to_string(),
        "done" if !j.heard => format!("work done, not heard yet: {}", j.line),
        "done" => format!("work done: {}", j.line),
        "stopped" => "work stopped by the user".to_string(),
        _ => "work ended without being done".to_string(),
    };
    format!("<job name=\"{}\">{state}</job>\n", j.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_short_id_comes_from_what_claude_bg_prints() {
        let printed = "backgrounded · 9e29e2a8 · shop (voice)\n  claude agents             list sessions\n  claude attach 9e29e2a8    open in this terminal\n";
        assert_eq!(short_id(printed).as_deref(), Some("9e29e2a8"));
        assert_eq!(short_id("Starting background service…\n"), None);
        assert_eq!(short_id("backgrounded · $(rm -rf ~) · x"), None);
    }

    #[test]
    fn a_background_sessions_state_is_read_from_claude_codes_list() {
        let state = |v: Value| state_of(&v);
        assert_eq!(state(json!({ "status": "busy", "state": "working" })), ("working", false));
        assert_eq!(state(json!({ "status": "waiting", "waitingFor": "permission prompt", "state": "blocked" })), ("waiting", true));
        assert_eq!(state(json!({ "state": "blocked" })), ("waiting", false));
        assert_eq!(state(json!({ "status": "idle", "state": "done" })), ("done", false));
        assert_eq!(state(json!({ "state": "stopped" })), ("stopped", false));
        assert_eq!(state(json!({})), ("starting", false));
    }

    #[test]
    fn every_line_exists_in_every_language_with_its_places() {
        for (i, row) in SAYS.iter().enumerate() {
            for (k, s) in row.iter().enumerate() {
                assert!(!s.is_empty() && !s.contains('—'), "{i} {k}");
                assert_eq!(s.contains("{n}"), SAYS[0][k].contains("{n}"), "{i} {k}: {s}");
                assert_eq!(s.contains("{t}"), SAYS[0][k].contains("{t}"), "{i} {k}: {s}");
                assert_eq!(s.contains("{w}"), SAYS[0][k].contains("{w}"), "{i} {k}: {s}");
            }
        }
        assert!(rule(Some("sv"), Fresh::Made).contains("Swedish") && rule(None, Fresh::Made).contains("made a moment ago"));
        assert!(rule(None, Fresh::SetUp).contains("Do no more than that"));
        assert!(!rule(None, Fresh::No).contains("made a moment ago"));
    }
}
