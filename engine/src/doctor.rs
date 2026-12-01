//! The commands a person runs: setup, diagnosis, and small tools to try each part alone.

use crate::audio::{self, Chime, Got, Mic, MicPlan, Speaker, Why};
use crate::cfg::{self, config_path, state_dir, Cfg, LANGS};
use crate::checkup;
use crate::engines;
use crate::hooks::{self, Session};
use crate::live;
use crate::vad::{Deaf, Ev, Vad};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

/// What `doctor` and `status` say when listening would cost a headset its sound quality.
fn call_quality_warning(plan: &MicPlan) -> Option<&'static str> {
    match plan.why {
        _ if !plan.call_quality => None,
        Why::Configured if cfg!(target_os = "macos") => Some("this is a wireless headset's microphone: while parley listens, the headset drops to call quality. Set input_device = auto to use the Mac's own microphone instead."),
        Why::Configured => Some("this is a wireless headset's microphone: while parley listens, the headset drops to call quality. Set input_device = auto to use the computer's own microphone instead."),
        _ => Some("this is a wireless headset's microphone and no other was found: while parley listens, the headset drops to call quality."),
    }
}

/// `parley on`: the fallback way to switch a session on, used from inside Claude Code.
pub fn on(sid: Option<&str>) -> i32 {
    let from_claude = std::env::var("CLAUDE_CODE_SESSION_ID").ok();
    match sid.or(from_claude.as_deref()).and_then(Session::new) {
        Some(s) => {
            s.set_on(true, &std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default());
            out!("parley: voice mode is ON for this session.");
            0
        }
        None => {
            err!("`parley on` works from inside Claude Code. Type /parley there.");
            1
        }
    }
}

/// `parley off`: inside Claude Code it switches off that session; in a terminal, everything.
pub fn off() -> i32 {
    match std::env::var("CLAUDE_CODE_SESSION_ID").ok().as_deref().and_then(Session::new) {
        // Claude ran this in the middle of a reply. Switching off now would swallow the
        // spoken line of that reply, so it happens when the reply ends, as with the 🔇 line.
        Some(s) if s.on() && s.working() => {
            let _ = crate::os::touch(&s.path("bye"));
            out!("parley: voice mode will switch off when this reply ends. Its 🔊 line is still read aloud.");
        }
        Some(s) => {
            hooks::ask_to_yield(Some(&s.sid));
            if s.on() {
                crate::record::switch(&s, &Cfg::load(), "voice-off", "command");
            }
            s.set_on(false, "");
            s.forget();
            out!("parley: voice mode is OFF for this session.");
        }
        None => {
            hooks::all_off();
            out!("parley: voice mode is OFF everywhere and the microphone is free.");
        }
    }
    0
}

/// `parley switch <session> <what>`: what the control strip's buttons do, and the same
/// switches the user has by voice. `mute` and `unmute` are Claude's voice, `mic-off` and
/// `mic-on` the user's microphone, `off` ends voice mode for that session and `on` brings
/// it back with someone listening, `compact` and `standard` set how long Claude's replies
/// are (replies.rs).
pub fn switch(sid: Option<&str>, what: Option<&str>) -> i32 {
    let Some(st) = sid.and_then(crate::hooks::Session::new) else { return 1 };
    let flag = |kind: &str, on: bool| {
        let _ = if on { crate::os::touch(&st.path(kind)) } else { std::fs::remove_file(st.path(kind)) };
    };
    let cfg = Cfg::load();
    match what {
        Some("mute") => flag("mute", true),
        Some("unmute") => flag("mute", false),
        Some("mic-off") => flag("deaf", true),
        Some("mic-on") => flag("deaf", false),
        Some("off") => st.set_on(false, ""),
        // Back on after it went off by voice (the strip's way back): in the same place, and
        // with someone listening, since no hook will start a listener before the next prompt.
        Some("on") => {
            let cwd = std::fs::read_to_string(st.path("offvoice")).ok().and_then(|f| f.lines().nth(1).map(str::to_string)).unwrap_or_default();
            if !st.on() {
                st.set_on(true, &cwd);
            }
            if !hooks::mic_holder().is_some_and(|(_, sid)| sid == st.sid) {
                crate::live::detach("floor", &serde_json::json!({ "sid": st.sid }), |_| {});
            }
        }
        // The strip's asleep label: wake this session as "Claude, wake up" would (standby.rs).
        Some("wake") => crate::standby::wake_click(&st, &cfg),
        // The `x` on the strip's grey message: the newest message held for later is dropped,
        // by this session's listener, or the words another session left for it (pending.rs).
        Some("drop") => crate::listen::drop_asked(&st, &cfg),
        // A summary of the session, made on the side and said aloud (recap.rs).
        Some("recap") => crate::recap::spawn(&st, None, None),
        // The reply style (replies.rs); it keeps its own row in the record.
        Some(mode @ ("compact" | "standard")) => crate::replies::switch(&st, &cfg, mode == "compact", "strip"),
        // The strip's sessions label: its list of sessions opens or closes (front.rs).
        Some("sessions") => crate::front::toggle_picker(&st),
        // A row of that list: the voice moves to this session, as "switch to shop" does.
        Some("front") => crate::front::click(&st, &cfg),
        _ => return 1,
    }
    if let Some(switched @ ("mute" | "unmute" | "mic-off" | "mic-on" | "off" | "on")) = what {
        let named = match switched {
            "off" => "voice-off",
            "on" => "voice-on",
            other => other,
        };
        crate::record::switch(&st, &cfg, named, "strip");
    }
    cfg::log(&format!("switched from the control strip: {}", what.unwrap_or("")));
    0
}

