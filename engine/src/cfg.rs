//! Configuration, paths, the log file and the handful of strings parley speaks itself.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{env, fs};

/// Languages with built-in voice commands, spoken notices and `say` voice selection.
pub const LANGS: [&str; 5] = ["en", "sv", "de", "fr", "es"];

/// Every key the config file understands, with its default. `doctor` flags anything else.
pub const KEYS: &[(&str, &str)] = &[
    ("api_key", ""),
    ("api_key_cmd", ""),
    ("api_base", "https://api.elevenlabs.io"),
    ("voice", "JBFqnCBsd6RMkjVDRZzb"),
    ("tts", "elevenlabs,say"),
    ("tts_model", "eleven_v4_turbo"),
    ("cues", "auto"),
    ("stt", "elevenlabs,whisper"),
    ("stt_model", "scribe_v3"),
    ("stt_live", "on"),
    ("stt_live_model", "scribe_v3_live"),
    ("whisper_cmd", "whisper-cli"),
    ("whisper_model", WHISPER_MODEL),
    ("say_cmd", "say"),
    ("lang", "auto"),
    ("wake", "smart"),
    ("wake_words", "claude,cloud,clawed,claud,klaud,klod,clode"),
    ("reply_window_s", "300"),
    ("interrupt", "on"),
    ("end_silence_ms", "900"),
    ("end_extra_ms", "800"),
    ("speak_chars", "400"),
    ("replies", "standard"),
    ("speed", "1.0"),
    ("narrate", "on"),
    ("chimes", "on"),
    ("barge_in", "auto"),
    ("idle_minutes", "30"),
    ("input_device", "auto"),
    ("output_device", ""),
    ("anthropic_key", ""),
    ("anthropic_key_cmd", ""),
    ("anthropic_base", "https://api.anthropic.com"),
    ("fast_model", "claude-haiku-5-5"),
    ("ack", "on"),
    ("ack_budget_ms", "1500"),
    ("narrate_tools", "on"),
    ("narrate_gap_s", "10"),
    ("detail", "normal"),
    ("heartbeat", "on"),
    ("heartbeat_after_s", "20"),
    ("heartbeat_every_s", "25"),
    ("heartbeat_say_every", "3"),
    ("checkin", "live"),
    ("waiting", "off"),
    ("headphones", "auto"),
    ("tick", "on"),
    ("receipts", "on"),
    ("undo_s", "5"),
    ("aside", "auto"),
    ("aside_model", "haiku"),
    ("aside_budget_ms", "8000"),
    ("claude_cmd", "claude"),
    ("route_model", "on"),
    ("route_budget_ms", "900"),
    ("follow", "ask"),
    ("vscode_cmd", "code"),
    ("approve_by_voice", "on"),
    ("ask_wait_s", "45"),
    ("plan_accept", "previous"),
    ("follow_up_s", "8"),
    ("lane_budget_ms", "1500"),
    ("record", "on"),
    ("record_days", "7"),
    ("recap_model", "claude-sonnet-5-5"),
    ("recap_budget_ms", "45000"),
    ("recap_input_chars", "400000"),
    ("trace", "off"),
    ("standby", "on"),
    ("standby_hours", "8"),
    ("standby_cloud_minutes", "120"),
    ("at_login", "off"),
    ("jobs", "on"),
    ("job_model", ""),
    ("job_minutes", "10"),
    ("work_jobs", "off"),
    ("projects_dir", ""),
    ("terminal", "auto"),
];

/// Where the installer puts the offline speech model: beside parley itself.
#[cfg(not(windows))]
const WHISPER_MODEL: &str = "~/.local/share/parley/ggml-large-v3-turbo-q5_0.bin";
#[cfg(windows)]
const WHISPER_MODEL: &str = "~/AppData/Local/parley/ggml-large-v3-turbo-q5_0.bin";

pub struct Cfg {
    map: HashMap<String, String>,
}

impl Cfg {
    pub fn load() -> Cfg {
        let text = fs::read_to_string(config_path()).unwrap_or_default();
        let mut map = parse(&text);
        for (k, _) in KEYS {
            if let Ok(v) = env::var(format!("PARLEY_{}", k.to_uppercase())) {
                map.insert(k.to_string(), v);
            }
        }
        Cfg { map }
    }

    pub fn get(&self, key: &str) -> &str {
        match self.map.get(key) {
            Some(v) => v,
            None => KEYS.iter().find(|(k, _)| *k == key).map_or("", |(_, d)| d),
        }
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        self.get(key).split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect()
    }

    pub fn num(&self, key: &str, lo: f64, hi: f64) -> f64 {
        let default = || KEYS.iter().find(|(k, _)| *k == key).and_then(|(_, d)| d.parse().ok()).unwrap_or(lo);
        self.get(key).parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or_else(default).clamp(lo, hi)
    }

