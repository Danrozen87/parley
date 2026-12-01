//! Who is this for? Pure rules that sort what the microphone heard while Claude works.
//!
//! One principle carries the table: **what changes Claude's work needs its name; a side
//! question does not.** A podcast or a television can therefore never steer, queue or stop
//! anything, and the worst a stray "by the way" can do is get an answer read aloud.
//!
//!   "By the way, <a question>"         aside   answered aloud, Claude is not touched
//!   "By the way." (then a pause)       arm     "Go ahead", and the next sentence is asked
//!   "Claude, ..."                      steer   delivered at Claude's next step
//!   "Claude, when you're done, ..."    queue   held until the turn ends
//!   "Claude, stop" / "Claude, wait"    stop    Claude's next tool call is refused
//!   anything else                      ignore
//!
//! "By the way" counts only at the start of a sentence (after at most two fillers such as
//! "so" or "oh"), and only for a question. "Claude, by the way, <an instruction>" is routed
//! as if the cue were not there; without the name, a by-the-way statement is room talk.
//!
//! Everything here is a function of the transcript alone: no network, no clock, no state.
//! All phrase lists are in folded form (`text::fold`): lowercase, no accents, no punctuation.

use crate::text::{self, fold, word_count};

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// Not addressed to parley or Claude.
    Ignore,
    /// Just the name: the next sentence is taken as addressed.
    Arm,
    /// Just "by the way": the next sentence, if it is a question, is the side question.
    ArmAside,
    /// For Claude, now.
    Steer(String),
    /// For Claude, when this turn has ended.
    Queue(String),
    /// A side question for the fast model.
    Aside(String),
    /// Halt at the next step.
    Stop,
}

impl Route {
    pub fn name(&self) -> &'static str {
        match self {
            Route::Ignore => "ignore",
            Route::Arm | Route::ArmAside => "arm",
            Route::Steer(_) => "steer",
            Route::Queue(_) => "queue",
            Route::Aside(_) => "aside",
            Route::Stop => "stop",
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Routed {
    pub route: Route,
    /// What was said, without the name it was addressed with.
    pub rest: String,
    /// Spoken to Claude by name (or right after the name alone).
    pub addressed: bool,
    /// Addressed, but with no explicit cue and the shape of a question or a "later": the
    /// rule says steer, and the fast model may be asked for a second opinion.
    pub unsure: bool,
}

/// Words people put before a name, and that recognisers keep.
const GREET: &[&str] =
    &["hey", "hi", "ok", "okay", "okej", "hej", "hallo", "halla", "hola", "oye", "salut", "dis", "so", "and", "och", "du", "yo", "please", "um", "uh"];

/// Spellings of the name that are also ordinary words. They count as the name only where the
/// sentence shows it: a comma after them, a greeting before them, or a command right behind.
const WEAK: &[&str] = &["cloud", "clawed", "clouds", "clod"];

/// How recognisers write the name on a short "Claude?" when they miss it. Taken only at the
/// start of a sentence, and as weak: a pause, a greeting or a command must follow.
const MISHEARD: &[&str] = &["clawd", "klawd", "klaude", "glaude", "clowd", "claudy", "claudi", "clade", "kloud", "klode"];

/// Words one letter away from a spelling of the name that are ordinary words, and so are
/// never taken for it.
const NOT_NAMES: &[&str] = &[
    "close", "closed", "clause", "clouds", "cloudy", "clout", "claws", "clued", "glaud", "klaus", "claus", "clara", "claire", "clark", "claudia", "claudio",
    "chloe",
];

/// Levenshtein distance, for short words.
pub fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let here = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != cb)).min(row[j] + 1).min(here + 1);
            prev = here;
        }
    }
    row[b.len()]
}

/// A word that is near enough to the name to be it, misheard: one letter off a spelling of
/// five letters or more, or a known mishearing.
fn near_name(word: &str, wake: &[String]) -> bool {
    let w = fold(word);
    !w.contains(' ')
        && !NOT_NAMES.contains(&w.as_str())
        && !wake.contains(&w)
        && (MISHEARD.contains(&w.as_str()) || (w.chars().count() >= 5 && wake.iter().any(|k| k.chars().count() >= 5 && distance(&w, k) == 1)))
}

/// Greetings that, with something name-like after them in a short utterance, are someone
/// trying to reach Claude: "hey Lord", "hej Klod?", "hello, Cloth".
const HELLO: &[&str] = &["hey", "hi", "hello", "hej", "hallo", "halla", "hola", "salut", "ok", "okay", "okej"];

/// "Hey" and a word within two letters of a spelling of the name, and at most one more word:
/// the name alone, misheard. It arms the floor and sends nothing.
fn hello_name(text: &str, wake: &[String]) -> bool {
    let folded = fold(text);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    (2..=3).contains(&words.len())
        && HELLO.contains(&words[0])
        && words[1..].iter().any(|w| w.chars().count() >= 4 && !NOT_NAMES.contains(w) && wake.iter().any(|k| distance(w, k) <= 2))
        && words[1..].iter().all(|w| HELLO.contains(w) || wake.iter().any(|k| distance(w, k) <= 2))
}

/// After the name without a comma, these mean it is being talked about, not talked to:
/// "Claude is good at this", "cloud providers", "Claude code".
const ABOUT: &[&str] = &[
    "is",
    "was",
    "has",
    "had",
    "can",
    "could",
    "will",
    "would",
    "does",
    "did",
    "said",
    "says",
    "isn",
    "wasn",
    "doesn",
    "didn",
    "won",
    "and",
    "or",
    "are",
    "were",
    "code",
    "ai",
    "opus",
    "sonnet",
    "haiku",
    "just",
    "really",
    "still",
    "already",
    "actually",
    "might",
    "may",
    "must",
    "should",
    "seems",
    "looks",
    "thinks",
    "knows",
    "wrote",
    "made",
    "got",
    "gets",
    "goes",
    "went",
    "keeps",
    "needs",
    "wants",
    "uses",
    "used",
    "tends",
    "makes",
    "writes",
    "itself",
    "providers",
    "provider",
    "computing",
    "services",
    "service",
    "storage",
    "functions",
    "function",
    "costs",
    "cost",
    "platform",
    "platforms",
    "native",
    "based",
    "infrastructure",
    "security",
    "migration",
    "bill",
    "team",
    "ar",
    "har",
    "hade",
    "kan",
    "kunde",
    "ska",
    "skulle",
    "sa",
    "sager",
    "eller",
    "ist",
    "war",
    "hat",
    "hatte",
    "kann",
    "wird",
    "sagte",
    "sagt",
    "und",
    "oder",
    "est",
    "etait",
    "peut",
    "dit",
    "et",
    "es",
    "era",
    "puede",
    "dijo",
    "dice",
];

/// "Claude can you ..." is still talking to it: a verb from ABOUT followed by one of these.
const YOU: &[&str] = &["you", "we", "i", "du", "ni", "vi", "jag", "tu", "vous", "ce", "wir", "ich", "usted"];

const ASIDE: &[&str] = &[
    "by the way",
    "btw",
    "quick question",
    "a quick question",
    "one quick question",
    "side question",
    "just a question",
    "just wondering",
    "just curious",
    "one more thing",
    "while i think of it",
    "while i m thinking of it",
    "before i forget",
    "incidentally",
    "on a side note",
    "side note",
    "forresten",
    "apropa",
    "apropa det",
    "en snabb fraga",
    "snabb fraga",
    "bara en fraga",
    "en fraga bara",
    "en sak bara",
    "en sak till",
    "medan jag kommer ihag det",
    "innan jag glommer",
    "jag undrar bara",
    "bara en undran",
    "ubrigens",
    "kurze frage",
    "eine kurze frage",
    "nur eine frage",
    "nebenbei",
    "nebenbei gefragt",
    "apropos",
    "bevor ich es vergesse",
    "mal eben",
    "au fait",
    "au passage",
    "a propos",
    "petite question",
    "une petite question",
    "question rapide",
    "une question rapide",
    "juste une question",
    "avant que j oublie",
    "por cierto",
    "a proposito",
    "una pregunta rapida",
    "pregunta rapida",
    "una pregunta",
    "solo una pregunta",
    "antes de que se me olvide",
];

/// "After this turn", said to Claude in the second person. At the start or the end of a sentence.
const LATER_YOU: &[&str] = &[
    "when you re done",
    "when you are done",
    "when youre done",
    "when you re finished",
    "when you are finished",
    "once you re done",
    "once you are done",
    "once you re finished",
    "after you re done",
    "after you are done",
    "when you finish",
    "after you finish",
    "nar du ar klar",
    "nar du ar fardig",
    "nar du blir klar",
    "wenn du fertig bist",
    "sobald du fertig bist",
    "quand tu as fini",
    "quand tu auras fini",
    "une fois que tu as fini",
    "quand vous avez fini",
    "cuando termines",
    "cuando acabes",
    "cuando hayas terminado",
];

/// The same meaning in fewer words. Too common to count anywhere but the edges of a sentence.
const LATER: &[&str] = &[
    "after this",
    "after that",
    "afterwards",
    "afterward",
    "later",
    "later on",
    "efter det har",
    "efter det",
    "efterat",
    "senare",
    "sen",
    "danach",
    "spater",
    "apres ca",
    "apres",
    "ensuite",
    "plus tard",
    "despues",
    "despues de esto",
    "luego",
    "mas tarde",
];

const STOP: &[&str] = &[
    "stop",
    "stop it",
    "stop that",
    "stop there",
    "stop right there",
    "stop everything",
    "stop working",
    "wait",
    "wait a second",
    "wait a sec",
    "wait a moment",
    "wait a minute",
    "hold on",
    "hang on",
    "pause",
    "halt",
    "abort",
    "stopp",
    "stoppa",
    "stanna",
    "sluta",
    "vanta",
    "vanta lite",
    "vanta en sekund",
    "avbryt",
    "pausa",
    "warte",
    "warte mal",
    "warte kurz",
    "moment",
    "moment mal",
    "abbrechen",
    "anhalten",
    "arrete",
    "arrete toi",
    "arretez",
    "attends",
    "attends une seconde",
    "para",
    "espera",
    "espera un momento",
    "detente",
    "alto",
];

/// Politeness and hesitation around a command; never part of its meaning.
const FILLER: &[&str] =
    &["please", "now", "ok", "okay", "okej", "hey", "thanks", "tack", "snalla", "bitte", "danke", "merci", "gracias", "um", "uh", "oh", "well", "just"];

/// Trim filler words (and any in `more`) from both ends.
pub fn trimmed<'a>(folded: &'a str, more: &[&str]) -> Vec<&'a str> {
    let filler = |w: &&str| FILLER.contains(w) || more.contains(w);
    let mut words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    while words.len() > 1 && words.first().is_some_and(filler) {
        words.remove(0);
    }
    while words.len() > 1 && words.last().is_some_and(filler) {
        words.pop();
    }
    words
}

/// Is the whole utterance one of these phrases, give or take a "please"? The strictest
/// match there is: no phrase can trigger from inside an ordinary sentence.
fn whole(folded: &str, phrases: &[&str], more: &[&str]) -> bool {
    let said = trimmed(folded, more).join(" ");
    phrases.contains(&folded) || phrases.contains(&said.as_str())
}

/// The cue the sentence opens with, as the number of words it takes.
fn opens_with(folded: &str, cues: &[&str]) -> Option<usize> {
    let padded = format!("{folded} ");
    cues.iter().filter(|c| padded.starts_with(&format!("{c} "))).map(|c| c.split(' ').count()).max()
}

fn closes_with(folded: &str, cues: &[&str]) -> bool {
    let padded = format!(" {folded}");
    cues.iter().any(|c| padded.ends_with(&format!(" {c}")) && folded.len() > c.len())
}

/// The original words from folded word `n` on: what follows a cue.
pub fn after_words(text: &str, n: usize) -> String {
    let mut seen = 0;
    for word in text.split_whitespace() {
        if seen >= n {
            let at = word.as_ptr() as usize - text.as_ptr() as usize;
            return text[at..].trim_start_matches([',', '.', ':', ';', '!', '?', '-', '–', '—', ' ']).trim().to_string();
        }
        seen += word_count(word);
    }
    String::new()
}

/// Does the sentence name Claude, the near misses of the name included?
pub fn named(text: &str, wake: &[String]) -> bool {
    addressed(text, wake).is_some()
}

/// "Claude, stop": the name, and nothing but a stop word after it. Heard where nothing works,
/// it is for the session that does (front.rs, `stop_plan`).
pub fn bare_stop(text: &str, wake: &[String]) -> bool {
    addressed(text, wake).is_some_and(|rest| is_stop(&rest))
}

