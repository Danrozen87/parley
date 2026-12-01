//! Question jobs: "Claude, in the shop repo, check why the tests failed and tell me", said
//! to any session's listener or to the standby, for a project nobody has open.
//!
//! Parley says at once that it is looking into it, naming the project, and starts a
//! headless `claude -p` in that project's folder on the user's own subscription (`parley
//! job`, a process of its own). When it is done, its answer's 🔊 line is said, named after
//! the project, as soon as no other voice is speaking, and the whole answer goes into the
//! record. "What's running?" and "what needs me?" include it (fleet.rs).
//!
//! The job can only look. Its tools are Read, Grep and Glob and nothing else (`--tools`);
//! anything else is refused without asking (`--permission-mode dontAsk`, `--permission-
//! prompts none`, and `--disallowedTools` for the tools that run or write); `--restricted`
//! leaves out the user's, the project's and the local settings, so no allow rule in them
//! can widen that, and keeps the file tools inside the folder. No permission is bypassed,
//! no worktree is made, nothing can be committed or pushed. A request to change something
//! there is not started as a question: parley says plainly that it can only look and report,
//! or, with work jobs on, starts it as work (below, and work.rs).
//!
//! Which folders: those in Claude Code's own list of projects (`~/.claude.json`), and only
//! when Claude Code trusts them (its trust prompt accepted for the folder, or a folder
//! above it, but within a git repository no higher than its root, as Claude Code itself
//! decides), and the folders parley itself made in `projects_dir` for new projects (work.rs).
//! Parley never writes trust. A name that is not there, or that two folders share,
//! is asked back about; nothing is guessed. A folder with a session open is that session's
//! (fleet.rs, `target`), and a folder inside the session in front is that session's too.
//!
//! The words: only a sentence said with the name that calls something a project or a repo
//! in so many words ("project", "repo", "repository", "projektet", "repot", "Projekt",
//! "projet", "proyecto", or a word ending in one of the longer ones) is looked at at all. A
//! place said without such a word ("in the docs, fix the typo") is far more often a part of
//! the project that is open, and goes there. Then, by rule, a lead ("in", "over in", "for",
//! "tell"), the project's name and that word, and the request, the grammar of
//! `fleet::place`; and in other wordings and languages, the lane's `<start>` shape, which
//! also tells a question from a request for change and writes the line to say in the
//! user's language. A project the lane picks must be named in the sentence, as said or a
//! letter or two off; a name nobody knows is never one an open session answers to.
//!
//! One job at a time. The request goes to `claude` on stdin; its command line holds only
//! parley's own fixed text, and the log never the words, the project or the answer.
//!
//! Work jobs: with `work_jobs = on`, a request to change something there ("in the shop
//! project, add a dark mode"), or to start a new project ("start a new project called
//! recipes and set up ..."), is started as a background session of Claude Code instead of
//! being declined. This file reads the words and keeps the records; work.rs starts the
//! session, watches it, opens it in a terminal and stops it. Whether a sentence asks a
//! question or asks for a change is the lane's reading (`<start>`); the rules are a first
//! pass that knows only a request that opens with a verb of change ("fix", "lägg till"),
//! and anything they cannot place is a question, which can only look.

use crate::cfg::{log, state_dir, t, Cfg, Msg, LANGS};
use crate::engines::{self, Spoke};
use crate::fleet::{self, Ask, Member, Voice};
use crate::hooks::{self, Lock, Session, VOICE};
use crate::lane::{self, Start};
use crate::new_project::{self, Draft, Read as NewRead};
use crate::record::{self, now_ms};
use crate::route::{addressed, distance};
use crate::standby::capital;
use crate::text::{self, fold};
use crate::{live, side, work};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A job's tools: reading and searching files, and nothing else.
pub const TOOLS: &str = "Read,Grep,Glob";
/// Refused by name as well: the tools that run commands or write.
pub const REFUSED: &str = "Bash,Edit,Write,NotebookEdit";
/// Words that call a name a project ("the recipes repo"): a sentence without one of these is
/// never read as a request for a project nobody has open.
const PROJECT_WORDS: &[&str] = &["project", "repo", "repository", "projektet", "repot", "projekt", "projet", "proyecto"];
/// Words that stand where a name would and are none ("this project", "det här projektet").
pub const NOT_A_NAME: &[&str] = &[
    "this", "that", "our", "your", "same", "current", "other", "det", "detta", "har", "denna", "samma", "andra", "vart", "dieses", "diesem", "unser",
    "unserem", "ce", "cet", "cette", "notre", "meme", "este", "esta", "ese", "nuestro", "mismo",
];
/// How long "shop or shop admin?" waits for its answer.
pub const ASK_FOR: Duration = Duration::from_secs(20);
/// A finished job is forgotten after this.
const KEEP_MS: u64 = 24 * 3600 * 1000;

/// Are question jobs on, and is there a `claude` to run them with?
pub fn wanted(cfg: &Cfg) -> bool {
    cfg.on("jobs") && engines::which(cfg.get("claude_cmd")).is_some()
}

/// May a request for a change start work there (work.rs)? Off unless the config says so.
pub fn work_on(cfg: &Cfg) -> bool {
    cfg.on("work_jobs")
}

// ───────────────────────── the projects ─────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub cwd: String,
    /// As it is said: the folder's name, with its parent's before it when two share one.
    pub name: String,
    /// The folder's own name alone.
    pub bare: String,
    pub trusted: bool,
    /// Made by parley under `projects_dir` (work.rs): work may start there without trust.
    pub made: bool,
    /// When Claude Code last started there (ms since the epoch).
    last: u64,
}

impl Project {
    /// A folder parley made, by the name it was given (work.rs).
    pub fn made(cwd: &Path) -> Project {
        let bare = fleet::short_name(&cwd.display().to_string());
        Project { cwd: cwd.display().to_string(), name: bare.clone(), bare, trusted: false, made: true, last: now_ms() }
    }
}

/// Claude Code's own settings file, which lists the folders it has been used in.
fn claude_json() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join(".claude.json"))
        .unwrap_or_else(|| crate::cfg::home().join(".claude.json"))
}

/// Every folder Claude Code knows that is still there, most recently used first, and the
/// folders parley made under `projects_dir` (work.rs). Only the list's keys and two of its
/// fields are read; nothing of it is kept.
pub fn projects() -> Vec<Project> {
    let mut all = fs::read_to_string(claude_json()).map(|s| parse_projects(&s)).unwrap_or_default();
    for made in new_project::made(&Cfg::load()) {
        match all.iter_mut().find(|p| same_dir(&p.cwd, &made.display().to_string())) {
            Some(p) => p.made = true,
            None => all.push(Project::made(&made)),
        }
    }
    all
}

