//! What is worth saying aloud, and why.
//!
//! Someone who is listening instead of watching wants the things that need them: a
//! decision, a blocker, the result. The step Claude is on is on the screen for whoever
//! looks at it. So everything parley could say on its own account gets a score here, and
//! is said only when the score reaches what the `detail` setting asks for.
//!
//! The rules settle the clear cases at once. A step or a note that falls just short is a
//! grey case: whether "Run the database migration" matters more than "List the files"
//! depends on what it says and on what the user asked for, and that is a question for a
//! model. The fast lane (lane.rs) answers it in about half a second. Without an answer in
//! time, a grey case is held back: silence is the safe side.
//!
//! Every verdict goes to the log with its score, so "why did it say that" has an answer.

use crate::cfg::{log, Cfg};
use crate::hooks::Session;
use crate::lane;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
#[allow(dead_code)] // the kinds that are always said are in the table for the record
pub enum Kind {
    /// A prompt that waits for the user: permission, a plan, a choice.
    Decision,
    /// The turn failed, or cannot go on.
    Blocker,
    /// What Claude wrote for the ear.
    OwnLine,
    /// "Got it": the user's words arrived.
    Receipt,
    /// The last helper agent is back.
    HelpersBack,
    /// "Still on it", after a long silence.
    CheckIn,
    /// A sentence Claude wrote for the screen before it acted.
    Note,
    /// Several helper agents were started.
    HelpersOut,
    /// A step Claude is taking, in its own words.
    Step,
    /// One helper of several is back.
    HelperBack,
}

pub struct Event<'a> {
    pub kind: Kind,
    /// The step or the note itself; never logged.
    pub detail: &'a str,
    /// A helper agent's doing, not Claude's.
    pub helper: bool,
    /// It changes something that is hard to take back.
    pub weighty: bool,
    /// Said by the session in front (fleet.rs). A session that is not stays silent while
    /// it works: only a decision or a blocker gets through, with its name before it, and its
    /// closing line (hooks.rs, `turn`).
    pub front: bool,
}

impl Event<'_> {
    pub fn of(kind: Kind) -> Event<'static> {
        Event { kind, detail: "", helper: false, weighty: false, front: true }
    }
}

/// How far below the bar a step or a note may be and still be put to the model.
const GREY: i32 = 20;

/// The score an event must reach: `low` is decisions, blockers, results and Claude's own
/// lines; `normal` adds signs of life; `high` is everything.
pub fn bar(detail: &str, muted: bool) -> i32 {
    match detail {
        _ if muted => 95,
        "low" => 70,
        "high" => 10,
        _ => 50,
    }
}

/// With compact replies (replies.rs) the user wants the answer and little else, so what
/// parley says on its own account is held to the bar of `low`: decisions, blockers, receipts
/// and Claude's own lines. The check-in keeps its bar, as the one sign of life in work that
/// Claude now does in silence; with routine steps held back it has no step to quote, and
/// says only that Claude is still at it.
pub fn compact_bar(kind: Kind, level: i32, compact: bool) -> i32 {
    if compact && kind != Kind::CheckIn {
        level.max(bar("low", false))
    } else {
        level
    }
}

pub fn score(e: &Event) -> i32 {
    let base = match e.kind {
        Kind::Decision => 100,
        Kind::Blocker => 90,
        Kind::OwnLine => 80,
        Kind::Receipt => 70,
        Kind::HelpersBack => 55,
        Kind::CheckIn => 50,
        Kind::Note => 40,
        Kind::HelpersOut => 50,
        Kind::Step => 35,
        Kind::HelperBack => 25,
    };
    base + if e.weighty { 30 } else { 0 } - if e.helper { 15 } else { 0 }
}

#[derive(PartialEq, Debug)]
pub enum Verdict {
    Say,
    Hold,
    /// Too close to call by rule: a model reads it.
    Grey,
}

pub fn rule(e: &Event, bar: i32) -> Verdict {
    let score = score(e);
    if score >= bar {
        Verdict::Say
    } else if matches!(e.kind, Kind::Step | Kind::Note) && !e.detail.is_empty() && score >= bar - GREY {
        Verdict::Grey
    } else {
        Verdict::Hold
    }
}

/// Has the user muted Claude's voice ("Claude, mute")? Then only a prompt that waits for
/// an answer is said.
pub fn muted(st: &Session) -> bool {
    st.path("mute").exists()
}

/// Has the user switched their own microphone off ("Claude, mic off")? Then nothing they
/// say reaches Claude until "mic on", and prompts stay on the screen.
pub fn deaf(st: &Session) -> bool {
    st.path("deaf").exists()
}