/// What a click on one of the strip's links asks for: `parley://switch/<session>/<what>`,
/// and nothing else. The same checks the macOS click helper made (clicks/Parley.swift),
/// which now hands every link here: the scheme and the host exactly, two path parts made of
/// letters, digits, `-` and `_`, and a switch the strip has.
pub fn link(text: &str) -> Option<(String, String)> {
    let rest = text.strip_prefix("parley://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if &rest[..end] != "switch" {
        return None;
    }
    let path = rest[end..].split(['?', '#']).next().unwrap_or("");
    let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(unescape).collect::<Option<_>>()?;
    let fine = |p: &String| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
    let switches = ["mute", "unmute", "mic-off", "mic-on", "off", "on", "wake", "drop", "recap", "compact", "standard", "sessions", "front"];
    (parts.len() == 2 && parts.iter().all(fine) && switches.contains(&parts[1].as_str())).then(|| (parts[0].clone(), parts[1].clone()))
}

/// A URL's percent-escapes decoded; None when they do not make UTF-8.
fn unescape(part: &str) -> Option<String> {
    let (mut bytes, raw) = (Vec::new(), part.as_bytes());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = part.get(i + 1..i + 3)?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    String::from_utf8(bytes).ok()
}

/// `parley url <link>`: a click on the strip's link, from the click helper on macOS or the
/// desktop's `x-scheme-handler/parley` on Linux (clicks/parley-url.desktop).
pub fn url(text: Option<&str>) -> i32 {
    match text.and_then(link) {
        Some((sid, what)) => switch(Some(&sid), Some(&what)),
        None => {
            cfg::log("a link that is not one of the strip's was ignored");
            1
        }
    }
}

