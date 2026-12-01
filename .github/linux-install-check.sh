#!/usr/bin/env bash
# Install parley with the real install.sh in a fresh Linux container, as a first-time user
# would, and check what they are told. A container has no sound card, no Claude Code and no
# keys: files stand in for the microphone and the speaker, as in the tests. So this checks
# the packaging and the messages, everything up to the sound devices, and nothing after.
#
#   docker run --rm -v "$PWD":/src:ro debian:stable bash /src/.github/linux-install-check.sh [/src]
#
# CI runs it in Debian, Ubuntu and Fedora images (.github/workflows/ci.yml). It needs the
# network (packages, rustup, crates). It installs packages: run it in a container only.
set -euo pipefail

fail() {
  echo "CHECK FAILED: $*" >&2
  exit 1
}
expect() { # expect TEXT FILE
  grep -qF -- "$1" "$2" || {
    cat "$2"
    fail "expected \"$1\" in $2"
  }
}

# A package mirror that does not answer now and then fails a run that has nothing wrong
# with it: each download is tried again, and the whole step up to three times.
retry() {
  local n
  for n in 1 2 3; do
    "$@" && return 0
    echo "==> attempt $n of 3 failed: $*" >&2
    [ "$n" = 3 ] || sleep $((n * 20))
  done
  return 1
}
if command -v apt-get >/dev/null 2>&1; then
  fam=apt
  export DEBIAN_FRONTEND=noninteractive
  echo 'Acquire::Retries "5";' >/etc/apt/apt.conf.d/80-retries
  retry apt-get update -qq -o APT::Update::Error-Mode=any >/dev/null
elif command -v dnf >/dev/null 2>&1; then
  fam=dnf
else
  fail "only apt and dnf images are checked here"
fi
inst() {
  case $fam in
    apt) retry apt-get install -y -qq "$@" >/dev/null ;;
    dnf) retry dnf install -y -q "$@" >/dev/null ;;
  esac
}
# shellcheck source=/dev/null
. /etc/os-release
echo "==> $PRETTY_NAME ($fam)"

src="${1:-/src}"
rm -rf /work && cp -R "$src" /work && cd /work && rm -rf engine/target

echo "==> 1. install.sh with nothing to build with names what is missing, for this system"
if bash install.sh </dev/null >/tmp/1.out 2>&1; then fail "install.sh went on without a compiler"; fi
cat /tmp/1.out
expect "the build needs" /tmp/1.out
case $fam in
  apt) expect "sudo apt install build-essential pkg-config libasound2-dev libssl-dev curl" /tmp/1.out ;;
  dnf) expect "sudo dnf install gcc pkgconf-pkg-config alsa-lib-devel openssl-devel curl" /tmp/1.out ;;
esac

echo "==> 2. what it asked for, and Rust from rustup.rs"
case $fam in
  apt) inst build-essential pkg-config libasound2-dev libssl-dev curl ca-certificates ;;
  dnf) inst gcc pkgconf-pkg-config alsa-lib-devel openssl-devel curl ;;
esac
command -v cargo >/dev/null 2>&1 || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null 2>&1
export PATH="$HOME/.cargo/bin:$PATH"

echo "==> 3. install.sh, with nobody at the terminal"
bash install.sh </dev/null >/tmp/3.out 2>&1 || {
  cat /tmp/3.out
  fail "install.sh failed"
}
tail -25 /tmp/3.out
expect "Done." /tmp/3.out
expect "no offline voice" /tmp/3.out
expect "Linux is experimental" /tmp/3.out
P="$HOME/.local/bin/parley"
"$P" version
ldd "$P" | tee /tmp/ldd.out
if grep -q "not found" /tmp/ldd.out; then fail "a shared library parley needs is missing"; fi

echo "==> 4. parley doctor, files for the sound devices, no key, no Claude Code"
head -c 96000 /dev/zero >/tmp/mic.raw
export PARLEY_MIC_FILE=/tmp/mic.raw PARLEY_SPK_FILE=/tmp/spk.raw PARLEY_FAST=1
timeout 120 "$P" doctor >/tmp/4.out 2>&1 || true
cat /tmp/4.out
expect "note  system" /tmp/4.out
expect "is experimental" /tmp/4.out
expect "ok    programs    curl" /tmp/4.out
expect "no offline voice (espeak-ng)" /tmp/4.out
expect "sudo $fam install espeak-ng" /tmp/4.out
expect "is not on this PATH" /tmp/4.out
expect "note  links" /tmp/4.out
expect "xdg-utils" /tmp/4.out

echo "==> 5. what doctor asked for, install.sh again: an offline voice and the link handler"
inst espeak-ng xdg-utils
bash install.sh </dev/null >/tmp/5.out 2>&1 || {
  cat /tmp/5.out
  fail "install.sh failed the second time"
}
expect "a click on the strip's labels works" /tmp/5.out
timeout 120 "$P" doctor >/tmp/6.out 2>&1 || true
cat /tmp/6.out
expect "espeak-ng: the offline voice" /tmp/6.out
expect "ok    links       parley:// links open parley-url.desktop" /tmp/6.out

echo "==> 6. parley doctor --report"
"$P" doctor --report /tmp/report.txt
expect "doctor report" /tmp/report.txt
if grep -qF "$HOME/" /tmp/report.txt; then fail "the report holds the home directory"; fi

echo "linux install check passed: $PRETTY_NAME"