/// Should this be said? Logs the verdict and its reason, never the words.
pub fn wanted(st: &Session, cfg: &Cfg, transcript: Option<&str>, e: &Event) -> bool {
    if !e.front && !matches!(e.kind, Kind::Decision | Kind::Blocker) {
        log(&format!("held back {:?}: this session is not in front", e.kind));
        return false;
    }
    let bar = compact_bar(e.kind, bar(cfg.get("detail"), muted(st)), crate::replies::compact(st, cfg));
    let (score, verdict) = (score(e), rule(e, bar));
    let (say, why) = match verdict {
        Verdict::Say => (true, "by rule".to_string()),
        Verdict::Hold => (false, "by rule".to_string()),
        Verdict::Grey if !lane::wanted(cfg) => (false, "a grey case, and no model to ask".to_string()),
        Verdict::Grey => {
            let budget = Duration::from_millis(cfg.num("lane_budget_ms", 200.0, 5000.0) as u64);
            lane::ensure(st, cfg); // warm for the next one, if it was not running yet
            match lane::worth(st, transcript, e.detail, budget) {
                Some(say) => (say, "a grey case, judged by the model".to_string()),
                None => (false, "a grey case, and no answer in time".to_string()),
            }
        }
    };
    // What is always said needs no line in the log.
    if score < 70 {
        log(&format!("{} {:?}: score {score}, needs {bar} ({why})", if say { "said" } else { "held back" }, e.kind));
    }
    say
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(detail: &str, helper: bool, weighty: bool) -> Event<'_> {
        Event { kind: Kind::Step, detail, helper, weighty, front: true }
    }

    #[test]
    fn what_needs_the_user_is_always_said_and_routine_steps_are_not() {
        for level in ["low", "normal", "high"] {
            for kind in [Kind::Decision, Kind::Blocker, Kind::OwnLine, Kind::Receipt] {
                assert_eq!(rule(&Event::of(kind), bar(level, false)), Verdict::Say, "{kind:?} at {level}");
            }
        }
        let normal = bar("normal", false);
        assert_eq!(rule(&Event::of(Kind::CheckIn), normal), Verdict::Say);
        assert_eq!(rule(&Event::of(Kind::HelpersBack), normal), Verdict::Say);
        assert_eq!(rule(&Event::of(Kind::HelpersOut), normal), Verdict::Say, "work handed to several helpers is a turn in the work");
        assert_eq!(rule(&Event::of(Kind::HelperBack), normal), Verdict::Hold, "one of several coming back is not: a count has nothing for a model to read");
        assert_eq!(rule(&step("List the files", false, false), normal), Verdict::Grey, "what a step is worth depends on what it says");
        assert_eq!(rule(&step("", false, false), normal), Verdict::Hold, "nothing to read, nothing to ask");
        assert_eq!(rule(&step("Force-push the branch", false, true), normal), Verdict::Say, "hard to take back: said without asking anyone");
        assert_eq!(rule(&step("Read the config", true, false), normal), Verdict::Hold, "a helper's routine step is not even grey");
    }

    #[test]
    fn low_keeps_to_decisions_and_results_and_high_says_everything() {
        let (low, high) = (bar("low", false), bar("high", false));
        for kind in [Kind::CheckIn, Kind::HelpersBack, Kind::Note, Kind::HelpersOut, Kind::HelperBack] {
            assert_eq!(rule(&Event::of(kind), low), Verdict::Hold, "{kind:?}");
            assert_eq!(rule(&Event::of(kind), high), Verdict::Say, "{kind:?}");
        }
        assert_eq!(rule(&step("Force-push the branch", false, true), low), Verdict::Grey);
        assert_eq!(rule(&step("List the files", false, false), low), Verdict::Hold);
        assert_eq!(rule(&step("List the files", true, false), high), Verdict::Say);
        // Muted by the user's word: only a decision gets through, whatever the setting.
        for kind in [Kind::Blocker, Kind::OwnLine, Kind::Receipt, Kind::CheckIn] {
            assert_eq!(rule(&Event::of(kind), bar("high", true)), Verdict::Hold, "{kind:?}");
        }
        assert_eq!(rule(&Event::of(Kind::Decision), bar("low", true)), Verdict::Say);
    }

    #[test]
    fn a_session_not_in_front_says_only_what_needs_the_user() {
        assert!(!rule_front(Kind::CheckIn) && !rule_front(Kind::Step) && !rule_front(Kind::OwnLine) && !rule_front(Kind::HelpersBack));
        assert!(rule_front(Kind::Decision) && rule_front(Kind::Blocker));
    }

    /// What `wanted` lets through from a session not in front, before any bar.
    fn rule_front(kind: Kind) -> bool {
        matches!(kind, Kind::Decision | Kind::Blocker)
    }

    #[test]
    fn compact_replies_hold_routine_narration_and_keep_what_needs_the_user() {
        let compact = |kind: Kind, level: &str| compact_bar(kind, bar(level, false), true);
        for kind in [Kind::Decision, Kind::Blocker, Kind::OwnLine, Kind::Receipt] {
            assert_eq!(rule(&Event::of(kind), compact(kind, "high")), Verdict::Say, "{kind:?}");
        }
        for kind in [Kind::Note, Kind::HelpersOut, Kind::HelpersBack, Kind::HelperBack] {
            assert_eq!(rule(&Event::of(kind), compact(kind, "normal")), Verdict::Hold, "{kind:?}");
            assert_eq!(rule(&Event::of(kind), compact(kind, "high")), Verdict::Hold, "{kind:?}: compact wins over high");
        }
        assert_eq!(rule(&step("Show the log", false, false), compact(Kind::Step, "high")), Verdict::Hold);
        assert_eq!(rule(&step("Force-push the branch", false, true), compact(Kind::Step, "normal")), Verdict::Grey, "hard to undo: still weighed");
        assert_eq!(rule(&Event::of(Kind::CheckIn), compact(Kind::CheckIn, "normal")), Verdict::Say, "the one sign of life stays");
        assert_eq!(rule(&Event::of(Kind::CheckIn), compact(Kind::CheckIn, "low")), Verdict::Hold, "and compact never says more than the setting");
        assert_eq!(compact_bar(Kind::Note, bar("high", false), false), bar("high", false), "standard changes nothing");
        assert_eq!(compact_bar(Kind::Receipt, bar("normal", true), true), 95, "muted stays muted");
    }
}