/// `parley key get <account>`: the key `parley setup` kept in the platform's keystore. A
/// `_cmd` setting of exactly this form is answered without a shell (cfg.rs).
pub fn key(verb: Option<&str>, account: Option<&str>) -> i32 {
    let account = account.filter(|a| !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')));
    let (Some(verb @ ("get" | "delete")), Some(account)) = (verb, account) else {
        err!("usage: parley key get|delete <elevenlabs|anthropic>");
        return 1;
    };
    match crate::os::keystore() {
        Some(store) if verb == "delete" => {
            if store.delete(account) {
                out!("parley: the {account} key was removed from {}.", store.name());
                0
            } else {
                err!("parley: no key for {account} in {}", store.name());
                1
            }
        }
        Some(store) => match store.get(account) {
            Some(key) => {
                out!("{key}");
                0
            }
            None => {
                err!("parley: no key for {account} in {}", store.name());
                1
            }
        },
        None => {
            err!("parley: there is no keystore on {}; `parley setup` keeps keys in {}", crate::os::NAME, config_path().display());
            1
        }
    }
}

/// `parley where state|config`: where parley keeps its state and its settings. The control
/// strip asks once, so that it and the binary agree on every platform.
pub fn place(what: Option<&str>) -> i32 {
    match what {
        Some("state") => out!("{}", state_dir().display()),
        Some("config") => out!("{}", config_path().display()),
        _ => {
            err!("usage: parley where <state|config>");
            return 1;
        }
    }
    0
}

/// `parley record wipe`: forget every session's record.
/// `parley record wipe` and `parley record export [--format jsonl|md] [--session <id>]
/// [--since <time>] [--until <time>] [--record-only]`.
pub fn record(args: &[String]) -> i32 {
    const USAGE: &str = "usage: parley record wipe\n       parley record export [--format jsonl|md] [--session <id>] [--since <time>] [--until <time>] [--record-only]\n       (a time is ISO 8601 in UTC, 2026-11-30T17:34:00Z, or a day, 2026-11-30)";
    match args.first().map(String::as_str) {
        Some("wipe") => {
            let n = crate::record::wipe_all();
            cfg::log("every session record was wiped from the command line");
            out!("parley: {n} session record(s) wiped.");
            0
        }
        Some("export") => {
            let mut how = crate::record::Export { backfill: true, ..Default::default() };
            let (mut sid, mut rest) = (None, args[1..].iter());
            // A day alone is its midnight, in UTC like every time in the record.
            let when = |s: &str| crate::record::from_iso(&if s.len() == 10 { format!("{s}T00:00:00Z") } else { s.to_string() });
            while let Some(flag) = rest.next() {
                if flag == "--record-only" {
                    how.backfill = false;
                    continue;
                }
                match (flag.as_str(), rest.next().map(String::as_str)) {
                    ("--format", Some("md" | "markdown")) => how.markdown = true,
                    ("--format", Some("jsonl" | "json")) => how.markdown = false,
                    ("--session", Some(id)) => sid = Some(id),
                    ("--since", Some(t)) if when(t).is_some() => how.since = when(t),
                    ("--until", Some(t)) if when(t).is_some() => how.until = when(t),
                    _ => {
                        err!("{USAGE}");
                        return 1;
                    }
                }
            }
            match crate::record::export(sid, &how) {
                Ok(text) => {
                    use std::io::Write as _;
                    let _ = std::io::stdout().write_all(text.as_bytes());
                    0
                }
                Err(e) => {
                    err!("parley: {e}");
                    1
                }
            }
        }
        _ => {
            err!("{USAGE}");
            1
        }
    }
}

pub fn status() -> i32 {
    let cfg = Cfg::load();
    let sessions = hooks::sessions_on();
    out!("voice mode   {}", if sessions.is_empty() { "off".to_string() } else { format!("on in {} session(s)", sessions.len()) });
    for (sid, cwd) in &sessions {
        let compact = Session::new(sid).is_some_and(|st| crate::replies::compact(&st, &cfg));
        out!("             {sid}  {cwd}{}", if compact { "  (compact replies)" } else { "" });
    }
    out!("replies      {} by default; \"Claude, short answers\" or \"normal answers\" switches a session", cfg.get("replies"));
    match hooks::mic_holder() {
        Some((pid, sid)) if sid == crate::standby::SID => out!("listening    the standby (process {pid}), for every session"),
        Some((pid, sid)) => out!("listening    process {pid} for session {sid}"),
        None => out!("listening    nobody (the microphone is free)"),
    }
    standby_status(&cfg);
    for line in crate::login::lines(&cfg) {
        out!("{line}");
    }
    let all = crate::fleet::members();
    let live: Vec<&crate::fleet::Member> = all.iter().filter(|m| m.live()).collect();
    if !live.is_empty() {
        let front = crate::fleet::front(&all).map(|i| all[i].sid.clone());
        out!("sessions     {} open (from their strips and voice mode; `parley fleet` checks with Claude Code)", live.len());
        for m in live {
            let mark = if front.as_deref() == Some(m.sid.as_str()) { "  (in front)" } else { "" };
            out!("             {:<16} {:<10} {}{mark}", m.name, state_word(m), m.cwd);
        }
    }
    match audio::mic_plan(&cfg) {
        Ok(plan) => {
            out!("microphone   {}", plan.story());
            if let Some(warning) = call_quality_warning(&plan) {
                out!("             WARNING: {warning}");
            }
        }
        Err(e) => out!("microphone   {e}"),
    }
    out!("speaker      {}", audio::speaker_story(&cfg));
    out!("speak with   {}", cfg.list("tts").join(", then "));
    let while_speaking = if crate::stream::Turn::wanted(&cfg) { " (transcribed while you speak)" } else { "" };
    out!("hear with    {}{while_speaking}", cfg.list("stt").join(", then "));
    out!("api key      {}", if cfg.key().is_empty() { "not set (local engines only)" } else { "set" });
    let lines = !cfg.fast_key().is_empty();
    let feature = |key: &str, name: &'static str, works: bool| (cfg.on(key) && works).then_some(name);
    let sign = if cfg.get("waiting") == "off" { "spoken check-in" } else { "waiting sound, spoken check-in" };
    let live: Vec<&str> = [
        Some("Claude's own lines"),
        feature("ack", "acknowledgement", lines),
        feature(
            "narrate_tools",
            match cfg.get("detail") {
                "low" => "no step announcements (detail = low)",
                "high" => "every step announced (detail = high)",
                _ if crate::lane::wanted(&cfg) => "the steps a small model finds worth hearing",
                _ => "only steps that are hard to undo",
            },
            true,
        ),
        feature("heartbeat", sign, cfg.on("chimes")),
    ]
    .into_iter()
    .flatten()
    .collect();
    out!("anthropic    {}", if lines { "key set" } else { "key not set (none is needed)" });
    out!("while busy   {}", if live.is_empty() { "silent".to_string() } else { live.join(", ") });
    let aside = match crate::side::engine(&cfg) {
        Some("api") => "answered by the fast model through the Anthropic API",
        Some(_) => "answered by a headless `claude` on your subscription",
        None => "off (no Anthropic key and no `claude` command, or aside = off)",
    };
    out!("side asks    {aside}");
    let unnamed = match cfg.get("wake") {
        "smart" if crate::lane::wanted(&cfg) => "while Claude works, a sentence without its name gets a second look from a headless `claude`",
        "smart" => "the name is needed while Claude works (wake = smart, but no `claude` command was found)",
        "never" => "never needed",
        "always" => "always needed",
        _ => "needed while Claude works",
    };
    out!("the name     {unnamed}");
    out!(
        "prompts      {}",
        if cfg.on("approve_by_voice") {
            "permission dialogs, plans and pickers are asked aloud and answered by voice"
        } else {
            "left to the keyboard (approve_by_voice = off)"
        }
    );
    if let Ok(here) = std::env::current_dir() {
        let root = crate::follow::project(&here);
        let (on, _) = crate::follow::resolve(&cfg, &root);
        out!("follow       {} for {}   (`parley follow` says why)", if on { "on" } else { "off" }, root.display());
    }
    out!("work jobs    {}", crate::new_project::status(&cfg));
    out!("language     {}   wake word: {}", cfg.get("lang"), cfg.get("wake"));
    out!("config       {}", config_path().display());
    out!("log          {}", state_dir().join("log").display());
    0
}

fn state_word(m: &crate::fleet::Member) -> &'static str {
    use crate::fleet::{State, Voice};
    match m.state {
        State::Waiting(true) => "waiting on a yes",
        State::Waiting(false) => "waiting",
        State::Finished => "finished",
        State::Working => "working",
        State::Idle if m.voice == Voice::Asleep => "asleep",
        State::Idle => "idle",
    }
}