/// Nothing but a stop word ("stop", "wait", "stopp", "arrête", ...).
pub fn is_stop(rest: &str) -> bool {
    whole(&fold(rest), STOP, &["no", "nej", "nein", "non"])
}

/// Said to Claude by its name, plainly: one of the names in `wake_words` as it is written,
/// never a near miss or a word that is also an ordinary word ("cloud"). The one sign that
/// gets a word back while the microphone is switched off (listen.rs).
pub fn clearly_named(text: &str, wake: &[String]) -> bool {
    addressed(text, wake).is_some() && text.split_whitespace().any(|w| wake.contains(&fold(w)) && !WEAK.contains(&fold(w).as_str()))
}

/// Was the sentence spoken to Claude by name? Returns what follows the name (or, for a name
/// at the very end, what comes before it).
pub fn addressed(text: &str, wake: &[String]) -> Option<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let is_name = |w: &str| wake.contains(&fold(w));
    let ends_clause = |w: &str| w.ends_with([',', '.', ':', ';', '!', '?', '…', '-', '–', '—']);
    let mut i = 0;
    while i < 2 && i + 1 < words.len() && GREET.contains(&fold(words[i]).as_str()) {
        i += 1;
    }
    // At the very start, a near miss counts too, as a weak spelling: short utterances are
    // where recognisers miss the name most.
    let near = i <= 1 && words.get(i).is_some_and(|w| near_name(w, wake));
    if words.get(i).is_some_and(|w| is_name(w)) || near {
        let (greeted, weak) = (i > 0, near || WEAK.contains(&fold(words[i]).as_str()));
        let rest = words[i + 1..].join(" ");
        let next: Vec<String> = fold(&rest).split(' ').take(2).map(str::to_string).collect();
        let about = next.first().is_some_and(|n| ABOUT.contains(&n.as_str())) && !next.get(1).is_some_and(|n| YOU.contains(&n.as_str()));
        let commanded = || whole(&fold(&rest), STOP, &[]) || [ASIDE, LATER_YOU].iter().any(|cues| opens_with(&fold(&rest), cues).is_some());
        let vocative = rest.is_empty() || ends_clause(words[i]) || (!about && (greeted || !weak)) || (weak && commanded());
        if vocative {
            return Some(rest.trim_start_matches([',', '.', ':', ';', '!', '?', '-', '–', '—', ' ']).to_string());
        }
    }
    // "Use Postgres instead, Claude."
    let n = words.len();
    if n >= 3 && is_name(words[n - 1]) && !WEAK.contains(&fold(words[n - 1]).as_str()) && words[n - 2].ends_with(',') {
        return Some(words[..n - 1].join(" ").trim_end_matches(',').to_string());
    }
    None
}

const ASKS: &[&str] = &[
    "what", "why", "how", "where", "when", "who", "which", "is", "are", "does", "do", "did", "vad", "varfor", "hur", "var", "nar", "vem", "vilken", "ar",
    "was", "warum", "wie", "wo", "wer", "quoi", "pourquoi", "comment", "ou", "que", "como", "donde", "cual", "quien",
];

/// Words that open a question besides ASKS: "can you ...", "har vi ...", "hast du ...".
const OPENS_A_QUESTION: &[&str] = &[
    "can", "could", "would", "should", "will", "have", "has", "was", "were", "am", "kan", "kunde", "skulle", "ska", "har", "hade", "finns", "welche",
    "welcher", "welches", "kannst", "hast", "hat", "ist", "sind", "gibt", "quel", "quelle", "quels", "quelles", "est", "peux", "puedes", "hay", "cuanto",
    "cuantos", "cuantas",
];

/// Shaped like a question: a question mark, or a question word first. "When you're done,
/// ..." opens with a question word too, but it is a "later", never a question.
fn asks(s: &str) -> bool {
    let folded = fold(s);
    let first = folded.split(' ').find(|w| !w.is_empty());
    let later = opens_with(&folded, LATER_YOU).or_else(|| opens_with(&folded, LATER)).is_some();
    !later && (s.trim_end().ends_with('?') || first.is_some_and(|w| ASKS.contains(&w) || OPENS_A_QUESTION.contains(&w)))
}

/// Words that may come before "by the way" without changing what it means.
const LEAD_IN: &[&str] = &["oh", "ah", "well", "right", "alright", "och", "sa", "ja", "also", "bon", "pues", "bueno"];

/// Where a side-question cue ends, in folded words, if the sentence opens with one.
fn aside_cue(folded: &str) -> Option<usize> {
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    let skip = words.iter().take(2).take_while(|w| GREET.contains(w) || LEAD_IN.contains(w)).count();
    let end = (0..=skip).find_map(|k| opens_with(&words[k..].join(" "), ASIDE).map(|n| k + n))?;
    // "Förresten, du, ...": a word that only calls for attention belongs to the cue.
    Some(end + words[end..].iter().take(2).take_while(|w| HEY.contains(w)).count())
}

const HEY: &[&str] = &["du", "hey", "listen", "horru", "hordu", "hor", "sag", "mal", "dis", "moi", "oye", "mira", "ecoute"];

/// A question, or a "later" buried mid-sentence: the rule's "steer" deserves a second opinion.
fn unsure(rest: &str) -> bool {
    let folded = fold(rest);
    let padded = format!(" {folded} ");
    rest.trim_end().ends_with('?')
        || folded.split(' ').next().is_some_and(|w| ASKS.contains(&w))
        || LATER.iter().chain(LATER_YOU).any(|c| padded.contains(&format!(" {c} ")))
}

/// Sort one utterance heard while Claude works. `armed`: the name alone was said a moment
/// ago, so this sentence counts as addressed. `bare_cues`: a side question may come without
/// the name (off when the user asked for the name always).
pub fn route(text: &str, wake: &[String], armed: bool, bare_cues: bool) -> Routed {
    if !armed && hello_name(text, wake) && addressed(text, wake).is_none() {
        return Routed { route: Route::Arm, rest: String::new(), addressed: true, unsure: false };
    }
    let named = addressed(text, wake);
    let is_addressed = named.is_some() || armed;
    let rest = named.unwrap_or_else(|| text.trim().to_string());
    let folded = fold(&rest);
    let done = |route: Route, unsure: bool| Routed { route, rest: rest.clone(), addressed: is_addressed, unsure };
    if folded.is_empty() {
        return done(if is_addressed { Route::Arm } else { Route::Ignore }, false);
    }
    if let Some(n) = aside_cue(&folded).filter(|_| is_addressed || bare_cues) {
        let after = after_words(&rest, n);
        // The cue alone asks nothing yet: people pause after "by the way".
        let words = word_count(&after);
        if words == 0 {
            return done(Route::ArmAside, false);
        }
        // One word is no question, but may be "stop" or the name.
        if words == 1 {
            return route(&after, wake, is_addressed, bare_cues);
        }
        if asks(&after) {
            return done(Route::Aside(after), false);
        }
        // Not a question. By name it is an instruction like any other; without, room talk.
        if !is_addressed {
            return done(Route::Ignore, false);
        }
        return route(&after, wake, true, bare_cues);
    }
    if !is_addressed {
        return done(Route::Ignore, false);
    }
    if whole(&folded, STOP, &["no", "nej", "nein", "non"]) {
        return done(Route::Stop, false);
    }
    let later =
        opens_with(&folded, LATER_YOU).or_else(|| opens_with(&folded, LATER)).is_some() || closes_with(&folded, LATER_YOU) || closes_with(&folded, LATER);
    if later {
        return done(Route::Queue(rest.clone()), false);
    }
    done(Route::Steer(rest.clone()), unsure(&rest))
}

/// The sentence after a bare "by the way", once parley has said "go ahead": it is the side
/// question, in whatever words ("tell me which database we use"). Only a stop, a "later",
/// or an instruction by name that is not a question is sorted as usual.
pub fn route_primed(text: &str, wake: &[String], armed: bool, bare_cues: bool) -> Routed {
    let mut routed = route(text, wake, armed, bare_cues);
    let words = word_count(&routed.rest);
    let take = match routed.route {
        Route::Ignore => words >= 2,
        Route::Steer(_) => asks(&routed.rest),
        _ => false,
    };
    if take {
        routed.route = Route::Aside(routed.rest.clone());
        routed.unsure = false;
    }
    routed
}

/// What a few words mean right after parley has said what it did with a message.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reply {
    Now,
    Later,
    Cancel,
    Continue,
    Yes,
    No,
}

const NOW: &[&str] = &["now", "do it now", "right now", "nu", "gor det nu", "direkt", "jetzt", "sofort", "maintenant", "tout de suite", "ahora", "ahora mismo"];
const CANCEL: &[&str] = &[
    "cancel",
    "cancel that",
    "never mind",
    "nevermind",
    "forget it",
    "forget that",
    "scratch that",
    "angra",
    "glom det",
    "strunt i det",
    "strunta i det",
    "vergiss es",
    "streich das",
    "annule",
    "oublie",
    "laisse tomber",
    "cancela",
    "olvidalo",
    "dejalo",
];
const CONTINUE: &[&str] = &[
    "continue",
    "carry on",
    "keep going",
    "go on",
    "go ahead",
    "resume",
    "fortsatt",
    "kor vidare",
    "kor pa",
    "weiter",
    "mach weiter",
    "weitermachen",
    "vas y",
    "continua",
    "sigue",
    "adelante",
];
const YES: &[&str] = &[
    "yes",
    "yeah",
    "yep",
    "yes please",
    "sure",
    "ok",
    "okay",
    "please do",
    "do that",
    "ja",
    "ja tack",
    "japp",
    "garna",
    "absolut",
    "okej",
    "gor det",
    "ja bitte",
    "gerne",
    "klar",
    "oui",
    "d accord",
    "volontiers",
    "si",
    "si por favor",
    "claro",
    "vale",
];
const NO: &[&str] =
    &["no", "nope", "no thanks", "no thank you", "not now", "don t", "nej", "nej tack", "inte nu", "nein", "nein danke", "non", "non merci", "no gracias"];

/// A short answer in a window parley opened. Whole utterances only; with or without the name.
pub fn reply(text: &str, wake: &[String]) -> Option<Reply> {
    let rest = addressed(text, wake).unwrap_or_else(|| text.to_string());
    let folded = fold(&rest);
    let nay = &["no", "nej", "nein", "non"];
    // Yes and no first, untrimmed: "no" is an answer before it is a filler.
    let plain = [(YES, Reply::Yes), (NO, Reply::No)].into_iter().find(|(list, _)| list.contains(&folded.as_str()));
    let moved = || [(NOW, Reply::Now), (CANCEL, Reply::Cancel), (CONTINUE, Reply::Continue)].into_iter().find(|(list, _)| whole(&folded, list, nay));
    let later = || (whole(&folded, LATER, nay) || whole(&folded, LATER_YOU, nay)).then_some((LATER, Reply::Later));
    plain.or_else(moved).or_else(later).map(|(_, reply)| reply)
}

/// What the user answered when parley read one of Claude Code's own prompts aloud.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Yes,
    /// Yes, and do not ask about this again.
    Always,
    /// The full phrase that a command which cannot be undone asks for.
    Strong,
    No,
    /// Neither: what they want instead, in their own words.
    Words(String),
}

const AYE: &[&str] = &["yes", "yeah", "yep", "sure", "ok", "okay", "okej", "ja", "jo", "japp", "oui", "si", "klar"];
const APPROVE: &[&str] = &[
    "approve",
    "approved",
    "allow",
    "allow it",
    "go",
    "go for it",
    "run it",
    "do it",
    "fine",
    "that s fine",
    "sounds good",
    "looks good",
    "godkann",
    "godkant",
    "kor",
    "kor det",
    "det ar okej",
    "det ar bra",
    "ser bra ut",
    "lat ga",
    "genehmigt",
    "mach",
    "mach das",
    "mach es",
    "passt",
    "sieht gut aus",
    "approuve",
    "c est bon",
    "lance",
    "lance le",
    "ca marche",
    "aprobado",
    "hazlo",
    "esta bien",
    "dale",
];
const STRONG: &[&str] = &["yes run it", "run it", "ja kor det", "kor det", "ja mach es", "mach es", "oui lance le", "lance le", "si hazlo", "hazlo"];
const ALWAYS: &[&str] = &[
    "always",
    "yes always",
    "always allow",
    "always allow it",
    "allow always",
    "don t ask again",
    "yes and don t ask again",
    "alltid",
    "ja alltid",
    "tillat alltid",
    "fraga inte igen",
    "immer",
    "ja immer",
    "immer erlauben",
    "nicht mehr fragen",
    "toujours",
    "oui toujours",
    "ne demande plus",
    "siempre",
    "si siempre",
    "no preguntes mas",
];
const REFUSE: &[&str] = &[
    "deny",
    "denied",
    "refuse",
    "stop",
    "don t do it",
    "do not",
    "don t run it",
    "neka",
    "avbryt",
    "lat bli",
    "kor inte",
    "gor inte det",
    "ablehnen",
    "nicht",
    "lass das",
    "ne fais pas ca",
    "denegar",
    "no lo hagas",
];

