//! `parley-fake`: one small program that stands in for every outside program the tests must
//! never reach (`claude`, `say`, `whisper-cli`, `security`, `secret-tool`, `open`,
//! `lsappinfo`, VS Code's `code`, a `curl` that records its arguments). It is built by
//! cargo with the engine, and the tests copy it into a world's `bin` directory under the
//! name it stands in for: `bin/say`, or `bin/say.exe` on Windows.
//!
//! What it does comes from a script beside it with the same name and `.fake` for an
//! extension (`bin/say.fake`), one command per line, run from the top:
//!
//!   exit N                   end with exit code N
//!   print TEXT               write TEXT and a line break to stdout
//!   printfile FILE           write FILE to stdout; exit 1 if it is not there
//!   write FILE TEXT          FILE holds exactly TEXT
//!   remove FILE              FILE is gone; exit 1 if it was not there
//!   args >> FILE             append the arguments, joined by spaces, and a line break
//!   cwd >> FILE              append the folder it was started in, and a line break
//!   env PREFIX >> FILE       append `NAME=value` for each variable whose name starts with PREFIX
//!   stdin > FILE             FILE holds everything on stdin
//!   stdin >> FILE            append everything on stdin, then a line break
//!   stdin drop               read stdin to its end
//!   sleep SECONDS            wait (fractions are fine)
//!   exec PROGRAM             run PROGRAM with the same arguments and stdio, and end as it does
//!   answer TEXT              what `serve` answers by default (`ignore` without this line;
//!                            TEXT may be empty)
//!   case TEXT => SECONDS WORDS  a rule for `serve`, see below
//!   serve FILE               for each line on stdin: append it to FILE, take the first `case`
//!                            whose TEXT it contains, wait its SECONDS, and answer with a
//!                            `claude -p` stream-json result line whose result is its WORDS
//!                            (`-`, or no match: the `answer`)
//!   keychain DIR             `security -i`: for each `add-generic-password ... -a ACCOUNT -w
//!                            "SECRET"` on stdin, DIR/keychain.ACCOUNT holds SECRET
//!
//! A line may begin with `when A B ... =>`: it then runs only when the arguments begin with
//! A B ... . In every argument after the command, `$NAME` is the environment variable
//! NAME, `{arg:N}` the Nth argument (from 1), `{after:X}` the argument that follows X, and
//! `{file:PATH}` what PATH holds, without its last line break. Lines that are empty or
//! begin with `#` are skipped.

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{exit, Command};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let me = args.first().map(PathBuf::from).filter(|p| p.parent().is_some_and(|d| !d.as_os_str().is_empty()));
    let me = me.or_else(|| std::env::current_exe().ok()).unwrap_or_default();
    let script = me.with_extension("fake");
    let Ok(text) = std::fs::read_to_string(&script) else {
        eprintln!("parley-fake: no script at {}", script.display());
        exit(127);
    };
    let args = &args[1..];
    let mut lane = Lane { answer: "ignore".to_string(), cases: Vec::new() };
    for raw in text.lines() {
        let line = raw.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = match line.strip_prefix("when ") {
            Some(rest) => {
                let Some((want, then)) = rest.split_once("=>") else { continue };
                let want: Vec<&str> = want.split_whitespace().collect();
                if args.len() < want.len() || args.iter().zip(&want).any(|(a, w)| a != w) {
                    continue;
                }
                then.trim_start()
            }
            None => line,
        };
        run(line, args, &mut lane);
    }
}

/// What `serve` answers: by default, and by rule.
struct Lane {
    answer: String,
    cases: Vec<(String, f64, String)>,
}

