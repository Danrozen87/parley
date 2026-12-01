//! The session in front, by voice: the voice moved to another session, the sessions named
//! when it is not plain which, and words handed to another one without leaving.
//!
//!   "switch to shop", "go to the parley session",   the voice moves there
//!   "talk to shop", "byt till shop"
//!   "the other one", "back to the last one"          the same, by place
//!   "which sessions do I have?", "switch session"    each session with its state, and
//!                                                    "Which one?"
//!   "tell shop to run the tests", "in shop, ...",    the words go there, as a prompt when it
//!   "ask the other one to ..."                       waits and at its next step when it
//!                                                    works; the voice stays
//!   "take me there", "switch"                        right after another session's news
//!                                                    (fleet.rs, `announced`): it moves there
//!   "Claude, stop", heard where nothing works        the session at work stops at its next
//!                                                    step; with several, the one in front,
//!                                                    or "Which one?"
//!
//! When in doubt, the words belong to the session the user is in. Only words said to Claude
//! (by name, or on an open floor) move the voice or reach another session, and only with a
//! plain sign that a session is meant: its name as it is (one letter off only in a name of
//! five letters or more), a word for a session ("the other session", "the last session"),
//! or a verb of telling ("tell", "ask", "säg till", ...) before a name or "the other one".
//! "Have", "get", a bare "the other one" or "the previous one", and a name that is a folder
//! here, or one letter off one, leave the words where they are. The small model only
//! confirms a reading the rules saw a lead for.
//!
//! Moving the voice: that session is in front (`fleet::set_front`), back to defaults if it
//! slept or was switched off or deaf (standby.rs, `restore`), and its own listener takes the
//! microphone: an open floor of its own when it waits (`parley floor`), the listener of its
//! next step when it works. The listener that heard it lets go, and a session not in front
//! no longer takes the microphone (listen.rs, `converse`). A short receipt says where the
//! voice is, and one clause of state when it matters: "You're with shop now. It's waiting
//! for you." A session that is closed, or that has no way in (no strip, and Claude not at
//! work), is said to be so, and the voice stays.
//!
//! "Which one?" waits `ANSWER_FOR` for its answer, kept in `front.ask` in the state
//! directory with the choices by session id and, when words are to be handed on, those
//! words, which never reach the log. An answer is a name, a place in the list ("the second
//! one"), "the other one", or, when the rules cannot read it, the small model's pick among
//! the choices (lane.rs, `pick`). One it cannot read is asked again, twice at most, with the
//! choices; "never mind" drops it; silence lets it lapse and nothing is done. Words that
//! were to be handed on and never were are kept in the record of the session that heard
//! them, held back, where "you missed that" can still reach them. A longer answer is not an
//! answer: the question closes and the words go where they would have gone.
//!
//! A name that is a folder inside the session that heard it is about that session ("go to
//! docs" in a project with a `docs` folder), as it is for projects (jobs.rs).

use crate::cfg::{log, state_dir, t, Cfg, Msg, LANGS};
use crate::fleet::{self, Door, Member, State, ARTICLES, KIND, OTHER};
use crate::hooks::Session;
use crate::record::now_ms;
use crate::route::{self, addressed, distance, trimmed};
use crate::text::fold;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::time::Duration;

/// How long "Which one?" waits for its answer: the list takes some seconds to say.
pub const ANSWER_FOR: Duration = Duration::from_secs(25);
/// How often a choice is asked again after an answer parley could not read.
const TRIES: u64 = 2;
/// The most sessions named in one breath; the rest are counted.
const LISTED: usize = 4;
/// A longer answer to "Which one?" is something else said, not an answer.
const ANSWER_WORDS: usize = 8;

// ───────────────────────── what parley says ─────────────────────────

const MOVED: usize = 0;
const ALREADY: usize = 1;
const ALONE: usize = 2;
const WHICH: usize = 3;
const HAVE: usize = 4;
const CANCELLED: usize = 5;
const GAVE_UP: usize = 6;
const NO_SUCH: usize = 7;
const IT_YES: usize = 8;
const IT_WAITS: usize = 9;
const IT_DONE_WORDS: usize = 10;
const IT_DONE: usize = 11;
const IT_WORKS: usize = 12;
const AND: usize = 13;
const MORE: usize = 14;
const STOPPING: usize = 15;

/// Per language. `{n}` a session's name, `{l}` the sessions listed, `{w}` its first words,
/// `{k}` how many more.
const SAYS: [[&str; 16]; 5] = [
    [
        "You're with {n} now.",
        "You're with {n} already.",
        "Only {n} is open.",
        "Which one?",
        "You have {l}.",
        "Okay, nothing changes.",
        "I didn't catch which one, so nothing changes.",
        "No session called {n} is open.",
        "It's waiting on a yes.",
        "It's waiting for you.",
        "It finished: {w}",
        "It has finished.",
        "It's working.",
        "and",
        "{k} more",
        "Stopping {n} at its next step.",
    ],
    [
        "Nu pratar du med {n}.",
        "Du pratar redan med {n}.",
        "Bara {n} är öppen.",
        "Vilken?",
        "Du har {l}.",
        "Okej, inget ändras.",
        "Jag uppfattade inte vilken, så inget ändras.",
        "Ingen öppen session heter {n}.",
        "Den väntar på ett ja.",
        "Den väntar på dig.",
        "Den är klar: {w}",
        "Den är klar.",
        "Den jobbar.",
        "och",
        "{k} till",
        "Stoppar {n} vid nästa steg.",
    ],
    [
        "Du sprichst jetzt mit {n}.",
        "Du sprichst schon mit {n}.",
        "Nur {n} ist offen.",
        "Welche?",
        "Du hast {l}.",
        "Gut, es bleibt, wie es ist.",
        "Ich habe nicht verstanden, welche, also bleibt es, wie es ist.",
        "Keine offene Sitzung heißt {n}.",
        "Sie wartet auf ein Ja.",
        "Sie wartet auf dich.",
        "Sie ist fertig: {w}",
        "Sie ist fertig.",
        "Sie arbeitet.",
        "und",
        "{k} weitere",
        "{n} stoppt beim nächsten Schritt.",
    ],
    [
        "Tu parles maintenant à {n}.",
        "Tu parles déjà à {n}.",
        "Seule {n} est ouverte.",
        "Laquelle ?",
        "Tu as {l}.",
        "D'accord, rien ne change.",
        "Je n'ai pas compris laquelle, donc rien ne change.",
        "Aucune session ouverte ne s'appelle {n}.",
        "Elle attend ton feu vert.",
        "Elle t'attend.",
        "Elle a fini : {w}",
        "Elle a fini.",
        "Elle travaille.",
        "et",
        "{k} autres",
        "J'arrête {n} à la prochaine étape.",
    ],
    [
        "Ahora hablas con {n}.",
        "Ya hablas con {n}.",
        "Solo {n} está abierta.",
        "¿Cuál?",
        "Tienes {l}.",
        "Vale, no cambio nada.",
        "No entendí cuál, así que no cambio nada.",
        "Ninguna sesión abierta se llama {n}.",
        "Espera tu visto bueno.",
        "Te está esperando.",
        "Ha terminado: {w}",
        "Ha terminado.",
        "Está trabajando.",
        "y",
        "{k} más",
        "Paro {n} en el siguiente paso.",
    ],
];

