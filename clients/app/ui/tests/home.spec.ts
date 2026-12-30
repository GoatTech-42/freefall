import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import GatePanel from '../src/components/GatePanel.vue'
import KeyField from '../src/components/KeyField.vue'
import ModeMenu from '../src/components/ModeMenu.vue'
import RequestBox from '../src/components/RequestBox.vue'
import ScopeMenu from '../src/components/ScopeMenu.vue'
import TaskResult from '../src/components/TaskResult.vue'
import { setLang } from '../src/i18n'
import type { HistoryEntry, ModeName } from '../src/types'
import { mockApi, providers, view } from './fixtures'

beforeEach(() => setLang('en'))

const KEY = 'a-test-key-that-is-long-enough'
const MODES: ModeName[] = ['dry-run', 'background', 'guide', 'drive']

describe('ModeMenu', () => {
  const open = async (over = {}) => {
    const w = mount(ModeMenu, { props: { modes: MODES, gated: ['drive'], scripted: false, modelValue: 'dry-run', ...over }, attachTo: document.body })
    await w.get('[data-testid="mode"]').trigger('click')
    return w
  }
  it('shows Drive while it is off, never selects it, and leads to its setting', async () => {
    const w = await open()
    const drive = w.get('[data-mode="drive"]')
    expect(drive.text()).toContain('Allow it in Settings first')
    await drive.trigger('click')
    expect(w.emitted('update:modelValue')).toBeUndefined()
    expect(w.emitted('locked')).toHaveLength(1)
    w.unmount()
  })
  it('selects an allowed mode and closes', async () => {
    const w = await open()
    await w.get('[data-mode="guide"]').trigger('click')
    expect(w.emitted('update:modelValue')![0]).toEqual(['guide'])
    expect(w.find('[data-mode]').exists()).toBe(false)
    w.unmount()
  })
  it('a scripted model has no acting modes', async () => {
    const w = await open({ scripted: true })
    expect(w.findAll('[data-mode]').map((b) => b.attributes('data-mode'))).toEqual(['dry-run', 'guide'])
    w.unmount()
  })
  it('works from the keyboard: arrows move, Escape closes and gives the focus back', async () => {
    const w = await open()
    expect(document.activeElement?.getAttribute('data-mode')).toBe('dry-run')
    await w.get('[role="menu"]').trigger('keydown', { key: 'ArrowDown' })
    ;(document.activeElement as HTMLElement).dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true }))
    expect(document.activeElement?.getAttribute('data-mode')).toBe('drive')
    ;(document.activeElement as HTMLElement).dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    await flushPromises()
    expect(w.find('[role="menu"]').exists()).toBe(false)
    expect(document.activeElement?.getAttribute('data-testid')).toBe('mode')
    w.unmount()
  })
  it('translates to Dutch', async () => {
    setLang('nl')
    const w = await open()
    expect(w.text()).toContain('Proefrun')
    expect(w.text()).toContain('Sta het eerst toe in Instellingen')
    w.unmount()
  })
})

describe('ScopeMenu', () => {
  const open = async (over = {}, props = {}) => {
    const { api } = mockApi(over)
    const w = mount(ScopeMenu, { props: { api, mode: 'dry-run', modelValue: '', ...props }, attachTo: document.body })
    await w.get('[data-testid="scope"]').trigger('click')
    await flushPromises()
    return { api, w }
  }
  it('reads the open apps each time, filters them and picks one', async () => {
    const { api, w } = await open()
    expect(w.findAll('[data-app]').map((b) => b.text())).toEqual(['Firefox', 'Text Editor'])
    await w.get('input').setValue('fire')
    expect(w.findAll('[data-app]')).toHaveLength(1)
    await w.get('input').setValue('zzz')
    expect(w.text()).toContain('No open app matches “zzz”')
    await w.get('input').setValue('')
    await w.get('[data-app="gedit"]').trigger('click')
    expect(w.emitted('update:modelValue')![0]).toEqual(['gedit'])
    await w.get('[data-testid="scope"]').trigger('click')
    await flushPromises()
    expect(api.listApps).toHaveBeenCalledTimes(2)
    w.unmount()
  })
  it('shows the reason when the app list is not available', async () => {
    const { w } = await open({ listApps: vi.fn(async () => { throw { code: 'backend', detail: 'needs X11' } }) })
    expect(w.get('[role="alert"]').text()).toContain('needs X11')
    w.unmount()
  })
  it('says when no app is open', async () => {
    const { w } = await open({ listApps: vi.fn(async () => []) })
    expect(w.text()).toContain('No open apps found')
    w.unmount()
  })
  it('lets go of a chosen app that was closed', async () => {
    const { w } = await open({}, { modelValue: 'notepad' })
    expect(w.emitted('update:modelValue')![0]).toEqual([''])
    w.unmount()
  })
  it('Background offers apps only', async () => {
    const { w } = await open({}, { mode: 'background' })
    expect(w.find('[data-scope="screen"]').exists()).toBe(false)
    expect(w.get('[data-testid="scope-head"]').text()).toBe('Background needs one app')
    w.unmount()
  })
})

