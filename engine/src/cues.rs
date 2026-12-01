//! Delivery cues: a word or two in square brackets that tells the voice how to say a line,
//! and is not said. ElevenLabs' newer models read them (`[calm]`, `[brief pause]`); every
//! other voice would read them out as words, so for those they are taken out and a pause
//! becomes punctuation.
//!
//! Claude writes them into its 🔊 lines (hooks.rs, the note; the skill), and the fast
//! lane's model into the lines it writes for parley (lane.rs). Only four are used, the
//! ones that were heard and liked (2.8.0): anything else in square brackets is never sent
//! as a cue. A model that invents `[whispers]`, or a stray bracket from Markdown, reaches
//! neither the voice nor the listener's ear as words.
//!
//! The screen does not show them either: Parley's mod draws Claude's messages without
//! them (plugin/hooks/cues.tsx), by the same rules.

/// Rides along with every voice turn when the voice follows cues (replies.rs, `note`). The
/// skill says the same at more length, with the reasons (plugin/skills/parley/SKILL.md).
pub const NOTE: &str = "A 🔊 line may carry a delivery cue in square brackets: it steers how the voice says the line, and nobody sees or hears it. The listener hears tone before words, so pick a cue only when what the sentence means calls for it; most lines carry none. [calm] at the start for what they must take in: a question, a decision, a warning, bad news. [excited, yet subdued] when something genuinely worked or long work landed. [sigh of relief], rarely, when a long wait or hard problem is over. [brief pause] inside a line, before what matters or between two thoughts. One tone at most; no other cues.";

/// Added to that note while replies are compact.
pub const COMPACT: &str = "In compact replies a cue is rarer still: keep it for a question you need answered or news that matters.";

/// The tone of a line that must be taken in: a question, a decision, a warning, bad news.
pub const CALM: &str = "[calm]";
/// Something genuinely worked, or a long effort landed.
pub const LANDED: &str = "[excited, yet subdued]";
/// A long wait or a hard problem is finally over. Rare.
pub const RELIEF: &str = "[sigh of relief]";
/// A beat: before the part that matters, or between two thoughts.
pub const PAUSE: &str = "[brief pause]";

/// The tones; one per line at most.
const TONES: [&str; 3] = [CALM, LANDED, RELIEF];
/// At most this many pauses in one line.
const PAUSES: usize = 2;

/// The words a model may use for each cue, folded (text::fold): the cue itself and the few
/// ways of writing it a model reaches for. Longer ones also take a slip of a letter or two.
const PALETTE: [(&str, &[&str]); 4] = [
    (CALM, &["calm", "calmly"]),
    (LANDED, &["excited yet subdued", "excited but subdued", "subdued excitement", "quietly excited"]),
    (RELIEF, &["sigh of relief", "sighs with relief", "sighs in relief", "relieved sigh", "a sigh of relief"]),
    (PAUSE, &["brief pause", "short pause", "pause", "a brief pause", "a short pause", "beat"]),
];

/// Stage directions a model writes that are not in the palette. Dropped wherever they are;
/// any other short direction is dropped only at the start of a line, where prose never
/// has one, so that "[sic]" or a bracket in a sentence keep their words as they always have.
const DIRECTIONS: &[&str] = &[
    "matter of fact",
    "matter of factly",
    "whispers",
    "whispering",
    "laughs",
    "laughing",
    "laughs softly",
    "chuckles",
    "sighs",
    "sigh",
    "sarcastic",
    "sarcastically",
    "excited",
    "excitedly",
    "happy",
    "sad",
    "serious",
    "seriously",
    "cheerful",
    "cheerfully",
    "curious",
    "thoughtful",
    "thoughtfully",
    "warm",
    "warmly",
    "softly",
    "gently",
    "confident",
    "confidently",
    "crying",
    "angry",
    "nervous",
    "hesitant",
    "hesitates",
    "clears throat",
    "long pause",
    "pauses",
    "relieved",
    "smiling",
    "encouraging",
    "upbeat",
    "neutral",
    "friendly",
    "apologetic",
    "concerned",
    "reassuring",
    "firm",
    "flat",
    "dramatic",
    "dramatically",
    "enthusiastic",
    "enthusiastically",
    "sighing",
];