/// The standby's lines in `status`: whether it runs, on which microphone, and, plainly,
/// where what it hears goes.
fn standby_status(cfg: &Cfg) {
    if !crate::standby::wanted(cfg) {
        out!("standby      off (standby = off): a session whose listener ended waits until you type");
        return;
    }
    let mic = std::fs::read_to_string(state_dir().join("standby.mic")).ok().or_else(|| audio::standby_mic_plan(cfg).ok().map(|p| p.story()));
    if crate::standby::running() {
        out!("standby      running: it holds the microphone whenever no session listens, and waits for \"Claude\"");
    } else {
        out!("standby      not running now; it starts with the first voice session and when a listener ends");
    }
    if let Some(mic) = mic {
        out!("             microphone: {mic}");
    }
    out!("             recognises {}", crate::standby::how(cfg));
    if !crate::standby::local(cfg) {
        let left = Duration::from_secs_f64(cfg.num("standby_cloud_minutes", 0.05, 1440.0) * 60.0).saturating_sub(crate::fleet::since_used());
        out!(
            "             NOTE: install whisper-cli and its model to keep the standby on this computer; now {} min of the cloud window are left",
            left.as_secs() / 60
        );
    }
    out!("             ends {} h after you last used parley, or with `parley off`", cfg.num("standby_hours", 0.001, 72.0));
}

