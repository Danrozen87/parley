# Parley on Linux

**macOS is supported. Linux is experimental: nobody has yet held a whole voice conversation
with parley on Linux.** It builds, its whole test suite passes, and its parts have been
checked on one real desktop (below). If you try it, `parley doctor` is where to start, and
`parley doctor --report` writes the file to attach to an issue.

## What has been checked, and what has not

- **The test suite:** CI runs it on GitHub's `ubuntu-latest`, where a failure blocks, and
  it was once run by hand in a Debian container (`rust:latest`, arm64, no sound device),
  where it passed. Files stand in for the microphone and the speaker there, and small
  stand-in programs for `claude`, `espeak-ng` and `secret-tool`.
- **The installer:** `.github/linux-install-check.sh` runs `install.sh` in fresh Debian,
  Ubuntu and Fedora images, as a first-time user would. It checks the message for missing
  build tools, the install, the shared libraries, `parley doctor` with files for the sound
  devices, the link handler and `parley doctor --report`. CI runs it in all three images on
  every push to `main`, every pull request and once a week.
- **One real desktop:** Bazzite 44 (Fedora, KDE Plasma on Wayland, PipeWire, x86_64), in
  December 2026. `install.sh` and the test suite passed. An ElevenLabs line was played
  through PipeWire, captured from the output and transcribed correctly by ElevenLabs and by
  whisper.cpp. The key was stored in the KDE keyring and read back. Claude Code had the
  plugin installed, and its hooks reached parley.
- **Never tried:** a spoken conversation from `/parley` to "voice off", PulseAudio, Bluetooth
  headsets, the GNOME keyring, clicks on the strip's links in a real terminal, Arch Linux.

## Requirements

- A 64-bit distribution with `apt` (Debian, Ubuntu), `dnf` (Fedora) or `pacman` (Arch). The
  installer and `parley doctor` give the exact command for these three.
- Claude Code 2.1.300 or later.
- To build:
  - Debian, Ubuntu: `sudo apt install build-essential pkg-config libasound2-dev libssl-dev curl`
  - Fedora: `sudo dnf install gcc pkgconf-pkg-config alsa-lib-devel openssl-devel curl`
  - Arch: `sudo pacman -S --needed base-devel pkgconf alsa-lib openssl curl`
  
  The installer offers to install Rust if it is missing.
- On an image-based Fedora (Silverblue, Kinoite, Bazzite, Bluefin), `dnf` cannot install
  anything on the system. If only the ALSA headers are missing, the installer fetches them
  from Fedora's own package, checks its signature and keeps them in `~/.cache/parley`: no
  root and no restart. For anything else it gives the `rpm-ostree` command.
- To run: ALSA's library and OpenSSL (the packages above bring both), and `curl`. Every call
  to ElevenLabs and Anthropic goes through `curl`.
- Sound: parley plays and records through ALSA. On a desktop with PipeWire or PulseAudio,
  ALSA needs its plugin to reach the sound server. Most desktops install it already. If
  `parley doctor` warns about it: `pipewire-alsa` (apt, dnf, pacman); for PulseAudio,
  `libasound2-plugins`, `alsa-plugins-pulseaudio` or `alsa-plugins`.
