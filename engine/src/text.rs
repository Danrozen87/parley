//! Pure text handling: what to read aloud, and how to recognise "voice off" and
//! recogniser noise in five languages. Who a sentence is for is decided in route.rs.

use crate::cues;

/// Marks the one line of a reply that is meant for the ear.
pub const SPOKEN: char = '🔊';
/// Claude's way of ending voice mode: this alone on the last line, after the spoken line.
pub const MUTE: char = '🔇';

/// Did Claude end its reply with the voice-off marker? On a line of its own, or closing the
/// spoken line. A 🔇 in the middle of the reply is just a character.
pub fn wants_off(reply: &str) -> bool {
    let bare = |l: &str| l.trim_matches([' ', '\t', '*', '_', '>', '-', '`', '\u{fe0f}']).to_string();
    let last: Vec<String> = reply.lines().rev().map(bare).filter(|l| !l.is_empty()).take(1).collect();
    last.first().is_some_and(|l| l.chars().all(|c| c == MUTE) || (l.starts_with(SPOKEN) && l.ends_with(MUTE)))
}

/// Lowercase, strip accents and punctuation, collapse spaces: the form all matching uses.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => out.push('o'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'ç' => out.push('c'),
            'ñ' => out.push('n'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How many words `s` has once folded: punctuation alone is not a word.
pub fn word_count(s: &str) -> usize {
    fold(s).split_whitespace().count()
}

/// ISO 639-1/-3 or a locale ("swe", "sv-SE") to one of the five supported codes.
pub fn lang2(code: &str) -> Option<&'static str> {
    let head = code.split(['-', '_']).next().unwrap_or("").to_lowercase();
    Some(match head.as_str() {
        "en" | "eng" => "en",
        "sv" | "swe" => "sv",
        "de" | "deu" | "ger" => "de",
        "fr" | "fra" | "fre" => "fr",
        "es" | "spa" => "es",
        _ => return None,
    })
}

/// FNV-1a: remembers what was already spoken without storing the text.
pub fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The text to read aloud for a finished reply: the 🔊 line when Claude wrote one,
/// otherwise the opening sentences up to `cap` characters, then `more`.
pub fn spoken(reply: &str, cap: usize, more: &str) -> String {
    let marked = reply.lines().rev().map(|l| l.trim_start_matches([' ', '\t', '*', '_', '>', '-'])).find(|l| l.starts_with(SPOKEN));
    if let Some(line) = marked {
        let s = plain(line);
        if !s.is_empty() {
            return clip(&s, cap.max(700)).0;
        }
    }
    let (head, cut) = clip(&plain(reply), cap);
    if cut && !head.is_empty() {
        format!("{head} {more}")
    } else {
        head
    }
}

/// Every line of `text` that Claude meant for the ear, in the order it wrote them.
pub fn spoken_lines(text: &str) -> Vec<String> {
    let marked = text.lines().map(|l| l.trim_start_matches([' ', '\t', '*', '_', '>', '-'])).filter(|l| l.starts_with(SPOKEN));
    marked.map(|l| clip(&plain(l), 700).0).filter(|l| !l.is_empty()).collect()
}

/// First sentence of an interim note, for progress narration. Empty when not worth saying.
pub fn first_sentence(note: &str, cap: usize) -> String {
    let p = plain(note);
    let end = sentence_ends(&p).next().unwrap_or(p.len());
    let s = clip(&p[..end], cap).0;
    if cues::bare(&s).chars().filter(|c| c.is_alphabetic()).count() < 8 {
        String::new()
    } else {
        s
    }
}

/// A line a model wrote to be spoken, cleaned for the voice. None when there is nothing to
/// say, or when the model wrote a paragraph where a line was asked for.
pub fn line(raw: &str, max_words: usize) -> Option<String> {
    let p = plain(raw);
    let p = p.trim().trim_matches(['"', '\'', '“', '”', '«', '»']).trim();
    let words = cues::bare(p);
    (words.chars().any(char::is_alphabetic) && words.split_whitespace().count() <= max_words).then(|| p.to_string())
}