/// `parley fleet`: every session parley knows of, checked with Claude Code, and what needs you.
pub fn fleet() -> i32 {
    let cfg = Cfg::load();
    let all = crate::fleet::members_checked(&cfg);
    if all.is_empty() {
        out!("No session has shown itself to parley yet: the strip announces each session where the parley plugin runs.");
        return 0;
    }
    let front = crate::fleet::front(&all).map(|i| all[i].sid.clone());
    for m in &all {
        let open = match m.alive {
            Some(false) => "closed",
            _ if m.live() => "open",
            _ => "quiet",
        };
        let mark = if front.as_deref() == Some(m.sid.as_str()) { "  in front" } else { "" };
        let layout = match m.fullscreen {
            Some(true) => "fullscreen",
            Some(false) => "main screen",
            None => "",
        };
        out!("{:<16} {:<16} {:<7} {:<9} {:<12} {}{mark}", m.name, state_word(m), open, m.surface, layout, m.cwd);
    }
    for line in crate::jobs::lines(crate::fleet::Ask::Running, cfg.fixed_lang()) {
        out!("{line}");
    }
    out!("\n{}", crate::fleet::answer_with(&all, &crate::jobs::lines(crate::fleet::Ask::Needs, cfg.fixed_lang()), crate::fleet::Ask::Needs, cfg.fixed_lang()));
    0
}

/// Record one utterance, or explain why none came.
fn capture(cfg: &Cfg, mic: &Mic, patience: Duration) -> Result<Vec<i16>, String> {
    let mut vad = Vad::from_cfg(cfg, None);
    let (start, mut deaf) = (Instant::now(), Deaf::default());
    loop {
        if crate::stopping() {
            return Err("interrupted".to_string());
        }
        if start.elapsed() > patience && !vad.talking() {
            return Err(format!(
                "heard no speech in {} s (room level {:.0} dB, speech needs about {:.0} dB)",
                patience.as_secs(),
                vad.level_db,
                vad.floor_db() + vad.onset_db
            ));
        }
        match mic.recv(Duration::from_millis(100)) {
            Got::Frame(f) => {
                if !mic.synthetic && deaf.push(&f) {
                    if cfg!(target_os = "macos") {
                        return Err("the microphone delivers pure silence. If macOS just asked for microphone access, allow it and run `parley doctor` again. Otherwise allow this terminal app under System Settings > Privacy & Security > Microphone, and check the input is not muted".to_string());
                    }
                    return Err(format!("the microphone delivers pure silence. {}", crate::os::mic_permission_hint()));
                }
                if let Ev::End(pcm) = vad.push(&f) {
                    return Ok(pcm);
                }
            }
            Got::Closed => return Err("the input ended".to_string()),
            Got::Timeout => {}
        }
    }
}

struct Report(u32);

impl Report {
    fn line(&mut self, ok: Option<bool>, what: &str, detail: &str) {
        let mark = match ok {
            Some(true) => "ok  ",
            Some(false) => {
                self.0 += 1;
                "FAIL"
            }
            None => "note",
        };
        out!("  {mark}  {what:<11} {detail}");
        let _ = std::io::stdout().flush();
    }

    /// Worth acting on, but not a failure: the chain still works.
    fn warn(&self, what: &str, detail: &str) {
        out!("  WARN  {what:<11} {detail}");
    }

    /// The lines of checkup.rs, each as what it is.
    fn all(&mut self, lines: impl IntoIterator<Item = checkup::Line>) {
        for l in lines {
            match l.mark {
                checkup::Mark::Ok => self.line(Some(true), l.what, &l.detail),
                checkup::Mark::Fail => self.line(Some(false), l.what, &l.detail),
                checkup::Mark::Note => self.line(None, l.what, &l.detail),
                checkup::Mark::Warn => self.warn(l.what, &l.detail),
            }
        }
    }
}

/// The speaker, with a chime (and the working pulse) to hear on it.
fn speaker(cfg: &Cfg, r: &mut Report, pulse: bool) -> Option<Speaker> {
    match Speaker::open(cfg) {
        Ok(mut s) => {
            r.line(
                Some(true),
                "speaker",
                &format!(
                    "{} at {} Hz{}. You should hear a chime now{}.",
                    s.name,
                    s.rate,
                    if s.headphones { ", headphones: you can talk over the voice" } else { "" },
                    if pulse { ", then the quiet pulse that means Claude is still working" } else { "" }
                ),
            );
            if !s.headphones && !audio::output_kind_known() && cfg.get("headphones") == "auto" && !s.name.starts_with("file ") {
                r.line(None, "speaker", &format!("{}: {}", s.name, audio::UNKNOWN_OUTPUT));
            }
            s.chime(Chime::Ready);
            if pulse {
                s.push(&vec![0.0; s.rate as usize / 2]); // half a second apart, so they are heard as two things
                s.chime(Chime::Pulse);
            }
            Some(s)
        }
        Err(e) => {
            r.line(Some(false), "speaker", &e);
            None
        }
    }
}

