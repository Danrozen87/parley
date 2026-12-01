//! The record: a plain, complete account of a voice session, kept for a few days so that
//! it can be summed up, read back, recovered, and handed to other tools.
//!
//! One file per session, `<session>.record` in the state directory, readable by the user
//! alone. JSON Lines: one object per row, oldest first. Schema `parley.record/1`, stable:
//! fields may be added, none will be renamed or change meaning without a new version.
//!
//!   every row   id     a string, unique in the file
//!               at     when, ISO 8601 in UTC with milliseconds ("2026-11-30T17:34:28.123Z")
//!               role   "user" | "assistant" | "parley" | "system"
//!               via    how it arrived (below)
//!               text   the words, in full and verbatim
//!
//!   the first row   role "system", via "parley", text "parley session record",
//!                   schema "parley.record/1", session (Claude Code's session id)
//!
//!   user        via "spoken" (as transcribed, before parley adds anything) or "typed" (a
//!               prompt typed in Claude Code; slash commands as typed, never their expansion)
//!               route  where it went: "delivered" (to Claude now), "queued" (for when the
//!                      turn ends), "side question", "stop", "answer" (to a prompt read
//!                      aloud), "held back" (judged not meant for Claude), "sound check",
//!                      "command" (one of parley's own: mute, recap, ...), "wake" (the name
//!                      or "by the way" alone: the next sentence is taken), "job" (a
//!                      question for a project nobody has open, looked into in the
//!                      background, or asked back about: jobs.rs)
//!               why    held back only: how that was decided
//!               sent_later  held back only: true once it was passed on at the user's word
//!   assistant   via "display" (as Claude Code showed it, text before a tool call
//!               included) or "stop" (the turn's last message, from the Stop hook), or
//!               "job" (a background question's whole answer, jobs.rs; `project` names
//!               its folder and `job_session` the headless session that wrote it)
//!               spoken      the lines of it that were read aloud, in order (none when muted)
//!               message_id  Claude Code's id for the message, when it gave one
//!   parley      via "voice": what parley itself said aloud, in a record that is there
//!               (only a message of the user's or of Claude's starts one)
//!               kind  "receipt", "notice", "step", "check-in", "side answer",
//!                     "sound check", "recap", "job started", "job" (what was said back
//!                     to a request for a background question) (the acknowledgement that says the user's
//!                     words back is not kept: it is those words again, in a model's wording)
//!   system      via "voice", "strip" or "typed": a switch, kept in a record that is there
//!               (a switch alone starts none)
//!               kind "switch"; text "mic-off", "mic-on", "mute", "unmute", "voice-on",
//!               "voice-off"; via also "command" (`parley off`)
//!               heard  by voice only: the words that threw it, as transcribed
//!
//! What is heard with the microphone switched off is not kept. A helper agent's text is not
//! kept (it is Claude's, not shown to the user as a message). The record outlives voice mode
//! (the next session's recap may want it) and goes after `record_days`, by voice ("forget
//! what you heard"), or with `parley record wipe`. `record = off` keeps nothing; a sentence
//! held back is then kept for two minutes only, in `<session>.missed`, so that it can still
//! be recovered. `parley record export` prints it as JSON Lines or as a Markdown transcript.
//!
//! The backfill. The record begins when voice mode first kept something in a session, and
//! has gaps where voice mode was off. What Claude Code's own transcript holds of those
//! stretches is read from it when a recap or an export asks (`backfill`), never written
//! into the record, which stays what parley saw as it happened. Such rows have
//!
//!   via    "transcript"
//!   user   as     "spoken" (words parley delivered, unwrapped from the hook's wording) or
//!                 "typed"; tool results and parley's own notes are never taken
//!   assistant     its text messages, tool calls left out; message_id when there is one
//!   system kind   "compaction summary": Claude Code's summary of an earlier part whose
//!                 messages the transcript no longer holds (taken only then)
//!
//! "Forget what you heard" and `parley record wipe` also mark the moment, and the backfill
//! leaves out everything before it: Claude Code's transcript is not parley's to delete.
//!
//! The log is another matter: it says that things happened, never what was said.

use crate::cfg::{log, state_dir, Cfg};
use crate::hooks::{Lock, Session};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const SCHEMA: &str = "parley.record/1";

/// The most a record may grow to. The oldest rows go first; the schema row stays. Assistant
/// messages are kept whole, so this is eight times what 2.5.0 allowed: a long day of work is
/// one to two megabytes of text, and the recap reads only the newest part (recap.rs).
const CAP: u64 = 8 * 1024 * 1024;
/// How long a sentence held back can be recovered, and how many of the newest.
pub const HELD_MINUTES: u64 = 2;
pub const HELD_MAX: usize = 3;

/// The routes a user's words can take, as the record names them.
pub mod route {
    pub const DELIVERED: &str = "delivered";
    pub const QUEUED: &str = "queued";
    pub const SIDE: &str = "side question";
    pub const STOP: &str = "stop";
    pub const ANSWER: &str = "answer";
    pub const HELD: &str = "held back";
    pub const PING: &str = "sound check";
    pub const COMMAND: &str = "command";
    pub const WAKE: &str = "wake";
    pub const JOB: &str = "job";
    /// Handed to another open session; that session's record keeps it as delivered.
    pub const ELSEWHERE: &str = "another session";
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Row {
    pub id: String,
    /// Milliseconds since the epoch.
    pub at: u64,
    pub role: String,
    pub via: String,
    pub text: String,
    /// Every other field, as written.
    pub more: Map<String, Value>,
}

impl Row {
    fn get(&self, key: &str) -> &str {
        self.more.get(key).and_then(Value::as_str).unwrap_or("")
    }

    pub fn route(&self) -> &str {
        self.get("route")
    }

    pub fn why(&self) -> &str {
        self.get("why")
    }

    pub fn kind(&self) -> &str {
        self.get("kind")
    }

