# Spike for 1.2: what Claude Code and macOS actually do

Measured on 2026-11-29 with Claude Code 2.1.322, macOS 26 (Darwin 25.4), VS Code 1.137, on an
Apple Silicon Mac. Every Claude session here was a throwaway one, created in a temporary
directory with a test hook, on Haiku. Numbers are wall-clock from this machine.

Each finding ends with what it changed in the design.

## 1. When does an `asyncRewake` exit 2 reach Claude?

A test hook logged every event with a timestamp and, on a chosen event, slept and exited 2 with a
marker on stderr. Claude ran three `sleep 10` commands one after another.

| Case | What happened |
| :-- | :-- |
| Interactive session, PostToolUse hook exits 2 while the next tool call is running | Claude Code queued the message the instant the hook exited (`queue-operation: enqueue`) and delivered it when the running tool call finished, 8.7 s later (`absorbed_mid_turn`). The running command was not interrupted. |
| Interactive, Stop hook exits 2 while Claude is idle | Claude was woken 82 ms after the exit and made its first tool call 1.3 s after it. |
| Interactive, the same from a UserPromptSubmit hook and from a PreToolUse hook | Both work exactly like PostToolUse: queued at once, delivered at the next tool boundary. |
| Headless (`claude -p`), PostToolUse `asyncRewake` | Not asynchronous at all. The tool result was held back until the hook exited (3 s and 16 s in two runs) and the message came as an ordinary blocking hook error. `async: true` does run in the background there, and is cancelled at teardown. |

Three more things the transcript showed:

- A message delivered this way is wrapped by Claude Code as
  `<task-notification><summary>Stop hook feedback</summary>` followed by
  `Stop hook blocking error from command "PostToolUse:Bash": ...`, under a preamble that begins
  `[SYSTEM NOTIFICATION - NOT USER INPUT]` and says that no human input has been received.
- Because of that preamble, whether the model acts on spoken words is not guaranteed. Haiku ignored
  a mid-turn message in 3 of 3 runs without any priming and in 1 of 2 runs when the session had
  been told that 🎙 messages are the user's speech. An idle wake with the skill text in context was
  followed (1 of 1).
- Every delivery, idle or mid-turn, also fires `UserPromptSubmit`, with a `prompt` that starts
  with `<task-notification>`.

What this changed:

- **"Steer" is honest about its timing.** It reaches Claude when the tool call that is running
  ends, never sooner. Nothing a hook can do interrupts a running command; that is still Esc.
- **A steer is not held back for an undo window.** The hook's exit is the delivery, so holding it
  for a few seconds can miss the very boundary it was waiting for, and the next one may be minutes
  away. "No, now" moves a queued message forward; a steer that is already on its way cannot be
  recalled. This is the one place the agreed design was narrowed.
- **A bug in 1.1 was found and fixed.** The `UserPromptSubmit` that follows every wake was taken
  for a typed turn: it replaced the companion process, which silently dropped the acknowledgement
  it was about to speak, and it added the voice note a second time. It went unnoticed because the
  acknowledgement needs an Anthropic key. Notifications are now recognised.
- **A listener now starts with the turn.** A second, `asyncRewake` UserPromptSubmit hook listens
  from the moment Claude starts working, instead of from the end of its first tool call.
- **The skill text now explains the wrapper**, so that the model knows the notification label is
  about the transport and the words after 🎙 are the user's. Timing tests must use an interactive
  session: headless mode behaves differently.

## 2. A side answer without an Anthropic key

Base session: Haiku, about 72,000 tokens of context (a full personal setup plus a 78 KB file). The
question went in on stdin every time. "Answer" is when the `result` line arrived on a
`stream-json` output; the process itself needs about 0.9 s more to exit.

| Way | Answer after (ms) | Notes |
| :-- | :-- | :-- |
| `claude -p --resume ID --fork-session --model haiku` (plain), wall-clock to exit | 4260 cold, 3884 | Leaves a full copy of the transcript (about 500 KB here) as a new session each time. |
| Fork with `--no-session-persistence --safe-mode`, streamed, prompt cache hit | 1716, 1916, 2091, 2112, 2195 (p50 2091, max 2195) | No file left behind. The cache hit exists only because the base session was also Haiku. |
| The same with the cache missed, as a fork onto another model would be | 2507 | Cost 2.5 cents for this small session, and grows with the session. |
| No resume: `claude -p --model haiku --safe-mode --no-session-persistence --tools "" --strict-mcp-config --disable-slash-commands --system-prompt ...`, a short transcript tail on stdin, streamed | 1057, 1057, 1102, 1219, 1244 (p50 1102, max 1244) | About 730 input tokens. Process exit at 1995 to 2139. |

