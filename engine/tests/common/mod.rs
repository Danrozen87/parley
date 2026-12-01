//! What the end-to-end tests share: a scripted ElevenLabs and Anthropic server, and one
//! isolated world per test (its own config, state, stand-in programs and environment).
//! Nothing here can reach a real speaker, the real `say`, `open`, `claude` or Keychain.
//!
//! Every stand-in program is the one small program in `fake/main.rs`, copied into the
//! world's `bin` under the name it stands in for, with a script beside it that says what it
//! does. No shell is involved, so the same tests can run on Windows.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SID: &str = "00893aaf-19fa-41d2-8238-13269b9b3ca0";
pub const VOICE: &str = "JBFqnCBsd6RMkjVDRZzb";

#[derive(Clone, Debug)]
pub struct Req {
    pub path: String,
    pub head: String,
    pub body: Vec<u8>,
    /// When the request had arrived in full.
    pub at: Instant,
}

impl Req {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("JSON body")
    }
    /// The value of one multipart form field.
    pub fn field(&self, name: &str) -> Option<Vec<u8>> {
        let marker = format!("name=\"{name}\"");
        let at = find(&self.body, marker.as_bytes())?;
        let start = at + find(&self.body[at..], b"\r\n\r\n")? + 4;
        let end = start + find(&self.body[start..], b"\r\n--")?;
        Some(self.body[start..end].to_vec())
    }
}

pub fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// One scripted answer from the fast model: status, body, and how long it takes to come.
pub type Line = (u16, String, Duration);

/// A scripted ElevenLabs and Anthropic API: each endpoint answers from its list, repeating
/// the last entry. Every connection has its own thread, so a slow answer holds nothing up.
pub struct Mock {
    pub port: u16,
    pub seen: Arc<Mutex<Vec<Req>>>,
    pub lines: Arc<Mutex<Vec<Line>>>,
    pub tts_delay: Arc<Mutex<Duration>>,
    /// A pause between each 16 KB of a voice's sound, so that it arrives as a stream does.
    pub tts_pace: Arc<Mutex<Duration>>,
    /// The live recogniser: how likely it says the words so far are a finished sentence.
    pub live_p: Arc<Mutex<f64>>,
    /// The sound each live session was sent, in milliseconds.
    pub live_ms: Arc<Mutex<Vec<usize>>>,
    /// How long an uploaded utterance takes to come back as words.
    pub stt_delay: Arc<Mutex<Duration>>,
}

/// The fast model writing `text` after `ms`.
pub fn line(text: &str, ms: u64) -> Line {
    let body = serde_json::json!({
        "id": "msg_01", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
        "content": [{ "type": "text", "text": text }],
        "stop_reason": "end_turn", "usage": { "input_tokens": 300, "output_tokens": 12 }
    });
    (200, body.to_string(), Duration::from_millis(ms))
}

