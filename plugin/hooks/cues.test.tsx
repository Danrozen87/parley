import { expect, test } from 'claude-code/testing'

import { hideCues } from './cues'

const SURFACES = ['terminal', 'desktop', 'vscode', 'mobile'] as const

test('a spoken line is drawn without its cues, and the rest of the message as it was', async ($, on) => {
  // Stands for the engine: it draws the text it is handed.
  let drawn = ''
  on('ui.render', ($, e) => {
    const { Text } = $.ui.resolve(e)
    drawn = (e.props as { text: string }).text
    return <Text>{drawn}</Text>
  })
  const text =
    '🔊 [calm] Should I deploy to production? [brief pause] It touches billing.\n\nThe diff is in `src/[id].ts`, see [the docs](https://x.y) and item [1, 2].'
  for (const surface of SURFACES) {
    const ui = await $.ui.mount({ plugin: 'parley', surface, component: 'AssistantMessage', requestId: 'm1', props: { text, isFirstOfReply: true } })
    expect(drawn).toBe(
      '🔊 Should I deploy to production? It touches billing.\n\nThe diff is in `src/[id].ts`, see [the docs](https://x.y) and item [1, 2].',
    )
    await ui.unmount()
  }
})

test('a message with no cue is handed on untouched', async ($, on) => {
  let drawn = ''
  on('ui.render', ($, e) => {
    const { Text } = $.ui.resolve(e)
    drawn = (e.props as { text: string }).text
    return <Text>{drawn}</Text>
  })
  const text = '🔊 Done, the tests pass.\n\n- [x] fixed\n- [ ] docs'
  const ui = await $.ui.mount({ plugin: 'parley', surface: 'terminal', component: 'AssistantMessage', requestId: 'm2', props: { text, isFirstOfReply: true } })
  expect(drawn).toBe(text)
  await ui.unmount()
})

test('the rules are the engine rules', async () => {
  expect(hideCues('🔊 [Excited, yet subdued] It works.')).toBe('🔊 It works.')
  expect(hideCues('**🔊 [sigh of relief] Finally green.**')).toBe('**🔊 Finally green.**')
  expect(hideCues('🔊 [matter-of-fact] The build is green.')).toBe('🔊 The build is green.')
  expect(hideCues('🔊 [whispers] Done.')).toBe('🔊 Done.')
  expect(hideCues('🔊 It passed [laughs] at last.')).toBe('🔊 It passed at last.')
  expect(hideCues('🔊 He wrote [sic] there.')).toBe('🔊 He wrote [sic] there.')
  expect(hideCues('A line for the screen: [calm] stays.')).toBe('A line for the screen: [calm] stays.')
  expect(hideCues('```\n🔊 [calm] in code\n```')).toBe('```\n🔊 [calm] in code\n```')
  expect(hideCues('🔊 Tests pass [brief pause], build is slow.')).toBe('🔊 Tests pass, build is slow.')
})