fn parse_projects(json: &str) -> Vec<Project> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let Some(map) = v["projects"].as_object() else { return Vec::new() };
    let accepted = |p: &Path| map.get(&p.display().to_string()).is_some_and(|e| e["hasTrustDialogAccepted"] == true);
    let mut all: Vec<Project> = map
        .iter()
        .filter(|(cwd, _)| !cwd.replace('\\', "/").contains("/.claude/worktrees/") && Path::new(cwd).is_dir())
        .map(|(cwd, e)| {
            let bare = fleet::short_name(cwd);
            let last = e["lastStartTime"].as_u64().unwrap_or(0);
            Project { name: bare.clone(), bare, trusted: trusted(Path::new(cwd), &accepted), made: false, last, cwd: cwd.clone() }
        })
        .collect();
    // Two folders with the same name: the parent folder's name goes in front, as for sessions.
    let bares: Vec<(String, String)> = all.iter().map(|p| (fold(&p.bare), p.cwd.clone())).collect();
    for p in all.iter_mut() {
        if bares.iter().any(|(b, cwd)| *b == fold(&p.bare) && *cwd != p.cwd) {
            if let Some(parent) = Path::new(&p.cwd).parent() {
                p.name = format!("{} {}", fleet::short_name(&parent.display().to_string()), p.bare);
            }
        }
    }
    all.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.name.cmp(&b.name)));
    all
}

/// Trusted as Claude Code decides it: its trust prompt was accepted for this folder or one
/// above it, but inside a git repository for no folder above the repository's root.
fn trusted(dir: &Path, accepted: &impl Fn(&Path) -> bool) -> bool {
    for d in dir.ancestors() {
        if accepted(d) {
            return true;
        }
        if d.join(".git").exists() {
            return false;
        }
    }
    false
}

/// The same folder, however each was written down. On Windows one folder comes in several
/// forms: Claude Code's list, a hook's `cwd` and parley's own canonical paths may differ in
/// `/` or `\`, in case, and in the `\\?\` that `canonicalize` puts in front.
pub fn same_dir(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && dir_key(a) == dir_key(b)
}

