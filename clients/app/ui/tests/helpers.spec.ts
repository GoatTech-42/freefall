import { beforeEach, describe, expect, it } from 'vitest'
import { appChoices, appLabel, filterApps } from '../src/apps'
import { dayLabel, filterEntries, groupEntries, thread } from '../src/history'
import { setLang } from '../src/i18n'
import { failure, nothingSent, plain, readLines } from '../src/outcome'
import { bare, grouped, keyTypo } from '../src/providers'
import { comboFromEvent, displayCombo } from '../src/shortcut'
import type { HistoryEntry, TaskInfo } from '../src/types'
import { providers } from './fixtures'

beforeEach(() => setLang('en'))

const ev = (key: string, mods: Partial<Record<'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey', boolean>> = {}) => ({
  key, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...mods,
})

describe('shortcut recorder', () => {
  it('turns key events into the text the backend validates', () => {
    expect(comboFromEvent(ev(' ', { ctrlKey: true }))).toBe('ctrl+space')
    expect(comboFromEvent(ev(' ', { ctrlKey: true, shiftKey: true }))).toBe('ctrl+shift+space')
    expect(comboFromEvent(ev('K', { metaKey: true }))).toBe('meta+k')
    expect(comboFromEvent(ev('F5', { altKey: true }))).toBe('alt+f5')
    expect(comboFromEvent(ev('ArrowUp', { ctrlKey: true }))).toBe('ctrl+up')
  })
  it('ignores a lone modifier, a bare key and an unknown key', () => {
    expect(comboFromEvent(ev('Control', { ctrlKey: true }))).toBeNull()
    expect(comboFromEvent(ev('a'))).toBeNull()
    expect(comboFromEvent(ev('Dead', { ctrlKey: true }))).toBeNull()
    expect(displayCombo('ctrl+shift+space')).toBe('Ctrl+Shift+Space')
  })
})

describe('history', () => {
  const e = (text: string, ms: number): HistoryEntry => ({ uid: text, text, mode: 'dry-run', app: null, state: 'done', started_ms: ms, lines: [], error: null })
  const now = new Date(2026, 11, 17, 12, 0, 0) // a Thursday

  it('groups by day, with the weekday, and filters by text', () => {
    const all = [
      e('open mail', now.getTime() - 3_600_000), e('Write a Report', new Date(2026, 11, 16, 23, 59).getTime()),
      e('friday', new Date(2026, 11, 11, 0, 1).getTime()), e('old', new Date(2026, 10, 1).getTime()), e('older', new Date(2025, 10, 1).getTime()),
    ]
    expect(groupEntries(all, now).map(([g]) => g.replace(',', ''))).toEqual(['today', 'yesterday', 'Friday', 'Sunday 1 November', 'Saturday 1 November 2025'])
    expect(dayLabel(all[2]!.started_ms, now, 'nl')).toBe('vrijdag')
    expect(filterEntries(all, ' report ').map((x) => x.text)).toEqual(['Write a Report'])
    expect(filterEntries(all, '')).toHaveLength(5)
  })
  it('the conversation is oldest first, with the live task over its stored copy', () => {
    const live = (id: number, o: Partial<TaskInfo> = {}) => ({ id, text: 'now', mode: 'guide' as const, state: 'running' as const, lines: ['l'], error: null, started_ms: 9, ...o })
    const stored = [{ ...e('b', 2), uid: '7-1' }, { ...e('a', 1), uid: '6-1' }]
    const out = thread(stored, [live(1), live(2)], 7)
    expect(out.map((x) => [x.uid, x.state, x.started_ms])).toEqual([['6-1', 'done', 1], ['7-1', 'running', 2], ['7-2', 'running', 9]])
  })
})

