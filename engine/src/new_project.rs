//! New projects by voice: "Claude, start a new project called recipes and set up a small web
//! app", or, said the way people talk, "I want us to create a new project, it should be my
//! presentation for tomorrow, can you set that up?". jobs.rs reads the sentence; this file
//! holds the short conversation that follows, and work.rs starts the work.
//!
//! Each question waits 40 s for its answer (`ANSWER_FOR`), and one that could not be read
//! is asked again, twice at most, with the request kept; "a new project?" waits 20 s, as "shop or
//! shop admin?" does: what it needs to carry on is kept in `work.ask` in the state directory
//! and deleted with the next thing heard. "Never mind" drops the whole request.
//!
//!   No name: "What shall I call it? Presentation?", offering a name taken from the sentence,
//!     so that a yes is enough.
//!   No `projects_dir`: "Where do you keep your projects?" The answer ("in Documents,
//!     Projects") is looked for among the folders that are there under the home folder, three
//!     levels deep at most, never in hidden or system folders, a letter or two off allowed.
//!     One folder that fits is said back ("Shall I save Documents, Projects as your projects
//!     folder?"), and only a yes writes `projects_dir` to the config file. No folder, two that
//!     fit equally, or anything but a yes: nothing is saved, and parley says it can be set by
//!     hand. The folder itself is never made from speech.
//!   Where inside: "Where in Projects should recipes go: personal, lab, clients, or right at
//!     the top?" The folders at the top of `projects_dir` that are not projects themselves
//!     (no `.git`), five at most, the one chosen last time first. Not asked when the sentence
//!     says where ("... called recipes in personal") or when there is no such folder. The
//!     answer is one of them, the top, or "a new folder called talks", which is made first.
//!     Anything else is asked again: a "yes" or an "I don't know" never becomes a folder.
//!
//! A name that is a folder there already, at the top of `projects_dir` or one level down, is
//! that project and not a new one, with the usual rule on trust (work.rs): a folder parley
//! did not make needs Claude Code's trust. Only the same name is that folder: "client B" is
//! never `client-a`. Everything parley makes is a plain name (letters, digits, dashes) made
//! with `create_dir`, so nothing is overwritten, at most two levels down
//! (`projects_dir/group/project`), never inside another project (a folder with `.git`, or
//! one parley made), and checked once made to be inside the canonical `projects_dir`, so a
//! link cannot lead out of it. A folder parley made is known by its path and by what tells
//! it from a folder made later in its place (`os::folder_id`): one put there since needs
//! Claude Code's trust like any other.

use crate::cfg::{log, state_dir, Cfg, LANGS};
use crate::hooks::Session;
use crate::jobs::{self, keep, Plan, Project};
use crate::record::now_ms;
use crate::route::{self, addressed, after_words, distance, Reply};
use crate::standby::capital;
use crate::text::{self, fold, word_count};
use crate::work::{self, Fresh};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

// ───────────────────────── what parley says ─────────────────────────

const ASK_NAME: usize = 0;
const ASK_NAME_AS: usize = 1;
const ASK_ROOT: usize = 2;
const CONFIRM: usize = 3;
const NOT_FOUND: usize = 4;
const TWO_FIT: usize = 5;
const NOT_SAVED: usize = 6;
const SAVED: usize = 7;
const WHERE: usize = 8;
const WHERE_TOP_FIRST: usize = 9;
const OUTSIDE: usize = 10;
const CANCELLED: usize = 11;
const NOT_CAUGHT: usize = 12;
const TWO_FOLDERS: usize = 13;
const IN_PROJECT: usize = 14;

/// Per language. `{n}` the project, `{p}` a folder under the home folder, `{r}` the projects
/// folder, `{l}` the folders to choose from.
const SAYS: [[&str; 15]; 5] = [
    [
        "What shall I call it?",
        "What shall I call it? {n}?",
        "Where do you keep your projects?",
        "Shall I save {p} as your projects folder?",
        "I couldn't find that folder, so nothing is saved. You can set projects_dir in Parley's config by hand.",
        "That fits more than one folder, so nothing is saved. You can set projects_dir in Parley's config by hand.",
        "Nothing is saved. You can set projects_dir in Parley's config by hand.",
        "Saved.",
        "Where in {r} should {n} go: {l}, or right at the top?",
        "Where in {r} should {n} go: right at the top, or {l}?",
        "That folder leads outside your projects folder, so I left it alone.",
        "Okay, dropped.",
        "I didn't catch that, so I've dropped it.",
        "There is more than one folder called {n} in your projects folder.",
        "{n} is a project of its own, so I won't put a new project inside it.",
    ],
    [
        "Vad ska det heta?",
        "Vad ska det heta? {n}?",
        "Var har du dina projekt?",
        "Ska jag spara {p} som din projektmapp?",
        "Jag hittade inte den mappen, så inget är sparat. Du kan skriva in projects_dir i Parleys inställningar själv.",
        "Det passar fler än en mapp, så inget är sparat. Du kan skriva in projects_dir i Parleys inställningar själv.",
        "Inget är sparat. Du kan skriva in projects_dir i Parleys inställningar själv.",
        "Sparat.",
        "Var i {r} ska {n} ligga: {l}, eller högst upp?",
        "Var i {r} ska {n} ligga: högst upp, eller {l}?",
        "Den mappen leder ut ur din projektmapp, så jag rörde den inte.",
        "Okej, det får vara.",
        "Det uppfattade jag inte, så jag släppte det.",
        "Det finns mer än en mapp som heter {n} i din projektmapp.",
        "{n} är ett eget projekt, så jag lägger inget nytt projekt i det.",
    ],
    [
        "Wie soll es heißen?",
        "Wie soll es heißen? {n}?",
        "Wo liegen deine Projekte?",
        "Soll ich {p} als deinen Projektordner speichern?",
        "Den Ordner habe ich nicht gefunden, also ist nichts gespeichert. Du kannst projects_dir selbst in Parleys Einstellungen eintragen.",
        "Das passt auf mehr als einen Ordner, also ist nichts gespeichert. Du kannst projects_dir selbst in Parleys Einstellungen eintragen.",
        "Nichts ist gespeichert. Du kannst projects_dir selbst in Parleys Einstellungen eintragen.",
        "Gespeichert.",
        "Wohin in {r} soll {n}: {l}, oder ganz oben?",
        "Wohin in {r} soll {n}: ganz oben, oder {l}?",
        "Dieser Ordner führt aus deinem Projektordner hinaus, also habe ich ihn nicht angefasst.",
        "Gut, verworfen.",
        "Das habe ich nicht verstanden, also habe ich es verworfen.",
        "In deinem Projektordner gibt es mehr als einen Ordner {n}.",
        "{n} ist ein eigenes Projekt, also lege ich darin kein neues Projekt an.",
    ],
    [
        "Comment je l'appelle ?",
        "Comment je l'appelle ? {n} ?",
        "Où gardes-tu tes projets ?",
        "J'enregistre {p} comme dossier de projets ?",
        "Je n'ai pas trouvé ce dossier, donc rien n'est enregistré. Tu peux régler projects_dir toi-même dans la configuration de Parley.",
        "Cela correspond à plusieurs dossiers, donc rien n'est enregistré. Tu peux régler projects_dir toi-même dans la configuration de Parley.",
        "Rien n'est enregistré. Tu peux régler projects_dir toi-même dans la configuration de Parley.",
        "Enregistré.",
        "Où dans {r} mettre {n} : {l}, ou tout en haut ?",
        "Où dans {r} mettre {n} : tout en haut, ou {l} ?",
        "Ce dossier mène hors de ton dossier de projets, je n'y ai pas touché.",
        "D'accord, j'abandonne.",
        "Je n'ai pas compris, donc j'abandonne.",
        "Il y a plusieurs dossiers {n} dans ton dossier de projets.",
        "{n} est déjà un projet, donc je n'y crée pas de nouveau projet.",
    ],
    [
        "¿Cómo lo llamo?",
        "¿Cómo lo llamo? ¿{n}?",
        "¿Dónde guardas tus proyectos?",
        "¿Guardo {p} como tu carpeta de proyectos?",
        "No encontré esa carpeta, así que no he guardado nada. Puedes poner projects_dir a mano en la configuración de Parley.",
        "Eso encaja con más de una carpeta, así que no he guardado nada. Puedes poner projects_dir a mano en la configuración de Parley.",
        "No he guardado nada. Puedes poner projects_dir a mano en la configuración de Parley.",
        "Guardado.",
        "¿Dónde en {r} va {n}: {l}, o arriba del todo?",
        "¿Dónde en {r} va {n}: arriba del todo, o {l}?",
        "Esa carpeta lleva fuera de tu carpeta de proyectos, así que no la toqué.",
        "Vale, lo dejo.",
        "No lo entendí, así que lo dejo.",
        "Hay más de una carpeta llamada {n} en tu carpeta de proyectos.",
        "{n} ya es un proyecto, así que no creo un proyecto nuevo dentro.",
    ],
];

