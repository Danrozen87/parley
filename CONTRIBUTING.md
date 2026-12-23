# Contributing to Parley

Parley is a Rust program (`engine/`) that Claude Code runs as its hooks, two Claude Code
plugins (`plugin/`, `plugin-spoken/`), a small macOS app (`clicks/`: the link handler,
and the standby at login) and a manual (`docs/`). Bug reports, fixes and new phrases are
welcome. This page says how to build and check it, and which rules a change has to keep.

## What you need

- **Rust, the current stable release**, with rustfmt and clippy
  (`rustup component add rustfmt clippy`). The toolchain is not pinned: CI installs the
  stable release of the day, and the code was last checked with 1.99.1. A new stable
  release can bring new clippy lints; fix them in a commit of their own.
- **macOS:** Apple's command line tools (`xcode-select --install`).
- **Linux:** `sudo apt install build-essential pkg-config libasound2-dev libssl-dev curl`
  (Debian, Ubuntu). [docs/linux.md](docs/linux.md) has the Fedora and Arch packages. On an
  image-based Fedora, run `bash install.sh` once, then the checks with
  `PKG_CONFIG_PATH=$(echo ~/.cache/parley/alsa-lib-devel-*/usr/lib64/pkgconfig)`.
- **Windows:** the Visual Studio Build Tools with "Desktop development with C++", and Git
  for Windows, whose Git Bash runs the check script.
- **Optional**, each used by the check script when it is installed: `shellcheck`,
  `actionlint`, `cargo-deny` (`cargo install cargo-deny --locked`) and Claude Code
  (`claude`), which validates the plugins and runs their tests.

There is no Node.js and no `package.json`. The plugins' TypeScript runs inside Claude Code
and imports its `claude-code` module, whose types come with Claude Code and are not
published as a package. Type-checking it would need a Node toolchain and those types, so it
is not one of the checks; `claude plugin validate` reads the hooks module, and
`claude plugin test` runs its tests.

## Build and check

    git clone https://github.com/Danrozen87/parley.git
    cd parley
    scripts/check.sh            # every check: about seven minutes from a fresh clone, mostly the build and the tests
    scripts/check.sh --quick    # all but clippy and the tests, in seconds

On Windows, run `sh scripts/check.sh` in Git Bash. A check whose tool is missing is skipped,
and the summary at the end names it. The script exits 0 only when every check that ran
passed. It sets `PARLEY_STATE` to a scratch folder for everything it runs, so it never
touches your own state (`~/.local/state/parley`). To run the full check before every push:

    git config core.hooksPath scripts/hooks

| Check | What it covers | In CI |
| :-- | :-- | :-- |
| versions agree | The version in `engine/Cargo.toml`, both `plugin.json` files, `clicks/Info.plist` and `docs/index.html` | lint |
| Cargo.lock is current | `cargo metadata --locked` | lint |
| relative links | Links in README.md, INSTALL.md, CONTRIBUTING.md, SECURITY.md and `docs/*.md` point at files that exist | lint |
| rustfmt | `cargo fmt --check`, with `engine/rustfmt.toml` | lint |
| shellcheck | `install.sh`, `uninstall.sh`, the CI install check and `scripts/` | lint |
| actionlint | `.github/workflows/ci.yml` | no |
| plugins | `claude plugin validate` for both plugins and the marketplace, and `claude plugin test plugin` | no |
| the macOS app builds | `clicks/` built with `swiftc` as install.sh builds it, and `clicks/BridgeCheck.swift` run against the menu and restart logic in `clicks/Bridge.swift`; macOS only | no |
| cargo deny | Security advisories, licences and sources of every crate (`engine/deny.toml`) | dependencies |
| clippy | `cargo clippy --release --all-targets --locked -- -D warnings` | lint |
| clippy for Windows | The same for `--target x86_64-pc-windows-msvc`, from macOS or Linux, when that target is installed (`rustup target add x86_64-pc-windows-msvc`) | no; the windows job builds it |
| tests | `cargo test --release --locked` | macOS and Linux; Windows runs them without blocking |

CI also scans all history for secrets with gitleaks (`.gitleaks.toml` lists the made-up
keys of the tests), and runs `install.sh` in Debian, Ubuntu and Fedora containers.

## How the tests run without hardware

`cargo test --release` runs about 480 tests: unit tests in the files of `engine/src`, and
end-to-end tests in `engine/tests` that run the real `parley` binary as Claude Code does.

- `engine/tests/common/mod.rs` gives each end-to-end test a folder of its own in the
  system's temp folder, with its own config, state folder, `HOME` and `PATH`.
- `PARLEY_MIC_FILE` is read as the microphone (raw 16 kHz, 16-bit mono; the tests generate
  room noise and speech-like bursts), and `PARLEY_SPK_FILE` is the speaker, a file the
  sound is appended to. `PARLEY_INPUTS` lists made-up microphones.
- A local server stands in for ElevenLabs (voice, transcription, the live recogniser) and
  for the Anthropic API.