    pub fn on(&self, key: &str) -> bool {
        matches!(self.get(key).to_lowercase().as_str(), "on" | "true" | "yes" | "1")
    }

    /// Settings from a config file's text alone, for a test.
    #[cfg(test)]
    pub fn of(text: &str) -> Cfg {
        Cfg { map: parse(text) }
    }

    /// The same settings with one changed, for a moment that needs it (listen.rs).
    pub fn with(&self, key: &str, value: &str) -> Cfg {
        let mut map = self.map.clone();
        map.insert(key.to_string(), value.to_string());
        Cfg { map }
    }

    /// The language the user pinned, or None when it follows what they speak.
    pub fn fixed_lang(&self) -> Option<&'static str> {
        crate::text::lang2(self.get("lang"))
    }

    /// Per-language override first (`say_voice_sv`), then the global one.
    pub fn say_voice(&self, lang: Option<&str>) -> Option<&str> {
        let per = lang.and_then(|l| self.map.get(&format!("say_voice_{l}")));
        per.or_else(|| self.map.get("say_voice")).map(String::as_str).filter(|v| !v.is_empty())
    }

    /// Keys in the file that parley does not know: almost always a typo.
    pub fn unknown(&self) -> Vec<&str> {
        let known = |k: &str| KEYS.iter().any(|(n, _)| *n == k) || k.starts_with("say_voice");
        let mut v: Vec<&str> = self.map.keys().map(String::as_str).filter(|k| !known(k)).collect();
        v.sort_unstable();
        v
    }

    /// A secret: the config value, then its `_cmd` (Keychain, 1Password, ...), then the
    /// environment. The flag says whether the answer is final: a command that failed is not,
    /// and is asked again next time rather than taken for "no key".
    fn secret(&self, key: &str, env_var: &str) -> (String, bool) {
        let direct = self.get(key);
        if !direct.is_empty() {
            return (direct.to_string(), true);
        }
        let cmd_key = format!("{key}_cmd");
        let cmd = self.get(&cmd_key);
        // `parley key get <account>` is answered here, with no shell and no PATH (os.rs).
        let mut settled = true;
        if let Some(account) = cmd.trim().strip_prefix(crate::os::key_cmd("").as_str()).map(str::trim) {
            match crate::os::keystore().and_then(|k| k.get(account)) {
                Some(key) => return (key, true),
                None => log(&format!("{cmd_key}: no key is kept for {account}")),
            }
        } else if !cmd.is_empty() {
            match crate::engines::sh_secret(cmd, 5) {
                Ok(out) if !out.trim().is_empty() => return (out.trim().to_string(), true),
                Ok(_) => log(&format!("{cmd_key} printed nothing")),
                Err(e) => {
                    log(&format!("{cmd_key} failed: {e}"));
                    settled = false;
                }
            }
        }
        let from_env = env::var(env_var).unwrap_or_default();
        let settled = settled || !from_env.is_empty();
        (from_env, settled)
    }

    /// A secret, looked up once per process when the lookup settles it; a failed lookup is
    /// tried again at the next need.
    fn cached(&self, slot: &'static std::sync::Mutex<Option<String>>, key: &str, env_var: &str) -> String {
        if let Some(known) = slot.lock().ok().and_then(|s| s.clone()) {
            return known;
        }
        let (value, settled) = self.secret(key, env_var);
        if settled {
            if let Ok(mut s) = slot.lock() {
                *s = Some(value.clone());
            }
        }
        value
    }

    /// The ElevenLabs key. Resolved once per process because the command can cost tens of
    /// milliseconds.
    pub fn key(&self) -> String {
        static KEY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
        self.cached(&KEY, "api_key", "ELEVENLABS_API_KEY")
    }

    /// The Anthropic key for the short lines of live.rs. Empty means those lines are off.
    pub fn fast_key(&self) -> String {
        static KEY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
        self.cached(&KEY, "anthropic_key", "ANTHROPIC_API_KEY")
    }
}

/// `key = value` lines; `#` starts a comment at line start or after whitespace; quotes optional.
pub fn parse(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let mut v = v.trim();
        // In quotes, a `#` is part of the value: up to the quote after which only a comment follows.
        let quoted = v.strip_prefix('"').and_then(|s| {
            s.match_indices('"').map(|(i, _)| i).find(|&i| s[i + 1..].trim_start().is_empty() || s[i + 1..].trim_start().starts_with('#')).map(|i| &s[..i])
        });
        if let Some(inner) = quoted {
            map.insert(k.trim().to_lowercase(), inner.to_string());
            continue;
        }
        if let Some(i) = v.find(" #").or_else(|| v.find("\t#")) {
            v = v[..i].trim();
        }
        let v = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v);
        map.insert(k.trim().to_lowercase(), v.to_string());
    }
    map
}

