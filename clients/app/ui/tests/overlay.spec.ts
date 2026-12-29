import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Api } from '../src/api'
import { setLang } from '../src/i18n'
import OverlayApp from '../src/overlay/OverlayApp.vue'
import PillApp from '../src/overlay/PillApp.vue'
import { emptyOverlay, type OverlayModel } from '../src/types'

function fakeApi(initial: Partial<OverlayModel> = {}, lang: 'en' | 'nl' = 'en') {
  let push: (m: OverlayModel) => void = () => {}
  const api = {
    boot: vi.fn(async () => ({ lang })),
    overlayModel: vi.fn(async () => ({ ...emptyOverlay, ...initial })),
    onOverlay: vi.fn(async (f: (m: OverlayModel) => void) => {
      push = f
      return () => {}
    }),
    confirmAnswer: vi.fn(async () => {}),
  } as unknown as Api
  return { api, push: (m: Partial<OverlayModel>) => push({ ...emptyOverlay, ...m }) }
}

beforeEach(() => setLang('en'))

describe('OverlayApp', () => {
  it('shows nothing of the companion while idle, and never takes input', async () => {
    const { api } = fakeApi()
    const w = mount(OverlayApp, { props: { api } })
    await flushPromises()
    expect(w.find('[data-testid="companion"]').exists()).toBe(false)
    expect(w.find('button').exists()).toBe(false)
    expect(w.find('input').exists()).toBe(false)
  })

  it.each([
    ['listening', 'Listening'],
    ['thinking', 'Thinking'],
    ['working', 'Working'],
    ['paused', 'Paused'],
    ['error', 'Problem'],
    ['done', 'Done'],
  ] as const)('renders the %s state', async (state, text) => {
    const { api, push } = fakeApi()
    const w = mount(OverlayApp, { props: { api } })
    await flushPromises()
    push({ state, rev: 1 })
    await flushPromises()
    const c = w.get('[data-testid="companion"]')
    expect(c.classes()).toContain('st-' + state)
    expect(c.text()).toContain(text)
  })

  it('draws circle, arrow, highlight and point, and removes them on clear', async () => {
    const { api, push } = fakeApi()
    const w = mount(OverlayApp, { props: { api } })
    await flushPromises()
    push({
      state: 'working',
      drawings: [
        { id: 1, shape: 'circle', x: 100, y: 200, r: 30, label: 'here' },
        { id: 2, shape: 'arrow', x1: 10, y1: 10, x2: 110, y2: 60, label: null },
        { id: 3, shape: 'highlight', x: 20, y: 30, w: 200, h: 100, label: null },
        { id: 4, shape: 'point', x: 640, y: 400, label: null },
      ],
    })
    await flushPromises()
    const svg = w.get('svg')
    expect(svg.find('circle[r="30"]').attributes('cx')).toBe('100')
    expect(svg.find('rect').attributes('width')).toBe('200')
    expect(svg.find('line').attributes('x2')).toBe('110')
    expect(svg.find('polyline').exists()).toBe(true)
    expect(svg.find('circle.dot').exists()).toBe(true)
    expect(svg.find('text').text()).toBe('here')
    push({ state: 'paused', drawings: [] })
    await flushPromises()
    expect(w.get('svg').findAll('circle, rect, line')).toHaveLength(0)
  })

  it('shows what the agent said and a problem, in Dutch when the OS is Dutch', async () => {
    const { api, push } = fakeApi({}, 'nl')
    const w = mount(OverlayApp, { props: { api } })
    await flushPromises()
    push({ state: 'error', say: 'ik probeer het', error: 'geen brain' })
    await flushPromises()
    const text = w.get('[data-testid="companion"]').text()
    expect(text).toContain('Probleem')
    expect(text).toContain('ik probeer het')
    expect(text).toContain('geen brain')
  })

  it('draws no markup that could run script or load anything', async () => {
    const { api, push } = fakeApi()
    const w = mount(OverlayApp, { props: { api } })
    await flushPromises()
    push({ state: 'working', drawings: [{ id: 1, shape: 'point', x: 1, y: 1, label: '<img src=x onerror=alert(1)>' }] })
    await flushPromises()
    expect(w.find('img').exists()).toBe(false)
    expect(w.get('text').text()).toContain('<img')
  })
})