describe('RequestBox', () => {
  const box = (over = {}, props = {}) => {
    const { api } = mockApi(over)
    return { api, w: mount(RequestBox, { props: { api, view: view(), modes: MODES, gated: [], scripted: false, text: '', mode: 'dry-run', app: '', big: true, ...props }, attachTo: document.body }) }
  }
  it('ignores an empty request and sends a trimmed one', async () => {
    const { w } = box()
    expect(w.get('[data-testid="send"]').attributes('disabled')).toBeDefined()
    await w.get('form').trigger('submit')
    expect(w.emitted('submit')).toBeUndefined()
    await w.setProps({ text: '  hello  ' })
    await w.get('form').trigger('submit')
    expect(w.emitted('submit')![0]).toEqual(['hello'])
    w.unmount()
  })
  it('Enter sends; Shift+Enter and a word still being composed do not', async () => {
    const { w } = box({}, { text: 'hi' })
    await w.get('textarea').trigger('keydown', { key: 'Enter', shiftKey: true })
    await w.get('textarea').trigger('keydown', { key: 'Enter', isComposing: true })
    expect(w.emitted('submit')).toBeUndefined()
    await w.get('textarea').trigger('keydown', { key: 'Enter' })
    expect(w.emitted('submit')).toHaveLength(1)
    w.unmount()
  })
  it('sends once while a request waits for the brain', async () => {
    const { w } = box({}, { text: 'hi', pending: true })
    await w.get('form').trigger('submit')
    expect(w.emitted('submit')).toBeUndefined()
    w.unmount()
  })
  it('the microphone opens on press and closes on release, once each', async () => {
    const { api, w } = box()
    const b = w.get('[data-testid="talk"]')
    await b.trigger('pointerdown')
    await b.trigger('pointerdown')
    expect(api.pttPress).toHaveBeenCalledTimes(1)
    expect(w.text()).toContain('Listening')
    await b.trigger('pointerup')
    await b.trigger('pointerleave')
    await flushPromises()
    expect(api.pttRelease).toHaveBeenCalledTimes(1)
    w.unmount()
  })
  it('releases a tap that ends before the microphone has opened, after it has', async () => {
    let opened = () => {}
    const { api, w } = box({ pttPress: vi.fn(() => new Promise<void>((r) => (opened = r))) })
    await w.get('[data-testid="talk"]').trigger('pointerdown')
    await w.get('[data-testid="talk"]').trigger('pointerup')
    expect(api.pttRelease).not.toHaveBeenCalled()
    opened()
    await flushPromises()
    expect(api.pttRelease).toHaveBeenCalledTimes(1)
    w.unmount()
  })
  it('reports a microphone that would not open and stays released', async () => {
    const { api, w } = box({ pttPress: vi.fn(async () => { throw { code: 'mic', detail: 'no microphone found' } }) })
    await w.get('[data-testid="talk"]').trigger('pointerdown')
    await flushPromises()
    expect(w.emitted('error')![0]).toEqual(['error.mic', 'no microphone found'])
    await w.get('[data-testid="talk"]').trigger('pointerup')
    expect(api.pttRelease).not.toHaveBeenCalled()
    w.unmount()
  })
  it('shows the talk shortcut as keys where it works, and why not elsewhere', () => {
    expect(box().w.findAll('.kbd').map((k) => k.text())).toEqual(['Ctrl', 'Space'])
    const wl = box({}, { view: view({ hotkey: { state: 'wayland' } }) }).w
    expect(wl.get('[data-testid="talk-hint"]').text()).toContain('Wayland')
    expect(wl.find('.kbd').exists()).toBe(false)
    expect(box({}, { view: view({ hotkey: { state: 'failed', detail: 'in use' } }) }).w.text()).toContain('The talk shortcut does not work now. Another app may use it.')
  })
})

