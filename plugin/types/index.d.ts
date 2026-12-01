/** What parley's state says about this session. */
export type Strip = {
  on: boolean
  muted: boolean
  micOff: boolean
  recapping: boolean
  offByVoice: boolean
  compact?: boolean
  /** Voice mode went off by voice, at any time: the standby can wake it. */
  asleep?: boolean
}

/** Spoken words on their way to Claude, oldest first: the words, and how they wait (steer, queued, prompt, sent). */
export type Pending = { id: string; text: string; kind: string; at?: number }[]

/** One session in the strip's list: its name, its state in a few words, whether the voice is with it, whether it is this one. */
export type FleetMember = { sid: string; name: string; state: string; front: boolean; me: boolean }

/**
 * What `parley fleet line <session>` says: the sessions open, and this one's place among them.
 * `label` says how many and where the voice is, `news` the one that needs the user; `segment`
 * is the two in one, as a parley from before the list wrote it.
 */
export type Fleet = {
  count: number
  segment: string
  label?: string
  news?: string
  sessions?: FleetMember[]
  front: boolean
  standby: boolean
  asleep: string
}

/** The last five sound levels, 0 to 8 each, and which way the sound went. */
export type Meter = { bars: number[]; way: 'in' | 'out' | 'none' }

/** The last recap in Markdown, when its file was written, and when its pane went up (0 or absent: not up); ms since the epoch. */
export type Recap = { text: string; at: number; shown?: number }

declare module 'claude-code' {
  interface PluginState {
    parley: { strip: Strip; meter: Meter; frame: number; taken: string; recap: Recap; fleet: Fleet; pending: Pending; picking: boolean }
  }
}
