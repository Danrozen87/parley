# Installing Parley

Parley gives Claude Code a hands-free voice mode. You talk, Claude works, and a short summary of
each reply is read back to you. This guide assumes you use Claude Code but nothing else about
your machine. Every step says how to check it. [README.md](README.md) covers how Parley works.

Plan on about ten minutes. Most of it is one build of about a minute and answering a few
questions.

## 1. Check what you have

| You need | How to check | If it is missing |
| :-- | :-- | :-- |
| A Mac (Apple Silicon or Intel), Linux, or Windows | | Linux and Windows are experimental and have not been used by a person with a real microphone and speaker; see *Linux* and *Windows* near the end of this guide. |
| Claude Code **2.1.300 or newer**, the `claude` command in a terminal | `claude --version` | Install it: https://claude.com/claude-code. Update it: `claude update`. |
| Apple's command line tools (the compiler) | `xcode-select -p` prints a path | `xcode-select --install`, then wait for it to finish. On Linux, the packages listed under *Linux* instead. |
| Rust | `cargo --version` | Not needed in advance. The installer offers to install it from rustup.rs. |
| A microphone and something to listen with | | The Mac's built-in mic and speakers work. Headphones are better, see step 5. |

**Use Claude Code in a terminal.** That can be Terminal, iTerm, Ghostty or the terminal inside VS
Code or Cursor. Parley does not work in the Claude desktop app or in the VS Code extension's chat
panel, because they run Claude Code's hooks differently.

## 2. Decide on voices (you can change this later)

Parley runs without any accounts. Keys make it sound better and react faster.

| Setup | What you get | Costs |
| :-- | :-- | :-- |
| **No keys** | The Mac's built-in voices (`say`) for speaking. Local whisper.cpp for listening, which the installer can set up (574 MB, needs [Homebrew](https://brew.sh)). Nothing leaves your Mac. | Free |
| **ElevenLabs key** (recommended) | Natural voices in 90+ languages that start speaking in about a quarter of a second, and fast, accurate transcription. If the network or your credit runs out, Parley falls back to the free setup by itself. | ElevenLabs usage. Create a key at https://elevenlabs.io (account menu, *API keys*). If you restrict the key, allow *Text to Speech*, *Speech to Text* and *Voices (read)*. |
| **Anthropic key** too (optional) | A short line within about a second of your last word that says back what it understood, step announcements rephrased in your language, and faster answers to side questions. Nothing depends on it: without one, Claude itself says what it understood and what it is doing, and side questions are answered through your Claude subscription. | A few hundred tokens of Claude Haiku per line, billed to that key. Create a key at https://console.anthropic.com. This key is separate from your Claude subscription. |

If `ANTHROPIC_API_KEY` is already set in the shell where you run Claude Code, Parley uses it and
you can skip that question.

## 3. Install

```bash
unzip parley.zip
cd parley
bash install.sh
```

The installer:

1. Builds Parley from the source in this folder (about a minute). Because it builds on your own
   machine, macOS has no unsigned download to block.
2. Copies it to `~/.local/share/parley` and links the `parley` command into `~/.local/bin`.
3. Registers the Parley plugin with Claude Code.
4. Asks whether to set up offline speech recognition. Say no if you will use ElevenLabs.
5. Runs `parley setup`, which asks for the ElevenLabs key, the Anthropic key and the language you
   speak. Press Enter to skip any of them. The keys are stored in the macOS Keychain, not in a
   file (on Linux, in the desktop keyring when there is one), and you can run `parley setup`
   again at any time.

To run the full test suite before installing, use `bash install.sh --test` (about three minutes more).

**If `parley` is "command not found"** afterwards, `~/.local/bin` is not on your PATH. Use the
full path `~/.local/bin/parley`, or add this line to `~/.zshrc` and open a new terminal:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

**If the installer says it could not register the plugin**, run these two commands inside Claude
Code:

```
/plugin marketplace add ~/.local/share/parley
/plugin install parley@parley
```

## 4. Check it

In the terminal app you use for Claude Code, run:

```bash
parley doctor
```