    pub fn sent_later(&self) -> bool {
        self.more.get("sent_later") == Some(&Value::Bool(true))
    }

    /// The lines of an assistant message that were read aloud.
    pub fn spoken(&self) -> Vec<String> {
        self.more.get("spoken").and_then(Value::as_array).map(|a| a.iter().filter_map(|l| l.as_str().map(str::to_string)).collect()).unwrap_or_default()
    }

    fn held(&self) -> bool {
        self.role == "user" && self.route() == route::HELD
    }

    /// A row as written, or as 2.4 and 2.5.0 wrote it (`kind` you/room/claude/parley/switch,
    /// `at` in milliseconds), read into the schema of now.
    pub fn parse(line: &str) -> Option<Row> {
        let v: Value = serde_json::from_str(line).ok()?;
        let mut more = v.as_object()?.clone();
        let mut take = |k: &str| more.remove(k);
        let at = match take("at")? {
            Value::Number(n) => n.as_u64()?,
            Value::String(s) => from_iso(&s)?,
            _ => return None,
        };
        let s = |v: Option<Value>| v.and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        let (id, text) = (s(take("id")), s(take("text")));
        if let Some(role) = take("role") {
            let via = s(take("via"));
            return Some(Row { id, at, role: role.as_str()?.to_string(), via, text, more });
        }
        // The format before the schema.
        let (kind, why, mark) = (s(take("kind")), s(take("why")), s(take("mark")));
        let mut row = Row { id, at, text, ..Row::default() };
        let mut put = |k: &str, v: Value| drop(row.more.insert(k.to_string(), v));
        let (role, via) = match kind.as_str() {
            "you" => {
                put("route", json!(old_route(&why)));
                ("user", "spoken")
            }
            "room" => {
                put("route", json!(route::HELD));
                put("why", json!(why));
                if !mark.is_empty() {
                    put("sent_later", json!(true));
                }
                ("user", "spoken")
            }
            "claude" => {
                put("spoken", json!([row.text.clone()]));
                ("assistant", "display")
            }
            "parley" => {
                put("kind", json!(if why == "aside" { "side answer" } else { why.as_str() }));
                ("parley", "voice")
            }
            "switch" => {
                put("kind", json!("switch"));
                ("system", if why.is_empty() { "voice" } else { why.as_str() })
            }
            _ => return None,
        };
        (row.role, row.via) = (role.to_string(), via.to_string());
        Some(row)
    }

