// Claude's messages, drawn without the delivery cues in its spoken lines (the hook is in
// strip.tsx: a plugin has one hooks module).
//
// A line that starts with 🔊 is read aloud, and may carry a cue in square brackets that
// tells the voice how to say it: `[calm]`, `[excited, yet subdued]`, `[sigh of relief]`,
// `[brief pause]` (engine/src/cues.rs). The voice follows the cue and does not say it; the
// screen should not show it either. While a message streams, parley's MessageDisplay hook
// hands Claude Code the text without them (engine/src/cues.rs, `hide`); a row drawn from
// the stored message (a resumed session, a redraw) comes through here, and the engine draws
// it as always, Markdown and all, with the cues taken out of its 🔊 lines. The stored
// message keeps them (the record, and what the model sees); every other line is left alone.
//
// The rules are the engine's: a cue of the palette however it is written, a known stage
// direction anywhere in the line, and any other short direction at its start. A bracket of
// prose ("[1, 2, 3]", "[sic]", a link) stays.
const SPOKEN = '\u{1F50A}'

// The palette's words, folded, as in engine/src/cues.rs.
const PALETTE = [
  'calm',
  'calmly',
  'excited yet subdued',
  'excited but subdued',
  'subdued excitement',
  'quietly excited',
  'sigh of relief',
  'sighs with relief',
  'sighs in relief',
  'relieved sigh',
  'a sigh of relief',
  'brief pause',
  'short pause',
  'pause',
  'a brief pause',
  'a short pause',
  'beat',
]

const DIRECTIONS = new Set([
  'matter of fact',
  'matter of factly',
  'whispers',
  'whispering',
  'laughs',
  'laughing',
  'laughs softly',
  'chuckles',
  'sighs',
  'sigh',
  'sarcastic',
  'sarcastically',
  'excited',
  'excitedly',
  'happy',
  'sad',
  'serious',
  'seriously',
  'cheerful',
  'cheerfully',
  'curious',
  'thoughtful',
  'thoughtfully',
  'warm',
  'warmly',
  'softly',
  'gently',
  'confident',
  'confidently',
  'crying',
  'angry',
  'nervous',
  'hesitant',
  'hesitates',
  'clears throat',
  'long pause',
  'pauses',
  'relieved',
  'smiling',
  'encouraging',
  'upbeat',
  'neutral',
  'friendly',
  'apologetic',
  'concerned',
  'reassuring',
  'firm',
  'flat',
  'dramatic',
  'dramatically',
  'enthusiastic',
  'enthusiastically',
  'sighing',
])

/** Lowercase, accents and punctuation gone, one space between words. */
function fold(s: string): string {
  return s
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, ' ')
    .trim()
}

function distance(a: string, b: string): number {
  const row = Array.from({ length: b.length + 1 }, (_, j) => j)
  for (let i = 0; i < a.length; i++) {
    let prev = row[0]
    row[0] = i + 1
    for (let j = 0; j < b.length; j++) {
      const here = row[j + 1]
      row[j + 1] = Math.min(prev + (a[i] === b[j] ? 0 : 1), row[j] + 1, row[j + 1] + 1)
      prev = here
    }
  }
  return row[b.length]
}

function isCue(inner: string, atStart: boolean): boolean {
  const folded = fold(inner)
  if (!folded || folded.length > 30) {
    return false
  }
  if (PALETTE.some(alias => alias === folded || (alias.length > 6 && distance(alias, folded) <= 2))) {
    return true
  }
  const words = folded.split(' ').length
  const plain = /^[\p{L} ,\-'’.]+$/u.test(inner)
  return words >= 1 && words <= 4 && plain && (atStart || DIRECTIONS.has(folded))
}

/** Has `s` no words yet, what is in brackets aside? */
function noWords(s: string): boolean {
  return !/[\p{L}\p{N}]/u.test(s.replace(/\[[^\]]*\]?/g, ''))
}

function hideInLine(line: string): string {
  const at = line.indexOf(SPOKEN) + SPOKEN.length
  const rest = line.slice(at)
  let out = ''
  let i = 0
  let cut = false
  while (i < rest.length) {
    if (rest[i] === '[') {
      const close = rest.slice(i + 1, i + 43).search(/[[\]\n]/)
      const end = i + 1 + close
      if (close >= 0 && rest[end] === ']' && rest[end + 1] !== '(' && isCue(rest.slice(i + 1, end), noWords(out))) {
        i = end + 1
        cut = true
        continue
      }
    }
    out += rest[i]
    i++
  }
  if (!cut) {
    return line
  }
  const tidy = out.replace(/ {2,}/g, ' ').replace(/ ([,.!?;:])/g, '$1')
  return line.slice(0, at) + tidy.replace(/^ ?/, ' ').replace(/ +$/, '')
}

/** Claude's text with the cues of its spoken lines taken out; anything else as it was. */
export function hideCues(text: string): string {
  if (!text.includes(SPOKEN) || !text.includes('[')) {
    return text
  }
  let fenced = false
  return text
    .split('\n')
    .map(line => {
      if (/^\s*(```|~~~)/.test(line)) {
        fenced = !fenced
        return line
      }
      return !fenced && line.includes(SPOKEN) ? hideInLine(line) : line
    })
    .join('\n')
}