/// A session in the list, with its state: waiting on a yes, waiting, finished, working,
/// free, asleep.
const ITEM: [[&str; 6]; 5] = [
    [
        "{n}, which is waiting on a yes",
        "{n}, which is waiting for you",
        "{n}, which has finished",
        "{n}, which is working",
        "{n}, which is free",
        "{n}, which is asleep",
    ],
    ["{n}, som väntar på ett ja", "{n}, som väntar på dig", "{n}, som är klar", "{n}, som jobbar", "{n}, som är ledig", "{n}, som sover"],
    ["{n}, die auf ein Ja wartet", "{n}, die auf dich wartet", "{n}, die fertig ist", "{n}, die arbeitet", "{n}, die frei ist", "{n}, die schläft"],
    ["{n}, qui attend ton feu vert", "{n}, qui t'attend", "{n}, qui a fini", "{n}, qui travaille", "{n}, qui est libre", "{n}, qui dort"],
    [
        "{n}, que espera tu visto bueno",
        "{n}, que te está esperando",
        "{n}, que ha terminado",
        "{n}, que está trabajando",
        "{n}, que está libre",
        "{n}, que está dormida",
    ],
];

fn at(lang: Option<&str>) -> usize {
    lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0)
}

fn say(lang: Option<&str>, which: usize) -> &'static str {
    SAYS[at(lang)][which]
}

/// "You're with shop now. It's waiting for you."
fn receipt(m: &Member, lang: Option<&str>) -> String {
    let moved = say(lang, MOVED).replace("{n}", &m.name);
    let words = m.replied.as_ref().map(|(_, w)| w.split_whitespace().take(16).collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let state = match m.state {
        State::Waiting(true) => say(lang, IT_YES).to_string(),
        State::Waiting(false) => say(lang, IT_WAITS).to_string(),
        State::Finished if !words.is_empty() => {
            let end = if words.ends_with(['.', '!', '?']) { "" } else { "." };
            say(lang, IT_DONE_WORDS).replace("{w}", &format!("{words}{end}"))
        }
        State::Finished => say(lang, IT_DONE).to_string(),
        State::Working => say(lang, IT_WORKS).to_string(),
        State::Idle => String::new(),
    };
    if state.is_empty() {
        moved
    } else {
        format!("{moved} {state}")
    }
}

/// "parley, which is working".
fn item(m: &Member, lang: Option<&str>) -> String {
    let which = match m.state {
        _ if m.voice == fleet::Voice::Asleep && !m.present() && m.state == State::Idle => 5,
        State::Waiting(true) => 0,
        State::Waiting(false) => 1,
        State::Finished => 2,
        State::Working => 3,
        State::Idle => 4,
    };
    ITEM[at(lang)][which].replace("{n}", &m.name)
}

/// "You have parley, which is working, and shop, which is waiting for you." At most four
/// by name, the rest counted.
fn listed(choices: &[usize], all: &[Member], lang: Option<&str>) -> String {
    let mut parts: Vec<String> = choices.iter().take(LISTED).map(|i| item(&all[*i], lang)).collect();
    if choices.len() > LISTED {
        parts.push(say(lang, MORE).replace("{k}", &(choices.len() - LISTED).to_string()));
    }
    let and = say(lang, AND);
    let l = match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{}, {and} {last}", rest.join(", ")),
        _ => parts.join(""),
    };
    say(lang, HAVE).replace("{l}", &l)
}

/// The question that names the choices: "No session called recipes is open. You have ...
/// Which one?"
fn which_line(choices: &[usize], all: &[Member], unknown: Option<&str>, lang: Option<&str>) -> String {
    let mut line = String::new();
    if let Some(name) = unknown {
        line = format!("{} ", say(lang, NO_SUCH).replace("{n}", name));
    }
    format!("{line}{} {}", listed(choices, all, lang), say(lang, WHICH))
}

// ───────────────────────── reading a sentence ─────────────────────────

/// What a sentence asks of the sessions, as indices into the members it was read against.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Move the voice to this session.
    Move(usize),
    /// Name these and ask which; with words to hand to the one chosen, or None to move the
    /// voice there. `unknown`: a session was named that is not open.
    Which { choices: Vec<usize>, tell: Option<String>, unknown: Option<String> },
    /// Hand these words to this session; the voice stays where it is.
    Tell(usize, String),
    /// "Claude, stop" for this session at work: it stops at its next step.
    Halt(usize),
    /// "Claude, stop" with several at work and none of them in front: name them, ask which.
    HaltWhich(Vec<usize>),
}

/// Words that move the voice to the session named after them, folded. "Switch to" alone
/// is said to Claude as often ("switch to the main branch"): what follows must be the name
/// of an open session, the other one or the last one, or end in a word for a session.
const MOVE: &[&str] = &[
    "switch over to",
    "switch back to",
    "switch to",
    "swap to",
    "change over to",
    "change to",
    "jump over to",
    "jump to",
    "hop over to",
    "go over to",
    "go back to",
    "go to",
    "move over to",
    "move to",
    "take me back to",
    "take me to",
    "bring me to",
    "back to",
    "let me talk to",
    "i want to talk to",
    "talk to",
    "connect me to",
    "put me through to",
    "byt over till",
    "byt tillbaka till",
    "byt till",
    "vaxla over till",
    "vaxla tillbaka till",
    "vaxla till",
    "hoppa over till",
    "hoppa till",
    "ga over till",
    "ga tillbaka till",
    "ga till",
    "ta mig tillbaka till",
    "ta mig till",
    "tillbaka till",
    "lat mig prata med",
    "jag vill prata med",
    "prata med",
    "wechsel zuruck zu",
    "wechsle zuruck zu",
    "wechsel zu",
    "wechsle zu",
    "wechsel zur",
    "wechsle zur",
    "wechsel zum",
    "wechsle zum",
    "geh zu",
    "geh zur",
    "geh zum",
    "gehe zu",
    "gehe zur",
    "gehe zum",
    "bring mich zu",
    "bring mich zur",
    "bring mich zum",
    "zuruck zu",
    "zuruck zur",
    "zuruck zum",
    "verbinde mich mit",
    "sprich mit",
    "passe sur",
    "passe a",
    "passe au",
    "bascule sur",
    "bascule vers",
    "bascule a",
    "va sur",
    "va a",
    "va au",
    "retourne sur",
    "retourne a",
    "retourne au",
    "reviens sur",
    "reviens a",
    "reviens au",
    "emmene moi sur",
    "emmene moi a",
    "emmene moi au",
    "je veux parler a",
    "laisse moi parler a",
    "parle a",
    "cambia a",
    "cambia al",
    "cambiate a",
    "cambiate al",
    "pasa a",
    "pasa al",
    "ve a",
    "ve al",
    "vete a",
    "vete al",
    "vuelve a",
    "vuelve al",
    "llevame a",
    "llevame al",
    "quiero hablar con",
    "dejame hablar con",
    "habla con",
];

