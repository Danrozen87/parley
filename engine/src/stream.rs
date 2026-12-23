//! Transcription while the user is still speaking, and a turn that ends when the sentence
//! does instead of after a fixed pause.
//!
//! The moment speech begins, its sound is streamed to ElevenLabs' live recogniser, which
//! answers with the words so far and how likely it is that the speaker has finished
//! (docs/spike-2.0.md). A complete sentence followed by a short pause ends the turn at
//! once, with its words already in hand; an unfinished one ("I think we should, um") is
//! given longer than the fixed pause would give it. Measured, the words are ready about
//! 0.55 s after the last one was spoken, against 1.4 s for pause-then-transcribe.
//!
//! Everything here is an improvement on the fixed pause and never a requirement: with no
//! connection, a slow answer or an empty one, the utterance ends after `end_silence_ms`
//! and is transcribed in one piece, exactly as without this file.

use crate::cfg::{log, Cfg};
use crate::engines::{self, Heard};
use crate::text;
use crate::vad::{Ev, Vad};
use serde_json::{json, Value};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::Message;

/// The longest a pause may last when the words so far are plainly unfinished, before the
/// extra silence the turn detector adds to it (`end_extra_ms`).
const PATIENCE_MS: u32 = 2000;
/// How long the final words may take after the turn was ended.
const COMMIT_WAIT: Duration = Duration::from_millis(900);

/// Has the speaker finished? `p` is the recogniser's own estimate for the words so far,
/// `quiet_ms` how long they have been silent, `end_ms` the fixed pause and `extra_ms` the
/// extra silence (`end_extra_ms`) that every rule waits out, the fixed pause among them:
/// `end_ms` is the pause as the turn detector reports it, with the extra already in it.
pub fn finished(p: f32, quiet_ms: u32, end_ms: u32, extra_ms: u32) -> bool {
    (p >= 0.6 && quiet_ms >= 300 + extra_ms) || (p >= 0.4 && quiet_ms >= 550 + extra_ms) || (p >= 0.1 && quiet_ms >= end_ms)
}

enum Cmd {
    Audio(Vec<i16>),
    Commit,
}

#[derive(Default)]
struct State {
    /// The words so far, and how likely it is that they are all of them.
    partial: String,
    p: f32,
    /// The final words and their language, once committed.
    done: Option<(String, Option<String>)>,
    /// Words the service closed by itself before the final commit, and their language. They
    /// are the utterance's words when the final commit brings nothing more.
    kept: String,
    kept_lang: Option<String>,
    failed: bool,
}

/// One utterance on its way to the live recogniser, on a thread of its own.
struct Live {
    tx: Sender<Cmd>,
    state: Arc<Mutex<State>>,
}

fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// `https://host` to the live recogniser's address on it.
fn address(cfg: &Cfg) -> String {
    let base = cfg.get("api_base").trim_end_matches('/');
    let ws = base.strip_prefix("https://").map(|h| format!("wss://{h}")).or_else(|| base.strip_prefix("http://").map(|h| format!("ws://{h}")));
    let mut url = format!(
        "{}/v1/speech-to-text/realtime?model_id={}&audio_format=pcm_16000&commit_strategy=manual&include_language_detection=true",
        ws.unwrap_or_else(|| base.to_string()),
        cfg.get("stt_live_model")
    );
    if let Some(lang) = cfg.fixed_lang() {
        url += &format!("&language_code={lang}");
    }
    url
}

fn chunk(pcm: &[i16], commit: bool) -> Message {
    let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
    Message::Text(json!({ "message_type": "input_audio_chunk", "audio_base_64": b64(&bytes), "commit": commit, "sample_rate": 16_000 }).to_string().into())
}