/// An answer to a prompt read aloud. Only a whole utterance is a yes or a no: "yes, but
/// use Postgres" is words for Claude, never an approval.
pub fn answer(text: &str, wake: &[String]) -> Answer {
    let rest = addressed(text, wake).unwrap_or_else(|| text.to_string());
    let folded = fold(&rest);
    let core = trimmed(&folded, AYE).join(" ");
    let all_aye = !folded.is_empty() && folded.split(' ').all(|w| AYE.contains(&w));
    if STRONG.contains(&folded.as_str()) {
        Answer::Strong
    } else if whole(&folded, ALWAYS, &[]) {
        Answer::Always
    } else if all_aye || matches!(reply(&rest, &[]), Some(Reply::Yes | Reply::Continue)) || [YES, APPROVE, CONTINUE].iter().any(|l| l.contains(&core.as_str()))
    {
        Answer::Yes
    } else if matches!(reply(&rest, &[]), Some(Reply::No | Reply::Cancel)) || whole(&folded, REFUSE, &["no", "nej", "nein", "non"]) || whole(&folded, STOP, &[])
    {
        Answer::No
    } else {
        Answer::Words(rest.trim().to_string())
    }
}

/// "The second one", "tvåan", "number three": which option, counted from nought.
const ORDINALS: [&[&str]; 4] = [
    &[
        "first", "1", "1st", "one", "forsta", "ett", "etta", "ettan", "erste", "ersten", "erstes", "eins", "premier", "premiere", "un", "une", "primero",
        "primera", "primer", "uno", "una",
    ],
    &[
        "second", "2", "2nd", "two", "andra", "tva", "tvaa", "tvaan", "zweite", "zweiten", "zweites", "zwei", "deuxieme", "seconde", "deux", "segundo",
        "segunda", "dos",
    ],
    &[
        "third",
        "3",
        "3rd",
        "three",
        "tredje",
        "tre",
        "trea",
        "trean",
        "dritte",
        "dritten",
        "drittes",
        "drei",
        "troisieme",
        "trois",
        "tercero",
        "tercera",
        "tercer",
        "tres",
    ],
    &["fourth", "4", "4th", "four", "fjarde", "fyra", "fyran", "vierte", "vierten", "viertes", "vier", "quatrieme", "quatre", "cuarto", "cuarta", "cuatro"],
];
const LAST: &[&str] = &["last", "sista", "letzte", "letzten", "letztes", "dernier", "derniere", "ultimo", "ultima"];

/// Which of a picker's options the user chose, as their positions. A label said aloud wins
/// over a number, and a number only counts in a short answer ("the red one" has an "one"
/// in it). Nothing chosen means the words themselves are the answer.
pub fn choose(text: &str, labels: &[&str], multi: bool, wake: &[String]) -> Vec<usize> {
    let rest = addressed(text, wake).unwrap_or_else(|| text.to_string());
    let folded = fold(&rest);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    let names: Vec<String> = labels.iter().map(|l| fold(&text::strip_tags(l))).collect();
    let padded = format!(" {folded} ");
    let mut picked: Vec<usize> = (0..names.len()).filter(|&i| !names[i].is_empty() && padded.contains(&format!(" {} ", names[i]))).collect();
    if picked.is_empty() {
        // Part of a label: "postgres" for "Use Postgres", as long as it can mean only one.
        let said = trimmed(&folded, &["the", "a", "an", "den", "det", "der", "die", "das", "le", "la", "el", "one", "option", "alternativ"]);
        let part: Vec<usize> = (0..names.len()).filter(|&i| !said.is_empty() && said.iter().all(|w| names[i].split(' ').any(|n| n == *w))).collect();
        if part.len() == 1 {
            picked = part;
        }
    }
    if picked.is_empty() && words.len() <= 5 {
        let mut counted = false;
        for w in &words {
            // "The second one": the "one" after a number is not another number.
            let echo = counted && ["one", "ones", "un", "une", "uno", "una", "ett"].contains(w);
            let at = ORDINALS.iter().position(|o| o.contains(w)).or_else(|| LAST.contains(w).then(|| labels.len().saturating_sub(1)));
            counted = at.is_some() && !echo;
            if let Some(i) = at.filter(|i| !echo && *i < labels.len() && !picked.contains(i)) {
                picked.push(i);
            }
        }
    }
    if !multi && picked.len() > 1 {
        picked.clear(); // two options named for a question that takes one: let the words speak
    }
    picked
}

/// Commands parley carries out itself, without a round trip to Claude.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Local {
    VoiceOff,
    /// "Mute": nothing but decisions and results until the user says the name again.
    Mute,
    Unmute,
    /// "Mic off": nothing the user says reaches Claude until "mic on".
    MicOff,
    MicOn,
    Follow(bool),
    /// "Can you hear me?": a check that the line works. Parley answers it itself.
    Ping,
    /// "Recap": a summary of the session, made on the side (recap.rs).
    Recap,
    /// "You missed that": pass on what was just held back as not meant for Claude.
    Recall,
    /// "What did I just say?": the user's last sentence, read back from the record.
    SayMine,
    /// "Say that again": Claude's last spoken line, again.
    SayAgain,
    /// "Forget what you heard": the session's record is wiped.
    Forget,
    /// "Short answers": every reply one spoken sentence (replies.rs, `replies_asked`).
    Compact,
    /// "Normal answers": replies as they always were.
    Standard,
}

/// The one word that asks for a recap, in each language parley knows and a few more
/// (folded). Distinctive on purpose: an everyday phrase such as "where are we" is said to
/// Claude far more often than to parley, and a recogniser that mishears the name must not
/// stand in the way. Close variants count too (`recap_asked`).
const RECAP_WORDS: &[&str] = &[
    "recap",
    "sammanfattning",
    "sammanfatta",
    "zusammenfassung",
    "zusammenfassen",
    "recapitulatif",
    "resumen",
    "recapitulacion",
    "riepilogo",
    "resumo",
    "samenvatting",
    "oppsummering",
    "opsummering",
    "yhteenveto",
    "podsumowanie",
];

/// Ordinary words one letter away from a recap word, never taken for one.
const NOT_RECAP: &[&str] = &["remap", "reap", "resume", "resumes", "resumed", "recipe"];

/// Words that may stand around the recap word: "give me a recap", "ge mig en sammanfattning",
/// "dame un resumen". With the name, a greeting and the fillers, nothing else is let in.
const AROUND_RECAP: &[&str] = &[
    "a",
    "an",
    "the",
    "quick",
    "short",
    "brief",
    "give",
    "me",
    "us",
    "can",
    "could",
    "would",
    "you",
    "i",
    "get",
    "have",
    "do",
    "what",
    "we",
    "did",
    "done",
    "so",
    "far",
    "session",
    "en",
    "ett",
    "kort",
    "snabb",
    "ge",
    "mig",
    "oss",
    "kan",
    "du",
    "jag",
    "fa",
    "av",
    "sessionen",
    "hittills",
    "eine",
    "einen",
    "kurze",
    "kurz",
    "gib",
    "mir",
    "uns",
    "kannst",
    "der",
    "die",
    "das",
    "bisher",
    "un",
    "une",
    "petit",
    "fais",
    "moi",
    "donne",
    "rapide",
    "petite",
    "le",
    "la",
    "de",
    "el",
    "dame",
    "hazme",
    "rapido",
    "breve",
    "uno",
    "una",
    "por",
    "favor",
    "s",
    "il",
    "vous",
    "te",
    "plait",
];

/// Words that turn the request round: "no recap", "keine Zusammenfassung".
const NEGATION: &[&str] = &["no", "not", "don", "dont", "never", "nej", "inte", "ingen", "nein", "nicht", "kein", "keine", "non", "pas", "sin", "nada"];

/// Is this utterance a request for a recap? One recap word (or a near miss of it by one
/// letter, or written in two parts: "re-cap"), and around it only the name, a greeting, a
/// filler or the words of `AROUND_RECAP`, six words at most. One word that is none of these
/// may stand first in a short utterance: a misheard name ("Thor, recap").
pub fn recap_asked(text: &str, wake: &[String]) -> bool {
    let folded = fold(text);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() || words.len() > 6 || words.iter().any(|w| NEGATION.contains(w)) {
        return false;
    }
    let is_recap = |w: &str| !NOT_RECAP.contains(&w) && RECAP_WORDS.iter().any(|k| w == *k || (w.chars().count() >= 5 && distance(w, k) <= 1));
    let found = (0..words.len()).find_map(|i| {
        if is_recap(words[i]) {
            Some((i, 1))
        } else {
            words.get(i + 1).filter(|next| is_recap(&format!("{}{next}", words[i]))).map(|_| (i, 2))
        }
    });
    let Some((at, len)) = found else { return false };
    let known = |w: &str| AROUND_RECAP.contains(&w) || FILLER.contains(&w) || GREET.contains(&w) || HELLO.contains(&w) || wake.iter().any(|k| k == w);
    let strangers: Vec<usize> = (0..words.len()).filter(|i| (*i < at || *i >= at + len) && !known(words[*i])).collect();
    strangers.is_empty() || (strangers == [0] && at > 0 && words.len() <= 4)
}

/// "You missed that": what was just held back was meant for Claude. Any other wording,
/// in any language, is put to the small model (lane.rs) while something is held.
const RECALL: &[&str] = &[
    "you missed that",
    "you missed it",
    "you missed something",
    "you missed what i said",
    "i was talking to you",
    "i was speaking to you",
    "that was for you",
    "that was meant for you",
    "the last thing i said",
    "du missade det",
    "du missade det dar",
    "du missade vad jag sa",
    "jag pratade med dig",
    "det var till dig",
    "det var till dig jag pratade",
    "det sista jag sa",
    "das hast du verpasst",
    "du hast das verpasst",
    "ich habe mit dir geredet",
    "ich habe mit dir gesprochen",
    "ich hab mit dir geredet",
    "das war fur dich",
    "das letzte was ich gesagt habe",
    "tu as rate ca",
    "tu l as rate",
    "je te parlais",
    "je parlais a toi",
    "c etait pour toi",
    "la derniere chose que j ai dite",
    "te lo perdiste",
    "te perdiste eso",
    "te estaba hablando",
    "estaba hablando contigo",
    "eso era para ti",
    "lo ultimo que dije",
];

/// "What did I just say?"
const SAY_MINE: &[&str] = &[
    "what did i just say",
    "what did i say",
    "what was it i said",
    "read back what i said",
    "repeat what i said",
    "vad sa jag nyss",
    "vad sa jag",
    "vad var det jag sa",
    "las upp vad jag sa",
    "was habe ich gerade gesagt",
    "was hab ich gerade gesagt",
    "was habe ich gesagt",
    "qu est ce que j ai dit",
    "qu est ce que je viens de dire",
    "j ai dit quoi",
    "que acabo de decir",
    "que dije",
];

/// "Say that again": Claude's last spoken line.
const SAY_AGAIN: &[&str] = &[
    "read that again",
    "say that again",
    "repeat that",
    "can you repeat that",
    "could you repeat that",
    "come again",
    "what did you say",
    "what did you just say",
    "sag det igen",
    "las det igen",
    "upprepa",
    "upprepa det",
    "vad sa du",
    "kan du upprepa det",
    "sag das nochmal",
    "sag das noch mal",
    "wiederhole das",
    "was hast du gesagt",
    "repete",
    "repete ca",
    "tu peux repeter",
    "qu est ce que tu as dit",
    "redis le",
    "repite eso",
    "repitelo",
    "que dijiste",
    "puedes repetir",
    "dilo otra vez",
];

/// "Forget what you heard": the session's record goes. Not "forget it" or "forget that",
/// which drop a message that was just queued.
const FORGET: &[&str] = &[
    "forget what you heard",
    "forget everything you heard",
    "forget what you have heard",
    "wipe the record",
    "delete the record",
    "glom det du hort",
    "glom allt du hort",
    "radera historiken",
    "vergiss was du gehort hast",
    "vergiss alles was du gehort hast",
    "losch den verlauf",
    "oublie ce que tu as entendu",
    "oublie tout ce que tu as entendu",
    "efface l historique",
    "olvida lo que oiste",
    "olvida todo lo que oiste",
    "borra el historial",
];