/// A whole utterance that asks which sessions there are, or to switch without saying to which.
const LIST: &[&str] = &[
    "which sessions do i have",
    "what sessions do i have",
    "which sessions have i got",
    "what sessions have i got",
    "what have i got open",
    "which sessions are there",
    "what sessions are there",
    "list the sessions",
    "list sessions",
    "list my sessions",
    "show me the sessions",
    "show me my sessions",
    "switch session",
    "switch sessions",
    "change session",
    "change sessions",
    "which session",
    "pick a session",
    "vilka sessioner har jag",
    "vilka sessioner finns det",
    "vilka sessioner finns",
    "lista sessionerna",
    "visa sessionerna",
    "byt session",
    "vaxla session",
    "vilken session",
    "welche sitzungen habe ich",
    "welche sitzungen hab ich",
    "welche sitzungen gibt es",
    "zeig mir die sitzungen",
    "liste die sitzungen",
    "sitzung wechseln",
    "wechsel die sitzung",
    "wechsle die sitzung",
    "welche sitzung",
    "quelles sessions ai je",
    "quelles sessions j ai",
    "quelles sont mes sessions",
    "liste les sessions",
    "montre moi les sessions",
    "change de session",
    "changer de session",
    "quelle session",
    "que sesiones tengo",
    "cuales son mis sesiones",
    "lista las sesiones",
    "muestrame las sesiones",
    "cambia de sesion",
    "cambiar de sesion",
    "que sesion",
];

/// The session in front before this one, after a verb or on its own (articles taken off).
const BACK: &[&str] = &[
    "last one",
    "previous one",
    "last session",
    "previous session",
    "one before",
    "forra",
    "forra sessionen",
    "letzte",
    "letzten",
    "vorherige",
    "vorherigen",
    "letzte sitzung",
    "vorherige sitzung",
    "precedente",
    "derniere",
    "session precedente",
    "anterior",
    "ultima",
    "sesion anterior",
];

/// "Switch back", as a whole utterance.
const BACK_ALONE: &[&str] = &[
    "switch back",
    "go back to the other session",
    "byt tillbaka",
    "vaxla tillbaka",
    "wechsel zuruck",
    "wechsle zuruck",
    "reviens a la session precedente",
    "retourne a la session precedente",
    "vuelve a la sesion anterior",
    "cambia a la sesion anterior",
];

/// "Take me there", as a whole utterance, right after another session's news.
const GO: &[&str] = &[
    "take me there",
    "go there",
    "switch there",
    "switch over",
    "let s go there",
    "lets go there",
    "go to it",
    "switch to it",
    "take me to it",
    "ta mig dit",
    "ga dit",
    "byt dit",
    "vaxla dit",
    "bring mich hin",
    "bring mich dahin",
    "geh hin",
    "geh dahin",
    "wechsel dahin",
    "wechsle dahin",
    "emmene moi la bas",
    "emmene moi",
    "va la bas",
    "allons y",
    "bascule la bas",
    "llevame alli",
    "llevame alla",
    "llevame",
    "ve alli",
    "vamos alli",
    "cambia alli",
];

/// One word that says "switch" right after news parley itself said.
const SWITCH_WORD: &[&str] = &["switch", "byt", "vaxla", "wechseln", "wechsel", "wechsle", "bascule", "change", "cambia", "cambiar"];

/// "There" after a verb: the session whose news was just said.
const THERE: &[&str] = &["there", "it", "dit", "dahin", "hin", "la bas", "alli", "alla"];

/// A word for a session, at the end of a name nobody has open: "switch to the recipes
/// session" is a request to switch, and is answered with the list.
const SESSIONISH: &[&str] =
    &["session", "window", "tab", "sessionen", "fonstret", "fliken", "sitzung", "fenster", "fenetre", "onglet", "sesion", "ventana", "pestana"];

/// Words that open a request for another session with a verb: "the other one" is taken
/// after these only, never after "in" or "for" ("in the other one, the test fails").
const TELL_VERBS: &[&str] =
    &["tell", "ask", "say to", "saga till", "sag till", "fraga", "frag", "sag", "dis a", "demande a", "dile a", "di a", "pidele a", "pregunta a"];
/// Words that open a request for someone in coding talk as often as for a session ("have
/// the other one return null"): never a delegation, whatever follows.
const NOT_TELL: &[&str] = &["have", "get", "make", "let", "be"];

/// Politeness and hesitation around the words that matter.
const AROUND: &[&str] = &[
    "claude",
    "then",
    "instead",
    "for",
    "me",
    "nu",
    "da",
    "dann",
    "jetzt",
    "maintenant",
    "ahora",
    "por",
    "favor",
    "s",
    "il",
    "te",
    "plait",
    "so",
    "alors",
    "pues",
    "bueno",
    "snalla",
    "bitte",
];