/// Set keys in the config file, keeping every other line and comment as the user left it.
pub fn save(pairs: &[(&str, &str)]) -> std::io::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut lines: Vec<String> = fs::read_to_string(&path).unwrap_or_default().lines().map(str::to_string).collect();
    for (key, value) in pairs {
        let is_key = |l: &String| l.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key));
        lines.retain(|l| !is_key(l));
        if !value.is_empty() {
            lines.push(setting_line(key, value)?);
        }
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, lines.join("\n") + "\n")?;
    crate::os::make_private(&tmp)?; // it may hold an API key
    fs::rename(tmp, path)
}

/// One `key = value` line that `parse` reads back as exactly `value`: in quotes when a `#`,
/// a quote or a space at either end would change it ("~/Projects #2"). A value no line can
/// hold, such as one with a line break, is refused rather than written.
fn setting_line(key: &str, value: &str) -> std::io::Result<String> {
    let plain = !value.contains(" #") && !value.contains("\t#") && !value.starts_with('"') && value.trim() == value;
    let line = if plain { format!("{key} = {value}") } else { format!("{key} = \"{value}\"") };
    if value.contains(['\n', '\r']) || parse(&line).get(&key.to_lowercase()).map(String::as_str) != Some(value) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{key} cannot be written as one line")));
    }
    Ok(line)
}

pub fn home() -> PathBuf {
    crate::os::home()
}

pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(path),
    }
}

/// A directory set by `var`, or the platform's own (os.rs).
fn base(var: &str, platform: fn() -> PathBuf) -> PathBuf {
    env::var_os(var).map_or_else(platform, PathBuf::from)
}

pub fn config_path() -> PathBuf {
    env::var_os("PARLEY_CONFIG").map(PathBuf::from).unwrap_or_else(|| base("PARLEY_CONFIG_DIR", crate::os::config_dir).join("config"))
}

/// Session flags, locks, scratch audio and the log. Private to the user.
pub fn state_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        // A unit test never reads or writes the user's own state: without a directory of
        // its own named, the test run gets a scratch one.
        #[cfg(test)]
        let dir = match std::env::var_os("PARLEY_STATE") {
            Some(_) => base("PARLEY_STATE", crate::os::state_dir),
            None => std::env::temp_dir().join(format!("parley-test-{}", std::process::id())),
        };
        #[cfg(not(test))]
        let dir = base("PARLEY_STATE", crate::os::state_dir);
        let _ = crate::os::private_dir(&dir);
        dir
    })
    .clone()
}

/// The level of the sound going in (`i`, the microphone) or out (`o`, the voice), for the
/// control strip to draw: a number from 0 to 8 and the time, at most twelve times a second,
/// in one small file. Nothing of the sound itself.
#[cfg_attr(test, allow(dead_code))]
pub fn meter(way: char, db: f32) {
    static LAST: std::sync::Mutex<Option<(std::time::Instant, f32)>> = std::sync::Mutex::new(None);
    let Ok(mut last) = LAST.lock() else { return };
    let peak = last.map_or(db, |(_, peak)| peak.max(db));
    if last.is_some_and(|(at, _)| at.elapsed() < std::time::Duration::from_millis(80)) {
        *last = last.map(|(at, _)| (at, peak));
        return;
    }
    *last = Some((std::time::Instant::now(), -120.0));
    let level = (((peak + 52.0) / 4.5).round() as i32).clamp(0, 8);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let _ = fs::write(state_dir().join("level"), format!("{way} {level} {now}"));
}

/// Hooks run unseen, so everything worth knowing goes to one small rotating file.
pub fn log(msg: &str) {
    let path = state_dir().join("log");
    if fs::metadata(&path).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = fs::rename(&path, path.with_extension("1"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} [{}] {}", stamp(), std::process::id(), msg.replace('\n', " "));
    }
}