/// Each voice says a line on the speaker.
fn speak_each(cfg: &Cfg, r: &mut Report, spk: &mut Option<Speaker>, has_key: bool) {
    let mut voices = 0;
    for engine in cfg.list("tts") {
        match engines::speak_with(cfg, &engine, spk, "Parley sound check.", cfg.fixed_lang(), &mut crate::stopping) {
            Ok(_) => {
                voices += 1;
                r.line(Some(true), "voice", &format!("{engine} spoke"));
            }
            Err(e) if engine == "elevenlabs" && !has_key => r.line(None, "voice", &format!("{engine} skipped: {e}")),
            // No local voice installed (Linux without espeak-ng) while another voice works: a note.
            Err(e) if engine == "say" && voices > 0 && crate::os::local_voice(cfg.get("say_cmd")).is_err() => {
                r.line(None, "voice", &format!("{engine} (offline fallback) unavailable: {e}"))
            }
            Err(e) => r.line(Some(false), "voice", &format!("{engine}: {e}")),
        }
    }
    if voices == 0 {
        r.line(Some(false), "voice", "nothing could speak, so replies would be silent");
    }
}

/// The microphone hears a sentence, and each recogniser transcribes it.
fn hearing(cfg: &Cfg, r: &mut Report, has_key: bool) {
    match Mic::open(cfg) {
        Ok(mic) => {
            r.line(Some(true), "microphone", &mic.plan.story());
            if let Some(warning) = call_quality_warning(&mic.plan) {
                r.warn("microphone", warning);
            }
            let wanted = cfg.get("input_device");
            if !matches!(wanted, "" | "auto") && !matches!(mic.plan.why, Why::Configured | Why::File) {
                r.warn("microphone", &format!("input_device = {wanted} matches no microphone, so the choice was automatic"));
            }
            out!("\n        Say a full sentence now, then pause.\n");
            match capture(cfg, &mic, Duration::from_secs(12)) {
                Ok(pcm) => {
                    r.line(Some(true), "heard you", &format!("{} ms of speech", pcm.len() / 16));
                    drop(mic);
                    let mut recognisers = 0;
                    for engine in cfg.list("stt") {
                        let began = Instant::now();
                        match engines::transcribe_with(cfg, &engine, &pcm) {
                            Ok((text, lang)) => {
                                recognisers += 1;
                                r.line(
                                    Some(true),
                                    "recognise",
                                    &format!("{engine}: \"{text}\" ({}, {} ms)", lang.unwrap_or("language unknown"), began.elapsed().as_millis()),
                                );
                            }
                            Err(e) if engine == "elevenlabs" && !has_key => r.line(None, "recognise", &format!("{engine} skipped: {e}")),
                            Err(e) if engine == "whisper" && has_key => r.line(None, "recognise", &format!("{engine} (offline fallback) unavailable: {e}")),
                            Err(e) => r.line(Some(false), "recognise", &format!("{engine}: {e}")),
                        }
                    }
                    if recognisers == 0 {
                        r.line(Some(false), "recognise", "nothing could transcribe, so parley could not hear you");
                    }
                }
                Err(e) => r.line(Some(false), "heard you", &e),
            }
        }
        Err(e) if e.contains("permission") => r.line(Some(false), "microphone", &format!("{e}. {}", crate::os::mic_permission_hint())),
        Err(e) => r.line(Some(false), "microphone", &e),
    }
}