fn say(lang: Option<&str>, which: usize) -> String {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    SAYS[i][which].to_string()
}

// ───────────────────────── what is known so far ─────────────────────────

/// What is known about the project asked for. `setup`: the sentence asked for the project
/// and said what it is for, but gave no task: the session sets it up from those words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub name: Option<String>,
    pub place: Option<String>,
    pub request: String,
    pub setup: bool,
    /// The sentence, when it asked for the project to be opened in a terminal ("open it in
    /// my terminal"): an interactive session gets it as its first prompt (open.rs), in place
    /// of a background job.
    pub open: Option<String>,
}

impl Draft {
    fn to_json(&self) -> Value {
        json!({ "name": self.name, "place": self.place, "request": self.request, "setup": self.setup, "open": self.open })
    }

    fn of(v: &Value) -> Draft {
        Draft {
            name: v["name"].as_str().map(str::to_string),
            place: v["place"].as_str().map(str::to_string),
            request: v["request"].as_str().unwrap_or("").to_string(),
            setup: v["setup"] == true,
            open: v["open"].as_str().map(str::to_string),
        }
    }
}

fn ask_path() -> PathBuf {
    state_dir().join("work.ask")
}

/// Ask `step`, keeping what is needed to carry on when the answer comes, and whose question
/// it is: the session whose listener asked (`me`), or nobody's for the standby.
fn ask(step: &str, d: &Draft, lang: Option<&str>, me: Option<&Session>, more: Value) {
    let mut asked = d.to_json();
    asked["step"] = json!(step);
    asked["at"] = json!(now_ms());
    asked["lang"] = json!(lang);
    asked["sid"] = json!(me.map(|s| s.sid.as_str()).unwrap_or(""));
    if let Some(extra) = more.as_object() {
        for (k, v) in extra {
            asked[k] = v.clone();
        }
    }
    if let Ok(mut f) = crate::os::private_file(&ask_path(), false) {
        let _ = f.write_all(asked.to_string().as_bytes());
    }
}

/// How long a question in the flow waits for its answer. Longer than "a new project?": the
/// question itself takes some seconds to say, and where a project goes takes a thought.
const ANSWER_FOR: std::time::Duration = std::time::Duration::from_secs(40);

/// A sentence held for "a new project?" is sent on when its wait is over. Found this long
/// after it was asked (the listener that asked has gone), it is old news: dropped, never sent.
fn held_at_most() -> u64 {
    jobs::ASK_FOR.as_millis() as u64 + 30_000
}

/// May the listener of `caller` take this question's answer: one it asked, or one the
/// standby asked? The standby (`None`) takes only its own: a question a session's listener
/// asked is that listener's, and lapses with it. "Which one?" keeps the same rule (front.rs).
pub fn takes(asked: &Value, caller: Option<&str>) -> bool {
    let owner = asked["sid"].as_str().unwrap_or("");
    owner.is_empty() || caller == Some(owner)
}

/// Is a question about a new project waiting for its answer? A question nobody answered in
/// time is forgotten here, with what it holds (jobs.rs, `awaiting`).
pub fn asking() -> bool {
    let path = ask_path();
    let Ok(at) = fs::metadata(&path).and_then(|m| m.modified()) else { return false };
    // A held sentence is forgotten here only when it is old news: `expired` sends it on.
    let held = fs::read_to_string(&path).is_ok_and(|s| s.contains("\"step\":\"doubt\""));
    let fresh = at.elapsed().is_ok_and(|e| e < if held { jobs::ASK_FOR } else { ANSWER_FOR });
    let stale = at.elapsed().is_ok_and(|e| e.as_millis() as u64 > held_at_most());
    if !fresh && (!held || stale) {
        let _ = fs::remove_file(&path);
    }
    fresh
}

fn asked_now() -> Option<Value> {
    fs::read_to_string(ask_path()).ok().and_then(|s| serde_json::from_str(&s).ok())
}

/// Is a question about a new project open that this session's listener should take the
/// answer to: one it asked, or one the standby asked?
pub fn asked_here(sid: &str) -> bool {
    asked_now().is_some_and(|a| takes(&a, Some(sid)))
}

/// Does this session's listener hold a sentence for "a new project?": it stays until the
/// answer, or until the sentence is sent on.
pub fn held_for(sid: &str) -> bool {
    asked_now().is_some_and(|a| a["step"] == "doubt" && a["sid"] == sid)
}

/// The next thing heard after a question, said in time and short enough to be an answer:
/// the plan that carries it. The question is asked once; whatever follows ends it. `caller`
/// is the session whose listener heard it, or None for the standby: a question another
/// listener asked is left alone. Words that turn out to be no answer are never lost: they
/// go on as they would have (None), or, after a held sentence, along with it
/// (`Release { also: true }`).
pub fn pending(said: &str, wake: &[String], caller: Option<&str>) -> Option<Plan> {
    let path = ask_path();
    let asked: Value = fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok())?;
    if !takes(&asked, caller) {
        return None;
    }
    let _ = fs::remove_file(&path);
    let doubt = asked["step"] == "doubt";
    let wait = if doubt { jobs::ASK_FOR } else { ANSWER_FOR };
    let age = now_ms().saturating_sub(asked["at"].as_u64().unwrap_or(0));
    if age > wait.as_millis() as u64 {
        if doubt && age <= held_at_most() {
            log("a sentence held for \"a new project?\" had no answer in time: it goes on as it was, and so do the words heard now");
            return release(&asked, true);
        }
        log(if doubt {
            "a sentence held for \"a new project?\" was found long after: dropped"
        } else {
            "a question about a new project was not answered in time: dropped"
        });
        return None;
    }
    let words = addressed(said, wake).unwrap_or_else(|| said.to_string());
    let n = word_count(&words);
    if doubt {
        // A no: the sentence held goes on as it was, and the no with it is spent.
        if n == 0 || refused(&words) {
            log("a sentence held for \"a new project?\" goes on as it was");
            return release(&asked, false);
        }
        // Neither a yes nor "never mind": not an answer. The sentence held goes on as it
        // was, and what was just said goes on as well.
        if n > 10 || (!cancelled(&words) && !agreed(&words).0) {
            log("a sentence held for \"a new project?\" goes on as it was, and so do the words heard now");
            return release(&asked, true);
        }
        return Some(Plan::Answer(asked, words));
    }
    // Nothing in it: the question stays open. A long answer is read like a short one: the
    // name or the folder may be somewhere in it, and if not, the question is asked again.
    if n == 0 {
        if let Ok(mut f) = crate::os::private_file(&path, false) {
            let _ = f.write_all(asked.to_string().as_bytes());
        }
        return None;
    }
    if n > 40 {
        log("a question about a new project got no answer, only a long piece of speech: dropped");
        return None;
    }
    Some(Plan::Answer(asked, words))
}

/// The sentence a question held, sent on (`also`: the words heard now go on too).
fn release(asked: &Value, also: bool) -> Option<Plan> {
    let said = asked["said"].as_str().unwrap_or("");
    mark_released(said);
    Some(Plan::Release { said: said.to_string(), rest: asked["rest"].as_str().unwrap_or("").to_string(), also })
}

// ───────────────────────── the projects folder ─────────────────────────

enum Root {
    Unset,
    Missing,
    At(PathBuf),
}

/// `projects_dir`, as it is on disk. Never made: it is the user's own folder.
fn root_of(cfg: &Cfg) -> Root {
    let set = cfg.get("projects_dir").trim();
    if set.is_empty() {
        return Root::Unset;
    }
    let dir = crate::cfg::expand(set);
    match fs::canonicalize(&dir) {
        Ok(p) if dir.is_absolute() && p.is_dir() => Root::At(plain(p)),
        _ => Root::Missing,
    }
}