/// UTC timestamp without a date library (civil-from-days, Howard Hinnant).
fn stamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Msg {
    More,
    Approval,
    ApiError,
    Off,
    MicFail,
    SttFail,
    CallQuality,
    /// The receipts: what parley did with something said while Claude works. They are the
    /// one place a fixed phrase is right, because their meaning has to be learned once.
    Passing,
    Queued,
    Stopping,
    Dropped,
    CarryOn,
    NowOrLater,
    FollowAsk,
    FollowOn,
    FollowOff,
    NoEditor,
    AsideFail,
    /// After a bare "by the way": parley is listening for the question.
    AskAway,
    /// The plainest spoken check-in, the first of the pool's early lines (checkin.rs).
    StillWorking,
    /// A permission dialog, asked aloud. `{}` is what Claude wants to do, in its own words.
    AskTool,
    /// The plan is on screen and waits for a yes.
    AskPlan,
    /// A bare "yes" is not enough for a command that cannot be undone.
    AskStrong,
    /// The spoken check-in when the step is known. `{}` is Claude's own description of it.
    StillOn,
    /// Several agents were started at once. `{}` is how many.
    Helpers,
    /// One agent finished and others are still working. `{}` is how many.
    HelperBack,
    HelpersBack,
    /// The answer to a sound check ("can you hear me?") when no model writes one.
    HearYou,
    /// A recap is being put together.
    OneMoment,
    /// "You missed that", and nothing was held back.
    NothingHeld,
    /// A question about the record when none is kept (`record = off`).
    NoRecord,
    /// "What did I just say?" with nothing in the record yet.
    NothingYet,
    /// "Forget what you heard": done.
    Forgotten,
    /// Said once per user, the first time a record is kept. `{}` is how many days.
    RecordNotice,
    /// "Voice off" heard without the name: asked back before anything is switched off.
    OffAsk,
    /// Voice mode is on again, from a click on the strip after it went off by voice.
    BackOn,
    /// The receipt that names where the words went, with several sessions live. `{}` is
    /// the session's short name.
    OnIt,
    /// The session to wake or to reach was closed in Claude Code. `{}` is its short name.
    Gone,
    /// Words for a session that has no way in: no strip, and no hook at work. `{}` is its name.
    Unreachable,
    /// The name was heard in standby, and no session with voice mode is left to wake.
    NoSession,
    /// What was said came back in a language the user has not been speaking, twice.
    NotCaught,
    /// "Be quiet" heard on the open floor without the name: asked back before muting.
    MuteAsk,
    /// "Mic off" heard on the open floor without the name: asked back first.
    MicOffAsk,
    /// Before a prompt a helper agent raised, so the listener knows who asks.
    FromHelper,
    /// A question for a project nobody has open is being looked into (jobs.rs), when the
    /// lane wrote no line of its own. `{}` is the project's name; so for all of these.
    JobOn,
    /// A request to change something in a project nobody has open: only looking is possible.
    JobLookOnly,
    /// A project by a name Claude Code does not know.
    JobUnknown,
    /// A project Claude Code knows but has never trusted.
    JobUntrusted,
    /// Two projects answer to the name. `{}` twice: the two names.
    JobWhich,
    /// A question is still being looked into in another project.
    JobBusy,
    /// The job ended without an answer.
    JobFailed,
    /// Spoken to by name while the microphone is switched off: how to switch it on.
    MicIsOff,
    /// Words for a session, heard by the standby with no session open at all, on a Mac:
    /// it can open one ("Claude, open a session in shop", open.rs).
    NoSessionOpen,
    /// The same where parley cannot open a terminal (Linux, Windows).
    NoSessionHere,
    /// "What's running?" with no session open and no job.
    NothingOpen,
}

impl Msg {
    pub const ALL: [Msg; 55] = [
        Msg::More,
        Msg::Approval,
        Msg::ApiError,
        Msg::Off,
        Msg::MicFail,
        Msg::SttFail,
        Msg::CallQuality,
        Msg::Passing,
        Msg::Queued,
        Msg::Stopping,
        Msg::Dropped,
        Msg::CarryOn,
        Msg::NowOrLater,
        Msg::FollowAsk,
        Msg::FollowOn,
        Msg::FollowOff,
        Msg::NoEditor,
        Msg::AsideFail,
        Msg::AskAway,
        Msg::StillWorking,
        Msg::AskTool,
        Msg::AskPlan,
        Msg::AskStrong,
        Msg::StillOn,
        Msg::Helpers,
        Msg::HelperBack,
        Msg::HelpersBack,
        Msg::HearYou,
        Msg::OneMoment,
        Msg::NothingHeld,
        Msg::NoRecord,
        Msg::NothingYet,
        Msg::Forgotten,
        Msg::RecordNotice,
        Msg::OffAsk,
        Msg::BackOn,
        Msg::OnIt,
        Msg::Gone,
        Msg::Unreachable,
        Msg::NoSession,
        Msg::NotCaught,
        Msg::MuteAsk,
        Msg::MicOffAsk,
        Msg::FromHelper,
        Msg::JobOn,
        Msg::JobLookOnly,
        Msg::JobUnknown,
        Msg::JobUntrusted,
        Msg::JobWhich,
        Msg::JobBusy,
        Msg::JobFailed,
        Msg::MicIsOff,
        Msg::NoSessionOpen,
        Msg::NoSessionHere,
        Msg::NothingOpen,
    ];
}