fn dir_key(s: &str) -> String {
    let s = s.trim();
    if !cfg!(windows) {
        return s.trim_end_matches(['/', '\\']).to_string();
    }
    let s = s.strip_prefix(r"\\?\").filter(|rest| !rest.starts_with(r"UNC\")).unwrap_or(s);
    s.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

// ───────────────────────── words to a plan ─────────────────────────

/// What a sentence asks for, once it is plain that it is for a project nobody has open.
#[derive(Clone, Debug)]
pub enum Plan {
    /// Look into `request` there. `line` is the lane's words to say, when it wrote fit ones.
    Start { project: Project, request: String, line: Option<String> },
    /// It asks for a change there: not started, and said so.
    LookOnly { name: String, line: Option<String> },
    /// A project by a name Claude Code does not know.
    Unknown { name: String, line: Option<String> },
    /// Two folders answer to the name: asked back, and the next answer picks one. `change`:
    /// the request asks for a change there.
    Which { projects: Vec<Project>, request: String, change: bool },
    /// Do `request` there, in a background session (work.rs). Only with work jobs on.
    Work { project: Project, request: String, line: Option<String> },
    /// A new project, from what is known of it so far (new_project.rs): the next question,
    /// or the folder made and the work started.
    New { draft: Draft, line: Option<String> },
    /// It speaks of a new project but may not ask for one: "Are you asking me to create a
    /// new project?", with the sentence held until the answer (new_project.rs).
    Doubt(Draft),
    /// The answer to a question about a new project (new_project.rs).
    Answer(Value, String),
    /// A no to that question, or no answer: the sentence held goes where it would have gone,
    /// word for word. `said` as it was given here, `rest` without the name. `also`: what was
    /// heard now was no answer, and goes on where it would have gone as well.
    Release { said: String, rest: String, also: bool },
    /// "Open shop": a terminal on a work job's session.
    Open(Job),
    /// "Stop the shop job".
    Stop(Job),
}

impl Plan {
    /// Does what is said back ask the user something?
    pub fn asks(&self) -> bool {
        matches!(self, Plan::Which { .. } | Plan::Doubt(_)) || (matches!(self, Plan::New { .. } | Plan::Answer(..)) && new_project::asking())
    }
}

/// What the rules found after a lead: the projects the name fits best, or a name nobody knows.
enum Found {
    Projects(Vec<usize>),
    Unknown(String),
}

/// "In the shop repo, ...", "over in the lab parley project, ...": the projects the name
/// fits, and the request. A name one letter off counts for one of four letters or more. The
/// name must be called a project: "in shop, ..." is left for the sessions.
fn by_rules(said: &str, wake: &[String], projects: &[Project]) -> Option<(Found, String)> {
    fleet::place(said, wake, |words, kind, lead| {
        if !lead || !kind.is_some_and(|k| PROJECT_WORDS.contains(&k)) {
            return None;
        }
        let joined = words.concat();
        let close = |name: &str| {
            let n = fold(name).replace(' ', "");
            let d = distance(&joined, &n);
            (d == 0 || (d == 1 && n.chars().count() >= 4)).then_some(d)
        };
        let scored: Vec<(usize, usize)> =
            projects.iter().enumerate().filter_map(|(i, p)| [close(&p.name), close(&p.bare)].into_iter().flatten().min().map(|d| (i, d))).collect();
        if let Some(best) = scored.iter().map(|(_, d)| *d).min() {
            return Some(Found::Projects(scored.iter().filter(|(_, d)| *d == best).map(|(i, _)| *i).collect()));
        }
        (words.len() <= 2 && !words.iter().any(|w| NOT_A_NAME.contains(w))).then(|| Found::Unknown(words.join(" ")))
    })
}

/// Words a request for a change may open with, before its verb.
pub const POLITE: &[&str] = &[
    "please",
    "can you",
    "could you",
    "would you",
    "go ahead and",
    "snalla",
    "kan du",
    "skulle du kunna",
    "bitte",
    "kannst du",
    "konntest du",
    "s il te plait",
    "peux tu",
    "pourrais tu",
    "por favor",
    "puedes",
    "podrias",
];
/// Verbs a request for a change opens with, in the five languages, folded. The rules' first
/// reading only: what they do not know is a question, and the lane's word decides.
const CHANGE: &[&str] = &[
    "fix",
    "add",
    "create",
    "write",
    "implement",
    "build",
    "make",
    "set up",
    "setup",
    "refactor",
    "rename",
    "update",
    "upgrade",
    "change",
    "remove",
    "delete",
    "bump",
    "install",
    "commit",
    "push",
    "migrate",
    "scaffold",
    "generate",
    "move",
    "replace",
    "rewrite",
    "convert",
    "clean up",
    "fixa",
    "lagg till",
    "skapa",
    "skriv",
    "bygg",
    "gor",
    "satt upp",
    "andra",
    "ta bort",
    "uppdatera",
    "byt",
    // After "kan du", "peux-tu", "puedes": the infinitive.
    "lagga till",
    "skriva",
    "bygga",
    "gora",
    "satta upp",
    "byta",
    "ajouter",
    "corriger",
    "creer",
    "ecrire",
    "supprimer",
    "anadir",
    "agregar",
    "arreglar",
    "crear",
    "escribir",
    "cambiar",
    "eliminar",
    "installera",
    "flytta",
    "behebe",
    "repariere",
    "fuge",
    "erstelle",
    "schreibe",
    "schreib",
    "baue",
    "bau",
    "mach",
    "richte",
    "andere",
    "entferne",
    "losche",
    "aktualisiere",
    "installiere",
    "corrige",
    "ajoute",
    "cree",
    "ecris",
    "construis",
    "fais",
    "mets",
    "supprime",
    "installe",
    "arregla",
    "anade",
    "agrega",
    "crea",
    "escribe",
    "construye",
    "haz",
    "configura",
    "cambia",
    "elimina",
    "borra",
    "actualiza",
    "instala",
];

/// Does `words` (folded) open with `phrase`? How many words it takes, if so.
pub fn opens(words: &[&str], phrase: &str) -> Option<usize> {
    let p: Vec<&str> = phrase.split(' ').collect();
    (words.len() >= p.len() && words[..p.len()] == p[..]).then_some(p.len())
}

/// Does a request ask for something to be changed, by rule: does it open with a verb of
/// change, perhaps after "please" or "can you" ("fix the lint errors", "kan du lägga till
/// ...")? "Check why the tests failed" does not.
pub fn asks_change(request: &str) -> bool {
    let folded = fold(request);
    let mut words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    while let Some(n) = POLITE.iter().find_map(|p| opens(&words, p)) {
        words.drain(..n);
    }
    CHANGE.iter().any(|v| opens(&words, v).is_some())
}

/// Does the sentence (folded) call something a project or a repo in so many words: one of
/// `PROJECT_WORDS`, or a word that ends in one of the longer ones ("receptprojektet")? Only
/// then is it read as a request for a project nobody has open; every other sentence said
/// with the name goes on as before, with no wait.
fn says_project(folded: &str) -> bool {
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    words.len() <= 40 && words.iter().any(|w| PROJECT_WORDS.iter().any(|p| w == p || (p.chars().count() >= 5 && w.ends_with(p))))
}

/// Is `name` said in the sentence (folded): one of its words of three letters or more, as
/// said, a letter off, or with an ending ("webbshoppen" for "webshop")?
fn named_in(folded: &str, name: &str) -> bool {
    let name = fold(name);
    let parts: Vec<&str> = name.split(' ').filter(|n| n.chars().count() >= 3).collect();
    folded.split(' ').any(|w| {
        parts.iter().any(|n| {
            let head: String = w.chars().take(n.chars().count() + 1).collect();
            distance(w, n) <= 1 || (n.chars().count() >= 4 && distance(&head, n) <= 1)
        })
    })
}

/// Does `name` belong to a session that is open: a word of it in that session's name? "The
/// payments repo" said for an open "payments service" is that session's, not a project
/// nobody knows.
fn an_open_name(name: &str, open: &[&str]) -> bool {
    open.iter().any(|o| named_in(&fold(o), name) || named_in(&fold(name), o))
}

/// Is `name` a folder inside the session that heard it, or the one in front? Then "in the
/// docs folder, ..." is about that session's own docs, not another project.
pub fn inside_a_session(name: &str, all: &[Member], me: Option<&Session>) -> bool {
    folder_here(name, all, me, false)
}

/// The same, and with `near` also a folder one letter off ("test" for `tests`): for the
/// sessions (front.rs), where a name that is nearly a folder here leaves the words here.
pub fn folder_here(name: &str, all: &[Member], me: Option<&Session>, near: bool) -> bool {
    let mine = me.and_then(|st| all.iter().find(|m| m.sid == st.sid));
    let front = fleet::front(all).map(|i| &all[i]);
    let want = fold(name);
    let fits = |folder: &str| folder == want || (near && want.chars().count() >= 3 && distance(folder, &want) <= 1);
    [mine, front].into_iter().flatten().any(|m| {
        fs::read_dir(&m.cwd).is_ok_and(|dir| dir.flatten().any(|e| e.path().is_dir() && fits(&fold(&fleet::short_name(&e.path().display().to_string())))))
    })
}

/// Words said to Claude by name, read as a request for a project nobody has open: a plan,
/// or None for anything else, which then goes where it always did. `named` is false for an
/// utterance without the name, which can only answer a question asked here ("shop or shop
/// admin?", and the questions about a new project in new_project.rs).
pub fn request(cfg: &Cfg, said: &str, all: &[Member], wake: &[String], me: Option<&Session>, lang: Option<&str>, named: bool) -> Option<Plan> {
    if !wanted(cfg) {
        return None;
    }
    // A sentence held for "a new project?" and sent on: it goes where it would have gone.
    if new_project::released(said) {
        return None;
    }
    if let Some(plan) = new_project::pending(said, wake, me.map(|s| s.sid.as_str())) {
        return Some(plan);
    }
    if let Some(plan) = answered(said, wake) {
        return Some(plan);
    }
    let heard = addressed(said, wake).unwrap_or_else(|| said.to_string());
    let folded = fold(&heard);
    let work = work_on(cfg);
    // What the rules make of a new project: plainly asked for, perhaps asked for (then the
    // lane's reading, and else a question back), or only spoken of. With work jobs off, none
    // of it: the words go where they always went.
    let (mut doubtful, mut passing) = (None, false);
    if named {
        // "Open shop", "stop the recipes job": a work job, by its project's name (work.rs).
        if let Some(plan) = work::command(&heard) {
            return Some(plan);
        }
        match new_project::read(&heard) {
            NewRead::Clear(draft) if work => return Some(Plan::New { draft, line: None }),
            NewRead::Unclear(draft) if work => doubtful = Some(draft),
            NewRead::Passing => passing = true,
            _ => {}
        }
    }
    if !named || !says_project(&folded) || fleet::target(said, all, wake, me.map(|s| s.sid.as_str())).is_some() {
        return None;
    }
    let open: Vec<&Member> = all.iter().filter(|m| m.live()).collect();
    let projects: Vec<Project> = projects().into_iter().filter(|p| !open.iter().any(|m| same_dir(&m.cwd, &p.cwd))).collect();
    if projects.is_empty() && !work {
        return None;
    }
    let rules = by_rules(said, wake, &projects);
    let read = if lane::wanted(cfg) {
        let budget = lane::budget(cfg).min(Duration::from_millis(1200));
        let names: Vec<String> = projects.iter().take(150).map(|p| p.name.clone()).collect();
        let open: Vec<String> = open.iter().map(|m| m.name.clone()).collect();
        crate::standby::lane_session(all, me).and_then(|st| lane::start(&st, &open, &names, &heard, lang, work, budget))
    } else {
        None
    };
    // A project the lane picked is taken only when the sentence names it.
    let named_project = |name: &str| projects.iter().find(|p| fold(&p.name) == fold(name) && named_in(&folded, &p.name)).cloned();
    // A request for a change: work, when that is on; otherwise said to be out of reach.
    let change = |project: Project, request: String, line: Option<String>| {
        if work {
            Plan::Work { project, request, line }
        } else {
            Plan::LookOnly { name: project.name, line }
        }
    };
    let plan = match (read, rules) {
        // The lane reads a new project, which only work jobs can make: with them off, the
        // words go where they always went.
        (Some(Start::New { .. }), _) if !work => return None,
        // The lane reads a new project. Where the rules read only a passing mention, the two
        // disagree: asked back.
        (Some(Start::New { name, request, line }), _) if name.trim().is_empty() || named_in(&folded, &name) => {
            let draft = lane_draft(&name, &request, &heard);
            return Some(if passing && work { Plan::Doubt(draft) } else { Plan::New { draft, line } });
        }
        // Perhaps a new project, and the lane does not say so, or there is none: asked back,
        // never dropped.
        (Some(Start::None) | None, _) if doubtful.is_some() => {
            log("a sentence that speaks of a new project may ask for one: asked back");
            return doubtful.map(Plan::Doubt);
        }
        (Some(Start::None), _) => {
            log("a sentence that named a project was read as not asking for anything there");
            return None;
        }
        (Some(Start::Question { project, request, line }), _) => Plan::Start { project: named_project(&project)?, request, line },
        (Some(Start::Work { project, request, line }), _) => change(named_project(&project)?, request, line),
        (Some(Start::Unknown { name, line }), None | Some((Found::Unknown(_), _))) if named_in(&folded, &name) => Plan::Unknown { name, line },
        // The lane missed a name the rules know: the rules' reading stands, a question unless
        // the request opens with a verb of change.
        (_, Some((Found::Projects(hits), rest))) if hits.len() == 1 => {
            let project = projects[hits[0]].clone();
            if asks_change(&rest) {
                change(project, rest, None)
            } else {
                Plan::Start { project, request: rest, line: None }
            }
        }
        (_, Some((Found::Projects(hits), rest))) => {
            Plan::Which { projects: hits.iter().take(2).map(|i| projects[*i].clone()).collect(), change: asks_change(&rest), request: rest }
        }
        (_, Some((Found::Unknown(name), _))) => Plan::Unknown { name, line: None },
        (_, None) => return doubtful.map(Plan::Doubt),
    };
    let name = match &plan {
        Plan::Start { project, .. } | Plan::Work { project, .. } => project.bare.clone(),
        Plan::LookOnly { name, .. } | Plan::Unknown { name, .. } => name.clone(),
        Plan::Which { projects, .. } => projects[0].bare.clone(),
        Plan::Open(job) | Plan::Stop(job) => job.name.clone(),
        Plan::New { .. } | Plan::Doubt(_) | Plan::Answer(..) | Plan::Release { .. } => return Some(plan),
    };
    if matches!(plan, Plan::Unknown { .. }) && an_open_name(&name, &open.iter().map(|m| m.name.as_str()).collect::<Vec<_>>()) {
        log("a sentence that named a project nobody knows named an open session: left for the sessions");
        return None;
    }
    if inside_a_session(&name, all, me) {
        log("a sentence that named a project named a folder inside the session in front: left for that session");
        return None;
    }
    Some(plan)
}

/// The lane's reading of a new project, as a draft. No name: what the sentence said it is
/// for is all there is, and the session sets the project up from it. A name and a task: the
/// task. A name and nothing more: the folder alone.
fn lane_draft(name: &str, request: &str, heard: &str) -> Draft {
    let name = Some(name.trim().to_string()).filter(|n| !n.is_empty() && new_project::folder_name(n).is_some());
    let (request, setup) = if !request.trim().is_empty() && asks_change(request) {
        (request.trim().to_string(), false)
    } else if name.is_some() && request.trim().is_empty() {
        (String::new(), false)
    } else {
        (heard.trim().to_string(), true)
    };
    Draft { name, place: None, request, setup, open: crate::open::wants_terminal(heard).then(|| heard.trim().to_string()) }
}

/// The answer to "shop or shop admin?": a short sentence that names one of the two, said
/// within `ASK_FOR`. The question is asked once; whatever follows ends it.
fn answered(said: &str, wake: &[String]) -> Option<Plan> {
    let path = state_dir().join("jobs.ask");
    let asked: Value = fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok())?;
    let _ = fs::remove_file(&path);
    if now_ms().saturating_sub(asked["at"].as_u64().unwrap_or(0)) > ASK_FOR.as_millis() as u64 {
        return None;
    }
    let rest = fold(&addressed(said, wake).unwrap_or_else(|| said.to_string()));
    let words: Vec<&str> =
        rest.split(' ').filter(|w| !w.is_empty() && !fleet::KIND.contains(w) && !["the", "in", "i", "im", "dans", "en"].contains(w)).collect();
    if words.is_empty() || words.len() > 4 {
        return None;
    }
    let cwds: Vec<&str> = asked["cwds"].as_array()?.iter().filter_map(Value::as_str).collect();
    let candidates: Vec<Project> = projects().into_iter().filter(|p| cwds.iter().any(|c| same_dir(c, &p.cwd))).collect();
    // What sets each apart: its parent's name, or the whole name when they differ.
    let fits = |p: &Project| {
        let bare = fold(&p.bare);
        let own: Vec<String> = fold(&p.name).split(' ').filter(|w| !bare.split(' ').any(|b| b == *w)).map(str::to_string).collect();
        let own = if own.is_empty() { bare.split(' ').map(str::to_string).collect() } else { own };
        own.iter().all(|w| words.iter().any(|said| said == w || (w.chars().count() >= 4 && distance(said, w) <= 1)))
    };
    let hits: Vec<&Project> = candidates.iter().filter(|p| fits(p)).collect();
    let request = asked["request"].as_str().unwrap_or("").to_string();
    if hits.len() != 1 || request.trim().is_empty() {
        return None;
    }
    let project = hits[0].clone();
    Some(match (asked["change"] == true, work_on(&Cfg::load())) {
        (false, _) => Plan::Start { project, request, line: None },
        (true, true) => Plan::Work { project, request, line: None },
        (true, false) => Plan::LookOnly { name: project.name, line: None },
    })
}

/// Is "shop or shop admin?" waiting for its answer? The standby then lets an utterance
/// without the name through, as that answer and nothing else. A question nobody answered
/// in time is forgotten here, with the request it holds.
pub fn awaiting() -> bool {
    if new_project::asking() {
        return true;
    }
    let path = state_dir().join("jobs.ask");
    let Ok(at) = fs::metadata(&path).and_then(|m| m.modified()) else { return false };
    let fresh = at.elapsed().is_ok_and(|e| e < ASK_FOR);
    if !fresh {
        let _ = fs::remove_file(&path);
    }
    fresh
}

// ───────────────────────── acting on it ─────────────────────────

/// Do what the plan says, and return the line to say back at once. The words are kept in
/// the record of the session that heard them, or, heard by the standby, of the job.
pub fn act(cfg: &Cfg, plan: &Plan, lang: Option<&str>, me: Option<&Session>, said: &str) -> String {
    let (line, how) = match plan {
        Plan::Start { project, request, line } => return start(cfg, project, request, line.as_deref(), lang, me, said),
        Plan::Work { project, request, line } => return work::start(cfg, project, request, line.as_deref(), lang, me, said, work::Fresh::No),
        Plan::New { draft, line } => return new_project::create(cfg, draft.clone(), line.as_deref(), lang, me, said),
        Plan::Doubt(draft) => {
            let rest = addressed(said, &cfg.list("wake_words")).unwrap_or_else(|| said.to_string());
            return new_project::doubt(cfg, draft, said, &rest, lang, me);
        }
        Plan::Answer(asked, words) => return new_project::answer(cfg, asked, words, lang, me, said),
        // The callers send a released sentence on themselves (listen.rs, standby.rs).
        Plan::Release { .. } => return String::new(),
        Plan::Open(job) => work::open(cfg, job, lang),
        Plan::Stop(job) => work::stop(cfg, job, lang),
        Plan::LookOnly { name, line } => {
            (line.clone().unwrap_or_else(|| t(lang, Msg::JobLookOnly).replace("{}", &capital(name))), "it asks for a change: only looking is possible")
        }
        Plan::Unknown { name, line } => (line.clone().unwrap_or_else(|| t(lang, Msg::JobUnknown).replace("{}", name)), "no project by that name"),
        Plan::Which { projects, request, change } => {
            let asked = json!({ "at": now_ms(), "cwds": projects.iter().map(|p| p.cwd.clone()).collect::<Vec<_>>(), "request": request, "change": change });
            if let Ok(mut f) = crate::os::private_file(&state_dir().join("jobs.ask"), false) {
                let _ = f.write_all(asked.to_string().as_bytes());
            }
            let line = t(lang, Msg::JobWhich).replacen("{}", &capital(&projects[0].name), 1).replacen("{}", &projects[1].name, 1);
            (line, "two projects answer to the name: asked which")
        }
    };
    if let Some(st) = me {
        record::user(st, cfg, "spoken", said, record::route::JOB);
        record::parley(st, cfg, "job", &line);
    }
    log(&format!("a request for a project nobody has open: {how}"));
    line
}

/// The words heard and the line said back, in the record of the session that heard them.
pub fn keep(cfg: &Cfg, me: Option<&Session>, said: &str, line: &str) {
    if let Some(st) = me {
        record::user(st, cfg, "spoken", said, record::route::JOB);
        record::parley(st, cfg, "job", line);
    }
}

fn start(cfg: &Cfg, project: &Project, request: &str, line: Option<&str>, lang: Option<&str>, me: Option<&Session>, said: &str) -> String {
    let name = capital(&project.name);
    let refused = if !project.trusted && !project.made {
        Some((t(lang, Msg::JobUntrusted).replace("{}", &name), "the folder is not trusted in Claude Code"))
    } else {
        running().map(|busy| (t(lang, Msg::JobBusy).replace("{}", &capital(&busy.name)), "one is still running"))
    };
    if let Some((line, why)) = refused {
        if let Some(st) = me {
            record::user(st, cfg, "spoken", said, record::route::JOB);
            record::parley(st, cfg, "job", &line);
        }
        log(&format!("a question job was not started: {why}"));
        return line;
    }
    let id = format!("job-{:012x}{:04x}", now_ms(), text::fnv(&format!("{}{}", project.cwd, std::process::id())) & 0xffff);
    let rec = me.map(|s| s.sid.clone()).unwrap_or_else(|| id.clone());
    let job =
        json!({ "id": id, "kind": "question", "name": project.name, "cwd": project.cwd, "started": now_ms(), "state": "working", "lang": lang, "record": rec });
    save(&id, &job);
    let line = line.map(str::to_string).unwrap_or_else(|| t(lang, Msg::JobOn).replace("{}", &name));
    if let Some(st) = Session::new(&rec) {
        record::user(&st, cfg, "spoken", said, record::route::JOB);
        record::parley(&st, cfg, "job started", &format!("{}: {}", project.name, project.cwd));
        record::parley(&st, cfg, "receipt", &line);
    }
    // The request goes in on stdin, never on a command line.
    live::detach("job", &json!({ "id": id, "request": request }), |_| {});
    log(&format!("a question job was started ({id}): read-only, in a project nobody has open"));
    line
}

pub fn path_of(id: &str) -> PathBuf {
    state_dir().join(format!("{id}.job"))
}

pub fn save(id: &str, job: &Value) {
    if let Ok(mut f) = crate::os::private_file(&path_of(id), false) {
        let _ = f.write_all(job.to_string().as_bytes());
    }
}

// ───────────────────────── the jobs, as the fleet sees them ─────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    /// A work job (work.rs) rather than a question.
    pub work: bool,
    pub name: String,
    pub cwd: String,
    pub started: u64,
    /// A question: "working", "done" or "failed". A work job: "starting", "working",
    /// "waiting" (for the user), "done", "stopped", "ended" (gone without parley) or "failed".
    pub state: String,
    /// What it found or did, as said.
    pub line: String,
    pub heard: bool,
    /// A work job's session, once known: Claude Code's short id and its session id.
    pub short: String,
    pub session: String,
    /// The process that runs or watches it is still there.
    pub watched: bool,
}