The first run makes macOS ask for **microphone access for that terminal app**. Allow it. If you
said no by mistake, go to *System Settings > Privacy & Security > Microphone*, switch the app on,
then restart the app.

The doctor plays a chime, speaks with each voice, and asks you to **say a full sentence**. It
then transcribes that sentence. Each line reads `ok`, `note` or `FAIL` with the reason. Fix any
`FAIL` before going on. `parley log` gives more detail.

## 5. First session

1. **Start a new Claude Code session** (`claude`). A session that was already open does not see
   the plugin.
2. Type `/parley`. You hear the go-ahead sound: talk once it has finished.
3. A pause of about a second ends your turn. The got-it sound means your words went to Claude.
4. Claude replies on screen as usual. Its lines that start with 🔊 are read aloud as it
   writes them.
5. Say "Claude, voice off", ask Claude to turn voice off, or type `/parley off`, to stop.

**The first time in a project** where VS Code is installed, Parley asks once: "Want me to open
files in VS Code as I work?" Say yes or no. It remembers the answer for that project and does not
ask again. Change it any time by saying "follow in VS Code" or "stop following", or with
`parley follow on` and `parley follow off` in the project's folder. Voice mode does not have to be
on for it to work.

**While Claude works** you can keep talking:

| Say | What happens |
| :-- | :-- |
| "By the way, what does that function do?" | A quick spoken answer. Claude keeps working. |
| "Claude, use Postgres instead." | Claude gets it at its next step. |
| "Claude, when you're done, run the tests." | Held until Claude has finished, then handed to it. |
| "Claude, stop." | Claude halts at its next step and says where it got to. |

Each is confirmed aloud. For five seconds after that, "no, now", "cancel" or "continue" changes
your mind. A sentence without "Claude" or "by the way" reaches Claude while it works only when a
small model on your subscription reads it as meant for Claude; with `wake = work` it never does.

What the sounds mean and the rest of the details are under *Using it* in the README.

**Bluetooth headphones.** When a headset's own mic is in use, macOS switches it to phone-call
sound quality. If a wireless headset is your default input, Parley listens on the Mac's built-in
mic instead, so the headset keeps its full sound. `parley status` shows which mic it picked and
why.

**Approving things by voice.** Claude Code labels spoken input as not typed by you. In *auto*
permission mode, its safety check may block an action you approved by voice, such as installing
or committing. When that happens, type the approval.

Claude Code's own prompts are read aloud and take a spoken answer: "yes", "no" or "yes, always"
for a permission, "yes" or what to change for a plan, "the second one" or your own words for a
choice. The prompt stays on screen and the keyboard works as before. A command that is hard to
undo needs "yes, run it". `approve_by_voice = off` turns this off.

## 6. Settings you are likely to change

Settings live in `~/.config/parley/config`. [config.example](config.example) lists every option
with its default. Changes apply from the next turn, with no restart.

| Setting | Example | What it does |
| :-- | :-- | :-- |
| `voice` | `voice = JBFqnCBsd6RMkjVDRZzb` | Which ElevenLabs voice speaks. `parley voices` lists the ones your key can use. |
| `lang` | `lang = auto` | `auto` follows the language you speak. Fix it with `en`, `sv`, `de`, `fr` or `es`. |
| `input_device` | `input_device = USB` | Use a specific microphone. Part of its name is enough. |
| `end_extra_ms` | `end_extra_ms = 1000` | Extra silence before any pause ends your turn, 800 by default. Raise it if Parley cuts you off mid-sentence. `0` is the fastest. |
| `end_silence_ms` | `end_silence_ms = 1400` | The fixed pause that ends your turn when the words do not say. `end_extra_ms` is added to it. |
| `wake` | `wake = work` | `smart` (default): while Claude works, a sentence without its name is looked at by a small model on your subscription and reaches Claude if it was meant for it. `work`: the name is required while Claude works. `always`: before everything you say, useful with a podcast on. |
| `stt_live` | `stt_live = off` | Go back to ending your turn on a fixed pause (`end_silence_ms` plus `end_extra_ms`) instead of when your sentence is complete. |
| `ack`, `narrate_tools`, `heartbeat` | `heartbeat = off` | Turn off the spoken acknowledgement, the step announcements or the spoken check-in. |
| `waiting` | `waiting = loop` | A sound under the work: `off` (default), `loop`, `pulse`, or `auto`. |
| `approve_by_voice`, `ask_wait_s` | `ask_wait_s = 90` | Answer prompts by voice, and how long Parley waits for the answer. |
| `plan_accept` | `plan_accept = acceptEdits` | After a spoken yes to a plan, let edits through without further approval. |
| `tick`, `receipts` | `tick = off` | Turn off the tick as you start talking while Claude works, or the spoken confirmations. |
| `aside` | `aside = off` | Who answers "by the way" questions: `auto`, `api`, `claude`, or `off`. |
| `follow` | `follow = off` | For projects not decided yet: `ask` once by voice (the default), `on`, or `off`. |
| `vscode_cmd` | `vscode_cmd = cursor` | The editor's command, if it is not VS Code's `code`. |
| `api_base` | `api_base = https://api.eu.residency.elevenlabs.io` | ElevenLabs EU data residency. |
| `stt` | `stt = whisper` | Keep all audio on your Mac. Needs the offline setup from step 3. |