/// What parley says in its own voice, in LANGS order.
const SAY: [[&str; 5]; 55] = [
    ["The rest is on screen.", "Resten finns på skärmen.", "Der Rest steht auf dem Bildschirm.", "La suite est à l'écran.", "El resto está en pantalla."],
    [
        "Claude needs your approval.",
        "Claude behöver ditt godkännande.",
        "Claude braucht deine Freigabe.",
        "Claude a besoin de ton accord.",
        "Claude necesita tu aprobación.",
    ],
    [
        "Claude hit an error and stopped.",
        "Claude stötte på ett fel och stannade.",
        "Claude ist auf einen Fehler gestoßen und hat angehalten.",
        "Claude a rencontré une erreur et s'est arrêté.",
        "Claude encontró un error y se detuvo.",
    ],
    ["Voice mode off.", "Röstläget är av.", "Sprachmodus aus.", "Mode vocal désactivé.", "Modo de voz desactivado."],
    [
        "I can't hear the microphone. Check the microphone permission.",
        "Jag hör inte mikrofonen. Kontrollera mikrofonbehörigheten.",
        "Ich höre das Mikrofon nicht. Prüfe die Mikrofonberechtigung.",
        "Je n'entends pas le micro. Vérifie l'autorisation du micro.",
        "No oigo el micrófono. Revisa el permiso del micrófono.",
    ],
    [
        "Speech recognition is unavailable. Voice mode is paused.",
        "Taligenkänningen är inte tillgänglig. Röstläget är pausat.",
        "Die Spracherkennung ist nicht erreichbar. Der Sprachmodus ist pausiert.",
        "La reconnaissance vocale est indisponible. Le mode vocal est en pause.",
        "El reconocimiento de voz no está disponible. El modo de voz está en pausa.",
    ],
    [
        "The headset's own microphone is the only one, so sound is in call quality.",
        "Headsetets egen mikrofon är den enda, så ljudet har samtalskvalitet.",
        "Das Mikrofon des Headsets ist das einzige, daher ist der Ton in Telefonqualität.",
        "Le micro du casque est le seul, le son est donc en qualité d'appel.",
        "El micrófono de los auriculares es el único, así que el sonido tiene calidad de llamada.",
    ],
    ["Passing that on now.", "Skickar det vidare nu.", "Das gebe ich jetzt weiter.", "Je transmets ça maintenant.", "Lo paso ahora."],
    ["Queued for after this.", "Köat till efter det här.", "Für danach vorgemerkt.", "En attente pour après.", "En cola para después."],
    ["Stopping at the next step.", "Stoppar vid nästa steg.", "Stopp beim nächsten Schritt.", "Arrêt à la prochaine étape.", "Paro en el siguiente paso."],
    ["Dropped.", "Struket.", "Verworfen.", "Annulé.", "Descartado."],
    ["Carrying on.", "Fortsätter.", "Es geht weiter.", "On continue.", "Seguimos."],
    ["Now, or after this?", "Nu, eller efter det här?", "Jetzt oder danach?", "Maintenant, ou après ?", "¿Ahora o después?"],
    [
        "Want me to open files in VS Code as I work?",
        "Vill du att jag öppnar filerna i VS Code medan jag jobbar?",
        "Soll ich die Dateien beim Arbeiten in VS Code öffnen?",
        "Tu veux que j'ouvre les fichiers dans VS Code pendant que je travaille ?",
        "¿Quieres que abra los archivos en VS Code mientras trabajo?",
    ],
    ["Following in VS Code.", "Följer med i VS Code.", "Ich folge in VS Code.", "Je suis dans VS Code.", "Sigo en VS Code."],
    ["Not following.", "Följer inte med.", "Ich folge nicht mehr.", "Je ne suis plus.", "Ya no sigo."],
    ["I can't find VS Code.", "Jag hittar inte VS Code.", "Ich finde VS Code nicht.", "Je ne trouve pas VS Code.", "No encuentro VS Code."],
    [
        "I couldn't answer that just now.",
        "Jag kunde inte svara på det just nu.",
        "Das konnte ich gerade nicht beantworten.",
        "Je n'ai pas pu répondre à ça.",
        "No pude responder a eso ahora.",
    ],
    ["Yes? Go ahead.", "Ja? Varsågod.", "Ja? Schieß los.", "Oui ? Vas-y.", "¿Sí? Dime."],
    ["Still working on it.", "Jobbar fortfarande på det.", "Ich arbeite noch daran.", "J'y travaille encore.", "Sigo trabajando en ello."],
    [
        "Claude wants your go-ahead for this: {} Okay?",
        "Claude vill ha klartecken för det här: {} Okej?",
        "Claude möchte dein Okay hierfür: {} In Ordnung?",
        "Claude veut ton feu vert pour ceci : {} D'accord ?",
        "Claude quiere tu visto bueno para esto: {} ¿Vale?",
    ],
    [
        "The plan is ready. Shall I go ahead?",
        "Planen är klar. Ska jag köra?",
        "Der Plan steht. Soll ich loslegen?",
        "Le plan est prêt. J'y vais ?",
        "El plan está listo. ¿Empiezo?",
    ],
    [
        "That one is hard to undo. To confirm, say: yes, run it.",
        "Det där är svårt att ångra. Säg: ja, kör det, för att bekräfta.",
        "Das lässt sich schwer rückgängig machen. Sag zur Bestätigung: ja, mach es.",
        "C'est difficile à annuler. Pour confirmer, dis : oui, lance-le.",
        "Eso es difícil de deshacer. Para confirmar, di: sí, hazlo.",
    ],
    ["Still on it: {}", "Håller på fortfarande: {}", "Ich bin noch dabei: {}", "Toujours dessus : {}", "Sigo con ello: {}"],
    [
        "{} helpers are working on it.",
        "{} hjälpare jobbar på det.",
        "{} Helfer arbeiten daran.",
        "{} assistants y travaillent.",
        "{} ayudantes están trabajando en ello.",
    ],
    [
        "One helper is done, {} still going.",
        "En hjälpare är klar, {} jobbar kvar.",
        "Ein Helfer ist fertig, {} arbeiten noch.",
        "Un assistant a fini, {} travaillent encore.",
        "Un ayudante ha terminado, {} siguen.",
    ],
    ["The helpers are done.", "Hjälparna är klara.", "Die Helfer sind fertig.", "Les assistants ont fini.", "Los ayudantes han terminado."],
    ["Yes, I hear you.", "Ja, jag hör dig.", "Ja, ich höre dich.", "Oui, je t'entends.", "Sí, te oigo."],
    ["One moment.", "Ett ögonblick.", "Einen Moment.", "Un instant.", "Un momento."],
    ["Nothing was held back.", "Inget hölls tillbaka.", "Nichts wurde zurückgehalten.", "Rien n'a été mis de côté.", "No se retuvo nada."],
    [
        "There is no record. Keeping one is switched off.",
        "Det finns ingen historik. Den är avstängd.",
        "Es gibt keinen Verlauf. Er ist ausgeschaltet.",
        "Il n'y a pas d'historique. Il est désactivé.",
        "No hay historial. Está desactivado.",
    ],
    [
        "I have nothing to read back yet.",
        "Jag har inget att läsa upp än.",
        "Ich habe noch nichts zum Vorlesen.",
        "Je n'ai encore rien à relire.",
        "Todavía no tengo nada que leer.",
    ],
    [
        "Done. I have forgotten what I heard.",
        "Klart. Jag har glömt det jag hörde.",
        "Erledigt. Ich habe vergessen, was ich gehört habe.",
        "C'est fait. J'ai oublié ce que j'ai entendu.",
        "Hecho. He olvidado lo que oí.",
    ],
    [
        "From now on I keep what is said and written here for {} days, so I can sum up the session. Say forget what you heard to wipe it.",
        "Från och med nu sparar jag det som sägs och skrivs här i {} dagar, så att jag kan sammanfatta sessionen. Säg glöm det du hört för att radera det.",
        "Ab jetzt behalte ich {} Tage lang, was hier gesagt und geschrieben wird, damit ich die Sitzung zusammenfassen kann. Sag vergiss, was du gehört hast, um es zu löschen.",
        "Désormais je garde ce qui est dit et écrit ici pendant {} jours, pour pouvoir résumer la session. Dis oublie ce que tu as entendu pour l'effacer.",
        "A partir de ahora guardo lo que se dice y se escribe aquí durante {} días, para poder resumir la sesión. Di olvida lo que oíste para borrarlo.",
    ],
    ["Switch voice mode off?", "Ska jag stänga av röstläget?", "Sprachmodus ausschalten?", "Je coupe le mode vocal ?", "¿Apago el modo de voz?"],
    [
        "Voice mode is on again.",
        "Röstläget är på igen.",
        "Der Sprachmodus ist wieder an.",
        "Le mode vocal est de nouveau actif.",
        "El modo de voz vuelve a estar activo.",
    ],
    ["{}: on it.", "{}: fixar det.", "{}: bin dran.", "{} : je m'en occupe.", "{}: en ello."],
    [
        "{} has been closed.",
        "{} är stängd.",
        "{} wurde geschlossen.",
        "{} a été fermée.",
        "{} se ha cerrado.",
    ],
    ["I can't reach {} right now.", "Jag når inte {} just nu.", "Ich erreiche {} gerade nicht.", "Je n'arrive pas à joindre {}.", "Ahora no llego a {}."],
    [
        "No session has voice mode on.",
        "Ingen session har röstläget på.",
        "Keine Sitzung hat den Sprachmodus an.",
        "Aucune session n'a le mode vocal.",
        "Ninguna sesión tiene el modo de voz.",
    ],
    ["Sorry, I didn't catch that.", "Förlåt, det där uppfattade jag inte.", "Entschuldigung, das habe ich nicht verstanden.", "Pardon, je n'ai pas compris.", "Perdona, no lo he entendido."],
    ["Mute my voice?", "Ska jag vara tyst?", "Soll ich still sein?", "Je me tais ?", "¿Me callo?"],
    ["Switch the microphone off?", "Ska jag stänga av mikrofonen?", "Mikrofon ausschalten?", "Je coupe le micro ?", "¿Apago el micrófono?"],
    ["A helper asks", "En hjälpare frågar", "Ein Helfer fragt", "Un assistant demande", "Un ayudante pregunta"],
    ["Looking into it in {}.", "Jag kollar på det i {}.", "Ich schaue mir das in {} an.", "Je regarde ça dans {}.", "Lo miro en {}."],
    [
        "In {} I can only look and report for now, not change anything.",
        "I {} kan jag bara titta och berätta än så länge, inte ändra något.",
        "In {} kann ich vorerst nur nachsehen und berichten, nichts ändern.",
        "Dans {}, je peux seulement regarder et te le dire pour l'instant, pas modifier.",
        "En {} por ahora solo puedo mirar e informarte, no cambiar nada.",
    ],
    [
        "I don't know a project called {} here.",
        "Jag känner inte till något projekt som heter {} här.",
        "Ein Projekt namens {} kenne ich hier nicht.",
        "Je ne connais pas de projet appelé {} ici.",
        "No conozco ningún proyecto llamado {} aquí.",
    ],
    [
        "I can't look in {} yet: open it once in Claude Code, then ask again.",
        "Jag kan inte titta i {} än: öppna det en gång i Claude Code och fråga sedan igen.",
        "In {} kann ich noch nicht nachsehen: öffne es einmal in Claude Code und frag dann noch mal.",
        "Je ne peux pas encore regarder dans {} : ouvre-le une fois dans Claude Code, puis redemande.",
        "Todavía no puedo mirar en {}: ábrelo una vez en Claude Code y vuelve a preguntar.",
    ],
    ["{} or {}?", "{} eller {}?", "{} oder {}?", "{} ou {} ?", "¿{} o {}?"],
    [
        "I'm still looking into {}: one question at a time.",
        "Jag kollar fortfarande i {}: en fråga i taget.",
        "Ich bin noch in {} dran: eine Frage nach der anderen.",
        "Je regarde encore dans {} : une question à la fois.",
        "Sigo mirando en {}: una pregunta a la vez.",
    ],
    ["{} couldn't find an answer.", "{} hittade inget svar.", "{} hat keine Antwort gefunden.", "{} n'a pas trouvé de réponse.", "{} no encontró una respuesta."],
    [
        "The microphone is off. Say mic on to turn it back on.",
        "Mikrofonen är av. Säg mikrofon på för att slå på den igen.",
        "Das Mikrofon ist aus. Sag Mikrofon an, um es wieder einzuschalten.",
        "Le micro est coupé. Dis allume le micro pour le rallumer.",
        "El micrófono está apagado. Di enciende el micrófono para volver a activarlo.",
    ],
    [
        "No session is open. I can open Claude in a project for you.",
        "Ingen session är öppen. Jag kan öppna Claude i ett projekt åt dig.",
        "Keine Sitzung ist offen. Ich kann Claude für dich in einem Projekt öffnen.",
        "Aucune session n'est ouverte. Je peux ouvrir Claude dans un projet pour toi.",
        "No hay ninguna sesión abierta. Puedo abrir Claude en un proyecto por ti.",
    ],
    [
        "No session is open. Start Claude Code and type /parley there.",
        "Ingen session är öppen. Starta Claude Code och skriv /parley där.",
        "Keine Sitzung ist offen. Starte Claude Code und tippe dort /parley.",
        "Aucune session n'est ouverte. Lance Claude Code et tape /parley.",
        "No hay ninguna sesión abierta. Abre Claude Code y escribe /parley.",
    ],
    [
        "No session is open, and nothing is running.",
        "Ingen session är öppen, och inget är igång.",
        "Keine Sitzung ist offen, und nichts läuft.",
        "Aucune session n'est ouverte, et rien ne tourne.",
        "No hay ninguna sesión abierta y no hay nada en marcha.",
    ],
];