impl Mock {
    pub fn start(tts: Vec<(u16, Vec<u8>)>, stt: Vec<(u16, &'static str)>) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let lines = Arc::new(Mutex::new(Vec::<Line>::new()));
        let tts_delay = Arc::new(Mutex::new(Duration::ZERO));
        let tts_pace = Arc::new(Mutex::new(Duration::ZERO));
        let (live_p, live_ms) = (Arc::new(Mutex::new(0.9)), Arc::new(Mutex::new(Vec::new())));
        let mock = Mock {
            port,
            seen: seen.clone(),
            lines: lines.clone(),
            tts_delay: tts_delay.clone(),
            tts_pace: tts_pace.clone(),
            live_p: live_p.clone(),
            live_ms: live_ms.clone(),
            stt_delay: Arc::new(Mutex::new(Duration::ZERO)),
        };
        let stt_delay = mock.stt_delay.clone();
        let (tts, stt) = (Arc::new(tts), Arc::new(stt));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let (log, lines, tts_delay, tts, stt) = (seen.clone(), lines.clone(), tts_delay.clone(), tts.clone(), stt.clone());
                let tts_pace = tts_pace.clone();
                let (live_p, live_ms, stt_delay) = (live_p.clone(), live_ms.clone(), stt_delay.clone());
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 65536];
                    let (mut head_end, mut need) = (None, 0usize);
                    loop {
                        let n = s.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if head_end.is_none() {
                            if let Some(i) = find(&buf, b"\r\n\r\n") {
                                head_end = Some(i + 4);
                                let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                                need = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                            }
                        }
                        if head_end.is_some_and(|h| buf.len() >= h + need) {
                            break;
                        }
                    }
                    let Some(h) = head_end else { return };
                    let head = String::from_utf8_lossy(&buf[..h]).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    if path.contains("/speech-to-text/realtime") {
                        let nth = {
                            let mut seen = log.lock().unwrap();
                            let nth = seen.iter().filter(|r: &&Req| r.path.contains("/speech-to-text")).count();
                            seen.push(Req { path: path.clone(), head: head.clone(), body: Vec::new(), at: Instant::now() });
                            nth
                        };
                        let (code, body) = stt.get(nth).or(stt.last()).cloned().unwrap_or((500, ""));
                        return live(s, &head, code, body, &live_p, &live_ms);
                    }
                    let req = Req { path: path.clone(), head, body: buf[h..].to_vec(), at: Instant::now() };
                    // Counted and recorded under one lock, so parallel requests each get their own answer.
                    let mut seen = log.lock().unwrap();
                    let nth = |kind: &str| seen.iter().filter(|r: &&Req| r.path.contains(kind)).count();
                    let (mut wait, mut pace) = (Duration::ZERO, Duration::ZERO);
                    let (code, body): (u16, Vec<u8>) = if path.contains("/text-to-speech/") {
                        wait = *tts_delay.lock().unwrap();
                        pace = *tts_pace.lock().unwrap();
                        tts.get(nth("/text-to-speech/")).or(tts.last()).cloned().unwrap_or((500, vec![]))
                    } else if path.contains("/v1/messages") {
                        let lines = lines.lock().unwrap();
                        let (c, b, d) = lines.get(nth("/v1/messages")).or(lines.last()).cloned().unwrap_or((
                            404,
                            r#"{"type":"error","error":{"type":"not_found_error","message":"no script"}}"#.to_string(),
                            Duration::ZERO,
                        ));
                        wait = d;
                        (c, b.into_bytes())
                    } else if path.contains("/speech-to-text") {
                        let (c, b) = stt.get(nth("/speech-to-text")).or(stt.last()).cloned().unwrap_or((500, ""));
                        wait = *stt_delay.lock().unwrap();
                        (c, b.as_bytes().to_vec())
                    } else if path.contains("/v2/voices") {
                        (200, br#"{"voices":[{"voice_id":"abc123","name":"Test Voice","category":"premade","verified_languages":[{"language":"sv"},{"language":"en"}]}]}"#.to_vec())
                    } else {
                        (404, br#"{"detail":"Not Found"}"#.to_vec())
                    };
                    seen.push(req);
                    drop(seen);
                    std::thread::sleep(wait);
                    let _ = write!(s, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    for piece in body.chunks(if pace.is_zero() { usize::MAX } else { 16 * 1024 }) {
                        if s.write_all(piece).is_err() {
                            break;
                        }
                        std::thread::sleep(pace);
                    }
                });
            }
        });
        mock
    }

    /// What the fast model answers, in order.
    pub fn script(&self, lines: Vec<Line>) {
        *self.lines.lock().unwrap() = lines;
    }
    /// Requests to the fast model so far.
    pub fn asked(&self) -> Vec<Req> {
        self.calls("/v1/messages")
    }
    /// The words handed to the fast model, in order.
    pub fn prompts(&self) -> Vec<String> {
        self.asked().iter().map(|r| r.json()["messages"][0]["content"].as_str().unwrap().to_string()).collect()
    }

    pub fn calls(&self, kind: &str) -> Vec<Req> {
        self.seen.lock().unwrap().iter().filter(|r| r.path.contains(kind)).cloned().collect()
    }
    pub fn tts(&self) -> Vec<Req> {
        self.calls("/text-to-speech/")
    }
    pub fn stt(&self) -> Vec<Req> {
        self.calls("/speech-to-text")
    }
    /// What parley asked ElevenLabs to say, in order.
    pub fn spoken(&self) -> Vec<String> {
        self.tts().iter().map(|r| r.json()["text"].as_str().unwrap().to_string()).collect()
    }
}

