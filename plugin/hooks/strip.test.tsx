import { expect, test } from 'claude-code/testing'
import type { On } from 'claude-code'

import type { Fleet, Strip } from '../types'

// What the strip draws from: voice mode on here, and two sessions as `parley fleet line` says
// them, answered from the test beneath the strip's own reads. Nothing is pressed: a press
// writes to parley's state folder.
const ON: Strip = { on: true, muted: false, micOff: false, recapping: false, offByVoice: false }
const TWO: Fleet = {
  count: 2,
  segment: '⇄ 2 sessions · voice here · shop needs you',
  label: '⇄ 2 sessions · voice here',
  news: 'shop needs you',
  sessions: [
    { sid: 'b-shop', name: 'shop', state: 'waiting for you', front: false, me: false },
    { sid: 'a-parley', name: 'parley', state: 'free', front: true, me: true },
  ],
  front: true,
  standby: false,
  asleep: 'asleep',
}
const ALONE: Fleet = { ...TWO, count: 1, segment: '', label: '', news: '', sessions: [] }
const PROPS = { hasSurvey: false, isCollapsed: false, isWorking: false, maxRows: 12, bodyColumns: 140, scroll: { offset: 0, bodyRows: 3 }, view: {} }

// The strip's state as the test sets it: the list open or not, and the sessions. A hook's
// answer is `{ value }`, here the value a `$.state.get` answers.
function world(on: On, fleet: Fleet, picking: { open: boolean }): void {
  on('session.id', async () => ({ value: 'a-parley' }))
  on('state.get', async ($, e, next) => {
    const values: Record<string, unknown> = { strip: ON, fleet, picking: picking.open }

    return e.plugin === 'parley' && e.key in values ? { value: { value: values[e.key], version: 1 } } : next(e)
  })
}

test('the sessions label says how many and where the voice is, and opens the list in the fullscreen layout', async ($, on) => {
  const picking = { open: false }
  world(on, TWO, picking)
  const ui = await $.ui.mount({
    plugin: 'parley',
    surface: 'terminal',
    component: 'AbovePrompt',
    props: PROPS,
    viewport: { columns: 140, rows: 40, isFullscreen: true },
  })
  const label = await ui.find({ key: 'sessions' })
  expect(label?.text).toContain('2 sessions · voice here')
  expect(label?.text).toContain('shop needs you')
  expect(await ui.find({ key: 'tob-shop' })).toBeUndefined()

  // Open: each session a button that moves the voice there, with its state.
  picking.open = true
  await ui.redraw()
  expect((await ui.find({ key: 'tob-shop' }))?.text).toContain('shop')
  expect((await ui.find({ key: 'tob-shop' }))?.text).toContain('waiting for you')
  expect((await ui.find({ key: 'toa-parley' }))?.text).toContain('▸ parley')
  await ui.unmount()
})

test('on the main screen the label and each session are links to the helper app', async ($, on) => {
  world(on, TWO, { open: true })
  const ui = await $.ui.mount({
    plugin: 'parley',
    surface: 'terminal',
    component: 'AbovePrompt',
    props: PROPS,
    viewport: { columns: 140, rows: 40, isFullscreen: false },
  })
  const drawn = JSON.stringify(await ui.drawn())
  expect(drawn).toContain('/sessions')
  expect(drawn).toContain('parley://switch/b-shop/front')
  expect(drawn).toContain('parley://switch/a-parley/front')
  await ui.unmount()
})

test('with one session open there is no label and no list', async ($, on) => {
  world(on, ALONE, { open: true })
  const ui = await $.ui.mount({
    plugin: 'parley',
    surface: 'terminal',
    component: 'AbovePrompt',
    props: PROPS,
    viewport: { columns: 140, rows: 40, isFullscreen: true },
  })
  expect(await ui.find({ key: 'sessions' })).toBeUndefined()
  expect(JSON.stringify(await ui.drawn())).not.toContain('switch/')
  await ui.unmount()
})