/// Walk the whole chain once, out loud: the system, speaker, each voice, microphone, each
/// recogniser, Claude Code and its hooks. `--report [file]` writes the quiet part of it to a
/// file for an issue instead, with no sound and no microphone (checkup.rs).
pub fn doctor(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--report") => return checkup::report(args.get(1).map(String::as_str)),
        Some(other) => {
            err!("usage: parley doctor [--report [file]]   (not {other})");
            return 1;
        }
        None => {}
    }
    let cfg = Cfg::load();
    let mut r = Report(0);
    out!("parley {} doctor\n", env!("CARGO_PKG_VERSION"));
    r.all(checkup::system());

    let path = config_path();
    r.line(
        None,
        "config",
        &if path.is_file() { path.display().to_string() } else { format!("{} not found: using defaults (run `parley setup`)", path.display()) },
    );
    if !cfg.unknown().is_empty() {
        r.line(Some(false), "config", &format!("unknown setting(s): {}", cfg.unknown().join(", ")));
    }
    let has_key = !cfg.key().is_empty();
    r.line(None, "api key", if has_key { "ElevenLabs key found" } else { "no ElevenLabs key: the built-in voice and local Whisper will be used" });
    let pulse = cfg.on("heartbeat") && cfg.on("chimes");
    // Windows: a privacy switch that makes every microphone deliver silence, with no error.
    // Not asked when a recording stands in for the microphone.
    if let Some(denied) = crate::os::mic_denied().filter(|_| std::env::var_os("PARLEY_MIC_FILE").is_none()) {
        r.line(Some(false), "microphone", &denied);
    }
    r.all(checkup::devices());

    let mut spk = speaker(&cfg, &mut r, pulse);
    speak_each(&cfg, &mut r, &mut spk, has_key);
    r.all(checkup::programs(&cfg));

    hearing(&cfg, &mut r, has_key);

    if let Some(local) = cfg.list("tts").iter().any(|e| e == "say").then(|| crate::os::local_voice(cfg.get("say_cmd")).ok()).flatten() {
        let all = engines::say_voices(&cfg);
        let pick =
            |l: &&str| format!("{l}: {}", cfg.say_voice(Some(l)).map(str::to_string).or_else(|| local.pick(all, l)).unwrap_or_else(|| "none".to_string()));
        let what = if local.name() == "say" { "say voices".to_string() } else { format!("{} (say)", local.name()) };
        r.line(None, &what, &LANGS.iter().map(pick).collect::<Vec<_>>().join(" | "));
        if let Some(hint) = local.hint().filter(|_| LANGS.iter().any(|l| local.pick(all, l).is_none()) && !all.is_empty()) {
            r.line(None, "say voices", hint);
        }
    }
    if cfg.fast_key().is_empty() {
        r.line(None, "live lines", "no Anthropic key, and none is needed: Claude says what it is doing in its own lines.");
    } else {
        match live::check(&cfg) {
            Ok((line, took)) => r.line(Some(true), "live lines", &format!("{} wrote \"{line}\" in {} ms", cfg.get("fast_model"), took.as_millis())),
            Err(e) => r.line(Some(false), "live lines", &format!("{}: {e}", cfg.get("fast_model"))),
        }
    }
    if crate::lane::wanted(&cfg) {
        match crate::lane::check(&cfg) {
            Ok((word, took)) => {
                r.line(Some(true), "the name", &format!("a headless `claude` sorted a sentence without it as \"{word}\" in {} ms", took.as_millis()))
            }
            Err(e) => r.line(
                None,
                "the name",
                &format!("the second look at a sentence without the name is unavailable ({e}), so the name is needed while Claude works"),
            ),
        }
    }
    let claude = checkup::claude(&cfg);
    r.all(claude.lines);
    r.all(checkup::hooks(claude.folder.as_deref()));
    r.all([checkup::standby(&cfg), checkup::at_login(&cfg), checkup::links()]);

    out!(
        "\n{}",
        if r.0 == 0 {
            "All good. In Claude Code, type /parley and start talking.".to_string()
        } else {
            format!("{} problem(s) above. `parley log` has details.", r.0)
        }
    );
    i32::from(r.0 > 0)
}

/// Read a line without echoing it, so a pasted key never sits on screen.
fn read_secret() -> String {
    crate::os::read_hidden()
}

/// One answer to "paste a key": keep, remove, or store (in the platform's keystore, the
/// macOS Keychain or the desktop keyring on Linux, else the config file). `name` is the
/// config key that holds it; its `_cmd` twin holds the command that reads it back.
fn save_key(answer: &str, name: &str, account: &str) -> std::io::Result<()> {
    let cmd = format!("{name}_cmd");
    match answer {
        "" => Ok(()),
        "none" => cfg::save(&[(name, ""), (&cmd, "")]),
        k if !k.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) => {
            out!("  That does not look like an API key; nothing was changed.");
            Ok(())
        }
        k => match crate::os::keystore().filter(|store| store.store(account, k)) {
            Some(store) => {
                out!("  Stored in {}.", store.name());
                cfg::save(&[(name, ""), (&cmd, &store.read_cmd(account))])
            }
            None => {
                out!("  Stored in the config file, readable only by you.");
                cfg::save(&[(name, k), (&cmd, "")])
            }
        },
    }
}