/// The live recogniser: after the handshake it says the scripted words back as "the words
/// so far" for every piece of sound, with `live_p` as their chance of being complete, and
/// as the final words when asked to commit. A scripted failure is an error message.
fn live(mut s: std::net::TcpStream, head: &str, code: u16, body: &str, p: &Mutex<f64>, heard: &Mutex<Vec<usize>>) {
    let key = head
        .lines()
        .find_map(|l| l.to_lowercase().starts_with("sec-websocket-key:").then(|| l.split_once(':').unwrap().1.trim().to_string()))
        .unwrap_or_default();
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let _ = write!(s, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
    let mut ws = tungstenite::WebSocket::from_raw_socket(s, tungstenite::protocol::Role::Server, None);
    let script: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let _ = ws.send(tungstenite::Message::Text(r#"{"message_type":"session_started","session_id":"s","config":{}}"#.into()));
    if code != 200 {
        let _ = ws.send(tungstenite::Message::Text(r#"{"message_type":"quota_exceeded","error":"scripted failure"}"#.into()));
        let _ = ws.close(None);
        return linger(ws);
    }
    let slot = {
        let mut all = heard.lock().unwrap();
        all.push(0);
        all.len() - 1
    };
    let mut early_sent = false;
    while let Ok(m) = ws.read() {
        let tungstenite::Message::Text(m) = m else { continue };
        let v: serde_json::Value = serde_json::from_str(&m).unwrap();
        assert_eq!((v["message_type"].as_str(), v["sample_rate"].as_u64()), (Some("input_audio_chunk"), Some(16_000)));
        let b64 = v["audio_base_64"].as_str().unwrap();
        heard.lock().unwrap()[slot] += b64.len() * 3 / 4 / 32;
        // The real service closes a segment by itself after half a minute of unbroken
        // speech: scripted as `early`, sent once, after the first piece of sound.
        // `early_plain`: the service closes it as the words alone, without their twin that
        // carries the language. `final: none`: a commit after that is not answered at all.
        if script["early"].is_string() && !early_sent && v["commit"] != true {
            early_sent = true;
            let kind = if script["early_plain"] == true { "committed_transcript" } else { "committed_transcript_with_timestamps" };
            let closed = serde_json::json!({ "message_type": kind, "text": script["early"], "language_code": "eng", "words": null });
            let _ = ws.send(tungstenite::Message::Text(closed.to_string().into()));
            if script["text"] == "" {
                continue; // nothing more is said after it: no words so far either
            }
        }
        if v["commit"] == true && script["final"] == "none" {
            continue;
        }
        if v["commit"] != true && script["text"] == "" && early_sent {
            continue;
        }
        // `final_text`: what the answer to the commit says, when it is not the words so far.
        let last = if script["final_text"].is_string() { &script["final_text"] } else { &script["text"] };
        let reply = if v["commit"] == true {
            serde_json::json!({ "message_type": "committed_transcript_with_timestamps", "text": last, "language_code": script["language_code"], "words": null })
        } else {
            serde_json::json!({ "message_type": "partial_transcript", "text": script["text"], "turn_probability": *p.lock().unwrap(), "language_code": null })
        };
        if ws.send(tungstenite::Message::Text(reply.to_string().into())).is_err() || v["commit"] == true {
            break;
        }
    }
    linger(ws);
}

/// Read until the client hangs up, as a real server does, before the socket is dropped. A
/// socket closed with sound it has not read yet ends in a reset, and on Windows a reset
/// throws away what the client had not read either: the error message the test sent.
fn linger(mut ws: tungstenite::WebSocket<std::net::TcpStream>) {
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_secs(3)));
    while ws.read().is_ok() {}
}

pub fn pcm(ms: usize) -> (u16, Vec<u8>) {
    (200, vec![0x10; ms * 48]) // 24 kHz, 16-bit
}

pub fn heard(text: &str) -> String {
    format!(r#"{{"language_code":"eng","language_probability":0.99,"text":"{text}","words":[]}}"#)
}

/// Leak a transcript so it can sit in a `&'static str` script.
pub fn h(text: &str) -> (u16, &'static str) {
    (200, Box::leak(heard(text).into_boxed_str()))
}

pub enum Seg {
    Quiet(usize),
    Talk(usize),
}

/// Room noise at -60 dBFS and speech-like bursts at about -25 dBFS, 16 kHz s16le.
pub fn audio(segs: &[Seg]) -> Vec<u8> {
    let (mut seed, mut n, mut out) = (0x2545_F491u32, 0usize, Vec::new());
    for seg in segs {
        let (ms, talk) = match seg {
            Seg::Quiet(ms) => (*ms, false),
            Seg::Talk(ms) => (*ms, true),
        };
        for _ in 0..ms * 16 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((seed >> 8) as f32 / 8_388_608.0 - 1.0) * 0.0017;
            n += 1;
            let t = n as f32 / 16_000.0;
            let voice = if talk { (std::f32::consts::TAU * 220.0 * t).sin() * 0.08 * (0.55 + 0.45 * (std::f32::consts::TAU * 4.0 * t).sin()) } else { 0.0 };
            out.extend((((noise + voice) * 32767.0) as i16).to_le_bytes());
        }
    }
    out
}

pub use Seg::{Quiet, Talk};

/// Replace a file that a running parley reads, as parley itself would want it: whole or
/// not at all. A file rewritten in place can be read empty halfway (a question's file read
/// then looks like no question at all).
pub fn replace_file(path: &Path, text: &str) {
    let part = path.with_extension("part");
    std::fs::write(&part, text).unwrap();
    std::fs::rename(part, path).unwrap();
}

/// A new recording for the standby, which reads `mic.raw` whenever it changes: written
/// beside it and renamed into place, so that it is never read half written.
pub fn feed_mic(w: &World, pcm: &[u8]) {
    let part = w.dir.join("mic.raw.part");
    std::fs::write(&part, pcm).unwrap();
    std::fs::rename(part, w.dir.join("mic.raw")).unwrap();
}

pub fn one_utterance() -> Vec<u8> {
    audio(&[Quiet(400), Talk(1200), Quiet(1500)])
}

pub fn two_utterances() -> Vec<u8> {
    audio(&[Quiet(400), Talk(1000), Quiet(1500), Talk(1000), Quiet(1500)])
}

pub static N: AtomicUsize = AtomicUsize::new(0);

/// One isolated world: its own config, state, fake programs and environment.
pub struct World {
    pub dir: PathBuf,
    pub vars: Vec<(String, String)>,
    pub owner: bool,
    /// Every process this world started, shared with its copies (`with`): ended when the
    /// world is dropped, a failed test's included.
    pub started: Arc<Mutex<Vec<u32>>>,
}

impl World {
    pub fn new(mock: Option<&Mock>, config: &str, mic: &[u8]) -> World {
        let dir = std::env::temp_dir().join(format!("parley-e2e-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["state", "bin"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let base = mock.map_or(String::new(), |m| format!("api_key = test-key-123\napi_base = http://127.0.0.1:{}\n", m.port));
        // The recogniser that follows speech as it is spoken, and the second look at a
        // sentence said without the name, have tests of their own (live.rs, speak.rs).
        std::fs::write(dir.join("config"), format!("stt_live = off\nwake = work\ndetail = high\nend_extra_ms = 0\nstandby = off\n{base}{config}\n")).unwrap();
        std::fs::write(dir.join("mic.raw"), mic).unwrap();
        // A user who has been told once that a record is kept (record.rs): the notice has a
        // test of its own, and is not said again in every other one.
        std::fs::write(dir.join("state/record.told"), "").unwrap();
        // A speaker that played a moment ago, so no lead-in wakes it (audio.rs, `lead_in`):
        // that has a test of its own, and would shift every measurement of the first sound.
        std::fs::write(dir.join("state/output"), format!("file {}", dir.join("speaker.raw").display())).unwrap();
        // A machine without a Keychain, unless a test brings one (`fake_keychain`): the real
        // `security` must never be reached, it talks to the user's own Keychain. The same
        // for the desktop keyring on Linux (`secret-tool`).
        fake_in(&dir, "security", "exit 1");
        fake_in(&dir, "secret-tool", "exit 1");
        // Likewise the real `open` and `lsappinfo`: a test must never put a window on the screen.
        fake_in(&dir, "open", "exit 1");
        fake_in(&dir, "lsappinfo", "exit 1");
        // And the real `osascript`, which opens terminal windows for a work job (work.rs).
        fake_in(&dir, "osascript", "exit 1");
        // And the real `launchctl` and `systemctl`: a test must never register anything to
        // start at login (login.rs).
        fake_in(&dir, "launchctl", "exit 1");
        fake_in(&dir, "systemctl", "exit 1");
        let p = |s: &str| dir.join(s).display().to_string();
        let system: &[&str] = if cfg!(windows) { &["C:\\Windows\\System32"] } else { &["/usr/bin", "/bin"] };
        let path = std::env::join_paths(std::iter::once(dir.join("bin")).chain(system.iter().map(PathBuf::from))).unwrap();
        let vars = vec![
            ("PATH".to_string(), path.to_string_lossy().to_string()),
            ("HOME".to_string(), p("")),
            ("USERPROFILE".to_string(), p("")),
            ("APPDATA".to_string(), p("")),
            ("LOCALAPPDATA".to_string(), p("")),
            ("PARLEY_STATE".to_string(), p("state")),
            ("PARLEY_CONFIG".to_string(), p("config")),
            ("PARLEY_MIC_FILE".to_string(), p("mic.raw")),
            ("PARLEY_SPK_FILE".to_string(), p("speaker.raw")),
            ("PARLEY_FAST".to_string(), "1".to_string()),
            // Only the stand-in `say` of `fake_say` can ever speak: a Mac has a real one in
            // /usr/bin, and a test must never make a sound.
            ("PARLEY_SAY_CMD".to_string(), p("bin/say")),
            // The same for VS Code and for `claude`: only a stand-in a test puts there exists.
            ("PARLEY_VSCODE_CMD".to_string(), p("Fake Code.app/Contents/Resources/app/bin/code")),
            ("PARLEY_CLAUDE_CMD".to_string(), p("bin/claude")),
            // Windows has no keystore program to stand in for: the Credential Manager is an
            // API. It is switched off, so no test can touch the user's own keys; the one test
            // of it uses names of its own (`PARLEY_KEYSTORE`, src/os/mod.rs).
            ("PARLEY_KEYSTORE".to_string(), if cfg!(windows) { "off".to_string() } else { String::new() }),
            ("T".to_string(), p("")),
        ];
        let mut world = World { dir, vars, owner: true, started: Arc::new(Mutex::new(Vec::new())) };
        // Every program is started with only these variables. On Windows a process also
        // needs a few of the system's own to run at all: without `SystemRoot` Winsock does
        // not start (os error 10106), and nothing can reach the network.
        if cfg!(windows) {
            for key in ["SystemRoot", "SystemDrive", "windir", "TEMP", "TMP", "ComSpec", "PATHEXT", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "OS"] {
                if let Some(value) = std::env::var_os(key).filter(|_| !world.vars.iter().any(|(k, _)| k.eq_ignore_ascii_case(key))) {
                    world.vars.push((key.to_string(), value.to_string_lossy().to_string()));
                }
            }
        }
        world
    }

    /// A world that also has an Anthropic key, so the lines of live.rs are on.
    pub fn live(mock: &Mock, config: &str, mic: &[u8]) -> World {
        World::new(Some(mock), &format!("anthropic_key = ant-key-789\nanthropic_base = http://127.0.0.1:{}\n{config}", mock.port), mic)
    }

    /// The same world seen with one variable changed.
    pub fn with(&self, key: &str, value: &str) -> World {
        World { dir: self.dir.clone(), vars: self.vars.clone(), owner: false, started: self.started.clone() }.set(key, value)
    }

    pub fn set(mut self, key: &str, value: &str) -> World {
        self.vars.retain(|(k, _)| k != key);
        self.vars.push((key.to_string(), value.to_string()));
        self
    }

    pub fn unset(mut self, key: &str) -> World {
        self.vars.retain(|(k, _)| k != key);
        self
    }

    pub fn state(&self, name: &str) -> PathBuf {
        let dir = self.vars.iter().find(|(k, _)| k == "PARLEY_STATE").unwrap().1.clone();
        Path::new(&dir).join(name)
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    pub fn turn_on(&self, sid: &str) {
        std::fs::create_dir_all(self.state("")).unwrap();
        std::fs::write(self.state(&format!("{sid}.on")), "/work/proj").unwrap();
    }

    /// Put the stand-in program in this world's `bin` as `name`, doing what `script` says
    /// (the commands are listed at the top of fake/main.rs).
    pub fn fake(&self, name: &str, script: &str) {
        fake_in(&self.dir, name, script);
    }

    /// A `security` that keeps "Keychain" items as files, one per account.
    pub fn fake_keychain(&self) {
        self.fake(
            "security",
            "when -i => keychain $T\nwhen -i => exit 0\nwhen find-generic-password => printfile $T/keychain.{arg:5}\nwhen find-generic-password => exit 0\nwhen delete-generic-password => remove $T/keychain.{arg:5}\nwhen delete-generic-password => exit 0\nexit 1",
        );
    }

    /// A `secret-tool` (Linux) that keeps the keyring's items as files, one per account.
    pub fn fake_secret_tool(&self) {
        self.fake(
            "secret-tool",
            "when store => stdin > $T/secret.{arg:6}\nwhen store => exit 0\nwhen lookup => printfile $T/secret.{arg:5}\nwhen lookup => exit 0\nwhen clear => remove $T/secret.{arg:5}\nwhen clear => exit 0\nexit 1",
        );
    }

    /// A `say` that records what it was asked to speak, and lists a few voices.
    pub fn fake_say(&self) {
        self.fake(
            "say",
            "when -v ? => print Alva (Enhanced)     sv_SE    # Hej
when -v ? => print Samantha            en_US    # Hello
when -v ? => print Anna                de_DE    # Hallo
when -v ? => exit 0
args >> $T/say.args
stdin >> $T/say.txt",
        );
    }

    /// A `whisper-cli` that "hears" Swedish.
    pub fn fake_whisper(&self) {
        self.fake(
            "whisper-cli",
            r#"write $T/whisper.lang {after:-l}
write {after:-of}.json {"result":{"language":"sv"}}
print  [BLANK_AUDIO] hej från whisper"#,
        );
        std::fs::write(self.dir.join("model.bin"), "x").unwrap();
    }

    /// A `claude` that answers a side question after `ms`, the way `claude -p` streams it,
    /// and then takes a second to wind down. It records its arguments, stdin and environment.
    pub fn fake_claude(&self, answer: &str, ms: u64) {
        let result = serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": answer }).to_string();
        self.fake(
            "claude",
            &format!(
                "args >> $T/claude.args
env CLAUDE >> $T/claude.env
stdin > $T/claude.stdin
sleep {}
print {{\"type\":\"system\",\"subtype\":\"init\"}}
print {result}
sleep 1",
                ms as f64 / 1000.0
            ),
        );
    }

    /// A headless `claude` kept warm (lane.rs): its arguments and environment are written
    /// down, and each line it is given is appended to `lane.stdin` and answered with a word.
    /// `cases` are `case TEXT => SECONDS WORD` lines; a line that matches none gets `word`.
    pub fn fake_lane(&self, word: &str, cases: &str) {
        self.fake("claude", &format!("args >> $T/lane.args\nenv CLAUDE >> $T/lane.env\nanswer {word}\n{cases}\nserve $T/lane.stdin"));
    }

    /// A VS Code: an app bundle with a `code` tool, an `open` and an `lsappinfo`, all of
    /// which only write down what they were asked. `in_front` says which app has the screen.
    pub fn fake_code(&self, in_front: bool) -> PathBuf {
        let bin = self.dir.join("Fake Code.app/Contents/Resources/app/bin");
        std::fs::create_dir_all(&bin).unwrap();
        fake_at(&bin.join("code"), "args >> $T/code.args");
        self.fake("open", "args >> $T/open.args");
        self.fake("lsappinfo", "when front => print ASN:0x0-0x1:\nwhen front => exit 0\nprint \"LSBundlePath\"=\"{file:$T/front}\"");
        let app = std::fs::canonicalize(self.dir.join("Fake Code.app")).unwrap();
        let front = if in_front { app.display().to_string() } else { "/Applications/iTerm.app".to_string() };
        std::fs::write(self.dir.join("front"), front).unwrap();
        app
    }

    /// A project directory with a repository in it, as the canonical path parley will see.
    pub fn project(&self, name: &str) -> PathBuf {
        let dir = self.dir.join(name);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    /// A folder as a program started in it reports it. On Windows `canonicalize` (in
    /// `project`) gives the verbatim form, `\\?\D:\...`, but a process started there sees
    /// its folder as `D:\...`; a CI run on Windows showed exactly that for the jobs tests.
    pub fn plain(path: &Path) -> String {
        let shown = path.display().to_string();
        match shown.strip_prefix(r"\\?\") {
            Some(rest) if cfg!(windows) && !rest.starts_with(r"UNC\") => rest.to_string(),
            _ => shown,
        }
    }

    pub fn run_in(&self, dir: &Path, args: &[&str]) -> Out {
        let child = Command::new(env!("CARGO_BIN_EXE_parley"))
            .args(args)
            .current_dir(dir)
            .env_clear()
            .envs(self.vars.iter().cloned())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        finish(child, 30)
    }

    /// The companion of a working turn (`parley ack`), started as a hook starts it: registered
    /// as the session's companion before it reads its brief. `ago` is how long before now
    /// the user's words were heard.
    pub fn companion_for(&self, sid: &str, said: &str, lang: &str, ago: Duration) -> Child {
        let mut child = Command::new(env!("CARGO_BIN_EXE_parley"))
            .arg("ack")
            .env_clear()
            .envs(self.vars.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.track(child.id());
        std::fs::write(self.state(&format!("{sid}.aside")), child.id().to_string()).unwrap();
        std::fs::write(self.state(&format!("{sid}.work")), "").unwrap();
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().saturating_sub(ago).as_millis() as u64;
        let brief = serde_json::json!({ "sid": sid, "at": at, "lang": lang, "said": said });
        child.stdin.take().unwrap().write_all(brief.to_string().as_bytes()).unwrap();
        child
    }

    pub fn spawn(&self, args: &[&str], stdin: &str) -> Child {
        let mut child = Command::new(env!("CARGO_BIN_EXE_parley"))
            .args(args)
            .env_clear()
            .envs(self.vars.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        self.track(child.id());
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        child
    }

    /// A process this world started, to be ended with it.
    pub fn track(&self, pid: u32) {
        self.started.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
    }

    /// End every parley process of this world that is still there: those it started, and
    /// those they started that wrote their id down (the standby, the listener holding the
    /// microphone, the standby started at login, a job). A test that failed half way leaves
    /// none behind.
    pub fn end_processes(&self) {
        let mut pids: Vec<u32> = self.started.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let first = |name: &str| std::fs::read_to_string(self.state(name)).ok().and_then(|s| s.split_whitespace().next().and_then(|p| p.parse::<u32>().ok()));
        pids.extend(["standby", "standby.always", "mic.holder", "bridge.pid"].into_iter().filter_map(first));
        for e in std::fs::read_dir(self.state("")).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.ends_with(".job") {
                let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap_or_default()).unwrap_or_default();
                pids.extend(v["pid"].as_u64().map(|p| p as u32));
            } else if name.ends_with(".aside") {
                pids.extend(first(&name));
            }
        }
        for pid in pids {
            if pid > 0 && alive(pid as i32) && self.ours(pid) {
                kill(pid);
            }
        }
    }

    /// Is this process one of this world's own? Every program a world starts gets its state
    /// directory in its environment, and passes it on to what it starts (the standby, a
    /// floor, a stand-in), so a process id that was taken since by another program, or by
    /// a parallel test's parley, is never this world's. On Windows, where a process's
    /// environment cannot be read from outside, the name is all there is: parley's own.
    pub fn ours(&self, pid: u32) -> bool {
        let mine = format!("PARLEY_STATE={}", self.state("").display().to_string().trim_end_matches(['/', '\\']));
        #[cfg(target_os = "macos")]
        return Command::new("ps")
            .args(["-E", "-p", &pid.to_string(), "-o", "command="])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().any(|w| w == mine));
        #[cfg(all(unix, not(target_os = "macos")))]
        return std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| env.split(|b| *b == 0).any(|v| v == mine.as_bytes()));
        #[cfg(not(unix))]
        {
            let _ = mine;
            Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                .output()
                .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("parley"))
        }
    }

    pub fn run(&self, args: &[&str], stdin: &str) -> Out {
        finish(self.spawn(args, stdin), 30)
    }

    pub fn hook(&self, event: serde_json::Value) -> Out {
        self.run(&["hook"], &event.to_string())
    }

    pub fn stop(&self, reply: &str) -> Out {
        self.hook(serde_json::json!({ "session_id": SID, "hook_event_name": "Stop", "cwd": "/work/proj", "last_assistant_message": reply, "stop_hook_active": false }))
    }

    /// Like `spawn`, but nobody holds the other end of stdout and stderr by the time the
    /// hook runs: what Claude Code does when it stops waiting for a hook.
    pub fn run_unheard(&self, args: &[&str], stdin: &str) -> i32 {
        let mut child = Command::new(env!("CARGO_BIN_EXE_parley"))
            .args(args)
            .env_clear()
            .envs(self.vars.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        self.track(child.id());
        drop((child.stdout.take(), child.stderr.take()));
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        exited_within(&mut child, 10).expect("the hook exits")
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.state("log")).unwrap_or_default()
    }

    /// Bytes that have reached the "speaker" so far (24 kHz, 16-bit).
    pub fn played(&self) -> u64 {
        std::fs::metadata(self.dir.join("speaker.raw")).map(|m| m.len()).unwrap_or(0)
    }

    /// The companion process of a session, if one is alive.
    pub fn companion(&self, sid: &str) -> Option<i32> {
        let pid: i32 = std::fs::read_to_string(self.state(&format!("{sid}.aside"))).ok()?.trim().parse().ok()?;
        alive(pid).then_some(pid)
    }

    /// Session flags of one kind, wherever in this world its state directory is.
    pub fn session_files(&self, suffix: &str) -> Vec<PathBuf> {
        let (mut found, mut dirs) = (Vec::new(), vec![self.dir.clone()]);
        while let Some(dir) = dirs.pop() {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                match e.path() {
                    p if p.is_dir() => dirs.push(p),
                    p if p.to_string_lossy().ends_with(suffix) => found.push(p),
                    _ => {}
                }
            }
        }
        found
    }
}

pub fn fake_in(dir: &Path, name: &str, script: &str) {
    fake_at(&dir.join("bin").join(name), script);
}

/// The stand-in program at `path` (plus `.exe` on Windows), with its script beside it.
/// Linked where the file system allows it, copied where it does not.
pub fn fake_at(path: &Path, script: &str) {
    let exe = PathBuf::from(format!("{}{}", path.display(), std::env::consts::EXE_SUFFIX));
    if !exe.exists() {
        let fake = Path::new(env!("CARGO_BIN_EXE_parley-fake"));
        std::fs::hard_link(fake, &exe).or_else(|_| std::fs::copy(fake, &exe).map(drop)).unwrap();
    }
    std::fs::write(path.with_extension("fake"), format!("{script}\n")).unwrap();
}

/// The stand-in that records a file opened by follow in VS Code while another app is in
/// front: `open -g` on macOS, and VS Code's own `code` elsewhere, where nothing can open a
/// file behind the window in front.
pub const BEHIND: &str = if cfg!(target_os = "macos") { "open.args" } else { "code.args" };

/// Is a process with this id alive?
pub fn alive(pid: i32) -> bool {
    #[cfg(unix)]
    return unsafe { libc::kill(pid, 0) } == 0;
    #[cfg(not(unix))]
    return Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()));
}

/// End a process at once.
pub fn kill(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output();
}

/// Write an empty flag and mark it as written now, as parley does (`os::touch`): on Windows
/// `std::fs::write(path, "")` leaves the time of a file that was already empty where it was.
pub fn touch(path: &Path) -> std::io::Result<()> {
    let f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(path)?;
    f.set_modified(std::time::SystemTime::now())
}

/// A latency ceiling, stretched on a machine the run says is slow: `PARLEY_TEST_SLOW` is a
/// factor (CI sets it for the Windows runners, whose process starts take several times as
/// long as a Mac's). Only ceilings on how long something took go through here; what is
/// said, in which order, and the floors that prove nothing came early are never stretched.
pub fn slow(ceiling: Duration) -> Duration {
    let factor = std::env::var("PARLEY_TEST_SLOW").ok().and_then(|f| f.parse::<f64>().ok()).filter(|f| *f >= 1.0).unwrap_or(1.0);
    ceiling.mul_f64(factor)
}

/// Set a file's modification time to `secs` ago.
pub fn age(path: &Path, secs: u64) {
    let then = std::time::SystemTime::now() - Duration::from_secs(secs);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(then).unwrap();
}

/// A file's permission bits. On Windows a file has none: its privacy is the access control
/// of the user's profile, which parley relies on and does not set (src/os/windows.rs), so
/// there is nothing of parley's to check there. The file must exist, and the Unix answer is
/// given, so these checks pass on Windows without checking anything more.
pub fn mode(path: &Path) -> u32 {
    #[cfg(unix)]
    return std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(path).unwrap().permissions()) & 0o777;
    #[cfg(not(unix))]
    {
        assert!(path.exists(), "{} does not exist", path.display());
        if path.is_dir() {
            0o700
        } else {
            0o600
        }
    }
}

/// The system's own `curl`, for a stand-in that records its arguments and then runs it:
/// `/usr/bin/curl` on macOS and Linux, `curl.exe` in System32 on Windows (it ships with
/// Windows 10 1803 and later).
pub fn real_curl() -> PathBuf {
    let places: &[&str] =
        if cfg!(windows) { &["C:\\Windows\\System32\\curl.exe"] } else { &["/usr/bin/curl", "/bin/curl", "/usr/local/bin/curl", "/opt/homebrew/bin/curl"] };
    places.iter().map(PathBuf::from).find(|p| p.is_file()).unwrap_or_else(|| panic!("no curl in {places:?}"))
}

/// Hold an exclusive lock on a file, as another parley process would.
pub fn hold_lock(path: &Path) -> std::fs::File {
    let f = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).unwrap();
    f.try_lock().expect("the lock is free");
    f
}

impl Drop for World {
    fn drop(&mut self) {
        if !self.owner {
            return;
        }
        // Switch every session off and see the companions out, so no test leaves a process behind.
        self.session_files(".on").iter().for_each(|p| drop(std::fs::remove_file(p)));
        let began = Instant::now();
        while !self.session_files(".aside").is_empty() && began.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let left = !self.session_files(".aside").is_empty();
        // Whatever is still running ends now, a failed test's standby included.
        self.end_processes();
        if !std::thread::panicking() {
            assert!(!left, "a companion process outlived its session");
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub took: Duration,
}

pub fn finish(mut child: Child, secs: u64) -> Out {
    let began = Instant::now();
    let (mut o, mut e) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = o.read_to_string(&mut s);
        s
    });
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = e.read_to_string(&mut s);
        s
    });
    let code = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s.code().unwrap_or(-1);
        }
        if began.elapsed() > Duration::from_secs(secs) {
            let _ = child.kill();
            panic!("parley did not exit within {secs} s");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    Out { code, stdout: out.join().unwrap(), stderr: err.join().unwrap(), took: began.elapsed() }
}

