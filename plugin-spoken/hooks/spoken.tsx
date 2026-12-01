// What the user said aloud, in the conversation: set apart in a box of its own, with air
// around the words, on a faint green ground.
//
// Parley's strip submits those words as a prompt (plugin/hooks/strip.tsx). Claude Code
// does not ask an add-on to draw the row of its own prompt, so this second, tiny add-on
// draws it. It does nothing else, and without it the words are an ordinary row.
import type { Register } from 'claude-code'

// The fill behind the words: the theme's own faintest green, the one it puts behind added
// lines in a diff. It is dark on a dark theme and pale on a light one, so the theme's text
// colour reads on it either way.
const FILL = 'diffAddedDimmed'

export const register: Register = on => {
  on('ui.render', { component: 'UserMessage' }, async ($, e, next) => {
    const from = e.props.origin

    if (from.kind !== 'plugin' || from.name !== 'parley') {
      return next(e)
    }

    const { Box, Text } = $.ui.resolve(e)

    return (
      <Box backgroundColor={FILL} paddingX={2} paddingY={1} marginY={1}>
        <Text>{e.props.text}</Text>
      </Box>
    )
  })
}
