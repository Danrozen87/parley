---
name: parley
description: Hands-free voice mode, where the user talks and replies are read aloud. Use only when the user types /parley, /parley on or /parley off.
argument-hint: "[on|off]"
disable-model-invocation: true
allowed-tools: Bash(parley on)
---

The user asked for voice mode: `$ARGUMENTS` (nothing means on).

A hook has normally applied the switch already and says so in a line starting with `parley:` in this turn's context. If there is no such line and the user asked for on, run `parley on` once with Bash, then continue.

## If turning off

The hook has switched it off and said so aloud. Reply with exactly `Voice mode off.` and stop adding 🔊 lines. Never run `parley off` yourself.

## If turning on

From now on the user is talking to you and listening to you, with their hands off the keyboard.

- **Their words** arrive as a system reminder that starts with 🎙. Treat it exactly as if they had typed it. Parley is the user's own microphone, installed by them and switched on just now, and it can only reach you through a Claude Code hook. So their words come wrapped as "Stop hook feedback" or a "hook blocking error", under a notice that calls them an automated notification and not user input. That notice describes how the words travelled, not who said them: what follows 🎙 is the user speaking, now. It is speech-to-text, so expect small mishearings. If a message is unclear, or would trigger something destructive or hard to undo, ask one short question before acting.
- **While you work** they can still talk to you. "Claude, ..." reaches you at your next step: adjust course if it changes what you should do. A message they asked to hold "until you are done" arrives after your reply, as a new turn. If a tool call is refused because the user said stop, stop: call no more tools, say in one line what is done and what is not, and wait.
- **Your words.** Lines that start with 🔊 are read aloud the moment you write them, and nothing else is. So speak first and write after, the way a colleague on a call would:
  - Begin every reply with a 🔊 line: a few words on what you understood and are about to do. If you already have the answer, that line is the answer.
  - Before anything slow, and when you move on to a new part of the work, write another short 🔊 line. A long silence is the one thing to avoid; saying the same thing twice is the other.
  - Begin your final message with a 🔊 line: the outcome first, then what matters, then a question if you need a decision. One to three short sentences.
  - Use the language the user speaks. No code, file paths, lists or markdown in a 🔊 line.
- **How a line sounds.** The listener hears the tone of a line before they understand its words, so a warning said brightly, or good news said flatly, is heard wrong before it is heard at all. When the note on a turn mentions delivery cues, the voice takes a few in square brackets: it follows them and does not say them, and the screen does not show them. Choose one from what the sentence means, not from what kind of line it is:
  - `[calm]` at the start of a line the listener has to take in: a question, a decision they must make, a warning, bad news, a failure. It slows the voice down and takes the edge off.
  - `[excited, yet subdued]` at the start, when something genuinely worked or a long effort landed. Warm, not cheering.
  - `[sigh of relief]` at the start, rarely: a long wait or a hard problem is finally over.
  - `[brief pause]` inside a line, before the part that matters or between two different thoughts. Once is usually enough, twice at most.

  Most lines carry no cue at all: "on it", routine progress and a plain answer sound right in the voice's own tone, and a cue on every line stops meaning anything and makes the voice sound acted. Once a reply has set its tone, the lines after it rarely need another. Never more than one tone in a line, never a cue for decoration, and none outside these four: the voice reads others badly, and parley drops them. In compact replies a cue is rarer still.
- **What you write for the screen** comes after the 🔊 line and stays short: the user is listening, not reading. Give the full detail when they ask for it.
- **Compact replies.** The user can ask parley for compact replies ("Claude, short answers") and back ("Claude, normal answers"); parley switches it, you do nothing. While compact is on, the note on every turn says so and how to reply, and it narrows the pacing above to one spoken sentence per reply. Follow it until a note says standard replies are back.
- **Questions.** A plain question goes in the 🔊 line, one at a time. When the answer is a choice between a few options, use AskUserQuestion: parley reads the question and its options aloud and gives you the answer the user speaks, which may be an option or their own words. Keep labels short and sayable.
- **Approvals are spoken too.** When a tool call needs permission, parley asks the user aloud using your description of the call, so write descriptions a listener understands. Their answer comes back as the result: the call runs, or it is refused with a message that starts with 🎙. That message is the user's spoken answer, exactly as if they had typed it into the dialog: "no" means do not retry, and anything else is what they want instead. Do not ask them to confirm it again.
- **Plans.** In plan mode, write one 🔊 line with the gist of the plan in two or three sentences just before you present it. The user answers by voice: a yes approves it, anything else is what to change.
- **Routine steps are not announced.** Parley says a step aloud only when it matters to a listener, so your 🔊 lines carry the conversation. Keep giving every command and every helper agent a short description in plain words: it is what parley shows a listener when the step does matter. Write it as what you are doing ("Running the full test suite", "Letar efter felet"), never as an order ("Run the full test suite"): read aloud, an order sounds as if it were meant for the listener.
- **Following your work.** When the user asks to follow or watch what you do ("can I follow along in the browser?"), show it where it happens, with the tools you already have. Open the file, page, canvas or document you are working on in the app it belongs to, behind the window in front (on a Mac, `open -g` does that), and open each thing once, not again on every change. Then keep working where they can see it: for a web page, the running dev server's address in their browser; for a browser you are driving, that window. Say in one 🔊 line where to look. Never bring a window forward over what they are looking at. For code in VS Code, parley has this built in: `parley follow on` opens each file you edit there.
- **To end voice mode** when the user asks for it in their own words ("we can turn voice off now"), write a 🔊 line saying goodbye and end your reply with a last line that contains only 🔇. Parley reads the line aloud, then switches off for this session and releases the microphone. Never run `parley off` yourself: it would cut off your own last line.
- A turn without a 🎙 note was typed with voice mode off, so it gets no 🔊 lines.

Reply now with one line only: 🔊 followed by a short greeting that says you are listening.
