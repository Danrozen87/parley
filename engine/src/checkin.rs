//! What the check-in says while Claude works in silence (live.rs, `keep_pulse`).
//!
//! One fixed sentence heard every minute of a long task stops meaning anything, and it
//! sounds like nobody is there. So the check-in is written for its moment by the second
//! model of the fast lane (lane.rs), from what is really going on: what the user asked for,
//! what Claude last said aloud, its latest steps, how long it has been. It is asked for a
//! couple of seconds before it is due, and a line that is not in hand when it is due is not
//! waited for: the check-in then comes from a pool of plain sentences instead, chosen by how
//! long the work has run and never the same twice in a row.
//!
//! The pool is written per language as a native speaker says it on a call, not as
//! translations of one sentence. A language outside the five gets the English pool.

use crate::cfg::{t, Msg, LANGS};
use crate::hooks::{self, Session};
use crate::{live, record, text};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::Duration;

/// How long the work has run, as the pool sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tier {
    /// Under 45 seconds: a light word.
    Early,
    /// Under two and a half minutes: the wait is owned.
    While,
    /// Longer: it is a long one, and that is said.
    Long,
}

impl Tier {
    pub fn of(turn: Duration) -> Tier {
        match turn.as_secs() {
            0..45 => Tier::Early,
            45..150 => Tier::While,
            _ => Tier::Long,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Tier::Early => "early",
            Tier::While => "a while",
            Tier::Long => "long",
        }
    }
}

/// The pool, in LANGS order, each as (early, a while, long). The first early one is the
/// plain check-in of 2.6.0 (`Msg::StillWorking`).
const POOL: [[[&str; 3]; 3]; 5] = [
    [
        ["", "Still on it, nothing to report yet.", "Working away, nothing new so far."],
        ["Still going, this one takes a bit longer.", "Still at it, working my way through.", "Taking a little while, but it's moving."],
        ["Sorry, this is a long one. Still on it.", "Still here, still working through it.", "This is taking a while. I haven't forgotten you."],
    ],
    [
        ["", "Är kvar i det, inget nytt än.", "Håller på med det fortfarande."],
        ["Det tar lite tid, men det rullar på.", "Fortfarande igång, det här tar en stund.", "Tuggar vidare på det."],
        ["Det här drar ut på tiden, men jag är kvar.", "Förlåt att det dröjer, jobbar fortfarande.", "Fortfarande här. Det är ett långt pass, det här."],
    ],
    [
        ["", "Bin noch dran, noch nichts Neues.", "Läuft noch, ich melde mich."],
        ["Dauert ein bisschen, aber ich bin dran.", "Noch nicht fertig, das braucht etwas.", "Zieht sich etwas, läuft aber."],
        ["Sorry, das dauert länger. Bin weiter dran.", "Bin noch da, das ist ein größerer Brocken.", "Immer noch dran, ich hab dich nicht vergessen."],
    ],
    [
        ["", "Toujours dessus, rien de nouveau pour l'instant.", "Je bosse dessus, pas encore de nouvelles."],
        ["Ça prend un peu de temps, mais je suis dessus.", "Pas encore fini, ça demande un moment.", "Toujours en cours, ça prend son temps."],
        ["Désolé, c'est long. Je suis toujours dessus.", "Toujours là, c'est un gros morceau.", "Ça traîne un peu, mais je ne lâche pas."],
    ],
    [
        ["", "Sigo en ello, nada nuevo todavía.", "Aquí sigo, trabajando en ello."],
        ["Está tardando un poco, pero sigo.", "Todavía no he terminado, lleva su tiempo.", "Sigo dándole, esto tarda un rato."],
        ["Perdona la espera, sigo con ello.", "Sigo aquí, esto va para largo.", "Esto se está alargando, pero no lo suelto."],
    ],
];

/// The pool's lines for one language and tier.
pub fn pool(lang: Option<&str>, tier: Tier) -> [&'static str; 3] {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    let mut lines = POOL[i][tier as usize];
    if tier == Tier::Early {
        lines[0] = t(lang, Msg::StillWorking);
    }
    lines
}