/// What people say to find out whether they are heard, and nothing else. The whole
/// utterance has to be made of these (`ping`), so each can be short.
const PING: &[&str] = &[
    "can you hear me",
    "can you still hear me",
    "can you hear me now",
    "do you hear me",
    "are you there",
    "are you still there",
    "am i audible",
    "is this working",
    "is this thing on",
    "anyone there",
    "is anyone there",
    "testing",
    "test",
    "testing one two three",
    "testing one two",
    "testing 1 2 3",
    "testing 1 2",
    "hello",
    // Swedish
    "hor du mig",
    "hor du mig fortfarande",
    "hor du mig nu",
    "kan du hora mig",
    "ar du dar",
    "ar du kvar",
    "hors jag",
    "funkar det har",
    "hallo",
    "halla",
    "testar",
    // German
    "horst du mich",
    "kannst du mich horen",
    "bist du da",
    "bist du noch da",
    // French
    "tu m entends",
    "est ce que tu m entends",
    "tu m entends toujours",
    "tu es la",
    "tu es toujours la",
    "allo",
    // Spanish
    "me oyes",
    "me escuchas",
    "estas ahi",
    "sigues ahi",
    "hola",
    "probando",
    // The same question in a few more languages: the answer is written in the language
    // of the question when a model is there to write it (lane.rs).
    "horer du meg",
    "kan du hore meg",
    "kan du hore mig",
    "hoor je mij",
    "hoor je me",
    "mi senti",
    "ci sei",
    "me ouves",
    "esta me ouvindo",
    "kuuletko minua",
];

/// Is the whole utterance a sound check: one of the phrases, or a few of them in a row
/// ("Hello? Can you hear me?"), with the name and a "please" allowed around them? One
/// word that is not part of a phrase makes it an ordinary sentence.
fn ping(folded: &str) -> bool {
    fn made_of(words: &[&str], phrases_left: usize) -> bool {
        words.is_empty()
            || (phrases_left > 0
                && PING.iter().any(|p| {
                    let phrase: Vec<&str> = p.split(' ').collect();
                    words.len() >= phrase.len() && words[..phrase.len()] == phrase[..] && made_of(&words[phrase.len()..], phrases_left - 1)
                }))
    }
    let words = trimmed(folded, &["claude", "hi", "hej", "so", "sa", "du"]);
    !words.is_empty() && words.len() <= 12 && made_of(&words, 4)
}

/// The voice silenced and brought back. "Sound off" is the wording in every language
/// ("ljud av", "Ton aus"); "quiet" in Swedish and German is too easily said to someone else.
const MUTE: &[&str] = &[
    "mute",
    "mute yourself",
    "go on mute",
    "go quiet",
    "be quiet",
    "stay quiet",
    "quiet mode",
    "sound off",
    "audio off",
    "turn off the sound",
    "turn the sound off",
    "mute your voice",
    "stop talking",
    "ljud av",
    "ljudet av",
    "stang av ljudet",
    "muta",
    "mutea",
    "mute a",
    "muta dig",
    "rosten av",
    "ton aus",
    "ton ausschalten",
    "mach den ton aus",
    "stummschalten",
    "schalte dich stumm",
    "stell dich stumm",
    "lautlos",
    "silence",
    "coupe le son",
    "son coupe",
    "mode silencieux",
    "en sourdine",
    "mets toi en sourdine",
    "tais toi",
    "silencio",
    "sin sonido",
    "quita el sonido",
    "apaga el sonido",
    "modo silencio",
    "silenciate",
    "callate",
];
const UNMUTE: &[&str] = &[
    "unmute",
    "unmute yourself",
    "you can talk again",
    "talk again",
    "sound on",
    "audio on",
    "turn on the sound",
    "turn the sound on",
    "ljud pa",
    "ljudet pa",
    "satt pa ljudet",
    "avmuta",
    "unmute a",
    "du kan prata igen",
    "prata igen",
    "rosten pa",
    "ton an",
    "ton einschalten",
    "mach den ton an",
    "stummschaltung aus",
    "stummschaltung aufheben",
    "du kannst wieder sprechen",
    "du kannst wieder reden",
    "sprich wieder",
    "tu peux parler",
    "tu peux reparler",
    "remets le son",
    "active le son",
    "son active",
    "parle a nouveau",
    "puedes hablar",
    "puedes hablar otra vez",
    "activa el sonido",
    "enciende el sonido",
    "con sonido",
    "habla de nuevo",
];
const MIC_OFF: &[&str] = &[
    "mic off",
    "mike off",
    "microphone off",
    "turn off the mic",
    "turn the mic off",
    "turn off the microphone",
    "stop listening",
    "hor auf zuzuhoren",
    "arrete d ecouter",
    "deja de escuchar",
    "mic av",
    "mick av",
    "myck av",
    "mik av",
    "mikk av",
    "mike av",
    "mack av",
    "majk av",
    "mikrofon av",
    "mikrofonen av",
    "stang av mikrofonen",
    "sluta lyssna",
    "mikro aus",
    "mikrofon aus",
    "coupe le micro",
    "micro coupe",
    "apaga el microfono",
    "microfono apagado",
];
const MIC_ON: &[&str] = &[
    "mic on",
    "mike on",
    "microphone on",
    "turn on the mic",
    "turn the mic on",
    "turn on the microphone",
    "start listening",
    "listen again",
    "mic pa",
    "mick pa",
    "myck pa",
    "mik pa",
    "mikk pa",
    "mike pa",
    "majk pa",
    "mikrofon pa",
    "mikrofonen pa",
    "satt pa mikrofonen",
    "lyssna igen",
    "mikro an",
    "mikrofon an",
    "allume le micro",
    "micro allume",
    "enciende el microfono",
    "microfono encendido",
];

/// Parley's own follow: each file Claude edits opened in VS Code (follow.rs). Only wordings
/// that name the editor, and the bare switches ("follow mode", "följläge"). "Follow along",
/// "följ med" or "can I watch what you're doing in the browser" are asked of Claude, which
/// shows its work with its own tools (the skill text says how).
const FOLLOW_ON: &[&str] = &[
    "follow in vscode",
    "follow along in vscode",
    "follow me in vscode",
    "follow mode",
    "follow mode on",
    "open files in vscode",
    "open the files in vscode",
    "show me in vscode",
    "show it in vscode",
    "start following",
    "turn on follow",
    "follow on",
    "folj med i vscode",
    "folj i vscode",
    "visa i vscode",
    "oppna filerna i vscode",
    "borja folja",
    "foljlage",
    "foljlage pa",
    "se i vscode",
    "folge in vscode",
    "in vscode folgen",
    "folge mir in vscode",
    "zeig es in vscode",
    "offne die dateien in vscode",
    "folgemodus",
    "folgemodus an",
    "zeig in vscode",
    "in vscode ansehen",
    "suis dans vscode",
    "suis moi dans vscode",
    "montre dans vscode",
    "ouvre les fichiers dans vscode",
    "mode suivi",
    "mode suivi active",
    "voir dans vscode",
    "sigue en vscode",
    "sigueme en vscode",
    "muestra en vscode",
    "abre los archivos en vscode",
    "modo seguimiento",
    "modo seguimiento activado",
    "ver en vscode",
];

/// Taken by parley only while its editor follow is on for the project (listen.rs); otherwise
/// "stop following" is for Claude, which may be the one showing its work.
const FOLLOW_OFF: &[&str] = &[
    "stop following",
    "stop following in vscode",
    "stop following me",
    "don t follow",
    "do not follow",
    "stop opening files",
    "turn off follow",
    "follow off",
    "follow mode off",
    "sluta folja",
    "sluta folja med",
    "folj inte med",
    "sluta oppna filer",
    "foljlage av",
    "sluta folja i vscode",
    "hor auf zu folgen",
    "nicht mehr folgen",
    "folge nicht mehr",
    "folgemodus aus",
    "nicht mehr in vscode folgen",
    "arrete de suivre",
    "ne suis plus",
    "mode suivi desactive",
    "arrete le suivi",
    "ne suis plus dans vscode",
    "deja de seguir",
    "no sigas",
    "no sigas mas",
    "modo seguimiento desactivado",
    "quita el seguimiento",
    "deja de seguir en vscode",
];

/// Recognisers write the editor's name half a dozen ways.
fn editor(folded: &str) -> String {
    let padded = format!(" {folded} ");
    let one = ["visual studio code", "v s code", "vs code", "vs kod", "v s kod"].iter().fold(padded, |s, name| s.replace(&format!(" {name} "), " vscode "));
    one.trim().to_string()
}

/// A whole utterance that is one of parley's own commands. Strict on purpose: "stop
/// following the redirect" is an instruction for Claude, and must stay one.
pub fn local(text: &str) -> Option<Local> {
    let folded = editor(&fold(text));
    if whole(&folded, text::OFF, &[]) {
        return Some(Local::VoiceOff);
    }
    let filler = ["claude", "please", "now", "snalla", "nu", "bitte", "jetzt"];
    for (list, what) in [(MUTE, Local::Mute), (UNMUTE, Local::Unmute), (MIC_OFF, Local::MicOff), (MIC_ON, Local::MicOn)] {
        if whole(&folded, list, &filler) {
            return Some(what);
        }
    }
    if let Some(what) = mic_switch(&folded) {
        return Some(what);
    }
    if ping(&folded) {
        return Some(Local::Ping);
    }
    for (list, what) in [(RECALL, Local::Recall), (SAY_MINE, Local::SayMine), (SAY_AGAIN, Local::SayAgain), (FORGET, Local::Forget)] {
        if whole(&folded, list, &filler) {
            return Some(what);
        }
    }
    let follow = |list: &[&str]| whole(&folded, list, &["claude"]);
    follow(FOLLOW_ON).then_some(Local::Follow(true)).or_else(|| follow(FOLLOW_OFF).then_some(Local::Follow(false)))
}

/// The microphone switched in loose wording: a word for it and "on" or "off", in either
/// order, with nothing else but a verb, an article or a please around them. "Slå mick av",
/// "stäng av micken", "turn my mike off", "Mikro bitte an". Recognisers spell the short
/// Swedish word half a dozen ways.
fn mic_switch(folded: &str) -> Option<Local> {
    const AROUND: &[&str] = &[
        "claude", "please", "now", "snalla", "nu", "bitte", "jetzt", "tack", "thanks", "sla", "stang", "stanga", "satt", "satta", "turn", "switch", "put",
        "set", "the", "my", "min", "den", "to", "das", "mein", "mach", "schalte", "kan", "du", "can", "you", "could",
    ];
    const MIC: &[&str] = &[
        "mic",
        "mick",
        "micken",
        "mik",
        "miken",
        "mikk",
        "mikken",
        "myck",
        "mike",
        "majk",
        "majken",
        "mikro",
        "micro",
        "mikrofon",
        "mikrofonen",
        "microphone",
    ];
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    if words.len() > 7 {
        return None;
    }
    let core: Vec<&str> = words.into_iter().filter(|w| !AROUND.contains(w)).collect();
    let [a, b] = core[..] else { return None };
    let (mic, way) = if MIC.contains(&a) { (a, b) } else { (b, a) };
    if !MIC.contains(&mic) {
        return None;
    }
    match way {
        // "Av" and "på" are over in a blink, and come back as "a", "af", "of", "po".
        "av" | "off" | "aus" | "a" | "af" | "of" | "ave" => Some(Local::MicOff),
        "pa" | "on" | "an" | "po" | "paa" | "pau" => Some(Local::MicOn),
        _ => None,
    }
}

/// One of parley's switches, as a whole clause: voice off, mute, unmute, mic off, mic on.
fn switch_clause(folded: &str) -> Option<Local> {
    if whole(folded, text::OFF, &[]) {
        return Some(Local::VoiceOff);
    }
    let filler = ["claude", "please", "now", "snalla", "nu", "bitte", "jetzt", "thanks", "tack"];
    [(MUTE, Local::Mute), (UNMUTE, Local::Unmute), (MIC_OFF, Local::MicOff), (MIC_ON, Local::MicOn)]
        .into_iter()
        .find_map(|(list, what)| whole(folded, list, &filler).then_some(what))
}

/// What a polite request for a switch begins with: "can you mute", "please switch ...".
const POLITE: &[&str] = &[
    "can you please",
    "could you please",
    "would you please",
    "can you",
    "could you",
    "would you",
    "will you",
    "can we",
    "could we",
    "please",
    "kan du snalla",
    "kan du",
    "kan vi",
    "kannst du",
    "konnen wir",
    "peux tu",
    "tu peux",
    "pourrais tu",
    "puedes",
    "podrias",
    "podemos",
    "bitte",
    "por favor",
    "s il te plait",
];

