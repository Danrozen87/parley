# Parley on Windows

**macOS is supported. Windows is experimental: parley has not yet been run by a person on a
Windows PC.** Every part has a Windows implementation, written from Microsoft's
documentation. It compiles, and its tests and its installer run on GitHub's
`windows-latest` machines. Nothing more has been verified. If you try it, `parley doctor`
is where to start, and `parley doctor --report` writes the file to attach to an issue.

## What has been checked, and what has not

- **Compiles:** the engine, the launcher and every test, for `x86_64-pc-windows-msvc`.
- **CI on windows-latest:** on every push to `main`, every pull request and once a week,
  the Windows job builds everything and runs the unit tests and each test file on its own,
  with a time limit each. It does not block a merge. Its summary table says which files
  passed, and its artifact holds each file's output and parley's log from every failed
  test: look there for the state of the current code. Windows runs have found two real
  bugs (a flag file rewritten empty kept its old time, and one lock was taken on the data
  file it guards), both fixed. They have also found failures in the tests themselves: a
  job's folder compared with the form Windows gives a canonical path (`\\?\D:\...`), and
  one sound written to the speaker file in two pieces read as two sounds. The tests now
  allow for both (`World::plain`, and `bursts` in `tests/e2e.rs`).
- **Installers:** the same job installs parley on the runner with `install.ps1`, then runs
  `parley doctor` and `parley doctor --report`, with files standing in for the sound
  devices; their output is in the artifact. `uninstall.ps1` was only parsed by PowerShell 7.
  None of them has been run on a PC.
- **Never observed:** how Claude Code on Windows starts parley's hooks and ends them, and
  whether a background hook's exit code wakes Claude (`asyncRewake`). Parley depends on both.
- **Never tried with hardware:** microphones and speakers through WASAPI, the Windows voice
  (WinRT speech synthesis), Bluetooth headsets, the Credential Manager outside CI, clicks
  on the strip's `parley://` links.

## Requirements

- Windows 10 1809 or later (Windows 11 recommended), 64-bit x86. ARM64 Windows has not been
  tried.
- Claude Code 2.1.300 or later. Its own installer gives `claude.exe`. npm's `claude.cmd`
  should work too, but has not been tried.
- Rust (https://rustup.rs) and "Build Tools for Visual Studio" with "Desktop development
  with C++". Parley builds from source on your PC.
- `curl.exe`, part of Windows 10 1803 and later (`C:\Windows\System32\curl.exe`).
- A microphone, and "Let desktop apps access your microphone" switched on (Settings >
  Privacy & security > Microphone).
- Optional: whisper.cpp (`whisper-cli` on your PATH) for offline recognition.

## Install

In PowerShell, in the unzipped parley folder:

    powershell -ExecutionPolicy Bypass -File install.ps1

The scripts in the zip are marked as downloaded, and PowerShell's default policy refuses such
scripts: `-ExecutionPolicy Bypass` is for that. Or run `Get-ChildItem -Recurse | Unblock-File`
in the folder once.

This builds parley and installs it under `%LOCALAPPDATA%\parley`. It adds
`%LOCALAPPDATA%\parley\bin` to your PATH and registers `parley://` links for your user (no
admin needed). It registers the two Claude Code plugins and asks for your keys
(`parley setup`). Keys go to the Windows Credential Manager. Add `-Test` to run the test
suite first. `uninstall.ps1` removes all of it; `-Purge` removes your settings as well.

### Smart App Control, SmartScreen and antivirus

Parley is not signed. Here is what you may see, and the safe way through:

- **SmartScreen** ("Windows protected your PC") checks downloaded programs. Parley is built
  on your PC, so its `.exe` files were never downloaded, and SmartScreen should not ask. If
  it does, the zip may still carry its download mark. Read the message before you choose
  "Run anyway".
- **Smart App Control** (Windows 11, Windows Security > App & browser control) blocks
  unsigned programs when it is **On**, and a program you built yourself is one of them.
  `parley doctor` then cannot start, or reports that the hooks "would not start". Parley
  does not ask you to switch Smart App Control off. On many Windows 11 releases it cannot
  be switched back on without resetting Windows. If it is On, parley does not run on that
  PC for now. In Evaluation mode it may start blocking parley later.
- **Microsoft Defender or another antivirus** may look closely at a new unsigned program
  that records the microphone and starts other processes. If it quarantines `parley.exe`,
  look under Windows Security > Protection history. Restore that one file only if it is the
  one you built from this folder. Do not switch protection off.
- **Windows Terminal** asks before it opens a link with a scheme it does not know, such as
  the strip's `parley://` (a click there is ctrl+click). Allow it when it asks. Or list the scheme in its settings (Open
  JSON file, top level): `"safeUriSchemes": ["parley"]`. Parley does not change your
  terminal's settings. Every switch on the strip also works by voice.

