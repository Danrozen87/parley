#!/usr/bin/env bash
# parley installer.
#
# Builds the engine from source on this machine (about a minute), installs it under
# ~/.local/share/parley, and registers the Claude Code plugin. Safe to run again: it
# replaces the previous install and keeps your settings.
#
#   bash install.sh           install or upgrade
#   bash install.sh --test    also run the full test suite on this machine first

set -euo pipefail
cd "$(dirname "$0")"

DEST="$HOME/.local/share/parley"
BIN="$HOME/.local/bin"
MODEL="ggml-large-v3-turbo-q5_0.bin"
MODEL_URL="https://huggingface.co/ggerganov/whisper.cpp/resolve/main/$MODEL"
MODEL_SHA1="e050f7970618a659205450ad97eb95a18d69c9ee"

step() { printf '\n==> %s\n' "$*"; }
warn() { printf '    note: %s\n' "$*"; }
die() { printf '\nerror: %s\n' "$*" >&2; exit 1; }
ask() { # ask "question" <answer on Enter> <answer when nobody is at the terminal>
  local reply="$3"
  if [ -t 0 ]; then
    read -r -p "$1 " reply || true
    reply="${reply:-$2}"
  fi
  case "$reply" in y* | Y*) return 0 ;; *) return 1 ;; esac
}

# The command that installs packages here, by their names in each family: apt (Debian,
# Ubuntu), dnf (Fedora), pacman (Arch). All three when none of them is found.
pkgs() { # pkgs "<apt names>" "<dnf names>" "<pacman names>"
  if [ -e /run/ostree-booted ] && command -v rpm-ostree >/dev/null 2>&1; then echo "sudo rpm-ostree install $2   (then restart the computer)"
  elif command -v apt-get >/dev/null 2>&1; then echo "sudo apt install $1"
  elif command -v dnf >/dev/null 2>&1; then echo "sudo dnf install $2"
  elif command -v pacman >/dev/null 2>&1; then echo "sudo pacman -S --needed $3"
  else printf 'one of\n      Debian, Ubuntu:  sudo apt install %s\n      Fedora:          sudo dnf install %s\n      Arch:            sudo pacman -S --needed %s' "$1" "$2" "$3"
  fi
}

