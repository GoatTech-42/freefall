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

  it('shows the agent cursor gliding to each action and hides it when the pointer goes', async () => {
    vi.useFakeTimers({ toFake: ['requestAnimationFrame', 'cancelAnimationFrame', 'performance'] })
    const { api, push } = fakeApi()
    const w = mount(OverlayApp, { props: { api } })
    await flushPromises()
    expect(w.find('[data-testid="agent-cursor"]').exists()).toBe(false)
    push({ state: 'working', pointer: { x: 300, y: 200, action: 'click', seq: 1 } })
    await flushPromises()
    await vi.advanceTimersByTimeAsync(1000)
    const cursor = w.get('[data-testid="agent-cursor"]')
    expect(cursor.attributes('style')).toContain('translate3d(300px, 200px')
    expect(cursor.find('.ripple').exists()).toBe(true)
    push({ state: 'working', pointer: { x: 600, y: 400, action: 'move', seq: 2 } })
    await flushPromises()
    await vi.advanceTimersByTimeAsync(120)
    expect(w.get('[data-testid="agent-cursor"]').attributes('style')).not.toContain('translate3d(600px, 400px')
    await vi.advanceTimersByTimeAsync(1000)
    expect(w.get('[data-testid="agent-cursor"]').attributes('style')).toContain('translate3d(600px, 400px')
    push({ state: 'idle', pointer: null })
    await flushPromises()
    expect(w.find('[data-testid="agent-cursor"]').exists()).toBe(false)
    vi.useRealTimers()
  })

  it('draws circle, arrow, highlight and point, and removes them on clear', async () => {
    const { api, push } = fakeApi()
    const w = mount(OverlayApp, { props: { api } })
    await flushPromises()
    push({
      state: 'working',
      display: [-2560, 0, 2560, 1440],
      drawings: [
        { id: 1, shape: 'circle', x: 100, y: 200, r: 30, label: 'here' },
        { id: 2, shape: 'arrow', x1: 10, y1: 10, x2: 110, y2: 60, label: null },
        { id: 3, shape: 'highlight', x: 20, y: 30, w: 200, h: 100, label: null },
        { id: 4, shape: 'point', x: 640, y: 400, label: null },
      ],
    })
    await flushPromises()
    const svg = w.get('svg')
    expect(svg.attributes('viewBox')).toBe('0 0 2560 1440')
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