## First run

1. In the terminal where you run Claude Code: `parley doctor`. First it says what it found:
   the Windows build, the microphone privacy switches, your default input and output with
   their formats, and `curl`. Then it plays a chime, speaks with each voice, records one
   sentence and transcribes it. Last it checks Claude Code: found, logged in, the plugin
   installed, and the hooks in `hooks.json` naming a `parley.exe` that starts. Then the
   standby, and the link handler.
2. In Claude Code: `/parley`. Talk. Say "Claude, voice off" when you are done.

For the details of a first try, add `trace = on` to `%APPDATA%\parley\config` and restart
Claude Code. `parley log` (the last 60 lines) then also says when each hook began and how it
ended.

**"Claude, open shop"** cannot open a terminal on a work job on Windows yet: parley says so.
`claude attach <id>` (the id is in `claude agents`) opens it by hand. "Open Claude in shop"
and "open it in my terminal" are not there either.

**The standby at login** (`parley login on`) is not supported on Windows yet: the command
says so and registers nothing. The standby still starts with your first voice session, as
before.

## The ten likeliest problems

In the order you would meet them:

1. **Smart App Control blocks `parley.exe`.** Running `parley version` gives a block
   message, or nothing. See above. Parley cannot run while it is On.
2. **The build fails at the link step** ("link.exe not found"). The Visual Studio Build
   Tools are missing or lack "Desktop development with C++". `install.ps1` checks this and
   says so.
3. **The microphone hears nothing.** `parley doctor` says "microphone access is switched
   off ..." or "the microphone delivers pure silence". Switch on "Let desktop apps access
   your microphone", and check that the input is not muted.
4. **No hook runs.** `/parley` gets a text answer, but nothing is read aloud. With
   `trace = on` the log has no `trace: hook ... began` lines. `parley doctor` checks that
   the hooks name a `parley.exe` that starts. If it says they do, Claude Code is starting
   hooks in some way parley did not expect: `claude --debug` shows how.
5. **Your words never reach Claude.** The log has `trace: hook Stop ended with exit code 2`,
   but Claude does nothing. That would mean Claude Code on Windows does not wake on a
   background hook's exit code. Please report it with your Claude Code version.
6. **The companion dies with its hook, or Claude waits for it.** The spoken
   acknowledgement and the check-ins ("Still on it ...") never come. Or each turn waits
   until the companion ends. `Get-Process parley | Format-Table Id, StartTime` while Claude
   works shows which.
7. **Listeners leave at once, or pile up.** Parley tells that nobody is reading its output
   any more with a zero-byte write to stderr. If Windows answers that differently, nothing
   is ever heard, or `parley` processes stay after "voice off". `parley off` ends them all.
8. **The Windows voice fails.** The log says `tts say failed: the Windows voice: ...`. With
   an ElevenLabs key, replies are still spoken. Voices are added under Settings > Time &
   language > Speech.
9. **A Bluetooth headset sounds worse while parley listens.** It switches to call quality.
   `parley doctor` warns about this and says which microphone it chose. `input_device` in
   the config picks another one.
10. **Clicks on the strip do nothing.** `parley doctor` checks the link handler. Running
    `%LOCALAPPDATA%\parley\bin\parley-open.exe parley://switch/x/mute` should log
    `a link that is not one of the strip's was ignored`. That means the launcher works.

## Reporting a problem

Run `parley doctor --report`. It writes `parley-report.txt` in the current folder. It
contains the checks above (nothing is played or recorded), the settings you changed (keys
and commands are named, never shown) and the last 60 lines of the log. Parley never writes
what you said into the log. Your home folder is shown as `~`. Sound device names and
project folder names stay in, so read it before you attach it to an issue.

## Where things are

| What | Where |
| :-- | :-- |
| The program | `%LOCALAPPDATA%\parley\bin\parley.exe` (on your PATH), and the plugin's copy in `%LOCALAPPDATA%\parley\plugin\bin` |
| Settings | `%APPDATA%\parley\config` |
| State, the log, the session records | `%LOCALAPPDATA%\parley\state` (`parley where state`) |
| Keys | Windows Credential Manager, `parley:elevenlabs` and `parley:anthropic` (`cmdkey /list`) |
| Link handler | `HKEY_CURRENT_USER\Software\Classes\parley` |

Parley's files sit under your user profile. Its access list lets in you, SYSTEM and
Administrators, and nobody else. Parley relies on that and sets no access list of its own.
