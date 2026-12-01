// The control strip above the prompt: the sound going in and out as five bars, the two
// switches, the recap, and above them, in grey, what the user said that is on its way to
// Claude and has not reached it yet. It holds nothing of
// its own. It draws what parley's small state files say and changes them through
// `parley switch`, exactly as a spoken "Claude, mute" does.
//
// Every strip also announces its session (`<session>.here`, once a second): its folder, the
// surface it is drawn on, the layout, and whether Claude is at work. Parley's fleet
// (engine/src/fleet.rs) is built from these, so "Claude, what needs me?" knows every
// session, and words for one session can reach it through its inbox.
//
// With more than one session open, the left end of the row says how many and where the
// voice is (`⇄ 3 sessions · voice in shop`), and which one needs the user. A click on it
// lists the sessions with their state above the row; a click on one moves the voice there,
// as "switch to shop" does (engine/src/front.rs).

import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register, RenderElement } from 'claude-code'

import type { Fleet, FleetMember, Meter, Pending, Recap, Strip } from '../types'
import { hideCues } from './cues'

const OFF: Strip = { on: false, muted: false, micOff: false, recapping: false, offByVoice: false }
const QUIET: Meter = { bars: [0, 0, 0, 0, 0], way: 'none' }
const strip = atom({ plugin: 'parley', key: 'strip' } as const, OFF)
const meter = atom({ plugin: 'parley', key: 'meter' } as const, QUIET)
const frame = atom({ plugin: 'parley', key: 'frame' } as const, 0)
// The last spoken message handed to Claude Code as a prompt, so a reload never sends one twice.
const taken = atom({ plugin: 'parley', key: 'taken' } as const, '')
// The last recap parley wrote (`<session>.recap.md`), shown in a pane of its own.
const recap = atom({ plugin: 'parley', key: 'recap' } as const, { text: '', at: 0 } as Recap)
// The sessions open on this machine, as parley sees them (`parley fleet line`).
const ALONE: Fleet = { count: 1, segment: '', front: true, standby: false, asleep: 'asleep · say "Claude, wake up"' }
const fleet = atom({ plugin: 'parley', key: 'fleet' } as const, ALONE)
// Spoken words on their way to Claude (`<session>.pending`, written by parley): a steer
// waiting for Claude's next step, a message held until the work is done, a prompt waiting
// for Claude Code to be free. Each goes the moment it arrives.
const pending = atom({ plugin: 'parley', key: 'pending' } as const, [] as Pending)
const SHOWN = 3
// The list of sessions under the label: open while `<session>.picker` holds the time it was
// opened, for half a minute. A click on the label opens it: here in the fullscreen layout, by
// `parley switch <session> sessions` from the link on the main screen.
const picking = atom({ plugin: 'parley', key: 'picking' } as const, false)
const PICKER_MS = 30_000
// What the last drawing knew, for the presence record: the layout and whether Claude works.
let lastFullscreen: boolean | undefined
let lastWorking = false
let ticks = 0
const PANE = 'recap'