The fork never wrote into the original: the transcript's SHA-1 and line count were identical
before and after nine forks, and a marker string in the fork's question never appeared in it. That
held while the original session was open and idle, and while it was in the middle of a tool call
(the fork correctly said which commands had finished; the live turn then completed normally).

What this changed: **the no-key engine is not a fork.** Parley reads a bounded tail of the
transcript itself and hands it to a fresh headless Haiku, the same material and prompt the API
engine uses. Reasons, all measured or structural:

- It answers in about half the time (p50 1.1 s against 2.1 s), and that does not grow with the
  session.
- Its cost is bounded. A fork sends the whole session to Haiku uncached whenever the session runs
  on another model, on every question.
- It cannot touch the live session because it never opens it: there is no `--resume`.
- A fork keeps the session's tools unless they are switched off. A side question must not be able
  to edit files.
- A session larger than Haiku's context window cannot be forked onto Haiku at all.

The price is that the side model sees only the recent part of the session. Its prompt makes it
say so when the answer is not there.

## 3. PreToolUse deny as "stop"

A synchronous PreToolUse hook denied Claude's second tool call with the reason "The user said by
voice: stop. Do not call any more tools ...".

| Hook output | What Claude did |
| :-- | :-- |
| `permissionDecision: "deny"` with the reason | Stopped. 2.2 s later it had written one line saying what was done and what was not, and the Stop hook fired as usual. |
| The same plus `continue: false` and `stopReason` | The turn ended at once with "hook stopped continuation". No reply and **no Stop hook**: Parley would have nothing to read aloud and would not start listening. The session stayed usable. |

What this changed: stop uses the denial alone, and keeps denying every tool call until the turn
ends, so the stop holds even if the model tries another tool. `continue: false` is not used,
because it would leave the user in silence. A denial needs a synchronous hook, so the guard that
used to run only for AskUserQuestion now runs before every tool call.

## 4. Opening a file in VS Code without taking focus

iTerm was the frontmost app; VS Code was running with the project open in one of three windows.
The frontmost app was read with `lsappinfo front` at 0.3, 1, 2 and 4 s after each call.

| Call | Result |
| :-- | :-- |
| `open -g -a "Visual Studio Code" FILE` | Returned in 110 ms. The file became the active editor in the window that has the project open. iTerm stayed frontmost throughout. No line number can be given this way. |
| `open -g "vscode://file/PATH:LINE"` | Returned in 98 ms and kept focus, but VS Code asks for confirmation before it opens a file from a URL, and while that dialog is up it stops answering `code --status`. Not usable. |
| `code --reuse-window --goto FILE:LINE` | Not measured: the dialog above blocked VS Code for the rest of the spike. That this call brings VS Code to the front is the author's own report from daily use of the old hook, and is the reason for this work. |

What this changed: Parley asks which app is frontmost. If it is VS Code, the file is opened with
`code --reuse-window --goto FILE:LINE`, which changes nothing about focus because VS Code already
has it. Otherwise the file is opened with `open -g -a`, in the background and without a line. The
frontmost check replaces `TERM_PROGRAM=vscode` as the test for "the user is working in VS Code":
a terminal inside VS Code says where Claude runs, not where the user is looking.

## 5. Afterwards: version 1.2 in a live session

Not part of the spike, but the same kind of evidence. With the code written, the plugin was
loaded into one throwaway interactive session (`--plugin-dir`, Haiku, an empty project), with a
recording as the microphone (sentences spoken by the configured ElevenLabs voice into a file), a
file as the speaker, and the real ElevenLabs services. Parley's own state and settings were in a
temporary directory; the installed copy and its settings were not involved.

| Said (from a recording) | What happened |
| :-- | :-- |
| `/parley`, typed | Voice mode on; "Hi, I'm listening." spoken into the file. |
| "Claude, stop." three seconds into a turn of three `sleep 10` commands | Heard by the listener that starts with the turn, while the first command was still running. Scribe took 601 ms. Claude's second tool call was refused with the stop sentence, Claude said what had run and what had not, with a 🔊 line, and the Stop hook cleared the stop. |
| "Claude, when you're done, run the full test suite." during a turn of two `sleep 9` commands | Sorted as "for later" (Scribe 751 ms), held with only a marker on disk. When the turn ended its reply was spoken, the listener handed the message over by exiting 2, and Claude started a new turn on it (it looked for a test suite and reported there was none). |
| "Claude, skip the remaining commands and just say banana." during the first of three commands, three rounds | Delivered when the first command finished. Claude answered "banana" and skipped the rest, 3 of 3. Rounds two and three had round one in their history, so this is one sample and two repeats. |

This is the first time the skill text explained Claude Code's "not user input" label, and the
first time a steer was followed every time. It is also one session on one model.

## Not answered by the spike

- Whether a strong main model follows a mid-turn steer as reliably as Haiku did with the final
  skill text. Only Haiku was run, to keep usage small.
- `code --goto` and focus, as noted above.