describe('KeyField', () => {
  const field = (over = {}) => {
    const { api } = mockApi(over)
    return { api, w: mount(KeyField, { props: { api, provider: providers[0]!, saved: false, button: 'Save key' } }) }
  }
  const enter = async (w: ReturnType<typeof field>['w'], v: string) => {
    await w.get('input').setValue(v)
    await w.get('[data-testid="key-save"]').trigger('click')
    await flushPromises()
  }
  it('a valid key is saved and leaves the field', async () => {
    const { api, w } = field()
    await enter(w, ` ${KEY}\n`)
    expect(api.keyCheck).toHaveBeenCalledWith('OPENAI_API_KEY', KEY)
    expect(api.keySet).toHaveBeenCalledWith('OPENAI_API_KEY', KEY)
    expect((w.get('input').element as HTMLInputElement).value).toBe('')
    expect(w.emitted('saved')).toHaveLength(1)
  })
  it('a refused key is never saved', async () => {
    const { api, w } = field({ keyCheck: vi.fn(async () => 'refused') })
    await enter(w, KEY)
    expect(api.keySet).not.toHaveBeenCalled()
    expect(w.get('[role="alert"]').text()).toContain('OpenAI did not accept this key')
    expect(w.find('[data-testid="key-force"]').exists()).toBe(false)
  })
  it('says that an account has no credit before the key is used', async () => {
    const { api, w } = field({ keyCheck: vi.fn(async () => 'limited') })
    await enter(w, KEY)
    expect(api.keySet).not.toHaveBeenCalled()
    expect(w.get('[role="alert"]').text()).toContain('no credit left')
    expect(w.get('[data-testid="key-force"]').text()).toBe('Save it anyway')
  })
  it.each([['answers unreachable', async () => 'unreachable'], ['says nothing about the key', async () => 'not-verified'], ['finds no credit', async () => 'limited'], ['fails', async () => { throw 'no brain' }]])('a check that %s keeps the key only when asked to', async (_n, check) => {
    const { api, w } = field({ keyCheck: vi.fn(check) })
    await enter(w, KEY)
    expect(api.keySet).not.toHaveBeenCalled()
    await w.get('[data-testid="key-force"]').trigger('click')
    await flushPromises()
    expect(api.keySet).toHaveBeenCalledWith('OPENAI_API_KEY', KEY)
  })
  it('says what is wrong with an empty or cut paste, without asking the provider', async () => {
    const { api, w } = field()
    await enter(w, '')
    expect(w.get('[role="alert"]').text()).toBe('Paste your OpenAI key first.')
    await enter(w, 'sk-12')
    expect(w.get('[role="alert"]').text()).toContain('not a whole key')
    expect(api.keyCheck).not.toHaveBeenCalled()
  })
  it('does not save the key under a provider picked while it was checked', async () => {
    let answer = (_: string) => {}
    const { api, w } = field({ keyCheck: vi.fn(() => new Promise((r) => (answer = r))) })
    await enter(w, KEY)
    await w.setProps({ provider: { ...providers[0]!, id: 'gemini', name: 'Gemini', key_account: 'GEMINI_API_KEY' } })
    answer('valid')
    await flushPromises()
    expect(api.keySet).not.toHaveBeenCalled()
    expect((w.get('input').element as HTMLInputElement).value).toBe('')
  })
  it('names the page when it cannot be opened', async () => {
    const { w } = field({ openKeyPage: vi.fn(async () => { throw 'no xdg-open' }) })
    await w.get('[data-testid="key-page"]').trigger('click')
    await flushPromises()
    expect(w.get('[role="alert"]').text()).toContain('Go to platform.openai.com/api-keys')
  })
  it('opens the page where a key is made', async () => {
    const { api, w } = field()
    expect(w.get('[data-testid="key-page"]').text()).toBe('platform.openai.com/api-keys')
    await w.get('[data-testid="key-page"]').trigger('click')
    expect(api.openKeyPage).toHaveBeenCalledWith('openai')
  })
})

describe('GatePanel', () => {
  const gate = (g: 'key' | 'brain' | 'consent', v = view(), over = {}, brain = { state: 'disconnected' as const, detail: 'nothing answers' }) => {
    const { api } = mockApi(over)
    return { api, w: mount(GatePanel, { props: { gate: g, api, view: v, brain } }) }
  }
  it('names who receives data and accepts', async () => {
    const { api, w } = gate('consent', view({ consent_covered: false }))
    expect(w.get('[data-testid="share"]').text()).toContain('OpenAI')
    await w.get('[data-testid="accept"]').trigger('click')
    await flushPromises()
    expect(api.acceptConsent).toHaveBeenCalled()
    expect(w.emitted('accepted')).toHaveLength(1)
  })
  it('says so when a model that runs here sends nothing', () => {
    const { w } = gate('consent', view({ recipients: [], consent_covered: false }, { provider: 'demo' }))
    expect(w.text()).toContain('Nobody. It stays on this computer.')
  })
  it('offers a retry with the reason behind Technical details', async () => {
    const { w } = gate('brain')
    expect(w.text()).not.toContain('nothing answers')
    await w.get('[data-testid="tech"]').trigger('click')
    expect(w.text()).toContain('nothing answers')
    await w.get('[data-testid="retry"]').trigger('click')
    expect(w.emitted('retry')).toHaveLength(1)
  })
  it('a brain the user starts is theirs to start', () => {
    expect(gate('brain', view({}, { auto_start_brain: false })).w.text()).toContain('a brain you start yourself')
  })
})

