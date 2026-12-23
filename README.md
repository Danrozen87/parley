# Parley

[![ci](https://github.com/Danrozen87/parley/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Danrozen87/parley/actions/workflows/ci.yml)

Hands-free voice for Claude Code. You talk, Claude works, and the outcome is read back to
you. No push-to-talk, no window to click, and you can still type whenever you like.

    You:     "The login test is flaky. Find out why and fix it."
    Claude:  "On it. I'll start with the login test."       (spoken as it starts working)
    Voice:   "Running the login tests."                     (a step, when Claude says nothing)
    Voice:   "Claude wants your go-ahead for this: Install the test runner. Okay?"
    You:     "Yes."                                         (the permission prompt, answered)
    You:     "Claude, also check the session timeout."      (mid-task, it adjusts)
    Voice:   "Passing that on now."
    You:     "By the way, which test file is that in?"      (answered aloud, the work goes on)
    Voice:   "It is the login test in the auth folder."
    You:     "Claude, when you're done, run the full suite."
    Voice:   "Queued for after this."
    Claude:  "Fixed. It was a missing await, and the timeout was fine."
    Claude:  "The full suite passes. Anything else?"       (the queued request, as its own turn)
    You:     "No, we can turn voice off now."
    Claude:  "Okay, voice is off. Talk soon."               (and the microphone is released)

One native binary of about 2 MB, four direct dependencies (on Windows, two Windows crates
replace `libc`), no Python, no system service, no model held in memory. English, Swedish,
German, French and Spanish.

**The manual, with what to say for what: https://danrozen87.github.io/parley/**

## Install

A Mac (Apple Silicon or Intel), Claude Code 2.1.300 or newer used in a terminal, and Apple's
command line tools (`xcode-select --install`). The installer offers to install Rust if it is
missing. Step by step, without assuming your setup: [INSTALL.md](INSTALL.md).

Download `parley.zip` from https://github.com/Danrozen87/parley/releases, then:

    unzip parley.zip && cd parley
    bash install.sh                                          # macOS and Linux
    powershell -ExecutionPolicy Bypass -File install.ps1     # Windows

It builds from source on your machine (about a minute), so there is no unsigned download for
macOS to block, and every line you run is in this folder. Then run `parley doctor` in the
terminal app where you run Claude Code (macOS grants microphone access per app), type
`/parley` in Claude Code, and talk. `bash uninstall.sh` removes it.

**Platforms.** macOS is supported. Linux and Windows are experimental: parley builds on
both and its tests run on both in CI, but nobody has yet held a whole voice conversation
with it on either. [docs/linux.md](docs/linux.md) and
[docs/windows.md](docs/windows.md) say what was checked and what was not. On every platform
`parley doctor` is the first step, and `parley doctor --report` writes a file to attach to
an issue (no keys, no words you said).

**Accounts.** None beyond Claude Code. With an ElevenLabs key you get their low-latency
voice and Scribe transcription; without one, or when the network or your credit runs out,
parley uses the computer's own voice and local whisper.cpp. No Anthropic API key is needed:
Claude itself says what it understood and what it is doing, the receipts are fixed phrases,
and the small models parley asks (the side question, the second look, check-ins, recaps) run
as headless `claude` on your own Claude Code login. An Anthropic key adds a line that says
back what was understood about a second after your last word, and words the step
announcements. [INSTALL.md](INSTALL.md) compares the setups.

## Using it

The [manual](https://danrozen87.github.io/parley/) shows what to say, with examples in all
five languages. This section is the reference behind it: every rule, wait and setting.

| You hear | It means |
| :-- | :-- |
| The go-ahead sound | Your turn. Your turn ends when your sentence does: after about 1.1 s of silence when it is plainly complete, up to 2.8 s when you stopped mid-thought. `end_extra_ms` (800) is the part of that added so a breath does not cut you off: `0` for the fastest, `1000` for more room. |
| The got-it sound | Your words are on their way to Claude. |
| Falling two-note chime | The open floor has closed. Start with "Claude" from here on. |
| The did-not-receive sound | Something failed. A spoken explanation follows if it matters. |
| "The tests are still running, about two minutes in." | A check-in while Claude works in silence: after 20 s, then every 75 s (`heartbeat_after_s`, `heartbeat_every_s`, `heartbeat_say_every`). Written for the moment by the small model, or a plain line when its words are not ready (`checkin = fixed` keeps to the plain lines). `waiting = loop` or `pulse` adds a soft sound in between. |
| "Claude wants your go-ahead for this: ... Okay?" | A permission prompt. Answer aloud, or use the keyboard as before. |
| A short high tick as you start talking | Claude is working and you were heard. What you say is being sorted. |

### Claude Code's own prompts

The prompt stays on screen and the keyboard still works; whichever answers first counts.

| Prompt | You say | What happens |
| :-- | :-- | :-- |
| A permission dialog | "Yes." "Go ahead." "Ja, kör." | The call runs. A yes in words parley does not know ("I want to proceed") is read by the small model; anything it is not sure of goes to Claude as your words. |
| | "No." | It does not, and Claude is told you said no. |
| | "Yes, always." "Don't ask again." | It runs, and what the dialog's own "always" option grants is granted. |
| | anything else: "Yes, but only the unit tests." | It does not run. Claude gets your words and does that instead. |
| A command that is hard to undo (`rm -rf`, a force push, `sudo`, ...) | "Yes, run it." | A bare "yes" is not enough; parley tells you what to say. |
| A plan waiting for approval | "Yes." / anything else | Approved / Claude revises the plan with your words. |
| A choice between options | "The second one." "Vue." "Tvåan." | That option, or your own words as the answer. |

With no spoken answer in 45 seconds (`ask_wait_s`) the prompt is left on screen.
`approve_by_voice = off` switches this off.

### When you need the name

- **After a reply** the floor is open for five minutes (`reply_window_s`), counted from the
  reply or from the last thing you said, whichever is later: whatever you say is your
  answer. After that, begin with "Claude, ...". "Claude" alone gets a chime, and your next
  sentence is taken. With `wake = smart` (the default) a sentence without the name on the
  closed floor gets a second look from the small model with the last exchange: "How is it
  going?" a few minutes after a reply goes to Claude. Only a yes from the model sends it.
- **Right after Claude has said a line while working**, your answer needs no name for eight
  seconds (`follow_up_s`).
- **While Claude is working** you can still talk, and parley sorts what you say. "Claude,
  ..." is certain and instant; a sentence without the name that is plainly said to Claude
  about the work also reaches it, after the second look.

| You say | It is | What happens |
| :-- | :-- | :-- |
| "By the way, ...", "Quick question, ...", "Förresten, ...", "Übrigens, ...", "Au fait, ...", "Por cierto, ..." and a question | a side question | A small model answers aloud from the recent part of the session. Claude is not touched. After a pause following "by the way", parley says "Yes? Go ahead." |
| "Claude, use Postgres instead." | a steer | Reaches Claude when its current step has finished. "Passing that on now." |
| "Claude, when you're done, run the tests." | for later | Held, and delivered as its own turn when Claude has finished. "Queued for after this." |
| "Claude, stop." "Claude, wait." "Claude, vänta." | a stop | Claude's next tool call is refused, so it halts at the next step. A command already running is not interrupted: that is still Esc. |
| "Also check the session timeout." (no name) | a steer, after a second look | The small model reads the sentence with the recent part of the session and says, in about 0.6 s, whether it was meant for Claude. One or two words are never looked at. |
| "Can you hear me?" "Hör du mig?" "Testing." | a sound check | Parley answers itself ("Yes, I hear you."). Nothing reaches Claude. |
| anything else | not for parley | Not delivered and not shown. It is kept in the record with why. After six such sentences in a row nothing more is looked at until you say "Claude". |

`wake = work` switches the second look off: only a sentence with the name reaches Claude
while it works. `wake = always` requires the name always. The second look waits
`lane_budget_ms` (1500) and lets listening go on; an answer within four seconds still
counts, and no answer means the sentence is not delivered.

Each receipt can be taken back for five seconds (`undo_s`): "no, now" sends a queued message
at once, "cancel" drops it, "continue" lifts a stop. "Never mind" or "scratch that" drops
the newest message held for later.

### More you can say

- **"Claude, you missed that"** ("I was talking to you", "det var till dig", or looser
  words the small model reads) sends the last sentences held back as not for Claude, up to
  three from the last two minutes.
- **"Recap."** ("sammanfattning", "Zusammenfassung", "récap", "resumen", and the same word in
  several other languages; no name needed). A model on your subscription (`recap_model`)
  reads the whole session and you hear a few sentences on how it began, the main turns,
  where it got to and what waits on you. The written account opens in a pane above the
  prompt. It runs on the side and does not interrupt Claude. A long session is read stretch
  by stretch, and what was read is kept (`<session>.digest`) so the next recap reads only
  what is new. `≡ recap` in the strip does the same.
- **Read back and forget.** "What did I just say?" reads your last sentence back, "say that
  again" Claude's last spoken line, and "forget what you heard" wipes the session's record.
- **Two switches.** "Claude, mute" ("sound off", "ljud av", "Ton aus") silences Claude's
  voice except for prompts that need your answer; "Claude, unmute" brings it back. "Claude,
  mic off" ("stop listening", "mikrofon av") means nothing you say reaches Claude until you
  say "mic on" ("listen again", "mikrofon på", a polite "please turn my mic on", "kan du slå
  på mikrofonen?", "kannst du das Mikrofon anmachen?", "peux-tu rallumer le micro ?",
  "¿puedes encender el micrófono?", or the name and up to three words). With the mic off
  parley still hears the room to catch the way back and keeps nothing of it. Spoken to
  plainly by name meanwhile ("Claude, switch to shop"), it answers with one line, "The
  microphone is off. Say mic on to turn it back on.", at most every two minutes, and does
  nothing with what was said. Without the name, mute and mic off are asked back first. A
  switch also works at the end of a longer sentence ("Can we turn that off? Mic off.").
- **Standard or compact replies.** "Claude, short answers" ("korta svar", "kurze
  Antworten", "réponses courtes", "respuestas cortas") makes every reply one spoken sentence
  with the answer, plus whatever cannot be one sentence when you ask for it; "Claude,
  normal answers" goes back. `replies = compact` makes compact the default.
- **Follow in VS Code.** "Follow in VS Code" opens each file Claude edits, at the changed
  line, behind your current window unless VS Code is in front; "stop following" ends it.
  It is remembered per project; `parley follow on`, `off` or `status` work without voice.
- **Following the work anywhere else.** Ask Claude: "Can I follow your work in the
  browser?", "Let me watch what you're doing in tldraw." Claude does this with its own
  tools: it opens the page, canvas or document it is working on behind your current window,
  and says where to look. Only "Follow in VS Code" and the bare switches ("follow mode",
  "följläge") are Parley's own; "follow along" and "följ med" go to Claude.
- **Turning it off.** "Claude, voice off" stops at once. "Voice off" without the name is
  asked back ("Switch voice mode off?"), because it may have come from the room. You can
  also ask Claude ("we can turn voice off now"), type `/parley off`, or run `parley off` in
  a terminal to switch every session off.

### What you see

- **Your words as a message.** Between turns, what you say is submitted as a prompt of your
  own and drawn in a box on a faint green ground (`plugin-spoken/`). Words said while
  Claude works arrive as a hook's feedback, because Claude Code runs a plugin's prompt only
  between turns.
- **What is on its way shows in grey** above the strip's row until it reaches Claude: a
  steer waiting for the next step, a message held for later, words for another session.
- **A control strip above the prompt** while voice mode is on: bars that follow the sound,
  `🎙 mic` and `🔊 voice` (green while on, red while off or muted), `end`, `recap`, and with
  more than one session open, at the left, `⇄ 3 sessions · voice in shop` and `notes needs
  you`: how many are open, where the voice is ("voice here" in the session that has it),
  and the one that needs you. A click on it lists the sessions above the row, each with its
  state; a click on one moves the voice there, as "switch to shop" does. The labels are
  links (command-click in iTerm2; plain buttons in Claude Code's fullscreen layout), handled
  by a small helper app the installer builds (`clicks/`). The strip is a Claude Code hooks
  module (`plugin/hooks/strip.tsx`), an early-access part of Claude Code that may change.

### Sound

- **Claude speaks first and writes after.** Its 🔊 lines are read aloud as it writes them:
  what it understood, a word before anything slow, the outcome. Code, paths and tables are
  never spoken.
- **Parley speaks when something needs you.** A prompt, a failure, the result and Claude's
  own spoken lines are always said; a routine step ("List the files") is not; a step hard to
  take back (a force-push, a delete) is. In between, the small model decides from Claude's
  description of the step. `detail = low` keeps to what is always said, `detail = high`
  announces every step; at most one step every ten seconds (`narrate_gap_s`). `parley log`
  has every verdict with its reason, never the words.
- **Helper agents and workflows.** A workflow is announced by its name; several agents
  started at once are counted, and you hear when the last is back.
- **Delivery cues.** Claude may lead a 🔊 line with `[calm]`, `[excited, yet subdued]` or
  `[sigh of relief]`, and put a `[brief pause]` before what matters. The voice follows the
  cue and does not say it, and the screen does not show it. `cues = auto` sends them to the
  ElevenLabs models that follow them (`eleven_v3*`, `eleven_v4*`); the built-in voice never
  gets them.
- **With headphones** you can talk over the voice to cut it off (`barge_in = auto`). A
  sound pauses it. If it was a cough, or words that were not for Claude (the small model has
  a look at them), the voice reads on where it paused; in doubt it stops. On speakers the
  microphone would hear the voice, so that is off.
- **A wireless headset keeps its sound.** Opening a Bluetooth headset's microphone switches
  it to call quality, so when one is the default input parley listens on the Mac's own
  microphone instead. A name in `input_device` always wins. A headset idle for more than five
  minutes is woken with 0.35 s of near silence before the first sound.

### More than one session

- **The standby.** When no session's listener holds the microphone (its idle cap ran out,
  or voice mode went off by voice), one small process listens for every session with voice
  mode on or asleep and waits for the name. "Claude, wake up" ("vakna", "wach auf",
  "réveille-toi", "despierta") wakes the session in front; "Claude, run the tests" in one
  breath goes straight to it. It ends when no voice session is left, at `parley off`, or
  eight hours after you last used parley (`standby_hours`). `standby = off` switches it off.
- **One session in front.** The voice is with one session at a time: the one you last spoke
  or typed to. Its listener has the microphone, and what you say without a session's name
  goes to it. A session behind it says its decisions and its closing line with its name in
  front, and never takes the microphone from the one in front while that one listens. When
  nobody listens (the one in front reached its idle cap, sleeps, or was closed), a session
  at work listens as before, so it can always be stopped.
- **"Claude, stop"** said where nothing is at work stops the session that is, at its next
  step ("Stopping shop at its next step."). With several at work, the one in front if it is
  one of them; otherwise parley names them and asks which.
- **When in doubt, the words stay where you are.** Only words said to Claude (by name, or on
  an open floor) move the voice or reach another session, never a sentence parley was not
  meant to hear. And only with a plain sign that a session is meant: its name as it is (one
  letter off only in a name of five letters or more), a word for a session ("the other
  session", "the last session"), or "tell", "ask", "säg till" before a name or "the other
  one". "Have the other one return null", "go back to the previous one", "switch to the
  main branch", and a name that is a folder here or one letter off one ("in test, ..." with
  a `tests` folder) are for the session you are in. The small model only confirms what the
  rules saw a sign for.
- **"Switch to shop"**, "go to the parley session", "talk to shop", "take me to the recipes
  one", "switch to the other session", "back to the last session" ("byt till shop",
  "wechsle zu shop", "passe à shop", "cambia a shop"): the voice moves there, from a
  session's own listener or from the standby. You hear "You're with shop now.", and what it is doing when that matters
  ("It's waiting for you."). That session's own listener takes the microphone: an open
  floor when it waits, its next step when it works. A session that slept or had voice mode
  off is woken; one that is closed, or has no strip and is not at work, is said to be out
  of reach, and the voice stays. A name that is a folder inside the session you are in
  ("go to docs") is about that session.
- **"Which sessions do I have?"**, "switch session" ("vilka sessioner har jag", "welche
  Sitzungen habe ich", "quelles sessions ai-je", "¿qué sesiones tengo?"): parley names them
  with their state, what needs you first, four at most and the rest counted ("You have
  shop, which is waiting for you, and parley, which is working. Which one?"). A name that
  is not open, or one that fits two sessions, gets the same question. Answer with a name,
  "the second one" or "the other one", no "Claude" needed; looser words go to the small
  model (`wake = smart`). Words that pick none go where they would have gone, as if nothing
  had been asked, and the question ends; when there were words to hand on, it is asked
  again, twice at most. "Never mind" drops it; with no answer in 25 seconds nothing happens.
- **"Tell shop to run the tests"**, "in shop, ...", "shop: ...", "säg till parley att ...",
  "ask the other one to ...": words for a session named by its folder, from any session's
  listener or the standby. An idle session gets them as a prompt of your own, one at work at
  its next step, and you hear "Shop: on it." Said from a session's listener, the voice stays
  where it was; from the standby, that session is in front from then on.
- **News, once.** When a session behind the one in front starts waiting for you or
  finishes, and nobody has said so, the session in front says it in a quiet moment ("Shop
  is waiting for you."), never over other speech, never twice. "Take me there" or "switch"
  right after it moves the voice there; a "yes" or "no" goes where it would have gone. At
  most one such line every 20 seconds.
- **"Claude, what needs me?"**, "what's running", "what finished": answered at once from the
  sessions' state, by the standby; "what needs me?" by a session's listener too, with more
  than one session open. `parley fleet` lists them.

### From login, with no session open

Off by default. `parley login on` starts the standby when you log in, so "Claude, ..." works
before any Claude Code session is open; `parley login off` stops it and removes everything it
registered, and `parley login status` (or `parley status`) says what it is doing.

- **Resting.** It waits for the name, as the standby always does: short utterances,
  recognised on this computer. It needs whisper-cli and its model, and `parley login on`
  refuses without them (see "Privacy" below). It is not bound by `standby_hours`, parks
  while a session's listener has the microphone and takes it back after, and ends at
  `parley off` until the next login. A `parley off` given while the app or systemd is about
  to start it again holds too (for ten minutes; the app's Start listening and `parley login
  on` clear it).
- **Only the name opens it.** With no session open, only the name itself, heard on this
  computer, counts: "Claude" or "hey Claude". A near miss ("cloud", which a television says
  all day), a wake phrase without the name ("I'm back", "you there", "back to work") and
  "mic on" get nothing at all; the name with a wake phrase ("Claude, wake up") gets one line,
  that no session is open. With sessions open, the standby wakes them as before.
- **Full.** The name opens one request. "Claude" alone plays the armed sound, and the next
  sentence is taken; "Claude, create a project, name it Presentation, open it in my
  terminal" is taken past its pauses. **One request is at most 30 seconds of sound**, its
  pauses included: one that runs on is dropped whole, with the sleep sound and nothing sent.
  The request goes to the recogniser a session would use, then where it belongs. A
  request cut off by `parley off`, Stop listening or the standby ending is dropped, never
  transcribed. After the request, or after 8 seconds of silence (the sleep sound), it rests
  again. A question parley asks back (what to call it, "Which one?") is answered in resting,
  without the name: a short answer (3.6 seconds or less) is heard on this computer; a longer
  one needs the name.
- **What it can do with no session open:** start a new project or work in one, or open
  Claude Code in a project (all three need `work_jobs = on`), look into a question (`jobs =
  on`), answer "what's running?" and "what needs me?", and open or stop a job. "Claude, open
  Claude in shop", "open the shop project in my terminal"; with `work_jobs = off` parley says
  that work by voice is off and how to turn it on. Words that need a session ("Claude, run
  the tests") get one line: "No session is open. I can open Claude in a project for you."
- **Opened in your terminal.** A new project asked for with "open it in my terminal" (or "in
  a new tab"), or a project opened by name, starts an ordinary `claude` there: a new tab in
  iTerm2, a new window in Terminal.app, which parley names. Voice mode is on in it from the
  start, it is in front, and your sentence is its first prompt, so you keep talking; its own
  listener takes the microphone and the standby parks. **It runs in Claude Code's default
  permission mode** (`--permission-mode default`), whatever your own default is, so nothing
  a spoken first prompt asks for runs without a yes. Only folders Claude Code trusts, or one
  parley made in `projects_dir`. For a folder parley just made, Claude Code asks once in that
  window whether you trust it: answer at the keyboard. Your sentence counts as delivered
  once the session's strip has taken it. If the session has not started within three
  minutes (the trust question declined, `claude` failed) or its strip has not taken the
  sentence within a minute, the standby says so once and keeps the sentence in the record
  as held back. Without "open it", a new project is a background job as before. Only a
  session parley opened gets voice mode this way: it carries a one-time token (one file per
  token, `opened.<token>`, 0600) that its SessionStart hook checks, and a session you start
  yourself never does. macOS only for now.
- **macOS: the Parley app.** The small app install.sh builds for the strip's links runs it:
  `parley login on` writes a LaunchAgent (`~/Library/LaunchAgents/dev.parley.bridge.plist`)
  that starts the app at login. The app runs the standby, starts it again when it ends (2
  seconds, doubling to 5 minutes), and shows a microphone in the menu bar: open while it
  rests, filled while it takes a request, struck through when it does not listen. Its menu
  has Stop listening, Start at login and Quit. With another standby at login already
  listening (a second app, one started by hand), it says "Another Parley is listening" and
  tries again later. macOS asks once whether Parley may use the
  microphone; it asks again after a reinstall rebuilt the app.
- **Linux:** a systemd user unit (`~/.config/systemd/user/parley-standby.service`) runs the
  standby, restarted 30 seconds after it ends, five times in ten minutes at most. No menu
  bar. **Windows:** not supported yet.

### Questions for a project nobody has open

"Claude, in the shop repo, check why the tests failed and tell me." Said with the name to
any session's listener or to the standby, about a project with no session open. Parley says
"Looking into it in Shop.", starts a headless `claude -p` in that folder on your
subscription, and says the answer when it is done ("Shop: the test run timed out on the
payment mock."). The whole answer goes into the record. "What's running?", asked of the
standby, names it while it works; an answer you did not hear stays news for "what needs me?".

- **Only with "project" or "repo".** Only a sentence that calls the place a project or a
  repo ("project", "repo", "repository"; "projektet", "repot"; "Projekt"; "projet";
  "proyecto") is read this way. "Claude, in the docs, fix the typo" goes to the session that
  heard it, even when some other project is called docs. By rule: "in", "over in", "for" or
  "tell", the name and the word, then the request. Other wordings and languages need the
  small model (`wake = smart`), and the project it picks must be named in the sentence.
- **It can only look.** Its tools are Read, Grep and Glob: no commands, no edits, nothing
  committed or pushed, and it cannot ask you anything. It runs with `--restricted` (your
  user, project and local settings are left out, the file tools stay inside the folder),
  `--permission-mode dontAsk` and `--permission-prompts none`, so anything else is refused
  without asking. A request to change something there is answered with "In Shop I can only
  look and report for now, not change anything."; nothing is started, unless work jobs are
  on (below).
- **Which projects.** Those in Claude Code's own list (`~/.claude.json`) that Claude Code
  trusts. A folder it knows but does not trust gets "open it once in Claude Code, then ask
  again"; parley never writes trust. A name it does not know is said back, and a name two
  folders share is asked back ("Lab notes or home notes?"). Nothing is guessed. A place with
  a session open, or a folder inside the session in front, is that session's.
- One question at a time. `jobs = off` switches this off; `job_model` and `job_minutes`
  (10) set the model and how long a question may take.

### Work for a project nobody has open

Off by default: nothing here happens unless you set `work_jobs = on` (with `jobs = on`).
`parley status` says whether it is on and where new projects go. Then "Claude, in the shop
project, add a dark mode toggle to the settings page" starts the work instead of being
declined. Parley says "Started work in Shop.", starts a background session of Claude Code
(`claude --bg`) in that folder on your subscription, and tells you when it needs you ("Shop
is waiting for your go-ahead.") and when it is done ("Shop is done: added a dark mode
switch to the settings page."), each once, when nobody is talking. "What's running?" and
"what needs me?" include it. "Claude, open shop" (or "show me shop") opens the session in a
terminal tab, where you can watch it, answer it and type to it; "Claude, stop the shop
job" stops it. A stopped session keeps its conversation: `claude agents` lists it and
`claude attach` opens it again.

- **Question or work.** The small model (`wake = smart`) reads whether a sentence asks
  something or asks for a change, in any language; a sentence that could be either is a
  question, which can only look. Without it, only a request that opens with a verb of
  change ("fix", "add", "set up", "lägg till", "erstelle", "ajoute", "crea", ...) is work.
- **What runs without asking.** The session runs with your own Claude Code settings and
  permission rules, in `acceptEdits` mode. File edits in its folder go ahead without a
  prompt, and so do plain file commands there: in a test on Claude Code 2.1.322, `rm` of a
  file inside the folder ran unasked. Anything else that would ask for permission (a
  network command such as `curl` did) waits until you open the session and answer. Parley
  never answers a prompt for you, and never uses `bypassPermissions` or
  `--dangerously-skip-permissions`. A session parley opens in your terminal by voice runs in
  the default permission mode instead, which asks before every edit as well.
- **Which folders.** Only folders Claude Code trusts, the same rule as for questions, or a
  folder parley made itself inside `projects_dir` (listed in `jobs.made` in the state
  directory, with what tells that folder from one put in its place later). Claude Code
  shows no trust prompt to a background session, so this check is parley's; a folder under
  `projects_dir` that parley did not make, or one that has since taken its place, is not
  trusted for being there. What parley makes is a plain name of letters, digits and
  dashes, at most two levels down (`projects_dir/group/project`), made so that nothing is
  overwritten, and checked to be inside `projects_dir` once made, so a link cannot lead out
  of it.
- **How many.** One job per project, three at once. A second request for a project whose
  job is still running is answered with "Shop already has a job running."
- **Opening it.** macOS only for now: Terminal.app or iTerm2, whichever parley runs in
  (`TERM_PROGRAM`), or the one `terminal` names (`terminal`, `iterm`). Terminal.app opens
  a new window, iTerm2 a new tab. The first time, macOS asks whether your terminal may
  control Terminal or iTerm2. On Linux and Windows parley says it cannot open one yet;
  `claude attach <id>` (the id is in `claude agents`) does it by hand.
- **Voice in the opened session.** The session runs your plugins, parley's among them, with
  voice mode off. Type `/parley` in it to talk to it. A project you ask to have opened in
  your terminal from the start ("..., open it in my terminal") is an interactive session
  with voice mode on instead (see "From login, with no session open").

**A new project** is a short conversation. "Claude, start a new project called recipes and
set up a small web app for my recipes" makes the folder and starts the work there. Parley
asks only for what is missing and waits 40 seconds for each answer. An answer it cannot
read does not end the request: it asks again, up to twice, naming the choices. A folder is
found wherever it is in the answer ("let's put it inside of side work" for `side-work`).
"Never mind" drops the request.

- **No name.** "Claude, I want us to create a new project, it should be my presentation for
  tomorrow. Can you set that up?" gets "What shall I call it? Presentation?", and a yes is
  enough. When the sentence says what the project is for but gives no task, the session
  sets the project up from those words (a README and the first files that obviously belong
  to it) and does no more.
- **Your projects folder.** `projects_dir` is the folder you keep your projects in, with
  folders of your own inside it (`personal`, `lab`, `clients`) or projects directly in it.
  If it is not set, parley asks "Where do you keep your projects?". It looks for what you
  say ("in Documents, Projects") among the folders that are really there under your home
  folder, up to three levels down, never in hidden or system folders, and asks "Shall I
  save Documents, Projects as your projects folder?". Only a yes writes `projects_dir` to
  your config file. No folder that fits, two that fit equally, or anything but a yes:
  nothing is saved, and parley says you can set it by hand. It never makes that folder.
- **Where inside.** "Where in Projects should recipes go: personal, lab, clients, or right at
  the top?" lists up to five folders at the top of `projects_dir` that are not projects
  themselves, the one you chose last time first. Answer with one of them, "right at the
  top", or "a new folder called talks", which is made first; anything else ("yes", "I
  don't know") is asked again and never becomes a folder. Not asked when you said it
  already ("a new project called recipes in personal") or when there are no such folders.
  A project is never put inside another one: a folder with a repository in it, or one
  parley made, is refused as a place.
- **A folder that is there.** A name that is a folder at the top of `projects_dir` or one
  level down is that project, not a new one: it needs Claude Code's trust like any other,
  and parley says so when it is missing. Only the same name counts: "client B" is a new
  `client-b` next to `client-a`, never `client-a`.
- **When it is not clear.** A sentence that speaks of a new project without plainly asking
  for one ("a new project for the talk on Friday") gets "Are you asking me to create a new
  project?", with the sentence held. A yes goes on with everything it said; a no, or no
  answer, sends the sentence to Claude word for word, the way it would have gone. Anything
  else you say then sends the sentence on too, and goes where it would have gone itself. A
  held sentence that nobody sent on within 50 seconds (the listener that asked has gone) is
  dropped, never sent later. "The new project is going well" is not asked about.

### Settings and commands

Settings live in `~/.config/parley/config` (on Windows `%APPDATA%\parley\config`) and apply
from the next turn; every option is in [config.example](config.example) with its default and
its bounds.

    parley setup          keys and language
    parley doctor         check microphone, speaker, engines, one round trip (--report for a file)
    parley status         what is on, who is listening, the standby
    parley fleet          every session parley knows of, and what needs you
    parley off            switch every session off and release the microphone
    parley login          on, off or status for the standby at login, with no session open
    parley follow         on, off or status for following in VS Code
    parley log            recent activity (never your words)
    parley record export  the latest session's record (--format jsonl|md, --session, --since, --until)
    parley record wipe    forget every session's record
    parley voices         the ElevenLabs voices your key can use
    parley say TEXT       speak through the configured voices
    parley listen         transcribe one utterance and print it
    parley key get NAME   print a key `parley setup` stored (elevenlabs, anthropic); `key delete NAME` removes it
    parley where state    where parley keeps its state (`where config`: the config file)
    parley version        the version

## How it works

Claude Code's hooks drive the loop, so nothing depends on the model remembering to call a
tool, and nothing types into your terminal.

    Claude finishes ──► Stop hook ──► say what was not yet said ──► chime ──► listen
                                                                         │
            Claude wakes with your words  ◄── exit code 2 + stderr ◄── transcribe
                    │
                    ├─► UserPromptSubmit ──► listen from the first moment of the turn
                    ├─► MessageDisplay   ──► read Claude's 🔊 lines aloud as it writes them
                    ├─► PreToolUse hook  ──► say what the step is doing, when Claude is quiet
                    ├─► PreToolUse guard ──► refuse the call if you said "Claude, stop"
                    ├─► PreToolUse ask   ──► read a picker aloud and answer it
                    ├─► PermissionRequest ─► ask aloud, listen, allow or deny
                    ├─► SubagentStart/Stop ► count helper agents out and back
                    └─► PostToolUse hook ──► listen, and sort what you say

- **One binary, every hook.** Each hook is the same `parley` binary, which exits at once
  when voice mode is off. The Stop, PostToolUse and listening hooks are `asyncRewake`: they
  run in the background and wake Claude by exiting with code 2. Rust, because the hook runs
  on every tool call of every session and start-up cost is the whole budget.
- **No daemon.** Processes coordinate through kernel file locks (one for the microphone,
  one for the voice), which the kernel releases even if a process is killed. A listener
  exits when its session ends, a newer turn takes over, or its parent disappears. A small
  companion process says back what was understood and keeps the check-ins until the turn
  ends; it never opens the microphone.
- **Sorting is rules first.** Who a sentence is for is decided by `route.rs`, a pure
  function of the transcript. The name counts only where the sentence speaks to Claude
  ("Claude, ...", "Hey Claude"), not where it talks about it. A sentence the rules drop
  while Claude works gets a second look from a headless `claude` (Haiku) kept warm for the
  session (`lane.rs`), with no tools, hooks, plugins or session. An answer that is not one
  of the words it was asked for counts as no answer.
- **The turn ends when the sentence does.** Speech is streamed to ElevenLabs' live
  recogniser, which returns the words so far and how likely they are a finished sentence;
  the pause that ends a turn is shorter the more finished the sentence is. Any failure falls
  back to a fixed pause (`end_silence_ms`) and one upload.
- **"Now" means the next step.** Claude Code hands a hook's message to the model when the
  running tool call finishes; nothing a hook does interrupts a running command.
- **A held message stays in memory** of the listener that heard it, and is handed over when
  the turn ends.
- **The side answer is not a fork.** Parley gives the last 12,000 characters of the session
  to a small model (the API with a key, a headless `claude -p` without). Your session is
  never opened by anyone but Claude Code.
- **Receipts are kept sound.** The first time, the ElevenLabs voice says a receipt and
  parley keeps the sound; after that it plays from disk. Only parley's own phrases are kept.
- **HTTPS through the system's `curl`**, with keys on its stdin, never on a command line.

## Privacy and safety

- **The microphone.** It is open while voice mode is on; a session's listener releases it
  after `idle_minutes` (30) with nothing said and no tool call. **With the standby on (the
  default), the microphone stays open** while any session has voice mode on or asleep, up to
  `standby_hours` (8) after you last used parley, and macOS shows it in use all that time.
  `parley off` ends all of it; `standby = off` keeps the microphone closed between listeners.
  **With `parley login on`, the microphone is open from login** whenever no session's
  listener holds it, all day, and the menu bar (on macOS) shows it.
- **The standby at login sends nothing while it rests.** At login nobody has used parley, so
  the cloud window above is closed, and this standby never opens it: without whisper-cli
  and its model it keeps the microphone closed and says so (`parley login status`, the menu
  bar), and `parley login on` refuses. Resting, it hears short utterances on this computer
  and drops everything that is not the name. With no session open, only the name itself
  opens the full mode: never a near miss such as "cloud", a wake phrase without the name, or
  "mic on". Only then does the request that follows go to the recogniser a session uses
  (ElevenLabs, unless `stt = whisper`), the same rule as for any sentence said by name, and
  at most 30 seconds of it: a longer one is dropped whole and nothing of it is sent, and one
  cut off by `parley off` or Stop listening is never transcribed. Answers to its own
  questions without the name are heard on this computer, as in resting. Nothing it hears is
  kept or logged. Opening Claude Code in a project by voice needs `work_jobs = on`, and that
  session runs in the default permission mode.
- **What the standby does with what it hears.** It looks at utterances of 3.6 seconds or
  less, and, with a local recogniser, at the first two seconds of longer ones. With
  whisper-cli and its model installed, they are transcribed on this computer and nothing
  leaves it unless it starts with the name. **Without a local
  recogniser, short utterances go to ElevenLabs** to find the name, and only for
  `standby_cloud_minutes` (120) after you last used parley; then the standby ends.
  `parley status` says which it is. Nothing it hears is kept or logged.
- **Transcription.** With ElevenLabs, everything said while parley listens goes to
  ElevenLabs, including speech that turns out not to be for Claude, while you speak
  (`stt_live = on`). `stt = whisper` keeps all audio on your computer.
- **The record on disk.** Unless `record = off`, parley keeps a record of each voice session
  in `~/.local/state/parley/<session>.record` (mode 0600; on Windows under
  `%LOCALAPPDATA%\parley\state`, private through your profile's access control). It is the
  full account of the session while voice mode is on: every sentence transcribed, including
  those judged not for Claude (a phone call, a television, someone else in the room) and
  where each went; every prompt you typed (a slash command as typed); every message of
  Claude's in full with the lines read aloud; what parley said; the switches; and a
  background question's request and answer. Not kept: what is said with the microphone off,
  a helper agent's text, tool calls and results, and anything from before voice mode was on.
  The last recap is kept as `<session>.recap.md` and, for a long session, the recap's
  digest as `<session>.digest` (both 0600). A record is deleted seven days after it was last
  written (`record_days`) and capped at 8 MB. Say "forget what you heard" (this session) or
  run `parley record wipe` (every session). With `record = off` nothing is kept except that a
  sentence held back waits two minutes in `<session>.missed` so that "you missed that" can
  still send it. The first time a record is kept, parley says so once.
- **The log** records that something was heard and how it was sorted, never what. Scratch
  audio is deleted once transcribed. Your words reach helper processes, `curl` and `claude`
  through pipes and stdin, never a command line, and neither do the keys. While "Lab notes
  or home notes?" waits for its answer (20 seconds), the request is kept in `jobs.ask` in
  the state directory and deleted with the next thing heard.
- **Where each kind of sentence goes** after it has been transcribed:

  | Sorted as | Leaves parley for | What is sent |
  | :-- | :-- | :-- |
  | not for Claude: said by name, or shorter than three words | nowhere | Nothing. Kept in the record, sent only if you ask. |
  | any other sentence heard while Claude works, with `wake = smart` | Anthropic, through your Claude Code login | The sentence and the last 1,500 characters of the session, to a headless `claude` with no tools, hooks or session, for one word in reply. `wake = work` keeps this on your computer. |
  | a sentence without the name on a closed floor, with `wake = smart` | Anthropic, through your Claude Code login | The sentence, the last 1,500 characters of the session and the minutes since the reply, for one word. Only "yes" delivers it. |
  | steer, for later | your Claude Code session | The sentence, as a message to Claude. |
  | stop | nowhere | Nothing. Claude is shown one fixed sentence when its tool call is refused. |
  | side question, with an Anthropic key | the Anthropic API, under that key | The question and the last 12,000 characters of the session: what you and Claude wrote, which tools Claude used (its description of a command, a file's name, a search pattern; never a command line) and the first 300 characters of each tool result. |
  | side question, without a key | Anthropic, through your Claude Code login | The same, to a headless `claude -p` with no tools, hooks, plugins, MCP servers or session. |
  | "recap" | Anthropic, through your Claude Code login | The whole session: the record and, for what it does not hold, the messages in Claude Code's transcript (never tool calls or their output), to a headless `claude -p` (`recap_model`) with no tools, hooks or session. Nothing with `record = off`. |
  | the check-in, with `wake = smart` and `checkin = live` | Anthropic, through your Claude Code login | What you asked for, the last line Claude said aloud, its last four steps as it described them (never a command line), how many helpers are out and how long it has been. |
  | "voice off" without the name, "you missed that" in words the list does not know, a yes to a prompt in words the list does not know | Anthropic, through your Claude Code login | The words (and for a prompt, what was asked), for one word or one line in reply. |
  | "what needs me?", "what's running" | nowhere, or Anthropic when a session's small model is already running | The sessions' names and states, to word the answer; otherwise it is composed on your computer. |
  | "switch to shop", "tell the shop one to ..." or the answer to "Which one?", in words the rules do not place | Anthropic, through your Claude Code login | The sentence and the sessions' names. |
  | a step Claude takes that could go either way, with `wake = smart` | Anthropic, through your Claude Code login | Claude's description of the step (never a command line) and the last 1,500 characters of the session, for one word. Without an Anthropic key, the step's description again, for the line that is said. |
  | "in the shop repo, ..." for a project nobody has open | Anthropic, through your Claude Code login | With `wake = smart`: the sentence, the open sessions' names and the names of the folders Claude Code knows, for one line. For a question: the request, to a headless `claude -p` in that folder that reads its files (Read, Grep and Glob only). For work (`work_jobs = on`): the request, on stdin, to a background session of Claude Code in that folder with your own settings, which can edit its files. |
  | speech the standby hears | nowhere with whisper-cli; ElevenLabs without it | Short utterances, to find the name. |
  | speech the standby at login hears while it rests | nowhere | Nothing: it listens only with whisper-cli. |
  | a request after the name, to a standby (full mode) | ElevenLabs, or nowhere with `stt = whisper` | That request, as any turn said by name, at most 30 seconds of sound. With no session open, only the name itself opens it. An answer to a question it asked, without the name, is heard with whisper-cli as in resting. |
  | "open it in my terminal", "open Claude in shop" (`work_jobs = on`) | your terminal, through `osascript` | The folder and the `claude` command with `--permission-mode default`, and a one-time token. Your sentence waits in the state directory (`opened.<token>`, 0600) and reaches the session as its first prompt through its strip, never on a command line. |
  | an answer to a prompt read aloud | your Claude Code session | "Yes", "no", "always", an option, or your sentence as the reason a call was refused. |
  | parley's own commands (voice off, mute, now, cancel, follow, read back, forget) | nowhere | Nothing. |

  Every spoken line, a side answer included, goes to ElevenLabs to be voiced when that is
  the voice in use.
- **With an Anthropic key**, three more things go to Anthropic under that key: what you said
  to Claude and the line parley last read aloud (for the acknowledgement), a tool's name and
  Claude's description of the call, never a command or a path's contents (for step
  narration), and a sentence said by name that the rules could not place (for a second
  opinion). `ack = off`, `narrate_tools = off` and `route_model = off` stop each. If
  `ANTHROPIC_API_KEY` is set where Claude Code runs, parley finds it; `parley status` says so.
- **Speech recognition mishears, and any voice is a voice.** Claude is told with every
  spoken message that it may be misheard and asked to confirm before anything destructive;
  Claude Code's own permission prompts still apply. A voice from a video or another person
  is taken as yours on your turn, and anyone who says "Claude, ..." while it works is
  steering it. With `work_jobs = on`, the same voice can start work that edits files in a
  trusted project while nobody is at the keyboard; anything beyond edits in that folder
  still waits for you at Claude Code's own prompt.
- **Claude Code labels what a hook delivers as an automated notification**, not user input.
  The skill text tells Claude that parley is your microphone, but a model may now and then
  decline a spoken instruction, or auto permission mode refuse an action you approved by
  voice. Typing the same words always works.

## The record

`<session>.record` is JSON Lines, one object per row, oldest first. The schema is
`parley.record/1`: fields may be added, none renamed or changed in meaning without a new
version. The full description is at the top of `engine/src/record.rs`.

| Field | In | Meaning |
| :-- | :-- | :-- |
| `id` | every row | A string, unique in the file. |
| `at` | every row | ISO 8601, UTC, with milliseconds: `2026-11-30T17:34:28.123Z`. |
| `role` | every row | `user`, `assistant`, `parley` or `system`. |
| `via` | every row | `user`: `spoken` or `typed`. `assistant`: `display` (as shown, text before a tool call included), `stop` (the turn's last message) or `job` (a background question's answer). `parley`: `voice`. `system`: `voice`, `strip`, `typed` or `command`. |
| `text` | every row | The words, in full and verbatim. |
| `schema`, `session` | the first row | `parley.record/1` and Claude Code's session id. |
| `route` | `user` | `delivered`, `queued`, `side question`, `stop`, `answer` (to a prompt read aloud), `held back`, `sound check`, `command`, `wake` or `job`. |
| `why`, `sent_later` | `user`, held back | How that was decided, and `true` once it was passed on at your word. |
| `spoken` | `assistant` | The lines read aloud, in order; empty while muted. |
| `message_id` | `assistant` | Claude Code's id for the message, when it gave one. |
| `project`, `job_session` | `assistant`, `job` | The folder a background question was looked into, and the headless session that wrote the answer. |
| `kind` | `parley`, `system` | `parley`: `receipt`, `notice`, `step`, `check-in`, `side answer`, `sound check`, `recap`, `job started` or `job`. `system`: `switch`, with `text` one of `mic-off`, `mic-on`, `mute`, `unmute`, `voice-on`, `voice-off`, `compact`, `standard`. |
| `heard` | `system`, a switch by voice | The words that threw it. |

`parley record export` and the recap fill the gaps (before the record began, or while voice
mode was off) from Claude Code's own transcript of the session, read when they run and never
written into the record. Those rows have `via` `transcript`: your prompts (`as` `typed` or
`spoken`), Claude's text messages, and Claude Code's summary of a compacted part whose
messages are gone. Tool calls and output, helper agents, reminders and notifications are
never taken.

    parley record export                       # the latest session, as JSON Lines
    parley record export --format md           # as a transcript to read
    parley record export --session <id>        # another session's (ids are the file names)
    parley record export --since 2026-11-30T13:00:00Z --until 2026-11-30T18:00:00Z
    parley record export --record-only         # without Claude Code's transcript

## What has been verified, and what has not

**By the test suite** (`cd engine && cargo test --release`; 477 tests, about three minutes once built,
and three more run by hand against the real small model):
it passes on macOS on Apple Silicon. CI runs it on macOS and Linux, and on Windows without
failing the run; the engine and every test compile for `x86_64-pc-windows-msvc`. The
end-to-end tests run the real binary as Claude Code does, with recorded audio as the
microphone, a file as the speaker, a local server standing in for ElevenLabs and the
Anthropic API, and one stand-in program (`engine/fake`) for `claude`, VS Code, `say` and
the rest. They cover the loop and every fallback, the five languages, the prompts answered
by voice, the routes and their receipts, the second look, the standby, several sessions,
moving the voice between sessions (switching, "which sessions do I have?", "tell shop to
...", the news lines and "take me there", "Claude, stop" from anywhere), question jobs (only
Read, Grep and Glob, the request on stdin, never in the log), work jobs
(the flags of `claude --bg`, the setting, trust, open and stop), new projects (the
projects folder asked for and saved only after a yes, where inside it, a folder that is
there, a link out, the question back and the sentence it holds), the
record and its export, and that neither a key nor your words reach a log, a file outside
the record or a process listing.

**Sorting, on a labelled corpus** of 234 utterances (`engine/tests/corpus.tsv`): English and
Swedish, with German, French and Spanish samples, misheard names ("cloud", "clawed",
"klod"), and 71 sentences of background speech (television, podcasts about the cloud and
about Claude, phone calls, thinking aloud). By the rules alone 232 are sorted as labelled,
and no background sentence reaches Claude; the test fails otherwise. One background question
that opens like a side question ("Quick question, are you coming to dinner on Friday?") is
answered aloud as one, as designed. The two misses are a
steer taken for background speech where the name was misheard as an ordinary word *and* the
comma after it was lost.

**By hand, in live Claude Code sessions** (2.1.322, with recordings as the microphone, a file
as the speaker and the real ElevenLabs services): a permission prompt approved by a spoken
yes, a plan sent back with a spoken change, a picker answered with "the second one", lines
read while a task ran, "Claude, stop" refusing the next tool call, a message held for later
and handed over, and a spoken steer followed (3 of 3, Haiku). The second look, the check-in, the question
back for "voice off", the closed floor, the sign of life, the fleet answer and the session a
sentence names were run against the real small model (about 0.45 to 0.9 s a line). A question job's flags
were run once against the real `claude` in a scratch folder: it had Glob, Grep and Read as
its only tools and created nothing. For work jobs, `claude --bg` (2.1.322, Haiku) was run
four times in scratch folders, by hand and not through parley: it takes `-n`, `--model`,
`--permission-mode acceptEdits` and `--append-system-prompt` and the prompt on stdin, and
prints `backgrounded · <id> · <name>`; it ignores `--session-id`; it ran in a folder
Claude Code had never trusted without asking; in `acceptEdits` a file was written and
`rm` ran in the folder without a prompt, while `curl` waited, listed by `claude agents
--json` as `"state": "blocked"`, `"waitingFor": "permission prompt"`; `claude stop` and
`claude rm` ended it. Parley's plugin ran in the background session (its hooks and its
strip). The small model's reading of a new project was run against the real model with six
sentences: two requests for a new project said the way people talk (one with the name
late, one with none) and a Swedish one were read as `new`, and "the new project is going
well", "the new project called for a rewrite" and "tell me about the project" as `none`,
in 0.6 to 1.4 s.

**The standby at login** is tested the same way (`engine/tests/at_login.rs`): with no
session and past `standby_hours`, parking for a listener and taking the microphone back,
the name alone and then a long request, the owner's sentence in one breath, falling back to
resting after silence, nothing sent while it rests or without whisper-cli, a job and a new
project started with no session open, the terminal asked for `claude` with the one-time
token and the default permission mode (a stand-in `osascript`), the opened session's voice
mode and first prompt, delivered only once its strip took it, and kept and said once when
the session did not start or its strip did not take it, two opens each with a token of
their own, opening refused with `work_jobs = off`, wake phrases, "mic on" and a near miss
opening nothing with no session open, a request past 30 seconds dropped whole, a request cut
off by `parley off` never sent, a long answer without the name not taken, its own question
not taken for the answer (a stand-in microphone that hears the speaker), a `parley off`
holding while it is about to be started again, one
standby at a time, and `parley login on|off|status` writing and removing the LaunchAgent or
the systemd unit in a scratch home with stand-ins for `launchctl` and `systemctl`. The
Parley app is built by `scripts/check.sh` and its menu and restart logic checked
(`clicks/BridgeCheck.swift`); its menu bar item, the microphone prompt and a real login
were not seen on a screen.

**Not verified:**

- The standby at login on a real Mac: the LaunchAgent starting the app at login, macOS
  asking for the microphone for Parley, the menu bar item, a session opened in a real
  Terminal or iTerm2 tab with voice mode on, and Claude Code's trust question there. On
  Linux: the systemd user unit, and whether a user service reaches the sound server
  (PipeWire or PulseAudio) on a given desktop.

- A real microphone in a real room over a day of use, with a strong main model.
- Linux and Windows with a real microphone and speaker, and Claude Code's hooks on either.
- A standby with a real microphone, and whether macOS keeps a detached standby's microphone
  access after the terminal that started it quits.
- A wireless headset on this version, and whether 0.35 s wakes one after a long idle.
- Talking over the voice on loudspeakers: that needs echo cancellation, which is not there.
- The live Anthropic Messages API (used only with your own key): tested against a stand-in.
- A question job's `<start>` reading against the real small model, and how long real
  questions take.
- Work jobs, and moving the voice between sessions (switching, the picker, "tell shop to
  ...", the news lines, "Claude, stop" from anywhere), end to end with the real `claude` and
  the real services: they are tested against the stand-ins only (`engine/fake` for `claude`,
  a local server for the APIs). A click on a row of the strip's picker is tested in two
  halves: the strip's link (`plugin/hooks/strip.test.tsx`) and what the engine does with
  it; a click in a real terminal was not. Opening a terminal (`osascript` with Terminal.app and
  iTerm2, and the permission macOS asks for) was not run on a screen, and neither was
  `claude attach`.
- The new-project conversation with a real microphone. A sentence held by "are you asking
  me to create a new project?" and sent on after a no is tested through a session's own
  listener; through the standby it is tested only for the questions about the projects
  folder and where inside it.
- The VS Code extension panel and the desktop app as hosts. Use the `claude` command in a
  terminal (VS Code's integrated terminal is fine).

## Troubleshooting

| Symptom | Likely cause and fix |
| :-- | :-- |
| "I can't hear the microphone" | The terminal app lacks microphone access: System Settings > Privacy & Security > Microphone. On Linux, check that the input is not muted (`pavucontrol`, `wpctl status`). |
| It cuts you off mid-sentence | Raise `end_extra_ms` (for example 1000 or 1500). If it still happens, `stt_live = off`. |
| It is slow to react after you stop | `end_extra_ms = 0`; a breath between words may then cut you off. |
| It reacts to things not meant for it | `wake = work` requires the name while Claude works, `wake = always` always. Or shorten `reply_window_s`. |
| It does not react after a long pause | The floor closed (falling chime). Start with "Claude". |
| It does not react to "Claude, ..." while working | `parley log` says how each sentence was sorted. Pause briefly after the name, or add the recogniser's spelling to `wake_words`. |
| AirPods sound like a phone call | Parley is listening on their microphone. `parley status` shows which microphone is chosen and why. |
| Too much or too little talk | `detail = low` or `detail = high`; `receipts = off` drops the confirmations. |
| "By the way" gets no answer | `parley status` shows who answers side questions. Without a key it needs `claude` on the PATH. |
| Claude did not stop | "Claude, stop" takes effect when the running command ends. Esc stops it now. |
| Nothing is spoken | `parley say hello`, then `parley log`. |
| `/parley` does nothing | `claude plugin list` should show parley; run `bash install.sh` again. |

## Development and contributing

[CONTRIBUTING.md](CONTRIBUTING.md) has the setup, the checks, how the tests run without
hardware and the rules a change keeps. Security problems: [SECURITY.md](SECURITY.md).

    scripts/check.sh                                          # every check CI runs
    cd engine && cargo test --release route:: -- --nocapture  # the sorting corpus report

About 26,000 lines of Rust in `engine/src`, one job per file: `hooks.rs` (the Claude Code
events), `listen.rs` (speak, hear, hand over), `route.rs` (who a sentence is for), `lane.rs`
(the second look), `ask.rs` (prompts asked aloud), `stream.rs` (live transcription),
`vad.rs` (turn detection), `audio.rs` (devices), `engines.rs` (speech in and out), `live.rs`
(what you hear while Claude works), `surface.rs` (what is worth saying), `side.rs` (the side
question), `record.rs` and `recap.rs`, `standby.rs`, `fleet.rs`, `front.rs`, `jobs.rs`, `work.rs` and
`new_project.rs` (several sessions and projects), `follow.rs` (VS Code), `doctor.rs` (the commands), and `os/`
(everything that differs between macOS, Linux and Windows). Dependencies: `cpal`,
`serde_json`, `tungstenite`, `libc` (macOS and Linux), and on Windows `windows-sys` and
`windows`, both already in the tree through `native-tls` and `cpal`. `engine/launcher` is
the windowed program Windows hands a `parley://` click to.

## Credit

Parley was written after studying three MIT-licensed projects, and keeps their ideas that
hold up in daily use: pause-ended turns with a pre-roll, muting while speaking, a short
spoken line apart from the written reply, cloud-to-local fallback, a wake word, chimes, and
a lock so that sessions do not talk over each other. No code was taken from them.

- [VoiceMode](https://github.com/mbailey/voicemode)
- [handsfree-claude](https://github.com/Nimeshka/handsfree-claude)
- [handsfree-voice](https://github.com/Livicianaa/handsfree-voice)

Not affiliated with Anthropic or ElevenLabs. MIT license, see [LICENSE](LICENSE).