/// The folded words that matter: without the name, a greeting, or a "please" at either end.
fn core(said: &str, wake: &[String]) -> Vec<String> {
    let rest = addressed(said, wake).unwrap_or_else(|| said.to_string());
    let folded = fold(&rest);
    trimmed(&folded, AROUND).into_iter().filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The longest phrase of `list` the words open with, as the number of words it takes.
fn opens(words: &[&str], list: &[&str]) -> Option<usize> {
    list.iter().filter_map(|p| crate::jobs::opens(words, p)).max()
}

/// The open sessions whose name the words are: the name as it is, the words of it ("parley"
/// for "lab parley" and "personal parley": both), or one letter off in a name of five letters
/// or more ("shop" said as "shops" is a word, not a session). Among `among` only.
fn matching(words: &[&str], all: &[Member], among: &[usize]) -> Vec<usize> {
    let said = words.concat();
    if said.chars().count() < 2 {
        return Vec::new();
    }
    let key = |m: &Member| fold(&m.name).replace(' ', "");
    let exact: Vec<usize> = among.iter().copied().filter(|i| key(&all[*i]) == said).collect();
    if !exact.is_empty() {
        return exact;
    }
    let close = |a: &str, b: &str| a == b || (b.chars().count() >= OFF_BY_ONE && distance(a, b) <= 1);
    let part: Vec<usize> = among
        .iter()
        .copied()
        .filter(|i| {
            let name = fold(&all[*i].name);
            words.iter().all(|w| name.split(' ').any(|n| close(w, n)))
        })
        .collect();
    if !part.is_empty() {
        return part;
    }
    among
        .iter()
        .copied()
        .filter(|i| {
            let k = key(&all[*i]);
            k.chars().count() >= OFF_BY_ONE && distance(&said, &k) == 1
        })
        .collect()
}

/// The shortest name that may be heard one letter off and still be that session.
const OFF_BY_ONE: usize = 5;

/// The session whose news was said a moment ago, if it is among `among`.
fn news_of(all: &[Member], among: &[usize]) -> Option<usize> {
    let sid = fleet::news()?;
    among.iter().copied().find(|i| all[*i].sid == sid)
}

/// The session in front before, or, with none, the one other session.
fn back(all: &[Member], live: &[usize], current: Option<&str>) -> Option<usize> {
    let last = fleet::last_front();
    let others: Vec<usize> = live.iter().copied().filter(|i| Some(all[*i].sid.as_str()) != current).collect();
    others.iter().copied().find(|i| last.as_deref() == Some(all[*i].sid.as_str())).or_else(|| (others.len() == 1).then(|| others[0]))
}

/// "The other one": the one whose news was just said, or the one other session; with more
/// than one, they are named and asked about.
fn other(all: &[Member], live: &[usize], current: Option<&str>, tell: Option<String>) -> Plan {
    let others: Vec<usize> = live.iter().copied().filter(|i| Some(all[*i].sid.as_str()) != current).collect();
    let one = news_of(all, &others).or_else(|| (others.len() == 1).then(|| others[0]));
    match (one, tell) {
        (Some(i), Some(words)) => Plan::Tell(i, words),
        (Some(i), None) => Plan::Move(i),
        (None, tell) => Plan::Which { choices: others, tell, unknown: None },
    }
}

/// What a sentence said to parley asks of the sessions, by rule: None for anything else.
/// `me` is the session whose listener heard it (None for the standby). `loose` is false
/// for a sentence said without the name while Claude works: then only an open session
/// named in so many words counts ("switch to shop", "tell shop to ..."), never "the other
/// one", a list or a "yes".
pub fn read(said: &str, all: &[Member], wake: &[String], me: Option<&Session>, loose: bool) -> Option<Plan> {
    let live = fleet::ranked(all);
    let words = core(said, wake);
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let joined = w.join(" ");
    if joined.is_empty() {
        return None;
    }
    if loose && LIST.contains(&joined.as_str()) {
        return Some(Plan::Which { choices: live, tell: None, unknown: None });
    }
    if live.len() < 2 {
        return None;
    }
    let current = me.map(|s| s.sid.clone()).or_else(|| fleet::front(all).map(|i| all[i].sid.clone()));
    let current = current.as_deref();
    if loose && GO.contains(&joined.as_str()) {
        return news_of(all, &live).map(Plan::Move);
    }
    if loose && BACK_ALONE.contains(&joined.as_str()) {
        return back(all, &live, current).map(Plan::Move);
    }
    if let Some(n) = opens(&w, MOVE) {
        return aim(&w[n..], all, &live, current, me, loose);
    }
    if opens(&w, NOT_TELL).is_some() {
        return None;
    }
    tell(said, &w, all, &live, wake, me, current, loose)
}

/// The session after a verb of moving: by name, by place, or a session nobody has open.
fn aim(rest: &[&str], all: &[Member], live: &[usize], current: Option<&str>, me: Option<&Session>, loose: bool) -> Option<Plan> {
    // "The last session", "the other session": by place only with a word for a session in it.
    // "Go back to the previous one" is as often about code.
    let session_said = rest.iter().any(|w| SESSIONISH.contains(w));
    let mut name: Vec<&str> = rest.iter().copied().skip_while(|w| ARTICLES.contains(w) || SESSIONISH.contains(w)).collect();
    let joined = name.join(" ");
    if loose && session_said && BACK.contains(&joined.as_str()) {
        return back(all, live, current).map(Plan::Move);
    }
    if loose && THERE.contains(&joined.as_str()) {
        return news_of(all, live).map(Plan::Move);
    }
    if loose && session_said && OTHER.contains(&joined.as_str()) {
        return Some(other(all, live, current, None));
    }
    if OTHER.contains(&joined.as_str()) || BACK.contains(&joined.as_str()) {
        return None;
    }
    let sessionish = name.last().is_some_and(|w| SESSIONISH.contains(w));
    if name.last().is_some_and(|w| KIND.contains(w) || SESSIONISH.contains(w)) {
        name.pop();
    }
    if name.is_empty() || name.len() > 3 || crate::jobs::folder_here(&name.join(" "), all, me, true) {
        return None;
    }
    match matching(&name, all, live).as_slice() {
        [] if sessionish && loose => Some(Plan::Which { choices: live.to_vec(), tell: None, unknown: Some(name.join(" ")) }),
        [] => None,
        [one] => Some(Plan::Move(*one)),
        several => Some(Plan::Which { choices: several.to_vec(), tell: None, unknown: None }),
    }
}

/// A request for another open session: "tell shop to ...", "in shop, ...", "ask the other
/// one to ...". None for this session's own, and for a folder inside it.
#[allow(clippy::too_many_arguments)]
fn tell(said: &str, w: &[&str], all: &[Member], live: &[usize], wake: &[String], me: Option<&Session>, current: Option<&str>, loose: bool) -> Option<Plan> {
    let verb = opens(w, TELL_VERBS).is_some();
    let (hits, rest) = fleet::place(said, wake, |words, _, _| {
        let joined = words.join(" ");
        if OTHER.contains(&joined.as_str()) {
            return (loose && verb).then(Vec::new);
        }
        if crate::jobs::folder_here(&joined, all, me, true) {
            return None;
        }
        let hits = matching(words, all, live);
        (!hits.is_empty()).then_some(hits)
    })?;
    match hits.as_slice() {
        [] => Some(other(all, live, current, Some(rest))),
        [one] if Some(all[*one].sid.as_str()) == current => None,
        [one] => Some(Plan::Tell(*one, rest)),
        several => Some(Plan::Which { choices: several.to_vec(), tell: Some(rest), unknown: None }),
    }
}

/// Is it worth asking the small model about this sentence: two or more sessions open, and a
/// word in it near the name of one that is not `me`, or "the other one"? A session's own
/// name, said in that session, is not.
pub fn mentions_another(said: &str, all: &[Member], me: Option<&str>) -> bool {
    let others: Vec<&Member> = fleet::ranked(all).into_iter().map(|i| &all[i]).filter(|m| Some(m.sid.as_str()) != me).collect();
    if others.is_empty() || fleet::ranked(all).len() < 2 {
        return false;
    }
    let folded = fold(said);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    words.len() <= 30
        && (OTHER.iter().any(|o| format!(" {folded} ").contains(&format!(" {o} ")) && o.contains(' '))
            || words
                .iter()
                .any(|w| others.iter().any(|m| fold(&m.name).split(' ').any(|n| n.chars().count() >= 3 && distance(w, n) <= 2.min(n.chars().count() / 3)))))
}

/// The small model's reading of a sentence the rules did not place, when it may be about the
/// sessions (`mentions_another`) and the rules saw a sign that sessions are meant: a verb of
/// moving, a verb of telling, or a word for a session. The model confirms or refines that
/// reading, never more: words go to another session only after a verb of telling, the voice
/// moves only after a verb of moving or a word for a session. Only a name it gives that is
/// open, and not a folder here, counts.
pub fn by_lane(cfg: &Cfg, said: &str, wake: &[String], all: &[Member], me: Option<&Session>) -> Option<Plan> {
    let words = core(said, wake);
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let moving = opens(&w, MOVE).is_some();
    let telling = opens(&w, TELL_VERBS).is_some();
    let session_said = w.iter().any(|x| SESSIONISH.contains(x));
    if !(moving || telling || session_said) || !crate::lane::wanted(cfg) || !mentions_another(said, all, me.map(|s| s.sid.as_str())) {
        return None;
    }
    let live = fleet::ranked(all);
    let st = crate::standby::lane_session(all, me)?;
    let names: Vec<String> = live.iter().map(|i| all[*i].name.clone()).collect();
    let current = me.and_then(|s| all.iter().find(|m| m.sid == s.sid)).map(|m| m.name.clone());
    let budget = Duration::from_millis(cfg.num("lane_budget_ms", 200.0, 5000.0).min(1200.0) as u64);
    let found = crate::lane::target(&st, &names, current.as_deref(), said, budget)?;
    let index = |name: &str| live.iter().copied().find(|i| fold(&all[*i].name) == fold(name) && !crate::jobs::folder_here(name, all, me, true));
    let plan = match found {
        crate::lane::Aim::Move(name) if moving || session_said => Plan::Move(index(&name)?),
        crate::lane::Aim::Tell(name, words) if telling => Plan::Tell(index(&name)?, words).filter_own(all, me)?,
        crate::lane::Aim::List if moving || session_said => Plan::Which { choices: live.clone(), tell: None, unknown: None },
        _ => return None,
    };
    log(&format!("the small model read a sentence as about the sessions: {}", plan.kind()));
    Some(plan)
}

impl Plan {
    /// Words for this very session are not handed anywhere: None.
    fn filter_own(self, all: &[Member], me: Option<&Session>) -> Option<Plan> {
        match &self {
            Plan::Tell(i, _) if me.is_some_and(|s| s.sid == all[*i].sid) => None,
            _ => Some(self),
        }
    }

    /// What it is, for the log: never the words.
    pub fn kind(&self) -> &'static str {
        match self {
            Plan::Move(_) => "move the voice",
            Plan::Which { tell: Some(_), .. } => "words for a session, which one asked",
            Plan::Which { .. } => "which session, asked",
            Plan::Tell(..) => "words for another session",
            Plan::Halt(_) => "stop a session at work",
            Plan::HaltWhich(_) => "which session to stop, asked",
        }
    }

    /// Words handed to another session, now or once one is chosen.
    pub fn tells(&self) -> bool {
        matches!(self, Plan::Tell(..) | Plan::Which { tell: Some(_), .. })
    }
}