/// Edits between two short strings (Levenshtein), by characters.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let here = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(row[j + 1] + 1);
            prev = here;
        }
    }
    row[b.len()]
}

/// The cue a bracket's inside names, written as the voice responded to it. Case, spacing
/// and punctuation do not matter; a long one may be off by two letters.
pub fn palette(inner: &str) -> Option<&'static str> {
    let folded = crate::text::fold(inner);
    if folded.is_empty() || folded.len() > 30 {
        return None;
    }
    let near = |alias: &&str| *alias == folded || (alias.len() > 6 && distance(alias, &folded) <= 2);
    PALETTE.iter().find(|(_, aliases)| aliases.iter().any(near)).map(|(cue, _)| *cue)
}

/// A stage direction that is not a cue of ours: one of the known ones anywhere, or a few
/// plain words at the start of a line.
fn direction(inner: &str, at_start: bool) -> bool {
    let folded = crate::text::fold(inner);
    let words = folded.split(' ').filter(|w| !w.is_empty()).count();
    let plain_words = inner.chars().all(|c| c.is_alphabetic() || matches!(c, ' ' | ',' | '-' | '\'' | '’' | '.'));
    (1..=4).contains(&words) && plain_words && (at_start || DIRECTIONS.contains(&folded.as_str()))
}

/// What a bracket at `c[i]` is: Some((index of its `]`, Some(cue))) for a cue of the
/// palette, Some((index, None)) for a direction to drop, None for a bracket of prose.
pub fn group(c: &[char], i: usize, at_start: bool) -> Option<(usize, Option<&'static str>)> {
    let len = c.get(i + 1..)?.iter().take(42).position(|x| matches!(x, ']' | '[' | '\n'))?;
    let j = i + 1 + len;
    if c[j] != ']' || c.get(j + 1) == Some(&'(') {
        return None; // not closed, or a Markdown link
    }
    let inner: String = c[i + 1..j].iter().collect();
    match palette(&inner) {
        Some(cue) => Some((j, Some(cue))),
        None if direction(&inner, at_start) => Some((j, None)),
        None => None,
    }
}

/// Has `s` no words yet, cues aside?
pub fn no_words(s: &str) -> bool {
    let mut depth = 0;
    for ch in s.chars() {
        match ch {
            '[' => depth += 1,
            ']' => depth = 0,
            ch if depth == 0 && ch.is_alphanumeric() => return false,
            _ => {}
        }
    }
    true
}