/// A folder as a process started there sees it: Windows' `canonicalize` gives `\\?\C:\...`.
fn plain(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if cfg!(windows) && !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => p,
    }
}

/// For `parley status`: whether work jobs are on, and where new projects go.
pub fn status(cfg: &Cfg) -> String {
    let on = if !jobs::work_on(cfg) {
        "off (work_jobs = off): a request for work in another project is declined".to_string()
    } else if !cfg.on("jobs") {
        "off: work_jobs is on, but it needs jobs = on".to_string()
    } else {
        "on: a spoken request for work in a project nobody has open starts a background session there".to_string()
    };
    let root = match root_of(cfg) {
        Root::Unset => "projects     projects_dir is not set: parley asks where your projects are the first time".to_string(),
        Root::Missing => format!("projects     projects_dir is {}, which is not there", cfg.get("projects_dir").trim()),
        Root::At(root) => format!("projects     new projects go in {}", root.display()),
    };
    format!("{on}\n{root}")
}

/// `path` as it really is, when that is inside `root`, one to `depth` levels down.
fn inside(root: &Path, path: &Path, depth: usize) -> Option<PathBuf> {
    let real = plain(fs::canonicalize(path).ok()?);
    let levels = real.strip_prefix(root).ok()?.components().count();
    (1..=depth).contains(&levels).then_some(real)
}

/// The folder's name for a spoken name: "My Presentation" is `my-presentation`. Letters
/// and digits only, so it can never name a place elsewhere. None when nothing is left.
pub fn folder_name(name: &str) -> Option<String> {
    let words: Vec<String> =
        fold(name).split(' ').map(|w| w.chars().filter(char::is_ascii_alphanumeric).collect::<String>()).filter(|w| !w.is_empty()).collect();
    let joined: String = words.join("-").chars().take(40).collect();
    let joined = joined.trim_end_matches('-').to_string();
    (!joined.is_empty()).then_some(joined)
}

/// The folders in `dir` that are not hidden, most recently changed first. A link counts as
/// the folder it leads to; where that is, is checked before anything is made in it.
fn folders(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(read) = fs::read_dir(dir) else { return Vec::new() };
    let mut all: Vec<(String, PathBuf, std::time::SystemTime)> = read
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let path = e.path();
            (!name.starts_with('.') && path.is_dir())
                .then(|| (name, path.clone(), fs::metadata(&path).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH)))
        })
        .collect();
    all.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    all.into_iter().map(|(n, p, _)| (n, p)).collect()
}

/// Does a folder's name fit a spoken name: the same, or a letter off in a longer one?
fn fits(said: &str, folder: &str) -> bool {
    let key = |s: &str| fold(s).chars().filter(char::is_ascii_alphanumeric).collect::<String>();
    let (a, b) = (key(said), key(folder));
    let d = distance(&a, &b);
    !a.is_empty() && (d == 0 || (d == 1 && b.chars().count() >= 5))
}

/// The list of folders parley made, in the state directory: one per line, its path, a tab,
/// and what tells it from a folder made later in its place (`os::folder_id`).
fn made_list() -> PathBuf {
    state_dir().join("jobs.made")
}

/// The paths in that list.
fn made_list_read() -> Vec<PathBuf> {
    fs::read_to_string(made_list()).unwrap_or_default().lines().map(|l| PathBuf::from(l.split('\t').next().unwrap_or("").trim())).collect()
}

/// The folders parley made that are still there, the same folders and not others put in
/// their place, inside today's `projects_dir`: work may start in them without Claude Code's
/// trust (jobs.rs, `projects`). A line with no id, or one that no longer fits, is not made.
pub fn made(cfg: &Cfg) -> Vec<PathBuf> {
    let Root::At(root) = root_of(cfg) else { return Vec::new() };
    let listed = fs::read_to_string(made_list()).unwrap_or_default();
    listed
        .lines()
        .filter_map(|l| {
            let (path, id) = l.trim_end().rsplit_once('\t')?;
            let real = inside(&root, Path::new(path), 2)?;
            (real == Path::new(path) && crate::os::folder_id(&real).as_deref() == Some(id)).then_some(real)
        })
        .collect()
}

/// A folder that is a project itself, and so no place to put another: one with a repository
/// in it, or one parley made.
fn is_project(path: &Path, made: &[PathBuf]) -> bool {
    path.join(".git").exists() || made.iter().any(|m| m == path)
}

/// Is a folder on disk the folder a spoken name makes: the same plain name ("Client B" is
/// `client-b`, never `client-a`)?
fn same_name(said: &str, folder: &str) -> bool {
    folder_name(said).is_some_and(|f| folder_name(folder).as_deref() == Some(f.as_str()))
}

/// Where a project goes inside `projects_dir`.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    Top,
    /// A folder at the top, by its spoken name: one that is there, or one to make.
    Group(String),
}

/// The top of the projects folder, as the small model is offered it beside the folders.
const TOP_OPTION: &str = "right at the top";
const TOP: &[&str] = &["top", "root", "toppen", "overst", "hogst", "oben", "haut", "racine", "arriba", "raiz"];
/// Words around a place's name that are not the name.
const PLACE_FILLER: &[&str] = &[
    "in", "into", "inside", "under", "at", "the", "my", "a", "an", "folder", "put", "it", "there", "please", "new", "called", "named", "i", "inuti", "mappen",
    "mapp", "min", "en", "ny", "som", "heter", "lagg", "det", "den", "im", "ins", "ordner", "der", "die", "das", "dem", "neuen", "neuer", "namens", "leg",
    "es", "dans", "le", "la", "dossier", "un", "nouveau", "appele", "mets", "el", "carpeta", "nueva", "llamada", "ponlo", "del", "de", "snalla", "bitte",
    "por", "favor",
];

/// "Where in Projects should recipes go: personal, lab, or right at the top?"
fn where_line(root: &Path, name: &str, choices: &[String], lang: Option<&str>) -> String {
    let top_first = last_place().is_some_and(|l| l.is_empty());
    let listed = choices.iter().map(|c| crate::fleet::short_name(c)).collect::<Vec<_>>().join(", ");
    say(lang, if top_first { WHERE_TOP_FIRST } else { WHERE })
        .replace("{r}", &capital(&crate::fleet::short_name(&root.display().to_string())))
        .replace("{n}", name)
        .replace("{l}", &listed)
}

/// How often a question is asked again after an answer parley could not read, before the
/// request is let go. A miss is the recogniser's or parley's, and never a reason to drop
/// what the user asked for at once.
const TRIES: u64 = 2;

/// A folder at the top of `projects_dir` that the answer names, however the sentence is put
/// ("let's put it inside of Side Work" for `side-work`): its name in one to three of the words
/// in a row, spaces and dashes aside. The longest name wins.
fn named_group(root: &Path, said: &str) -> Option<String> {
    let folded = fold(said);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    let made = made_list_read();
    let mut found: Option<String> = None;
    // Not a project: a folder with a repository in it, or one parley made, is not a place to put another.
    for (name, _) in folders(root).into_iter().filter(|(_, p)| !is_project(p, &made)) {
        let said_so = (1..=3).any(|n| words.windows(n).any(|w| fits(&w.join(" "), &name)));
        if said_so && found.as_ref().is_none_or(|f| name.len() > f.len()) {
            found = Some(name);
        }
    }
    found
}

/// The place an answer names: the top, or a folder by its name (one to three words).
fn place_of(said: &str) -> Option<Place> {
    let folded = fold(said);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    if words.len() <= 6 && words.iter().any(|w| TOP.contains(w)) {
        return Some(Place::Top);
    }
    let rest: Vec<&str> = words.into_iter().filter(|w| !PLACE_FILLER.contains(w)).collect();
    (!rest.is_empty() && rest.len() <= 3).then(|| Place::Group(rest.join(" ")))
}

/// Words that say a folder is to be made for the project, in an answer to "where".
const NEW_FOLDER: &[&str] = &["new folder", "ny mapp", "neuen ordner", "neuer ordner", "neuem ordner", "nouveau dossier", "carpeta nueva", "nueva carpeta"];