/// One command.
fn run(line: &str, args: &[String], lane: &mut Lane) {
    let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
    let x = |s: &str| expand(s, args);
    match verb {
        "exit" => exit(rest.trim().parse().unwrap_or(1)),
        "print" => {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{}", x(rest));
            let _ = out.flush();
        }
        "printfile" => match std::fs::read(x(rest.trim())) {
            Ok(bytes) => {
                let _ = std::io::stdout().write_all(&bytes);
            }
            Err(_) => exit(1),
        },
        "write" => {
            let (file, text) = rest.split_once(' ').unwrap_or((rest, ""));
            let _ = std::fs::write(x(file), x(text));
        }
        "args" => append(&x(target(rest, ">>")), format!("{}\n", args.join(" ")).as_bytes()),
        "cwd" => {
            let here = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
            append(&x(target(rest, ">>")), format!("{here}\n").as_bytes());
        }
        "env" => {
            let (prefix, file) = rest.split_once(">>").map(|(p, f)| (p.trim(), f.trim())).unwrap_or((rest, ""));
            let found: String = std::env::vars().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| format!("{k}={v}\n")).collect();
            append(&x(file), found.as_bytes());
        }
        "stdin" => {
            let rest = rest.trim();
            let mut all = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut all);
            if let Some(file) = rest.strip_prefix(">>") {
                all.push(b'\n');
                append(&x(file.trim()), &all);
            } else if let Some(file) = rest.strip_prefix('>') {
                let _ = std::fs::write(x(file.trim()), all);
            }
        }
        "sleep" => std::thread::sleep(Duration::from_secs_f64(rest.trim().parse().unwrap_or(0.0))),
        "exec" => {
            let status = Command::new(x(rest.trim())).args(args).status();
            exit(status.ok().and_then(|s| s.code()).unwrap_or(1));
        }
        "case" => {
            if let Some((text, then)) = rest.rsplit_once("=>") {
                let mut then = then.split_whitespace();
                let secs = then.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let word = then.collect::<Vec<_>>().join(" ");
                let word = if word.is_empty() { "-".to_string() } else { word };
                lane.cases.push((x(text.trim()), secs, word));
            }
        }
        "answer" => lane.answer = x(rest),
        "serve" => {
            let file = x(rest.trim());
            let stdin = std::io::stdin();
            for line in stdin.lock().lines().map_while(Result::ok) {
                append(&file, format!("{line}\n").as_bytes());
                let mut word = lane.answer.clone();
                if let Some((_, secs, said)) = lane.cases.iter().find(|(text, _, _)| line.contains(text.as_str())) {
                    std::thread::sleep(Duration::from_secs_f64(*secs));
                    if said != "-" {
                        word.clone_from(said);
                    }
                }
                let mut out = std::io::stdout();
                let _ = writeln!(out, r#"{{"type":"result","subtype":"success","is_error":false,"result":"{}"}}"#, json(&word));
                let _ = out.flush();
            }
        }
        "remove" => {
            if std::fs::remove_file(x(rest.trim())).is_err() {
                exit(1);
            }
        }
        "keychain" => {
            let dir = PathBuf::from(x(rest.trim()));
            let stdin = std::io::stdin();
            for line in stdin.lock().lines().map_while(Result::ok) {
                let words: Vec<&str> = line.split_whitespace().collect();
                let after = |flag: &str| words.iter().position(|w| *w == flag).and_then(|i| words.get(i + 1)).copied();
                if words.first() == Some(&"add-generic-password") {
                    if let (Some(account), Some(secret)) = (after("-a"), after("-w")) {
                        let _ = std::fs::write(dir.join(format!("keychain.{account}")), secret.replace('"', ""));
                    }
                }
            }
        }
        other => {
            eprintln!("parley-fake: unknown command {other}");
            exit(127);
        }
    }
}

/// The file after `>>` (or the whole of `rest`).
fn target<'a>(rest: &'a str, arrow: &str) -> &'a str {
    rest.split_once(arrow).map_or(rest, |(_, f)| f).trim()
}

fn append(file: &str, bytes: &[u8]) {
    if file.is_empty() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(Path::new(file)) {
        let _ = f.write_all(bytes);
    }
}

/// `$NAME`, `{arg:N}`, `{after:X}` and `{file:PATH}`, as described at the top.
fn expand(s: &str, args: &[String]) -> String {
    let vars: HashMap<String, String> = std::env::vars().collect();
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find(['$', '{']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some(name_rest) = rest.strip_prefix('$') {
            let len = name_rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(name_rest.len());
            if len == 0 {
                out.push('$');
                rest = name_rest;
                continue;
            }
            out.push_str(vars.get(&name_rest[..len]).map_or("", String::as_str));
            rest = &name_rest[len..];
            continue;
        }
        let close = rest.find('}');
        let inner = close.map(|c| &rest[1..c]);
        let value = inner.and_then(|inner| {
            let (kind, what) = inner.split_once(':')?;
            match kind {
                "arg" => Some(what.parse::<usize>().ok().and_then(|n| args.get(n.checked_sub(1)?)).cloned().unwrap_or_default()),
                "after" => Some(args.iter().position(|a| a == what).and_then(|i| args.get(i + 1)).cloned().unwrap_or_default()),
                "file" => Some(std::fs::read_to_string(expand(what, args)).unwrap_or_default().trim_end_matches(['\n', '\r']).to_string()),
                _ => None,
            }
        });
        match (value, close) {
            (Some(v), Some(c)) => {
                out.push_str(&v);
                rest = &rest[c + 1..];
            }
            _ => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A string as the inside of a JSON string.
fn json(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