## Privacy in one paragraph

The microphone is open while voice mode is on. A session's listener closes it after 30 minutes
without a turn, but the standby (on by default) then keeps it open for every session with voice
mode on or asleep, for up to eight hours after you last used Parley; `parley off` closes it, and
`standby = off` keeps it closed between listeners. With ElevenLabs, everything said while Parley listens goes to ElevenLabs to be transcribed,
including speech that turns out not to be meant for Claude. With an Anthropic key, what you said
to Claude and short descriptions of Claude's tool calls go to Anthropic under that key. A "by the
way" question goes to Anthropic together with the recent part of the session: under your key if
you have one, otherwise through your own Claude Code login. Follow in VS Code sends nothing
anywhere. While voice mode is on, each session is kept in full in Parley's state directory,
readable by you alone, for seven days: every sentence it transcribed (also those not meant for
Claude), every prompt you typed, every message of Claude's with the lines read aloud, what Parley
said, and the switches. Say "forget what you heard" or run `parley record wipe` to wipe it, or set
`record = off` to keep none; `parley record export` prints it. A recap ("recap") sends the whole
session to Anthropic through your Claude Code login, and a question about a project nobody has
open ("in the shop repo, ...") starts a read-only Claude in that folder. Keys never appear on a
command line. Details, route by route, are under *Privacy and safety* in the README.

## Linux

Experimental: not yet used by a person with a real microphone on Linux.
[docs/linux.md](docs/linux.md) is the getting-started page: what was checked, what was not,
and the ten likeliest problems. The same `install.sh` builds and installs Parley on Linux. It
needs a C compiler, pkg-config, the ALSA and OpenSSL headers and curl:

```bash
sudo apt install build-essential pkg-config libasound2-dev libssl-dev curl   # Debian, Ubuntu
sudo dnf install gcc pkgconf-pkg-config alsa-lib-devel openssl-devel curl    # Fedora
sudo pacman -S --needed base-devel pkgconf alsa-lib openssl curl             # Arch (untested)
```

Optional, each for one thing:

| Package | What it gives you |
| :-- | :-- |
| `espeak-ng` | A voice with no account and no network, in place of the Mac's `say`. It sounds robotic; with an ElevenLabs key it is only the fallback. |
| `libsecret-tools` (`secret-tool`) | Keys kept in the desktop keyring (GNOME Keyring, KWallet) instead of the config file. `api_key_cmd` then reads `parley key get elevenlabs`. |
| `xdg-utils` (`xdg-mime`) | The strip's labels as clickable links: the installer registers Parley for `parley://` links. |
| whisper.cpp | Offline speech recognition, as on a Mac. There is no package the installer can fetch: build it from https://github.com/ggml-org/whisper.cpp so that `whisper-cli` is on your PATH. |

What is different from a Mac:

- **Headphones cannot be told from loudspeakers.** PipeWire and PulseAudio show Parley one
  output and do not say whether headphones or a Bluetooth headset are behind it. Parley treats
  it as loudspeakers, so talking over the voice and the waiting loop are off. If you wear
  headphones, set `headphones = on`. `parley status` and `parley doctor` say this.
- **The microphone is the sound system's default input.** Choose it in your sound settings, or
  name it with `input_device`. A headset's microphone is not swapped for a built-in one, because
  the sound system does not say which is which.
- **Follow in VS Code** always uses the `code` command, which may bring VS Code to the front.
  Only macOS can open a file behind the window you are in.
- **Microphone access** needs no permission dialog. If the doctor hears pure silence, check that
  the input is not muted (`pavucontrol`, or `wpctl status` with PipeWire).

What was verified on Linux for 2.5.0: the whole test suite passed in a Debian container (the
`rust` image, arm64) with no sound device. The tests stand in for the microphone, the speaker,
`espeak-ng`, `secret-tool` and every other outside program. In the same kind of container,
`install.sh` built and installed Parley, registered the link handler (`xdg-mime` named it, and
`desktop-file-validate` passed it), the installed `parley url` switched a session and refused a
bad link, `parley doctor` reported the missing sound device and voice, and `uninstall.sh`
removed it all. The CI workflow (`.github/workflows/ci.yml`) runs the same suite on GitHub's
`ubuntu-latest` (x86_64). Not verified: a real microphone and speakers, the
device names PipeWire and PulseAudio report, `espeak-ng` and `secret-tool` themselves, Claude
Code and its plugin registration on Linux, and a click on a link in a real terminal.

## Windows

Experimental: not yet run on a Windows PC by a person. Every part has a Windows
implementation; it compiles, and its tests run on GitHub's `windows-latest`. Claude Code's own
handling of hooks on Windows has not been observed. [docs/windows.md](docs/windows.md) is the
getting-started page: what was checked, what was not, Smart App Control and antivirus, and the
ten likeliest problems with what `parley log` says for each.

You need Rust (https://rustup.rs) and Microsoft's C++ build tools ("Build Tools for Visual
Studio" with "Desktop development with C++"), which Rust uses to link on Windows; the installer
says so if either is missing. Then, in PowerShell in the unzipped folder:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1          # add -Test to run the tests first
```

It builds Parley, installs it under `%LOCALAPPDATA%\parley`, adds `%LOCALAPPDATA%\parley\bin`
to your PATH, registers the `parley://` links of the control strip for your user, and registers
both Claude Code plugins. Settings are in `%APPDATA%\parley\config`; keys go to the Windows
Credential Manager.

**Unsigned binaries.** Parley is built on your PC, so there is no downloaded program for
SmartScreen to warn about. The scripts in the zip are marked as downloaded, and PowerShell's
default policy refuses such scripts: `-ExecutionPolicy Bypass` in the command above is for that
(or run `Get-ChildItem -Recurse | Unblock-File` in the folder once). A Parley binary built
somewhere else and copied over would meet SmartScreen's "Windows protected your PC", since it is
not signed. Smart App Control (Windows 11) blocks every unsigned program when it
is on, including one you built yourself, and Parley is not signed: with it on, Parley will not
run. docs/windows.md says more.

What is different from a Mac: the built-in voice is Windows' own (add voices under Settings >
Time & language > Speech); a click on the strip's labels is ctrl+click in Windows Terminal, which
warns about the `parley://` scheme unless it is listed in its `safeUriSchemes` setting (Parley
does not change your terminal's settings); microphone access is the switch "Let desktop apps
access your microphone", which `parley doctor` reads; offline recognition needs whisper.cpp
built and on your PATH by you.

To remove it: `powershell -ExecutionPolicy Bypass -File uninstall.ps1` removes everything the
installer did and the keys in Credential Manager; add `-Purge` to remove your settings too.

## Removing it

```bash
bash uninstall.sh           # removes Parley, keeps settings and keys
bash uninstall.sh --purge   # also deletes settings and the stored keys
```

## When something is wrong

Run `parley doctor`, then `parley log`. The README has a troubleshooting table with the common
cases: no microphone access, being cut off, reacting to the wrong voices, and silence after you
speak.