    /// One line of JSON, the five fields every row has first and in this order.
    pub fn line(&self) -> String {
        let q = |s: &str| Value::from(s).to_string();
        let mut line =
            format!("{{\"id\":{},\"at\":{},\"role\":{},\"via\":{},\"text\":{}", q(&self.id), q(&iso(self.at)), q(&self.role), q(&self.via), q(&self.text));
        for (k, v) in self.more.iter().filter(|(k, _)| !["id", "at", "role", "via", "text"].contains(&k.as_str())) {
            line += &format!(",{}:{v}", q(k));
        }
        line + "}"
    }
}

fn old_route(why: &str) -> &'static str {
    match why {
        "queue" => route::QUEUED,
        "aside" => route::SIDE,
        "stop" => route::STOP,
        "answer" => route::ANSWER,
        _ => route::DELIVERED,
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Milliseconds since the epoch as ISO 8601 in UTC (civil-from-days, Howard Hinnant).
pub fn iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (d, r) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = d + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", r / 3600, r % 3600 / 60, r % 60, ms % 1000)
}

/// ISO 8601 in UTC back to milliseconds since the epoch.
pub fn from_iso(s: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (y, mp) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + d - 1 - 719_468;
    let secs = days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?;
    let ms = s
        .get(19..)
        .and_then(|f| f.strip_prefix('.'))
        .map_or(0, |f| f.chars().take_while(char::is_ascii_digit).take(3).collect::<String>().parse().unwrap_or(0));
    u64::try_from(secs * 1000 + ms).ok()
}

/// Is a record kept?
pub fn on(cfg: &Cfg) -> bool {
    cfg.on("record")
}

/// One lock for every session's record: writes are short.
fn lock() -> Option<Lock> {
    Lock::wait("record.lock", Duration::from_secs(2))
}

/// A file only its owner can read, created that way (os.rs).
fn private(path: &Path, append: bool) -> std::io::Result<fs::File> {
    crate::os::private_file(path, append)
}

fn read(path: &Path) -> Vec<Row> {
    fs::read_to_string(path).unwrap_or_default().lines().filter_map(Row::parse).collect()
}

fn schema_row(sid: &str, at: u64) -> Row {
    let mut more = Map::new();
    more.insert("schema".into(), json!(SCHEMA));
    more.insert("session".into(), json!(sid));
    Row { id: "schema".into(), at, role: "system".into(), via: "parley".into(), text: "parley session record".into(), more }
}

fn is_schema(r: &Row) -> bool {
    r.id == "schema" && r.more.contains_key("schema")
}

/// Rewrite a record whole, with its schema row first.
fn write_all(path: &Path, sid: &str, rows: &[Row]) {
    let rows: Vec<&Row> = rows.iter().filter(|r| !is_schema(r)).collect();
    if rows.is_empty() {
        let _ = fs::remove_file(path);
        return;
    }
    let head = schema_row(sid, rows[0].at).line() + "\n";
    let body: String = rows.iter().map(|r| r.line() + "\n").collect();
    if let Ok(mut f) = private(path, false) {
        let _ = f.write_all(format!("{head}{body}").as_bytes());
    }
}

fn new_id(at: u64, salt: &str) -> String {
    format!("{:012x}{:04x}", at, crate::text::fnv(&format!("{salt}{}", std::process::id())) & 0xffff)
}

/// Append one row under the lock; the caller holds it. A new file begins with the schema
/// row, and a file from before the schema is brought up to it first.
fn append(st: &Session, row: &Row) {
    let path = st.path("record");
    let fresh = !path.exists();
    let old = !fresh && fs::read_to_string(&path).ok().and_then(|t| t.lines().next().map(|l| !l.contains("\"schema\""))).unwrap_or(false);
    if old {
        write_all(&path, &st.sid, &read(&path));
    }
    if let Ok(mut f) = private(&path, true) {
        if fresh {
            let _ = writeln!(f, "{}", schema_row(&st.sid, row.at).line());
        }
        let _ = writeln!(f, "{}", row.line());
    }
    if fresh {
        log("a session record was started (what was said and written, kept in the state directory)");
    }
    if fs::metadata(&path).is_ok_and(|m| m.len() > CAP) {
        let mut rows: Vec<Row> = read(&path).into_iter().filter(|r| !is_schema(r)).collect();
        let mut size: u64 = rows.iter().map(|r| r.line().len() as u64 + 1).sum();
        while rows.len() > 1 && size > CAP * 9 / 10 {
            size -= rows.remove(0).line().len() as u64 + 1;
        }
        write_all(&path, &st.sid, &rows);
    }
}

/// Keep one row. Returns its id, or None when no record is kept.
fn add(st: &Session, cfg: &Cfg, role: &str, via: &str, text: &str, more: Map<String, Value>) -> Option<String> {
    let text = text.trim();
    if !on(cfg) || text.is_empty() {
        return None;
    }
    let at = now_ms();
    let id = new_id(at, &format!("{text}{role}"));
    let row = Row { id: id.clone(), at, role: role.into(), via: via.into(), text: text.into(), more };
    let _guard = lock();
    append(st, &row);
    Some(id)
}

fn fields(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().filter(|(_, v)| !v.is_null() && v.as_str() != Some("")).map(|(k, v)| (k.to_string(), v.clone())).collect()
}

/// The user's words: `via` "spoken" or "typed", and where they went (`route`).
pub fn user(st: &Session, cfg: &Cfg, via: &str, text: &str, route: &str) -> Option<String> {
    add(st, cfg, "user", via, text, fields(&[("route", json!(route))]))
}

/// What parley itself said aloud, and what kind of thing it was. Like a switch, it is kept
/// in a record that is there and never starts one: a record begins with a message.
pub fn parley(st: &Session, cfg: &Cfg, kind: &str, text: &str) {
    if st.path("record").exists() {
        add(st, cfg, "parley", "voice", text, fields(&[("kind", json!(kind))]));
    }
}

/// A switch, and where it was thrown from ("voice", "strip", "typed", "command"), in a
/// record that is there. The log names every switch, record or not.
pub fn switch(st: &Session, cfg: &Cfg, what: &str, via: &str) {
    switch_heard(st, cfg, what, via, "");
}

/// The same, for a switch thrown by voice: with the words that were heard (`heard`).
pub fn switch_heard(st: &Session, cfg: &Cfg, what: &str, via: &str, heard: &str) {
    log(&format!("switch: {what}, from {via}"));
    if st.path("record").exists() {
        add(st, cfg, "system", via, what, fields(&[("kind", json!("switch")), ("heard", json!(heard.trim()))]));
    }
}

/// Words with their spacing made plain, to tell two copies of one message apart from two messages.
fn plain(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One of Claude's messages, whole. It can reach two hooks (MessageDisplay and Stop): the
/// second finds the first's row by its id or its words, adds the lines it read aloud, and
/// writes nothing else, so nothing is doubled.
pub fn assistant(st: &Session, cfg: &Cfg, via: &str, message_id: &str, text: &str, spoken: &[String]) {
    let text = text.trim();
    if !on(cfg) || text.is_empty() {
        return;
    }
    let _guard = lock();
    let path = st.path("record");
    // Only the newest part is looked at: a message is matched within its own turn.
    let recent: Vec<Row> = crate::hooks::tail(&path, 512 * 1024).unwrap_or_default().lines().filter_map(Row::parse).collect();
    let same = |r: &Row| r.role == "assistant" && ((!message_id.is_empty() && r.get("message_id") == message_id) || plain(&r.text) == plain(text));
    if let Some(found) = recent.iter().rev().take(60).find(|r| same(r)) {
        let mut lines = found.spoken();
        let before = lines.len();
        lines.extend(spoken.iter().filter(|l| !found.spoken().contains(l)).cloned());
        let id_missing = found.get("message_id").is_empty() && !message_id.is_empty();
        if lines.len() == before && !id_missing {
            return;
        }
        let mut rows = read(&path);
        if let Some(r) = rows.iter_mut().rev().find(|r| r.id == found.id) {
            r.more.insert("spoken".into(), json!(lines));
            if id_missing {
                r.more.insert("message_id".into(), json!(message_id));
            }
        }
        write_all(&path, &st.sid, &rows);
        return;
    }
    let at = now_ms();
    let more = fields(&[("spoken", json!(spoken)), ("message_id", json!(message_id))]);
    append(st, &Row { id: new_id(at, text), at, role: "assistant".into(), via: via.into(), text: text.into(), more });
}

/// A background question's whole answer (jobs.rs), the line of it that was said, the folder
/// it was looked into in and the headless session that wrote it.
pub fn job_answer(st: &Session, cfg: &Cfg, text: &str, spoken: &[String], project: &str, session: &str) {
    add(st, cfg, "assistant", "job", text, fields(&[("spoken", json!(spoken)), ("project", json!(project)), ("job_session", json!(session))]));
}

/// Every row of this session's record, oldest first, the schema row left out.
pub fn all(st: &Session) -> Vec<Row> {
    read(&st.path("record")).into_iter().filter(|r| !is_schema(r)).collect()
}

/// The last thing the user said that went to Claude (or to a prompt, or as a side question).
pub fn last_said(st: &Session) -> Option<Row> {
    let went = [route::DELIVERED, route::QUEUED, route::SIDE, route::STOP, route::ANSWER];
    all(st).into_iter().rev().find(|r| r.role == "user" && r.via == "spoken" && went.contains(&r.route()))
}

/// The last line of Claude's that was read aloud.
pub fn last_spoken(st: &Session) -> Option<String> {
    all(st).into_iter().rev().find_map(|r| (r.role == "assistant").then(|| r.spoken().pop()).flatten())
}

/// What can still be recovered from these rows: sentences held back in the last
/// `minutes`, not passed on yet, at most the newest three, oldest first.
pub fn recoverable(rows: &[Row], now: u64, minutes: u64) -> Vec<Row> {
    let from = now.saturating_sub(minutes * 60_000);
    let mut held: Vec<Row> = rows.iter().filter(|r| r.held() && !r.sent_later() && r.at >= from && r.at <= now + 1000).cloned().collect();
    let skip = held.len().saturating_sub(HELD_MAX);
    held.drain(..skip);
    held
}

/// Sentences held back in the last `minutes`, at most the newest three. From the record,
/// or, with no record kept, from the short list kept for this alone.
pub fn held(st: &Session, cfg: &Cfg, minutes: u64) -> Vec<Row> {
    let rows = if on(cfg) { all(st) } else { read(&st.path("missed")) };
    recoverable(&rows, now_ms(), minutes)
}

/// A sentence was held back. Into the record, or with none kept, into the short list.
pub fn room(st: &Session, cfg: &Cfg, text: &str, why: &str) -> Option<String> {
    let more = fields(&[("route", json!(route::HELD)), ("why", json!(why))]);
    if on(cfg) {
        return add(st, cfg, "user", "spoken", text, more);
    }
    let _guard = lock();
    let path = st.path("missed");
    let mut rows = recoverable(&read(&path), now_ms(), HELD_MINUTES);
    let at = now_ms();
    let id = format!("{at:012x}");
    rows.push(Row { id: id.clone(), at, role: "user".into(), via: "spoken".into(), text: text.trim().to_string(), more });
    let skip = rows.len().saturating_sub(HELD_MAX);
    rows.drain(..skip);
    let body: String = rows.iter().map(|r| r.line() + "\n").collect();
    if let Ok(mut f) = private(&path, false) {
        let _ = f.write_all(body.as_bytes());
    }
    Some(id)
}

/// A held sentence has now been passed on.
pub fn mark_sent(st: &Session, id: &str) {
    let _guard = lock();
    let path = st.path("record");
    let mut rows = read(&path);
    if let Some(r) = rows.iter_mut().find(|r| r.id == id) {
        r.more.insert("sent_later".into(), json!(true));
        write_all(&path, &st.sid, &rows);
    }
    let missed = st.path("missed");
    let rows: Vec<Row> = read(&missed).into_iter().filter(|r| r.id != id).collect();
    let body: String = rows.iter().map(|r| r.line() + "\n").collect();
    let _ = if body.is_empty() { fs::remove_file(&missed) } else { fs::write(&missed, body) };
}

/// Forget everything kept for this session: the record, the recap's running digest, the
/// last recap, what was held. The moment is marked, so that a recap or an export does not
/// bring it back from Claude Code's transcript.
pub fn wipe(st: &Session) {
    let _guard = lock();
    for name in ["record", "digest", "recap.md", "missed", "msg", "heldback"] {
        let _ = fs::remove_file(st.path(name));
    }
    let _ = fs::write(st.path("forgotten"), now_ms().to_string());
}

/// What `wipe_all` and `sweep` remove. `.heldback` is from versions before 2.8.0, which
/// kept what was held back in a file of its own.
const KEPT: [&str; 5] = [".record", ".digest", ".recap.md", ".missed", ".heldback"];

/// `parley record wipe`: every session's. Returns how many records there were.
pub fn wipe_all() -> usize {
    let _ = fs::write(state_dir().join("record.forgotten"), now_ms().to_string());
    let Ok(dir) = fs::read_dir(state_dir()) else { return 0 };
    let mut n = 0;
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if KEPT.iter().any(|s| name.ends_with(s)) {
            n += usize::from(name.ends_with(".record"));
            let _ = fs::remove_file(e.path());
        }
    }
    n
}

/// Housekeeping: records and recaps untouched for `record_days` go, as does what was held
/// for recovery once that time is up; rows older than that go from the records that stay.
pub fn sweep(cfg: &Cfg) {
    let days = cfg.num("record_days", 1.0, 365.0);
    let keep = Duration::from_secs_f64(days * 86_400.0);
    let Ok(dir) = fs::read_dir(state_dir()) else { return };
    let cutoff = now_ms().saturating_sub(keep.as_millis() as u64);
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok()).unwrap_or_default();
        let limit = if name.ends_with(".missed") || name.ends_with(".heldback") { Duration::from_secs(HELD_MINUTES * 60) } else { keep };
        if KEPT.iter().any(|s| name.ends_with(s)) && age > limit {
            let _ = fs::remove_file(e.path());
        } else if let Some(sid) = name.strip_suffix(".record") {
            let rows: Vec<Row> = read(&e.path()).into_iter().filter(|r| !is_schema(r)).collect();
            if rows.first().is_some_and(|r| r.at < cutoff) {
                let _guard = lock();
                let rows: Vec<Row> = read(&e.path()).into_iter().filter(|r| r.at >= cutoff).collect();
                write_all(&e.path(), sid, &rows);
                // The recap's digest sums up what just went: it goes too, and is made again.
                let _ = fs::remove_file(state_dir().join(format!("{sid}.digest")));
            }
        }
    }
}

