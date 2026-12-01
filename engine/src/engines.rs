//! Speech-to-text and text-to-speech. Each is a short chain: the first engine that works
//! wins, so a dead network or an exhausted quota degrades to the local engine instead of
//! to silence.
//!
//! HTTP goes through the system `curl`: it is on every Mac, keeps TLS and proxy handling
//! where the OS maintains them, and saves this binary some forty crates. The API key is
//! passed on curl's stdin, never on a command line where `ps` could show it.

use crate::audio::{Resampler, Speaker};
use crate::cfg::{expand, log, state_dir, Cfg};
use crate::{cues, stopping, text};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Find a program even when the host app started with a bare PATH (as GUI apps do): os.rs.
pub use crate::os::which;

/// A scratch file that removes itself.
struct Tmp(PathBuf);

impl Tmp {
    fn new(ext: &str) -> Tmp {
        Tmp(state_dir().join(format!("utt-{}.{ext}", std::process::id())))
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Wait for a child with a deadline, collecting its output. Killed if parley is told to stop.
pub fn collect(child: Child, patience: Duration) -> Result<(bool, Vec<u8>, String), String> {
    collect_as(child, patience, true)
}

/// The same; `stoppable` false lets the child finish within its deadline even when parley
/// is asked to wind down, for what is needed on the way out (a key).
fn collect_as(mut child: Child, patience: Duration, stoppable: bool) -> Result<(bool, Vec<u8>, String), String> {
    fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut v);
            }
            v
        })
    }
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let deadline = Instant::now() + patience;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        let late = Instant::now() > deadline;
        if late || (stoppable && stopping()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if late { format!("timed out after {} ms", patience.as_millis()) } else { "interrupted".to_string() });
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let text = String::from_utf8_lossy(&err.join().unwrap_or_default()).trim().to_string();
    Ok((status.success(), out.join().unwrap_or_default(), text))
}