/// "A new folder called talks", "en ny mapp som heter föredrag": the name of a folder to make,
/// one to three words after the words that ask for it. Only so is an answer to "where" made
/// into a new folder; a "yes" or an "I don't know" is not.
fn new_group(said: &str) -> Option<String> {
    let folded = fold(said);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    let from = (0..words.len()).find_map(|i| NEW_FOLDER.iter().find_map(|p| jobs::opens(&words[i..], p)).map(|n| i + n))?;
    let rest: Vec<&str> = words[from..].iter().copied().filter(|w| !PLACE_FILLER.contains(w)).collect();
    (!rest.is_empty() && rest.len() <= 3).then(|| rest.join(" "))
}

/// The folder chosen last time ("" for the top), offered first next time.
fn last_place() -> Option<String> {
    fs::read_to_string(state_dir().join("work.place")).ok().map(|s| s.trim().to_string())
}

/// The folders at the top of `projects_dir` to offer: not projects themselves, five at
/// most, the one chosen last time first.
fn groups(root: &Path) -> Vec<String> {
    let made = made_list_read();
    let mut all: Vec<String> = folders(root).into_iter().filter(|(_, p)| !is_project(p, &made)).map(|(n, _)| n).collect();
    if let Some(last) = last_place().filter(|l| !l.is_empty()) {
        if let Some(i) = all.iter().position(|n| *n == last) {
            let n = all.remove(i);
            all.insert(0, n);
        }
    }
    all.truncate(5);
    all
}

/// Folders by that name inside `projects_dir`: at the top or one level down, or in the place
/// named. Only the same name, never one a letter off, and only those really inside it.
fn existing(root: &Path, name: &str, place: Option<&Place>) -> Vec<PathBuf> {
    let top = folders(root);
    let mut found: Vec<PathBuf> = Vec::new();
    if !matches!(place, Some(Place::Group(_))) {
        found.extend(top.iter().filter(|(n, _)| same_name(name, n)).map(|(_, p)| p.clone()));
    }
    for (group, path) in &top {
        if matches!(place, Some(Place::Group(g)) if !fits(g, group)) || place == Some(&Place::Top) {
            continue;
        }
        found.extend(folders(path).into_iter().filter(|(n, _)| same_name(name, n)).map(|(_, p)| p));
    }
    let mut real: Vec<PathBuf> = found.iter().filter_map(|p| inside(root, p, 2)).collect();
    real.sort();
    real.dedup();
    real
}

/// Folders a spoken place ("in Documents, Projects") may mean: under the home folder, up to
/// three levels down, never hidden or system folders, never through a link. The answer is
/// read against the whole path from the home folder ("Documents, Projects") or its last part
/// or parts ("Projects"); a letter or two off counts in a longer one. All that fit best.
fn find_home(said: &str) -> Vec<PathBuf> {
    const SKIP: &[&str] = &[
        "library",
        "applications",
        "appdata",
        "application data",
        "system",
        "public",
        "music",
        "movies",
        "pictures",
        "photos",
        "videos",
        "node_modules",
        "snap",
        "go",
        "target",
        "venv",
    ];
    const FILLER: &[&str] = &[
        "in", "my", "the", "folder", "under", "home", "it", "s", "its", "they", "re", "are", "is", "i", "mina", "min", "mappen", "ligger", "har", "jag", "dem",
        "im", "meinem", "meine", "ordner", "sie", "liegen", "dans", "mon", "mes", "dossier", "sont", "en", "mi", "mis", "carpeta", "estan", "de", "del", "la",
        "el", "le", "der", "die", "das", "dem", "and", "och", "und", "et", "y", "slash",
    ];
    let key = |s: &str| fold(s).chars().filter(char::is_ascii_alphanumeric).collect::<String>();
    let wanted: String = fold(said).split(' ').filter(|w| !w.is_empty() && !FILLER.contains(w)).collect();
    if wanted.chars().count() < 3 {
        return Vec::new();
    }
    let home = crate::cfg::home();
    let mut best: Vec<((usize, usize), PathBuf)> = Vec::new();
    let mut stack: Vec<(PathBuf, Vec<String>)> = vec![(home, Vec::new())];
    let mut seen = 0;
    while let Some((dir, chain)) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else { continue };
        for e in read.flatten() {
            seen += 1;
            let name = e.file_name().to_string_lossy().to_string();
            let real_dir = e.file_type().is_ok_and(|t| t.is_dir()); // a link is not followed
            if name.starts_with('.') || !real_dir || SKIP.contains(&fold(&name).as_str()) || seen > 20_000 {
                continue;
            }
            let mut here = chain.clone();
            here.push(key(&name));
            for skip in 0..here.len() {
                let joined: String = here[skip..].concat();
                let n = joined.chars().count();
                let d = distance(&wanted, &joined);
                if n >= 3 && d <= (n / 4).min(3) {
                    let score = (d, skip);
                    if best.first().is_none_or(|(b, _)| score < *b) {
                        best = vec![(score, e.path())];
                    } else if best.first().is_some_and(|(b, _)| score == *b) {
                        best.push((score, e.path()));
                    }
                }
            }
            if here.len() < 3 {
                stack.push((e.path(), here));
            }
        }
    }
    best.into_iter().map(|(_, p)| p).collect()
}

/// A folder under the home folder as it is said back: "Documents, Projects".
fn spoken_path(path: &Path) -> String {
    let home = crate::cfg::home();
    let rel = path.strip_prefix(&home).unwrap_or(path);
    rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join(", ")
}

