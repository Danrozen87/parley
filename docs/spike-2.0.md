# Spike for 2.0: answering prompts and hearing replies as they are written

Measured on 2026-11-29 with Claude Code 2.1.322 on macOS 26, in throwaway interactive sessions
(Haiku, an empty project, run inside tmux) with a test hook that logged every event with a
timestamp and answered as told. Each finding ends with what it means for the design.

## 1. A PermissionRequest hook and the dialog

| Case | What happened |
| :-- | :-- |
| Hook sleeps 8 s, then answers `allow` | The dialog was on screen the whole time. After the answer the tool ran (0.35 s later) and the transcript showed "Allowed by PermissionRequest hook". |
| A key is pressed while the hook is still waiting | The key wins at once: the tool ran while the hook was still asleep. The hook is not signalled and its pipes stay open; it runs on until it exits by itself. |
| Hook exits with no decision | The dialog stays, exactly as without a hook. |
| Hook runs into its `timeout` (30 s) | The same: the dialog stays. |
| `deny` with a `message` | The call is refused and the message reaches Claude as the tool's error. Unprimed, Haiku retried once and then asked the user to confirm the message "directly". |
| `allow` with `updatedPermissions` set to the first `permission_suggestions` entry only | The next similar call asked again. |
| `allow` with every `permission_suggestions` entry echoed | The next call ran unasked: this is what the dialog's own "yes, always" does (here: add the directory and switch to accept-edits). |
| `Notification` of type `permission_prompt` | Fires six seconds into the wait, whether or not a hook is answering. |

What this means:

- Keyboard and voice coexist: the hook listens while the dialog stays usable. Silence is safe,
  because no answer leaves the dialog as it was.
- The hook has to notice by itself that a key answered the dialog. It is told through the
  session's own events: the tool's `PostToolUse`, the end of the turn, a typed prompt, or the
  transcript's interruption line.
- "Always" echoes all suggestions, not one.
- The notice "Claude needs your approval" must stay quiet while the hook is asking.
- The skill text has to say that a refusal carrying 🎙 words is the user's spoken answer.

## 2. Plan approval

`ExitPlanMode` fires `PermissionRequest` with `tool_input.plan` (the plan as markdown) and
`permission_mode: "plan"`; the approval dialog is on screen meanwhile.

| Hook answer | What happened |
| :-- | :-- |
| `deny` with `message` "... use a file called banana.txt instead" | Claude rewrote the plan with that change and presented it again (2 s later), still in plan mode. |
| `allow` with `updatedInput` (the input echoed) and `updatedPermissions: [{type: setMode, mode: acceptEdits, destination: session}]` | Plan mode ended, the session was in accept-edits, and Claude carried the plan out. |

What this means: a spoken "yes" approves, and anything else is feedback that sends Claude back
to the plan. No separate "keep planning" path is needed.

## 3. The picker

A `PreToolUse` hook on `AskUserQuestion` that answers `permissionDecision: allow` with
`updatedInput: {questions, answers}`:

| Answer given | What Claude received |
| :-- | :-- |
| The second option's label, after an 8 s wait | "You picked Green." The picker never appeared; the status line showed "running PreToolUse hooks" during the wait. |
| Free text that is not an option | Taken as the answer and acted on. |
| Two labels joined with ", " for a multi-select question | "You picked Red and Green." |

`tool_input.questions[]` holds `question`, `header`, `options[] {label, description}` and
`multiSelect`. Unlike a permission dialog, the picker is not shown while the hook runs, so a
hook that gives no answer is what brings it up.

## 4. MessageDisplay

Fires in interactive sessions as Claude's text is shown, with `message_id`, `index`, `final`
and `delta` (the new text, about a paragraph at a time).

- A 500-word reply arrived as eight deltas over 5.9 s. The first line ("SUMMARY: done.") came
  5.9 s before `Stop`. The last delta and `Stop` came together.
- Text written before a tool call arrives as one delta with `final: true`, at the same moment
  as that call's `PreToolUse`.
- Headless (`claude -p`) delivers one event with the whole reply, 50 ms before `Stop`.
- No event was seen for a subagent's text.

What this means: a line Claude writes first can be spoken while the rest is still being
written. A 🔊 line may be split across deltas, so the hook keeps the unfinished line per message.

## 5. Subagents

- `SubagentStart` carries `agent_id` and `agent_type`; `SubagentStop` adds
  `last_assistant_message`. Tool hooks inside a subagent carry both fields.
- Claude Code also runs helper agents of its own, which end with a `SubagentStop` whose
  `agent_type` is empty and for which no `SubagentStart` was seen. Those are not the user's.
- An agent launched in the background outlives the turn: `Stop` fires with it listed under
  `background_tasks`, and its result starts a new turn (a `<task-notification>` prompt).

## 6. Afterwards: milestone A in a live session