/// The microphone switched, in the words a request uses rather than a command: "switch the
/// microphone off", "set my microphone to off", "mute the mic".
const MIC_OFF_ASKED: &[&str] = &[
    "switch off the mic",
    "switch the mic off",
    "switch off the microphone",
    "switch the microphone off",
    "switch off my mic",
    "switch my mic off",
    "switch off my microphone",
    "switch my microphone off",
    "turn off my mic",
    "turn my mic off",
    "turn off my microphone",
    "turn my microphone off",
    "turn the microphone off",
    "set the mic to off",
    "set my mic to off",
    "set the microphone to off",
    "set my microphone to off",
    "mute the mic",
    "mute my mic",
    "mute the microphone",
    "mute my microphone",
    "stang av mikrofonen",
    "stanga av mikrofonen",
    "stang av min mikrofon",
    "mach das mikrofon aus",
    "mach mein mikrofon aus",
    "coupe le micro",
    "coupe mon micro",
    "apaga el microfono",
    "apaga mi microfono",
    // After "kannst du", "peux-tu", "puedes": the verb as it follows them.
    "das mikrofon ausmachen",
    "das mikrofon ausschalten",
    "mein mikrofon ausmachen",
    "couper le micro",
    "couper mon micro",
    "apagar el microfono",
    "apagar mi microfono",
];

const MIC_ON_ASKED: &[&str] = &[
    "switch on the mic",
    "switch the mic on",
    "switch on the microphone",
    "switch the microphone on",
    "turn on my mic",
    "turn my mic on",
    "turn on my microphone",
    "turn my microphone on",
    "turn the microphone on",
    "set the mic to on",
    "set my microphone to on",
    "unmute the mic",
    "unmute my mic",
    "unmute the microphone",
    "unmute my microphone",
    "sla pa mikrofonen",
    "satt pa mikrofonen",
    "satta pa mikrofonen",
    "sla pa min mikrofon",
    "satt pa min mikrofon",
    "mach das mikrofon an",
    "mach mein mikrofon an",
    "das mikrofon anmachen",
    "das mikrofon einschalten",
    "mein mikrofon anmachen",
    "allume le micro",
    "allume mon micro",
    "active le micro",
    "active mon micro",
    "rallume le micro",
    "allumer le micro",
    "activer le micro",
    "rallumer le micro",
    "enciende el microfono",
    "enciende mi microfono",
    "activa el microfono",
    "activa mi microfono",
    "encender el microfono",
    "activar el microfono",
];

/// A switch said at the end of something longer, or asked for politely, and acted on by
/// parley itself. Two shapes only, so a sentence about a microphone stays a sentence:
///
///   the last clause, after a sentence break, is a switch   "Can we turn that off? Mic off."
///   a short polite request whose rest is a switch          "Could you mute, please?"
///                                                          "Please switch the microphone off."
pub fn switch_in(text: &str) -> Option<Local> {
    let clauses: Vec<String> = text.split(['.', '!', '?', ';', '…']).map(fold).filter(|c| !c.is_empty()).collect();
    if clauses.len() > 1 {
        if let Some(what) = switch_clause(clauses.last()?) {
            return Some(what);
        }
    }
    let folded = fold(text);
    if folded.split(' ').count() > 12 {
        return None;
    }
    let padded = format!("{folded} ");
    let rest = POLITE.iter().find_map(|p| padded.strip_prefix(&format!("{p} ")))?;
    let core = trimmed(rest.trim(), &["claude", "for", "me", "thanks", "tack", "bitte", "por", "favor", "s", "il", "te", "plait"]).join(" ");
    let more =
        [(MIC_OFF_ASKED, Local::MicOff), (MIC_ON_ASKED, Local::MicOn)].into_iter().find_map(|(list, what)| list.contains(&core.as_str()).then_some(what));
    switch_clause(&core).or(more)
}

/// Said while the microphone is switched off: does it switch it on again? The only spoken
/// way back, often said on a headset in call quality, so it is heard generously:
///
///   "mic on" in any of its phrases, or one letter away from one with the words run
///   together or split ("mike on", "mic. on", "micon", "mick on", "my con"), or asked for
///   politely ("please turn my mic on", "kan du slå på mikrofonen?")
///   a wake phrase, with the name or without: "wake up", "vakna", "I'm back"
///   the name and at most three words: "Claude, listen", "Claude, I'm back", "Claude, are
///   you there?"
///
/// and nothing else. "Mic off" and its near misses never count.
pub fn wakes(text: &str, wake: &[String]) -> bool {
    let folded = fold(text);
    if local(text) == Some(Local::MicOn) || switch_in(text) == Some(Local::MicOn) {
        return true;
    }
    if folded.is_empty() || local(text).is_some_and(|l| l != Local::Ping) || switch_in(text) == Some(Local::MicOff) {
        return false;
    }
    // "Wake up", "I'm back": the words that wake a sleeping session wake a deaf one too.
    // A sound check alone ("are you there?") is as easily meant for someone else.
    if wake_phrase(&folded) && local(text) != Some(Local::Ping) {
        return true;
    }
    let core = trimmed(&folded, &["claude", "please", "now", "snalla", "nu", "bitte", "jetzt", "hey", "ok", "okay"]).join("");
    let near = |phrase: &&str| {
        let joined = phrase.replace(' ', "");
        distance(&core, &joined) <= 1
    };
    let off_like = MIC_OFF.iter().any(|p| distance(&core, &p.replace(' ', "")) <= 1);
    if core.chars().count() >= 4 && !off_like && MIC_ON.iter().any(near) {
        return true;
    }
    // The name, and a sound check or at most three words after it.
    let named = addressed(text, wake).or_else(|| hello_name(text, wake).then(String::new));
    named.is_some_and(|rest| local(&rest) == Some(Local::Ping) || word_count(&rest) <= 3)
}

/// The reply style asked for in so many words, as a whole utterance: no name needed.
const COMPACT: &[&str] = &[
    "short answers",
    "short replies",
    "shorter answers",
    "shorter replies",
    "brief answers",
    "compact answers",
    "compact replies",
    "keep it short",
    "keep it brief",
    "keep your answers short",
    "keep your replies short",
    "keep the answers short",
    "one sentence answers",
    "answer in one sentence",
    "korta svar",
    "kortare svar",
    "hall det kort",
    "hall svaren korta",
    "fatta dig kort",
    "svara kort",
    "svara kortare",
    "svara i en mening",
    "kurze antworten",
    "kurzere antworten",
    "fass dich kurz",
    "halte es kurz",
    "halt es kurz",
    "antworte kurz",
    "reponses courtes",
    "des reponses courtes",
    "sois bref",
    "sois breve",
    "fais court",
    "reponds brievement",
    "respuestas cortas",
    "respuestas breves",
    "se breve",
    "se conciso",
    "responde breve",
    "hazlo corto",
];

const STANDARD: &[&str] = &[
    "normal answers",
    "normal replies",
    "standard answers",
    "standard replies",
    "full answers",
    "longer answers",
    "longer replies",
    "detailed answers",
    "you can elaborate again",
    "you can elaborate",
    "elaborate again",
    "normala svar",
    "vanliga svar",
    "langre svar",
    "utforliga svar",
    "du kan utveckla igen",
    "du far utveckla igen",
    "normale antworten",
    "ausfuhrliche antworten",
    "wieder ausfuhrliche antworten",
    "langere antworten",
    "du kannst wieder ausfuhrlich antworten",
    "du kannst wieder ausfuhrlich sein",
    "reponses normales",
    "reponses completes",
    "reponses detaillees",
    "tu peux developper a nouveau",
    "tu peux de nouveau developper",
    "respuestas normales",
    "respuestas completas",
    "respuestas largas",
    "puedes extenderte otra vez",
    "puedes explayarte de nuevo",
];

/// With the name in front, one of these words is enough when every other word is one of
/// `AROUND_REPLIES`: "Claude, compact mode", "Claude, switch back to standard", "Claude,
/// kör korta svar". Not a word that also asks for more on this one answer ("elaborate",
/// "in detail"): that is for Claude.
const COMPACT_WORDS: &[&str] = &[
    "compact",
    "short",
    "shorter",
    "brief",
    "briefer",
    "concise",
    "kompakt",
    "kompakta",
    "kompakter",
    "kompaktlage",
    "kompaktmodus",
    "kort",
    "korta",
    "kortare",
    "kurz",
    "kurze",
    "kurzer",
    "kurzere",
    "court",
    "courte",
    "courtes",
    "bref",
    "breve",
    "breves",
    "compacto",
    "compacta",
    "corto",
    "cortos",
    "cortas",
];
const STANDARD_WORDS: &[&str] = &[
    "standard",
    "standardlage",
    "standardmodus",
    "normal",
    "normala",
    "normalt",
    "normallage",
    "normale",
    "normaler",
    "normalmodus",
    "normales",
    "estandar",
    "full",
    "longer",
    "vanliga",
    "langre",
    "langere",
    "completes",
    "completas",
    "largas",
];
const AROUND_REPLIES: &[&str] = &[
    // English
    "switch",
    "change",
    "go",
    "back",
    "to",
    "into",
    "on",
    "can",
    "you",
    "could",
    "would",
    "will",
    "lets",
    "let",
    "s",
    "us",
    "give",
    "me",
    "from",
    "now",
    "i",
    "want",
    "keep",
    "your",
    "the",
    "it",
    "answers",
    "answer",
    "replies",
    "reply",
    "mode",
    "again",
    "be",
    "more",
    "a",
    "turn",
    "with",
    "please",
    // Swedish
    "byt",
    "till",
    "ga",
    "tillbaka",
    "kan",
    "du",
    "ge",
    "mig",
    "fran",
    "och",
    "med",
    "nu",
    "svara",
    "svar",
    "svaren",
    "lage",
    "laget",
    "igen",
    "jag",
    "vill",
    "ha",
    "kor",
    "hall",
    "det",
    "dina",
    "var",
    "snalla",
    "tack",
    // German
    "wechsel",
    "wechsle",
    "zu",
    "zum",
    "zur",
    "in",
    "den",
    "modus",
    "jetzt",
    "ab",
    "kannst",
    "gib",
    "mir",
    "wieder",
    "geh",
    "zuruck",
    "antworte",
    "antworten",
    "mach",
    "halte",
    "halt",
    "es",
    "sei",
    "ich",
    "mochte",
    "bitte",
    // French
    "passe",
    "en",
    "au",
    "aux",
    "le",
    "la",
    "il",
    "te",
    "plait",
    "reponds",
    "reponses",
    "reponse",
    "retour",
    "maintenant",
    "tu",
    "peux",
    "repasse",
    "de",
    "nouveau",
    "sois",
    "fais",
    "des",
    "je",
    "veux",
    "mode",
    // Spanish
    "cambia",
    "al",
    "modo",
    "pasa",
    "vuelve",
    "por",
    "favor",
    "ahora",
    "responde",
    "respuestas",
    "respuesta",
    "puedes",
    "se",
    "hazlo",
    "quiero",
    "con",
];

/// Is this utterance a switch of the reply style (replies.rs)? Two shapes, so that an
/// instruction about the work stays one ("keep the function short" is for Claude):
///
///   the whole utterance is one of the phrases, give or take a "please"   "Short answers."
///                                                                       "Keep it short."
///   the name, then a few words made only of a style word and the        "Claude, compact mode."
///   words around it, with no "not" among them                           "Claude, back to standard."
pub fn replies_asked(text: &str, wake: &[String]) -> Option<Local> {
    let filler = ["claude", "please", "now", "snalla", "nu", "bitte", "jetzt", "tack", "por", "favor", "from", "on", "s", "il", "te", "vous", "plait"];
    let strict = |said: &str| {
        let folded = fold(said);
        if whole(&folded, COMPACT, &filler) {
            Some(Local::Compact)
        } else {
            whole(&folded, STANDARD, &filler).then_some(Local::Standard)
        }
    };
    let Some(rest) = addressed(text, wake) else { return strict(text) };
    if let Some(what) = strict(&rest) {
        return Some(what);
    }
    let folded = fold(&rest);
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty() && !wake.iter().any(|k| k == w)).collect();
    if words.is_empty() || words.len() > 10 || words.iter().any(|w| NEGATION.contains(w)) {
        return None;
    }
    let (short, long) = (words.iter().any(|w| COMPACT_WORDS.contains(w)), words.iter().any(|w| STANDARD_WORDS.contains(w)));
    let known = |w: &&str| COMPACT_WORDS.contains(w) || STANDARD_WORDS.contains(w) || AROUND_REPLIES.contains(w) || FILLER.contains(w);
    match (short, long) {
        _ if !words.iter().all(known) => None,
        (true, false) => Some(Local::Compact),
        (false, true) => Some(Local::Standard),
        _ => None,
    }
}