/// The first time a record is kept for this user, they are told so once. True exactly
/// once: the caller says it.
pub fn first_notice(cfg: &Cfg, st: &Session) -> bool {
    on(cfg) && st.path("record").exists() && fs::OpenOptions::new().write(true).create_new(true).open(state_dir().join("record.told")).is_ok()
}

/// Who a row is, in a few words, for a model or a reader.
pub fn who(r: &Row) -> String {
    const FROM: &str = "from Claude Code's transcript";
    match r.role.as_str() {
        "user" if r.via == TRANSCRIPT => format!("user, {} ({FROM})", r.get("as")),
        "user" if r.held() => format!("user, {}, held back as not meant for the assistant ({})", r.via, r.why()),
        "user" => format!("user, {}, {}", r.via, r.route()),
        "assistant" if r.via == TRANSCRIPT => format!("assistant ({FROM})"),
        "assistant" => "assistant".to_string(),
        "parley" => format!("voice mode, {}", r.kind()),
        _ if r.kind() == COMPACTED => {
            "Claude Code's own summary of the conversation before this point, written when it compacted it (the messages it stands for are not here)"
                .to_string()
        }
        _ => format!("switch, by {}", r.via),
    }
}

/// The record as a transcript a person can read.
pub fn as_markdown(sid: &str, rows: &[Row]) -> String {
    let rows: Vec<&Row> = rows.iter().filter(|r| !is_schema(r)).collect();
    let span = match (rows.first(), rows.last()) {
        (Some(a), Some(b)) => format!(", {} to {}", iso(a.at)[..16].replace('T', " "), iso(b.at)[..16].replace('T', " ")),
        _ => String::new(),
    };
    let mut out = format!("# Parley session record\n\nSession `{sid}`{span} UTC. Schema `{SCHEMA}`.\n");
    for r in rows {
        let clock = &iso(r.at)[11..19];
        out += "\n";
        let quoted: String = r.text.lines().map(|l| format!("> {l}\n")).collect();
        let from = if r.via == TRANSCRIPT { ", from Claude Code's transcript" } else { "" };
        out += &match r.role.as_str() {
            "user" if r.via == TRANSCRIPT => format!("**You** ({}{from}), {clock}\n\n{quoted}", r.get("as")),
            "user" => {
                let how = if r.held() { format!("{}, held back: {}", r.via, r.why()) } else { format!("{}, {}", r.via, r.route()) };
                let later = if r.sent_later() { " (sent to Claude later)" } else { "" };
                format!("**You** ({how}){later}, {clock}\n\n{quoted}")
            }
            "assistant" => {
                let spoken = r.spoken();
                let aloud = if spoken.is_empty() { String::new() } else { format!("\n*Read aloud:* {}\n", spoken.join(" ")) };
                let from = if from.is_empty() { String::new() } else { format!(" ({})", &from[2..]) };
                format!("**Claude**{from}, {clock}\n\n{}\n{aloud}", r.text.trim())
            }
            "parley" => format!("*Parley ({}), {clock}:* {}\n", r.kind(), r.text.trim()),
            _ if r.kind() == COMPACTED => {
                format!(
                    "*Claude Code's summary of the conversation before this point (it compacted it, and the messages are gone){from}, {clock}:*\n\n{quoted}"
                )
            }
            _ => format!("*Switch: {} ({}), {clock}*\n", r.text.trim(), r.via),
        };
    }
    out
}