pub fn t(lang: Option<&str>, msg: Msg) -> &'static str {
    let i = lang.and_then(|l| LANGS.iter().position(|x| *x == l)).unwrap_or(0);
    SAY[msg as usize][i]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_quotes_and_case() {
        let m = parse("# top\n Voice = \"abc def\"  \nlang=sv # swedish\napi_key_cmd = op read 'a#b'\nbroken line\n\n");
        assert_eq!(m["voice"], "abc def");
        assert_eq!(m["lang"], "sv");
        assert_eq!(m["api_key_cmd"], "op read 'a#b'", "a # without leading space is data");
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn a_saved_value_is_read_back_exactly_or_not_written() {
        for value in ["~/Projects #2", "~/Projects", "op read 'a#b'", "\"quoted\"", " padded ", "a\t#b", "Alva (Enhanced)"] {
            let line = setting_line("projects_dir", value).unwrap_or_else(|e| panic!("{value}: {e}"));
            assert_eq!(parse(&line)["projects_dir"], value, "{line}");
        }
        assert_eq!(setting_line("projects_dir", "~/Projects #2").unwrap(), "projects_dir = \"~/Projects #2\"");
        assert_eq!(setting_line("projects_dir", "~/Projects").unwrap(), "projects_dir = ~/Projects", "quoted only when it needs it");
        assert!(setting_line("projects_dir", "a\nwork_jobs = on").is_err(), "never a second line");
        let m = parse("a = \"x #1\" # a comment\nb = \"y\" # said \"hi\"\nc = \"unclosed # comment");
        assert_eq!((m["a"].as_str(), m["b"].as_str(), m["c"].as_str()), ("x #1", "y", "\"unclosed"));
    }

    #[test]
    fn defaults_clamps_and_unknown_keys() {
        let c = Cfg { map: parse("end_silence_ms = 5\nspeed = fast\nvioce = x\nsay_voice_sv = Alva (Enhanced)") };
        assert_eq!(c.num("end_silence_ms", 300.0, 5000.0), 300.0);
        assert_eq!(c.num("end_extra_ms", 0.0, 3000.0), 800.0, "the extra silence is on unless it is set");
        let c = Cfg { map: parse("end_extra_ms = 9000") };
        assert_eq!(c.num("end_extra_ms", 0.0, 3000.0), 3000.0);
        let c = Cfg { map: parse("end_silence_ms = 5\nspeed = fast\nvioce = x\nsay_voice_sv = Alva (Enhanced)") };
        assert_eq!(c.num("speed", 0.7, 1.2), 1.0, "unparsable falls back to the default");
        assert_eq!(c.get("tts_model"), "eleven_v4_turbo");
        assert_eq!(c.unknown(), vec!["vioce"]);
        assert_eq!(c.say_voice(Some("sv")), Some("Alva (Enhanced)"));
        assert_eq!(c.say_voice(Some("de")), None);
        assert_eq!(c.list("stt"), vec!["elevenlabs", "whisper"]);
    }

    #[test]
    fn every_notice_exists_in_every_language() {
        for row in SAY {
            assert!(row.iter().all(|s| !s.is_empty() && !s.contains('—')));
        }
        assert!(Msg::ALL.iter().enumerate().all(|(i, m)| *m as usize == i), "ALL lists every notice in order");
        assert_eq!(t(Some("sv"), Msg::Queued), "Köat till efter det här.");
        assert_eq!(t(Some("de"), Msg::AsideFail), "Das konnte ich gerade nicht beantworten.");
        assert_eq!(t(Some("sv"), Msg::Off), "Röstläget är av.");
        assert_eq!((t(None, Msg::HearYou), t(Some("sv"), Msg::HearYou), t(Some("es"), Msg::HearYou)), ("Yes, I hear you.", "Ja, jag hör dig.", "Sí, te oigo."));
        assert_eq!(t(Some("xx"), Msg::Off), "Voice mode off.");
        assert_eq!(t(None, Msg::More), "The rest is on screen.");
        assert_eq!(t(Some("sv"), Msg::OneMoment), "Ett ögonblick.");
        assert!(Msg::ALL.iter().all(|m| SAY[*m as usize].iter().all(|s| s.contains("{}"))
            == matches!(
                m,
                Msg::AskTool
                    | Msg::StillOn
                    | Msg::Helpers
                    | Msg::HelperBack
                    | Msg::RecordNotice
                    | Msg::OnIt
                    | Msg::Gone
                    | Msg::Unreachable
                    | Msg::JobOn
                    | Msg::JobLookOnly
                    | Msg::JobUnknown
                    | Msg::JobUntrusted
                    | Msg::JobWhich
                    | Msg::JobBusy
                    | Msg::JobFailed
            )));
        assert!(SAY[Msg::JobWhich as usize].iter().all(|s| s.matches("{}").count() == 2), "two names to choose from");
    }

    #[test]
    fn the_shipped_example_documents_exactly_the_real_settings() {
        let example = include_str!("../../config.example");
        assert!(parse(example).is_empty(), "as shipped, every line is a comment, so defaults apply");
        let uncommented: String = example.lines().map(|l| l.strip_prefix("# ").unwrap_or(l)).collect::<Vec<_>>().join("\n");
        let c = Cfg { map: parse(&uncommented) };
        assert_eq!(c.unknown(), Vec::<&str>::new(), "the example names a setting that does not exist");
        for (key, default) in KEYS {
            assert!(c.map.contains_key(*key), "{key} is not documented in config.example");
            // The model's place differs on Windows; the example names both.
            let elsewhere = cfg!(windows) && *key == "whisper_model";
            if elsewhere {
                assert!(example.contains(&format!("on Windows: {default}")), "config.example does not name the Windows default for {key}");
            }
            if !elsewhere && !matches!(*key, "api_key" | "api_key_cmd" | "anthropic_key" | "anthropic_key_cmd" | "output_device") {
                assert_eq!(c.get(key), *default, "config.example shows the wrong default for {key}");
            }
        }
    }

    #[test]
    fn stamp_is_well_formed() {
        let s = stamp();
        assert_eq!(s.len(), 20);
        assert!(s.starts_with("20") && s.ends_with('Z'));
    }
}