/// What the standby heard, when it is a call for Claude (standby.rs).
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// The name alone, "wake up", "are you there": wake the session in front.
    Wake,
    /// The name and a sentence in one breath ("Claude, what needs me?"): the rest of it.
    Sentence(String),
}

/// Ways to say "wake up" or "are you there", with the name or without, folded. Matched as a
/// whole utterance, and generously: one letter off with the words run together counts.
const WAKE_UP: &[&str] = &[
    "wake up",
    "wake up please",
    "time to wake up",
    "are you there",
    "are you awake",
    "you there",
    "i m back",
    "im back",
    "i am back",
    "back to work",
    "vakna",
    "vakna upp",
    "dags att vakna",
    "ar du dar",
    "ar du vaken",
    "jag ar tillbaka",
    "wach auf",
    "aufwachen",
    "wach mal auf",
    "bist du da",
    "bist du wach",
    "ich bin zuruck",
    "reveille toi",
    "reveille",
    "tu es la",
    "tu es reveille",
    "je suis de retour",
    "despierta",
    "despiertate",
    "estas ahi",
    "estas despierto",
    "ya volvi",
    "he vuelto",
];

/// Is the whole of `folded` one of the wake phrases, give or take one letter?
fn wake_phrase(folded: &str) -> bool {
    let words = trimmed(folded, &["claude", "please", "hey", "hi", "hello", "hej", "hallo", "hola", "salut", "ok", "okay"]);
    let core = words.join(" ");
    if WAKE_UP.contains(&core.as_str()) {
        return true;
    }
    let joined = core.replace(' ', "");
    joined.chars().count() >= 6 && WAKE_UP.iter().any(|p| distance(&joined, &p.replace(' ', "")) <= 1)
}

/// What the standby makes of a short utterance: a call for Claude, or None for anything
/// else, which is dropped. The name alone or with a wake phrase, a sound check by name, a
/// wake phrase without the name, and "mic on" wake; the name followed by a sentence is that
/// sentence. Switching something off is never a call.
pub fn wake_call(text: &str, wake: &[String]) -> Option<Call> {
    let folded = fold(text);
    if folded.is_empty() || matches!(local(text), Some(Local::VoiceOff | Local::MicOff | Local::Mute)) {
        return None;
    }
    if wake_phrase(&folded) || matches!(local(text), Some(Local::MicOn | Local::Unmute)) {
        return Some(Call::Wake);
    }
    if hello_name(text, wake) {
        return Some(Call::Wake);
    }
    let rest = addressed(text, wake)?;
    let rest_folded = fold(&rest);
    let words = trimmed(&rest_folded, &[]);
    if rest_folded.is_empty() || wake_phrase(&rest_folded) || local(&rest) == Some(Local::Ping) || (words.len() == 1 && FILLER.contains(&words[0])) {
        return Some(Call::Wake);
    }
    Some(Call::Sentence(rest))
}

/// The name and nothing after it but filler: "Claude", "hey Claude", "Claude, please". A
/// wake phrase ("Claude, wake up", "I'm back") is not the name alone, nor is "mic on".
pub fn name_alone(text: &str, wake: &[String]) -> bool {
    if hello_name(text, wake) {
        return true;
    }
    addressed(text, wake).is_some_and(|rest| {
        let folded = fold(&rest);
        match trimmed(&folded, &[])[..] {
            [] => true,
            [one] => FILLER.contains(&one),
            _ => false,
        }
    })
}