/// One job's record, as it is on disk. None for one that cannot be read.
fn read_job(path: &Path) -> Option<(Job, Value)> {
    let v: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let started = v["started"].as_u64().unwrap_or(0);
    let written = fs::metadata(path).and_then(|m| m.modified()).unwrap_or_else(|_| std::time::SystemTime::now());
    let watched = v["pid"].as_u64().is_some_and(|pid| crate::os::alive_since(pid as u32, written));
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let job = Job {
        id: s("id"),
        work: v["kind"] == "work",
        name: s("name"),
        cwd: s("cwd"),
        started,
        state: v["state"].as_str().unwrap_or("failed").to_string(),
        line: s("line"),
        heard: v["heard"] == true,
        short: s("short"),
        session: s("session"),
        watched,
    };
    Some((job, v))
}

fn job_files() -> Vec<PathBuf> {
    let Ok(dir) = fs::read_dir(state_dir()) else { return Vec::new() };
    dir.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".job")).collect()
}

/// Every job of the last day. A question whose process is gone without an answer failed,
/// and so did a work job that never got as far as a session; one older than a day is
/// forgotten. A work job whose watcher is gone keeps its state, and work.rs asks Claude
/// Code's own list for the rest.
pub fn list() -> Vec<Job> {
    let mut all: Vec<Job> = job_files()
        .into_iter()
        .filter_map(|path| {
            let (mut job, v) = read_job(&path)?;
            if now_ms().saturating_sub(v["finished"].as_u64().unwrap_or(job.started)) > KEEP_MS {
                let _ = fs::remove_file(&path);
                return None;
            }
            let gone = !job.watched && (v["pid"].is_u64() || now_ms().saturating_sub(job.started) > 30_000);
            let at_work = if job.work { job.short.is_empty() && matches!(job.state.as_str(), "starting" | "working") } else { job.state == "working" };
            if at_work && gone {
                job.state = "failed".to_string();
            }
            Some(job)
        })
        .collect();
    all.sort_by_key(|j| j.started);
    all
}