/// A command that reads a secret (`api_key_cmd`): run to its end within its deadline, never
/// cut short because this process was asked to give up the microphone, and tried twice.
/// A key lookup cut short once made a prompt read aloud fall back to the system voice and
/// speak over Claude's line (2.6.1).
pub fn sh_secret(cmd: &str, secs: u64) -> Result<String, String> {
    let once = || {
        let child = crate::os::shell(cmd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        match collect_as(child, Duration::from_secs(secs), false)? {
            (true, out, _) => Ok(String::from_utf8_lossy(&out).to_string()),
            (false, _, err) => Err(if err.is_empty() { "command failed".to_string() } else { err }),
        }
    };
    once().or_else(|e| {
        log(&format!("a key command failed ({e}); trying once more"));
        once()
    })
}

/// Quote a value for a curl config file. Line breaks cannot occur in a value.
pub fn q(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace(['\n', '\r'], " ")
}

/// `-q` first: a user's ~/.curlrc must never change how these calls behave.
pub fn curl(config: &str, args: &[&str]) -> Result<Child, String> {
    let exe = which("curl").ok_or("curl not found")?;
    let mut child = Command::new(exe)
        .args(["-q", "-sS", "-K", "-"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.as_bytes());
    }
    Ok(child)
}

fn base(cfg: &Cfg) -> &str {
    cfg.get("api_base").trim_end_matches('/')
}

fn api_error(v: &Value, body: &str) -> String {
    let d = &v["detail"];
    let known = d["message"].as_str().or_else(|| d.as_str()).or_else(|| d[0]["msg"].as_str());
    known.map_or_else(|| body.chars().take(160).collect(), str::to_string)
}

/// Split curl's `-w "\n%{http_code}"` output into status and parsed body.
pub fn status_and_body(out: &[u8]) -> (u16, Value, String) {
    let out = String::from_utf8_lossy(out);
    let (body, code) = out.rsplit_once('\n').unwrap_or((&out, ""));
    (code.trim().parse().unwrap_or(0), serde_json::from_str(body).unwrap_or(Value::Null), body.to_string())
}

/// Authenticated GET against the ElevenLabs API (voice list, key check).
pub fn api_get(cfg: &Cfg, path: &str) -> Result<Value, String> {
    if cfg.key().is_empty() {
        return Err("no API key".to_string());
    }
    let config = format!("url = \"{}{}\"\nheader = \"xi-api-key: {}\"\n", q(base(cfg)), q(path), q(&cfg.key()));
    let (ok, out, err) = collect(curl(&config, &["--connect-timeout", "5", "--max-time", "20", "-w", "\n%{http_code}"])?, Duration::from_secs(25))?;
    if !ok {
        return Err(err);
    }
    match status_and_body(&out) {
        (200, v, _) => Ok(v),
        (code, v, body) => Err(format!("HTTP {code}: {}", api_error(&v, &body))),
    }
}

pub struct Heard {
    pub text: String,
    pub lang: Option<&'static str>,
    pub engine: String,
}

pub type Transcript = (String, Option<&'static str>);

/// Did the last transcript name a language that is none of parley's five? Set where a
/// recogniser's answer is read; "no language named" is not that.
static STRANGER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn note_language(code: Option<&str>) {
    let stranger = code.is_some_and(|c| !c.trim().is_empty() && text::lang2(c).is_none());
    STRANGER.store(stranger, std::sync::atomic::Ordering::Relaxed);
}

pub fn stranger() -> bool {
    STRANGER.load(std::sync::atomic::Ordering::Relaxed)
}

/// One engine, no fallback. `doctor` uses this to report on each engine by name.
pub fn transcribe_with(cfg: &Cfg, engine: &str, pcm: &[i16]) -> Result<Transcript, String> {
    match engine {
        // One retry for what a second attempt can fix: network blips, 429, 5xx.
        "elevenlabs" => stt_eleven(cfg, pcm).or_else(|(transient, e)| {
            if !transient || stopping() {
                return Err(e);
            }
            log(&format!("stt elevenlabs: {e}; retrying"));
            std::thread::sleep(Duration::from_millis(400));
            stt_eleven(cfg, pcm).map_err(|(_, e)| e)
        }),
        "whisper" => stt_whisper(cfg, pcm),
        other => Err(format!("unknown engine '{other}'")),
    }
}

/// 16 kHz mono speech to text, with the language it was spoken in when the engine can tell.
pub fn transcribe(cfg: &Cfg, pcm: &[i16]) -> Result<Heard, String> {
    let mut errors = Vec::new();
    for engine in cfg.list("stt") {
        match transcribe_with(cfg, &engine, pcm) {
            Ok((text, lang)) => return Ok(Heard { text, lang, engine }),
            Err(e) => {
                log(&format!("stt {engine} failed: {e}"));
                errors.push(format!("{engine}: {e}"));
            }
        }
    }
    Err(if errors.is_empty() { "no speech-to-text engine configured".to_string() } else { errors.join("; ") })
}

/// ElevenLabs Scribe. The error carries whether a retry could help.
fn stt_eleven(cfg: &Cfg, pcm: &[i16]) -> Result<Transcript, (bool, String)> {
    let key = cfg.key();
    if key.is_empty() {
        return Err((false, "no API key".to_string()));
    }
    let tmp = Tmp::new("pcm");
    let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
    std::fs::write(&tmp.0, bytes).map_err(|e| (false, e.to_string()))?;
    let model = format!("model_id={}", cfg.get("stt_model"));
    // Quoted so a home directory containing ',' or ';' cannot confuse curl's -F syntax.
    let file = format!("file=@\"{}\";type=application/octet-stream", q(&tmp.0.to_string_lossy()));
    let lang = cfg.fixed_lang().map(|l| format!("language_code={l}"));
    // Raw 16 kHz PCM is the format Scribe documents as lowest-latency. "Expect:" removes
    // curl's 100-continue pause on uploads.
    let mut args = vec!["--connect-timeout", "5", "--max-time", "30", "-H", "Expect:", "-w", "\n%{http_code}"];
    args.extend(["-F", &model, "-F", "file_format=pcm_s16le_16", "-F", "tag_audio_events=false", "-F", &file]);
    if let Some(l) = &lang {
        args.extend(["-F", l]);
    }
    if cfg.get("stt_model") != "scribe_v1" {
        args.extend(["-F", "no_verbatim=true"]); // drop "um" and false starts
    }
    let config = format!("url = \"{}/v1/speech-to-text\"\nheader = \"xi-api-key: {}\"\n", q(base(cfg)), q(&key));
    let (ok, out, err) = curl(&config, &args).and_then(|c| collect(c, Duration::from_secs(35))).map_err(|e| (true, e))?;
    if !ok {
        return Err((true, err));
    }
    match status_and_body(&out) {
        (200, v, _) => match v["text"].as_str() {
            Some(t) => {
                note_language(v["language_code"].as_str());
                Ok((t.trim().to_string(), v["language_code"].as_str().and_then(text::lang2)))
            }
            None => Err((false, "response had no text".to_string())),
        },
        (code, v, body) => Err((code == 0 || code == 429 || code >= 500, format!("HTTP {code}: {}", api_error(&v, &body)))),
    }
}

/// whisper.cpp, run once per utterance: nothing stays in memory between turns.
fn stt_whisper(cfg: &Cfg, pcm: &[i16]) -> Result<Transcript, String> {
    let exe = which(cfg.get("whisper_cmd")).ok_or("whisper-cli is not installed")?;
    let model = expand(cfg.get("whisper_model"));
    if !model.is_file() {
        return Err(format!("model not found at {}", model.display()));
    }
    let wav = Tmp::new("wav");
    std::fs::write(&wav.0, wav_bytes(pcm)).map_err(|e| e.to_string())?;
    let report = Tmp(wav.0.with_extension("json"));
    let lang = cfg.fixed_lang().unwrap_or("auto");
    let mut cmd = Command::new(exe);
    cmd.arg("-m").arg(&model).arg("-f").arg(&wav.0).args(["-l", lang, "-nt", "-np", "-oj", "-of"]).arg(wav.0.with_extension(""));
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let (ok, out, err) = collect(child, Duration::from_secs(90))?;
    if !ok {
        return Err(err.lines().last().unwrap_or("whisper-cli failed").to_string());
    }
    let detected = std::fs::read_to_string(&report.0)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["result"]["language"].as_str().and_then(text::lang2));
    Ok((text::strip_tags(&String::from_utf8_lossy(&out)), cfg.fixed_lang().or(detected)))
}

fn wav_bytes(pcm: &[i16]) -> Vec<u8> {
    let data = (pcm.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + pcm.len() * 2);
    v.extend(b"RIFF");
    v.extend((36 + data).to_le_bytes());
    v.extend(b"WAVEfmt ");
    v.extend(16u32.to_le_bytes());
    v.extend(1u16.to_le_bytes()); // PCM
    v.extend(1u16.to_le_bytes()); // mono
    v.extend(16_000u32.to_le_bytes());
    v.extend(32_000u32.to_le_bytes()); // bytes per second
    v.extend(2u16.to_le_bytes());
    v.extend(16u16.to_le_bytes());
    v.extend(b"data");
    v.extend(data.to_le_bytes());
    v.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    v
}

#[derive(Debug, PartialEq)]
pub enum Spoke {
    Done,
    /// `tick` asked for silence part-way through.
    Interrupted,
    /// No engine could speak.
    Failed,
}

/// The shared speaker, opened on first use and reopened if the device went away.
pub fn speaker<'a>(spk: &'a mut Option<Speaker>, cfg: &Cfg) -> Option<&'a mut Speaker> {
    if spk.as_ref().is_some_and(|s| !s.ok()) {
        *spk = None;
    }
    if spk.is_none() {
        match Speaker::open(cfg) {
            Ok(s) => *spk = Some(s),
            Err(e) => log(&e),
        }
    }
    spk.as_mut()
}

