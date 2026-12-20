import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import App from '../src/App.vue'
import type { Api } from '../src/api'
import { lang, setLang } from '../src/i18n'
import type { BrainStatus, TaskInfo } from '../src/types'
import { mockApi, view } from './fixtures'

function fakeApi(over: Partial<Api> = {}) {
  const { api, handlers } = mockApi(over as Record<string, unknown>)
  const boot = { lang: 'en' } as { lang: string }
  if ('boot' in over === false) (api.boot as ReturnType<typeof vi.fn>).mockImplementation(async () => ({
    lang: boot.lang, fake: true, backend: 'fake', modes: ['dry-run', 'background', 'guide', 'drive'], gated: ['drive'], brain: { state: 'connected' },
  }))
  return { api, handlers, emitTask: (t: TaskInfo) => handlers.task!(t as never), emitBrain: (s: BrainStatus) => handlers.brain!(s as never), boot }
}

beforeEach(() => setLang('en'))

describe('App', () => {
  it('sends a correction directly while the matching task is active', async () => {
    const { api, emitTask } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    emitTask({ id: 8, text: 'draw', state: 'running', mode: 'dry-run', error: null, lines: [] })
    await w.get('input[type="text"]').setValue('use blue')
    await w.get('form').trigger('submit')
    await flushPromises()
    expect(api.ask).toHaveBeenCalledWith('use blue', 'dry-run', null, 8)
    expect(api.stopTask).not.toHaveBeenCalled()
    w.unmount()
  })

  it('keeps the live microphone visible across turns and locks sharing controls', async () => {
    const { api, emitTask } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-testid="live-voice"]').trigger('click')
    await flushPromises()
    expect(api.pttPress).toHaveBeenCalledWith(undefined, true)
    emitTask({ id: 1, text: 'draw', state: 'done', mode: 'dry-run', error: null, lines: [] })
    await flushPromises()
    expect(w.get('[data-testid="live-status"]').text()).toContain('60 seconds')
    expect(w.find('[data-mode="guide"]').exists()).toBe(false)
    expect(w.get('[data-nav="settings"]').attributes('disabled')).toBeDefined()
    await w.get('[data-testid="mic"]').trigger('click')
    await flushPromises()
    expect(api.pttRelease).toHaveBeenCalledOnce()
    expect(w.find('[data-testid="wave"]').exists()).toBe(false)
    w.unmount()
  })

  it('does not open the microphone if dismissed while waiting for scope', async () => {
    let ready!: () => void
    const wait = new Promise<void>((resolve) => { ready = resolve })
    const { api } = fakeApi({ setContext: vi.fn(() => wait) })
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-testid="live-voice"]').trigger('click')
    await w.get('main').trigger('keydown.esc')
    ready()
    await flushPromises()
    expect(api.pttPress).not.toHaveBeenCalled()
    w.unmount()
  })

  it('asks with the chosen mode', async () => {
    const { api } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-mode="guide"]').trigger('click')
    await w.get('input[type="text"]').setValue('open settings')
    await w.get('form').trigger('submit')
    expect(api.ask).toHaveBeenCalledWith('open settings', 'guide', null)
  })

  it('shows task updates from the backend and Stop calls stop_task', async () => {
    const { api, emitTask } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    emitTask({ id: 7, text: 'run', mode: 'dry-run', state: 'running', lines: ['session s1 with freefall/0.2'], error: null })
    await flushPromises()
    expect(w.text()).toContain('session s1')
    await w.get('[data-testid="stop-task"]').trigger('click')
    expect(api.stopTask).toHaveBeenCalledWith(7)
    emitTask({ id: 7, text: 'run', mode: 'dry-run', state: 'stopped', lines: [], error: null })
    await flushPromises()
    expect(w.text()).toContain('Stopped')
    expect(w.find('[data-testid="stop-task"]').exists()).toBe(false)
  })

  it('alerts in the bar when the on-screen guide cannot start, then clears after recovery', async () => {
    const { api, handlers } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    handlers.overlayWindowError?.(true as never)
    await flushPromises()
    const alert = w.get('[data-testid="overlay-window-error"]')
    expect(alert.attributes('role')).toBe('alert')
    expect(alert.text().toLowerCase()).toContain('guide')
    handlers.overlayWindowError?.(false as never)
    await flushPromises()
    expect(w.find('[data-testid="overlay-window-error"]').exists()).toBe(false)
    w.unmount()
  })

  it('translates a refusal from Rust by its code', async () => {
    const { api } = fakeApi({ ask: vi.fn(async () => { throw { code: 'busy', detail: null } }) } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('input[type="text"]').setValue('x')
    await w.get('form').trigger('submit')
    await flushPromises()
    expect(w.get('[role="alert"]').text()).toContain('A task is already running')
  })

  it('follows the backend language, Dutch included', async () => {
    const { api, boot } = fakeApi()
    boot.lang = 'nl'
    const w = mount(App, { props: { api } })
    await flushPromises()
    expect(lang.value).toBe('nl')
    expect(w.text()).toContain('Geschiedenis')
    expect(w.get('input[type="text"]').attributes('placeholder')).toContain('Vraag Freefall')
  })

  it('shows the brain line and retries a failed connection', async () => {
    const { api, emitBrain } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    emitBrain({ state: 'disconnected', detail: 'nothing answers' })
    await flushPromises()
    expect(w.text()).toContain('Brain not reachable')
    const retry = w.findAll('button').find((b) => b.text() === 'Check again')!
    await retry.trigger('click')
    await flushPromises()
    expect(api.brainStatus).toHaveBeenCalledWith(true)
    // The bar shows the brain line only while something is wrong.
    expect(w.text()).not.toContain('Brain not reachable')
  })

  it('never shows a stored key: only whether it is set', async () => {
    const { api } = fakeApi({
      keyStatus: vi.fn(async () => ({ OPENAI_API_KEY: true })),
      settingsGet: vi.fn(async () => view({}, { provider: 'openai' })),
    } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-nav="settings"]').trigger('click')
    await flushPromises()
    expect(w.text()).toContain('Saved in the system credential store')
    expect(w.find('input[type="password"]').exists()).toBe(false)
  })

  it('clears a typed key after saving it', async () => {
    const { api } = fakeApi({ settingsGet: vi.fn(async () => view({}, { provider: 'openai' })) } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-nav="settings"]').trigger('click')
    await flushPromises()
    const input = w.get('input[type="password"]')
    await input.setValue('<TEST_KEY>')
    await w.findAll('.key button')[0]!.trigger('click')
    await flushPromises()
    expect(api.keySet).toHaveBeenCalledWith('OPENAI_API_KEY', '<TEST_KEY>')
    expect((w.get('input[type="password"]').element as HTMLInputElement).value).toBe('')
  })

  it('Private mode: picks one app and sends it with the request', async () => {
    const { api } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('input[value="app"]').setValue(true)
    await flushPromises()
    expect(api.listApps).toHaveBeenCalled()
    await w.get('select').setValue('gedit')
    await w.get('input[type="text"]').setValue('type hello')
    await w.get('form').trigger('submit')
    expect(api.ask).toHaveBeenCalledWith('type hello', 'dry-run', 'gedit')
  })

  it('blocks empty private scope for both input paths and keeps a rejected draft', async () => {
    const { api } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('input[value="app"]').setValue(true)
    await w.get('[data-testid="mic"]').trigger('click')
    await flushPromises()
    expect(api.pttPress).not.toHaveBeenCalled()
    const input = w.get('input[type="text"]')
    await input.setValue('confidential')
    await w.get('form').trigger('submit')
    expect(api.ask).not.toHaveBeenCalled()
    expect((input.element as HTMLInputElement).value).toBe('confidential')
    expect(w.get('[role="alert"]').text()).toContain('Choose an app')
  })

  it('redirects a running task and sends the selected context with the next request only', async () => {
    const { api, emitTask } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    const task: TaskInfo = { id: 5, text: 'draw a line', state: 'running', mode: 'dry-run', error: null, lines: [] }
    emitTask(task)
    await flushPromises()
    await w.get('[data-testid="follow-up"]').trigger('click')
    expect(api.stopTask).toHaveBeenCalledWith(5)
    emitTask({ ...task, state: 'stopped' })
    await w.get('input[type="text"]').setValue('make it blue')
    await w.get('form').trigger('submit')
    await flushPromises()
    expect(api.ask).toHaveBeenCalledWith('make it blue', 'dry-run', null, 5)
    await w.get('input[type="text"]').setValue('another task')
    await w.get('form').trigger('submit')
    expect(api.ask).toHaveBeenLastCalledWith('another task', 'dry-run', null)
  })

  it('switches to voice with context, and Escape cancels instead of sending speech', async () => {
    const { api, emitTask } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    emitTask({ id: 6, text: 'help', state: 'done', mode: 'dry-run', error: null, lines: [] })
    await flushPromises()
    await w.get('[data-testid="follow-up"]').trigger('click')
    await w.get('[data-testid="mic"]').trigger('click')
    await flushPromises()
    expect(api.pttPress).toHaveBeenCalledWith(6)
    await w.get('main').trigger('keydown.esc')
    expect(api.pttRelease).not.toHaveBeenCalled()
    expect(api.hidePopover).toHaveBeenCalled()
    w.unmount()
  })

  it('reports a failed Codex model listing', async () => {
    const { api } = fakeApi({ chatgptCheck: vi.fn(async () => 'chatgpt' as const), codexModels: vi.fn(async () => { throw 'missing' }) })
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-testid="model-chip"]').trigger('click')
    await flushPromises()
    expect(w.get('[role="alert"]').text()).toContain('Could not load Codex models')
  })

  it('restores private scope for a history replay', async () => {
    const entry = { uid: 'one', text: 'inspect', mode: 'guide', app: 'gedit', state: 'done', started_ms: Date.now(), lines: [], error: null }
    const { api } = fakeApi({ historyList: vi.fn(async () => [entry]) })
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-nav="history"]').trigger('click')
    await flushPromises()
    await w.get('[data-uid="one"]').trigger('click')
    await w.get('[data-testid="history-detail"] button').trigger('click')
    await flushPromises()
    expect(api.ask).toHaveBeenCalledWith('inspect', 'guide', 'gedit')
    expect((w.get('select').element as HTMLSelectElement).value).toBe('gedit')
    w.unmount()
  })

  it('leaves recording mode at the microphone time limit even if the task is running', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const { api } = fakeApi({ micLevel: vi.fn(async () => null) })
    const w = mount(App, { props: { api } })
    try {
      await flushPromises()
      await w.get('[data-testid="mic"]').trigger('click')
      await flushPromises()
      await vi.advanceTimersByTimeAsync(60)
      expect(w.find('[data-testid="wave"]').exists()).toBe(false)
      expect(api.pttRelease).not.toHaveBeenCalled()
    } finally {
      w.unmount()
      vi.useRealTimers()
    }
  })

  it('Whole screen sends no app', async () => {
    const { api } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('input[type="text"]').setValue('hi')
    await w.get('form').trigger('submit')
    expect(api.ask).toHaveBeenCalledWith('hi', 'dry-run', null)
  })

  it('Background mode needs an app first and says so, without asking the backend', async () => {
    const { api } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-mode="background"]').trigger('click')
    await w.get('input[type="text"]').setValue('hi')
    await w.get('form').trigger('submit')
    await flushPromises()
    expect(api.ask).not.toHaveBeenCalled()
    expect(w.get('[role="alert"]').text()).toContain('Background mode needs one app')
  })

  it('shows the reason when the app list is not available', async () => {
    const { api } = fakeApi({ listApps: vi.fn(async () => { throw { code: 'backend', detail: 'needs X11' } }) } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('input[value="app"]').setValue(true)
    await flushPromises()
    expect(w.text()).toContain('needs X11')
  })

  it('shows a live waveform while the mic is open, and says when the mic is silent', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
    const { api } = fakeApi({ micLevel: vi.fn(async () => 0) } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-testid="mic"]').trigger('click')
    await flushPromises()
    expect(api.pttPress).toHaveBeenCalled()
    expect(w.find('[data-testid="wave"]').exists()).toBe(true)
    await vi.advanceTimersByTimeAsync(1700)
    expect(api.micLevel).toHaveBeenCalled()
    expect(w.find('[data-testid="silent"]').exists()).toBe(true)
    await w.get('[data-testid="mic"]').trigger('click')
    await flushPromises()
    expect(api.pttRelease).toHaveBeenCalled()
    expect(w.find('[data-testid="wave"]').exists()).toBe(false)
    vi.useRealTimers()
  })

  it('the Voice chip shows the speech-to-text model and picks a microphone', async () => {
    const { api } = fakeApi({ settingsGet: vi.fn(async () => view({}, { stt: 'whisper-local' })) } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    expect(w.get('[data-testid="voice-chip"]').text()).toContain('Whisper (this PC)')
    await w.get('[data-testid="voice-chip"]').trigger('click')
    await flushPromises()
    expect(w.find('[data-stt="whisper:small"]').exists()).toBe(true)
    await w.get('[data-mic="Headset Mic"]').trigger('click')
    expect(api.settingsSet).toHaveBeenCalledWith({ mic_device: 'Headset Mic' })
  })

  it('leaves recording mode when the backend ends the voice task', async () => {
    const { api, emitTask } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-testid="mic"]').trigger('click')
    await flushPromises()
    expect(w.find('[data-testid="wave"]').exists()).toBe(true)
    emitTask({ id: 3, text: '', mode: 'dry-run', state: 'failed', lines: [], error: 'No speech heard' })
    await flushPromises()
    expect(w.find('[data-testid="wave"]').exists()).toBe(false)
  })

  it('does not call the mic silent after it heard you and you stopped talking', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'setTimeout', 'clearTimeout', 'Date'] })
    let loud = true
    const { api } = fakeApi({ micLevel: vi.fn(async () => (loud ? 0.6 : 0)) } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-testid="mic"]').trigger('click')
    await flushPromises()
    await vi.advanceTimersByTimeAsync(400)
    loud = false
    await vi.advanceTimersByTimeAsync(3000)
    expect(w.find('[data-testid="wave"]').exists()).toBe(true)
    expect(w.find('[data-testid="silent"]').exists()).toBe(false)
    vi.useRealTimers()
  })

  it('lists the ChatGPT plan models and saves the one picked', async () => {
    const { api } = fakeApi({ chatgptCheck: vi.fn(async () => 'chatgpt') } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-testid="model-chip"]').trigger('click')
    await flushPromises()
    expect(api.codexModels).toHaveBeenCalled()
    expect(w.text()).toContain('Codex default')
    await w.get('[data-codex-model="gpt-6.2-astra"]').trigger('click')
    await flushPromises()
    expect(api.settingsSet).toHaveBeenCalledWith({ provider: 'chatgpt', model: 'gpt-6.2-astra' })
    expect(w.get('[data-testid="model-chip"]').text()).toContain('ChatGPT plan · gpt-6.2-astra')
  })
  it('hides the bar after a Drive request so the user\'s app is in front again', async () => {
    const { api } = fakeApi({ settingsGet: vi.fn(async () => view({}, { drive_consent: true })) } as Partial<Api>)
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('[data-mode="drive"]').trigger('click')
    await w.get('input[type="text"]').setValue('play the game')
    await w.get('form').trigger('submit')
    await flushPromises()
    expect(api.ask).toHaveBeenCalled()
    expect(api.hidePopover).toHaveBeenCalled()
  })

  it('keeps the bar open after a Dry run request', async () => {
    const { api } = fakeApi()
    const w = mount(App, { props: { api } })
    await flushPromises()
    await w.get('input[type="text"]').setValue('hi')
    await w.get('form').trigger('submit')
    await flushPromises()
    expect(api.ask).toHaveBeenCalled()
    expect(api.hidePopover).not.toHaveBeenCalled()
  })
})