/// The question still at work, if one is.
pub fn running() -> Option<Job> {
    list().into_iter().find(|j| !j.work && j.state == "working")
}

/// The sessions of work jobs, by Claude Code's short id and by session id: the fleet says
/// them as jobs, and never takes one for the session in front (fleet.rs). Read only.
pub fn work_sessions() -> Vec<String> {
    let mut ids = Vec::new();
    for (job, _) in job_files().iter().filter_map(|p| read_job(p)).filter(|(j, _)| j.work) {
        ids.extend([job.short, job.session].into_iter().filter(|s| !s.is_empty()));
    }
    ids
}

/// Is `sid` the session of a work job that began a moment ago, or could it be one that has
/// no id on file yet? Its first prompt is parley's, not the user's (fleet.rs, `asked`).
pub fn just_started_work(sid: &str) -> bool {
    job_files()
        .iter()
        .filter_map(|p| read_job(p))
        .any(|(j, _)| j.work && now_ms().saturating_sub(j.started) < 90_000 && (j.short.is_empty() || is_work(sid, &[j.short.clone(), j.session.clone()])))
}

/// Is `sid` one of those?
pub fn is_work(sid: &str, work: &[String]) -> bool {
    !sid.is_empty() && work.iter().any(|w| sid == w || (w.len() >= 6 && sid.starts_with(w.as_str())))
}