# Fedora's image-based systems (Silverblue, Kinoite, Bazzite, Bluefin) have the ALSA library
# but not its headers, and /usr is read-only. The headers of exactly the installed version
# are taken from Fedora's own package, its signature checked, into a folder of the user's:
# no root, no layered package, no restart. Kept until the system's ALSA changes.
alsa_headers() {
  local tool ver dir work pc
  [ -e /run/ostree-booted ] || return 1
  for tool in dnf rpm rpm2cpio cpio; do command -v "$tool" >/dev/null 2>&1 || return 1; done
  ver="$(rpm -q --qf '%{VERSION}-%{RELEASE}.%{ARCH}\n' "alsa-lib.$(uname -m)" 2>/dev/null)" || return 1
  dir="${XDG_CACHE_HOME:-$HOME/.cache}/parley/alsa-lib-devel-$ver"
  if [ ! -f "$dir/usr/lib64/pkgconfig/alsa.pc" ]; then
    step "Fetching the ALSA headers ($ver) from Fedora, for the build only"
    work="$(mktemp -d)"
    if ! (
      cd "$work" || exit 1
      dnf download --destdir="$work" "alsa-lib-devel-$ver" >/dev/null 2>&1 || exit 1
      LC_ALL=C rpm -K ./*.rpm | grep 'signatures OK' >/dev/null || exit 1
      mkdir root && cd root && rpm2cpio ../*.rpm | cpio -idm --quiet || exit 1
      ln -sf /usr/lib64/libasound.so.2 usr/lib64/libasound.so
      pc=usr/lib64/pkgconfig/alsa.pc
      sed "s|^prefix=.*|prefix=$dir/usr|; s|^exec_prefix=.*|exec_prefix=\${prefix}|; s|^libdir=.*|libdir=\${prefix}/lib64|; s|^includedir=.*|includedir=\${prefix}/include|" "$pc" >"$pc.new" && mv "$pc.new" "$pc"
    ); then
      rm -rf "$work"
      return 1
    fi
    mkdir -p "$(dirname "$dir")"
    rm -rf "$(dirname "$dir")"/alsa-lib-devel-*
    mv "$work/root" "$dir"
    rm -rf "$work"
  fi
  export PKG_CONFIG_PATH="$dir/usr/lib64/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
}

OS="$(uname -s)"
case "$OS" in
  Darwin) xcode-select -p >/dev/null 2>&1 || die "Apple's command line tools are needed to build. Run:  xcode-select --install  then run this script again." ;;
  Linux)
    # The build needs a C compiler, pkg-config, the ALSA and OpenSSL headers, and curl
    # (for Rust's installer here, and for every call parley makes to ElevenLabs and Anthropic).
    missing=""
    command -v cc >/dev/null 2>&1 || missing="$missing a C compiler,"
    command -v pkg-config >/dev/null 2>&1 || missing="$missing pkg-config,"
    pkg-config --exists alsa 2>/dev/null || { alsa_headers && pkg-config --exists alsa 2>/dev/null; } || missing="$missing the ALSA headers,"
    pkg-config --exists openssl 2>/dev/null || missing="$missing the OpenSSL headers,"
    command -v curl >/dev/null 2>&1 || missing="$missing curl,"
    if [ -n "$missing" ]; then
      die "the build needs${missing%,}. Install them with
    $(pkgs "build-essential pkg-config libasound2-dev libssl-dev curl" "gcc pkgconf-pkg-config alsa-lib-devel openssl-devel curl" "base-devel pkgconf alsa-lib openssl curl")
then run this script again."
    fi
    ;;
  MINGW* | MSYS* | CYGWIN*) die "on Windows, run install.ps1 in PowerShell instead: powershell -ExecutionPolicy Bypass -File install.ps1" ;;
  *) die "parley runs on macOS, Linux and Windows. $OS is not supported." ;;
esac

# ── Rust ──────────────────────────────────────────────────────────────────────────────
command -v cargo >/dev/null 2>&1 || { [ -x "$HOME/.cargo/bin/cargo" ] && export PATH="$HOME/.cargo/bin:$PATH"; } || true
if ! command -v cargo >/dev/null 2>&1; then
  echo "parley is built from source, which needs the Rust toolchain (a one-time install, about a minute)."
  ask "Install Rust now with the official installer from rustup.rs? [Y/n]" y n || die "Install Rust from https://rustup.rs, then run this script again."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  export PATH="$HOME/.cargo/bin:$PATH"
fi

# ── Build ─────────────────────────────────────────────────────────────────────────────
step "Building parley ($(cargo --version))"
(cd engine && cargo build --release --locked)
if [ "${1:-}" = "--test" ]; then
  step "Running the test suite on this machine"
  (cd engine && cargo test --release --locked)
fi

# ── Install ───────────────────────────────────────────────────────────────────────────
step "Installing to $DEST"
mkdir -p "$DEST" "$BIN"
rm -rf "$DEST/plugin.new"
cp -R plugin "$DEST/plugin.new"
mkdir -p "$DEST/plugin.new/bin"
cp engine/target/release/parley "$DEST/plugin.new/bin/parley"
chmod 755 "$DEST/plugin.new/bin/parley"
# Swap whole directories by rename: a listener that is running right now keeps its old
# binary, and a signed binary is never overwritten in place.
rm -rf "$DEST/plugin.old"
[ -d "$DEST/plugin" ] && mv "$DEST/plugin" "$DEST/plugin.old"
mv "$DEST/plugin.new" "$DEST/plugin"
rm -rf "$DEST/plugin.old" "$DEST/.claude-plugin" "$DEST/plugin-spoken"
cp -R plugin-spoken "$DEST/plugin-spoken"
cp -R .claude-plugin "$DEST/.claude-plugin"
ln -sf "$DEST/plugin/bin/parley" "$BIN/parley"
"$DEST/plugin/bin/parley" version

# ── The click helper ──────────────────────────────────────────────────────────────────
# The control strip's labels are links (parley://switch/...). On macOS a small app, with no
# window and no Dock icon, is what the system hands them to; on Linux the desktop's handler
# for the parley scheme. Both pass the link to `parley url`. Without them the strip still
# shows the state, and the voice still works every switch.
if [ "$OS" = Linux ]; then
  step "Registering the link handler"
  APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  mkdir -p "$APPS"
  sed "s|^Exec=parley |Exec=\"$BIN/parley\" |" clicks/parley-url.desktop >"$APPS/parley-url.desktop"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" >/dev/null 2>&1 || true
  if command -v xdg-mime >/dev/null 2>&1 && xdg-mime default parley-url.desktop x-scheme-handler/parley >/dev/null 2>&1; then
    echo "    a click on the strip's labels works (in terminals that open links)"
  else
    warn "xdg-mime was not found: the strip's labels will not be clickable (the voice works every switch). $(pkgs xdg-utils xdg-utils xdg-utils), then run this script again."
  fi
elif command -v swiftc >/dev/null 2>&1; then
  step "Building the click helper"
  APP="$DEST/Parley.app"
  pkill -f "$APP/Contents/MacOS/Parley" 2>/dev/null || true
  rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS"
  cp clicks/Info.plist "$APP/Contents/Info.plist"
  if swiftc -O -o "$APP/Contents/MacOS/Parley" clicks/Parley.swift clicks/Bridge.swift 2>/dev/null; then
    codesign -f -s - "$APP" >/dev/null 2>&1 || true
    /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP" >/dev/null 2>&1 || true
    echo "    command-click on the strip's labels works"
    # With `parley login on`, the app also listens from login: the new one takes over now.
    # macOS may ask again whether Parley may use the microphone, since the app was rebuilt.
    if [ -f "$HOME/Library/LaunchAgents/dev.parley.bridge.plist" ]; then
      launchctl kickstart -k "gui/$(id -u)/dev.parley.bridge" >/dev/null 2>&1 || true
      echo "    the standby at login was started again with the new app"
    fi
  else
    rm -rf "$APP"
    warn "could not build the click helper; the strip shows the state, and the voice works the switches"
  fi
else
  warn "no Swift compiler (xcode-select --install): the strip's labels will not be clickable"
fi

# ── Claude Code plugin ────────────────────────────────────────────────────────────────
if command -v claude >/dev/null 2>&1; then
  step "Registering the Claude Code plugin"
  IFS=. read -r major minor patch <<<"$(claude --version 2>/dev/null | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -1)"
  if [ -n "${patch:-}" ] && [ $((major * 1000000 + minor * 1000 + patch)) -lt 2001300 ]; then
    warn "Claude Code $major.$minor.$patch is older than 2.1.300, which parley's hooks were written for. Update it with: claude update"
  fi
  claude plugin marketplace add "$DEST" >/dev/null 2>&1 || claude plugin marketplace update parley >/dev/null 2>&1 || true
  claude plugin install parley@parley >/dev/null 2>&1 || true
  # The second, tiny add-on draws what you said aloud as a box of its own in the conversation.
  claude plugin install parley-spoken@parley >/dev/null 2>&1 || true
  # Not `grep -q`: it stops reading at the first match, and with pipefail a `claude` that
  # was still writing would then count as a failure.
  if claude plugin list 2>/dev/null | grep parley >/dev/null; then
    echo "    parley plugin installed"
  else
    warn "could not register the plugin automatically. In Claude Code, run:"
    warn "  /plugin marketplace add $DEST"
    warn "  /plugin install parley@parley"
  fi
else
  warn "the 'claude' command was not found. After installing Claude Code, run this script again."
fi

# ── Optional: free offline speech recognition ─────────────────────────────────────────
if [ ! -f "$DEST/$MODEL" ] && ask $'\nSet up free offline speech recognition as well (whisper.cpp, 574 MB download)? [y/N]' n n; then
  if ! command -v whisper-cli >/dev/null 2>&1; then
    if command -v brew >/dev/null 2>&1; then
      brew install whisper-cpp
    elif [ "$OS" = Darwin ]; then
      warn "Homebrew not found: install whisper.cpp yourself so that 'whisper-cli' is on your PATH."
    else
      warn "install whisper.cpp (https://github.com/ggml-org/whisper.cpp) so that 'whisper-cli' is on your PATH."
    fi
  fi
  step "Downloading the speech model"
  if curl -L --fail --progress-bar -o "$DEST/$MODEL.part" "$MODEL_URL"; then
    if command -v shasum >/dev/null 2>&1; then sum="$(shasum -a 1 "$DEST/$MODEL.part" | cut -d' ' -f1)"; else sum="$(sha1sum "$DEST/$MODEL.part" | cut -d' ' -f1)"; fi
    if [ "$sum" = "$MODEL_SHA1" ]; then
      mv "$DEST/$MODEL.part" "$DEST/$MODEL"
      echo "    model verified and installed"
    else
      rm -f "$DEST/$MODEL.part"
      warn "the download did not match its published checksum and was deleted. Offline recognition is not set up."
    fi
  else
    rm -f "$DEST/$MODEL.part"
    warn "the download failed. Offline recognition is not set up; run this script again to retry."
  fi
fi

# ── Settings ──────────────────────────────────────────────────────────────────────────
CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}/parley/config"
if [ ! -f "$CONFIG" ]; then
  mkdir -p "$(dirname "$CONFIG")"
  cp config.example "$CONFIG"
  chmod 600 "$CONFIG"
  if [ -t 0 ]; then
    echo
    "$DEST/plugin/bin/parley" setup || true
  fi
fi

case ":$PATH:" in *":$BIN:"*) P="parley" ;; *) P="$BIN/parley" ;; esac
if [ "$OS" = Darwin ]; then
  FIRST="(the first run asks for microphone access for that terminal app)"
else
  FIRST="(it plays a chime, speaks, listens once, and says what is missing and how to install it)"
  # What parley uses on Linux besides the build: an offline voice and the desktop keyring.
  # Neither is required; `parley doctor` says the same, with what each is for.
  command -v espeak-ng >/dev/null 2>&1 || command -v espeak >/dev/null 2>&1 || warn "no offline voice: without an ElevenLabs key replies are silent. $(pkgs espeak-ng espeak-ng espeak-ng)"
  command -v secret-tool >/dev/null 2>&1 || warn "no secret-tool: keys go in the config file (readable by you alone). For the desktop keyring: $(pkgs libsecret-tools libsecret libsecret)"
fi
cat <<EOF

Done.

  1. In the terminal where you run Claude Code:   $P doctor
     $FIRST
  2. In Claude Code:                              /parley
  3. Talk. Say "Claude, voice off" when you are done.

Settings: $CONFIG
EOF
if [ "$OS" = Linux ]; then
  cat <<EOF
Linux is experimental: parley builds and its tests pass there, and it has not yet been used
by a person on real hardware. docs/linux.md says what to expect; '$P doctor --report'
writes a file to attach to an issue.
EOF
fi