describe('what a task did, read from its lines', () => {
  it('reads the steps, who received data, the words and the session', () => {
    const o = readLines([
      'session s_1 with freefall/0.3', 'brain verified: it is the brain this launch started',
      'hosted services the brain sends screen, text or audio to: Anthropic (planner); OpenAI (safety check)',
      'state: Thinking', 'c_000000000001 ok=true', 'c_000000000002 ok=false element not found', 'say: first', 'say: Done: all of it',
    ])
    expect(o).toMatchObject({ brain: 'freefall 0.3', session: 's_1', ownBrain: true, say: 'Done: all of it', sentTo: 'Anthropic (planner); OpenAI (safety check)' })
    expect(o.steps).toEqual([{ ok: true, detail: '' }, { ok: false, detail: 'element not found' }])
  })
  it('tells nobody received data from not known, and Esc from Stop', () => {
    expect(readLines(['hosted services: none, the model runs here']).sentTo).toBe('')
    expect(readLines([]).sentTo).toBeNull()
    expect(nothingSent(readLines([]), 'failed')).toBe(true)
    expect(nothingSent(readLines([]), 'running')).toBe(false)
    expect(readLines(['stopped: Esc pressed twice']).escaped).toBe(true)
  })
  it('names the failures a person can fix', () => {
    expect(failure('no visible window of "notepad" on any display')).toEqual({ kind: 'no_window', app: 'notepad' })
    expect(failure('no visible window of an app named "Mail"; start it first')).toEqual({ kind: 'no_window', app: 'Mail' })
    expect(failure('cannot reach the brain: refused').kind).toBe('brain')
    expect(failure('timed out before the task ended').kind).toBe('time')
    expect(failure('the display you chose is not connected, so nothing was shared.').kind).toBe('display')
    expect(plain('elevated_target: regedit runs as administrator')).toBe('regedit runs as administrator')
    expect(failure('timed out before the task ended (it had 180 s)').kind).toBe('time')
    expect(failure('The app you shared has closed.').kind).toBe('closed')
    expect(failure('The window you shared is minimized or closed, so Freefall can no longer see it.').kind).toBe('hidden')
    expect(failure('the input monitor stopped, so Esc twice could no longer be heard').kind).toBe('monitor')
    expect(failure('the brain stopped reading (write timed out)').kind).toBe('brain')
    expect(readLines(['stopped: the input monitor stopped, so Esc twice could no longer be heard']).escaped).toBe(false)
    expect(failure('No key for Anthropic. Paste it in Settings > Models.').kind).toBe('key')
    expect(failure('HTTP 401: invalid_api_key').kind).toBe('key')
    expect(failure('No audio: hold the talk keys').kind).toBe('unheard')
    expect(failure('no screen sent: you did not accept').kind).toBe('declined')
    expect(failure('No speech heard').kind).toBe('unheard')
    expect(failure('No key for OpenAI speech. See Settings.').kind).toBe('speech')
    expect(failure('Pick a speech model in Settings > Voice.').kind).toBe('speech')
    expect(failure('HTTP 429: rate limit').kind).toBe('limit')
    expect(failure('Clicked 4010 px off').kind).toBe('other')
    expect(failure(null).kind).toBe('other')
  })
})

describe('apps and providers', () => {
  it('shows an app by the name people know, once, and finds it by either name', () => {
    expect(appLabel('msedge')).toBe('Microsoft Edge')
    expect(appLabel('Notepad.exe')).toBe('Notepad')
    expect(appLabel('slack')).toBe('Slack')
    const list = appChoices([{ name: 'slack', pid: 1 }, { name: 'msedge', pid: 2 }, { name: 'slack', pid: 3 }, { name: ' ', pid: 4 }])
    expect(list.map((a) => a.label)).toEqual(['Microsoft Edge', 'Slack'])
    expect(filterApps(list, 'EDGE').map((a) => a.name)).toEqual(['msedge'])
    expect(filterApps(list, 'microsoft')).toHaveLength(1)
  })
  it('groups providers by whether they need a key', () => {
    expect(grouped(providers).map((g) => [g.key, g.list.map((p) => p.id)])).toEqual([['with', ['openai']], ['without', ['chatgpt', 'server', 'demo']]])
    expect(bare('https://openrouter.ai/keys')).toBe('openrouter.ai/keys')
  })
  it('refuses a paste that cannot be a key', () => {
    expect(keyTypo('  ')).toBe('empty')
    expect(keyTypo('sk-1234')).toBe('short')
    expect(keyTypo('two words that are long enough')).toBe('short')
    expect(keyTypo(' a-key-that-is-long-enough \n')).toBeNull()
  })
})
