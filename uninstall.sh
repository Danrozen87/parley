#!/usr/bin/env bash
# Remove parley.   bash uninstall.sh           keeps your settings
#                  bash uninstall.sh --purge   also removes settings and the stored API keys

set -uo pipefail

[ -x "$HOME/.local/bin/parley" ] && "$HOME/.local/bin/parley" login off >/dev/null 2>&1
[ -x "$HOME/.local/bin/parley" ] && "$HOME/.local/bin/parley" off >/dev/null 2>&1
# The standby at login, should `parley login off` not have run: the LaunchAgent on macOS,
# the systemd user unit on Linux.
AGENT="$HOME/Library/LaunchAgents/dev.parley.bridge.plist"
if [ -f "$AGENT" ]; then
  launchctl bootout "gui/$(id -u)/dev.parley.bridge" >/dev/null 2>&1
  rm -f "$AGENT"
fi
UNIT="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/parley-standby.service"
if [ -f "$UNIT" ]; then
  systemctl --user disable --now parley-standby.service >/dev/null 2>&1
  rm -f "$UNIT"
  systemctl --user daemon-reload >/dev/null 2>&1
fi
if command -v claude >/dev/null 2>&1; then
  claude plugin uninstall parley-spoken@parley >/dev/null 2>&1
  claude plugin uninstall parley@parley >/dev/null 2>&1
  claude plugin marketplace remove parley >/dev/null 2>&1
fi
# macOS: the click helper, unregistered as the handler for the strip's links before it goes.
APP="$HOME/.local/share/parley/Parley.app"
if [ -d "$APP" ]; then
  pkill -f "$APP/Contents/MacOS/Parley" 2>/dev/null
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$APP" >/dev/null 2>&1
fi
rm -rf "$HOME/.local/share/parley" "${XDG_STATE_HOME:-$HOME/.local/state}/parley"
rm -f "$HOME/.local/bin/parley"
# Linux: the handler for the strip's links.
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
if [ -f "$APPS/parley-url.desktop" ]; then
  rm -f "$APPS/parley-url.desktop"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" >/dev/null 2>&1
fi
echo "parley removed."

CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/parley"
if [ "${1:-}" = "--purge" ]; then
  rm -rf "$CONFIG_DIR"
  if [ "$(uname -s)" = "Darwin" ]; then
    for account in elevenlabs anthropic; do security delete-generic-password -s parley -a "$account" >/dev/null 2>&1; done
  elif command -v secret-tool >/dev/null 2>&1; then
    for account in elevenlabs anthropic; do secret-tool clear service parley account "$account" >/dev/null 2>&1; done
  fi
  echo "Settings and the stored API keys were removed too."
elif [ -d "$CONFIG_DIR" ]; then
  echo "Your settings are still in $CONFIG_DIR (run with --purge to remove them and the stored API keys)."
fi