/// The ElevenLabs models that take delivery cues (`[calm]`) as direction and do not read
/// them out: v3 and v4, in every variant. Any other model would say the words.
const CUE_MODELS: [&str; 2] = ["eleven_v4", "eleven_v3"];

pub fn cue_model(model: &str) -> bool {
    CUE_MODELS.iter().any(|m| model.trim().starts_with(m))
}

/// Are cues sent to the ElevenLabs voice? `cues = auto` (the default) for the models that
/// read them, `on` for any model, `off` never.
fn cue_mode(cfg: &Cfg) -> bool {
    match cfg.get("cues").trim() {
        "off" => false,
        "on" => true,
        _ => cue_model(cfg.get("tts_model")),
    }
}

/// Will the voice normally heard follow a cue? Then Claude is asked to write them (replies.rs).
pub fn cues_heard(cfg: &Cfg) -> bool {
    cfg.list("tts").first().is_some_and(|e| e == "elevenlabs") && cue_mode(cfg)
}

/// What the ElevenLabs voice is sent for a line: its cues, when they are wanted, and
/// otherwise the line without them, a pause made punctuation.
fn for_eleven(cfg: &Cfg, text: &str) -> String {
    let clean = cues::clean(text);
    if cue_mode(cfg) {
        clean
    } else {
        cues::bare(&clean)
    }
}