/// A model's answer to a side question, cleaned for the voice and held to `cap` characters
/// at a sentence end. None when there is nothing to say.
pub fn answer(raw: &str, cap: usize) -> Option<String> {
    let p = plain(raw);
    let p = p.trim().trim_matches(['"', '\'', '“', '”', '«', '»']).trim();
    p.chars().any(char::is_alphabetic).then(|| clip(p, cap).0)
}

/// An acknowledgement paraphrases; "yes" or "go ahead" has nothing to paraphrase, and the
/// chime already says it was heard.
pub fn worth_ack(said: &str) -> bool {
    fold(said).split(' ').count() >= 3
}

/// The name a model is given for one of the five languages.
pub fn lang_name(code: Option<&str>) -> &'static str {
    match code {
        Some("sv") => "Swedish",
        Some("de") => "German",
        Some("fr") => "French",
        Some("es") => "Spanish",
        _ => "English",
    }
}

/// Byte offsets just past each sentence terminator that is followed by a space or the end.
fn sentence_ends(s: &str) -> impl Iterator<Item = usize> + '_ {
    let mut it = s.char_indices().peekable();
    std::iter::from_fn(move || {
        while let Some((i, c)) = it.next() {
            let boundary = it.peek().is_none_or(|(_, n)| n.is_whitespace());
            if matches!(c, '.' | '!' | '?' | '…') && boundary {
                return Some(i + c.len_utf8());
            }
        }
        None
    })
}

/// At most `cap` characters, cut at a sentence end if there is one, else at a word.
fn clip(s: &str, cap: usize) -> (String, bool) {
    if s.chars().count() <= cap {
        return (s.to_string(), false);
    }
    let limit = s.char_indices().nth(cap).map_or(s.len(), |(i, _)| i);
    let at_sentence = sentence_ends(s).take_while(|e| *e <= limit).last();
    let cut = at_sentence.or_else(|| s[..limit].rfind(' ')).unwrap_or(limit);
    (s[..cut].trim_end().to_string(), true)
}

/// Markdown to something a voice can read: no code blocks, tables, links, URLs or markup.
pub fn plain(md: &str) -> String {
    let mut out = String::new();
    let mut fenced = false;
    for raw in md.lines() {
        let line = raw.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.starts_with('|') || (line.len() >= 3 && line.chars().all(|c| matches!(c, '-' | '*' | '_' | '=' | ' '))) {
            continue;
        }
        let line = line.trim_start_matches(['#', '>', ' ']);
        let line = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).or_else(|| line.strip_prefix("+ ")).unwrap_or(line);
        let line = line.strip_prefix("[ ] ").or_else(|| line.strip_prefix("[x] ")).unwrap_or(line);
        let text = cues::limit(&inline(line).split_whitespace().collect::<Vec<_>>().join(" "));
        if text.is_empty() || (cues::has(&text) && cues::no_words(&text)) {
            continue;
        }
        if !out.is_empty() {
            if !out.ends_with(['.', '!', '?', ':', ';', ',', '…']) {
                out.push('.');
            }
            out.push(' ');
        }
        out.push_str(&text);
    }
    out
}

