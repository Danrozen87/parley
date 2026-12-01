//! parley-open: what Windows starts when a `parley://` link in the control strip is clicked
//! (registered by install.ps1 under HKCU\Software\Classes\parley). A windowed program, so
//! no console window flashes up: it hands the link to `parley url`, next to it, with no
//! console of its own either, and waits for it. `parley url` checks the link (doctor.rs).
//!
//! It is built on every platform with the engine and installed on Windows alone: macOS has
//! its click helper (clicks/Parley.swift) and Linux a desktop entry.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::Command;

fn main() {
    let Some(link) = std::env::args().nth(1) else { std::process::exit(2) };
    let exe = std::env::current_exe().ok().and_then(|me| me.parent().map(|d| d.join(format!("parley{}", std::env::consts::EXE_SUFFIX))));
    let mut cmd = Command::new(exe.unwrap_or_else(|| "parley".into()));
    cmd.args(["url", &link]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let code = cmd.status().ok().and_then(|s| s.code()).unwrap_or(1);
    std::process::exit(code);
}