/// What a line becomes on its way to the voice that is normally heard (for the record).
pub fn sent(cfg: &Cfg, text: &str) -> String {
    if cues_heard(cfg) {
        cues::clean(text)
    } else {
        cues::bare(&cues::clean(text))
    }
}

/// One engine, no fallback. Ok(false) means `tick` cut it short.
pub fn speak_with(cfg: &Cfg, engine: &str, spk: &mut Option<Speaker>, text: &str, lang: Option<&str>, tick: &mut dyn FnMut() -> bool) -> Result<bool, String> {
    match engine {
        "elevenlabs" => tts_eleven(cfg, spk, text, tick, None),
        "say" => tts_say(cfg, spk, text, lang, tick),
        other => Err(format!("unknown engine '{other}'")),
    }
}

/// Say `text`. `tick` runs every few milliseconds; returning true stops the voice at once.
pub fn speak(cfg: &Cfg, spk: &mut Option<Speaker>, text: &str, lang: Option<&str>, tick: &mut dyn FnMut() -> bool) -> Spoke {
    speak_keeping(cfg, spk, text, lang, tick, &mut None)
}

/// `speak`, with the ElevenLabs voice's raw sound collected in `keep` when it came through whole.
fn speak_keeping(cfg: &Cfg, spk: &mut Option<Speaker>, text: &str, lang: Option<&str>, tick: &mut dyn FnMut() -> bool, keep: &mut Option<Vec<u8>>) -> Spoke {
    if text.trim().is_empty() {
        return Spoke::Done;
    }
    for engine in cfg.list("tts") {
        let said = match engine.as_str() {
            "elevenlabs" => tts_eleven(cfg, spk, text, tick, keep.as_mut()),
            _ => speak_with(cfg, &engine, spk, text, lang, tick),
        };
        match said {
            Ok(true) => return Spoke::Done,
            Ok(false) => return Spoke::Interrupted,
            Err(e) => log(&format!("tts {engine} failed: {e}")),
        }
    }
    Spoke::Failed
}

/// One of parley's own fixed phrases (a notice or a receipt, never anything the user or
/// Claude said). The first time, the ElevenLabs voice says it and the sound is kept; from
/// then on it plays from disk with no network in the way, which is what makes a receipt
/// feel instant. Another voice, model, speed or language is another recording.
pub fn speak_fixed(cfg: &Cfg, spk: &mut Option<Speaker>, text: &str, lang: Option<&str>, tick: &mut dyn FnMut() -> bool) -> Spoke {
    if cfg.list("tts").first().is_none_or(|e| e != "elevenlabs") || cfg.key().is_empty() {
        return speak(cfg, spk, text, lang, tick);
    }
    let path = state_dir().join("voice").join(recording(cfg, text));
    if let Some(done) = std::fs::read(&path).ok().filter(|b| b.len() > 2).and_then(|bytes| play_pcm(cfg, spk, &bytes, tick)) {
        return if done { Spoke::Done } else { Spoke::Interrupted };
    }
    let mut keep = Some(Vec::new());
    let spoke = speak_keeping(cfg, spk, text, lang, tick, &mut keep);
    if let Some(sound) = keep.filter(|k| spoke == Spoke::Done && !k.is_empty()) {
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let stored = path.parent().map(std::fs::create_dir_all).is_some_and(|d| d.is_ok()) && std::fs::write(&tmp, sound).is_ok();
        let _ = if stored { std::fs::rename(&tmp, &path) } else { std::fs::remove_file(&tmp) };
    }
    spoke
}

