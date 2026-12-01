//! The two local voices: macOS `say` and `espeak-ng`. Which one a program is follows from
//! its name, so a `say_cmd` that points at either works on any platform, and the tests'
//! stand-in `say` behaves the same on Linux as on a Mac.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A local, offline voice. Text goes in on the command's stdin, so it can never be read as
/// an option.
pub trait LocalVoice {
    /// The program, as `doctor` names it.
    fn name(&self) -> String;
    /// The command that speaks what it reads on stdin, with this voice and speed.
    fn command(&self, voice: Option<&str>, speed: f64) -> Command;
    /// The voices installed, as (name, locale).
    fn voices(&self) -> Vec<(String, String)>;
    /// The best of `voices` for a language, if any is good enough.
    fn pick(&self, voices: &[(String, String)], lang: &str) -> Option<String>;
    /// Where better voices come from, for `doctor`.
    fn hint(&self) -> Option<&'static str>;
    /// A voice that is not a program writes its sound to memory instead, as a WAV file
    /// (Windows' own voice): parley then plays it on its own speaker. None for a program.
    fn synthesize(&self, _text: &str, _voice: Option<&str>, _speed: f64) -> Option<Result<Vec<u8>, String>> {
        None
    }
}

/// The local voice a program stands for: `espeak-ng` or `espeak` by name, `say` otherwise.
pub fn by_program(exe: PathBuf) -> Box<dyn LocalVoice> {
    let stem = exe.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    if stem.starts_with("espeak") {
        Box::new(Espeak(exe))
    } else {
        Box::new(Say(exe))
    }
}

/// What to say when the configured program is not there.
#[cfg_attr(windows, allow(dead_code))]
pub fn missing(cmd: &str) -> String {
    let name = Path::new(cmd).file_name().map_or_else(|| cmd.to_string(), |n| n.to_string_lossy().to_string());
    format!("the '{name}' command is not available")
}

/// macOS `say`: instant, offline, free.
struct Say(PathBuf);

impl LocalVoice for Say {
    fn name(&self) -> String {
        "say".to_string()
    }

    fn command(&self, voice: Option<&str>, speed: f64) -> Command {
        let mut cmd = Command::new(&self.0);
        if let Some(v) = voice {
            cmd.args(["-v", v]);
        }
        if (speed - 1.0).abs() > 0.01 {
            cmd.args(["-r", &format!("{:.0}", 180.0 * speed)]);
        }
        cmd
    }

    fn voices(&self) -> Vec<(String, String)> {
        let listing = Command::new(&self.0).args(["-v", "?"]).stdin(Stdio::null()).output().ok();
        listing.map(|o| crate::engines::parse_voices(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
    }

    fn pick(&self, voices: &[(String, String)], lang: &str) -> Option<String> {
        crate::engines::best_voice(voices, lang)
    }

    fn hint(&self) -> Option<&'static str> {
        cfg!(target_os = "macos").then_some("add better ones in System Settings > Accessibility > Spoken Content > System Voice > Manage Voices")
    }
}

/// eSpeak NG: offline and small, with a voice for every language parley speaks. It sounds
/// robotic; it is the fallback, not the voice.
struct Espeak(PathBuf);

/// `espeak-ng --voices` lines: `Pty Language Age/Gender VoiceName File Other Languages`.
pub fn parse_espeak(listing: &str) -> Vec<(String, String)> {
    let line = |l: &str| {
        let mut f = l.split_whitespace();
        let (_pty, lang) = (f.next()?.parse::<u32>().ok()?, f.next()?);
        Some((lang.to_string(), lang.to_string()))
    };
    listing.lines().filter_map(line).collect()
}

/// eSpeak names a voice by its language: the language itself, or its first regional variant.
pub fn espeak_pick(voices: &[(String, String)], lang: &str) -> Option<String> {
    let exact = voices.iter().find(|(name, _)| name == lang);
    let regional = || voices.iter().find(|(name, _)| name.strip_prefix(lang).is_some_and(|rest| rest.starts_with('-')));
    exact.or_else(regional).map(|(name, _)| name.clone())
}

impl LocalVoice for Espeak {
    fn name(&self) -> String {
        self.0.file_name().map_or_else(|| "espeak-ng".to_string(), |n| n.to_string_lossy().to_string())
    }

    fn command(&self, voice: Option<&str>, speed: f64) -> Command {
        let mut cmd = Command::new(&self.0);
        if let Some(v) = voice {
            cmd.args(["-v", v]);
        }
        if (speed - 1.0).abs() > 0.01 {
            cmd.args(["-s", &format!("{:.0}", 175.0 * speed)]);
        }
        cmd.arg("--stdin");
        cmd
    }

    fn voices(&self) -> Vec<(String, String)> {
        let listing = Command::new(&self.0).arg("--voices").stdin(Stdio::null()).output().ok();
        listing.map(|o| parse_espeak(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
    }

    fn pick(&self, voices: &[(String, String)], lang: &str) -> Option<String> {
        espeak_pick(voices, lang)
    }

    fn hint(&self) -> Option<&'static str> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_decides_which_voice_it_is() {
        assert_eq!(by_program(PathBuf::from("/usr/bin/espeak-ng")).name(), "espeak-ng");
        assert_eq!(by_program(PathBuf::from("/usr/bin/espeak")).name(), "espeak");
        assert_eq!(by_program(PathBuf::from("/usr/bin/say")).name(), "say");
        assert_eq!(by_program(PathBuf::from("/tmp/w/bin/say")).name(), "say", "a stand-in is still `say`");
        assert_eq!(missing("/x/bin/say"), "the 'say' command is not available");
    }

    #[test]
    fn espeak_takes_text_on_stdin_and_a_voice_by_language() {
        let e = Espeak(PathBuf::from("/usr/bin/espeak-ng"));
        let args = |c: Command| c.get_args().map(|a| a.to_string_lossy().to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(args(e.command(Some("sv"), 1.1)), "-v sv -s 193 --stdin");
        assert_eq!(args(e.command(None, 1.0)), "--stdin");
        let listing = "Pty Language       Age/Gender VoiceName          File                 Other Languages\n \
                       5  de              --/M      German             gmw/de\n \
                       5  en-gb           --/M      English_(Great_Britain) gmw/en\n \
                       2  en-us           --/M      English_(America)  gmw/en-US\n \
                       5  sv              --/M      Swedish            gmw/sv\n";
        let voices = parse_espeak(listing);
        assert_eq!(voices.len(), 4, "the header is not a voice");
        assert_eq!(espeak_pick(&voices, "sv").as_deref(), Some("sv"));
        assert_eq!(espeak_pick(&voices, "en").as_deref(), Some("en-gb"), "the first regional variant");
        assert_eq!(espeak_pick(&voices, "fr"), None);
    }
}
