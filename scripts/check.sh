#!/bin/sh
# Every check of the project that can run on this machine, in one go. CONTRIBUTING.md has
# the table of what each covers and which CI job runs it.
#
#   scripts/check.sh           all of them
#   scripts/check.sh --quick   all but clippy and the tests (seconds instead of minutes)
#
# A check whose tool is not installed (shellcheck, actionlint, claude, cargo-deny) is
# skipped, and the summary says so. Exits 1 when any check failed. On Windows, run it
# from Git Bash.
set -u

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd) || exit 1
cd "$root" || exit 1
quick=0
[ "${1:-}" = "--quick" ] && quick=1

out=$(mktemp)
# Whatever runs here keeps its state in a scratch folder, never in the user's own
# (~/.local/state/parley): the end-to-end tests make their own, and the rest use this one.
PARLEY_STATE=$(mktemp -d)
export PARLEY_STATE
trap 'rm -rf "$out" "$PARLEY_STATE"' EXIT
summary=""
failed=0

note() { summary="$summary$1
"; }

# run NAME COMMAND...: the command's output is shown only when it fails.
run() {
  name=$1
  shift
  printf '%-28s' "$name"
  if "$@" >"$out" 2>&1; then
    echo ok
    note "  ok       $name"
  else
    echo FAILED
    cat "$out"
    echo
    failed=1
    note "  FAILED   $name"
  fi
}

skip() {
  printf '%-28s%s\n' "$1" "skipped: $2"
  note "  skipped  $1 ($2)"
}

in_engine() { (cd engine && "$@"); }

# The version is written in five places, and a release changes all five.
versions() (
  want=$(sed -n 's/^version = "\(.*\)"$/\1/p' engine/Cargo.toml | head -n 1)
  bad=0
  for place in plugin/.claude-plugin/plugin.json plugin-spoken/.claude-plugin/plugin.json clicks/Info.plist docs/index.html; do
    case $place in
      *.json) got=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' "$place" | head -n 1) ;;
      *.plist) got=$(sed -n 's/.*<key>CFBundleShortVersionString<\/key><string>\([^<]*\)<.*/\1/p' "$place") ;;
      *.html) got=$(sed -n 's/.*<span data-version>\([^<]*\)<.*/\1/p' "$place" | head -n 1) ;;
    esac
    if [ "$got" != "$want" ]; then
      echo "$place says ${got:-nothing}, engine/Cargo.toml says $want"
      bad=1
    fi
  done
  return $bad
)

# Relative links in the Markdown files point at files that exist.
links() (
  bad=0
  for doc in README.md INSTALL.md CONTRIBUTING.md SECURITY.md docs/*.md .github/*.md; do
    [ -f "$doc" ] || continue
    dir=$(dirname "$doc")
    set -f # a link is a path, not a pattern
    targets=$( (grep -o ']([^)]*)' "$doc" | sed 's/^](//; s/)$//'; sed -n 's/^\[[^]]*\]: *\([^ ]*\).*/\1/p' "$doc") | sed 's/ .*//')
    for target in $targets; do
      case $target in http://* | https://* | mailto:* | '#'*) continue ;; esac
      path=${target%%#*}
      if [ ! -e "$dir/$path" ]; then
        echo "$doc: $target does not exist"
        bad=1
      fi
    done
  done
  return $bad
)

plugins() {
  claude plugin validate plugin && claude plugin validate plugin-spoken && claude plugin validate . && claude plugin test plugin
}

shell_scripts() {
  shellcheck install.sh uninstall.sh .github/linux-install-check.sh scripts/check.sh scripts/hooks/pre-push
}

# The macOS app (clicks/) builds as install.sh builds it, and its bridge logic passes its checks.
clicks() (
  built=$(mktemp -d)
  trap 'rm -rf "$built"' EXIT
  swiftc -O -o "$built/Parley" clicks/Parley.swift clicks/Bridge.swift &&
    swiftc -o "$built/bridge-check" clicks/Bridge.swift clicks/BridgeCheck.swift &&
    "$built/bridge-check"
)

echo "Checks in $root"
echo
run "versions agree" versions
run "Cargo.lock is current" in_engine cargo metadata --locked --format-version 1
run "relative links" links
run "rustfmt" in_engine cargo fmt --check
if command -v shellcheck >/dev/null 2>&1; then
  run "shellcheck" shell_scripts
else
  skip "shellcheck" "not installed"
fi
if command -v actionlint >/dev/null 2>&1; then
  run "actionlint" actionlint .github/workflows/ci.yml
else
  skip "actionlint" "not installed"
fi
if command -v claude >/dev/null 2>&1; then
  run "plugins validate and test" plugins
else
  skip "plugins validate and test" "claude is not on PATH"
fi
if [ "$(uname -s)" = Darwin ] && command -v swiftc >/dev/null 2>&1; then
  run "the macOS app builds" clicks
else
  skip "the macOS app builds" "no swiftc (macOS only)"
fi
if cargo deny --version >/dev/null 2>&1; then
  run "cargo deny" in_engine cargo deny --locked check
else
  skip "cargo deny" "cargo-deny is not installed"
fi
if [ $quick = 1 ]; then
  skip "clippy" "--quick"
  skip "clippy for Windows" "--quick"
  skip "tests" "--quick"
else
  run "clippy" in_engine cargo clippy --release --all-targets --locked -- -D warnings
  # The Windows side of the code, checked from macOS or Linux: `rustup target add
  # x86_64-pc-windows-msvc` once. Nothing is linked, so no Windows tools are needed.
  if [ "${OS:-}" = Windows_NT ]; then
    skip "clippy for Windows" "clippy above is the Windows one here"
  elif rustup target list --installed 2>/dev/null | grep -qx x86_64-pc-windows-msvc; then
    run "clippy for Windows" in_engine cargo clippy --release --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
  else
    skip "clippy for Windows" "the x86_64-pc-windows-msvc target is not installed"
  fi
  run "tests" in_engine cargo test --release --locked
fi

echo
echo "Summary"
printf '%s' "$summary"
if [ $failed = 1 ]; then
  echo "Some checks failed."
  exit 1
fi
echo "All checks that ran passed."