/// The name of a fixed phrase's recording: what the voice is sent, cue included ("[calm]
/// Okay." is another recording than "Okay."), and how it is said.
fn recording(cfg: &Cfg, text: &str) -> String {
    let sent = for_eleven(cfg, text);
    let identity = [cfg.get("voice"), cfg.get("tts_model"), cfg.get("speed"), cfg.get("lang"), base(cfg), &sent].join("\n");
    format!("{:016x}.pcm", text::fnv(&identity))
}

/// Play 24 kHz 16-bit sound kept from an earlier ElevenLabs reply. None when there is no speaker.
fn play_pcm(cfg: &Cfg, spk: &mut Option<Speaker>, bytes: &[u8], tick: &mut dyn FnMut() -> bool) -> Option<bool> {
    let spk = speaker(spk, cfg)?;
    let mut rs = Resampler::new(24_000, spk.rate);
    let (mut pcm, mut wave) = (Vec::new(), Vec::new());
    spk.lead_in();
    for chunk in bytes.chunks(9600) {
        if tick() {
            spk.clear();
            return Some(false);
        }
        pcm.clear();
        wave.clear();
        pcm.extend(chunk.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0));
        rs.run(&pcm, &mut wave);
        spk.push(&wave);
    }
    Some(spk.finish(tick))
}