- One stand-in program, `engine/fake`, takes the place of every outside command: `claude`,
  `say`, `whisper-cli`, `security`, `secret-tool`, `open`, VS Code's `code` and more. A
  test copies it into its world under the name it replaces, with a script beside it that
  says what to do. The commands are listed at the top of `engine/fake/main.rs`. No shell
  is involved, so the same tests run on Windows.
- On a slow or busy machine, `PARLEY_TEST_SLOW=2` stretches the latency ceilings in the
  tests by that factor; the floors, the order and the content are never stretched. CI
  sets it. A test that fails on a latency ceiling while the machine is busy is run again
  on its own (`cargo test --release --test e2e <name>`) before anything is concluded; if
  it fails alone, it is a real failure.
- Three unit tests ask the real small model through your own `claude`. They are the only
  tests that do, and they run only when asked, with a scratch state folder:
  `PARLEY_STATE=$(mktemp -d) cargo test --release -- --ignored real_model`.

## Rules

- **Tests never reach the real world.** No real microphone, speaker, Keychain or keyring,
  no real `claude` (but for the two tests above), VS Code or `say`, and never the real
  state folder (`~/.local/state/parley`). A new outside program gets a stand-in in `engine/fake`.
  Fixtures are made up: made-up keys, written sentences, generated sound.
- **What the user says stays in the session record.** It never goes to the log, to any
  other file, or onto a command line: helper processes get it on stdin. Keys are never
  logged and never on a command line either; `curl` gets them on stdin. Tests hold this
  for each feature that handles words: `what_was_said_reaches_the_record_alone` in
  `engine/tests/e2e.rs` (files, process listings and `curl` arguments),
  `written_anywhere` in `engine/tests/work.rs`, and the log checks in `jobs.rs`,
  `standby.rs` and `e2e.rs`. A change that handles words adds a check of the same kind.
- **The user's own `claude` CLI, nothing else.** A new call to a model runs as a headless
  `claude -p` on the user's Claude Code login. Do not add a feature that needs an Anthropic
  API key, and do not add the Agent SDK. An optional key, when the user has one, makes a few
  existing lines faster; nothing may depend on it.
- **Few dependencies.** The engine has four direct crates on macOS and Linux. A new one
  needs a reason: see *Dependencies* below.
- **Five languages.** Spoken commands work in English, Swedish, German, French and Spanish.
  A new phrase goes into the list for every language, written folded (lowercase, no
  accents, no punctuation: `text::fold` in `engine/src/text.rs`), with a test. The lists
  are in `engine/src/route.rs` and `engine/src/text.rs`; whole sentences for the sorting
  test go in `engine/tests/corpus.tsv`. Spellings that recognisers really produce
  ("mick av", "clawed") are welcome.
- **Nothing canned where the small model can write it.** A line that depends on the moment
  (a check-in, an answer, a recap) is written by the small model. Fixed phrases are for
  receipts ("Queued for after this.") and for when the model's words are not ready in time.
- **Linux and Windows are experimental.** A change to `engine/src/os/` or an installer
  says, in the pull request, which platforms it was run on and what was not tried.
  [docs/linux.md](docs/linux.md) and [docs/windows.md](docs/windows.md) keep that list.
- **The version** is changed for a release only, in all five places at once. Leave it
  alone in a pull request.

## Reporting a problem

Run `parley doctor --report`. It writes `parley-report.txt` in the current folder: the
doctor's checks (nothing is played or recorded), the settings you changed (keys and
commands are named, never shown) and the last 60 lines of the log. The log never holds
what you said, and the report holds no keys. Sound device names and project folder names
stay in, so read it before you attach it to an issue. A security problem goes in private:
see [SECURITY.md](SECURITY.md).

## Before a pull request

- [ ] `scripts/check.sh` passes; the pull request names any check it skipped.
- [ ] The change has a test. A new phrase is in all five languages.
- [ ] The tests reach no real device, key, `claude` or state folder, and no fixture or
      log line holds anything personal.
- [ ] The manual (`docs/index.html`), README.md, `config.example` and, for installing,
      INSTALL.md say what changed for the user.
- [ ] The pull request says which platforms it was run on.
- [ ] The version is unchanged.

## Dependencies

- `engine/Cargo.lock` is committed. Build and test with `--locked`.
- Dependabot proposes updates once a week, for crates and for the actions in CI, and only
  for releases at least a week old. Minor and patch updates come grouped in one pull
  request.
- A new crate, or a major version of one, needs a short assessment in the pull request:
  what it does that a few lines of our own cannot, what changed (its changelog), its
  licence, what it adds to `cargo tree`, and a passing test run.
- `cargo deny check` must pass: no open advisory, a licence from the list in
  `engine/deny.toml`, and crates from crates.io only.
- CI downloads two tools by hand, cargo-deny and gitleaks, pinned by version and sha256 in
  `.github/workflows/ci.yml`. Update the version and the checksum together.