/// The record files there are, newest first, as (session, path).
pub fn files() -> Vec<(String, PathBuf)> {
    let Ok(dir) = fs::read_dir(state_dir()) else { return Vec::new() };
    let mut found: Vec<(SystemTime, String, PathBuf)> = dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let sid = name.strip_suffix(".record")?.to_string();
            Some((e.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH), sid, e.path()))
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, sid, path)| (sid, path)).collect()
}

/// How `parley record export` prints a record.
#[derive(Default)]
pub struct Export {
    pub markdown: bool,
    /// With what Claude Code's transcript holds that the record does not (`backfill`).
    pub backfill: bool,
    /// Only rows from this moment (milliseconds since the epoch) on, and before `until`.
    pub since: Option<u64>,
    pub until: Option<u64>,
}

/// `parley record export`: the rows of one record, in the schema of now, by default with
/// the backfill: what the recap reads, row for row.
pub fn export(sid: Option<&str>, how: &Export) -> Result<String, String> {
    let all = files();
    let (sid, rows) = match sid {
        Some(want) => match all.into_iter().find(|(s, _)| s == want) {
            Some((s, path)) => (s, read(&path)),
            // No record, but Claude Code's transcript of the session: that alone.
            None if how.backfill && find_transcript(want).is_some() => (want.to_string(), Vec::new()),
            None => return Err(format!("no record for session {want}")),
        },
        None => all.into_iter().next().map(|(s, path)| (s, read(&path))).ok_or("no session record is kept")?,
    };
    let mut rows: Vec<Row> = rows.into_iter().filter(|r| !is_schema(r)).collect();
    if how.backfill {
        if let Some(transcript) = find_transcript(&sid) {
            let extra = backfill(&transcript, &rows, forgotten(&sid));
            rows = merged(rows, extra);
        }
    }
    rows.retain(|r| how.since.is_none_or(|s| r.at >= s) && how.until.is_none_or(|u| r.at < u));
    if how.markdown {
        return Ok(as_markdown(&sid, &rows));
    }
    let head = schema_row(&sid, rows.first().map_or(0, |r| r.at));
    Ok(std::iter::once(&head).chain(&rows).map(|r| r.line() + "\n").collect())
}

// ───────────────────────── the backfill: Claude Code's own transcript ─────────────────────────

/// `via` of a row read from Claude Code's transcript.
pub const TRANSCRIPT: &str = "transcript";
/// `kind` of Claude Code's summary of a compacted part.
pub const COMPACTED: &str = "compaction summary";