/// The thread's whole life: connect, pass sound on, keep the newest words, end.
fn session(url: String, key: String, rx: Receiver<Cmd>, state: &Mutex<State>) -> Result<(), String> {
    let mut request = url.as_str().into_client_request().map_err(|e| e.to_string())?;
    request.headers_mut().insert("xi-api-key", key.parse().map_err(|_| "the key cannot be sent as a header")?);
    let uri = request.uri().clone();
    let host = uri.host().ok_or("no host")?.to_string();
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("wss") { 443 } else { 80 });
    let addr = (host.as_str(), port).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("the host has no address")?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| e.to_string())?;
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(4)));
    let (mut ws, _) = tungstenite::client_tls(request, tcp).map_err(|e| e.to_string())?;
    // From here on, reading must never hold up the sound that is waiting to be sent.
    let poll = Some(Duration::from_millis(10));
    match ws.get_mut() {
        MaybeTlsStream::Plain(s) => drop(s.set_read_timeout(poll)),
        MaybeTlsStream::NativeTls(s) => drop(s.get_mut().set_read_timeout(poll)),
        _ => {}
    }
    let (mut last_cmd, mut committed) = (Instant::now(), None::<Instant>);
    // The recogniser closes a segment by itself after about half a minute of unbroken
    // speech, and at times in a pause, and starts the next. What it closed is kept, and the
    // utterance goes on. It says so twice, the words alone and then the words with their
    // language; either may come alone, and the same words are kept once.
    let mut before = String::new();
    let mut closed = String::new();
    loop {
        loop {
            match rx.try_recv() {
                Ok(Cmd::Audio(pcm)) => ws.send(chunk(&pcm, false)).map_err(|e| e.to_string())?,
                Ok(Cmd::Commit) => {
                    ws.send(chunk(&[], true)).map_err(|e| e.to_string())?;
                    committed = Some(Instant::now());
                }
                Err(TryRecvError::Empty) => break,
                // The listener has moved on: this utterance was a cough, or its words came another way.
                Err(TryRecvError::Disconnected) => {
                    let _ = ws.close(None);
                    return Ok(());
                }
            }
            last_cmd = Instant::now();
        }
        if last_cmd.elapsed() > Duration::from_secs(5) || committed.is_some_and(|at| at.elapsed() > COMMIT_WAIT * 2) {
            let _ = ws.close(None);
            return Err("no final words came".into());
        }
        let text = match ws.read() {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(_)) => return Err("the recogniser closed the connection".into()),
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(e) => return Err(e.to_string()),
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        let said = v["text"].as_str().unwrap_or("").to_string();
        match v["message_type"].as_str().unwrap_or("") {
            "session_started" => {}
            "partial_transcript" => {
                let mut s = state.lock().unwrap();
                (s.partial, s.p) = (format!("{before}{said}"), v["turn_probability"].as_f64().unwrap_or(0.0) as f32);
            }
            "committed_transcript" | "committed_transcript_with_timestamps" if committed.is_none() => {
                let lang = v["language_code"].as_str().map(str::to_string);
                let mut s = state.lock().unwrap();
                if std::mem::take(&mut closed) != said.trim() && !said.trim().is_empty() {
                    before = format!("{before}{} ", said.trim());
                    if v["message_type"] == "committed_transcript" {
                        closed = said.trim().to_string(); // its twin with the language may follow
                    }
                }
                (s.partial, s.p, s.kept) = (before.clone(), 0.0, before.clone());
                s.kept_lang = lang.or(s.kept_lang.take());
            }
            // The words alone come first; the same words with their language follow at once.
            "committed_transcript" => {}
            "committed_transcript_with_timestamps" => {
                let said = if closed == said.trim() { before.clone() } else { format!("{before}{said}") };
                state.lock().unwrap().done = Some((said, v["language_code"].as_str().map(str::to_string)));
                let _ = ws.close(None);
                return Ok(());
            }
            other => return Err(format!("the recogniser answered {other}")), // an error; its text may quote what was said
        }
    }
}

impl Live {
    fn start(cfg: &Cfg) -> Live {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(State::default()));
        let (url, key, theirs) = (address(cfg), cfg.key().to_string(), state.clone());
        std::thread::spawn(move || {
            if let Err(e) = session(url, key, rx, &theirs) {
                theirs.lock().unwrap().failed = true;
                log(&format!("live transcription gave up on an utterance: {e}"));
            }
        });
        Live { tx, state }
    }
}

