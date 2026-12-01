//! parley: hands-free voice for Claude Code.
//!
//! One small binary. Claude Code runs it as a hook (`parley hook`); you run it for
//! setup and diagnosis (`parley doctor`). See README.md for the design.

#![deny(clippy::print_stdout, clippy::print_stderr)]

/// `println!` that cannot fail. Claude Code may close a hook's pipe before the hook has
/// written to it, and the standard macros panic on that (EPIPE). Nothing parley prints is
/// worth dying for, so every line it writes goes through these two.
macro_rules! out {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

/// `eprintln!` that cannot fail.
macro_rules! err {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

mod ask;
mod audio;
mod cfg;
mod checkin;
mod checkup;
mod cues;
mod doctor;
mod engines;
mod fleet;
mod follow;
mod front;
mod hooks;
mod jobs;
mod lane;
mod listen;
mod live;
mod login;
mod new_project;
mod open;
mod os;
mod pending;
mod recap;
mod record;
mod replies;
mod route;
mod side;
mod standby;
mod stream;
mod surface;
mod text;
mod vad;
mod work;

/// True once parley should wind down: a signal arrived, or a newer listener took over.
/// Every wait in the program polls this, so stopping is prompt and leaves no child behind.
pub fn stopping() -> bool {
    os::stop_requested() || hooks::yielded()
}

const USAGE: &str = "\
parley: hands-free voice for Claude Code

  In Claude Code      /parley            turn voice mode on for this session
                      /parley off        turn it off (or say \"Claude, voice off\")
                      while it works     \"Claude, ...\" steers, \"Claude, when you're done ...\" queues,
                                         \"Claude, stop\" stops, \"by the way ...\" asks on the side

  In a terminal       parley setup       API key and language
                      parley doctor      check microphone, speaker, engines, one round trip
                      parley doctor --report   the same checks with no sound, written to a file for an issue
                      parley status      what is on, who is listening, the standby
                      parley fleet       every Claude Code session parley knows of, and what needs you
                      parley off         switch every session off and release the microphone
                      parley login       listen for the name from login, with no session open: on, off, status
                      parley follow      open the files Claude edits in VS Code: on, off, status
                      parley voices      list your ElevenLabs voices
                      parley say TEXT    speak TEXT through the configured chain
                      parley listen      transcribe one utterance and print it
                      parley log         show recent activity
                      parley record export   print the latest session's record (--format jsonl|md, --session ID,
                                         --since/--until TIME, --record-only to leave out Claude Code's transcript)
                      parley record wipe forget what every session's record holds
                      parley key get NAME   print a key kept by `parley setup` (elevenlabs, anthropic)
                      parley key delete NAME   remove it from the system's keystore
                      parley where state    print where parley keeps its state (also: config)";

fn main() {
    // A hook must never take Claude down with it, and never exit 2 by accident.
    std::panic::set_hook(Box::new(|info| {
        cfg::log(&format!("internal error: {info}"));
        std::process::exit(0);
    }));
    os::catch_stop();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    let code = match arg(0) {
        Some("hook") => hooks::run(arg(1)),
        Some("ack") => live::run(),                                     // started by a hook, never by hand: see live.rs
        Some("side") => side::run(),                                    // likewise: see side.rs
        Some("lane") => lane::run(),                                    // likewise: see lane.rs
        Some("recap") => recap::run(),                                  // likewise: see recap.rs
        Some("floor") => listen::floor_run(),                           // likewise: see listen.rs
        Some("standby") => standby::run(arg(1) == Some("always")),      // likewise, or at login (login.rs): see standby.rs
        Some("job") => jobs::run(),                                     // likewise: see jobs.rs
        Some("work") => work::run(),                                    // likewise: see work.rs
        Some("fleet") if arg(1) == Some("line") => fleet::line(arg(2)), // the strip's fleet segment
        Some("fleet") => doctor::fleet(),
        Some("record") => doctor::record(&args[1..]),
        Some("switch") => doctor::switch(arg(1), arg(2)), // the control strip's buttons: see doctor.rs
        Some("url") => doctor::url(arg(1)),               // a click on the strip's links: see doctor.rs
        Some("key") => doctor::key(arg(1), arg(2)),
        Some("where") => doctor::place(arg(1)),
        Some("follow") => follow::command(arg(1)),
        Some("login") => login::command(arg(1)),
        Some("on") => doctor::on(arg(1)),
        Some("off") => doctor::off(),
        Some("status") => doctor::status(),
        Some("doctor") => doctor::doctor(&args[1..]),
        Some("setup") => doctor::setup(),
        Some("voices") => doctor::voices(),
        Some("say") => doctor::say(&args[1..].join(" ")),
        Some("listen") => doctor::listen(),
        Some("log") => doctor::show_log(),
        Some("version" | "-V" | "--version") => {
            out!("parley {}", env!("CARGO_PKG_VERSION"));
            0
        }
        _ => {
            out!("{USAGE}");
            i32::from(arg(0).is_some_and(|a| !matches!(a, "help" | "-h" | "--help")))
        }
    };
    // Exit code 2 hands a hook's words to Claude as feedback. Words that left as a prompt
    // of their own have arrived already.
    std::process::exit(if code == 2 && listen::left_as_prompt() { 0 } else { code });
}