/// Per language: looking into it, found, could not answer. `{n}` the project, `{t}` how
/// long (fleet.rs, `ago`), `{w}` what it found.
const SAYS: [[&str; 3]; 5] = [
    ["{n} is looking into your question{t}.", "{n} found: {w}", "{n} couldn't find an answer."],
    ["{n} kollar på din fråga{t}.", "{n} hittade: {w}", "{n} hittade inget svar."],
    ["{n} sucht{t} nach einer Antwort.", "{n} hat eine Antwort: {w}", "{n} hat keine Antwort gefunden."],
    ["{n} cherche la réponse{t}.", "{n} a trouvé : {w}", "{n} n'a pas trouvé de réponse."],
    ["{n} está buscando la respuesta{t}.", "{n} encontró: {w}", "{n} no encontró una respuesta."],
];

/// The lines about jobs for a question about the sessions: what is at work for "what's
/// running?", an answer not heard yet for "what needs me?", every answer for "what finished?".
pub fn lines(ask: Ask, lang: Option<&str>) -> Vec<String> {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    let all = work::current(&Cfg::load(), list());
    all.iter()
        .filter_map(|j| {
            if j.work {
                return work::line(j, ask, lang);
            }
            let which = match (j.state.as_str(), ask) {
                ("working", Ask::Running) => 0,
                ("done", Ask::Done) => 1,
                ("done", Ask::Needs | Ask::Running) if !j.heard => 1,
                ("failed", Ask::Done | Ask::Running) => 2,
                _ => return None,
            };
            let ago = if which == 0 { fleet::ago(lang, now_ms().saturating_sub(j.started)) } else { String::new() };
            Some(SAYS[i][which].replace("{n}", &capital(&j.name)).replace("{t}", &ago).replace("{w}", &j.line))
        })
        .collect()
}

/// The same, as material for the lane to word (fleet.rs, `facts`).
pub fn facts() -> String {
    work::current(&Cfg::load(), list())
        .iter()
        .map(|j| {
            if j.work {
                return work::fact(j);
            }
            let state = match j.state.as_str() {
                "working" => format!("looking into a question for the user, read-only, for {} min", now_ms().saturating_sub(j.started) / 60_000),
                "done" if !j.heard => format!("answered, not heard yet: {}", j.line),
                "done" => format!("answered: {}", j.line),
                _ => "could not find an answer".to_string(),
            };
            format!("<job name=\"{}\">{state}</job>\n", j.name)
        })
        .collect()
}

// ───────────────────────── the job itself ─────────────────────────

/// Appended to Claude Code's own system prompt for a job: what it is for, and the line
/// parley reads aloud. Parley's own text, never the user's words.
fn rule(lang: Option<&str>) -> String {
    format!(
        "You were started by voice, from a hands-free voice mode, to look into one question in this project for a user who is listening and not \
         watching a screen. You can only read and search the files here: you cannot run commands, change anything or ask the user anything. Find \
         the answer in the files and give it. If answering it fully would need a command run or something changed, say what you found, what you \
         would do, and that it needs a session of its own. End your final message with one line that starts with 🔊 and gives the answer in one \
         or two short spoken sentences in {}: plain speech, no paths, code or markdown.",
        text::lang_name(lang)
    )
}

/// What a job wrote: its final message, and the id of the headless session that wrote it.
struct Answer {
    text: String,
    session: String,
}

