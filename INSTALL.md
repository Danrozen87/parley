# Installing Parley

Parley gives Claude Code a hands-free voice mode. You talk, Claude works, and the outcome is
read back to you. This guide assumes you use Claude Code but nothing else about your machine,
and every step says how to check it. What to say once it runs is in the
[manual](https://danrozen87.github.io/parley/); how it works is in the [README](README.md).

Plan on about ten minutes. Most of it is one build of about a minute and answering a few
questions.

This guide is for a Mac. On Linux and Windows, which are experimental, follow
[docs/linux.md](docs/linux.md) or [docs/windows.md](docs/windows.md) instead.

## 1. Check what you have

| You need | How to check | If it is missing |
| :-- | :-- | :-- |
| A Mac, Apple Silicon or Intel | | |
| Claude Code **2.1.300 or newer**, the `claude` command in a terminal | `claude --version` | Install it: https://claude.com/claude-code. Update it: `claude update`. |
| Apple's command line tools (the compiler) | `xcode-select -p` prints a path | `xcode-select --install`, then wait for it to finish. |
| Rust | `cargo --version` | Not needed in advance. The installer offers to install it from rustup.rs. |
| A microphone and something to listen with | | The Mac's built-in mic and speakers work. Headphones are better: with them you can talk over the voice. |

**Use Claude Code in a terminal.** That can be Terminal, iTerm, Ghostty or the terminal inside VS
Code or Cursor. Parley does not work in the Claude desktop app or in the VS Code extension's chat
panel, because they run Claude Code's hooks differently.

## 2. Decide on voices (you can change this later)

Parley runs without any accounts. Keys make it sound better and react faster.

| Setup | What you get | Costs |
| :-- | :-- | :-- |
| **No keys** | The Mac's built-in voices (`say`) for speaking. Local whisper.cpp for listening, which the installer can set up (574 MB, needs [Homebrew](https://brew.sh)). Nothing leaves your Mac. | Free |
| **ElevenLabs key** (recommended) | Voices in 90+ languages that start speaking in about a quarter of a second, and ElevenLabs' Scribe for transcription. If the network or your credit runs out, Parley falls back to the free setup by itself. | ElevenLabs usage. Create a key at https://elevenlabs.io (account menu, *API keys*). If you restrict the key, allow *Text to Speech*, *Speech to Text* and *Voices (read)*. |
| **Anthropic key** too (optional) | A short line within about a second of your last word that says back what it understood, step announcements in your language, and faster answers to side questions. Nothing depends on it: without one, Claude itself says what it understood and what it is doing, and side questions are answered through your Claude subscription. | A few hundred tokens of Claude Haiku per line, billed to that key. Create a key at https://console.anthropic.com. This key is separate from your Claude subscription. |

If `ANTHROPIC_API_KEY` is already set in the shell where you run Claude Code, Parley uses it and
you can skip that question.

## 3. Install

Download `parley.zip` from https://github.com/Danrozen87/parley/releases, then:

```bash
unzip parley.zip
cd parley
bash install.sh
```

The installer:

1. Builds Parley from the source in this folder (about a minute). Because it builds on your own
   machine, macOS has no unsigned download to block.
2. Copies it to `~/.local/share/parley` and links the `parley` command into `~/.local/bin`.
3. Builds the small helper app that makes the control strip's labels clickable.
4. Registers Parley's two Claude Code plugins.
5. Asks whether to set up offline speech recognition. Say no if you will use ElevenLabs.
6. The first time, runs `parley setup`, which asks for the ElevenLabs key, the Anthropic key and
   the language you speak. Press Enter to skip any of them. The keys are stored in the macOS
   Keychain, not in a file, and you can run `parley setup` again at any time.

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

You can keep talking while Claude works, and Claude Code's prompts are read aloud and answered
by voice. The [manual](https://danrozen87.github.io/parley/) has what to say for each.

**The first time in a project** where VS Code is installed, Parley asks once: "Want me to open
files in VS Code as I work?" Say yes or no. It remembers the answer for that project. Change it
any time by saying "follow in VS Code" or "stop following", or with `parley follow on` and
`parley follow off` in the project's folder. It works with voice mode off too. For Cursor, set
`vscode_cmd = cursor`.

**Bluetooth headphones.** When a headset's own mic is in use, macOS switches it to phone-call
sound quality. If a wireless headset is your default input, Parley listens on the Mac's built-in
mic instead, so the headset keeps its full sound. `parley status` shows which mic it picked and
why.

**Approving things by voice.** Claude Code labels spoken input as not typed by you. In *auto*
permission mode, its safety check may block an action you approved by voice, such as installing
or committing. When that happens, type the approval.

## 6. Settings you may want now

Settings live in `~/.config/parley/config`, and changes apply from the next turn, with no
restart. The ones people change first:

| Setting | Example | What it does |
| :-- | :-- | :-- |
| `voice` | `voice = JBFqnCBsd6RMkjVDRZzb` | Which ElevenLabs voice speaks. `parley voices` lists the ones your key can use. |
| `lang` | `lang = auto` | `auto` follows the language you speak. Fix it with `en`, `sv`, `de`, `fr` or `es`. |
| `input_device` | `input_device = USB` | Use a specific microphone. Part of its name is enough. |
| `end_extra_ms` | `end_extra_ms = 1000` | Extra silence before any pause ends your turn, 800 by default. Raise it if Parley cuts you off mid-sentence. `0` is the fastest. |
| `stt` | `stt = whisper` | Keep all audio on your Mac. Needs the offline setup from step 3. |
| `api_base` | `api_base = https://api.eu.residency.elevenlabs.io` | ElevenLabs EU data residency. |

The manual's *Settings worth knowing* explains the rest that matter in use;
[config.example](config.example) lists every option with its default.

## Privacy, before you start

The microphone is open while voice mode is on. When a session stops listening, the standby
(on by default) keeps it open for every session with voice mode on or asleep, for up to eight
hours after you last used Parley; `parley off` closes it, and `standby = off` keeps it closed
between listeners. Nothing listens before you open a session unless you run `parley login
on`, which starts the standby at login; it needs the offline setup from step 3 and sends
nothing while it waits for the name. With ElevenLabs, everything said while Parley listens goes to ElevenLabs to
be transcribed, including speech not meant for Claude. While voice mode is on, each session is
kept in full in Parley's state directory, readable by you alone, for seven days; say "forget
what you heard" or run `parley record wipe` to delete it, or set `record = off`. The manual's
*Privacy* section has the rest, and the README lists what is sent, route by route.

## Removing it

```bash
bash uninstall.sh           # removes Parley, keeps settings and keys
bash uninstall.sh --purge   # also deletes settings and the stored keys
```

## When something is wrong

Run `parley doctor`, then `parley log`. The README's troubleshooting table has the common
cases: no microphone access, being cut off, reacting to the wrong voices, and silence after you
speak.