/// Where Claude Code keeps this session's transcript: where the hooks last saw it, or in
/// its projects directory under the session's id.
pub fn find_transcript(sid: &str) -> Option<PathBuf> {
    let st = Session::new(sid)?;
    if let Some(seen) = fs::read_to_string(st.path("transcript")).ok().map(|p| crate::cfg::expand(p.trim())).filter(|p| p.is_file()) {
        return Some(seen);
    }
    let home = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(|| crate::cfg::expand("~/.claude"), PathBuf::from);
    fs::read_dir(home.join("projects")).ok()?.flatten().map(|d| d.path().join(format!("{}.jsonl", st.sid))).find(|p| p.is_file())
}

/// The moment this session's record was last forgotten at the user's word (or every
/// session's, from a terminal): the backfill takes nothing from before it.
pub fn forgotten(sid: &str) -> u64 {
    let at = |p: PathBuf| fs::read_to_string(p).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    let own = Session::new(sid).map_or(0, |st| at(st.path("forgotten")));
    own.max(at(state_dir().join("record.forgotten")))
}

/// Words reduced to lower-case letters and digits, for telling one message from another.
fn gist(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_alphanumeric() { c.to_lowercase().next().unwrap_or(c) } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Lines that end the words parley delivered, in what Claude Code shows of a hook's message.
const AFTER_SPOKEN: [&str; 7] = [
    "Speak as you go",
    "Earlier, also by voice",
    "After your normal reply",
    "</system-reminder>",
    "The call did not run",
    "Revise the plan",
    "Begin your reply",
];

/// The user's own words in what parley handed Claude as a hook's message (listen.rs,
/// `wake_message`; ask.rs, an answer said instead of yes): each paragraph between the
/// opening, which says it was said by voice, and parley's note after it. Requests held for
/// the end of the turn come after "Earlier, also by voice" and are the user's words too.
pub fn unwrap_spoken(text: &str) -> Vec<String> {
    let mut said = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("🎙 The user") {
        let tail = &rest[i..];
        let Some(open) = tail.find("\n\n") else { break };
        let opening = &tail[..open];
        rest = &tail[open..];
        if opening.len() > 1200 || !opening.contains("Speech-to-text can mishear") || opening.contains("Speak as you go") {
            continue;
        }
        let mut used = open;
        for para in tail[open + 2..].split("\n\n") {
            used += para.len() + 2;
            let p = para.trim();
            if p.starts_with("Earlier, also by voice") {
                continue;
            }
            if p.is_empty() || AFTER_SPOKEN.iter().any(|t| p.starts_with(t)) || p.contains("🎙 The user") {
                break;
            }
            said.push(p.to_string());
        }
        rest = &tail[used.min(tail.len())..];
    }
    said
}

/// A typed prompt as the user typed it: a slash command as `/name args`, a shell escape as
/// `!command`; None for what Claude Code or a hook put there (notifications, reminders, a
/// command's output).
fn typed_prompt(text: &str) -> Option<String> {
    let tag = |name: &str| text.split_once(&format!("<{name}>")).and_then(|(_, r)| r.split_once(&format!("</{name}>"))).map(|(v, _)| v.trim());
    if let Some(name) = tag("command-name") {
        return Some(format!("{name} {}", tag("command-args").unwrap_or("")).trim().to_string());
    }
    if let Some(cmd) = tag("bash-input") {
        return Some(format!("!{cmd}"));
    }
    let t = text.trim();
    // `[Image ...]`, `[Request interrupted by user]`: Claude Code's, not typed.
    (!t.is_empty() && !t.starts_with('<') && !t.starts_with('[')).then(|| t.to_string())
}

/// Is this a message parley delivered: a hook's message (Claude Code wraps it in a
/// notification) or a refusal that begins with parley's mark? Words that merely quote
/// parley's wording (a source file, a test) are neither.
fn delivered(text: &str) -> bool {
    let t = text.trim_start();
    let head: String = t.chars().take(300).collect();
    t.starts_with("🎙") || t.starts_with("Error: 🎙") || ((head.contains("hook blocking error") || head.contains("hook feedback")) && head.contains("🎙 The user"))
}

/// Claude Code's summary of a compacted part, as it wrote it, without its reminders.
fn compaction_text(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("<system-reminder>") {
        out += before;
        rest = after.split_once("</system-reminder>").map_or("", |(_, r)| r);
    }
    (out + rest).trim().to_string()
}

/// Every message in Claude Code's transcript that the record does not hold, oldest first:
/// the user's prompts (typed, or spoken and unwrapped from parley's wording) and the
/// assistant's text messages. Not tool calls, tool output, helper agents, reminders,
/// notifications or anything else Claude Code or a hook added. A message is the record's
/// already when a row of the same role within half an hour has the same words, or holds
/// them (the record keeps a sentence with the name, a delivery may drop it). Claude Code's
/// summary of a compacted part is taken only when the messages before it are not in the
/// file. Nothing from `after` (milliseconds) or before is taken: it was forgotten.
pub fn backfill(transcript: &Path, kept: &[Row], after: u64) -> Vec<Row> {
    let Ok(file) = fs::File::open(transcript) else { return Vec::new() };
    let mut mine: Vec<(u64, &str, String)> =
        kept.iter().filter(|r| matches!(r.role.as_str(), "user" | "assistant")).map(|r| (r.at, r.role.as_str(), gist(&r.text))).collect();
    mine.sort_by_key(|m| m.0);
    let had = |role: &str, at: u64, g: &str, pool: &[(u64, &str, String)], window: u64| {
        let from = pool.partition_point(|m| m.0 + window < at);
        pool[from..]
            .iter()
            .take_while(|m| m.0 <= at + window)
            .any(|(_, r, k)| *r == role && (k == g || (g.chars().count() >= 12 && k.contains(g)) || (k.chars().count() >= 12 && g.contains(k.as_str()))))
    };
    let mut out: Vec<Row> = Vec::new();
    let mut taken: Vec<(u64, &str, String)> = Vec::new(); // what this file gave already: a queued prompt can show twice
    let mut last_at = 0;
    let mut messages = 0; // real messages seen so far, kept or not
    let add = |out: &mut Vec<Row>, taken: &mut Vec<(u64, &str, String)>, row: Row| {
        let g = gist(&row.text);
        let role: &'static str = if row.role == "user" { "user" } else { "assistant" };
        if g.is_empty() || row.at <= after || had(role, row.at, &g, &mine, 30 * 60_000) || had(role, row.at, &g, taken, 10 * 60_000) {
            return;
        }
        taken.push((row.at, role, g));
        out.push(row);
    };
    for line in std::io::BufRead::lines(std::io::BufReader::new(file)).map_while(Result::ok) {
        if !(line.contains("\"user\"") || line.contains("\"assistant\"") || line.contains("queued_command")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["isSidechain"] == true {
            continue;
        }
        let at = v["timestamp"].as_str().and_then(from_iso).unwrap_or(last_at);
        last_at = at;
        let uuid: String = v["uuid"].as_str().unwrap_or("").chars().filter(char::is_ascii_hexdigit).take(16).collect();
        let row = |n: usize, role: &str, text: &str, more: Map<String, Value>| Row {
            id: format!(
                "t{}{}",
                if uuid.is_empty() { format!("{:016x}", crate::text::fnv(&format!("{at}{text}"))) } else { uuid.clone() },
                if n > 0 { format!("-{n}") } else { String::new() }
            ),
            at,
            role: role.into(),
            via: TRANSCRIPT.into(),
            text: text.trim().into(),
            more,
        };
        let user = |n: usize, text: &str, how: &str| row(n, "user", text, fields(&[("as", json!(how))]));
        let content = &v["message"]["content"];
        match v["type"].as_str().unwrap_or("") {
            "user"
                if v["isCompactSummary"] == true
                    || content.as_str().is_some_and(|c| c.starts_with("This session is being continued from a previous conversation")) =>
            {
                if messages == 0 && at > after {
                    let text = compaction_text(content.as_str().unwrap_or(""));
                    out.push(row(0, "system", &text, fields(&[("kind", json!(COMPACTED))])));
                }
            }
            "user" if v["isMeta"] == true => {}
            "user" => {
                messages += 1;
                // A prompt the control strip submitted for parley: the user speaking.
                // A prompt another plugin submitted is not the user's.
                if let Some(plugin) = v["pluginPrompt"]["name"].as_str().or_else(|| v["origin"]["name"].as_str().filter(|_| v["origin"]["kind"] == "plugin")) {
                    if let Some(said) = v["pluginPrompt"]["text"].as_str().filter(|_| plugin == "parley") {
                        add(&mut out, &mut taken, user(0, said, "spoken"));
                    }
                    continue;
                }
                // A message with an origin other than a person (a task or a helper agent
                // handing back) is Claude Code's, whatever its words.
                if v["origin"]["kind"].as_str().is_some_and(|k| k != "human") {
                    continue;
                }
                // (text, from a tool call's refusal)
                let texts: Vec<(&str, bool)> = match content {
                    Value::String(s) => vec![(s.as_str(), false)],
                    Value::Array(blocks) => blocks
                        .iter()
                        .filter_map(|b| match b["type"].as_str() {
                            Some("text") => b["text"].as_str().map(|t| (t, false)),
                            // A prompt read aloud and answered in words: a refusal whose reason
                            // is the user's words. Any other tool output is never taken.
                            Some("tool_result") if b["is_error"] == true => {
                                b["content"].as_str().or_else(|| b["content"][0]["text"].as_str()).filter(|t| delivered(t)).map(|t| (t, true))
                            }
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                for (n, (text, refusal)) in texts.into_iter().enumerate() {
                    let spoken = if delivered(text) { unwrap_spoken(text) } else { Vec::new() };
                    if !spoken.is_empty() {
                        for (k, said) in spoken.iter().enumerate() {
                            add(&mut out, &mut taken, user(n * 100 + k, said, "spoken"));
                        }
                    } else if let Some(typed) = typed_prompt(text).filter(|_| !refusal && !delivered(text)) {
                        add(&mut out, &mut taken, user(n * 100, &typed, "typed"));
                    }
                }
            }
            // Words that arrived while Claude was working: queued, then shown as an attachment.
            "attachment" if v["attachment"]["type"] == "queued_command" => {
                let prompt = v["attachment"]["prompt"].as_str().unwrap_or("");
                let spoken = if delivered(prompt) { unwrap_spoken(prompt) } else { Vec::new() };
                for (k, said) in spoken.iter().enumerate() {
                    add(&mut out, &mut taken, user(k, said, "spoken"));
                }
                if spoken.is_empty() && v["attachment"]["origin"]["kind"] == "human" {
                    if let Some(typed) = typed_prompt(prompt) {
                        add(&mut out, &mut taken, user(0, &typed, "typed"));
                    }
                }
            }
            "assistant" if v["isApiErrorMessage"] != true && v["message"]["model"] != "<synthetic>" => {
                let text: Vec<&str> =
                    content.as_array().map(|b| b.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect()).unwrap_or_default();
                let text = text.join("\n\n");
                if text.trim().is_empty() {
                    continue;
                }
                messages += 1;
                let id = v["message"]["id"].as_str().unwrap_or("");
                // Claude Code writes one line per block: the blocks of one message come together.
                if let Some(prev) =
                    out.last_mut().filter(|p| p.role == "assistant" && !id.is_empty() && p.more.get("message_id").and_then(Value::as_str) == Some(id))
                {
                    prev.text = format!("{}\n\n{}", prev.text, text.trim());
                    continue;
                }
                add(&mut out, &mut taken, row(0, "assistant", &text, fields(&[("message_id", json!(id))])));
            }
            _ => {}
        }
    }
    out
}

/// The record's rows and the backfill's in one account, oldest first; on the same
/// millisecond the record's row comes first.
pub fn merged(rows: Vec<Row>, extra: Vec<Row>) -> Vec<Row> {
    let mut all: Vec<Row> = rows.into_iter().chain(extra).filter(|r| !is_schema(r)).collect();
    all.sort_by_key(|r| r.at);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held_row(at: u64, text: &str, sent: bool) -> Row {
        let mut more = fields(&[("route", json!(route::HELD)), ("why", json!("not addressed"))]);
        if sent {
            more.insert("sent_later".into(), json!(true));
        }
        Row { id: format!("{at}"), at, role: "user".into(), via: "spoken".into(), text: text.into(), more }
    }

    #[test]
    fn only_the_newest_three_held_in_the_last_two_minutes_can_be_recovered() {
        let now = 10_000_000;
        let said = Row {
            id: "s".into(),
            at: now - 90_000,
            role: "user".into(),
            via: "spoken".into(),
            text: "said to claude".into(),
            more: fields(&[("route", json!("delivered"))]),
        };
        let rows = [
            held_row(now - 200_000, "too old", false),
            held_row(now - 100_000, "one", false),
            said,
            held_row(now - 80_000, "two", false),
            held_row(now - 70_000, "already sent", true),
            held_row(now - 60_000, "three", false),
            held_row(now - 50_000, "four", false),
        ];
        let got: Vec<String> = recoverable(&rows, now, HELD_MINUTES).into_iter().map(|r| r.text).collect();
        assert_eq!(got, ["two", "three", "four"]);
        assert!(recoverable(&rows, now + 200_000, HELD_MINUTES).is_empty(), "two minutes later nothing is left");
    }

    #[test]
    fn a_row_survives_a_round_trip_with_its_time_in_iso_8601() {
        let r = Row {
            id: "a1".into(),
            at: 1_796_053_798_123,
            role: "assistant".into(),
            via: "display".into(),
            text: "kör testerna \"nu\"\nigen".into(),
            more: fields(&[("spoken", json!(["kör testerna"])), ("message_id", json!("msg_1"))]),
        };
        let line = r.line();
        assert!(
            line.starts_with(r#"{"id":"a1","at":"2026-11-30T15:49:58.123Z","role":"assistant","via":"display","text":"kör testerna \"nu\"\nigen""#),
            "{line}"
        );
        assert_eq!(Row::parse(&line), Some(r.clone()));
        assert_eq!(Row::parse("not json"), None);
        for ms in [0, 1_709_251_199_000, 1_796_053_798_999, 4_102_444_800_001] {
            assert_eq!(from_iso(&iso(ms)), Some(ms), "{}", iso(ms));
        }
        assert_eq!(iso(1_709_251_199_000), "2024-02-29T23:59:59.000Z");
        assert_eq!(who(&r), "assistant");
    }

    #[test]
    fn rows_written_before_the_schema_are_read_into_it() {
        let old = [
            (r#"{"id":"1","at":1000,"kind":"you","text":"run the tests","why":"steer"}"#, "user", "spoken", "route", "delivered"),
            (r#"{"id":"2","at":1000,"kind":"you","text":"later","why":"queue"}"#, "user", "spoken", "route", "queued"),
            (r#"{"id":"3","at":1000,"kind":"room","text":"dinner","why":"not addressed","mark":"sent"}"#, "user", "spoken", "route", "held back"),
            (r#"{"id":"4","at":1000,"kind":"claude","text":"Done.","why":"spoken"}"#, "assistant", "display", "spoken", ""),
            (r#"{"id":"5","at":1000,"kind":"parley","text":"It is port 3000.","why":"aside"}"#, "parley", "voice", "kind", "side answer"),
            (r#"{"id":"6","at":1000,"kind":"switch","text":"mic-off","why":"strip"}"#, "system", "strip", "kind", "switch"),
        ];
        for (line, role, via, key, value) in old {
            let r = Row::parse(line).unwrap_or_else(|| panic!("{line}"));
            assert_eq!((r.role.as_str(), r.via.as_str(), r.at), (role, via, 1000), "{line}");
            if !value.is_empty() {
                assert_eq!(r.get(key), value, "{line}");
            }
        }
        assert!(Row::parse(old[2].0).unwrap().sent_later());
        assert_eq!(Row::parse(old[3].0).unwrap().spoken(), ["Done."]);
    }

    #[test]
    fn the_markdown_transcript_reads_as_a_conversation() {
        let you = Row {
            id: "1".into(),
            at: 3_600_000,
            role: "user".into(),
            via: "spoken".into(),
            text: "Claude, fix the login bug".into(),
            more: fields(&[("route", json!("delivered"))]),
        };
        let claude = Row {
            id: "2".into(),
            at: 3_601_000,
            role: "assistant".into(),
            via: "stop".into(),
            text: "🔊 Fixed.\n\nIt was a missing `await`.".into(),
            more: fields(&[("spoken", json!(["Fixed."]))]),
        };
        let md = as_markdown("abc", &[schema_row("abc", 0), you, claude, held_row(3_602_000, "dinner at eight", true)]);
        assert!(md.starts_with("# Parley session record\n\nSession `abc`, 1970-01-01 01:00 to 1970-01-01 01:00 UTC. Schema `parley.record/1`.\n"), "{md}");
        assert!(md.contains("**You** (spoken, delivered), 01:00:00\n\n> Claude, fix the login bug\n"), "{md}");
        assert!(md.contains("**Claude**, 01:00:01\n\n🔊 Fixed.\n\nIt was a missing `await`.\n\n*Read aloud:* Fixed.\n"), "{md}");
        assert!(md.contains("**You** (spoken, held back: not addressed) (sent to Claude later), 01:00:02"), "{md}");
        assert!(!md.contains('—'));
    }
}