/// Run one job: a headless `claude` in `cwd` that can only read (see the top of this file),
/// with the request on stdin. Its session is kept by Claude Code like any other, so the
/// whole of it can be opened later. None of it ever reaches the log.
fn ask(cfg: &Cfg, cwd: &str, request: &str, lang: Option<&str>, patience: Duration) -> Result<Answer, String> {
    let exe = engines::which(cfg.get("claude_cmd")).ok_or("the claude command was not found")?;
    let mut cmd = Command::new(&exe);
    cmd.args(["-p", "--restricted", "--permission-mode", "dontAsk", "--permission-prompts", "none", "--tools", TOOLS, "--disallowedTools", REFUSED]);
    cmd.args(["--strict-mcp-config", "--disable-slash-commands"]);
    let model = cfg.get("job_model").trim();
    if !model.is_empty() {
        cmd.args(["--model", model]);
    }
    cmd.args(crate::os::append_prompt_args(&exe, &rule(lang))).args(["--output-format", "stream-json", "--verbose"]);
    for var in side::SESSION_ENV {
        cmd.env_remove(var);
    }
    crate::os::own_group(&mut cmd);
    let mut child = cmd.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("claude: {e}"))?;
    let _group = crate::os::group(&child); // with whatever it starts, ended below
    if let Some(mut stdin) = child.stdin.take() {
        let request = format!("{}\n", request.trim());
        std::thread::spawn(move || drop(stdin.write_all(request.as_bytes())));
    }
    let out = child.stdout.take().ok_or("no pipe")?;
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
    let deadline = Instant::now() + patience;
    let mut session = String::new();
    let outcome = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || crate::stopping() {
            break Err(format!("no answer within {} s", patience.as_secs()));
        }
        match rx.recv_timeout(left.min(Duration::from_millis(200))) {
            Ok(line) => {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(id) = v["session_id"].as_str() {
                    session = id.to_string();
                }
                if v["type"] != "result" {
                    continue;
                }
                let good = v["subtype"] == "success" && v["is_error"] != true;
                break v["result"]
                    .as_str()
                    .filter(|_| good)
                    .map(str::to_string)
                    .ok_or_else(|| format!("claude ended with {}", v["subtype"].as_str().unwrap_or("an error")));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err("claude exited without an answer".to_string()),
        }
    };
    crate::os::end_group(&mut child);
    let _ = child.wait();
    outcome.map(|text| Answer { text, session })
}

/// Entry point for `parley job`: run one job, keep and say what it found, then leave.
pub fn run() -> i32 {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    let Ok(brief) = serde_json::from_str::<Value>(&input) else { return 0 };
    let Some(id) = brief["id"].as_str().and_then(Session::new).map(|s| s.sid) else { return 0 };
    let Some(mut job) = fs::read_to_string(path_of(&id)).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return 0 };
    let cfg = Cfg::load();
    let minutes = cfg.num("job_minutes", 0.05, 120.0);
    crate::os::watchdog(Duration::from_secs_f64(minutes * 60.0) + hooks::VOICE_WAIT * 6); // whatever else happens, this process ends
    job["pid"] = json!(std::process::id());
    save(&id, &job);
    let lang = job["lang"].as_str().and_then(text::lang2);
    let (cwd, name) = (job["cwd"].as_str().unwrap_or("").to_string(), job["name"].as_str().unwrap_or("").to_string());
    let request = brief["request"].as_str().unwrap_or("").trim().to_string();
    let began = Instant::now();
    let outcome = if request.is_empty() || !Path::new(&cwd).is_dir() {
        Err("nothing to ask, or no folder to ask in".to_string())
    } else {
        ask(&cfg, &cwd, &request, lang, Duration::from_secs_f64(minutes * 60.0))
    };
    let found = outcome.as_ref().ok().map(|a| text::spoken(&a.text, 320, "").trim().to_string()).filter(|l| l.chars().any(char::is_alphabetic));
    let said = match &found {
        Some(line) => format!("{}: {line}", capital(&name)),
        None => t(lang, Msg::JobFailed).replace("{}", &capital(&name)),
    };
    job["state"] = json!(if found.is_some() { "done" } else { "failed" });
    job["finished"] = json!(now_ms());
    job["line"] = json!(found.clone().unwrap_or_default());
    if let Ok(a) = &outcome {
        job["session"] = json!(a.session);
    }
    save(&id, &job);
    let rec = job["record"].as_str().and_then(Session::new);
    if let Some(st) = &rec {
        match &outcome {
            Ok(a) if found.is_some() => record::job_answer(st, &cfg, &a.text, std::slice::from_ref(&said), &cwd, &a.session),
            _ => record::parley(st, &cfg, "job", &said),
        }
    }
    // That it ended and how fast, never the words, the project or the answer.
    match &outcome {
        Ok(_) if found.is_some() => log(&format!("question job {id} answered in {} ms", began.elapsed().as_millis())),
        Ok(_) => log(&format!("question job {id} ended with nothing to say, after {} ms", began.elapsed().as_millis())),
        Err(e) => log(&format!("question job {id} found no answer: {e}")),
    }
    // A session that heard it is the one whose voice says it; the standby's has none.
    let hearer = rec.filter(|st| st.sid != id);
    let heard = say_when_quiet(&cfg, &said, lang, hearer.as_ref());
    if heard {
        job["heard"] = json!(true);
        save(&id, &job);
    }
    log(&format!("question job {id}: its answer was {}", if heard { "said" } else { "kept for \"what needs me?\"" }));
    0
}

/// No voice is speaking or has just spoken, and the user is not talking: a gap between two
/// lines of a reply is not a moment to start a line of another project's.
pub fn quiet() -> bool {
    if hooks::user_talking() {
        return false;
    }
    let Ok(dir) = fs::read_dir(state_dir()) else { return true };
    !dir.flatten().any(|e| {
        e.file_name().to_string_lossy().ends_with(".spoke")
            && e.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age < Duration::from_millis(1500)))
    })
}

/// Is anybody listening? Some session has voice mode on or asleep, and the one that heard
/// the question was not muted since.
fn audience(hearer: Option<&Session>) -> bool {
    !hearer.is_some_and(crate::surface::muted) && fleet::members().iter().any(|m| m.voice != Voice::Off)
}