const BLOCKS = ['▁', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█']
// Claude at work in silence: a small swell that starts in the middle bar, travels out to
// both sides and rests before it repeats. Low thin bars in one colour, drawn as text with
// no background, so it sits the same on a dark and a light terminal.
const LOW = ['▁', '▂', '▃', '▄']
// Loading has a colour of its own, a muted blue-teal: orange is Claude's voice and green the user's.
const LOADING = '#5a9fb0'
// The floor the bars stand on: the theme's own faint grey, there on a dark and a light terminal without asking for attention.
const FLOOR = { glyph: '▁', color: 'subtle', dim: false }
const RIPPLE = [
  [0, 0, 1, 0, 0],
  [0, 1, 2, 1, 0],
  [1, 2, 3, 2, 1],
  [2, 3, 2, 3, 2],
  [3, 2, 1, 2, 3],
  [2, 1, 0, 1, 2],
  [1, 0, 0, 0, 1],
  [0, 0, 0, 0, 0],
  [0, 0, 0, 0, 0],
]
// The switches and `end` are one group of segments, each on a ground of its own. The fill
// carries a switch's state: the theme's faint green when on, its faint red when off (the
// grounds behind added and removed lines in a diff, dark on a dark theme and pale on a
// light one, so the theme's text reads on them either way).
const ON_FILL = 'diffAddedDimmed'
const OFF_FILL = 'diffRemovedDimmed'
// `end` on the theme's muted grey. The inverted look instead: { ground: 'text', color: 'inverseText' }
const END = { ground: 'subtle', color: 'text' }
// The icons never change. 🎙 (U+1F399) is one cell to the layout and to most terminals,
// which draw the emoji into the space after it, hence two spaces; 🔊 is two cells and one.
// `recap` is a segment like `end`, on a muted purple of its own with its own pale text,
// so it reads the same on a dark and a light theme.
const RECAP = { ground: '#4a3f5e', color: '#ddd6ea' }
// Under the pointer a segment gets a frame: its two edges, drawn in the fill until then,
// turn the theme's neutral grey (pale on a dark theme, charcoal on a light one).
const EDGE = 'inactive'
// The ground of the sessions label: the theme's own grey behind a message the user typed,
// neutral on a dark and a light terminal.
const AROUND = 'userMessageBackground'
// The recap's pane leaves by itself: with the next prompt, typed or spoken, once it has
// been up a moment, and after a while whatever happens. Escape at an empty prompt closes it too.
const PANE_REST_MS = 20_000
const PANE_STAY_MS = 120_000
const MIC = '\u{1F399}  mic'
const VOICE = '\u{1F50A} voice'

// Where parley keeps its state, as the binary says it (`parley where state`): it is the one
// place that knows each platform's directories. Asked once per load; until the answer is
// in, and if it never comes, the platform's own rule stands: `%LOCALAPPDATA%\parley\state`
// on Windows, the XDG state directory elsewhere.
let known: string | undefined
let asking: Promise<string | undefined> | undefined

async function stateDir($: EngineInterface): Promise<string> {
  if (known) {
    return known
  }
  asking ??= said($, ['where', 'state'])
  const told = await asking

  if (told) {
    known = told

    return told
  }
  const xdg = await $.env.get('XDG_STATE_HOME')
  const local = await $.env.get('LOCALAPPDATA')
  known =
    (await $.env.get('PARLEY_STATE')) ??
    (local ? `${local}\\parley\\state` : xdg ? `${xdg}/parley` : `${await $.env.get('HOME')}/.local/state/parley`)

  return known
}

// When a file was last written, in ms since the epoch; 0 when it is not there.
async function written($: EngineInterface, path: string): Promise<number> {
  try {
    return (await $.fs.stat(path)).mtimeMs
  } catch {
    return 0
  }
}

// What is on its way, one JSON line per message, oldest first. An hour old is lost.
async function onItsWay($: EngineInterface, base: string): Promise<Pending> {
  try {
    const now = await $.clock.now()
    const lines = (await $.fs.read(`${base}.pending`)).split('\n').filter(line => line.trim())

    return lines
      .map(line => JSON.parse(line) as { id?: string; text?: string; kind?: string; at?: number })
      .filter(e => e.text && now - (e.at ?? 0) < 3_600_000)
      .map(e => ({ id: e.id ?? '', text: e.text ?? '', kind: e.kind ?? '', at: e.at ?? 0 }))
  } catch {
    return []
  }
}

// Words handed to Claude while it works reach it as a hook's feedback, which Claude Code
// draws as a bare "hook feedback" row without the words. So the strip adds a row of its
// own with them, once, the moment they are handed over: a notice the model never reads
// (it has the words already). Kept by id for as long as this add-on is loaded; an entry
// older than a minute was handed over before that, and is not said again.
const noted = new Set<string>()
const NOTE_FRESH_MS = 60_000

async function noteHandedOver($: EngineInterface, waiting: Pending): Promise<Pending> {
  const now = await $.clock.now()

  for (const item of waiting) {
    if (item.kind !== 'sent' || noted.has(item.id) || now - (item.at ?? 0) > NOTE_FRESH_MS) {
      continue
    }

    noted.add(item.id)

    try {
      await $.session.append({ message: { type: 'system', content: [{ type: 'text', text: `\u{1F399} ${item.text}` }] } })
    } catch {
      // Refused or not offered by this Claude Code: the grey message stays as it was.
      noted.delete(item.id)
      return waiting
    }
  }

  // Once it stands in the conversation it is no longer on its way.
  return waiting.filter(item => item.kind !== 'sent' || (!noted.has(item.id) && now - (item.at ?? 0) <= NOTE_FRESH_MS))
}

// Voice mode went off by voice, which can happen by mistake: for ten minutes the strip
// keeps one label that brings it back (`<session>.offvoice`, until when on its first line).
// A typed `/parley off` writes none, and the strip goes.
async function offByVoice($: EngineInterface, base: string): Promise<boolean> {
  try {
    return Number((await $.fs.read(`${base}.offvoice`)).split('\n')[0]?.trim()) > (await $.clock.now())
  } catch {
    return false
  }
}

// Compact replies (every reply one spoken sentence): the session's own choice in
// `<session>.replies`, or, with none, the configured default, which shows as
// `<session>.compacted` once Claude has been told.
async function compactReplies($: EngineInterface, base: string): Promise<boolean> {
  try {
    return (await $.fs.read(`${base}.replies`)).trim() === 'compact'
  } catch {
    return $.fs.exists(`${base}.compacted`)
  }
}

async function look($: EngineInterface): Promise<void> {
  const base = `${await stateDir($)}/${await $.session.id()}`
  const isOn = await $.fs.exists(`${base}.on`)
  const now: Strip = {
    on: isOn,
    muted: isOn && (await $.fs.exists(`${base}.mute`)),
    micOff: isOn && (await $.fs.exists(`${base}.deaf`)),
    recapping: isOn && (await $.clock.now()) - (await written($, `${base}.recapping`)) < 150_000,
    offByVoice: !isOn && (await offByVoice($, base)),
    compact: isOn && (await compactReplies($, base)),
    asleep: !isOn && (await $.fs.exists(`${base}.offvoice`)),
  }
  const was = await read($, strip)

  if (
    was.on !== now.on ||
    was.muted !== now.muted ||
    was.micOff !== now.micOff ||
    was.recapping !== now.recapping ||
    was.offByVoice !== now.offByVoice ||
    !was.compact !== !now.compact ||
    !was.asleep !== !now.asleep
  ) {
    await update($, strip, () => now)
  }

  await showRecap($, base, now)

  const waiting = await noteHandedOver($, await onItsWay($, base))
  const shown = await read($, pending)

  if (waiting.length !== shown.length || waiting.some((e, i) => e.id !== shown[i]?.id || e.kind !== shown[i]?.kind)) {
    await update($, pending, () => waiting)
  }

  const open = await pickerOpen($, base)

  if (open !== (await read($, picking))) {
    await update($, picking, () => open)
  }

  // Here I am: once a second, what parley's fleet needs to know of this session.
  ticks += 1
  if (ticks % 2 === 0) {
    await announce($, base)
  }
  // Every three seconds: the other sessions, as parley sees them; with the list open, at once.
  if (ticks % 6 === 1 || open) {
    await lookAround($)
  }
}

// Whether the list of sessions is open: opened less than half a minute ago, and not closed.
async function pickerOpen($: EngineInterface, base: string): Promise<boolean> {
  try {
    const at = Number((await $.fs.read(`${base}.picker`)).trim())
    return at > 0 && (await $.clock.now()) - at < PICKER_MS
  } catch {
    return false
  }
}

// A click on the sessions label in the fullscreen layout: the list opens, or closes.
async function togglePicker($: EngineInterface): Promise<void> {
  const base = `${await stateDir($)}/${await $.session.id()}`
  const open = !(await read($, picking))
  await $.fs.write(`${base}.picker`, open ? String(await $.clock.now()) : '0')
  await update($, picking, () => open)
  if (open) {
    await lookAround($)
  }
}

// A click on a session in the list: the voice moves there, as "switch to shop" does.
async function goTo($: EngineInterface, to: FleetMember): Promise<void> {
  await update($, picking, () => false)
  const ok = await parley($, ['switch', to.sid, 'front'])
  $.ui.toast(ok ? `Voice in ${to.name}` : 'parley did not answer')
  await lookAround($)
}

// The presence record. Whether this terminal has the keyboard is not known here: the mods
// API says nothing of window focus, so `focus` stays null and parley goes by who was spoken
// to last.
async function announce($: EngineInterface, base: string): Promise<void> {
  const here = {
    sid: await $.session.id(),
    cwd: await $.session.cwd(),
    surface: (await $.session.surface()) ?? 'terminal',
    fullscreen: lastFullscreen ?? null,
    working: lastWorking,
    focus: null,
    at: await $.clock.now(),
  }
  await $.fs.write(`${base}.here`, JSON.stringify(here))
}

async function lookAround($: EngineInterface): Promise<void> {
  const told = await said($, ['fleet', 'line', await $.session.id()])

  if (!told) {
    return
  }
  try {
    const now = JSON.parse(told) as Fleet
    const was = await read($, fleet)

    if (JSON.stringify(was) !== JSON.stringify(now)) {
      await update($, fleet, () => now)
    }
  } catch {
    // an older parley: no fleet line
  }
}

// Puts the recap's pane away once it has been up for `after` milliseconds.
async function putAway($: EngineInterface, after: number): Promise<void> {
  const { shown } = await read($, recap)

  if (!shown || (await $.clock.now()) - shown < after) {
    return
  }
  await update($, recap, was => ({ ...was, shown: 0 }))
  await $.ui.close({ id: PANE }).catch(() => undefined)
}

// A recap newer than the one shown is opened in a pane. Where the pane cannot be placed
// (a narrow terminal, a surface without panes), a toast says where it went.
async function showRecap($: EngineInterface, base: string, now: Strip): Promise<void> {
  const at = await written($, `${base}.recap.md`)
  const was = await read($, recap)

  if (!now.on || at === 0 || at <= was.at) {
    await putAway($, PANE_STAY_MS)

    return
  }

  let text = ''

  try {
    text = await $.fs.read(`${base}.recap.md`)
  } catch {
    return
  }

  const opened = await $.ui.open({ id: PANE, title: 'Recap', closeOnEscape: true })
  // When it went up is kept with the recap, so a reload of the add-on does not forget it.
  const shown = opened.isPlaced ? await $.clock.now() : 0
  await update($, recap, () => ({ text, at, shown }))

  if (!opened.isPlaced) {
    $.ui.toast(now.muted ? 'The recap is ready. Widen the terminal to read it.' : 'The recap was spoken.')
  }
}

// Parley writes the level of the sound it hears or plays, with the time, a dozen times a
// second (`cfg::meter`). A level older than half a second is no sound at all.
async function listen($: EngineInterface): Promise<void> {
  const now = await read($, strip)

  // The bars are the front session's alone: the sound is one, and so is the ear.
  if (!now.on || !(await read($, fleet)).front) {
    return
  }

  let level = 0
  let way: Meter['way'] = 'none'

  try {
    const [dir, value, at] = (await $.fs.read(`${await stateDir($)}/level`)).trim().split(' ')
    if ((await $.clock.now()) - Number(at) < 500) {
      level = Math.max(0, Math.min(8, Number(value) || 0))
      way = dir === 'o' ? 'out' : 'in'
    }
  } catch {
    // nothing has been heard or said yet
  }

  const was = await read($, meter)
  const bars = [...was.bars.slice(1), level]

  if (way !== was.way || bars.some((bar, i) => bar !== was.bars[i])) {
    await update($, meter, () => ({ bars, way }))
  }

  await update($, frame, n => (n + 1) % 6000) // what moves the sweep while Claude works in silence
}

// What the user says on an open floor becomes a prompt of its own, a real row in the
// conversation, in place of words pushed in as a hook's feedback. The listener leaves them
// in `<session>.inbox` as an id and the text, and waits a moment for `<session>.taken` to
// carry that id; without it (no strip, or a dialog in the way) it delivers the old way.
// `<session>.strip` is the sign that a strip is here to take them. Every session's strip
// takes them, voice mode on or not: words for this session may come from another one's
// listener, or from the standby ("tell the shop one to ...").
async function inbox($: EngineInterface): Promise<void> {
  const base = `${await stateDir($)}/${await $.session.id()}`
  await $.fs.write(`${base}.strip`, String(await $.clock.now()))
  let raw = ''

  try {
    raw = await $.fs.read(`${base}.inbox`)
  } catch {
    return
  }

  const cut = raw.indexOf('\n')
  const id = cut > 0 ? raw.slice(0, cut).trim() : ''
  const text = cut > 0 ? raw.slice(cut + 1).trim() : ''

  if (!id || !text || id === (await read($, taken))) {
    return
  }

  // Another copy of the strip may have taken it already: the listener is told only once.
  try {
    if ((await $.fs.read(`${base}.taken`)).trim() === id) {
      return
    }
  } catch {
    // nobody has
  }

  await update($, taken, () => id)
  await $.fs.write(`${base}.taken`, id)
  await putAway($, PANE_REST_MS)
  // As the user's own words: Claude reads them bare, not as a plugin's message.
  void $.prompt.submit({ text, asUser: true })
}

// Where the parley binary may be: beside this add-on (`bin/parley`, `bin/parley.exe` on
// Windows), on the PATH, and where each installer puts it.
async function places($: EngineInterface): Promise<string[]> {
  const home = await $.env.get('HOME')
  const local = await $.env.get('LOCALAPPDATA')

  return [
    `${$.plugin.root}/bin/parley`,
    `${$.plugin.root}/bin/parley.exe`,
    'parley',
    'parley.exe',
    ...(home ? [`${home}/.local/bin/parley`] : []),
    ...(local ? [`${local}\\parley\\bin\\parley.exe`] : []),
  ]
}

// What parley printed, from the first place it answers; undefined when it does not.
async function said($: EngineInterface, args: string[]): Promise<string | undefined> {
  for (const exe of await places($)) {
    try {
      const { exitCode, stdout } = await $.process.run([exe, ...args], { timeoutMs: 5000 })
      if (exitCode === 0) {
        return stdout.trim()
      }
    } catch {
      // not there: the next place
    }
  }

  return undefined
}

async function parley($: EngineInterface, args: string[]): Promise<boolean> {
  return (await said($, args)) !== undefined
}

// A press on `≡ recap` in the fullscreen layout: the pane opens at once, since it was asked
// for, and fills when parley has written the recap.
async function recapNow($: EngineInterface, now: Strip): Promise<void> {
  await update($, strip, () => ({ ...now, recapping: true }))
  await update($, recap, was => ({ text: '', at: was.at }))
  await $.ui.open({ id: PANE, title: 'Recap' })
  const ok = await parley($, ['switch', await $.session.id(), 'recap'])

  if (!ok) {
    $.ui.toast('parley did not answer')
  }
}

async function flip($: EngineInterface, what: string, then: Strip, said: string): Promise<void> {
  await update($, strip, () => then) // at once: the press is felt before parley has answered
  const ok = await parley($, ['switch', await $.session.id(), what])
  $.ui.toast(ok ? said : 'parley did not answer')
  await look($)
}

export const register: Register = on => {
  // Claude's messages without the delivery cues of its spoken lines, which are for the
  // voice (cues.ts). The engine draws the block as always; the stored message keeps them.
  on('ui.render', { component: 'AssistantMessage' }, async ($, e, next) => {
    const text = hideCues(e.props.text)
    return text === e.props.text ? next(e) : next({ ...e, props: { ...e.props, text } })
  })
  on('session.start', async ($, e, next) => {
    // A recap from before this start is not opened again by itself.
    const base = `${await stateDir($)}/${await $.session.id()}`
    const at = await written($, `${base}.recap.md`)
    await update($, recap, was => ({ text: was.text, at: Math.max(was.at, at) }))
    // A pane left from an earlier recap is put away: the recap is shown when asked for.
    await $.ui.close({ id: PANE }).catch(() => undefined)
    await look($)
    $.clock.every(500, () => void look($))
    $.clock.every(110, () => void listen($))
    $.clock.every(250, () => void inbox($))

    return next(e)
  })

  // The recap is read and then left behind: the next prompt puts its pane away.
  on('prompt.submit', async ($, e, next) => {
    await putAway($, PANE_REST_MS)

    return next(e)
  })

  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    const now = await read($, strip)
    const others = await read($, fleet)
    lastFullscreen = e.viewport?.isFullscreen
    lastWorking = e.props.isWorking
    // Asleep while the standby listens: the label stays for as long as it can wake.
    const sleeping = !now.on && now.asleep === true && others.standby
    const waiting = await read($, pending)

    if (e.props.hasSurvey || (!now.on && !now.offByVoice && !sleeping && waiting.length === 0)) {
      return next(e)
    }

    const { Box, Button, Link, Text } = $.ui.resolve(e)
    const fullscreen = e.viewport?.isFullscreen === true
    // What was said and is on its way: the words as heard, in grey, the newest last. Only
    // what parley still holds can be taken back (a message for later, words left for this
    // session): in the fullscreen layout an `x` on the newest drops it, as "never mind" does.
    const newest = waiting[waiting.length - 1]
    const droppable = newest !== undefined && (newest.kind === 'queued' || newest.kind === 'steer')
    const messages =
      waiting.length === 0 ? null : (
        <Box flexDirection="column" width="100%">
          {waiting.length > SHOWN ? <Text dimColor>{`  +${waiting.length - SHOWN}`}</Text> : null}
          {waiting.slice(-SHOWN).map(item => (
            <Box key={`pending${item.id}`} paddingX={2} gap={2} width="100%">
              <Text dimColor wrap="wrap">
                {item.text}
              </Text>
              {fullscreen && droppable && item.id === newest?.id ? (
                <Button key="drop" label="Drop this message" onPress={() => flip($, 'drop', now, 'Dropped')}>
                  <Text dimColor hover={{ scope: 'drop', dimColor: false }}>
                    x
                  </Text>
                </Button>
              ) : null}
            </Box>
          ))}
        </Box>
      )
    const sid = await $.session.id()
    // The sessions to choose from, above the row while the list is open: the one the voice is
    // with marked, each with its state, and a click moves the voice there. A button in the
    // fullscreen layout, a link to parley's helper app on the main screen.
    const members = others.sessions ?? []
    const choosing = (await read($, picking)) && members.length > 1
    const choices = choosing ? (
      <Box flexDirection="column" width="100%" paddingLeft={2}>
        {members.map(m => {
          const row = (
            <Text dimColor={!m.front} hover={{ scope: `to${m.sid}`, dimColor: false, bold: true }}>
              {`${m.front ? '▸' : ' '} ${m.name}  `}
              <Text dimColor>{m.state}</Text>
            </Text>
          )

          return fullscreen ? (
            <Button key={`to${m.sid}`} label={`Talk to ${m.name}`} onPress={() => goTo($, m)}>
              {row}
            </Button>
          ) : (
            <Link key={`to${m.sid}`} href={`parley://switch/${m.sid}/front`}>
              {row}
            </Link>
          )
        })}
      </Box>
    ) : null
    // The band grows by the list and the messages above the row, only while there are any.
    const band = (row: RenderElement): RenderElement =>
      choices || messages ? (
        <Box flexDirection="column" width="100%">
          {choices}
          {messages}
          {row}
        </Box>
      ) : (
        row
      )

    if (!now.on && !now.offByVoice && !sleeping) {
      return messages ?? next(e)
    }
    // The other sessions, at the left end of the row where the messages are: how many and
    // where the voice is, and the one that needs the user, as two segments shaped like the
    // switches but on a neutral ground, so they sit beside the green and the purple without
    // competing. Under the pointer their edges show, as the switches' do; a click opens the
    // list above. An older parley says it all in `segment`.
    const halves = others.label ? [others.label, ...(others.news ? [others.news] : [])] : others.segment ? others.segment.split(' · ') : []
    const half = (text: string, i: number) => (
      <Text key={`half${i}`} backgroundColor={AROUND} dimColor hover={{ scope: 'around', dimColor: false }}>
        <Text color={AROUND} hover={{ scope: 'around', color: EDGE }}>
          ▏
        </Text>
        {text}
        <Text color={AROUND} hover={{ scope: 'around', color: EDGE }}>
          ▕
        </Text>
      </Text>
    )
    const [first, second] = halves
    const label = first ? (
      <Text>
        {half(first, 0)}
        {second ? ' ' : ''}
        {second ? half(second, 1) : ''}
      </Text>
    ) : null
    const around = label ? (
      <Box paddingLeft={2}>
        {fullscreen ? (
          <Button key="sessions" label={choosing ? 'Hide the sessions' : 'Show the sessions'} onPress={() => togglePicker($)}>
            {label}
          </Button>
        ) : (
          <Link href={`parley://switch/${sid}/sessions`}>{label}</Link>
        )}
      </Box>
    ) : null
    // The label keeps to the left and the switches to the right; alone, the switches stay right.
    const ends = around ? 'space-between' : 'flex-end'

    // Off by voice: one dim label, and a click on it turns voice mode back on with someone
    // listening. Where the standby listens, the session is asleep and says how to wake it.
    if (!now.on) {
      const what = sleeping ? 'wake' : 'on'
      const back = (
        <Text dimColor hover={{ scope: 'back', dimColor: false }}>
          {sleeping ? `◌ ${others.asleep}` : '◇ voice off'}
        </Text>
      )

      return band(
        <Box gap={2} width="100%" justifyContent={ends}>
          {around}
          {fullscreen ? (
            <Button key="back" hotkey="v" label={sleeping ? 'Wake voice mode' : 'Voice mode on'} onPress={() => flip($, what, { ...OFF, on: true }, 'Voice mode on')}>
              {back}
            </Button>
          ) : (
            <Link href={`parley://switch/${sid}/${what}`}>{back}</Link>
          )}
        </Box>
      )
    }
    const heard = await read($, meter)
    const n = await read($, frame)
    // The sound is drawn in the front session's strip only; the others show their own work.
    const sounding = others.front && heard.way !== 'none' && heard.bars.some(bar => bar > 0)
    // Sound in is green, Claude's voice is its own colour. With neither and Claude at
    // work, a swell in the loading colour ripples out from the middle bar and repeats.
    // With the microphone off the bars are the floor alone: parley still hears the room
    // to catch "mic on", and that is not something to show.
    const bars = heard.bars.map((bar, i) => {
      if (now.micOff) {
        return FLOOR
      }
      if (sounding) {
        return bar === 0 ? FLOOR : { glyph: BLOCKS[bar] ?? '▁', color: heard.way === 'out' ? 'claude' : 'success', dim: false }
      }
      if (e.props.isWorking) {
        const height = RIPPLE[Math.floor(n / 2) % RIPPLE.length]?.[i] ?? 0

        return height === 0 ? FLOOR : { glyph: LOW[height] ?? '▁', color: LOADING, dim: false }
      }

      return FLOOR
    })
    const level = (
      <Box>
        {bars.map((bar, i) => (
          <Text key={`bar${i}`} color={bar.color} dimColor={bar.dim}>
            {bar.glyph}
          </Text>
        ))}
      </Box>
    )
    // The fill shows a switch's state; `says` puts it in words for what reads a Button's
    // label rather than the screen (on the main screen the link's address says it).
    const mic = { fill: now.micOff ? OFF_FILL : ON_FILL, what: now.micOff ? 'mic-on' : 'mic-off', says: now.micOff ? 'Microphone off' : 'Microphone on' }
    const voice = { fill: now.muted ? OFF_FILL : ON_FILL, what: now.muted ? 'unmute' : 'mute', says: now.muted ? 'Voice muted' : 'Voice on' }
    // One segment: its label on its ground, between two thin edges that show under the pointer.
    const segment = (scope: string, ground: string, label: string, color?: string) => (
      <Text backgroundColor={ground} color={color} hover={{ scope, bold: false }}>
        <Text color={ground} hover={{ scope, color: EDGE }}>
          ▏
        </Text>
        {label}
        <Text color={ground} hover={{ scope, color: EDGE }}>
          ▕
        </Text>
      </Text>
    )
    const micText = segment('mic', mic.fill, MIC)
    const voiceText = segment('voice', voice.fill, VOICE)
    const end = (
      <Text backgroundColor={END.ground} color={END.color} hover={{ scope: 'end', color: 'error', backgroundColor: OFF_FILL }}>
        <Text color={END.ground} hover={{ scope: 'end', color: EDGE }}>
          ▏
        </Text>
        end
        <Text color={END.ground} hover={{ scope: 'end', color: EDGE }}>
          ▕
        </Text>
      </Text>
    )
    // Only while replies are compact: a click goes back to standard.
    const compact = now.compact ? (
      <Text dimColor hover={{ scope: 'compact', dimColor: false }}>
        ▪ compact
      </Text>
    ) : null
    const summary = segment('recap', RECAP.ground, now.recapping ? 'recap…' : 'recap', RECAP.color)

    // `▪ compact` stays quiet beside the group; the bars lead into it, and
    // `recap` sits in it between the switches and `end`.
    // The fullscreen layout passes a click on, so there the labels are buttons.
    if (fullscreen) {
      return band(
        <Box gap={2} width="100%" justifyContent={ends}>
          {around}
          <Box gap={2}>
            {compact ? (
              <Button key="compact" onPress={() => flip($, 'standard', { ...now, compact: false }, 'Standard replies')}>
                {compact}
              </Button>
            ) : null}
            <Box gap={1}>
              {level}
              <Button key="mic" hotkey="m" label={mic.says} onPress={() => flip($, mic.what, { ...now, micOff: !now.micOff }, now.micOff ? 'Microphone on' : 'Microphone off')}>
                {micText}
              </Button>
              <Button key="voice" hotkey="v" label={voice.says} onPress={() => flip($, voice.what, { ...now, muted: !now.muted }, now.muted ? 'Voice on' : 'Voice muted')}>
                {voiceText}
              </Button>
              <Button key="recap" hotkey="r" label="Recap of the session" onPress={() => recapNow($, now)}>
                {summary}
              </Button>
              <Button key="end" hotkey="e" label="End voice mode" onPress={() => flip($, 'off', OFF, 'Voice mode off')}>
                {end}
              </Button>
            </Box>
          </Box>
        </Box>
      )
    }

    // On the main screen the terminal keeps the mouse to itself, but it does open a link:
    // each label is one to parley's helper app, which flips the switch (command-click in
    // iTerm2). The voice is the other way to every switch.
    return band(
      <Box gap={2} width="100%" justifyContent={ends}>
        {around}
        <Box gap={2}>
          {compact ? <Link href={`parley://switch/${sid}/standard`}>{compact}</Link> : null}
          <Box gap={1}>
            {level}
            <Link href={`parley://switch/${sid}/${mic.what}`}>{micText}</Link>
            <Link href={`parley://switch/${sid}/${voice.what}`}>{voiceText}</Link>
            <Link href={`parley://switch/${sid}/recap`}>{summary}</Link>
            <Link href={`parley://switch/${sid}/off`}>{end}</Link>
          </Box>
        </Box>
      </Box>
    )
  })

  // The recap's pane: the Markdown parley wrote, as Claude's own replies are drawn.
  on('ui.render', { component: 'Pane', requestId: PANE }, async ($, e) => {
    const { Box, Markdown, Text } = $.ui.resolve(e)
    const { text } = await read($, recap)

    return (
      <Box flexDirection="column" paddingX={1}>
        {text ? <Markdown text={text} /> : <Text dimColor>Putting the recap together…</Text>}
      </Box>
    )
  })
}