/// A line from the pool: one of this tier's not said yet in this piece of work (`said`)
/// and not the one said last (`last`, a hash of it); with none left, one of the tier before
/// it; with none left there either, any of this tier but the last. `seed` picks among them.
pub fn pick(lang: Option<&str>, tier: Tier, said: &[String], last: Option<u64>, seed: u64) -> &'static str {
    let fresh = |l: &&str| !said.iter().any(|s| s == l) && last != Some(text::fnv(l));
    let mut tiers = vec![tier];
    tiers.extend(match tier {
        Tier::Long => [Tier::While, Tier::Early].as_slice(),
        Tier::While => [Tier::Early].as_slice(),
        Tier::Early => [].as_slice(),
    });
    for t in tiers {
        let found: Vec<&str> = pool(lang, t).into_iter().filter(fresh).collect();
        if !found.is_empty() {
            return found[(seed % found.len() as u64) as usize];
        }
    }
    let rest: Vec<&str> = pool(lang, tier).into_iter().filter(|l| last != Some(text::fnv(l))).collect();
    rest[(seed % rest.len() as u64) as usize]
}

/// The check-in said last in this session, as a hash: the next one is never the same.
pub fn last(st: &Session) -> Option<u64> {
    fs::read_to_string(st.path("checkin")).ok().and_then(|h| u64::from_str_radix(h.trim(), 16).ok())
}

pub fn said(st: &Session, line: &str) {
    let _ = fs::write(st.path("checkin"), format!("{:016x}", text::fnv(line)));
}

/// What the model is given to write a check-in from. Everything in it is already in the
/// session: nothing is looked up, nothing leaves the machine but to the lane.
#[derive(Default)]
pub struct Moment {
    /// What the user asked for in this piece of work.
    pub request: String,
    /// The last line Claude wrote for the ear.
    pub last_said: String,
    /// Claude's latest steps, as "tool: its own description".
    pub work: Vec<String>,
    /// The descriptions alone: a check-in may not read one out.
    pub steps: Vec<String>,
    pub helpers: usize,
    pub turn: Duration,
    pub quiet: Duration,
    /// The check-ins already said in this piece of work.
    pub before: Vec<String>,
    pub lang: Option<&'static str>,
}

/// How long, the way people say it on a call: "under a minute", "about two minutes".
fn span(d: Duration) -> &'static str {
    match d.as_secs() {
        0..40 => "under a minute",
        40..80 => "about a minute",
        80..105 => "a minute and a half",
        105..150 => "about two minutes",
        150..210 => "nearly three minutes",
        210..270 => "about four minutes",
        270..420 => "five minutes or so",
        420..720 => "several minutes",
        720..1500 => "a quarter of an hour or more",
        _ => "more than half an hour",
    }
}

impl Moment {
    /// Gather it: the user's words for this turn (`said`, empty for a typed one), the
    /// session's transcript, and the record when it is kept.
    pub fn gather(st: &Session, said: &str, transcript: Option<&Path>, lang: Option<&'static str>) -> Moment {
        let mut m = Moment { lang, ..Moment::default() };
        if let Some(tail) = transcript.and_then(|t| hooks::tail(t, 256 * 1024)) {
            m.read(&tail);
        }
        if !said.trim().is_empty() {
            m.request = said.trim().to_string();
        }
        if m.request.is_empty() {
            m.request = record::last_said(st).map(|r| r.text).unwrap_or_default();
        }
        if m.last_said.is_empty() {
            m.last_said = record::last_spoken(st).unwrap_or_default();
        }
        m.request = m.request.chars().take(400).collect();
        m.helpers = fs::read_to_string(st.path("agents")).map(|a| a.lines().filter(|l| !l.trim().is_empty()).count()).unwrap_or(0);
        m
    }

