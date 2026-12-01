//! What the user said that parley has accepted for Claude, but that has not reached Claude
//! yet: a steer waiting for Claude's next step, a message held "until you are done", a
//! spoken prompt the strip holds while Claude Code is busy, words left for another session.
//! The strip draws these as grey messages above its row, in the words as heard, until they
//! arrive (`<session>.pending`, private to the user, one JSON line per message).
//!
//! An entry is added where parley queues the words and removed when they arrive in the
//! conversation (the prompt hook sees them), when they are dropped ("never mind"), or after
//! an hour, whichever is first. Nothing of it outlives the session.

use crate::hooks::Session;
use crate::record::now_ms;
use crate::text;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;

/// An entry this old was lost on the way: it is not shown any more.
const STALE_MS: u64 = 3600 * 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub at: u64,
    pub text: String,
    /// steer, queued, prompt, or another session's name it was left for.
    pub kind: String,
}

fn lock(st: &Session) -> Option<crate::hooks::Lock> {
    crate::hooks::Lock::wait(&format!("{}.pendinglock", st.sid), std::time::Duration::from_secs(1))
}

/// What is pending for this session, oldest first. Stale entries are left out.
pub fn list(st: &Session) -> Vec<Entry> {
    let now = now_ms();
    fs::read_to_string(st.path("pending"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|v| Entry {
            id: v["id"].as_str().unwrap_or("").to_string(),
            at: v["at"].as_u64().unwrap_or(0),
            text: v["text"].as_str().unwrap_or("").to_string(),
            kind: v["kind"].as_str().unwrap_or("").to_string(),
        })
        .filter(|e| !e.text.is_empty() && now.saturating_sub(e.at) < STALE_MS)
        .collect()
}

fn write(st: &Session, entries: &[Entry]) {
    let path = st.path("pending");
    if entries.is_empty() {
        let _ = fs::remove_file(path);
        return;
    }
    let all: String = entries.iter().map(|e| json!({ "id": e.id, "at": e.at, "text": e.text, "kind": e.kind }).to_string() + "\n").collect();
    if let Ok(mut f) = crate::os::private_file(&path, false) {
        let _ = f.write_all(all.as_bytes());
    }
}

/// Words accepted for Claude and on their way.
pub fn add(st: &Session, kind: &str, words: &str) {
    let _lock = lock(st);
    let mut all = list(st);
    // The same words on their way by another door: one message, its latest state.
    if let Some(e) = all.iter_mut().find(|e| e.text == words.trim()) {
        e.kind = kind.to_string();
        write(st, &all);
        return;
    }
    let id = format!("{:012x}", text::fnv(&format!("{}{}{words}{}", now_ms(), std::process::id(), all.len())) & 0xffff_ffff_ffff);
    all.push(Entry { id, at: now_ms(), text: words.trim().to_string(), kind: kind.to_string() });
    write(st, &all);
}

/// The entries with these words are gone (the newest of each, once).
pub fn remove_text(st: &Session, words: &str) {
    let _lock = lock(st);
    let mut all = list(st);
    if let Some(i) = all.iter().rposition(|e| e.text == words.trim()) {
        all.remove(i);
    }
    write(st, &all);
}

/// A prompt reached Claude: every entry whose words are in it has arrived.
pub fn arrived(st: &Session, prompt: &str) {
    if !st.path("pending").exists() {
        return;
    }
    let _lock = lock(st);
    let folded = text::fold(prompt);
    let all: Vec<Entry> = list(st).into_iter().filter(|e| !folded.contains(&text::fold(&e.text))).collect();
    write(st, &all);
}