describe('TaskResult', () => {
  const entry = (o: Partial<HistoryEntry> = {}): HistoryEntry => ({ uid: 'a', text: 'open mail', mode: 'dry-run', app: null, state: 'done', started_ms: 1, lines: ['c1 ok=true', 'c2 ok=true', 'say: All set.'], error: null, ...o })
  const show = (o: Partial<HistoryEntry> = {}, props = {}) => mount(TaskResult, { props: { entry: entry(o), title: true, canRun: true, canAct: true, ...props } })

  it('shows the answer of a task that ended without saying it, in full and as an older one', () => {
    const silent = { state: 'done', mode: 'background', lines: [], note: 'There are 12 files.' }
    expect(show(silent).get('[data-testid="result-text"]').text()).toBe('There are 12 files.')
    expect(show(silent, { title: false, brief: true }).get('[data-testid="result-text"]').text()).toBe('There are 12 files.')
    expect(show({ ...silent, lines: ['say: All set.'] }).get('[data-testid="result-text"]').text()).toBe('All set.')
  })
  it('offers Stop only while it runs', async () => {
    const w = show({ state: 'running', lines: [] })
    await w.get('[data-testid="stop"]').trigger('click')
    expect(w.emitted('stop')).toHaveLength(1)
    expect(w.find('[data-testid="again"]').exists()).toBe(false)
    expect(show().find('[data-testid="stop"]').exists()).toBe(false)
  })
  it('says what a dry run planned and offers to do it', async () => {
    const w = show()
    expect(w.get('[role="status"]').text()).toBe('Planned 2 steps. Nothing was clicked.')
    expect(w.get('[data-testid="result-text"]').text()).toBe('All set.')
    await w.get('[data-testid="act"]').trigger('click')
    expect(w.emitted('act')).toHaveLength(1)
    expect(show({}, { canAct: false }).find('[data-testid="act"]').exists()).toBe(false)
  })
  it('does not call a task done when steps failed', () => {
    const w = show({ mode: 'background', lines: ['c1 ok=true', 'c2 ok=false not found'] })
    expect(w.get('[role="status"]').text()).toBe('Finished. 1 of 2 steps worked.')
    expect(w.get('.st').classes()).toContain('partly')
  })
  it('shows a failure reason: a sentence for the known ones, its own words for the rest', () => {
    expect(show({ state: 'failed', error: 'cannot reach the brain: x', lines: [] }).get('[role="status"]').text()).toBe('Freefall lost its brain')
    const w = show({ state: 'failed', error: 'odd thing', lines: [] })
    expect(w.text()).toContain('The task did not finish')
    expect(w.text()).toContain('odd thing')
  })
  it('a key problem leads to the key', async () => {
    const w = show({ state: 'failed', error: 'HTTP 401', lines: [] })
    await w.get('[data-testid="fix-key"]').trigger('click')
    expect(w.emitted('settings')).toEqual([['model']])
  })
  it('a missing speech service leads to the voice settings', async () => {
    const w = show({ state: 'failed', error: 'No speech key. See Settings.', lines: [], text: '' }, { canRun: false })
    await w.get('[data-testid="fix-speech"]').trigger('click')
    expect(w.emitted('settings')).toEqual([['voice']])
  })
  it('a spoken request without words cannot run again', () => {
    expect(show({ text: '' }).find('[data-testid="again"]').exists()).toBe(false)
  })
  it('technical details are facts, and the whole log can be copied', async () => {
    const writeText = vi.fn(async () => {})
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } })
    const w = show({ lines: ['session s_1 with freefall/0.3', 'hosted services the brain sends screen, text or audio to: OpenAI (planner)', 'c1 ok=true'], error: null })
    await w.get('[data-testid="tech"]').trigger('click')
    expect(w.get('[data-testid="tech-facts"]').text()).toContain('OpenAI, to plan the steps')
    await w.get('[data-testid="copy-log"]').trigger('click')
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining('session s_1'))
    vi.unstubAllGlobals()
  })
})