/// Did the recogniser hear the name itself: "Claude", or the first of `wake_words` when the
/// user chose another name? The near misses after it ("cloud", "clawed") are not the name.
pub fn exact_name(text: &str, wake: &[String]) -> bool {
    fold(text).split(' ').any(|w| w == "claude" || wake.first().is_some_and(|k| k == w))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wake() -> Vec<String> {
        ["claude", "cloud", "clawed", "claud", "klaud", "klod", "clode"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_the_name_itself_and_nothing_more_is_the_name_alone() {
        let w = wake();
        for alone in ["Claude.", "Claude?", "Hey Claude", "Claude, please.", "cloud"] {
            assert!(name_alone(alone, &w), "{alone}");
        }
        for not in ["I'm back.", "You there?", "Back to work.", "Mic on.", "Unmute.", "Claude, wake up.", "Claude, run the tests."] {
            assert!(!name_alone(not, &w), "{not}");
        }
        assert!(exact_name("Claude.", &w) && exact_name("Hey Claude, open Claude in shop", &w));
        for near in ["Cloud.", "Clawed, run the tests", "I'm back", "hey Clyde"] {
            assert!(!exact_name(near, &w), "{near}");
        }
        let mine = vec!["jarvis".to_string()];
        assert!(exact_name("Jarvis?", &mine) && !exact_name("Travis", &mine));
    }

    fn r(text: &str) -> Route {
        route(text, &wake(), false, true).route
    }

    #[test]
    fn the_reply_style_is_switched_in_five_languages_and_an_instruction_stays_one() {
        let compact = [
            "Claude, compact mode.",
            "Claude, short answers.",
            "Keep it short.",
            "Short answers, please.",
            "Hey Claude, switch to compact mode",
            "Claude, can you keep your answers short from now on?",
            "Claude, be brief.",
            "Claude, kompakt läge.",
            "Korta svar, tack.",
            "Claude, håll det kort.",
            "Claude, kör korta svar nu",
            "Claude, Kompaktmodus bitte.",
            "Kurze Antworten.",
            "Claude, fass dich kurz.",
            "Claude, mode compact.",
            "Réponses courtes, s'il te plaît.",
            "Claude, sois bref.",
            "Claude, modo compacto.",
            "Respuestas cortas, por favor.",
            "Claude, sé breve.",
        ];
        for said in compact {
            assert_eq!(replies_asked(said, &wake()), Some(Local::Compact), "{said}");
        }
        let standard = [
            "Claude, standard mode.",
            "Normal answers.",
            "You can elaborate again.",
            "Claude, you can elaborate again.",
            "Claude, go back to standard.",
            "Claude, normal answers please",
            "Claude, standardläge.",
            "Normala svar.",
            "Claude, du kan utveckla igen.",
            "Claude, tillbaka till vanliga svar",
            "Claude, Standardmodus.",
            "Normale Antworten, bitte.",
            "Claude, wieder ausführliche Antworten",
            "Claude, mode standard.",
            "Réponses complètes.",
            "Claude, retour au mode normal",
            "Claude, modo estándar.",
            "Respuestas normales.",
            "Claude, vuelve al modo normal",
        ];
        for said in standard {
            assert_eq!(replies_asked(said, &wake()), Some(Local::Standard), "{said}");
        }
        // Instructions about the work, one-off requests for more, and a mode named without
        // the name (it may be an answer to Claude's own question): all for Claude.
        let for_claude = [
            "Keep the function short.",
            "Claude, keep the function short.",
            "Claude, make the summary shorter.",
            "Keep the commit message brief and push it.",
            "Claude, can you elaborate?",
            "Claude, explain that in detail.",
            "Claude, short answer: is it safe to deploy?",
            "Compact mode.",
            "Normal mode.",
            "Standard.",
            "Use the standard library.",
            "Claude, use the standard library.",
            "Claude, switch to dark mode.",
            "Claude, not short answers.",
            "Claude, from short to normal answers",
            "Håll funktionen kort.",
            "Claude, gör sammanfattningen kortare.",
            "Halte die Funktion kurz.",
            "Fais une fonction courte.",
            "Claude, haz la función más corta.",
            "Svara kort på frågan om databasen",
        ];
        for said in for_claude {
            assert_eq!(replies_asked(said, &wake()), None, "{said}");
        }
    }

    #[test]
    fn the_routing_table() {
        let steer = |s: &str| Route::Steer(s.to_string());
        let queue = |s: &str| Route::Queue(s.to_string());
        let aside = |s: &str| Route::Aside(s.to_string());
        let table: Vec<(&str, Route)> = vec![
            // Addressed by name: steer.
            ("Claude, use Postgres instead.", steer("use Postgres instead.")),
            ("Hey Claude, also check the session timeout", steer("also check the session timeout")),
            ("Okay, hey, Clawed: run the linter", steer("run the linter")),
            ("Hey Cloud run the tests", steer("run the tests")),
            ("Claude use the staging database", steer("use the staging database")),
            ("Claude can you also update the README", steer("can you also update the README")),
            ("Use Postgres instead, Claude.", steer("Use Postgres instead")),
            ("Claude, kör testerna igen", steer("kör testerna igen")),
            ("Claude, stop the server and restart it", steer("stop the server and restart it")),
            ("Claude, wait for the build before you deploy", steer("wait for the build before you deploy")),
            // Stop: the name and nothing but a stop word.
            ("Claude, stop.", Route::Stop),
            ("Claude stop", Route::Stop),
            ("Cloud, wait!", Route::Stop),
            ("Cloud stop", Route::Stop),
            ("Hey Claude, hold on please", Route::Stop),
            ("Claude, vänta", Route::Stop),
            ("Claude, vänta lite", Route::Stop),
            ("Claude, stopp", Route::Stop),
            ("Claude, warte mal", Route::Stop),
            ("Claude, arrête", Route::Stop),
            ("Claude, espera", Route::Stop),
            ("Claude, no, stop", Route::Stop),
            // Queue: the name and a "later", at either end.
            ("Claude, when you're done, run the full suite", queue("when you're done, run the full suite")),
            ("Claude, run the full suite when you're done", queue("run the full suite when you're done")),
            ("Claude, after this, update the changelog", queue("after this, update the changelog")),
            ("Claude, update the changelog afterwards", queue("update the changelog afterwards")),
            ("Claude, när du är klar, kör testerna", queue("när du är klar, kör testerna")),
            ("Claude, kör testerna sen", queue("kör testerna sen")),
            ("Claude, wenn du fertig bist, mach den Commit", queue("wenn du fertig bist, mach den Commit")),
            ("Claude, quand tu as fini, lance les tests", queue("quand tu as fini, lance les tests")),
            ("Claude, cuando termines, ejecuta las pruebas", queue("cuando termines, ejecuta las pruebas")),
            // Aside: with or without the name.
            ("By the way, what does the retry helper do?", aside("what does the retry helper do?")),
            ("Quick question: which port is the dev server on", aside("which port is the dev server on")),
            ("Claude, by the way, how many tests are there", aside("how many tests are there")),
            ("Förresten, vilken databas använder vi?", aside("vilken databas använder vi?")),
            ("En snabb fråga, vad heter funktionen", aside("vad heter funktionen")),
            ("Übrigens, welche Version läuft gerade?", aside("welche Version läuft gerade?")),
            ("Au fait, quel port utilise le serveur ?", aside("quel port utilise le serveur ?")),
            ("Por cierto, ¿qué rama estamos usando?", aside("¿qué rama estamos usando?")),
            // The name alone.
            ("Claude.", Route::Arm),
            ("Hey Claude?", Route::Arm),
            // Everything else.
            ("this is just me thinking aloud", Route::Ignore),
            ("Cloud providers are raising their prices again", Route::Ignore),
            ("Claude is pretty good at refactoring", Route::Ignore),
            ("Claude Code shipped a new version", Route::Ignore),
            ("clawed his way back into the game", Route::Ignore),
            ("please ask the cloud team about Claude", Route::Ignore),
            ("When you're done, come and see me in my office", Route::Ignore),
            ("After this, the weather", Route::Ignore),
            ("Wait!", Route::Ignore),
            ("Stop it, both of you", Route::Ignore),
            ("By the way.", Route::ArmAside),
            ("", Route::Ignore),
        ];
        for (said, want) in table {
            assert_eq!(r(said), want, "{said:?}");
        }
    }

    #[test]
    fn the_name_alone_arms_and_the_name_can_be_required_for_everything() {
        let armed = route("use Postgres instead", &wake(), true, true);
        assert_eq!((armed.route, armed.addressed), (Route::Steer("use Postgres instead".into()), true));
        assert_eq!(route("stop", &wake(), true, true).route, Route::Stop);
        assert_eq!(route("when you're done, run the tests", &wake(), true, true).route.name(), "queue");
        // wake = always: not even a side question without the name.
        assert_eq!(route("By the way, what port is it on?", &wake(), false, false).route, Route::Ignore);
        assert_eq!(route("Claude, by the way, what port is it on?", &wake(), false, false).route.name(), "aside");
    }

    #[test]
    fn after_an_idle_a_misheard_name_at_the_start_still_reaches_claude_and_a_television_does_not() {
        // Short "Claude?" and "hey Claude" as recognisers write them when they miss.
        for (said, want) in [
            ("Clawd?", "arm"),
            ("Klaude.", "arm"),
            ("Claudy, hello", "steer"),
            ("Clawd, run the tests again.", "steer"),
            ("Hey Clowd, skip the migration", "steer"),
            ("Klaut, kör testerna igen.", "steer"),
            ("Hey Lord.", "arm"),
            ("Hej Klod?", "arm"),
            ("Hello, Cloth.", "arm"),
            ("Hey Lord, hello", "arm"),
        ] {
            assert_eq!(r(said).name(), want, "{said}");
        }
        // Not the name, and not a way in: the room, a television, other people.
        for said in [
            "Cloudy skies all week across the region.",
            "Close the door behind you.",
            "Close.",
            "Clouds are gathering over the city.",
            "Clause four of the contract is the problem.",
            "Klaus, come and have a look at this.",
            "Hi Clara, how was the trip?",
            "Hi Claudia.",
            "Hey, load the truck and drive.",
            "Hello everyone and welcome back.",
            "Lord of the Rings is on tonight.",
            "Oh Lord.",
            "Glad you could make it.",
            "Claudette will be here at noon.",
            "And the cloudy weather continues tomorrow.",
        ] {
            assert_eq!(r(said), Route::Ignore, "{said}");
        }
        // Only at the start: in the middle of a sentence a near miss is just a word.
        assert_eq!(r("I told her, clawd, that it would rain"), Route::Ignore);
        assert_eq!(distance("claude", "clawd"), 2);
        assert_eq!((distance("klaud", "klaut"), distance("lord", "cloud"), distance("", "abc")), (1, 2, 3));
    }

    #[test]
    fn by_the_way_is_for_questions_and_only_at_the_start() {
        let steer = |s: &str| Route::Steer(s.to_string());
        let aside = |s: &str| Route::Aside(s.to_string());
        for (said, want) in [
            // A pause after the cue, with or without the name or a filler.
            ("By the way.", Route::ArmAside),
            ("by the way", Route::ArmAside),
            ("Oh, by the way...", Route::ArmAside),
            ("Förresten! Du...", Route::ArmAside),
            ("Förresten, du, vilken branch är vi på?", aside("vilken branch är vi på?")),
            ("Apropå det, hur många tester finns det?", aside("hur många tester finns det?")),
            ("Innan jag glömmer, vilken port kör den på?", aside("vilken port kör den på?")),
            ("One more thing, which file was that?", aside("which file was that?")),
            ("Übrigens, sag mal, welcher Branch ist das?", aside("welcher Branch ist das?")),
            ("Au fait, dis-moi, c'est quel fichier ?", aside("c'est quel fichier ?")),
            ("Por cierto, oye, ¿qué puerto usa?", aside("¿qué puerto usa?")),
            ("En sak till, vi ses på fredag", Route::Ignore),
            ("Claude, by the way.", Route::ArmAside),
            ("Förresten.", Route::ArmAside),
            // Fillers before the cue.
            ("So, by the way, what are we doing right now?", aside("what are we doing right now?")),
            ("oh by the way which branch are we on", aside("which branch are we on")),
            ("Okay, by the way, can you hear me?", aside("can you hear me?")),
            ("Förresten, har vi några tester?", aside("har vi några tester?")),
            // A statement after the cue: by name an instruction, without it room talk.
            ("Claude, by the way, also update the README.", steer("also update the README.")),
            ("Claude, by the way, when you're done, run the linter", Route::Queue("when you're done, run the linter".into())),
            ("Claude, by the way, stop.", Route::Stop),
            ("By the way, the meeting has moved to three.", Route::Ignore),
            ("By the way, use Postgres instead", Route::Ignore),
            ("And by the way the game starts at eight", Route::Ignore),
            // Anywhere but the start, the cue is just words.
            ("Claude, use Postgres instead, by the way.", steer("use Postgres instead, by the way.")),
            ("I was there yesterday, by the way.", Route::Ignore),
            ("I think by the way that it works", Route::Ignore),
            ("Well, you know, by the way, what time is it?", Route::Ignore),
        ] {
            assert_eq!(r(said), want, "{said:?}");
        }
        // The sentence after a bare cue and the spoken go-ahead is the side question, in any
        // words; a stop, a "later" or an instruction by name is sorted as usual.
        let primed = |s: &str, armed: bool| route_primed(s, &wake(), armed, true).route;
        assert_eq!(primed("what are we doing right now?", false), aside("what are we doing right now?"));
        assert_eq!(primed("how many tests are there", false), aside("how many tests are there"));
        assert_eq!(primed("tell me which database we are moving to", false), aside("tell me which database we are moving to"));
        assert_eq!(primed("hmm", false), Route::Ignore);
        assert_eq!(primed("Claude, when you're done, run the tests", false).name(), "queue");
        assert_eq!(primed("stop", true), Route::Stop);
        assert_eq!(primed("Claude, use Postgres instead", false), steer("use Postgres instead"));
        assert_eq!(primed("use Postgres instead", true), steer("use Postgres instead"));
        assert_eq!(primed("which port is it on?", true), aside("which port is it on?"));
        // wake = always: no cue works without the name.
        assert_eq!(route("By the way.", &wake(), false, false).route, Route::Ignore);
    }

    #[test]
    fn only_a_question_or_a_buried_later_is_worth_a_second_opinion() {
        let unsure = |s: &str| route(s, &wake(), false, true).unsure;
        for s in ["Claude, what does the retry helper do?", "Claude, how many tests are failing", "Claude, do the README later if there is time"] {
            assert!(unsure(s), "{s}");
        }
        for s in ["Claude, use Postgres instead.", "Claude, stop", "Claude, when you're done, run the tests", "By the way, what is this?", "not for you"] {
            assert!(!unsure(s), "{s}");
        }
    }

    #[test]
    fn short_answers_in_an_open_window() {
        let a = |s: &str| reply(s, &wake());
        for (said, want) in [
            ("No, now.", Reply::Now),
            ("now", Reply::Now),
            ("Nej, nu!", Reply::Now),
            ("Claude, do it now", Reply::Now),
            ("jetzt", Reply::Now),
            ("maintenant", Reply::Now),
            ("ahora", Reply::Now),
            ("Later.", Reply::Later),
            ("after this", Reply::Later),
            ("senare", Reply::Later),
            ("när du är klar", Reply::Later),
            ("Cancel that", Reply::Cancel),
            ("never mind", Reply::Cancel),
            ("Ångra", Reply::Cancel),
            ("glöm det", Reply::Cancel),
            ("No, continue", Reply::Continue),
            ("carry on", Reply::Continue),
            ("Fortsätt", Reply::Continue),
            ("mach weiter", Reply::Continue),
            ("Yes please", Reply::Yes),
            ("Ja tack.", Reply::Yes),
            ("gärna", Reply::Yes),
            ("oui", Reply::Yes),
            ("sí", Reply::Yes),
            ("No.", Reply::No),
            ("nej tack", Reply::No),
            ("nein danke", Reply::No),
        ] {
            assert_eq!(a(said), Some(want), "{said:?}");
        }
        for sentence in ["now we need to talk about the budget", "yes but first run the tests", "I will do it later this week", "no idea what that was", ""] {
            assert_eq!(a(sentence), None, "{sentence:?}");
        }
    }

    #[test]
    fn a_prompt_read_aloud_takes_yes_no_always_or_words() {
        let a = |t: &str| answer(t, &wake());
        for yes in [
            "Yes.",
            "yeah",
            "Yes, go ahead.",
            "Okay, do it",
            "ja",
            "Ja, kör.",
            "ja ja",
            "Claude, yes",
            "sure, sounds good",
            "Oui, vas-y.",
            "Sí, adelante",
            "Ja, mach das",
            "go for it",
        ] {
            assert_eq!(a(yes), Answer::Yes, "{yes}");
        }
        for no in ["No.", "nope", "Nej tack", "no, don't do it", "Nein", "non merci", "cancel", "avbryt", "Stop."] {
            assert_eq!(a(no), Answer::No, "{no}");
        }
        for always in ["Yes, always.", "always", "Ja, alltid.", "don't ask again", "Fråga inte igen", "Ja, immer", "oui toujours", "sí, siempre"] {
            assert_eq!(a(always), Answer::Always, "{always}");
        }
        for strong in ["Yes, run it.", "run it", "Ja, kör det.", "Ja, mach es", "Oui, lance-le", "Sí, hazlo."] {
            assert_eq!(a(strong), Answer::Strong, "{strong}");
        }
        // An approval is a whole utterance. Anything with more in it is for Claude to read.
        for words in
            ["Yes, but use Postgres instead", "No, call the file banana instead", "always use tabs here", "run it in the staging folder", "What does it do?"]
        {
            assert_eq!(a(words), Answer::Words(words.to_string()), "{words}");
        }
        assert_eq!(a("Claude, skip the tests for now"), Answer::Words("skip the tests for now".to_string()), "the name is not part of the answer");
    }

    #[test]
    fn an_option_is_chosen_by_its_name_or_its_number() {
        let labels = ["React (Recommended)", "Vue", "Plain HTML", "Something else"];
        let c = |t: &str| choose(t, &labels, false, &wake());
        assert_eq!(c("Vue"), [1]);
        assert_eq!(c("Let's go with React, I think."), [0], "a label inside a sentence");
        assert_eq!(c("plain"), [2], "part of a label, when it can mean only one");
        assert_eq!(c("the HTML one"), [2]);
        for (said, at) in [
            ("The second one.", 1),
            ("number three", 2),
            ("2", 1),
            ("Tvåan.", 1),
            ("den första", 0),
            ("Das dritte", 2),
            ("la deuxième", 1),
            ("el cuarto", 3),
            ("the last one", 3),
        ] {
            assert_eq!(c(said), [at], "{said}");
        }
        assert_eq!(c("I'd rather have one that works offline on a train"), Vec::<usize>::new(), "a long sentence with an 'one' in it is words");
        assert_eq!(c("Neither, use Svelte"), Vec::<usize>::new());
        assert_eq!(c("React and Vue"), Vec::<usize>::new(), "two answers to a question that takes one");
        assert_eq!(c("the fourth"), [3]);
        assert_eq!(choose("the fourth", &labels[..2], false, &wake()), Vec::<usize>::new(), "no such option");
        let many = |t: &str| choose(t, &labels, true, &wake());
        assert_eq!(many("React and Vue"), [0, 1]);
        assert_eq!(many("the first and the third"), [0, 2]);
        assert_eq!(many("ettan och tvåan"), [0, 1]);
    }

    #[test]
    fn parleys_own_commands_are_whole_utterances_in_five_languages() {
        for on in [
            "Follow in VS Code.",
            "Okay, follow along in Visual Studio Code please",
            "follow me in VSCode",
            "Claude, follow in V.S. Code",
            "Följ med i VS Code",
            "Följ i VS Code",
            "Se i VS Code",
            "Följläge.",
            "Follow mode.",
            "Folge in VS Code",
            "Folgemodus",
            "Suis dans VS Code",
            "Mode suivi",
            "Sigue en VS Code",
            "Modo seguimiento",
        ] {
            assert_eq!(local(on), Some(Local::Follow(true)), "{on}");
        }
        for off in ["Stop following.", "stop following in VS Code", "Sluta följa", "följ inte med", "Hör auf zu folgen", "Arrête de suivre", "Deja de seguir"]
        {
            assert_eq!(local(off), Some(Local::Follow(false)), "{off}");
        }
        for voice_off in ["Voice off.", "Röstläge av", "Sprachmodus aus", "Désactive le mode vocal", "Apaga el modo de voz"] {
            assert_eq!(local(voice_off), Some(Local::VoiceOff), "{voice_off}");
        }
        // "Stop listening" means the microphone, not voice mode (2.7.0).
        for mic_off in ["okay, stop listening", "Sluta lyssna", "Hör auf zuzuhören", "Arrête d'écouter", "Deja de escuchar"] {
            assert_eq!(local(mic_off), Some(Local::MicOff), "{mic_off}");
        }
        for ordinary in [
            "stop following the redirect",
            "follow the style of the other tests in VS Code",
            "they never stop listening to you",
            "the function should follow along with the cursor",
            "open the files in VS Code and fix the imports",
            "sluta följa den gamla standarden",
            "",
        ] {
            assert_eq!(local(ordinary), None, "{ordinary}");
        }
        // Asking to watch the work, anywhere and in any words, is for Claude: it shows its work
        // with its own tools. Only the editor named, or the bare switch, is parley's follow.
        for for_claude in [
            "follow along",
            "Let me follow along.",
            "Can I follow your work in the browser?",
            "Follow your work",
            "Let me watch what you're doing.",
            "Show me what you're working on in tldraw",
            "Follow along in the document",
            "Follow in the browser",
            "Följ med.",
            "Kan jag följa ditt jobb i webbläsaren?",
            "Visa vad du jobbar med",
            "Folge mit",
            "Kann ich deine Arbeit im Browser verfolgen?",
            "Je peux suivre ton travail dans le navigateur ?",
            "¿Puedo seguir tu trabajo en el navegador?",
        ] {
            assert_eq!(local(for_claude), None, "{for_claude}");
        }
    }

    #[test]
    fn a_sound_check_is_the_whole_utterance_and_nothing_longer() {
        for check in [
            "Can you hear me?",
            "Claude, can you hear me?",
            "Hey Claude, can you still hear me?",
            "Hello?",
            "Hello, hello!",
            "Hello? Can you hear me?",
            "Do you hear me?",
            "Are you there?",
            "Are you still there, Claude?",
            "Am I audible?",
            "Is this working?",
            "Is this thing on?",
            "Testing.",
            "Testing, testing.",
            "Test",
            "Testing, one, two, three.",
            "Testing 1, 2, 3",
            "Anyone there?",
            "Okay, can you hear me now?",
            "Hör du mig?",
            "Hör du mig fortfarande?",
            "Claude, är du där?",
            "Är du kvar?",
            "Hörs jag?",
            "Funkar det här?",
            "Hallå?",
            "Hallå, hör du mig?",
            "Hallo",
            "Testar, testar.",
            "Hörst du mich?",
            "Bist du da?",
            "Tu m'entends ?",
            "Tu es là ?",
            "¿Me oyes?",
            "¿Estás ahí?",
            "Hører du meg?",
            "Mi senti?",
        ] {
            assert_eq!(local(check), Some(Local::Ping), "{check}");
        }
        for ordinary in [
            "Can you hear me? Good, then run the tests",
            "Can you hear me, and can you run the tests?",
            "Hello, please fix the login bug",
            "Hello world",
            "Test the login flow",
            "Testing shows that the cache is stale",
            "Run the test",
            "Is this working as intended in the new parser?",
            "Are you there yet with the migration?",
            "Can you hear the fan in the recording?",
            "Hör du mig, kör testerna igen",
            "Testar du den nya grenen?",
            "Is the test there",
            "hello hello hello hello hello",
            "Claude",
            "please",
            "",
        ] {
            assert_eq!(local(ordinary), None, "{ordinary}");
        }
        // Folded as the other lists are: lower case, no diacritics, no punctuation.
        assert!(PING.iter().all(|p| *p == text::fold(p).split_whitespace().collect::<Vec<_>>().join(" ")));
        // No phrase of the other commands is a sound check, and none of these is one of them.
        for list in [MUTE, UNMUTE, MIC_OFF, MIC_ON, FOLLOW_ON, FOLLOW_OFF, text::OFF] {
            assert!(list.iter().all(|p| !ping(p)), "{list:?}");
        }
    }

    #[test]
    fn a_recap_is_one_word_in_any_language_with_the_name_or_without() {
        for asked in [
            "Recap.",
            "recap please",
            "Give me a recap.",
            "A recap?",
            "Claude, recap.",
            "Hey Claude, quick recap please",
            "Thor, recap.",
            "Cloud, a recap",
            "Re-cap.",
            "Recup.",
            "Can you recap what we did?",
            "Sammanfattning.",
            "Sammanfatta, tack.",
            "Ge mig en sammanfattning",
            "Zusammenfassung bitte",
            "Récapitulatif.",
            "Une petite récap ?",
            "Resumen, por favor.",
            "Dame un resumen",
            "Recapitulación",
            "Riepilogo",
            "Samenvatting",
            "Oppsummering",
        ] {
            assert!(recap_asked(asked, &wake()), "{asked}");
        }
        for not in [
            "Where are we?",
            "Vad har vi gjort hittills?",
            "Summarize the session",
            "Resume.",
            "Remap.",
            "Reap",
            "Recap the changes in the README",
            "Write a recap of the release in the changelog",
            "The recap is wrong",
            "No recap.",
            "Don't recap.",
            "Keine Zusammenfassung",
            "I already gave a recap to the team yesterday",
            "Fix the recap feature",
            "recipe",
            "",
        ] {
            assert!(!recap_asked(not, &wake()), "{not}");
        }
    }

    #[test]
    fn a_switch_at_the_end_of_a_sentence_or_asked_for_politely_is_parleys() {
        let table: Vec<(&str, Option<Local>)> = vec![
            // Found in real use: a request, and then the switch itself.
            ("Can we set my microphone to off, please? Mic off.", Some(Local::MicOff)),
            ("Can we set my microphone to off, please?", Some(Local::MicOff)),
            ("Please switch the microphone off.", Some(Local::MicOff)),
            ("Could you mute, please?", Some(Local::Mute)),
            ("Can you mute?", Some(Local::Mute)),
            ("Kan du stänga av mikrofonen?", Some(Local::MicOff)),
            ("Okay, that's enough for now. Voice off.", Some(Local::VoiceOff)),
            ("Thanks, that was great. Mute.", Some(Local::Mute)),
            ("Right. Mic on.", Some(Local::MicOn)),
            ("Please turn my mic on", Some(Local::MicOn)),
            // The same, asked for in Swedish, German, French and Spanish.
            ("Kan du slå på mikrofonen?", Some(Local::MicOn)),
            ("Kan du snälla sätta på mikrofonen?", Some(Local::MicOn)),
            ("Kannst du das Mikrofon anmachen?", Some(Local::MicOn)),
            ("Bitte mach das Mikrofon an.", Some(Local::MicOn)),
            ("Kannst du das Mikrofon ausmachen?", Some(Local::MicOff)),
            ("Peux-tu rallumer le micro ?", Some(Local::MicOn)),
            ("Tu peux allumer le micro, s'il te plaît ?", Some(Local::MicOn)),
            ("S'il te plaît, active le micro.", Some(Local::MicOn)),
            ("¿Puedes encender el micrófono?", Some(Local::MicOn)),
            ("Por favor, enciende mi micrófono.", Some(Local::MicOn)),
            ("¿Puedes apagar el micrófono?", Some(Local::MicOff)),
            ("Kannst du erklären, wie das Mikrofon angemacht wird?", None),
            // A sentence about a microphone or about muting is a sentence for Claude.
            ("Can you mute the notifications in the app?", None),
            ("Please add a mic off toggle to the settings page.", None),
            ("The bug happens when I say mic off.", None),
            ("I said mic off. But it kept listening to me.", None),
            ("The mute button is broken. Fix it.", None),
            ("Can you explain how mute works?", None),
            ("Turn off the microphone permission check in the tests", None),
            ("Mute.", None), // a whole utterance: `local` has it
            ("", None),
        ];
        for (said, want) in table {
            assert_eq!(switch_in(said), want, "{said:?}");
        }
    }

    #[test]
    fn with_the_microphone_off_only_a_way_back_gets_through() {
        for back in [
            "Mic on.",
            "Mike on.",
            "Mic. On.",
            "Micon",
            "Mick on",
            "My con.",
            "Mic on, please.",
            "Claude, mic on",
            "Microphone on",
            "Slå på micken.",
            "Slå mick på",
            "Mikrofon på",
            "Please turn my mic on.",
            "Kan du slå på mikrofonen?",
            "Kannst du das Mikrofon anmachen?",
            "Peux-tu rallumer le micro ?",
            "¿Puedes encender el micrófono?",
            "Wake up.",
            "Vakna!",
            "I'm back",
            "Claude, listen.",
            "Claude, I'm back.",
            "Hey Claude, are you there?",
            "Claude?",
            "Clawd, can you hear me?",
            "Claude, let's go.",
        ] {
            assert!(wakes(back, &wake()), "{back}");
        }
        for not in [
            "Mic off.",
            "Mike off",
            "Microphone off",
            "Mikrofon av",
            "Slå mick av.",
            "Stäng av micken",
            "Kannst du das Mikrofon ausmachen?",
            "Please turn my mic off.",
            "Are you there?",
            "Can you hear me?",
            "Claude, book the tickets for Friday",
            "Claude is great at this",
            "thank you",
            "my cousin is on the phone",
            "Claude, mute",
            "Listen.",
            "",
        ] {
            assert!(!wakes(not, &wake()), "{not}");
        }
    }

    #[test]
    fn the_microphone_is_switched_in_loose_wording_too() {
        for off in ["Slå mick av.", "Myck av.", "Mick A.", "Mic af", "Stäng av micken", "Claude, slå av mikrofonen", "turn my mike off", "Mikro bitte aus"] {
            assert_eq!(local(off), Some(Local::MicOff), "{off}");
        }
        for on in ["Slå på micken", "Slå mick på", "Mikro an", "switch the mic on please"] {
            assert_eq!(local(on), Some(Local::MicOn), "{on}");
        }
        for not in ["slå av", "micken är på bordet", "turn the lights off", "mic check on stage two", "min mick är av och jag hör inget"] {
            assert!(!matches!(local(not), Some(Local::MicOff | Local::MicOn)), "{not}");
        }
    }

    /// The labelled corpus: `label <tab> kind <tab> language <tab> what the recogniser wrote`.
    /// Kinds: `explicit` (a phrase from the documentation, must route exactly), `natural`
    /// (the same intent in looser words), `stt` (a realistic mishearing), `bg` (speech in
    /// the room that is not for parley: television, podcast, a phone call, thinking aloud).
    #[test]
    fn the_corpus_routes_as_labelled_and_background_speech_never_reaches_claude() {
        let corpus = include_str!("../tests/corpus.tsv");
        let rows: Vec<(&str, &str, &str, &str)> = corpus
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| {
                let f: Vec<&str> = l.splitn(4, '\t').collect();
                assert_eq!(f.len(), 4, "malformed corpus line: {l}");
                (f[0], f[1], f[2], f[3])
            })
            .collect();
        assert!(rows.len() >= 150, "the corpus has {} utterances", rows.len());
        let routes = ["ignore", "arm", "steer", "queue", "aside", "stop"];
        let mut wrong = Vec::new();
        let mut table = std::collections::BTreeMap::<(&str, &str), u32>::new();
        for (label, kind, lang, said) in &rows {
            assert!(
                routes.contains(label) && ["explicit", "natural", "stt", "bg"].contains(kind) && crate::text::lang2(lang).is_some(),
                "{label} {kind} {lang}"
            );
            let got = r(said).name();
            *table.entry((label, got)).or_default() += 1;
            if got != *label {
                wrong.push(format!("{kind:<8} {lang}  wanted {label:<6} got {got:<6} {said}"));
            }
            // The two promises that are not statistics.
            if *kind == "bg" {
                assert!(matches!(got, "ignore" | "aside"), "background speech reached Claude as {got}: {said}");
            }
            if *kind == "explicit" {
                assert_eq!(got, *label, "an explicit phrase was misrouted: {said}");
            }
        }
        let count = |want: Option<&str>, got: Option<&str>| {
            table.iter().filter(|((w, g), _)| want.is_none_or(|x| x == *w) && got.is_none_or(|x| x == *g)).map(|(_, n)| n).sum::<u32>()
        };
        out!("CORPUS {} utterances, {} misrouted", rows.len(), wrong.len());
        for route in routes {
            let (hit, labelled, routed) = (count(Some(route), Some(route)), count(Some(route), None), count(None, Some(route)));
            let pct = |a: u32, b: u32| if b == 0 { "n/a".to_string() } else { format!("{:.1}%", 100.0 * f64::from(a) / f64::from(b)) };
            out!("CORPUS {route:<6} labelled {labelled:>3}  routed {routed:>3}  precision {:>6}  recall {:>6}", pct(hit, routed), pct(hit, labelled));
        }
        for line in &wrong {
            out!("CORPUS miss: {line}");
        }
        // Speech meant for Claude that was dropped is the miss that matters: it must stay rare.
        let (dropped, meant) = (count(Some("steer"), Some("ignore")), count(Some("steer"), None));
        out!("CORPUS steer heard as ignore: {dropped} of {meant}");
        assert!(dropped * 10 <= meant, "{dropped} of {meant} steers were ignored");
        assert!(wrong.len() * 100 <= rows.len() * 6, "{} of {} misrouted", wrong.len(), rows.len());
    }
}