fn inline(line: &str) -> String {
    let c: Vec<char> = line.chars().collect();
    let find = |from: usize, ch: char| c.get(from..).and_then(|s| s.iter().position(|x| *x == ch)).map(|p| p + from);
    let starts = |i: usize, pat: &str| pat.chars().enumerate().all(|(k, p)| c.get(i + k) == Some(&p));
    let (mut out, mut i) = (String::new(), 0);
    while i < c.len() {
        match c[i] {
            '`' => match find(i + 1, '`') {
                Some(j) => {
                    // Short identifiers are worth hearing; paths and snippets are not.
                    if j - i <= 32 && !c[i + 1..j].iter().any(|x| matches!(x, '/' | '\\' | ' ' | '(' | '=')) {
                        out.extend(c[i + 1..j].iter().map(|x| if *x == '_' { ' ' } else { *x }));
                    }
                    i = j + 1;
                }
                None => i += 1,
            },
            '[' => match find(i + 1, ']').filter(|j| c.get(j + 1) == Some(&'(')).and_then(|j| find(j + 2, ')').map(|k| (j, k))) {
                Some((j, k)) => {
                    out.extend(&c[i + 1..j]);
                    i = k + 1;
                }
                // A delivery cue, kept as the voice knows it; a stage direction, dropped (cues.rs).
                None => match cues::group(&c, i, cues::no_words(&out)) {
                    Some((j, cue)) => {
                        if let Some(cue) = cue {
                            out.push_str(&format!(" {cue} "));
                        }
                        i = j + 1;
                    }
                    None => i += 1,
                },
            },
            'h' if starts(i, "http://") || starts(i, "https://") => {
                while i < c.len() && !c[i].is_whitespace() {
                    i += 1;
                }
            }
            '*' | '~' | '#' | '|' | ']' | '<' | '>' | SPOKEN | MUTE | '🎙' => i += 1,
            '!' if c.get(i + 1) == Some(&'[') => i += 1,
            '_' => {
                out.push(' ');
                i += 1;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

pub const OFF: &[&str] = &[
    "voice off",
    "voice mode off",
    "exit voice mode",
    "turn off voice mode",
    "rostlage av",
    "stang av rostlaget",
    "avsluta rostlaget",
    "sprachmodus aus",
    "sprachmodus beenden",
    "sprachmodus ausschalten",
    "desactive le mode vocal",
    "quitte le mode vocal",
    "mode vocal off",
    "desactiva el modo de voz",
    "apaga el modo de voz",
    "salir del modo de voz",
];

/// A short utterance that is nothing but a request to stop listening.
pub fn is_off(folded: &str) -> bool {
    let padded = format!(" {folded} ");
    folded.split(' ').count() <= 6 && OFF.iter().any(|p| padded.contains(&format!(" {p} ")))
}

/// Things recognisers print for coughs, clicks and silence. Exact matches only, so a real
/// instruction can never be dropped. Short answers such as "yes", "ok", "ja", "no" are kept.
const JUNK: &[&str] = &[
    "you",
    "thank you",
    "thanks for watching",
    "thank you for watching",
    "bye",
    "uh",
    "um",
    "hmm",
    "mm",
    "mhm",
    "eh",
    "ah",
    "oh",
    "tack for att ni tittade",
    "tack for att du tittade",
    "textning nu",
    "svensktextning nu",
    "untertitel der amara org community",
    "untertitel im auftrag des zdf fur funk 2017",
    "vielen dank furs zuschauen",
    "sous titres realises par la communaute d amara org",
    "merci d avoir regarde cette video",
    "sous titrage st 501",
    "euh",
    "subtitulos realizados por la comunidad de amara org",
    "gracias por ver el video",
    "subtitulos por la comunidad de amara org",
    "blank audio",
    "silence",
    "music",
    "musik",
    "musique",
    "musica",
    "applause",
];

pub fn is_junk(folded: &str) -> bool {
    folded.is_empty() || JUNK.contains(&folded)
}

/// Remove "[BLANK_AUDIO]" and "(music)" style annotations some recognisers emit.
/// Only balanced groups are removed, so a stray bracket never swallows real words.
pub fn strip_tags(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    while i < c.len() {
        let close = match c[i] {
            '[' => Some(']'),
            '(' => Some(')'),
            _ => None,
        };
        match close.and_then(|ch| c[i..].iter().position(|x| *x == ch)) {
            Some(len) => i += len + 1,
            None => {
                out.push(c[i]);
                i += 1;
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lowercase words, letters kept as they are ("kör" stays "kör"): `fold` would make it "kor".
/// A word joined by a hyphen is its last part: "Force-pushing" is "pushing".
fn words(line: &str) -> Vec<String> {
    let parts = line.split(|c: char| !c.is_alphanumeric() && c != '-');
    parts.filter_map(|w| w.rsplit('-').find(|p| !p.is_empty())).map(str::to_lowercase).collect()
}

/// Words that only lead into a line ("Now running ...", "Först letar ...").
const LEAD_INS: [&str; 14] = ["now", "still", "just", "first", "next", "then", "also", "nu", "först", "sen", "sedan", "också", "jetzt", "ahora"];
/// Words that end in "ing" without being something under way.
const NOT_DOING: [&str; 9] = ["during", "nothing", "something", "anything", "everything", "morning", "evening", "ceiling", "pudding"];
/// Swedish verbs whose present tense is also the order ("Kör testerna" is both): alone,
/// they cannot be told apart, so only "jag kör" counts.
const BOTH_WAYS: [&str; 9] = ["kör", "gör", "hör", "rör", "bär", "för", "lär", "skär", "styr"];
/// Short Swedish words that show a line is Swedish, so that "Clear the cache" is not taken
/// for a Swedish present tense.
const SWEDISH: [&str; 19] =
    ["och", "att", "för", "på", "med", "till", "av", "den", "det", "ett", "alla", "som", "från", "efter", "om", "inte", "igen", "upp", "bort"];

/// Is this line said as something under way ("Running the full test suite", "Letar efter
/// felet"), as opposed to an order ("Run the full test suite")? Read aloud, Claude's own
/// words for a step in the order form sound like an instruction to the listener. Known
/// for the languages parley speaks: English and Spanish by the -ing and -ando form,
/// Swedish by the present tense, and every one of them by "I" or "we" in front. Anything
/// it cannot tell is not.
pub fn doing(line: &str) -> bool {
    let all = words(line);
    let w: Vec<&str> = all.iter().map(String::as_str).skip_while(|w| LEAD_INS.contains(w)).collect();
    let (first, second) = (w.first().copied().unwrap_or(""), w.get(1).copied().unwrap_or(""));
    let vowel = |s: &str| s.chars().any(|c| "aeiouy".contains(c));
    let english = first.len() >= 5 && first.strip_suffix("ing").is_some_and(vowel) && !NOT_DOING.contains(&first);
    let spanish = ["ando", "iendo", "yendo"].iter().any(|end| first.len() >= 6 && first.ends_with(end)) || matches!(first, "estoy" | "estamos");
    let swedish_present = {
        let c: Vec<char> = first.chars().collect();
        c.len() >= 4 && c[c.len() - 1] == 'r' && "aeiouyåäö".contains(c[c.len() - 2]) && !BOTH_WAYS.contains(&first)
    };
    let swedish = swedish_present && (line.to_lowercase().contains(['å', 'ä', 'ö']) || w.iter().skip(1).any(|w| SWEDISH.contains(w)));
    let person = match first {
        "i" => matches!(second, "m" | "am"),
        "we" => matches!(second, "re" | "are"),
        "jag" | "vi" | "ich" | "wir" | "je" | "j" | "nous" => !second.is_empty(),
        _ => false,
    };
    english || spanish || swedish || person
}

/// Does this line speak to the listener as "you"? In English, and in the language named.
pub fn addresses(line: &str, lang: Option<&str>) -> bool {
    let theirs: &[&str] = match lang {
        Some("sv") => &["du", "dig", "din", "ditt", "dina", "ni", "er", "era", "ert"],
        Some("de") => &["du", "dich", "dir", "dein", "deine", "deinen", "deinem", "deiner", "euch", "euer", "eure"],
        Some("fr") => &["tu", "toi", "ton", "ta", "tes", "vous", "votre", "vos"],
        Some("es") => &["tú", "tu", "tus", "usted", "ustedes", "vosotros"],
        _ => &[],
    };
    words(line).iter().any(|w| ["you", "your", "yours", "yourself"].contains(&w.as_str()) || theirs.contains(&w.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_said_as_under_way_is_told_from_an_order() {
        for doing_it in [
            "Running the full test suite",
            "Now checking the login flow.",
            "Building the release binary",
            "Trying the other database URL",
            "Force-pushing the branch",
            "I'm looking at the failing test",
            "We are rebuilding the index",
            "Letar efter felet i inloggningen",
            "Bygger om projektet för release",
            "Läser loggarna",
            "Kontrollerar att alla tester går igenom",
            "Nu installerar beroendena igen",
            "Jag kör hela testsviten",
            "Ich baue das Projekt neu",
            "Je lance les tests",
            "Ejecutando las pruebas",
        ] {
            assert!(doing(doing_it), "{doing_it}");
        }
        for order in [
            "Run the full test suite",
            "Check the login flow",
            "Bring the branch up to date",
            "String parsing tests",
            "Clear the cache",
            "Render the docs",
            "Filter the log for errors",
            "Show the working tree diff",
            "Force-push the branch",
            "Kör testerna",
            "Gör en ny build",
            "Leta efter felet i inloggningen",
            "Bygg om projektet",
            "Läs loggarna",
            "Ta bort den gamla mappen",
            "",
            "I",
        ] {
            assert!(!doing(order), "{order}");
        }
    }

    #[test]
    fn a_line_that_speaks_to_the_listener_is_known_in_english_and_their_language() {
        assert!(addresses("Running the tests you asked for", None));
        assert!(addresses("Running your tests", Some("sv")), "English in a Swedish session too");
        assert!(addresses("Kör testerna du bad om", Some("sv")));
        assert!(addresses("Letar efter felet åt dig", Some("sv")));
        assert!(!addresses("Running the full test suite", None));
        assert!(!addresses("Letar efter felet i inloggningen", Some("sv")));
        assert!(!addresses("Lancement du build", Some("fr")), "French du is not the Swedish one");
    }

    #[test]
    fn fold_normalises_five_languages() {
        assert_eq!(fold("  Hör auf, zuzuhören! "), "hor auf zuzuhoren");
        assert_eq!(fold("Arrête d'écouter."), "arrete d ecouter");
        assert_eq!(fold("Stäng av röstläget"), "stang av rostlaget");
        assert_eq!(fold("¿Qué pasó, señor?"), "que paso senor");
        assert_eq!(fold("Straße — ŒUVRE"), "strasse oeuvre");
        assert_eq!(fold("...!?"), "");
    }

    #[test]
    fn spoken_prefers_the_marked_line() {
        let reply = "Fixed it in `src/auth/login.ts`.\n\n```ts\nawait check()\n```\n\n🔊 Done. The login bug was a missing await. Want me to run the tests?";
        assert_eq!(spoken(reply, 400, "More."), "Done. The login bug was a missing await. Want me to run the tests?");
        assert_eq!(spoken("text\n**🔊 Bold marker works.**", 400, "More."), "Bold marker works.");
        assert_eq!(spoken("🔊 old\nmiddle\n> 🔊 newest wins", 400, "More."), "newest wins");
    }

    #[test]
    fn the_voice_off_marker_ends_a_reply_and_is_never_read() {
        let bye = "All saved.\n\n🔊 Okay, switching voice off. Talk soon.\n🔇";
        assert!(wants_off(bye));
        assert_eq!(spoken(bye, 400, "More."), "Okay, switching voice off. Talk soon.");
        assert!(wants_off("🔊 Hej då!\n\n**🔇**\n\n") && wants_off("🔊 Bye for now. 🔇") && wants_off("🔇"));
        assert_eq!(spoken("🔊 Bye for now. 🔇", 400, ""), "Bye for now.");
        let earlier = "🔇\n\nThat icon means muted.\n\n🔊 Now you know.";
        for not_the_end in
            ["🔇 means muted, as the README says.\n\n🔊 Done.", "🔊 Done.", "The icon 🔇 is shown when voice is off.", earlier, "🔊 Off? 🔇\nNo.", ""]
        {
            assert!(!wants_off(not_the_end), "{not_the_end}");
        }
    }

    #[test]
    fn a_spoken_line_keeps_its_cues_as_the_voice_knows_them_and_nothing_else_in_brackets() {
        let reply = "🔊 [Calm] Should I deploy to production?\n\nDetails [here](https://x.y).\n\n🔊 [matter-of-fact] The build is green.\n🔊 **[whispers]** Done.\n🔊 It works [brief pause] all of it.";
        assert_eq!(spoken_lines(reply), ["[calm] Should I deploy to production?", "The build is green.", "Done.", "It works [brief pause] all of it."]);
        assert_eq!(spoken_lines("🔊 [calm] [excited, yet subdued] Two tones.\n🔊 [calm]"), ["[calm] Two tones."], "one tone; a cue alone is no line");
        assert_eq!(spoken("Use the array [1, 2, 3] and see [the docs](https://a.b).", 400, ""), "Use the array 1, 2, 3 and see the docs.");
        assert_eq!(first_sentence("[calm] OK.", 160), "", "a cue is not words");
        assert_eq!(line("[calm] Still at it, nothing new.", 5).as_deref(), Some("[calm] Still at it, nothing new."), "a cue is not a word");
    }

    #[test]
    fn spoken_falls_back_to_opening_sentences() {
        let reply = "## Result\n\nI updated the parser. It now handles empty input.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- See [the docs](https://x.y/z) for more\n- Visit https://example.com/long/path now";
        assert_eq!(spoken(reply, 400, "More."), "Result. I updated the parser. It now handles empty input. See the docs for more. Visit now");
        assert_eq!(spoken(reply, 30, "More."), "Result. I updated the parser. More.");
        assert_eq!(spoken("```\nonly code\n```", 400, "More."), "");
        assert_eq!(spoken("", 400, "More."), "");
    }

    #[test]
    fn spoken_never_reads_code_or_paths() {
        let s = spoken("Renamed `get_user` in `src/api/users.rs` using `sed -i s/a/b/`.", 400, "");
        assert_eq!(s, "Renamed get user in using .");
        assert_eq!(plain("snake_case and **bold** and ~~gone~~"), "snake case and bold and gone");
        assert_eq!(plain("![logo](a.png) text"), "logo text");
        assert_eq!(plain("a [broken link and `unclosed"), "a broken link and unclosed");
    }

    #[test]
    fn clip_respects_unicode_and_words() {
        let (s, cut) = clip("Åäö åäö åäö åäö åäö", 9);
        assert!(cut);
        assert_eq!(s, "Åäö åäö");
        assert_eq!(clip("kort", 400), ("kort".to_string(), false));
        assert_eq!(clip("nospacesatallinthisverylongword", 10).0, "nospacesat");
    }

    #[test]
    fn first_sentence_for_narration() {
        assert_eq!(first_sentence("Let me look at the auth module first. Then I'll fix it.", 160), "Let me look at the auth module first.");
        assert_eq!(first_sentence("Ich prüfe zuerst die Tests! Danach mehr.", 160), "Ich prüfe zuerst die Tests!");
        assert_eq!(first_sentence("OK.", 160), "", "too short to be worth a voice");
        assert_eq!(first_sentence("```\ncode\n```", 160), "");
        assert_eq!(first_sentence("Version 2.5 is ready now.", 160), "Version 2.5 is ready now.");
    }

    #[test]
    fn a_models_line_is_cleaned_or_refused() {
        assert_eq!(line("\"Looking into the flaky login test.\"\n", 24).as_deref(), Some("Looking into the flaky login test."));
        assert_eq!(line("**Kör** hela `testsviten` nu.", 24).as_deref(), Some("Kör hela testsviten nu."));
        assert_eq!(line("« Je regarde ça. »", 24).as_deref(), Some("Je regarde ça."));
        assert_eq!(line("On it.", 24).as_deref(), Some("On it."), "short is fine");
        assert_eq!(line("", 24), None);
        assert_eq!(line("```\ncode\n```", 24), None);
        assert_eq!(line("... !", 24), None);
        assert_eq!(line(&"word ".repeat(25), 24), None, "an essay is not a line");
        assert!(line(&"word ".repeat(24), 24).is_some());
    }

    #[test]
    fn a_side_answer_is_cleaned_and_kept_short() {
        assert_eq!(answer("\"It's **Postgres**, on port `5432`.\"", 400).as_deref(), Some("It's Postgres, on port 5432."));
        let long = "The retry helper wraps a call. It tries three times. Then it gives up and reports the last error it saw to the caller.";
        assert_eq!(answer(long, 60).as_deref(), Some("The retry helper wraps a call. It tries three times."));
        assert_eq!(answer("```\ncode\n```", 400), None);
        assert_eq!(answer("  ", 400), None);
    }

    #[test]
    fn only_a_sentence_is_worth_saying_back() {
        for short in ["Yes.", "go ahead", "Nej!", "", "ok ok"] {
            assert!(!worth_ack(short), "{short}");
        }
        for sentence in ["run the tests", "Kör alla tester igen, tack.", "use Postgres instead of SQLite"] {
            assert!(worth_ack(sentence), "{sentence}");
        }
        assert_eq!((lang_name(Some("sv")), lang_name(Some("xx")), lang_name(None)), ("Swedish", "English", "English"));
    }

    #[test]
    fn off_phrases_in_every_language() {
        for p in ["Voice off.", "Okay, voice mode off!", "Stäng av röstläget.", "Sprachmodus aus", "Désactive le mode vocal", "Apaga el modo de voz"] {
            assert!(is_off(&fold(p)), "{p}");
        }
        for mic in ["Okay, stop listening!", "Sluta lyssna", "Hör auf zuzuhören", "Arrête d'écouter", "Deja de escuchar"] {
            assert!(!is_off(&fold(mic)), "{mic}: the microphone, not voice mode");
        }
        assert!(!is_off(&fold("make the server stop listening on port 80 and restart it")), "long sentences are instructions");
        assert!(!is_off(&fold("turn the volume off")));
        assert!(!is_off(&fold("check the invoice office")), "phrases match whole words only");
    }

    #[test]
    fn junk_is_dropped_but_short_answers_survive() {
        for j in [
            "",
            "Thank you.",
            "Thanks for watching!",
            "Untertitel der Amara.org-Community",
            "Sous-titres réalisés par la communauté d'Amara.org",
            "Tack för att ni tittade",
            "uh",
        ] {
            assert!(is_junk(&fold(j)), "{j}");
        }
        for keep in ["yes", "no", "ok", "ja", "nej", "nein", "oui", "sí", "go ahead", "thank you, now run the tests"] {
            assert!(!is_junk(&fold(keep)), "{keep}");
        }
        assert_eq!(strip_tags("[BLANK_AUDIO] hello (music) world [Musik]"), "hello world");
        assert_eq!(strip_tags("(unbalanced hello"), "(unbalanced hello");
    }

    #[test]
    fn language_codes() {
        assert_eq!(lang2("swe"), Some("sv"));
        assert_eq!(lang2("sv-SE"), Some("sv"));
        assert_eq!(lang2("DE"), Some("de"));
        assert_eq!(lang2("spa"), Some("es"));
        assert_eq!(lang2("auto"), None);
        assert_eq!(lang2("ja"), None);
        assert_ne!(fnv("a"), fnv("b"));
    }
}