/// Say the answer once, when the voice is free and the moment is quiet: one voice at a
/// time, never into a reply being read or over the user. Ten minutes at most; after that,
/// or with nobody listening, it waits for "what needs me?".
pub fn say_when_quiet(cfg: &Cfg, line: &str, lang: Option<&str>, hearer: Option<&Session>) -> bool {
    let until = Instant::now() + hooks::VOICE_WAIT * 5;
    loop {
        if crate::stopping() || Instant::now() > until || !audience(hearer) {
            return false;
        }
        if quiet() {
            if let Some(_voice) = Lock::try_take(VOICE) {
                if quiet() {
                    hearer.inspect(|st| st.voiced());
                    let (mut spk, began) = (None, Instant::now());
                    let spoke = engines::speak(cfg, &mut spk, line, lang, &mut || crate::stopping() || began.elapsed() > Duration::from_secs(60));
                    hearer.inspect(|st| st.voiced());
                    return spoke != Spoke::Failed;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("parley-jobs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn list_of(dir: &Path, entries: &[(&str, bool, u64)]) -> String {
        let map: serde_json::Map<String, Value> = entries
            .iter()
            .map(|(rel, trust, last)| {
                (
                    if rel.is_empty() { dir.display().to_string() } else { dir.join(rel).display().to_string() },
                    json!({ "hasTrustDialogAccepted": trust, "lastStartTime": last, "allowedTools": [] }),
                )
            })
            .collect();
        json!({ "numStartups": 3, "projects": map }).to_string()
    }

    #[test]
    fn projects_come_from_claude_codes_own_list_with_its_trust_and_names_that_tell_them_apart() {
        let dir = world("list");
        for d in [
            "work/webshop-frontend",
            "lab/parley",
            "personal/parley/.git",
            "repo/.git",
            "repo/sub",
            "plain/inside",
            "gone-later",
            "x/.claude/worktrees/agent-1",
        ] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let json = list_of(
            &dir,
            &[
                ("work/webshop-frontend", true, 30),
                ("lab/parley", true, 20),
                ("personal/parley", false, 10),
                ("repo/sub", false, 5),
                ("", true, 1),
                ("plain/inside", false, 2),
                ("missing", true, 40),
                ("x/.claude/worktrees/agent-1", true, 50),
            ],
        );
        fs::remove_dir_all(dir.join("gone-later")).unwrap();
        let all = parse_projects(&json);
        let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        let found = |n: &str| all.iter().find(|p| p.name == n).unwrap().clone();
        assert!(names.starts_with(&["webshop frontend", "lab parley", "personal parley"]), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("missing") || n.contains("agent")), "folders that are gone, and worktrees, are left out: {names:?}");
        assert!(found("webshop frontend").trusted && found("lab parley").trusted);
        assert!(!found("personal parley").trusted, "a repository whose own trust prompt was never accepted");
        assert!(!found("sub").trusted, "inside a repository, trust above the repository's root does not count");
        assert!(found("inside").trusted, "outside a repository, a trusted folder above it counts");
        assert!(parse_projects("not json").is_empty() && parse_projects("{}").is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    fn project(name: &str, bare: &str) -> Project {
        Project { cwd: format!("/p/{}", name.replace(' ', "/")), name: name.to_string(), bare: bare.to_string(), trusted: true, made: false, last: 0 }
    }

    #[test]
    fn a_lead_a_name_and_the_word_project_or_repo_find_the_project_or_a_name_nobody_knows() {
        let wake = vec!["claude".to_string()];
        let all = vec![
            project("webshop frontend", "webshop frontend"),
            project("lab parley", "parley"),
            project("personal parley", "parley"),
            project("shop", "shop"),
            project("docs", "docs"),
            project("guest", "guest"),
        ];
        let read = |s: &str| {
            by_rules(s, &wake, &all).map(|(f, rest)| match f {
                Found::Projects(hits) => (hits.iter().map(|i| all[*i].name.clone()).collect::<Vec<_>>().join("+"), rest),
                Found::Unknown(name) => (format!("unknown {name}"), rest),
            })
        };
        assert_eq!(
            read("Claude, in the shop repo, check why the tests failed and tell me."),
            Some(("shop".into(), "check why the tests failed and tell me.".into()))
        );
        assert_eq!(
            read("over in the webshop frontend project, what's left on the auth branch"),
            Some(("webshop frontend".into(), "what's left on the auth branch".into()))
        );
        assert_eq!(read("in the shopp repo, does it still use Stripe?"), Some(("shop".into(), "does it still use Stripe?".into())), "one letter off");
        assert_eq!(
            read("in the parley repo, what does the README say"),
            Some(("lab parley+personal parley".into(), "what does the README say".into())),
            "two answer to it"
        );
        assert_eq!(read("in the lab parley project, what does the README say"), Some(("lab parley".into(), "what does the README say".into())));
        assert_eq!(read("i receptprojektet, vilken databas används"), None, "one word: the lane's to read");
        assert_eq!(read("in the recipes repo, what database does it use"), Some(("unknown recipes".into(), "what database does it use".into())));
        // Without the word, a place is the open project's, even when a project nobody has open
        // has that name.
        for none in [
            "in this project, what does the README say",
            "in the src folder, rename the helper",
            "run the tests in shop",
            "shop, run the tests",
            "in shop, does it still use Stripe?",
            "Claude, in the docs, fix the typo",
            "Claude, I guess the tests are flaky",
            "in production, the cache is cold",
            "over in the webshop frontend, what's left on the auth branch",
        ] {
            assert_eq!(read(none), None, "{none}");
        }
        // Nothing is read, by rule or by the lane, without the word.
        for asked in ["what about the recipes project", "i receptprojektet, vad är kvar", "in the shop repo, why did CI fail", "im Rezepte-Projekt, was fehlt"]
        {
            assert!(says_project(&fold(asked)), "{asked}");
        }
        for not in
            ["run the tests again please", "Claude, fix the frontend tests", "i webshoppen, vad är kvar", "in the docs, fix the typo", "the reporter is down"]
        {
            assert!(!says_project(&fold(not)), "{not}");
        }
    }

    #[test]
    fn a_project_the_lane_picks_must_be_named_and_a_name_nobody_knows_is_never_an_open_one() {
        let said = |s: &str| fold(s);
        assert!(named_in(&said("i webbshoppen projektet, vad är kvar"), "webshop frontend"), "with an ending and a letter off");
        assert!(named_in(&said("in the lab parley repo"), "lab parley"));
        assert!(named_in(&said("in the shopp repo"), "shop"));
        assert!(!named_in(&said("update the project readme"), "webshop frontend"));
        assert!(!named_in(&said("commit and push the repo"), "lab parley"));
        assert!(an_open_name("payments", &["payments service"]), "an open session's name");
        assert!(!an_open_name("recipes", &["payments service", "shop"]));
    }

    #[test]
    fn one_folder_is_the_same_folder_in_every_form_it_is_written_in() {
        assert!(same_dir("/p/shop/", "/p/shop") && !same_dir("/p/shop", "/p/shop2") && !same_dir("", ""));
        if cfg!(windows) {
            // Claude Code's list, a hook's cwd and `canonicalize` (tests/new_project.rs on CI).
            assert!(same_dir(r"\\?\C:\Users\sam\Projects\shop", r"C:\Users\sam\Projects\shop"));
            assert!(same_dir("C:/Users/sam/Projects/shop", r"c:\users\sam\projects\shop\"));
            assert!(!same_dir(r"\\?\UNC\server\share\shop", r"\\server\share\shop"), "a network path is left as it is");
        } else {
            assert!(!same_dir("/p/Shop", "/p/shop"), "case counts where the file system may say so");
        }
    }

    #[test]
    fn by_rule_a_request_that_opens_with_a_verb_of_change_is_work_and_anything_else_a_question() {
        for work in [
            "add a dark mode toggle",
            "please fix the lint errors and push",
            "can you set up a small web app",
            "kan du lägga till en README",
            "fixa stavfelen",
            "bitte erstelle eine Seite",
            "ajoute un test",
            "crea una página",
        ] {
            assert!(asks_change(work), "{work}");
        }
        for question in
            ["check why the tests failed and tell me", "why does login fail", "what's left on the auth branch", "vad står det i readme", "is it fixed?"]
        {
            assert!(!asks_change(question), "{question}");
        }
    }
}