/// The same, as `projects_dir` is written in the config file: `~/Documents/Projects`.
fn setting(path: &Path) -> String {
    let home = crate::cfg::home();
    match path.strip_prefix(&home) {
        Ok(rel) => format!("~/{}", rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/")),
        Err(_) => path.display().to_string(),
    }
}

// ───────────────────────── names ─────────────────────────

/// Words that come before a thing's name or are not one.
const OWN: &[&str] = &[
    "my", "our", "min", "mitt", "mina", "var", "vart", "mein", "meine", "meinen", "meinem", "unser", "unsere", "mon", "ma", "mes", "notre", "mi", "mis",
    "nuestro", "nuestra",
];
const FOR: &[&str] = &["for", "about", "fur", "uber", "pour", "sur", "para", "sobre", "om", "be"];
const NOT_NAMES: &[&str] = &[
    "project",
    "projects",
    "projekt",
    "projektet",
    "projet",
    "proyecto",
    "repo",
    "new",
    "nytt",
    "neues",
    "nouveau",
    "nuevo",
    "tomorrow",
    "tomorrows",
    "today",
    "work",
    "this",
    "that",
    "with",
    "imorgon",
    "morgen",
    "demain",
    "manana",
    "something",
    "thing",
    "stuff",
    "the",
    "a",
    "an",
    "en",
    "ett",
    "ein",
    "eine",
    "un",
    "une",
    "una",
    "el",
    "la",
    "le",
    "der",
    "die",
    "das",
    "den",
    "det",
];

/// A short name taken from what the project is for: the first real word after "my" or
/// "for" ("it should be my presentation for tomorrow" gives "presentation"). Offered when
/// the sentence gave no name, so that a yes is enough.
fn suggest(sentence: &str) -> Option<String> {
    let folded = fold(sentence);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    for (i, w) in words.iter().enumerate() {
        if !OWN.contains(w) && !FOR.contains(w) {
            continue;
        }
        let next = words[i + 1..].iter().find(|n| !OWN.contains(n) && !FOR.contains(n) && !NOT_NAMES.contains(n));
        if let Some(n) = next.filter(|n| n.chars().count() >= 4 && n.chars().all(char::is_alphanumeric)) {
            return Some(n.to_string());
        }
    }
    None
}

/// Words that lead a name in an answer: "call it slides", "det ska heta bilder".
const NAME_LEADS: &[&str] = &[
    "it should be called",
    "it s called",
    "its called",
    "call it",
    "name it",
    "let s call it",
    "lets call it",
    "det ska heta",
    "kalla det",
    "kalla den",
    "dop det till",
    "nenn es",
    "es soll heissen",
    "appelle le",
    "appelle la",
    "llamalo",
    "llamala",
    "que se llame",
];

/// The name an answer gives, one to three words.
fn name_of(answer: &str) -> Option<String> {
    let folded = fold(answer);
    let mut words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    if let Some(n) = NAME_LEADS.iter().find_map(|p| jobs::opens(&words, p)) {
        words.drain(..n);
    }
    while words.last().is_some_and(|w| ["please", "snalla", "bitte", "favor", "por"].contains(w)) {
        words.pop();
    }
    (!words.is_empty() && words.len() <= 3 && folder_name(&words.join(" ")).is_some()).then(|| words.join(" "))
}

/// "Never mind", "cancel", "avbryt" and the like, as the whole answer.
pub fn cancelled(answer: &str) -> bool {
    const MORE: &[&str] = &["avbryt", "abbrechen", "egal", "schon gut", "no importa", "cancel it", "stop", "drop it"];
    route::reply(answer, &[]) == Some(Reply::Cancel) || MORE.contains(&fold(answer).trim())
}

// ───────────────────────── reading the sentence ─────────────────────────

/// What the rules make of a sentence that may ask for a new project.
#[derive(Clone, Debug, PartialEq)]
pub enum Read {
    /// It plainly asks for one: a verb of making ("create", "set up", "skapa") with the
    /// words for a new project, or a name given with them.
    Clear(Draft),
    /// It speaks of a new project, and may ask for one: asked back (`Plan::Doubt`) unless
    /// the lane reads it as a request.
    Unclear(Draft),
    /// It speaks of "the new project", with no verb of making: a passing mention.
    Passing,
    /// No words for a new project.
    Silent,
}

/// Words for a new project, folded.
const NEW: &[&str] = &[
    "new project",
    "new repo",
    "nytt projekt",
    "nya projektet",
    "nytt repo",
    "neues projekt",
    "neue projekt",
    "neuen projekt",
    "nouveau projet",
    "nuevo proyecto",
    "proyecto nuevo",
];
/// "A project" after a verb of making: a new one too.
const A_PROJECT: &[&str] = &["a project", "a repo", "ett projekt", "ein projekt", "un projet", "un proyecto"];
/// Verbs of making, and of wanting one.
const MAKE: &[&str] = &[
    "create",
    "start",
    "make",
    "set up",
    "setup",
    "begin",
    "build",
    "want",
    "need",
    "skapa",
    "starta",
    "gor",
    "gora",
    "satt upp",
    "satta upp",
    "lagg upp",
    "vill",
    "behover",
    "erstelle",
    "erstellen",
    "starte",
    "starten",
    "anlegen",
    "leg",
    "mach",
    "machen",
    "richte",
    "einrichten",
    "will",
    "mochte",
    "brauche",
    "cree",
    "creer",
    "commence",
    "demarre",
    "lance",
    "veux",
    "voudrais",
    "besoin",
    "crea",
    "crear",
    "empieza",
    "inicia",
    "monta",
    "montar",
    "quiero",
    "necesito",
];
/// Words before "new project" that make it one already spoken of: "the new project".
const DEFINITE: &[&str] = &[
    "the", "this", "that", "our", "my", "your", "det", "detta", "vart", "mitt", "das", "dieses", "unser", "mein", "dem", "le", "ce", "notre", "mon", "el",
    "este", "nuestro", "mi",
];
/// A word for its name, anywhere after the words for a new project.
const CALLED: &[&str] = &[
    "name it",
    "call it",
    "kalla det",
    "dop det till",
    "nenn es",
    "appelle le",
    "llamalo",
    "called",
    "named",
    "som heter",
    "ska heta",
    "heter",
    "kallat",
    "kallad",
    "med namnet",
    "namens",
    "genannt",
    "mit dem namen",
    "heissen",
    "heisst",
    "appele",
    "nomme",
    "s appeler",
    "s appelle",
    "llamado",
    "que se llame",
    "que se llama",
    "se llamara",
    "con el nombre",
];
const AND: &[&str] = &["and", "then", "och", "sen", "sedan", "und", "dann", "et", "puis", "y", "luego"];
/// "in personal", said after the name.
const IN: &[&str] = &["in", "inside", "under", "at", "i", "inuti", "im", "unter", "dans", "sous", "dentro"];

/// The rules' reading of a sentence said to Claude by name (see `Read`). Spoken requests
/// ramble: the words for a new project may come twice, the name late ("and this new
/// project, it should be called My Presentation"), or not at all, with what it is for in
/// place of a task. A naming word anywhere after "new project" gives the name, up to a
/// comma, a full stop or "and"; one to three words, and a place after "in".
pub fn read(heard: &str) -> Read {
    // Each folded word, and whether a comma or a full stop came after it.
    let mut words: Vec<(String, bool)> = Vec::new();
    for token in heard.split_whitespace() {
        let parts: Vec<String> = fold(token).split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect();
        let n = parts.len();
        let ends = token.ends_with([',', ';', ':', '.', '!', '?']);
        words.extend(parts.into_iter().enumerate().map(|(i, w)| (w, ends && i + 1 == n)));
    }
    let plain: Vec<&str> = words.iter().map(|(w, _)| w.as_str()).collect();
    // "New project", or "a project" right after a verb of making that opens the sentence
    // ("create a project", "can you start a project"); later on, "create a project board"
    // is more often work in a project that is there.
    let a_project = |i: usize| (1..=3).contains(&i) && MAKE.contains(&plain[i - 1]) && A_PROJECT.iter().any(|p| jobs::opens(&plain[i..], p).is_some());
    let Some(at) = (0..plain.len()).find(|i| NEW.iter().any(|p| jobs::opens(&plain[*i..], p).is_some()) || a_project(*i)) else { return Read::Silent };
    let makes = (0..plain.len()).any(|i| MAKE.iter().any(|v| jobs::opens(&plain[i..], v).is_some()));
    let spoken_of = at > 0 && DEFINITE.contains(&plain[at - 1]);
    let open = crate::open::wants_terminal(heard).then(|| heard.trim().to_string());
    let whole = Draft { name: None, place: None, request: heard.trim().to_string(), setup: true, open: open.clone() };
    let called = (at..plain.len()).find_map(|i| CALLED.iter().find_map(|p| jobs::opens(&plain[i..], p)).map(|k| i + k));
    let named = called.and_then(|from| {
        let mut end = from;
        while end < words.len() && !AND.contains(&plain[end]) && end - from < 8 {
            end += 1;
            if words[end - 1].1 {
                break;
            }
        }
        let span = &plain[from..end];
        let cut = span.iter().position(|w| IN.contains(w)).unwrap_or(span.len());
        let name: Vec<&str> = span[..cut].iter().copied().filter(|w| !["the", "a", "an"].contains(w)).collect();
        let place: Vec<&str> = span.get(cut + 1..).unwrap_or(&[]).iter().copied().filter(|w| !PLACE_FILLER.contains(w) || TOP.contains(w)).collect();
        if name.is_empty() || name.len() > 3 || name.iter().any(|w| jobs::NOT_A_NAME.contains(w) || NOT_NAMES.contains(w)) || place.len() > 3 {
            return None;
        }
        let skip = usize::from(end < plain.len() && AND.contains(&plain[end]));
        let rest = after_words(heard, end + skip);
        // What follows is a task ("and set up a web app"), nothing, or what it is for.
        let (request, setup) = if rest.is_empty() || jobs::asks_change(&rest) { (rest, false) } else { (heard.trim().to_string(), true) };
        Some(Draft { name: Some(name.join(" ")), place: (!place.is_empty()).then(|| place.join(" ")), request, setup, open: open.clone() })
    });
    match (named, makes) {
        (Some(d), _) if makes || !spoken_of => Read::Clear(d),
        (None, true) if called.is_none() => Read::Clear(whole),
        (None, true) => Read::Unclear(whole),
        _ if spoken_of => Read::Passing,
        _ => Read::Unclear(whole),
    }
}

// ───────────────────────── "are you asking me to create a new project?" ─────────────────────────

const DOUBT: [&str; 5] = [
    "Are you asking me to create a new project?",
    "Vill du att jag skapar ett nytt projekt?",
    "Soll ich ein neues Projekt anlegen?",
    "Tu me demandes de créer un nouveau projet ?",
    "¿Me pides que cree un proyecto nuevo?",
];

/// Ask whether the sentence asks for a new project, holding it until the answer: a yes goes
/// on with what it said, a no or no answer sends it where it would have gone (`release`).
/// `said` as it was given to jobs.rs, `rest` without the name; `sid` the session whose
/// listener heard it, or empty for the standby.
pub fn doubt(cfg: &Cfg, d: &Draft, said: &str, rest: &str, lang: Option<&str>, me: Option<&Session>) -> String {
    ask("doubt", d, lang, me, json!({ "said": said, "rest": rest }));
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    let line = DOUBT[i].to_string();
    if let Some(st) = me {
        crate::record::parley(st, cfg, "job", &line);
    }
    log("a sentence that may ask for a new project is held, and the user asked");
    line
}

/// "No", "that was for you", "read it as it was": the sentence held goes on as it was.
fn refused(answer: &str) -> bool {
    const NO: &[&str] = &["no", "nope", "nah", "nej", "nä", "na", "nein", "non"];
    const MEANT: &[&str] = &["for you", "till dig", "fur dich", "pour toi", "para ti", "as it was", "som det var", "wie es war", "tel quel", "como estaba"];
    let folded = fold(answer);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    route::reply(answer, &[]) == Some(Reply::No)
        || words.first().is_some_and(|w| NO.contains(w))
        || MEANT.iter().any(|m| format!(" {folded} ").contains(&format!(" {m} ")))
}

/// A yes to it, or the name given straight away ("yes, call it recipes", "call it recipes").
fn agreed(answer: &str) -> (bool, Option<String>) {
    const YES: &[&str] = &["yes", "yeah", "yep", "sure", "ok", "okay", "ja", "jo", "japp", "absolut", "oui", "si", "claro", "vale", "genau", "exactly"];
    let folded = fold(answer);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    let yes = route::reply(answer, &[]) == Some(Reply::Yes) || words.first().is_some_and(|w| YES.contains(w));
    let rest: Vec<&str> = words.iter().copied().skip_while(|w| YES.contains(w) || ["please", "do", "that", "it", "snalla", "bitte"].contains(w)).collect();
    let named = (!rest.is_empty()).then(|| rest.join(" ")).filter(|r| NAME_LEADS.iter().any(|p| r.starts_with(p))).and_then(|r| name_of(&r));
    (yes || named.is_some(), named)
}

/// The sentence of an unanswered question, when its time is up: for the session that asked
/// (`sid`), or, for the standby (`None`), its own and any whose listener has gone (after a
/// longer wait). `said`, `rest` and the session that heard it. One found long after its time
/// (`held_at_most`) is dropped instead: nobody is waiting for it any more.
pub fn expired(sid: Option<&str>) -> Option<(String, String, String)> {
    let path = ask_path();
    let asked: Value = fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok())?;
    if asked["step"] != "doubt" {
        return None;
    }
    let age = now_ms().saturating_sub(asked["at"].as_u64().unwrap_or(0));
    if age > held_at_most() {
        if fs::remove_file(&path).is_ok() {
            log("a sentence held for \"a new project?\" was found long after: dropped");
        }
        return None;
    }
    let owner = asked["sid"].as_str().unwrap_or("");
    let due = match sid {
        Some(me) => owner == me && age > jobs::ASK_FOR.as_millis() as u64,
        None => (owner.is_empty() && age > jobs::ASK_FOR.as_millis() as u64) || age > jobs::ASK_FOR.as_millis() as u64 + 10_000,
    };
    if !due || fs::remove_file(&path).is_err() {
        return None;
    }
    log("a sentence held for \"a new project?\" had no answer: it goes on as it was");
    mark_released(asked["said"].as_str().unwrap_or(""));
    Some((asked["said"].as_str().unwrap_or("").to_string(), asked["rest"].as_str().unwrap_or("").to_string(), owner.to_string()))
}