/// Right after news parley itself said ("Shop is waiting for you."), "take me there" or a
/// bare "switch" goes there. A "yes", an "okay" or a "no" is never that: it may be the answer
/// to what Claude asked, and goes where it would have gone without the news.
pub fn goes(said: &str, wake: &[String]) -> bool {
    let words = core(said, wake).join(" ");
    GO.contains(&words.as_str()) || SWITCH_WORD.contains(&words.as_str())
}

/// "Claude, stop" heard by a listener whose own session is not at work (`me`), or by the
/// standby (None): the session that is. With several at work, the one in front if it is one
/// of them; otherwise they are named and asked about. None when no other session works.
pub fn stop_plan(all: &[Member], me: Option<&str>) -> Option<Plan> {
    let working: Vec<usize> = fleet::ranked(all).into_iter().filter(|i| all[*i].state == State::Working && Some(all[*i].sid.as_str()) != me).collect();
    match working.as_slice() {
        [] => None,
        [one] => Some(Plan::Halt(*one)),
        several => match fleet::front(all).filter(|f| several.contains(f)) {
            Some(f) => Some(Plan::Halt(f)),
            None => Some(Plan::HaltWhich(several.to_vec())),
        },
    }
}

// ───────────────────────── acting on it ─────────────────────────

/// What came of a plan, for whoever heard it.
#[derive(Debug, Default)]
pub struct Done {
    /// What to say now. None when the session the voice moved to says it itself.
    pub line: Option<String>,
    /// The voice moved: the listener that heard it lets go of the microphone.
    pub moved: bool,
    /// A question was asked: the next utterance is its answer, and needs no name.
    pub asks: bool,
}

fn said(line: String) -> Done {
    Done { line: Some(line), ..Done::default() }
}

/// Do what the plan says. `me` is the session whose listener heard it, None for the
/// standby and the strip. `front`: words handed on make that session the one in front, as
/// they do from the standby; from a session's listener the voice stays.
pub fn act(cfg: &Cfg, plan: &Plan, all: &[Member], lang: Option<&str>, me: Option<&Session>, front: bool) -> Done {
    match plan {
        Plan::Move(i) => go(cfg, &all[*i], lang, me, "voice"),
        Plan::Tell(i, words) => tell_one(cfg, &all[*i], words, lang, front),
        Plan::Which { choices, tell, unknown } => ask(choices, all, tell.as_deref(), unknown.as_deref(), lang, me, 0, false),
        Plan::Halt(i) => halt_one(&all[*i], lang),
        Plan::HaltWhich(choices) => ask(choices, all, None, None, lang, me, 0, true),
    }
}

/// Stop a session at work at its next step, as "Claude, stop" said in it would (the guard
/// refuses its next tool call, hooks.rs). The voice stays where it is.
fn halt_one(m: &Member, lang: Option<&str>) -> Done {
    let Some(st) = m.session() else { return Done::default() };
    let _ = crate::os::touch(&st.path("halt"));
    log("a session at work was asked by voice to stop at its next step");
    said(say(lang, STOPPING).replace("{n}", &m.name))
}

/// Move the voice to `m`. `via` says who asked, for the log and the record.
pub fn go(cfg: &Cfg, m: &Member, lang: Option<&str>, me: Option<&Session>, via: &str) -> Done {
    // Heard by this very session's listener: it is in front from now on, and listens on.
    if me.is_some_and(|s| s.sid == m.sid) {
        let all = fleet::members();
        let was = fleet::front(&all).is_some_and(|i| all[i].sid == m.sid);
        fleet::set_front(&m.sid);
        return said(say(lang, if was { ALREADY } else { MOVED }).replace("{n}", &m.name));
    }
    if m.alive == Some(false) {
        log("the session asked for was closed in Claude Code: the voice stays");
        return said(t(lang, Msg::Gone).replace("{}", &m.name));
    }
    let Some(st) = m.session() else { return Done::default() };
    let working = st.working() || m.state == State::Working;
    if !working && !m.present() {
        log("the session asked for has no way in (no strip, and Claude is not at work): the voice stays");
        return said(t(lang, Msg::Unreachable).replace("{}", &m.name));
    }
    crate::standby::restore(m, cfg, via);
    fleet::set_front(&m.sid);
    fleet::used();
    close_pickers();
    let line = receipt(m, lang);
    if m.state == State::Finished {
        fleet::seen(&st); // its news is in the receipt
    }
    if let Some(l) = lang {
        let _ = fs::write(st.path("lang"), l);
    }
    log(&format!("the voice moved to another session ({via}){}", if working { ", which works: its next step listens" } else { ", with a floor of its own" }));
    if working {
        return Done { line: Some(line), moved: true, asks: false };
    }
    crate::live::detach("floor", &json!({ "sid": st.sid, "say": line, "lang": lang }), |_| {});
    Done { line: None, moved: true, asks: false }
}

