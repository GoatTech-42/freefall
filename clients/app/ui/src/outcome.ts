// A task's lines are the client's own log. This turns them into what a person
// asks about a task: what happened, what was sent and to whom, which steps ran.
import type { TaskState } from './types'

export interface Step {
  ok: boolean
  detail: string
}

export interface Outcome {
  steps: Step[]
  /** The last thing the model said. */
  say: string
  /** "Anthropic, to plan the steps"; '' = nobody; null = it stopped before saying. */
  sentTo: string | null
  /** Esc twice ended it. */
  escaped: boolean
  brain: string
  session: string
  ownBrain: boolean
}

export function readLines(lines: string[]): Outcome {
  const o: Outcome = { steps: [], say: '', sentTo: null, escaped: false, brain: '', session: '', ownBrain: false }
  for (const line of lines) {
    let m: RegExpMatchArray | null
    if ((m = line.match(/^session (\S+) with (.+)$/))) {
      o.session = m[1]!
      o.brain = m[2]!.replace('/', ' ')
    } else if (line.startsWith('brain verified:')) o.ownBrain = true
    else if (line.startsWith('hosted services: none')) o.sentTo = ''
    else if ((m = line.match(/^hosted services the brain sends .*? to: (.+)$/))) o.sentTo = m[1]!
    else if ((m = line.match(/^\S+ ok=(true|false)\s*(.*)$/))) o.steps.push({ ok: m[1] === 'true', detail: m[2]!.trim() })
    else if (line.startsWith('say: ')) o.say = line.slice(5).trim()
    else if (line.startsWith('stopped: Esc')) o.escaped = true
  }
  return o
}

export type FailureKind = 'no_window' | 'closed' | 'hidden' | 'monitor' | 'brain' | 'time' | 'display' | 'unheard' | 'declined' | 'speech' | 'key' | 'limit' | 'other'

/** An error in the backend's own words, without the code in front. */
export const plain = (error: string | null) => (error ?? '').replace(/^(provider error|elevated_target): /, '')

/** What went wrong, from the reason the backend gives. */
export function failure(error: string | null): { kind: FailureKind; app: string } {
  const e = error ?? ''
  const app = e.match(/no visible window of (?:an app named )?"([^"]+)"/)
  if (app) return { kind: 'no_window', app: app[1]! }
  if (e === 'The app you shared has closed.') return { kind: 'closed', app: '' }
  if (e.startsWith('The window you shared is minimized or closed')) return { kind: 'hidden', app: '' }
  if (e.startsWith('the input monitor stopped')) return { kind: 'monitor', app: '' }
  if (/cannot reach the brain|brain closed|brain stopped reading|connection (refused|reset)/i.test(e)) return { kind: 'brain', app: '' }
  if (e.startsWith('the display you chose is not connected')) return { kind: 'display', app: '' }
  if (/timed out before the task ended/i.test(e)) return { kind: 'time', app: '' }
  if (e.startsWith('no screen sent')) return { kind: 'declined', app: '' }
  if (/^no (audio|speech heard)/i.test(e)) return { kind: 'unheard', app: '' }
  if (/\bspeech key\b|^no key for .* speech|^pick a speech model|^voice is off/i.test(e)) return { kind: 'speech', app: '' }
  if (/\b(401|403)\b|invalid.{0,12}api.?key|no \w+ API key|no key for |re-enter the key/i.test(e)) return { kind: 'key', app: '' }
  if (/\b(402|429)\b|quota|rate limit|insufficient.{0,10}(credit|balance)/i.test(e)) return { kind: 'limit', app: '' }
  return { kind: 'other', app: '' }
}

/** Nothing reached a model: it stopped before the brain named who would receive data. */
export const nothingSent = (o: Outcome, state: TaskState | string) => state !== 'running' && o.sentTo === null && !o.steps.length