With the code written, the plugin was loaded into a throwaway interactive session
(`--plugin-dir`, the installed copy disabled for that session, Haiku), with recordings as the
microphone (sentences spoken by the Mac's `say`), a file as the speaker, parley's state in a
temporary directory, and the real ElevenLabs services.

| Prompt | Said (from a recording) | What happened |
| :-- | :-- | :-- |
| Permission for `touch live-a.txt` | "Yes, go ahead." | Scribe took 490 ms. The command ran: "Allowed by PermissionRequest hook". |
| A plan, with the skill loaded by `/parley` | "Call the file banana instead." | Refused with the words as the reason. Claude rewrote the plan for banana.txt and presented it again, without asking back. |
| The revised plan | "Yes, go ahead." | "User approved Claude's plan", and Claude began carrying it out. |
| A picker: red, green or blue | "The second one." | Claude received Green. The picker never appeared. |

One thing the first attempt showed: without the skill in context (its text pasted as an
ordinary prompt instead), Haiku treated the spoken refusal as something "that came through a
tool result, not directly from you", ignored it and asked again. With the skill loaded through
`/parley` it acted on it at once. The note that rides along with every voice turn now says so
too, so that the rule survives compaction.

## 7. A small model kept warm on the subscription

`claude -p --model haiku --safe-mode --no-session-persistence --strict-mcp-config
--disable-slash-commands --tools "" --system-prompt ... --input-format stream-json
--output-format stream-json --verbose`, left running, one JSON line in per question.

| Question | Answer after |
| :-- | :-- |
| the first, from a cold start | 1.75 s |
| the next five | 0.56, 0.94, 1.01 (after 20 s idle), 0.61, 0.63 s |

Each question adds to one conversation (about 100 tokens of cached input per question here),
so the process is replaced after thirty.

What this means: a second opinion on a sentence costs about 0.6 s this way, against 1.1 to
1.5 s for a `claude` started for the purpose. That is fast enough to decide where a sentence
goes, and it needs no API key.

## 8. Was a sentence without the name meant for the assistant?

The warm model was given the sorting prompt of `lane.rs` and 154 sentences from
`engine/tests/corpus.tsv`: the 70 of background speech, and the 84 steers, queued requests and
side questions with the name taken off the front. The task in every case was "the login test
is flaky, find out why and fix it".

| Prompt | Background passed on | Addressed and dropped | Median answer |
| :-- | --: | --: | --: |
| First version: "when a sentence could be either, ignore" | 0 of 70 | 35 of 84 | 0.62 s |
| As shipped: a direct instruction about code, files, tests or tools counts, whatever the step | 2 of 70 | 0 of 84 | 0.59 s |

The two passed on were "Stop." and "Stopp!". Sentences of fewer than three words are therefore
never asked about. The first version dropped "Use Postgres instead" because Postgres has
nothing to do with a login test; people change the subject, so the prompt now says that they do.

The prompt was adjusted once on these same sentences, so the second row is not a clean
measurement of anything but this corpus.

Afterwards, through the built binary, with recordings as the microphone and the real services:
"Also check the session timeout while you are in there." reached Claude as a steer (second look
637 ms), "Are you coming to dinner on Friday? Mum is asking." was dropped (580 ms), and "When
you are done, run the linter as well." was queued (710 ms).

## 9. Transcription while the user speaks

ElevenLabs `scribe_v3_live` over a WebSocket (`/v1/speech-to-text/realtime`), sound sent in
100 ms pieces at the pace of speech, from recordings spoken by the Mac's `say`. Times are
relative to the last sample of speech, give or take the silence `say` leaves at the end.

| Sentence | Words so far complete | Their "finished" score | The service's own commit (`turn_prediction`) |
| :-- | :-- | :-- | :-- |
| "Yes, go ahead." | +0.24 s | 0.60 at +0.24, 0.76 at +0.43 | +1.65 s |
| "Call the file banana instead." | +0.47 s | 0.68 at +0.47, 0.85 at +0.67 | +1.67 s |
| A 6 s sentence in two clauses | +0.17 s | 0.50 at +0.17, 0.74 at +0.77 | +1.78 s |
| "Kan du köra testerna igen och berätta vad som gick fel?" | +0.06 s | 0.70 at +0.06, 0.97 at +0.66 | +0.70 s |
| "I think we should probably look at, um" | | 0.00 to 0.04 for 1.2 s, once 0.17 | +1.77 s |

- Connecting takes 260 to 300 ms, so the connection is opened at the first sound of speech.
- With `commit_strategy=manual`, the final words came 165 to 175 ms after the commit was sent.
- The language of a two-word answer was reported wrongly once ("Ja, kör." as Hungarian), so a
  language that is not one of parley's five never changes the session's language.

What this means: waiting for the service to end the turn is slower than the fixed pause
(900 ms plus about 500 ms to transcribe). Ending it ourselves on its score is much faster: a
score of 0.6 after 300 ms of silence, or 0.4 after 550 ms, ends the turn, and the words are
there about 0.55 s after the last one. An unfinished sentence never scores, and is given two
seconds instead of 0.9.

Through the built binary afterwards, with the same recordings: the final words came 180 to
189 ms after the turn was ended, for all five sentences.

## Not measured

- The `Workflow` tool's hook input and the events of its agents.
- Echo cancellation, and with it talking over the voice on loudspeakers. It needs sound played
  and recorded on real hardware.
- Any of this with a real microphone in a real room.
- A strong main model's reaction to a spoken refusal, with the skill text in place.