/// The sentence released goes through jobs.rs once more on its way: there it is not read
/// for a new project again (`released`).
fn mark_released(said: &str) {
    if let Ok(mut f) = crate::os::private_file(&state_dir().join("work.released"), false) {
        let _ = f.write_all(json!({ "at": now_ms(), "said": said }).to_string().as_bytes());
    }
}

/// Is this the sentence just released? Then it goes where it would have gone, unread.
pub fn released(said: &str) -> bool {
    let path = state_dir().join("work.released");
    let Some(v) = fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return false };
    let fresh = now_ms().saturating_sub(v["at"].as_u64().unwrap_or(0)) < 10_000;
    let same = v["said"].as_str().is_some_and(|s| s.trim() == said.trim());
    if same || !fresh {
        let _ = fs::remove_file(&path);
    }
    fresh && same
}

// ───────────────────────── the conversation ─────────────────────────

/// A new project from what is known so far: the next question, or the folder made and the
/// work started. The line to say back.
pub fn create(cfg: &Cfg, d: Draft, line: Option<&str>, lang: Option<&str>, me: Option<&Session>, said: &str) -> String {
    let tell = |line: String, why: &str| {
        keep(cfg, me, said, &line);
        log(&format!("a new project: {why}"));
        line
    };
    if !jobs::work_on(cfg) {
        return tell(work::say(lang, work::OFF, ""), "not made, work jobs are off");
    }
    let Some(name) = d.name.clone().filter(|n| folder_name(n).is_some()) else {
        let offer = suggest(&d.request);
        ask("name", &d, lang, me, json!({ "offer": offer }));
        let line = match &offer {
            Some(n) => say(lang, ASK_NAME_AS).replace("{n}", &capital(n)),
            None => say(lang, ASK_NAME),
        };
        return tell(line, "asked what to call it");
    };
    let root = match root_of(cfg) {
        Root::Unset => {
            ask("root", &d, lang, me, json!({}));
            return tell(say(lang, ASK_ROOT), "asked where the projects are");
        }
        Root::Missing => return tell(work::say(lang, work::ROOT_MISSING, ""), "not made, projects_dir is not there"),
        Root::At(root) => root,
    };
    let place = d.place.as_deref().and_then(place_of);
    let found = existing(&root, &name, place.as_ref());
    if found.len() > 1 {
        return tell(say(lang, TWO_FOLDERS).replace("{n}", &capital(&name)), "not made, two folders have that name");
    }
    if let Some(path) = found.first() {
        return go_into(cfg, path, &d, lang, me, said);
    }
    let place = match place {
        Some(p) => p,
        None => {
            let choices = groups(&root);
            if choices.is_empty() {
                Place::Top
            } else {
                ask("where", &d, lang, me, json!({}));
                return tell(where_line(&root, &name, &choices, lang), "asked where in projects_dir it goes");
            }
        }
    };
    make(cfg, &root, &place, &name, &d, line, lang, me, said)
}

/// A folder that was there before: that project, never a new one, with the usual rule on
/// trust (work.rs, `start`).
fn go_into(cfg: &Cfg, path: &Path, d: &Draft, lang: Option<&str>, me: Option<&Session>, said: &str) -> String {
    let at = path.display().to_string();
    let project = jobs::projects().into_iter().find(|p| jobs::same_dir(&p.cwd, &at)).unwrap_or_else(|| {
        // A folder Claude Code has never seen: not trusted, and not parley's own.
        let mut p = Project::made(path);
        p.made = false;
        p
    });
    log("a new project's name is a folder that is there: taken as that project");
    if let Some(words) = &d.open {
        let line = crate::open::session(cfg, &project, Some(words), lang);
        keep(cfg, me, said, &line);
        return line;
    }
    if (d.setup || d.request.trim().is_empty()) && (project.trusted || project.made) {
        let line = work::say(lang, work::EXISTS, &project.name);
        keep(cfg, me, said, &line);
        return line;
    }
    // An untrusted folder is refused there, with what it needs.
    work::start(cfg, &project, &d.request, None, lang, me, said, Fresh::No)
}