/// Words for one session, by its door (fleet.rs, `deliver`), and a receipt that names it.
fn tell_one(cfg: &Cfg, m: &Member, words: &str, lang: Option<&str>, front: bool) -> Done {
    if m.alive == Some(false) {
        return said(t(lang, Msg::Gone).replace("{}", &m.name));
    }
    if m.voice != fleet::Voice::On {
        crate::standby::restore(m, cfg, "voice");
    }
    let door = fleet::deliver(m, words, front);
    fleet::used();
    log(&format!("words by voice went to another session ({door:?}){}", if front { "" } else { ", and the voice stayed" }));
    match door {
        Door::None => said(t(lang, Msg::Unreachable).replace("{}", &m.name)),
        _ => said(t(lang, Msg::OnIt).replace("{}", &crate::standby::capital(&m.name))),
    }
}

fn ask_path() -> std::path::PathBuf {
    state_dir().join("front.ask")
}

/// Name the choices and ask which, keeping what is needed for the answer.
#[allow(clippy::too_many_arguments)]
fn ask(choices: &[usize], all: &[Member], tell: Option<&str>, unknown: Option<&str>, lang: Option<&str>, me: Option<&Session>, tries: u64, halt: bool) -> Done {
    match choices {
        [] => return said(t(lang, Msg::NoSession).to_string()),
        [one] if halt => return halt_one(&all[*one], lang),
        [one] if tell.is_none() && unknown.is_none() => return said(say(lang, ALONE).replace("{n}", &all[*one].name)),
        _ => {}
    }
    let asked = json!({
        "at": now_ms(),
        "sids": choices.iter().map(|i| all[*i].sid.clone()).collect::<Vec<_>>(),
        "tell": tell,
        "halt": halt,
        "tries": tries,
        "lang": lang,
        "sid": me.map(|s| s.sid.clone()).unwrap_or_default(),
    });
    if let Ok(mut f) = crate::os::private_file(&ask_path(), false) {
        let _ = f.write_all(asked.to_string().as_bytes());
    }
    log(&format!("asked which session, of {}", choices.len()));
    Done { line: Some(which_line(choices, all, unknown, lang)), moved: false, asks: true }
}

// ───────────────────────── the answer to "Which one?" ─────────────────────────

fn asked_now() -> Option<Value> {
    fs::read_to_string(ask_path()).ok().and_then(|s| serde_json::from_str(&s).ok())
}

/// Is "Which one?" waiting for its answer, asked less than `ANSWER_FOR` ago?
fn asking() -> bool {
    asked_now().is_some_and(|a| now_ms().saturating_sub(a["at"].as_u64().unwrap_or(0)) < ANSWER_FOR.as_millis() as u64)
}

/// May the listener of `caller` take this question's answer: one it asked, or one the
/// standby asked? The standby (`None`) takes only its own: a question a session's listener
/// asked is that listener's, and lapses with it (new_project.rs keeps the same rule).
fn takes(asked: &Value, caller: Option<&str>) -> bool {
    let owner = asked["sid"].as_str().unwrap_or("");
    owner.is_empty() || caller == Some(owner)
}

/// Is "Which one?" open for this session's listener to answer?
pub fn asked_here(sid: &str) -> bool {
    asking() && asked_now().is_some_and(|a| takes(&a, Some(sid)))
}

/// Is "Which one?" open for the standby to answer? It then lets an utterance without the
/// name through, as that answer and nothing else.
pub fn standby_asking() -> bool {
    asking() && asked_now().is_some_and(|a| takes(&a, None))
}

/// Words that were to be handed on and were not: kept, held back, in the record of the
/// session that heard them, where "you missed that" still reaches them.
fn keep_held(cfg: &Cfg, asked: &Value, why: &str) {
    let (Some(words), Some(st)) = (asked["tell"].as_str(), asked["sid"].as_str().and_then(Session::new)) else { return };
    crate::record::room(&st, cfg, words, why);
}

/// "Which one?" went unanswered: nothing is done. Noticed by the session that asked
/// (`sid`), or by the standby (None), which also clears one whose listener has gone. True
/// when it lapsed just now.
pub fn lapsed(cfg: &Cfg, sid: Option<&str>) -> bool {
    let Some(asked) = asked_now() else { return false };
    let mine = sid.is_none_or(|me| asked["sid"].as_str().is_none_or(|s| s.is_empty() || s == me));
    if !mine || asking() || fs::remove_file(ask_path()).is_err() {
        return false;
    }
    log("\"which session?\" had no answer: nothing was done");
    keep_held(cfg, &asked, "no session was chosen for it");
    true
}

/// The choice an answer names by rule: a name, "the other one", or a place in the list.
fn chosen(answer: &str, wake: &[String], all: &[Member], choices: &[usize], current: Option<&str>) -> Option<usize> {
    let words = core(answer, wake);
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let from = opens(&w, MOVE).unwrap_or(0);
    let mut name: Vec<&str> = w[from..].iter().copied().skip_while(|x| ARTICLES.contains(x) || SESSIONISH.contains(x)).collect();
    if OTHER.contains(&name.join(" ").as_str()) {
        let others: Vec<usize> = choices.iter().copied().filter(|i| Some(all[*i].sid.as_str()) != current).collect();
        return (others.len() == 1).then(|| others[0]);
    }
    if name.last().is_some_and(|x| KIND.contains(x) || SESSIONISH.contains(x)) {
        name.pop();
    }
    if let [one] = matching(&name, all, choices).as_slice() {
        return Some(*one);
    }
    let labels: Vec<String> = choices.iter().map(|i| fold(&all[*i].name)).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    route::choose(answer, &labels, false, wake).first().map(|p| choices[*p])
}

