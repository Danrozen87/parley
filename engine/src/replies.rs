//! How long Claude's replies are: `standard`, as parley has always had them, or `compact`,
//! for a quick back and forth where every reply is one spoken sentence.
//!
//! The mode is the user's, per session: said aloud ("Claude, short answers", route.rs
//! `replies_asked`), clicked in the strip (`parley switch <session> compact|standard`), or
//! set as the default for new sessions (`replies = compact`). It lives in `<session>.replies`.
//!
//! Claude learns it from the note that rides along with every message it gets in voice mode
//! (hooks.rs, listen.rs): while compact is on, every note says so, because a model told
//! once drifts back to its usual length within a few turns. The first note after compact is
//! switched off says that standard is back, once, so that Claude does not stay terse.
//! `<session>.compacted` marks that Claude was last told compact.
//!
//! What parley says on its own account is trimmed too, through a higher bar (surface.rs).

use crate::cfg::{log, Cfg, LANGS};
use crate::engines::{self, Spoke};
use crate::hooks::{Lock, Session, VOICE};
use crate::{audio::Speaker, record};
use std::fs;

/// Added to the note while compact replies are on.
pub const COMPACT: &str = "Compact replies are on: the user wants a quick back and forth, so each reply is one short spoken sentence, and this replaces the pacing above. Your whole reply is a single 🔊 line with the answer or the outcome, and nothing else on the screen: no summary, no list of what you did, no offer of more. Keep the sentence short enough to say in one breath, about twenty words: when more is true, say what matters most and leave the rest out rather than joining clauses. Two exceptions call for your judgment. If the user asks for something that cannot be one sentence (code, a list, a file's contents, a diff, or says \"show me\", \"in detail\" or \"explain\"), write one 🔊 sentence and then only what they asked for, without repeating what the sentence said. If you need a decision from them, the one sentence is that question. When the work takes many steps, write at most one short 🔊 line before you start and one with the outcome at the end, and nothing in between; still give every tool call its usual description. Keep to this on every turn until a note says standard replies are back.";

/// Added to the first note after compact replies were switched off.
pub const STANDARD_BACK: &str = "Standard replies are back: the user switched compact replies off, so the one-sentence limit no longer holds. Reply as the note above says, with your usual pacing and as much on the screen as the request needs.";

/// What parley says when the mode is switched, in LANGS order.
const SAID: [[&str; 5]; 2] = [
    [
        "Short answers from now on.",
        "Korta svar från och med nu.",
        "Ab jetzt kurze Antworten.",
        "Réponses courtes désormais.",
        "Respuestas cortas a partir de ahora.",
    ],
    [
        "Back to full answers.",
        "Tillbaka till vanliga svar.",
        "Wieder ausführliche Antworten.",
        "Retour aux réponses complètes.",
        "Vuelvo a las respuestas completas.",
    ],
];

/// Are this session's replies compact? Its own switch first, then the configured default.
pub fn compact(st: &Session, cfg: &Cfg) -> bool {
    match fs::read_to_string(st.path("replies")) {
        Ok(mode) => mode.trim() == "compact",
        Err(_) => cfg.get("replies").trim().eq_ignore_ascii_case("compact"),
    }
}

/// Switch this session's replies, and keep the switch in the record (record.rs).
pub fn switch(st: &Session, cfg: &Cfg, compact: bool, via: &str) {
    let mode = if compact { "compact" } else { "standard" };
    let _ = fs::write(st.path("replies"), mode);
    record::switch(st, cfg, mode, via);
    log(&format!("replies are {mode} now ({via})"));
}

/// What the note to Claude adds for the reply mode, with a space in front; empty when there
/// is nothing to add. Called once per message to Claude: it marks what Claude was told.
/// While the voice follows delivery cues, the note says how to write them (cues.rs), and
/// in compact replies that they are rarer still.
pub fn note(st: &Session, cfg: &Cfg) -> String {
    let heard = engines::cues_heard(cfg);
    let cues = if heard { format!(" {}", crate::cues::NOTE) } else { String::new() };
    if compact(st, cfg) {
        let _ = crate::os::touch(&st.path("compacted"));
        let rarer = if heard { format!(" {}", crate::cues::COMPACT) } else { String::new() };
        return format!("{cues}{rarer} {COMPACT}");
    }
    if fs::remove_file(st.path("compacted")).is_ok() {
        return format!("{cues} {STANDARD_BACK}");
    }
    cues
}

/// The spoken confirmation of a switch, in the user's language.
pub fn said(lang: Option<&str>, compact: bool) -> &'static str {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    SAID[usize::from(!compact)][i]
}

/// Say the confirmation, never over another voice, and keep it in the record as a receipt.
pub fn confirm(st: &Session, cfg: &Cfg, spk: &mut Option<Speaker>, lang: Option<&str>, compact: bool) {
    let line = said(lang, compact);
    let _voice = Lock::wait(VOICE, crate::hooks::VOICE_WAIT);
    st.voiced();
    let spoke = engines::speak_fixed(cfg, spk, line, lang, &mut crate::stopping);
    st.voiced();
    if spoke != Spoke::Failed {
        record::parley(st, cfg, "receipt", line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_confirmation_exists_in_every_language_and_is_short() {
        for row in SAID {
            assert!(row.iter().all(|s| !s.is_empty() && s.split(' ').count() <= 6 && !s.contains('—')));
        }
        assert_eq!(said(Some("sv"), true), "Korta svar från och med nu.");
        assert_eq!(said(None, false), "Back to full answers.");
        assert_eq!(said(Some("xx"), true), "Short answers from now on.");
    }

    #[test]
    fn the_wording_names_the_one_sentence_and_both_exceptions() {
        for needed in ["🔊", "one short spoken sentence", "show me", "decision", "description", "until a note says standard"] {
            assert!(COMPACT.contains(needed), "{needed}");
        }
        assert!(!COMPACT.contains("MUST") && !COMPACT.contains("NEVER"), "said plainly, not shouted");
        assert!(STANDARD_BACK.starts_with("Standard replies are back"));
    }
}