pub fn setup() -> i32 {
    let ask = |question: &str, secret: bool| {
        let _ = write!(std::io::stdout(), "{question}\n> ");
        let _ = std::io::stdout().flush();
        if secret {
            return read_secret();
        }
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        line.trim().to_string()
    };
    out!("parley setup\n");
    let key = ask("ElevenLabs API key (hidden as you paste). Enter keeps the current setting; `none` removes it.", true);
    let saved = save_key(&key, "api_key", "elevenlabs");
    let key = ask(
        "\nAnthropic API key, optional (hidden as you paste). With it parley says back what it understood the moment you\nstop talking, and says what Claude is doing while it works. Enter keeps the current setting; `none` removes it.",
        true,
    );
    let saved = saved.and_then(|()| save_key(&key, "anthropic_key", "anthropic"));
    let lang = ask("\nLanguage you will speak: auto, en, sv, de, fr or es. Enter keeps the current setting.", false).to_lowercase();
    let saved = saved.and_then(|()| match lang.as_str() {
        "" => Ok(()),
        l if l == "auto" || LANGS.contains(&l) => cfg::save(&[("lang", l)]),
        _ => {
            out!("  Not one of the choices; left unchanged.");
            Ok(())
        }
    });
    match saved {
        Ok(()) => {
            out!("\nSettings are in {}\nNext: run `parley doctor` in the terminal you use for Claude Code.", config_path().display());
            0
        }
        Err(e) => {
            err!("could not write {}: {e}", config_path().display());
            1
        }
    }
}

pub fn voices() -> i32 {
    let cfg = Cfg::load();
    match engines::api_get(&cfg, "/v2/voices?page_size=100") {
        Ok(v) => {
            for voice in v["voices"].as_array().map(Vec::as_slice).unwrap_or_default() {
                let mut langs: Vec<&str> =
                    voice["verified_languages"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(|l| l["language"].as_str()).collect();
                langs.sort_unstable();
                langs.dedup();
                out!(
                    "{:<22} {:<28} {:<12} {}",
                    voice["voice_id"].as_str().unwrap_or("?"),
                    voice["name"].as_str().unwrap_or("?"),
                    voice["category"].as_str().unwrap_or(""),
                    langs.join(",")
                );
            }
            out!("\nUse one by adding `voice = <id>` to {}", config_path().display());
            0
        }
        Err(e) => {
            err!("could not list voices: {e}");
            1
        }
    }
}

pub fn say(text: &str) -> i32 {
    if text.trim().is_empty() {
        err!("usage: parley say TEXT");
        return 1;
    }
    let cfg = Cfg::load();
    match engines::speak(&cfg, &mut None, text, cfg.fixed_lang(), &mut crate::stopping) {
        engines::Spoke::Failed => {
            err!("no engine could speak; `parley log` says why");
            1
        }
        _ => 0,
    }
}

pub fn listen() -> i32 {
    let cfg = Cfg::load();
    let heard = Mic::open(&cfg).and_then(|mic| {
        err!("Listening on {}. Speak, then pause.", mic.plan.name);
        capture(&cfg, &mic, Duration::from_secs(30))
    });
    match heard.and_then(|pcm| engines::transcribe(&cfg, &pcm)) {
        Ok(h) => {
            out!("{}", h.text);
            err!("({} via {})", h.lang.unwrap_or("language unknown"), h.engine);
            0
        }
        Err(e) => {
            err!("{e}");
            1
        }
    }
}

pub fn show_log() -> i32 {
    let text = std::fs::read_to_string(state_dir().join("log")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    out!("{}", lines[lines.len().saturating_sub(60)..].join("\n"));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_strips_own_links_are_followed() {
        let sid = "00893aaf-19fa-41d2-8238-13269b9b3ca0";
        for what in ["mute", "unmute", "mic-off", "mic-on", "off", "wake", "drop", "recap"] {
            assert_eq!(link(&format!("parley://switch/{sid}/{what}")), Some((sid.to_string(), what.to_string())));
        }
        assert_eq!(link(&format!("parley://switch/{sid}/mute?x=1#y")), Some((sid.to_string(), "mute".to_string())), "a query is not part of the path");
        assert_eq!(link(&format!("parley://switch//{sid}//mute/")), Some((sid.to_string(), "mute".to_string())), "empty parts are not parts");
        assert_eq!(link("parley://switch/abc%2Ddef/off"), Some(("abc-def".to_string(), "off".to_string())), "escapes are decoded first");
        for bad in [
            format!("parley://switch/{sid}/rm"),
            format!("parley://switch/{sid}"),
            format!("parley://switch/{sid}/mute/more"),
            format!("parley://other/{sid}/mute"),
            format!("Parley://switch/{sid}/mute"),
            format!("https://switch/{sid}/mute"),
            "parley://switch/../mute".to_string(),
            "parley://switch/a%2Fb/mute".to_string(),
            "parley://switch/a%20b/mute".to_string(),
            "parley://switch/a;b/mute".to_string(),
            "parley://switch/a%zz/mute".to_string(),
            String::new(),
        ] {
            assert_eq!(link(&bad), None, "{bad}");
        }
    }
}