- Optional:
  - `espeak-ng`: the offline voice, in place of the Mac's `say`. It sounds robotic. Without
    it, and without an ElevenLabs key, replies are silent. Piper is not supported.
  - `secret-tool` (`libsecret-tools` on Debian and Ubuntu, `libsecret` elsewhere): keys in
    the desktop keyring. `api_key_cmd` then reads `parley key get elevenlabs`.
  - `xdg-utils`: clickable links on the strip.
  - whisper.cpp (`whisper-cli`): offline recognition, and a standby that stays on your
    computer. With [Homebrew](https://brew.sh) the installer offers to install it. Without,
    build it from https://github.com/ggml-org/whisper.cpp so that `whisper-cli` is on your
    PATH.

## Install

    bash install.sh

This builds parley and installs it under `~/.local/share/parley`, with `parley` in
`~/.local/bin`. It registers the Claude Code plugins and the `parley://` link handler
(`~/.local/share/applications/parley-url.desktop`, through `xdg-mime`). It asks for your
keys (`parley setup`). At the end it names any optional piece that is missing, with the
command to install it. `bash uninstall.sh` removes it; `--purge` also removes your settings
and the stored keys.

**Keys.** `parley setup` stores them in the desktop keyring when `secret-tool` is there.
Otherwise they go in `~/.config/parley/config`, readable by you alone. You can instead give
a command that prints the key, such as `api_key_cmd = pass show elevenlabs`.

## First run

1. In the terminal where you run Claude Code: `parley doctor`. First it says what it found:
   the distribution, the session (Wayland or X11) and the sound server, whether ALSA
   reaches it, your default input and output with their formats, and the programs parley
   uses. Then it plays a chime, speaks with each voice, records one sentence and
   transcribes it. Last it checks Claude Code: found, logged in, the plugin installed, and
   the hooks starting this `parley`. Then the standby, and the link handler.
2. In Claude Code: `/parley`. Talk. Say "Claude, voice off" when you are done.

Add `trace = on` to `~/.config/parley/config` and restart Claude Code. `parley log` then also
says when each hook began and how it ended.

**Wayland or X11** makes no difference to parley itself: it uses no window. The strip's
links go from your terminal to `xdg-open` and on to parley's handler. That works the same
on both, in a terminal that opens links (most open them with ctrl+click). A terminal
installed as a Flatpak or a Snap runs in a sandbox. Parley started from it may not reach the
sound server, the keyring or Claude Code, and `parley doctor` says so. Use a terminal from
your distribution's own packages.

## What is different from a Mac

- **Headphones cannot be told from loudspeakers.** PipeWire and PulseAudio show parley one
  output and do not say what is behind it. Parley treats it as loudspeakers, so talking over
  the voice and the waiting loop are off. Set `headphones = on` if you wear headphones.
- **The microphone is the sound system's default input.** Choose it in your sound settings,
  or name it with `input_device`. A headset's microphone is not swapped for a built-in one,
  because the sound system does not say which is which.
- **Microphone access** needs no permission dialog.
- **A noisy room can keep your turn open.** A sensitive microphone may pick up enough noise
  that the pause after your words is never heard as one; `parley doctor` then reports far
  more speech than you spoke. Lower the input level, or use a noise-suppressed source
  (PipeWire's echo-cancel module makes one) and name it with `input_device`.
- **Follow in VS Code** always uses the `code` command, which may bring VS Code to the
  front. Only macOS can open a file behind the window you are in.
- **"Claude, open shop"** cannot open a terminal on a work job yet: parley says so.
  `claude attach <id>` (the id is in `claude agents`) opens it by hand. The same goes for
  "open Claude in shop" and a new project asked for with "open it in my terminal".
- **The standby at login** (`parley login on`) is a systemd user unit,
  `~/.config/systemd/user/parley-standby.service`, that runs `parley standby always`; there
  is no menu bar item. `systemctl --user status parley-standby` shows it, `parley login off`
  stops it and removes the unit. It needs whisper-cli and its model. It starts with your
  user's systemd manager, after PipeWire or PulseAudio where those are user services, and
  reaches the microphone through the same sound server your desktop uses. Not checked: a
  machine where the sound server runs only inside the graphical session, or where systemd
  starts your user manager at boot (`loginctl enable-linger`), before any sound server; the
  standby then retries the microphone every half minute at most. It is restarted 30 seconds
  after it ends, five times in ten minutes at most, and not after `parley off`. A `parley off`
  holds for ten minutes for a standby that starts after it, so one given during those 30
  seconds holds too; logging in again within those ten minutes leaves it off until `parley
  login on`. With no session open only the name itself opens a request (never "cloud" or "I'm
  back"), and one request is at most 30 seconds of sound. If the parley binary's path has a
  line break in it, `parley login on` refuses; `%` and `$` in it are escaped for systemd.

## The ten likeliest problems

1. **The build stops at the start.** `install.sh` says "the build needs ...". It names the
   missing packages and the command for your system.
2. **`parley` does not start:** "error while loading shared libraries: libasound.so.2" (or
   `libssl.so.3`). The runtime library is missing, for example after a minimal install.
   Install `libasound2` (`libasound2t64` on Ubuntu 24.04 and later), `alsa-lib` or
   `openssl`. If it began after a system upgrade, OpenSSL's version changed: run
   `install.sh` again.
3. **The microphone hears nothing, or nothing plays.** `parley doctor` warns that ALSA does
   not reach PipeWire or PulseAudio. Install the plugin it names. Check that the input is
   not muted: `wpctl status`, or `pavucontrol`. Your user may also need the `audio` group on
   systems without a sound server.
4. **No voice without a key.** `parley doctor` says "no offline voice (espeak-ng)". Install
   it with the command it gives.
5. **A sandboxed terminal.** `parley doctor` warns about Flatpak or Snap. Microphone, keyring
   or `claude` cannot be reached from there.
6. **No hook runs.** `/parley` gets a text answer, but nothing is read aloud. `parley doctor`
   checks that the hooks start a `parley` that answers. If they do, `claude --debug` shows
   what Claude Code did with them.
7. **Keys are not found.** The log has `a key command failed`. `secret-tool` needs an
   unlocked keyring, and on a headless machine there is none: put the key in the config,
   or set `api_key_cmd`.
8. **The strip's labels cannot be clicked.** `parley doctor` checks the link handler. Without
   `xdg-utils` nothing is registered. Install it and run `install.sh` again. Every switch
   also works by voice.
9. **A Bluetooth headset sounds worse while parley listens.** It switches to call quality.
   `parley doctor` warns about it and says which microphone it chose. `input_device` picks
   another one.
10. **The standby sends short utterances to ElevenLabs.** Without whisper-cli it listens
    through the cloud for a limited time after you last used parley (`parley status` says
    how long). Install whisper.cpp, or set `standby = off`.

## Reporting a problem

Run `parley doctor --report`. It writes `parley-report.txt` in the current directory. It
contains the checks above (nothing is played or recorded), the settings you changed (keys
and commands are named, never shown) and the last 60 lines of the log. Parley never writes
what you said into the log. Your home directory is shown as `~`. Sound device names and
project folder names stay in, so read it before you attach it to an issue.

## Where things are

| What | Where |
| :-- | :-- |
| The program | `~/.local/share/parley/plugin/bin/parley`, linked from `~/.local/bin/parley` |
| Settings | `~/.config/parley/config` (or `$XDG_CONFIG_HOME/parley`) |
| State, the log, the session records | `~/.local/state/parley` (or `$XDG_STATE_HOME/parley`), private to you |
| Keys | the desktop keyring (service `parley`), or the config file |
| Link handler | `~/.local/share/applications/parley-url.desktop` |