/// Brackets made safe for a voice: a cue of the palette written as the voice knows it, a
/// stage direction dropped, any other bracket character removed with its words kept (as
/// text.rs has always done). Text with no bracket comes back as it was.
pub fn clean(s: &str) -> String {
    if !s.contains(['[', ']']) {
        return s.to_string();
    }
    let c: Vec<char> = s.chars().collect();
    let (mut out, mut i) = (String::with_capacity(s.len()), 0);
    while i < c.len() {
        match c[i] {
            '[' => match group(&c, i, no_words(&out)) {
                Some((j, cue)) => {
                    if let Some(cue) = cue {
                        out.push(' ');
                        out.push_str(cue);
                        out.push(' ');
                    }
                    i = j + 1;
                }
                None => i += 1,
            },
            ']' => i += 1,
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    tidy_spaces(&out)
}

/// Claude's text as the screen shows it: its 🔊 lines without their cues and stage
/// directions, every bracket of prose and every other line as written. The voice's
/// business is not the reader's (hooks.rs, `display`; the mod does the same for rows it
/// draws, plugin/hooks/cues.ts).
pub fn hide(text: &str) -> String {
    if !text.contains(crate::text::SPOKEN) || !text.contains('[') {
        return text.to_string();
    }
    let hide_line = |line: &str| -> String {
        let Some(at) = line.find(crate::text::SPOKEN).map(|i| i + crate::text::SPOKEN.len_utf8()) else { return line.to_string() };
        let c: Vec<char> = line[at..].chars().collect();
        let (mut out, mut i, mut cut) = (String::new(), 0, false);
        while i < c.len() {
            if c[i] == '[' {
                if let Some((j, _)) = group(&c, i, no_words(&out)) {
                    i = j + 1;
                    cut = true;
                    continue;
                }
            }
            out.push(c[i]);
            i += 1;
        }
        if !cut {
            return line.to_string();
        }
        // Where a cue was, one space, and none before the punctuation after it.
        let mut tidy = String::new();
        for ch in out.trim().chars() {
            match ch {
                ' ' if tidy.ends_with(' ') => continue,
                ',' | '.' | '!' | '?' | ';' | ':' if tidy.ends_with(' ') => drop(tidy.pop()),
                _ => {}
            }
            tidy.push(ch);
        }
        format!("{} {tidy}", &line[..at])
    };
    text.split('\n').map(hide_line).collect::<Vec<_>>().join("\n")
}

/// The cues in `s`, in order, with where each starts.
fn found(s: &str) -> Vec<(usize, &'static str)> {
    let mut at = Vec::new();
    for (i, _) in s.match_indices('[') {
        if let Some(cue) = TONES.iter().chain([&PAUSE]).find(|cue| s[i..].starts_with(**cue)) {
            at.push((i, *cue));
        }
    }
    at
}

/// Does `s` carry a cue?
pub fn has(s: &str) -> bool {
    !found(s).is_empty()
}

/// One line's cues kept in bounds: one tone, the first; at most two pauses, and none at the
/// very start or end of the line, where a pause is only silence.
pub fn limit(line: &str) -> String {
    let cues = found(line);
    if cues.is_empty() {
        return line.to_string();
    }
    let (mut out, mut from, mut tone, mut pauses) = (String::new(), 0, false, 0);
    for (i, cue) in &cues {
        out.push_str(&line[from..*i]);
        from = i + cue.len();
        let keep = if *cue == PAUSE {
            let ok = !no_words(&out) && !no_words(&line[from..]) && pauses < PAUSES && !out.trim_end().ends_with(PAUSE);
            pauses += usize::from(ok);
            ok
        } else {
            !std::mem::replace(&mut tone, true)
        };
        if keep {
            out.push(' ');
            out.push_str(cue);
            out.push(' ');
        }
    }
    out.push_str(&line[from..]);
    tidy_spaces(&out)
}

/// A line for a voice that does not read cues: the tone goes, and a pause becomes a comma
/// where the sentence does not already break.
pub fn bare(s: &str) -> String {
    let cues = found(s);
    if cues.is_empty() {
        return s.to_string();
    }
    let (mut out, mut from) = (String::new(), 0);
    for (i, cue) in cues {
        out.push_str(&s[from..i]);
        from = i + cue.len();
        if cue == PAUSE {
            let before = out.trim_end();
            if !no_words(before) && !before.ends_with(['.', '!', '?', '…', ',', ';', ':', '—', '-']) {
                out.truncate(before.len());
                out.push(',');
            }
        }
        out.push(' ');
    }
    out.push_str(&s[from..]);
    tidy_spaces(&out)
}

/// One space between words, none before punctuation that follows a cue's place.
fn tidy_spaces(s: &str) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(joined.len());
    for ch in joined.chars() {
        if matches!(ch, ',' | '.' | '!' | '?' | ';' | ':') && out.ends_with(' ') && !out.ends_with("] ") {
            out.pop();
        }
        out.push(ch);
    }
    out
}

/// A line a model wrote, taken apart for checking: the line without its cues, and the cues
/// with the number of words before each. None when anything else is in square brackets.
pub fn lift(s: &str) -> Option<(String, Vec<(usize, &'static str)>)> {
    let c: Vec<char> = s.chars().collect();
    let (mut out, mut marks, mut i) = (String::new(), Vec::new(), 0);
    while i < c.len() {
        match c[i] {
            '[' => {
                let (j, cue) = group(&c, i, false)?;
                marks.push((words(&out), cue?));
                out.push(' ');
                i = j + 1;
            }
            ']' => return None,
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    Some((out.split_whitespace().collect::<Vec<_>>().join(" "), marks))
}

/// The cues `lift` took out, put back after as many words, within one line's bounds.
pub fn put_back(line: &str, marks: &[(usize, &'static str)]) -> String {
    if marks.is_empty() {
        return line.to_string();
    }
    let (mut out, mut n) = (String::new(), 0);
    for word in line.split_whitespace() {
        if word.chars().any(char::is_alphanumeric) {
            for (_, cue) in marks.iter().filter(|(at, _)| *at == n) {
                out.push_str(cue);
                out.push(' ');
            }
            n += 1;
        }
        out.push_str(word);
        out.push(' ');
    }
    limit(&out)
}

/// Words in `s`: what has a letter or a digit in it.
fn words(s: &str) -> usize {
    s.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_names_the_palette_and_the_restraint_and_nothing_else() {
        for needed in [CALM, LANDED, RELIEF, PAUSE, "most lines carry none", "what the sentence means", "One tone at most", "no other cues"] {
            assert!(NOTE.contains(needed), "{needed}");
        }
        let cues: Vec<&str> = NOTE.match_indices('[').map(|(i, _)| &NOTE[i..=i + NOTE[i..].find(']').unwrap()]).collect();
        assert_eq!(cues, [CALM, LANDED, RELIEF, PAUSE], "no cue outside the palette, not even as a warning");
        assert!(NOTE.split_whitespace().count() < 110, "it rides along with every turn");
        assert!(COMPACT.contains("rarer"));
    }

    #[test]
    fn the_palette_is_read_however_it_is_written() {
        for (written, cue) in [
            ("calm", CALM),
            ("Calm", CALM),
            (" CALM ", CALM),
            ("excited, yet subdued", LANDED),
            ("Excited yet subdued", LANDED),
            ("excited, yet subdueed", LANDED),
            ("brief pause", PAUSE),
            ("brief-pause", PAUSE),
            ("Short pause", PAUSE),
            ("sigh of relief", RELIEF),
            ("sigh of releif", RELIEF),
            ("Sighs with relief", RELIEF),
        ] {
            assert_eq!(palette(written), Some(cue), "{written}");
        }
        for not_ours in ["matter-of-fact", "whispers", "clam", "x", "", "1, 2, 3", "excited", "sic"] {
            assert_eq!(palette(not_ours), None, "{not_ours}");
        }
    }

    #[test]
    fn a_voice_gets_the_palette_and_nothing_else_in_brackets() {
        assert_eq!(clean("[Calm] Should I deploy?"), "[calm] Should I deploy?");
        assert_eq!(clean("[matter-of-fact] The build is green."), "The build is green.");
        assert_eq!(clean("[whispers] Done."), "Done.");
        assert_eq!(clean("[Quietly, with a smile] Done."), "Done.", "any short direction at the start");
        assert_eq!(clean("It passed [laughs] at last."), "It passed at last.", "a known direction anywhere");
        assert_eq!(clean("The tests pass[brief pause]but the build is slow."), "The tests pass [brief pause] but the build is slow.");
        assert_eq!(clean("Use the array [1, 2, 3] here."), "Use the array 1, 2, 3 here.", "prose keeps its words, as before");
        assert_eq!(clean("He wrote [sic] there."), "He wrote sic there.");
        assert_eq!(clean("A stray ] and [ bracket."), "A stray and bracket.");
        assert_eq!(clean("No brackets at all."), "No brackets at all.");
        assert_eq!(clean("[calm] [whispers] Careful."), "[calm] Careful.");
    }

    #[test]
    fn one_tone_and_two_pauses_at_most() {
        assert_eq!(limit("[calm] One. [excited, yet subdued] Two."), "[calm] One. Two.");
        assert_eq!(limit("A [brief pause] b [brief pause] c [brief pause] d"), "A [brief pause] b [brief pause] c d");
        assert_eq!(limit("[brief pause] Start. End. [brief pause]"), "Start. End.", "a pause at either end is only silence");
        assert_eq!(limit("[calm] [brief pause] Now."), "[calm] Now.");
        assert_eq!(limit("A [brief pause] [brief pause] b"), "A [brief pause] b");
        assert_eq!(limit("Plain."), "Plain.");
    }

    #[test]
    fn a_voice_without_cues_hears_punctuation_for_a_pause() {
        assert_eq!(bare("[calm] Should I deploy?"), "Should I deploy?");
        assert_eq!(bare("The tests pass [brief pause] but the build is slow."), "The tests pass, but the build is slow.");
        assert_eq!(bare("Done. [brief pause] Want the tests run?"), "Done. Want the tests run?");
        assert_eq!(bare("[sigh of relief] Finally, it builds."), "Finally, it builds.");
        assert_eq!(bare("Nothing to strip."), "Nothing to strip.");
        assert!(!bare(&clean("[excited, yet subdued] It works [brief pause] all of it.")).contains(['[', ']']));
    }

    #[test]
    fn a_models_line_is_checked_without_its_cues_and_gets_them_back() {
        let (line, marks) = lift("[calm] This one is taking its time.").unwrap();
        assert_eq!(line, "This one is taking its time.");
        assert_eq!(put_back(&line, &marks), "[calm] This one is taking its time.");
        let (line, marks) = lift("Still on the tests [brief pause] nearly through.").unwrap();
        assert_eq!(put_back(&line, &marks), "Still on the tests [brief pause] nearly through.");
        for refused in ["[whispers] Still on it.", "Still on [it].", "Still on it ]", "[matter-of-fact] Still going."] {
            assert_eq!(lift(refused), None, "{refused}");
        }
        assert_eq!(lift("No cue.").unwrap(), ("No cue.".to_string(), vec![]));
        assert_eq!(put_back("Two tones.", &[(0, CALM), (1, RELIEF)]), "[calm] Two tones.");
        let (line, marks) = lift("\"[calm] Still here.\"").unwrap();
        assert_eq!(put_back(line.trim_matches('"'), &marks), "[calm] Still here.", "quotes around it are not a word");
    }

    #[test]
    fn the_screen_shows_a_spoken_line_without_its_cues_and_everything_else_as_written() {
        assert_eq!(
            hide("🔊 [calm] Should I deploy? [brief pause] It touches billing.\n\nSee `src/[id].ts` and [the docs](https://x.y).\n"),
            "🔊 Should I deploy? It touches billing.\n\nSee `src/[id].ts` and [the docs](https://x.y).\n"
        );
        assert_eq!(hide("- **🔊 [Excited, yet subdued] It works.**"), "- **🔊 It works.**");
        assert_eq!(hide("🔊 Tests pass [brief pause], build is slow."), "🔊 Tests pass, build is slow.");
        assert_eq!(hide("🔊 He wrote [sic] and [1, 2]."), "🔊 He wrote [sic] and [1, 2].");
        assert_eq!(hide("A line for the screen: [calm] stays."), "A line for the screen: [calm] stays.");
        assert_eq!(hide("🔊 [matter-of-fact] Green."), "🔊 Green.");
    }

    #[test]
    fn cues_are_found_only_as_written_for_the_voice() {
        assert!(has("[calm] Yes.") && has("A [brief pause] b"));
        assert!(!has("[Calm] not yet cleaned") && !has("plain"));
        assert!(no_words("  [calm] ") && !no_words("[calm] a"));
    }
}