/// What a listener keeps beside its turn detector: the utterance being streamed, if any.
#[derive(Default)]
pub struct Turn {
    live: Option<Live>,
    sent: usize,
    /// The words of the utterance handed on next, when they are known already.
    pub known: Option<Heard>,
}

impl Turn {
    /// Is live transcription on? Asked once before listening starts, it also fetches the key
    /// then rather than at the user's first word.
    pub fn wanted(cfg: &Cfg) -> bool {
        cfg.on("stt_live") && cfg.list("stt").first().is_some_and(|e| e == "elevenlabs") && !cfg.key().is_empty()
    }

    /// Call with what `vad.push` returned, for every frame. Streams the utterance being
    /// heard, and ends it early when its words are complete.
    pub fn follow(&mut self, cfg: &Cfg, vad: &mut Vad, ev: Ev) -> Ev {
        if ev == Ev::Start && Self::wanted(cfg) {
            (self.live, self.sent) = (Some(Live::start(cfg)), 0);
        }
        if !vad.talking() {
            if !matches!(ev, Ev::End(_)) {
                self.live = None; // a click, or the listener put this sound aside
            }
            return ev;
        }
        let Some(live) = &self.live else { return ev };
        let so_far = vad.so_far();
        if so_far.len() >= self.sent + 1600 {
            let _ = live.tx.send(Cmd::Audio(so_far[self.sent..].to_vec()));
            self.sent = so_far.len();
        }
        let (p, words, failed) = {
            let s = live.state.lock().unwrap();
            (s.p, !s.partial.trim().is_empty(), s.failed)
        };
        if failed {
            self.live = None;
            vad.wait_up_to(0);
            return ev;
        }
        if !words {
            return ev; // nothing has come back yet: the fixed pause still rules
        }
        vad.wait_up_to(PATIENCE_MS);
        if finished(p, vad.quiet_ms(), vad.end_ms(), vad.extra_ms()) {
            log(&format!("the words were complete: the turn ended after a pause of {} ms instead of {}", vad.quiet_ms(), vad.end_ms()));
            return vad.end_now();
        }
        ev
    }