/// The next thing heard after "Which one?", when it is the answer: what came of it. None
/// when no question is open here, when it lapsed, and when the words are something else
/// (they then go where they would have gone).
pub fn answer(cfg: &Cfg, heard: &str, wake: &[String], lang: Option<&str>, me: Option<&Session>) -> Option<Done> {
    let asked = asked_now()?;
    if !takes(&asked, me.map(|st| st.sid.as_str())) {
        return None;
    }
    let _ = fs::remove_file(ask_path());
    let lang = lang.or_else(|| asked["lang"].as_str().and_then(crate::text::lang2));
    if now_ms().saturating_sub(asked["at"].as_u64().unwrap_or(0)) > ANSWER_FOR.as_millis() as u64 {
        log("\"which session?\" was not answered in time: nothing was done");
        keep_held(cfg, &asked, "no session was chosen for it");
        return None;
    }
    let words = addressed(heard, wake).unwrap_or_else(|| heard.to_string());
    if crate::new_project::cancelled(&words) {
        log("\"which session?\" was answered with never mind");
        keep_held(cfg, &asked, "dropped at the user's word");
        return Some(said(say(lang, CANCELLED).to_string()));
    }
    let all = fleet::members();
    let choices: Vec<usize> =
        asked["sids"].as_array().into_iter().flatten().filter_map(|s| all.iter().position(|m| Some(m.sid.as_str()) == s.as_str() && m.live())).collect();
    let current = me.map(|s| s.sid.clone()).or_else(|| fleet::front(&all).map(|i| all[i].sid.clone()));
    let tries = asked["tries"].as_u64().unwrap_or(0);
    let tell = asked["tell"].as_str().map(str::to_string);
    let n = fold(&words).split(' ').filter(|w| !w.is_empty()).count();
    let mut pick = chosen(&words, wake, &all, &choices, current.as_deref());
    if pick.is_none() && n > ANSWER_WORDS {
        log("\"which session?\" got something else said: it goes on as it was");
        keep_held(cfg, &asked, "no session was chosen for it");
        return None;
    }
    if pick.is_none() {
        let names: Vec<String> = choices.iter().map(|i| all[*i].name.clone()).collect();
        let question = which_line(&choices, &all, None, lang);
        pick = crate::lane::pick(cfg, me, &question, &names, &words).map(|p| choices[p]);
    }
    // Nothing to hand on, and no choice in it: the words were for the session, as if nothing
    // had been asked, and the question ends.
    if pick.is_none() && tell.is_none() {
        log("\"which session?\" got something else said: it goes on as it was");
        return None;
    }
    let Some(i) = pick else {
        if tries < TRIES && !choices.is_empty() {
            log("\"which session?\" got an answer parley could not read: asked again");
            let again = ask(&choices, &all, tell.as_deref(), None, lang, me, tries + 1, false);
            return Some(Done { line: again.line.map(|l| format!("{} {l}", t(lang, Msg::NotCaught))), ..again });
        }
        log("\"which session?\" got no answer parley could read, asked again and again: nothing was done");
        keep_held(cfg, &asked, "no session was chosen for it");
        return Some(said(say(lang, GAVE_UP).to_string()));
    };
    log("\"which session?\" was answered");
    Some(match tell {
        Some(words) => tell_one(cfg, &all[i], &words, lang, me.is_none()),
        None if asked["halt"] == true => halt_one(&all[i], lang),
        None => go(cfg, &all[i], lang, me, "voice"),
    })
}

// ───────────────────────── the strip's list ─────────────────────────

/// The strip's list of sessions, open or closed (`<session>.picker`: when it was opened, or
/// 0). Opened from the strip itself in the fullscreen layout, through `parley switch
/// <session> sessions` from a link on the main screen.
pub fn toggle_picker(st: &Session) {
    let open = fs::read_to_string(st.path("picker")).ok().and_then(|s| s.trim().parse::<u64>().ok()).is_some_and(|at| now_ms().saturating_sub(at) < 30_000);
    let _ = fs::write(st.path("picker"), if open { "0".to_string() } else { now_ms().to_string() });
}

/// Every strip's list closes: the voice has moved.
fn close_pickers() {
    for m in fleet::members() {
        if let Some(st) = m.session().filter(|st| st.path("picker").exists()) {
            let _ = fs::write(st.path("picker"), "0");
        }
    }
}