describe('PillApp', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())
  const confirm = { confirm_id: 'k1', summary: 'press return (send)', countdown_s: 3 }

  it('is empty without a confirmation, then shows summary and countdown', async () => {
    const { api, push } = fakeApi()
    const w = mount(PillApp, { props: { api } })
    await flushPromises()
    expect(w.find('[data-testid="pill"]').exists()).toBe(false)
    push({ confirm, rev: 1 })
    await flushPromises()
    expect(w.text()).toContain('press return (send)')
    expect(w.text()).toContain('Cancels itself in 3 s')
    vi.advanceTimersByTime(1000)
    await flushPromises()
    expect(w.text()).toContain('in 2 s')
  })

  it('shows a long question whole, in the words of the brain', async () => {
    const { api, push } = fakeApi()
    const w = mount(PillApp, { props: { api } })
    await flushPromises()
    push({ confirm, rev: 1 })
    await flushPromises()
    expect(w.get('[data-testid="pill"]').classes()).not.toContain('long')
    const summary = `click 410 220 (button "Don't Save" in dialog "Notepad", which loses unsaved work)`
    push({ confirm: { ...confirm, confirm_id: 'k2', summary }, rev: 2 })
    await flushPromises()
    expect(w.get('.summary').text()).toBe(summary)
    expect(w.get('[data-testid="pill"]').classes()).toContain('long')
  })

  it('Now approves and Cancel denies', async () => {
    const { api, push } = fakeApi()
    const w = mount(PillApp, { props: { api } })
    await flushPromises()
    push({ confirm, rev: 1 })
    await flushPromises()
    await w.get('[data-action="now"]').trigger('click')
    expect(api.confirmAnswer).toHaveBeenLastCalledWith('k1', true)
    await w.get('[data-action="cancel"]').trigger('click')
    expect(api.confirmAnswer).toHaveBeenLastCalledWith('k1', false)
  })

  it('Esc cancels', async () => {
    const { api, push } = fakeApi()
    const w = mount(PillApp, { props: { api } })
    await flushPromises()
    push({ confirm, rev: 1 })
    await flushPromises()
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    expect(api.confirmAnswer).toHaveBeenCalledWith('k1', false)
    w.unmount()
  })

  it('never approves itself: at zero the pill says cancelled and Now is off', async () => {
    const { api, push } = fakeApi()
    const w = mount(PillApp, { props: { api } })
    await flushPromises()
    push({ confirm: { ...confirm, countdown_s: 1 }, rev: 1 })
    await flushPromises()
    vi.advanceTimersByTime(1500)
    await flushPromises()
    expect(w.text()).toContain('No answer: cancelled')
    expect(w.get('[data-action="now"]').attributes('disabled')).toBeDefined()
    await w.get('[data-action="now"]').trigger('click')
    expect(api.confirmAnswer).not.toHaveBeenCalled()
  })

  it('is Dutch for a Dutch OS', async () => {
    const { api, push } = fakeApi({}, 'nl')
    const w = mount(PillApp, { props: { api } })
    await flushPromises()
    push({ confirm, rev: 1 })
    await flushPromises()
    expect(w.text()).toContain('Freefall wil dit doen')
    expect(w.text()).toContain('Annuleren')
    expect(w.text()).toContain('Nu')
  })
})

describe('a window that is up before the app answers', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())
  const confirm = { confirm_id: 'k1', summary: 'press return (send)', countdown_s: 3 }

  it('asks again, so the pill has its question and its language', async () => {
    const { api } = fakeApi({ confirm, rev: 1 }, 'nl')
    const early = new Error('state not managed')
    vi.mocked(api.boot).mockRejectedValueOnce(early)
    vi.mocked(api.overlayModel).mockRejectedValueOnce(early).mockRejectedValueOnce(early)
    const w = mount(PillApp, { props: { api } })
    await vi.advanceTimersByTimeAsync(1000)
    expect(w.text()).toContain('press return (send)')
    expect(w.text()).toContain('Freefall wil dit doen')
  })

  it('keeps a change that is newer than the first answer', async () => {
    const { api, push } = fakeApi()
    let answer: (m: OverlayModel) => void = () => {}
    vi.mocked(api.overlayModel).mockReturnValueOnce(new Promise((r) => (answer = r)))
    const w = mount(PillApp, { props: { api } })
    await vi.advanceTimersByTimeAsync(0)
    push({ confirm, rev: 2 })
    answer({ ...emptyOverlay, rev: 1 })
    await vi.advanceTimersByTimeAsync(0)
    expect(w.text()).toContain('press return (send)')
  })
})

describe('PillApp consent', () => {
  it('the first-frame consent of a real run uses Accept and its own title', async () => {
    const { api, push } = fakeApi()
    const w = mount(PillApp, { props: { api } })
    await flushPromises()
    push({ confirm: { confirm_id: 'consent', summary: 'Freefall sends your screen to Anthropic', countdown_s: 60 }, rev: 1 })
    await flushPromises()
    expect(w.text()).toContain('Freefall asks before sending your screen')
    expect(w.get('[data-action="now"]').text()).toBe('Accept')
    await w.get('[data-action="now"]').trigger('click')
    expect(api.confirmAnswer).toHaveBeenCalledWith('consent', true)
  })
})