    /// The words of a finished utterance: those the live recogniser already has, or the
    /// whole of it transcribed in one piece when it has none.
    pub fn transcribe(&mut self, cfg: &Cfg, pcm: &[i16]) -> Result<Heard, String> {
        if let Some(heard) = self.known.take() {
            return Ok(heard);
        }
        if let Some(live) = self.live.take() {
            if pcm.len() > self.sent {
                let _ = live.tx.send(Cmd::Audio(pcm[self.sent..].to_vec()));
            }
            let _ = live.tx.send(Cmd::Commit);
            let began = Instant::now();
            let heard = |words: String, lang: Option<String>| {
                crate::engines::note_language(lang.as_deref());
                Heard { text: words.trim().to_string(), lang: lang.as_deref().and_then(text::lang2), engine: "elevenlabs live".to_string() }
            };
            loop {
                let (done, failed, kept, kept_lang, more, partial) = {
                    let mut s = live.state.lock().unwrap();
                    // Words since the service last closed a segment by itself.
                    let more = s.partial.trim() != s.kept.trim();
                    (s.done.take(), s.failed, s.kept.clone(), s.kept_lang.clone(), more, s.partial.clone())
                };
                match done {
                    Some((words, lang)) if !words.trim().is_empty() => return Ok(heard(words, lang)),
                    // Measured on a short word in call quality (2.5.1): the words so far are
                    // there, and the final answer to the commit is empty. The words so far
                    // are what the recogniser heard; uploading the utterance again costs 0.7
                    // to 1.4 s and hears no better.
                    Some(_) if !partial.trim().is_empty() => {
                        log("the live recogniser's final answer was empty: its words so far are the utterance");
                        return Ok(heard(partial, kept_lang));
                    }
                    Some(_) => {
                        log("the live recogniser heard no words in the utterance");
                        break; // nothing heard in it: let the batch recogniser have the last word
                    }
                    // The service closed the words by itself in the pause, and nothing was said
                    // after: they are all of it, and an answer to the commit adds nothing.
                    None if !kept.trim().is_empty() && !more => {
                        log("the live recogniser had closed the words by itself in the pause: they are the utterance");
                        return Ok(heard(kept, kept_lang));
                    }
                    None if failed => break,
                    None if began.elapsed() > COMMIT_WAIT => {
                        log(&format!("the live recogniser did not answer the commit within {} ms", COMMIT_WAIT.as_millis()));
                        break;
                    }
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            log("live transcription had no words in time: transcribing the utterance in one piece");
        }
        engines::transcribe(cfg, pcm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_sentence_ends_the_turn_early_and_an_unfinished_one_does_not() {
        // Measured on the live recogniser (docs/spike-2.0.md): a complete sentence scores
        // 0.5 to 0.7 within 200 ms of its last word and 0.75 to 0.86 by 450 ms.
        assert!(finished(0.7, 300, 900, 0) && finished(0.61, 360, 900, 0));
        assert!(!finished(0.7, 200, 900, 0), "never inside the gap between two words");
        assert!(finished(0.5, 560, 900, 0) && !finished(0.5, 400, 900, 0));
        // "I think we should probably look at, um": 0.00 to 0.04 for a second and a half.
        assert!(!finished(0.04, 900, 900, 0) && !finished(0.03, 1900, 900, 0), "the long pause of the turn detector ends this, nothing sooner");
        assert!(finished(0.17, 900, 900, 0), "after the fixed pause, anything but a plain no is a yes");
        assert!(!finished(0.17, 880, 900, 0));
    }

    #[test]
    fn the_extra_silence_moves_every_rule_by_the_same_amount() {
        // As shipped: 800 ms more, so 1100, 1350 and 1700 where it was 300, 550 and 900.
        assert!(!finished(0.7, 300, 1700, 800) && !finished(0.7, 1080, 1700, 800) && finished(0.7, 1100, 1700, 800));
        assert!(!finished(0.5, 560, 1700, 800) && !finished(0.5, 1340, 1700, 800) && finished(0.5, 1350, 1700, 800));
        assert!(!finished(0.17, 900, 1700, 800) && !finished(0.17, 1680, 1700, 800) && finished(0.17, 1700, 1700, 800));
        assert!(!finished(0.04, 1700, 1700, 800) && !finished(0.03, 2700, 1700, 800), "an unfinished sentence is still left to the long pause");
        // Whatever the extra, the answer is the one that no extra gives that much sooner.
        for extra in [0, 20, 400, 800, 1000, 3000] {
            for p in [0.0, 0.05, 0.1, 0.17, 0.39, 0.4, 0.5, 0.59, 0.6, 0.9] {
                for quiet in (0..2400).step_by(20) {
                    assert_eq!(finished(p, quiet + extra, 900 + extra, extra), finished(p, quiet, 900, 0), "{p} {quiet} {extra}");
                    assert!(!finished(p, quiet, 900 + extra, extra) || quiet >= 300 + extra, "nothing ends a turn inside the extra silence");
                }
            }
        }
    }

    #[test]
    fn sound_is_encoded_as_the_recogniser_expects() {
        assert_eq!(
            (b64(b""), b64(b"f"), b64(b"fo"), b64(b"foo"), b64(b"foob")),
            (String::new(), "Zg==".into(), "Zm8=".into(), "Zm9v".into(), "Zm9vYg==".into())
        );
        let Message::Text(m) = chunk(&[1, -2], false) else { panic!() };
        let v: Value = serde_json::from_str(&m).unwrap();
        assert_eq!(
            (v["message_type"].as_str(), v["audio_base_64"].as_str(), v["commit"].as_bool(), v["sample_rate"].as_u64()),
            (Some("input_audio_chunk"), Some("AQD+/w=="), Some(false), Some(16_000))
        );
    }
}