/// ElevenLabs streaming TTS: raw 24 kHz PCM, played as it arrives.
/// `keep` receives the raw sound, and is emptied again unless the whole reply arrived.
fn tts_eleven(cfg: &Cfg, spk: &mut Option<Speaker>, text: &str, tick: &mut dyn FnMut() -> bool, mut keep: Option<&mut Vec<u8>>) -> Result<bool, String> {
    let key = cfg.key();
    if key.is_empty() {
        return Err("no API key".to_string());
    }
    let text = for_eleven(cfg, text);
    if text.trim().is_empty() {
        return Ok(true);
    }
    let mut body = json!({ "text": text, "model_id": cfg.get("tts_model") });
    if let Some(l) = cfg.fixed_lang() {
        body["language_code"] = json!(l);
    }
    let speed = cfg.num("speed", 0.7, 1.2);
    if (speed - 1.0).abs() > 0.01 {
        body["voice_settings"] = json!({ "speed": speed });
    }
    let url = format!("{}/v1/text-to-speech/{}/stream?output_format=pcm_24000", base(cfg), cfg.get("voice"));
    let config = format!(
        "url = \"{}\"\nheader = \"xi-api-key: {}\"\nheader = \"Content-Type: application/json\"\ndata-binary = \"{}\"\n",
        q(&url),
        q(&key),
        q(&body.to_string())
    );
    // --fail: an HTTP error must produce no bytes, never an error page played as noise.
    let mut child = curl(&config, &["--connect-timeout", "5", "--max-time", "120", "-N", "--fail"])?;
    let mut pipe = child.stdout.take().ok_or("no pipe")?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let abort = |child: &mut Child, why: &str| {
        let _ = child.kill();
        let _ = child.wait();
        why.to_string()
    };
    // The request is already in flight while the speaker opens.
    let Some(spk) = speaker(spk, cfg) else { return Err(abort(&mut child, "no audio output")) };
    let mut rs = Resampler::new(24_000, spk.rate);
    let (mut carry, mut total, mut pcm, mut wave) = (None::<u8>, 0usize, Vec::new(), Vec::new());
    let started = Instant::now();
    loop {
        if tick() {
            abort(&mut child, "");
            spk.clear();
            return Ok(false);
        }
        match rx.recv_timeout(Duration::from_millis(15)) {
            Ok(chunk) => {
                if total == 0 && chunk.starts_with(b"{") {
                    return Err(abort(&mut child, &format!("not audio: {}", String::from_utf8_lossy(&chunk).chars().take(120).collect::<String>())));
                }
                if total == 0 {
                    spk.lead_in();
                }
                total += chunk.len();
                if let Some(k) = keep.as_deref_mut() {
                    k.extend_from_slice(&chunk);
                }
                let mut bytes: Vec<u8> = carry.take().into_iter().chain(chunk).collect();
                if bytes.len() % 2 == 1 {
                    carry = bytes.pop();
                }
                pcm.clear();
                wave.clear();
                pcm.extend(bytes.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0));
                rs.run(&pcm, &mut wave);
                spk.push(&wave);
                // Stay at most two seconds ahead of the listener so a stop is prompt.
                while spk.queued() > spk.rate as usize * 2 && spk.ok() {
                    if tick() {
                        abort(&mut child, "");
                        spk.clear();
                        return Ok(false);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            Err(RecvTimeoutError::Timeout) if total == 0 && started.elapsed() > Duration::from_secs(10) => {
                return Err(abort(&mut child, "no audio within 10 s"))
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let clean = child.wait().map(|s| s.success()).unwrap_or(false);
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    if total == 0 {
        return Err(if err.trim().is_empty() { "no audio received".to_string() } else { err.trim().to_string() });
    }
    if !clean {
        log(&format!("tts stream ended early: {}", err.trim()));
    }
    let finished = spk.finish(tick);
    if let Some(k) = keep.filter(|_| !clean || !finished) {
        k.clear();
    }
    Ok(finished)
}

/// The local voice: macOS `say`, or `espeak-ng` on Linux (os.rs). Instant, offline, free.
/// Text goes in on stdin, so it can never be read as an option.
fn tts_say(cfg: &Cfg, spk: &mut Option<Speaker>, text: &str, lang: Option<&str>, tick: &mut dyn FnMut() -> bool) -> Result<bool, String> {
    // A local voice would read a cue out: it hears the line without, a pause as a comma.
    let text = &cues::bare(&cues::clean(text));
    if text.trim().is_empty() {
        return Ok(true);
    }
    let local = crate::os::local_voice(cfg.get("say_cmd"))?;
    let voice = cfg.say_voice(lang).map(str::to_string).or_else(|| lang.and_then(|l| local.pick(say_voices(cfg), l)));
    // A voice that writes its sound to memory (Windows' own) is played like any other.
    if let Some(made) = local.synthesize(text, voice.as_deref(), cfg.num("speed", 0.7, 1.2)) {
        let (pcm, rate) = crate::audio::wav(&made?).ok_or_else(|| format!("{} wrote no sound parley can play", local.name()))?;
        let spk = speaker(spk, cfg).ok_or("no audio output")?;
        let mut wave = Vec::new();
        Resampler::new(rate, spk.rate).run(&pcm, &mut wave);
        spk.lead_in();
        for chunk in wave.chunks(spk.rate as usize / 10) {
            if tick() {
                spk.clear();
                return Ok(false);
            }
            spk.push(chunk);
            while spk.queued() > spk.rate as usize && spk.ok() && !tick() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        return Ok(spk.finish(tick));
    }
    let mut cmd = local.command(voice.as_deref(), cfg.num("speed", 0.7, 1.2));
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(true),
            Ok(Some(_)) => {
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = e.read_to_string(&mut err);
                }
                return Err(format!("{} failed: {}", local.name(), err.trim()));
            }
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if tick() {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(false);
        }
        // The local voice plays through a process of its own, whose sound parley cannot
        // measure: the strip's bars show a steady level while it speaks.
        #[cfg(not(test))]
        crate::cfg::meter('o', -22.0);
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// The local voice's installed voices as (name, locale), asked once.
pub fn say_voices(cfg: &Cfg) -> &'static [(String, String)] {
    static VOICES: OnceLock<Vec<(String, String)>> = OnceLock::new();
    VOICES.get_or_init(|| crate::os::local_voice(cfg.get("say_cmd")).map(|v| v.voices()).unwrap_or_default())
}

/// Lines look like `Alva (Enhanced)     sv_SE    # Hej! Jag heter Alva.`
pub fn parse_voices(listing: &str) -> Vec<(String, String)> {
    let line = |l: &str| {
        let (name, locale) = l.split('#').next()?.trim_end().rsplit_once(char::is_whitespace)?;
        (!name.trim().is_empty()).then(|| (name.trim().to_string(), locale.to_string()))
    };
    listing.lines().filter_map(line).collect()
}

/// The best installed voice for a language: Premium, then Enhanced, then a known good
/// standard voice. Novelty voices are never chosen.
pub fn best_voice(voices: &[(String, String)], lang: &str) -> Option<String> {
    const GOOD: [(&str, &[&str]); 5] = [
        ("en", &["Samantha", "Alex", "Daniel", "Karen", "Moira"]),
        ("sv", &["Alva", "Klara", "Oskar"]),
        ("de", &["Anna", "Petra", "Markus", "Viktor"]),
        ("fr", &["Thomas", "Amélie", "Audrey", "Aurélie"]),
        ("es", &["Mónica", "Paulina", "Jorge", "Marisol"]),
    ];
    let good = GOOD.iter().find(|(l, _)| *l == lang).map_or(&[][..], |(_, names)| names);
    let rank = |name: &str| {
        let known = good.iter().position(|g| name.starts_with(g)).map_or(0, |i| 9 - i as u32);
        match () {
            () if name.contains("(Premium)") => 300 + known,
            () if name.contains("(Enhanced)") => 200 + known,
            () if known > 0 && !name.contains('(') => 100 + known,
            () if name.contains(" (") => 50, // the per-region compact voices, e.g. "Eddy (German (Germany))"
            () => 0,
        }
    };
    let speaks = |locale: &str| locale.to_lowercase().strip_prefix(lang).is_some_and(|rest| rest.is_empty() || rest.starts_with(['_', '-']));
    let ranked = voices.iter().filter(|(_, locale)| speaks(locale)).map(|(name, _)| (rank(name), name)).filter(|(r, _)| *r > 0);
    ranked.max_by_key(|(r, _)| *r).map(|(_, name)| name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "\
Albert              en_US    # Hello! My name is Albert.
Alva                sv_SE    # Hej! Jag heter Alva.
Alva (Enhanced)     sv_SE    # Hej! Jag heter Alva.
Anna                de_DE    # Hallo! Ich heiße Anna.
Bad News            en_US    # Hello! My name is Bad News.
Daniel              en_GB    # Hello! My name is Daniel.
Eddy (German (Germany)) de_DE    # Hallo! Ich heiße Eddy.
Eddy (French (France)) fr_FR    # Bonjour ! Je m’appelle Eddy.
Mónica              es_ES    # ¡Hola! Me llamo Mónica.
Samantha            en_US    # Hello! My name is Samantha.
Zoe (Premium)       en_US    # Hello! My name is Zoe.
Kyoko               ja_JP    # こんにちは! 私の名前はKyokoです。
";

    #[test]
    fn picks_the_best_installed_voice_per_language() {
        let v = parse_voices(LISTING);
        assert_eq!(v.len(), 12);
        assert_eq!(v[1], ("Alva".to_string(), "sv_SE".to_string()));
        assert_eq!(v[6].0, "Eddy (German (Germany))");
        assert_eq!(best_voice(&v, "en").as_deref(), Some("Zoe (Premium)"));
        assert_eq!(best_voice(&v, "sv").as_deref(), Some("Alva (Enhanced)"));
        assert_eq!(best_voice(&v, "de").as_deref(), Some("Anna"), "a known standard voice beats a compact one");
        assert_eq!(best_voice(&v, "fr").as_deref(), Some("Eddy (French (France))"));
        assert_eq!(best_voice(&v, "es").as_deref(), Some("Mónica"));
        let novelty_only = parse_voices("Albert en_US # x\nBad News en_US # y\n");
        assert_eq!(best_voice(&novelty_only, "en"), None, "never a novelty voice");
        assert_eq!(best_voice(&parse_voices("Ava en-US # hyphen locales too\n"), "en"), None);
        assert_eq!(best_voice(&parse_voices("Samantha en-US # hyphen locales too\n"), "en").as_deref(), Some("Samantha"));
        assert!(parse_voices("").is_empty() && parse_voices("garbage").is_empty());
    }

    #[test]
    fn only_the_models_that_read_cues_are_sent_them() {
        for yes in ["eleven_v4_turbo", "eleven_v4", "eleven_v3", "eleven_v3_alpha", " eleven_v4_flash "] {
            assert!(cue_model(yes), "{yes}");
        }
        for no in ["eleven_flash_v2_5", "eleven_turbo_v2_5", "eleven_multilingual_v2", "", "v4"] {
            assert!(!cue_model(no), "{no}");
        }
    }

    #[test]
    fn a_cued_phrase_is_another_recording_than_the_plain_one() {
        let v4 = Cfg::of("tts_model = eleven_v4_turbo");
        assert_ne!(recording(&v4, "[calm] Okay."), recording(&v4, "Okay."));
        assert_eq!(
            recording(&v4, "Okay."),
            format!("{:016x}.pcm", text::fnv(&["JBFqnCBsd6RMkjVDRZzb", "eleven_v4_turbo", "1.0", "auto", "https://api.elevenlabs.io", "Okay."].join("\n"))),
            "a plain phrase keeps the recording it had"
        );
        assert_eq!(recording(&v4, "[Calm]  Okay."), recording(&v4, "[calm] Okay."), "however the cue was written");
        let off = Cfg::of("tts_model = eleven_v4_turbo\ncues = off");
        assert_eq!(recording(&off, "[calm] Okay."), recording(&off, "Okay."), "with cues off it is the plain phrase");
        let flash = Cfg::of("tts_model = eleven_flash_v2_5");
        assert_eq!(recording(&flash, "[calm] Okay."), recording(&flash, "Okay."));
        assert_eq!(for_eleven(&flash, "Done [brief pause] next."), "Done, next.");
        assert_eq!(for_eleven(&Cfg::of("tts_model = eleven_flash_v2_5\ncues = on"), "[calm] Okay."), "[calm] Okay.");
        assert!(cues_heard(&v4) && !cues_heard(&Cfg::of("tts = say")) && !cues_heard(&off) && !cues_heard(&flash));
    }

    #[test]
    fn curl_config_values_cannot_break_out() {
        assert_eq!(q(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(q("line1\nheader = \"x: y\""), "line1 header = \\\"x: y\\\"");
        let json = json!({ "text": "Säg \"hej\"\noch \\ tack" }).to_string();
        assert!(!q(&json).contains('\n'), "a JSON body is always a single config line");
    }

    #[test]
    fn wav_header_is_valid() {
        let w = wav_bytes(&[0, 1, -1, 32767]);
        assert_eq!(w.len(), 52);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes([w[4], w[5], w[6], w[7]]), 44);
        assert_eq!(u32::from_le_bytes([w[24], w[25], w[26], w[27]]), 16_000);
        assert_eq!(u32::from_le_bytes([w[40], w[41], w[42], w[43]]), 8);
        assert_eq!(&w[50..52], &32767i16.to_le_bytes());
    }

    #[test]
    fn api_errors_are_readable() {
        let v = json!({ "detail": { "status": "quota_exceeded", "message": "You have 0 credits." } });
        assert_eq!(api_error(&v, ""), "You have 0 credits.");
        assert_eq!(api_error(&json!({ "detail": "Not Found" }), ""), "Not Found");
        assert_eq!(api_error(&json!({ "detail": [{ "msg": "field required" }] }), ""), "field required");
        assert_eq!(api_error(&Value::Null, "<html>bad gateway</html>"), "<html>bad gateway</html>");
        assert_eq!(status_and_body(b"{\"text\":\"hi\"}\n200").0, 200);
        assert_eq!(status_and_body(b"garbage").0, 0);
    }
}