    /// The newest request in a transcript, Claude's steps since it, and its last line for the ear.
    fn read(&mut self, tail: &str) {
        for line in tail.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            if v["isSidechain"] == true || v["isMeta"] == true {
                continue;
            }
            let content = &v["message"]["content"];
            let blocks = || content.as_array().into_iter().flatten();
            let asked = |s: &str| !s.trim().is_empty() && !s.starts_with('<') && !s.starts_with("[Request interrupted");
            match v["type"].as_str() {
                Some("user") => {
                    let words = content.as_str().map(str::to_string).or_else(|| {
                        let texts: Vec<&str> = blocks().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
                        (!texts.is_empty()).then(|| texts.join(" "))
                    });
                    if let Some(words) = words.filter(|w| asked(w)) {
                        self.request = words;
                        (self.work, self.steps) = (Vec::new(), Vec::new());
                    }
                }
                // Spoken words that reached the session while Claude worked.
                Some("attachment") if v["attachment"]["type"] == "queued_command" => {
                    let prompt = v["attachment"]["prompt"].as_str().unwrap_or("");
                    if let Some(said) = prompt.split("\n\n").nth(1).filter(|_| prompt.contains('🎙')).filter(|s| asked(s)) {
                        self.request = said.to_string();
                    }
                }
                Some("assistant") => {
                    for b in blocks() {
                        match b["type"].as_str() {
                            Some("text") => {
                                if let Some(line) = b["text"].as_str().and_then(|t| text::spoken_lines(t).pop()) {
                                    self.last_said = line;
                                }
                            }
                            Some("tool_use") => {
                                let name = b["name"].as_str().unwrap_or("");
                                if let Some((_, detail)) = live::activity(name, &b["input"]) {
                                    self.work.push(format!("{name}: {detail}"));
                                    self.steps.push(detail);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        let keep = |v: &mut Vec<String>| drop(v.drain(..v.len().saturating_sub(4)));
        keep(&mut self.work);
        keep(&mut self.steps);
    }

    /// The question for the lane (lane.rs, the `<checkin>` shape).
    pub fn question(&self) -> String {
        let or_none = |s: &str| if s.trim().is_empty() { "(none)".to_string() } else { s.trim().to_string() };
        let work = if self.work.is_empty() { "(none)".to_string() } else { self.work.iter().map(|w| format!("- {w}")).collect::<Vec<_>>().join("\n") };
        let helpers = match self.helpers {
            0 => "none".to_string(),
            1 => "1 helper agent is working".to_string(),
            n => format!("{n} helper agents are working"),
        };
        let before = if self.before.is_empty() { "(none)".to_string() } else { self.before.join("\n") };
        format!(
            "<checkin>\n<language>\n{}\n</language>\n<request>\n{}\n</request>\n<last_said>\n{}\n</last_said>\n<work>\n{work}\n</work>\n<helpers>\n{helpers}\n</helpers>\n<time>\nThe work has run {}. Nothing has been said for {}. This is check-in number {}.\n</time>\n<said_already>\n{before}\n</said_already>\n</checkin>",
            text::lang_name(self.lang),
            or_none(&self.request),
            or_none(&self.last_said),
            span(self.turn),
            span(self.quiet),
            self.before.len() + 1,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tier_follows_how_long_the_work_has_run() {
        let s = Duration::from_secs;
        assert_eq!(
            [Tier::of(s(0)), Tier::of(s(44)), Tier::of(s(45)), Tier::of(s(149)), Tier::of(s(150)), Tier::of(s(3600))],
            [Tier::Early, Tier::Early, Tier::While, Tier::While, Tier::Long, Tier::Long]
        );
        assert!(pool(None, Tier::Early).contains(&"Still working on it."), "the plain one is still there, early");
        assert!(pool(Some("sv"), Tier::Long).contains(&"Förlåt att det dröjer, jobbar fortfarande."));
        assert_eq!(pool(Some("pl"), Tier::While), pool(None, Tier::While), "another language gets the English pool");
    }

    #[test]
    fn the_pool_is_written_for_the_ear_in_every_language() {
        for (i, lang) in LANGS.iter().enumerate() {
            let mut all: Vec<&str> = Vec::new();
            for tier in [Tier::Early, Tier::While, Tier::Long] {
                all.extend(pool(Some(lang), tier));
            }
            assert_eq!(all.len(), 9);
            for line in &all {
                assert!(!line.is_empty() && !line.contains(['—', '?', '`']) && line.split_whitespace().count() <= 12, "{lang}: {line}");
            }
            all.sort_unstable();
            all.dedup();
            assert_eq!(all.len(), 9, "{lang}: every line is its own");
            assert!(i == 0 || POOL[i][1][0] != POOL[0][1][0]);
        }
    }

    #[test]
    fn a_line_is_not_said_twice_in_a_row_or_twice_while_others_remain() {
        for seed in 0..40u64 {
            let mut said: Vec<String> = Vec::new();
            let mut last = None;
            // Nine check-ins in one long piece of work: every line of the long tier, then of
            // the tiers before it, before any comes again.
            for _ in 0..9 {
                let line = pick(Some("sv"), Tier::Long, &said, last, seed.wrapping_mul(2_654_435_761).wrapping_add(said.len() as u64));
                assert!(!said.iter().any(|s| s == line), "seed {seed}: {line} again while others remain");
                last = Some(text::fnv(line));
                said.push(line.to_string());
            }
            // All used up: a repeat now, but never the one just said.
            let again = pick(Some("sv"), Tier::Long, &said, last, seed);
            assert_ne!(Some(text::fnv(again)), last);
            assert!(pool(Some("sv"), Tier::Long).contains(&again));
        }
        // Across turns: the first of a new turn is not the last of the one before.
        let first = pick(None, Tier::Early, &[], None, 0);
        for seed in 0..10 {
            assert_ne!(pick(None, Tier::Early, &[], Some(text::fnv(first)), seed), first);
        }
    }

    #[test]
    fn the_material_is_read_from_the_transcript_this_piece_of_work_only() {
        let lines = [
            serde_json::json!({ "type": "user", "message": { "content": "Fix the flaky login test." } }),
            serde_json::json!({ "type": "assistant", "message": { "content": [
                { "type": "text", "text": "Looking.\n\n🔊 I found the flaky test, it races the session timer." },
                { "type": "tool_use", "name": "Bash", "input": { "command": "rm -rf x", "description": "Remove the old build" } },
            ] } }),
            serde_json::json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "content": "ok" }] } }),
            serde_json::json!({ "type": "user", "message": { "content": "Now run the whole suite." } }),
            serde_json::json!({ "type": "assistant", "isSidechain": true, "message": { "content": [
                { "type": "tool_use", "name": "Bash", "input": { "description": "A helper's own step" } },
            ] } }),
            serde_json::json!({ "type": "assistant", "message": { "content": [
                { "type": "tool_use", "name": "Bash", "input": { "command": "cargo test", "description": "Run the full test suite" } },
                { "type": "tool_use", "name": "Edit", "input": { "file_path": "/a/src/auth.rs" } },
            ] } }),
        ];
        let mut m = Moment::default();
        m.read(&lines.iter().map(|l| l.to_string() + "\n").collect::<String>());
        assert_eq!(m.request, "Now run the whole suite.");
        assert_eq!(m.last_said, "I found the flaky test, it races the session timer.");
        assert_eq!(m.work, ["Bash: Run the full test suite", "Edit: auth.rs"], "this request's steps, Claude's own, never a command line");
        m.turn = Duration::from_secs(130);
        m.quiet = Duration::from_secs(61);
        m.before = vec!["The tests are running.".into()];
        let q = m.question();
        assert!(q.starts_with("<checkin>\n<language>\nEnglish\n</language>\n<request>\nNow run the whole suite.\n</request>"), "{q}");
        assert!(q.contains("The work has run about two minutes. Nothing has been said for about a minute. This is check-in number 2."), "{q}");
        assert!(q.contains("<said_already>\nThe tests are running.\n</said_already>") && !q.contains("cargo test") && !q.contains("rm -rf"), "{q}");
    }
}