/// Wait until `ready`, for ten seconds at most, stretched on a slow machine (`slow`): how
/// long something may take is a ceiling, and a shared runner under load stalls now and then.
pub fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let began = Instant::now();
    let ceiling = slow(Duration::from_secs(10));
    while !ready() {
        assert!(began.elapsed() < ceiling, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub const REPLY: &str = "I changed `src/auth/login.ts` so the token check is awaited.\n\n```ts\nawait check(token)\n```\n\n🔊 Done. The login bug was a missing await. Shall I run the tests?";
/// The one line of `REPLY` that is read aloud.
pub const SPOKEN_REPLY: &str = "Done. The login bug was a missing await. Shall I run the tests?";

pub fn transcript(w: &World, lines: &[serde_json::Value]) -> String {
    let path = w.dir.join("transcript.jsonl");
    std::fs::write(&path, lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
    path.display().to_string()
}

pub fn now_iso(offset_secs: i64) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + offset_secs;
    let (d, r) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = d + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}.000Z", yoe + era * 400 + i64::from(m <= 2), r / 3600, r % 3600 / 60, r % 60)
}

pub fn said(text: &str, at: &str) -> serde_json::Value {
    serde_json::json!({ "type": "assistant", "timestamp": at, "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] } })
}

pub fn millis(d: Duration) -> u128 {
    d.as_millis()
}

/// Poll every millisecond: for measuring when something happened, not just that it did.
pub fn when(what: &str, mut ready: impl FnMut() -> bool) -> Instant {
    let began = Instant::now();
    let ceiling = slow(Duration::from_secs(10));
    while !ready() {
        assert!(began.elapsed() < ceiling, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
    Instant::now()
}

pub fn exited_within(child: &mut Child, secs: u64) -> Option<i32> {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(secs) {
        if let Some(s) = child.try_wait().unwrap() {
            return Some(s.code().unwrap_or(-1));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    None
}

/// Wait until `ready`, for 25 seconds at most (stretched on a slow machine): for a background
/// job or a standby, which take longer than `wait_for` allows.
pub fn wait_long(what: &str, mut ready: impl FnMut() -> bool) {
    let began = std::time::Instant::now();
    while !ready() {
        assert!(began.elapsed() < slow(Duration::from_secs(25)), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Milliseconds since the epoch, as parley writes its times.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// A world without the check-ins, which would otherwise speak while a test listens.
pub fn quiet_world(mock: &Mock, config: &str, mic: &[u8]) -> World {
    World::new(Some(mock), &format!("heartbeat = off\n{config}"), mic)
}

/// Is the session's `<SID>.<kind>` flag file there?
pub fn flag(w: &World, kind: &str) -> bool {
    w.state(&format!("{SID}.{kind}")).exists()
}

/// What the standby's `whisper-cli` hears next.
pub fn hears(w: &World, words: &str) {
    std::fs::write(w.dir.join("whisper.say"), format!("{words}\n")).unwrap();
}

/// One short utterance, fed to the standby by writing the microphone file anew.
pub fn speak(w: &World, words: &str) {
    hears(w, words);
    feed_mic(w, &audio(&[Quiet(400), Talk(900), Quiet(1500)]));
}

/// The standby, started and holding the microphone.
pub fn start_standby(w: &World) -> Child {
    let child = w.spawn(&["standby"], "{\"why\":\"a test\"}");
    listening(w);
    child
}

pub fn listening(w: &World) {
    wait_for("the standby to listen", || std::fs::read_to_string(w.state("mic.holder")).is_ok_and(|s| s.ends_with(" standby")));
}

/// `parley off` typed in a terminal, which the standby ends with.
pub fn end_all(w: &World, standby: &mut Child) {
    w.run(&["off"], "");
    assert!(exited_within(standby, 5).is_some(), "the standby ends with a typed off for all: {}", w.log());
}