/// Make the folder (and the folder it goes in, when that is new) and start the work there.
#[allow(clippy::too_many_arguments)]
fn make(cfg: &Cfg, root: &Path, place: &Place, name: &str, d: &Draft, line: Option<&str>, lang: Option<&str>, me: Option<&Session>, said: &str) -> String {
    let refuse = |line: String, why: &str| {
        keep(cfg, me, said, &line);
        log(&format!("a new project was not made: {why}"));
        line
    };
    let Some(folder) = folder_name(name) else { return refuse(work::say(lang, work::BAD_NAME, name), "no letters in the name") };
    let parent = match place {
        Place::Top => root.to_path_buf(),
        Place::Group(g) => {
            // A folder for projects, not a project: one with a repository in it, or one parley
            // made, is never a place to put another (a project would load that one's files).
            let made = made_list_read();
            let all = folders(root);
            let there = all.iter().find(|(n, p)| fits(g, n) && !is_project(p, &made)).or_else(|| all.iter().find(|(n, _)| fits(g, n))).map(|(_, p)| p.clone());
            let path = match there {
                Some(p) => p,
                None => {
                    let Some(f) = folder_name(g) else { return refuse(work::say(lang, work::BAD_NAME, g), "no letters in the place") };
                    let p = root.join(f);
                    if let Err(e) = fs::create_dir(&p) {
                        if e.kind() != std::io::ErrorKind::AlreadyExists {
                            return refuse(work::say(lang, work::BAD_NAME, g), &format!("the place could not be made ({})", e.kind()));
                        }
                    }
                    log("a folder for projects was made in projects_dir");
                    p
                }
            };
            match inside(root, &path, 1) {
                Some(real) if is_project(&real, &made) => {
                    let named = capital(&crate::fleet::short_name(&real.display().to_string()));
                    return refuse(say(lang, IN_PROJECT).replace("{n}", &named), "the place is a project itself");
                }
                Some(real) => real,
                None => return refuse(say(lang, OUTSIDE), "the place leads outside projects_dir"),
            }
        }
    };
    let chosen = if parent == root { String::new() } else { parent.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default() };
    let _ = fs::write(state_dir().join("work.place"), chosen);
    let path = parent.join(&folder);
    match fs::create_dir(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => match inside(root, &path, 2) {
            Some(real) => return go_into(cfg, &real, d, lang, me, said),
            None => return refuse(say(lang, OUTSIDE), "the folder leads outside projects_dir"),
        },
        Err(e) => return refuse(work::say(lang, work::BAD_NAME, name), &format!("the folder could not be made ({})", e.kind())),
    }
    let Some(path) = inside(root, &path, 2) else {
        let _ = fs::remove_dir(&path);
        return refuse(say(lang, OUTSIDE), "the folder made is not inside projects_dir");
    };
    if let Ok(mut f) = crate::os::private_file(&made_list(), true) {
        let _ = writeln!(f, "{}\t{}", path.display(), crate::os::folder_id(&path).unwrap_or_default());
    }
    log("a new project folder was made in projects_dir");
    let project = Project::made(&path);
    if let Some(words) = &d.open {
        // Opened in a terminal: an ordinary session there, with the user's words as its
        // first prompt; what the project should hold is that session's to work out.
        let project = jobs::projects().into_iter().find(|p| jobs::same_dir(&p.cwd, &project.cwd)).unwrap_or(project);
        let line = crate::open::session(cfg, &project, Some(words), lang);
        keep(cfg, me, said, &line);
        return line;
    }
    if d.request.trim().is_empty() {
        let line = work::say(lang, work::MADE_EMPTY, &project.name);
        keep(cfg, me, said, &line);
        return line;
    }
    work::start(cfg, &project, &d.request, line, lang, me, said, if d.setup { Fresh::SetUp } else { Fresh::Made })
}

/// The answer to one of the questions above: the request carries on, or is dropped.
pub fn answer(_cfg: &Cfg, asked: &Value, words: &str, lang: Option<&str>, me: Option<&Session>, said: &str) -> String {
    // Read afresh: the answer before may have saved projects_dir.
    let cfg = &Cfg::load();
    let lang = lang.or_else(|| asked["lang"].as_str().and_then(text::lang2));
    let tell = |line: String, why: &str| {
        keep(cfg, me, said, &line);
        log(&format!("a new project: {why}"));
        line
    };
    if cancelled(words) {
        return tell(say(lang, CANCELLED), "dropped at the user's word");
    }
    let mut d = Draft::of(asked);
    let yes = route::reply(words, &[]) == Some(Reply::Yes);
    let tries = asked["tries"].as_u64().unwrap_or(0);
    match asked["step"].as_str().unwrap_or("") {
        "doubt" => {
            // A yes: the project flow, with everything the sentence said kept.
            let (_, named) = agreed(words);
            if named.is_some() {
                d.name = named;
            }
            log("a sentence held for \"a new project?\" was a request for one");
            create(cfg, d, None, lang, me, said)
        }
        "name" => {
            let offer = asked["offer"].as_str().map(str::to_string);
            d.name = if yes { offer.clone() } else { name_of(words) };
            // "Sure, go with that": a yes to the name offered, in words the rules do not
            // know, as the small model reads it (lane.rs, `pick`).
            if let Some(offer) = offer.filter(|_| d.name.is_none() && !offer_refused(words, asked)) {
                let question = say(lang, ASK_NAME_AS).replace("{n}", &capital(&offer));
                if crate::lane::pick(cfg, me, &question, std::slice::from_ref(&offer), words) == Some(0) {
                    d.name = Some(offer);
                }
            }
            if d.name.is_none() && offer_refused(words, asked) {
                ask("name", &d, lang, me, json!({}));
                return tell(say(lang, ASK_NAME), "asked again what to call it");
            }
            if d.name.is_none() && tries < TRIES {
                ask("name", &d, lang, me, json!({ "tries": tries + 1 }));
                return tell(format!("{} {}", crate::cfg::t(lang, crate::cfg::Msg::NotCaught), say(lang, ASK_NAME)), "no name in the answer: asked again");
            }
            if d.name.is_none() {
                return tell(say(lang, NOT_CAUGHT), "no name in the answer, asked again and again: dropped");
            }
            create(cfg, d, None, lang, me, said)
        }
        "root" => match find_home(words).as_slice() {
            [one] => {
                ask("confirm", &d, lang, me, json!({ "root": one.display().to_string() }));
                tell(say(lang, CONFIRM).replace("{p}", &spoken_path(one)), "asked to confirm the projects folder")
            }
            // Not found the first time is as likely a mishearing as a folder that is not there.
            [] if tries < TRIES => {
                ask("root", &d, lang, me, json!({ "tries": tries + 1 }));
                tell(format!("{} {}", crate::cfg::t(lang, crate::cfg::Msg::NotCaught), say(lang, ASK_ROOT)), "no folder fits the answer: asked again")
            }
            [] => tell(say(lang, NOT_FOUND), "no folder fits the answer: nothing saved"),
            _ => tell(say(lang, TWO_FIT), "two folders fit the answer: nothing saved"),
        },
        "confirm" => {
            let root = PathBuf::from(asked["root"].as_str().unwrap_or(""));
            if !yes || !root.is_dir() {
                return tell(say(lang, NOT_SAVED), "no yes: nothing saved");
            }
            if crate::cfg::save(&[("projects_dir", &setting(&root))]).is_err() {
                return tell(say(lang, NOT_SAVED), "the config file could not be written");
            }
            log("projects_dir was saved to the config file after a spoken yes");
            let next = create(&Cfg::load(), d, None, lang, me, said);
            format!("{} {next}", say(lang, SAVED))
        }
        "where" => {
            let root = match root_of(cfg) {
                Root::At(root) => Some(root),
                _ => None,
            };
            // A folder that is there and named in the answer, before anything else is read into
            // it; then the top, or a new folder asked for in so many words. Nothing else.
            let place = match root.as_deref().and_then(|r| named_group(r, words)) {
                Some(group) => Some(Place::Group(group)),
                None => match place_of(words) {
                    Some(Place::Top) => Some(Place::Top),
                    _ => new_group(words).map(Place::Group),
                },
            };
            // Neither: the small model picks among the folders offered and the top, or none
            // (lane.rs, `pick`), before the question is asked again.
            let place = place.or_else(|| {
                let root = root.as_deref()?;
                let mut options = groups(root);
                let question = where_line(root, d.name.as_deref().unwrap_or(""), &options, lang);
                options.push(TOP_OPTION.to_string());
                let i = crate::lane::pick(cfg, me, &question, &options, words)?;
                Some(if i + 1 == options.len() { Place::Top } else { Place::Group(options[i].clone()) })
            });
            match (place, root) {
                (Some(place), _) => {
                    d.place = Some(match place {
                        Place::Top => "top".to_string(),
                        Place::Group(g) => g,
                    });
                    create(cfg, d, None, lang, me, said)
                }
                (None, Some(root)) if tries < TRIES => {
                    ask("where", &d, lang, me, json!({ "tries": tries + 1 }));
                    let line = where_line(&root, d.name.as_deref().unwrap_or(""), &groups(&root), lang);
                    tell(format!("{} {line}", crate::cfg::t(lang, crate::cfg::Msg::NotCaught)), "no place in the answer: asked again")
                }
                _ => tell(say(lang, NOT_CAUGHT), "no place in the answer, asked again and again: dropped"),
            }
        }
        _ => tell(say(lang, NOT_CAUGHT), "an unknown question: dropped"),
    }
}