/// A row of the strip's list was clicked (`parley switch <session> front`): the voice moves
/// there as it does by voice, and whatever listens now lets go. Nobody heard this, so the
/// receipt is said here when the session moved to has no floor to say it.
pub fn click(st: &Session, cfg: &Cfg) {
    let all = fleet::members_checked(cfg);
    let Some(m) = all.iter().find(|m| m.sid == st.sid) else { return };
    let lang = cfg.fixed_lang().or_else(|| st.lang()).or_else(crate::standby::lang);
    let done = go(cfg, m, lang, None, "strip");
    if done.moved && done.line.is_some() {
        crate::hooks::ask_to_yield(None);
    }
    if let Some(line) = done.line {
        let _voice = crate::hooks::Lock::wait(crate::hooks::VOICE, crate::hooks::VOICE_WAIT);
        crate::engines::speak(cfg, &mut None, &line, lang, &mut crate::stopping);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::Voice;

    fn member(sid: &str, name: &str, state: State) -> Member {
        Member {
            sid: sid.to_string(),
            cwd: format!("/nowhere/{}", name.replace(' ', "-")),
            name: name.to_string(),
            voice: Voice::On,
            state,
            asked: Some(now_ms()),
            replied: None,
            waiting_since: None,
            here: Some(now_ms()),
            surface: "terminal".to_string(),
            fullscreen: None,
            alive: Some(true),
        }
    }

    fn me() -> Session {
        Session::new("a").unwrap()
    }

    fn sessions() -> Vec<Member> {
        vec![member("a", "parley", State::Working), member("b", "shop", State::Waiting(false)), member("c", "recipes", State::Idle)]
    }

    #[test]
    fn moving_the_voice_is_read_in_five_languages_and_needs_an_open_session() {
        let wake = vec!["claude".to_string()];
        let all = sessions();
        let read = |s: &str| super::read(s, &all, &wake, Some(&me()), true);
        for (said, to) in [
            ("Claude, switch to shop.", 1),
            ("go to the shop session", 1),
            ("talk to shop please", 1),
            ("take me to the recipes one", 2),
            ("switch over to recipe", 2),
            ("byt till shop", 1),
            ("ta mig till recipes", 2),
            ("wechsle zu shop", 1),
            ("geh zur recipes sitzung", 2),
            ("passe à shop", 1),
            ("emmène-moi sur recipes", 2),
            ("cambia a shop", 1),
            ("llévame a la sesión recipes", 2),
        ] {
            assert_eq!(read(said), Some(Plan::Move(to)), "{said}");
        }
        for not in [
            "switch to the main branch",
            "go to the settings page",
            "change to tabs",
            "vuelve a ejecutar los tests",
            "talk to me about the cache",
            "switch to it",
            // The owner's own coding talk: the words stay with this session.
            "go back to the previous one",
            "take me back to the last one",
            "switch to the other one",
            "switch over to shopp",
            "have the other one return null instead",
            "get shop to run the tests",
            "make the other one faster",
        ] {
            assert_eq!(read(not), None, "{not}");
        }
        // A session nobody has open, called a session: the list, with that said first.
        assert!(matches!(read("switch to the notes session"), Some(Plan::Which { unknown: Some(n), .. }) if n == "notes"));
    }

    #[test]
    fn the_list_the_other_one_and_two_that_fit_are_asked_about() {
        let wake = vec!["claude".to_string()];
        let all = sessions();
        let read = |s: &str| super::read(s, &all, &wake, Some(&me()), true);
        for list in [
            "which sessions do I have?",
            "switch session",
            "vilka sessioner har jag",
            "welche Sitzungen habe ich",
            "quelles sessions ai-je",
            "¿qué sesiones tengo?",
        ] {
            assert!(matches!(read(list), Some(Plan::Which { tell: None, unknown: None, .. })), "{list}");
        }
        // Three open: "the other session" is not plain, and the two others are named.
        assert_eq!(read("switch to the other session"), Some(Plan::Which { choices: vec![1, 2], tell: None, unknown: None }));
        let two = vec![member("a", "parley", State::Idle), member("b", "shop", State::Idle)];
        assert_eq!(super::read("go to the other session", &two, &wake, Some(&me()), true), Some(Plan::Move(1)));
        assert_eq!(super::read("byt till den andra sessionen", &two, &wake, Some(&me()), true), Some(Plan::Move(1)));
        assert_eq!(super::read("go to the other one", &two, &wake, Some(&me()), true), None, "a bare \"the other one\" is as often code");
        let twins = vec![member("a", "shop", State::Idle), member("b", "lab parley", State::Idle), member("c", "personal parley", State::Working)];
        assert!(matches!(super::read("switch to parley", &twins, &wake, Some(&me()), true), Some(Plan::Which { choices, .. }) if choices.len() == 2));
        assert_eq!(super::read("switch to lab parley", &twins, &wake, Some(&me()), true), Some(Plan::Move(1)));
    }

    #[test]
    fn words_for_another_session_name_it_and_a_session_never_hands_words_to_itself() {
        let wake = vec!["claude".to_string()];
        let all = sessions();
        let read = |s: &str, loose: bool| super::read(s, &all, &wake, Some(&me()), loose);
        assert_eq!(read("tell shop to run the tests", true), Some(Plan::Tell(1, "run the tests".into())));
        assert_eq!(read("in recipes, bump the version", false), Some(Plan::Tell(2, "bump the version".into())));
        assert_eq!(read("säg till shop att köra testerna", true), Some(Plan::Tell(1, "köra testerna".into())));
        assert_eq!(read("tell parley to run the tests", true), None, "this session's own");
        assert_eq!(read("in the other one, the test fails", true), None, "\"the other one\" after a verb only");
        assert!(matches!(read("ask the other one to deploy", true), Some(Plan::Which { tell: Some(w), .. }) if w == "deploy"));
        assert_eq!(read("ask the other one to deploy", false), None, "said without the name while Claude works");
        assert_eq!(read("have the other one return null instead", true), None, "\"have\" is no verb of telling");
        assert_eq!(read("have shop run the tests", true), None);
        assert_eq!(read("switch to shop", false), Some(Plan::Move(1)), "a name said in so many words is enough");
        assert_eq!(read("which sessions do I have", false), None);
    }

    #[test]
    fn a_name_that_is_a_folder_here_or_one_letter_off_one_leaves_the_words_here() {
        let wake = vec!["claude".to_string()];
        let dir = std::env::temp_dir().join(format!("parley-front-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        let mut all = vec![member("a", "parley", State::Idle), member("b", "tests", State::Idle), member("c", "app", State::Idle)];
        all[0].cwd = dir.display().to_string();
        let read = |s: &str| super::read(s, &all, &wake, Some(&me()), true);
        assert_eq!(read("in test, mock the clock"), None, "nearly the tests folder here");
        assert_eq!(read("in tests, mock the clock"), None, "the tests folder here");
        assert_eq!(read("tell app to add a test"), Some(Plan::Tell(2, "add a test".into())), "a session named as such");
        assert_eq!(read("add a test"), None);
        assert_eq!(read("in apps, add a test"), None, "one letter off a short name is a word, not a session");
        std::fs::remove_dir_all(&dir).unwrap();
        let elsewhere = vec![member("a", "parley", State::Idle), member("b", "tests", State::Idle)];
        assert_eq!(
            super::read("in tests, mock the clock", &elsewhere, &wake, Some(&me()), true),
            Some(Plan::Tell(1, "mock the clock".into())),
            "no such folder here"
        );
    }

    #[test]
    fn stop_with_this_session_not_at_work_is_for_the_one_that_is() {
        let all = vec![member("a", "parley", State::Idle), member("b", "shop", State::Working), member("c", "recipes", State::Idle)];
        assert_eq!(stop_plan(&all, Some("a")), Some(Plan::Halt(1)));
        assert_eq!(stop_plan(&all, Some("b")), None, "its own stop is its own listener's");
        let idle = vec![member("a", "parley", State::Idle), member("b", "shop", State::Idle)];
        assert_eq!(stop_plan(&idle, Some("a")), None, "nothing at work: the words go on as before");
        let several = vec![member("a", "parley", State::Idle), member("b", "shop", State::Working), member("c", "recipes", State::Working)];
        assert!(
            matches!(stop_plan(&several, Some("a")), Some(Plan::HaltWhich(c)) if c.len() == 2) || matches!(stop_plan(&several, Some("a")), Some(Plan::Halt(_)))
        );
    }

    #[test]
    fn the_list_names_each_session_with_its_state_and_counts_the_rest() {
        let all = sessions();
        assert_eq!(which_line(&[0, 1], &all, None, None), "You have parley, which is working, and shop, which is waiting for you. Which one?");
        assert_eq!(
            which_line(&[1, 2], &all, Some("notes"), Some("sv")),
            "Ingen öppen session heter notes. Du har shop, som väntar på dig, och recipes, som är ledig. Vilken?"
        );
        let many: Vec<Member> = (0..6).map(|i| member(&format!("s{i}"), &format!("lab {i}"), State::Idle)).collect();
        assert!(listed(&[0, 1, 2, 3, 4, 5], &many, None).ends_with("lab 3, which is free, and 2 more."), "{}", listed(&[0, 1, 2, 3, 4, 5], &many, None));
        let mut done = member("b", "shop", State::Finished);
        done.replied = Some((now_ms(), "All green, the tests pass".into()));
        assert_eq!(receipt(&done, None), "You're with shop now. It finished: All green, the tests pass.");
        assert_eq!(receipt(&member("c", "recipes", State::Idle), Some("de")), "Du sprichst jetzt mit recipes.");
        for row in SAYS {
            assert!(row.iter().all(|s| !s.is_empty() && !s.contains('—')));
        }
        for row in ITEM {
            assert!(row.iter().all(|s| s.starts_with("{n}, ") && !s.contains('—')));
        }
    }

    #[test]
    fn an_answer_is_a_name_a_place_in_the_list_or_the_other_one() {
        let wake = vec!["claude".to_string()];
        let all = sessions();
        let pick = |s: &str| chosen(s, &wake, &all, &[1, 2], Some("a"));
        assert_eq!(pick("shop"), Some(1));
        assert_eq!(pick("the recipes one, please"), Some(2));
        assert_eq!(pick("switch to shop"), Some(1));
        assert_eq!(pick("the second one"), Some(2));
        assert_eq!(pick("den första"), Some(1));
        assert_eq!(pick("well I don't know"), None);
        assert_eq!(chosen("the other one", &wake, &all, &[0, 1], Some("a")), Some(1));
        assert!(goes("take me there", &wake) && goes("switch", &wake) && goes("ta mig dit", &wake) && goes("llévame allí", &wake));
        for not in ["run the tests", "yes", "okay", "no", "ja", "sure"] {
            assert!(!goes(not, &wake), "{not}: it goes where it would have gone without the news");
        }
    }
}