/// A plain no to the name offered.
fn offer_refused(words: &str, asked: &Value) -> bool {
    asked["offer"].is_string() && route::reply(words, &[]) == Some(Reply::No)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_projects_folder_is_one_plain_name_and_never_a_path() {
        assert_eq!(folder_name("recipes").as_deref(), Some("recipes"));
        assert_eq!(folder_name("My Presentation").as_deref(), Some("my-presentation"));
        assert_eq!(folder_name("Rezepte für Oma").as_deref(), Some("rezepte-fur-oma"));
        for unsafe_name in ["../etc", "..", "/tmp/x", "a/../../b", "~", "C:\\Windows"] {
            let made = folder_name(unsafe_name).unwrap_or_default();
            assert!(!made.contains(['/', '\\', '.', '~', ':']), "{unsafe_name} gave {made}");
        }
        assert_eq!(folder_name("!!!"), None);
    }

    fn named(name: &str, place: Option<&str>, request: &str) -> Read {
        Read::Clear(Draft { name: Some(name.into()), place: place.map(str::to_string), request: request.into(), setup: false, open: None })
    }

    #[test]
    fn the_owners_sentence_names_the_project_late_and_asks_for_it_open() {
        let said = "create a project, name it Presentation, open it in my Terminal, with the session booted up in a new tab.";
        let Read::Clear(d) = read(said) else { panic!("{:?}", read(said)) };
        assert_eq!(d.name.as_deref(), Some("presentation"));
        assert_eq!(d.open.as_deref(), Some(said));
        let Read::Clear(d) = read("create a new project called recipes and set up a small web app") else { panic!() };
        assert_eq!(d.open, None, "without open it, a background job as before");
    }

    #[test]
    fn a_new_project_is_read_by_rule_however_it_is_said() {
        assert_eq!(read("start a new project called recipes and set up a small web app"), named("recipes", None, "set up a small web app"));
        assert_eq!(read("create a new project named recipe book, add a readme"), named("recipe book", None, "add a readme"));
        assert_eq!(read("start a new project called pantry"), named("pantry", None, ""));
        assert_eq!(read("start a new project called recipes in personal and add a readme"), named("recipes", Some("personal"), "add a readme"));
        assert_eq!(read("skapa ett nytt projekt som heter skafferi och lägg till en README"), named("skafferi", None, "lägg till en README"));
        assert_eq!(read("erstelle ein neues Projekt namens Vorrat und schreib eine README"), named("vorrat", None, "schreib eine README"));
        // The owner's own words: the name late, or none, with what it is for and no task.
        let late = "I want to create a new project, and this new project, it should be called My Presentation. It is for a presentation I'm holding tomorrow. Can you set that up?";
        assert_eq!(read(late), Read::Clear(Draft { name: Some("my presentation".into()), place: None, request: late.into(), setup: true, open: None }));
        let none = "I want us to create a new project, and the project, it should be my presentation for tomorrow's work. Can you set up a new project for me?";
        assert_eq!(read(none), Read::Clear(Draft { name: None, place: None, request: none.into(), setup: true, open: None }));
        let sv = "jag vill skapa ett nytt projekt för min presentation";
        assert_eq!(read(sv), Read::Clear(Draft { name: None, place: None, request: sv.into(), setup: true, open: None }));
        // Words for a new project with no verb: asked back. Spoken of: a passing mention.
        assert!(matches!(read("nytt projekt för min presentation"), Read::Unclear(_)));
        assert!(matches!(read("a new project for the talk on friday"), Read::Unclear(_)));
        for passing in ["the new project is going well", "the new project called for a rewrite of the whole thing", "det nya projektet går bra"] {
            assert_eq!(read(passing), Read::Passing, "{passing}");
        }
        for silent in ["tell me about the project", "in the shop repo, add a page", "start the tests"] {
            assert_eq!(read(silent), Read::Silent, "{silent}");
        }
        assert!(matches!(read("start a new project called this one"), Read::Unclear(_)), "no name in it, and not dropped");
    }

    #[test]
    fn a_held_sentence_is_released_by_a_no_in_any_words_and_taken_on_by_a_yes() {
        for no in ["no", "no no, read it as it was", "that was for you", "nej", "nej, det var till dig", "nein", "non", "no, era para ti"] {
            assert!(refused(no), "{no}");
        }
        for yes in ["yes", "yeah, go ahead", "ja", "ja tack", "oui", "sí"] {
            assert_eq!(agreed(yes), (true, None), "{yes}");
            assert!(!refused(yes), "{yes}");
        }
        assert_eq!(agreed("yes, call it recipes"), (true, Some("recipes".into())));
        assert_eq!(agreed("ja, det ska heta recept"), (true, Some("recept".into())));
        assert_eq!(agreed("call it slides"), (true, Some("slides".into())));
        assert_eq!(agreed("what time is it"), (false, None));
    }

    #[test]
    fn a_name_is_offered_from_what_the_project_is_for() {
        let owner =
            "I want us to create a new project, and the project, it should be my presentation for tomorrow's work. Can you set up a new project for me?";
        assert_eq!(suggest(owner).as_deref(), Some("presentation"));
        assert_eq!(suggest("skapa ett nytt projekt för min presentation").as_deref(), Some("presentation"));
        assert_eq!(suggest("erstelle ein neues Projekt für meine Rezepte").as_deref(), Some("rezepte"));
        assert_eq!(suggest("set up a new project for me"), None);
        assert_eq!(name_of("call it slides please").as_deref(), Some("slides"));
        assert_eq!(name_of("det ska heta bilder").as_deref(), Some("bilder"));
        assert_eq!(name_of("Recipe book").as_deref(), Some("recipe book"));
        assert_eq!(name_of("it is the one for the talk I give tomorrow at nine"), None);
    }

    #[test]
    fn an_answer_to_where_makes_a_folder_only_when_it_asks_for_a_new_one() {
        for (said, name) in [
            ("a new folder called slides", "slides"),
            ("make a new folder named talks please", "talks"),
            ("en ny mapp som heter föredrag", "foredrag"),
            ("einen neuen Ordner namens Vorträge", "vortrage"),
            ("un nouveau dossier appelé exposés", "exposes"),
            ("una carpeta nueva llamada charlas", "charlas"),
        ] {
            assert_eq!(new_group(said).as_deref(), Some(name), "{said}");
        }
        for not in ["yes", "okay", "I don't know", "whatever you think", "personal", "a new folder", "the first one"] {
            assert_eq!(new_group(not), None, "{not}");
        }
    }

    #[test]
    fn only_the_same_name_is_a_folder_that_is_there() {
        assert!(same_name("client B", "client-b") && same_name("Recipe Book", "Recipe Book") && same_name("shop", "Shop"));
        assert!(!same_name("client B", "client-a") && !same_name("notes v2", "notes-v1") && !same_name("recipes", "recipe"));
    }

    #[test]
    fn a_place_is_the_top_or_a_folder_by_name_in_any_of_the_five_languages() {
        for top in ["right at the top", "at the top", "högst upp", "ganz oben", "tout en haut", "arriba del todo", "top level"] {
            assert_eq!(place_of(top), Some(Place::Top), "{top}");
        }
        assert_eq!(place_of("in personal"), Some(Place::Group("personal".into())));
        assert_eq!(place_of("put it in the lab folder"), Some(Place::Group("lab".into())));
        assert_eq!(place_of("i mappen kunder"), Some(Place::Group("kunder".into())));
        assert_eq!(place_of("a new folder called talks"), Some(Place::Group("talks".into())));
        assert_eq!(place_of("in the"), None);
        assert!(cancelled("never mind") && cancelled("avbryt") && cancelled("vergiss es") && cancelled("laisse tomber") && cancelled("olvídalo"));
        assert!(!cancelled("personal"));
    }
}
