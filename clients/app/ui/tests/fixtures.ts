import { vi } from 'vitest'
import type { Api } from '../src/api'
import type { Settings, SettingsView } from '../src/types'

export const settings = (over: Partial<Settings> = {}): Settings => ({
  language: '', onboarded: true, onboarding_step: 'agent', provider: 'demo', model: '', default_mode: 'dry-run',
  talk_shortcut: 'ctrl+space', voice_on: false, voice_rate: 0.5, stt: '', stt_language: '', auto_start_brain: true,
  launch_at_login: false, update_daily: false, consent_given: true, consent_recipients: [], private_app: '', drive_consent: false, mic_device: '', ...over,
})

export const providers = [
  { id: 'openai', name: 'OpenAI', vendor: 'openai', key_account: 'OPENAI_API_KEY', default_model: 'gpt', key_hint: '', },
  { id: 'chatgpt', name: 'ChatGPT plan', vendor: 'chatgpt', key_account: null, default_model: 'default', key_hint: '', },
  { id: 'demo', name: 'Demo', vendor: 'fake', key_account: null, default_model: 'demo', key_hint: '', },
]

export const view = (over: Partial<SettingsView> = {}, s: Partial<Settings> = {}): SettingsView => ({
  settings: settings(s), recipients: [], consent_covered: true, hotkey: { state: 'global' }, talk_display: 'Ctrl+Space',
  layouts: 1, default_talk: 'ctrl+space', voice_local: false, providers, speech_models: ['parakeet:v3', 'whisper:small'],
  stt_languages: ['', 'en', 'nl'], mic: 'fake', recording: false, ...over,
})

/** Every call the UI can make, as a mock; override what a test cares about. */
export function mockApi(over: Record<string, unknown> = {}) {
  const handlers: Record<string, (p: never) => void> = {}
  const api = {
    boot: vi.fn(async () => ({ lang: 'en', fake: true, backend: 'fake', modes: ['dry-run', 'background', 'guide', 'drive'], gated: ['drive'], brain: { state: 'connected' } })),
    ask: vi.fn(async () => 1),
    stopTask: vi.fn(async () => true),
    listTasks: vi.fn(async () => []),
    brainStatus: vi.fn(async () => ({ state: 'started' })),
    keyStatus: vi.fn(async () => ({ OPENAI_API_KEY: false })),
    keySet: vi.fn(async () => {}),
    keyRemove: vi.fn(async () => {}),
    listApps: vi.fn(async () => [{ name: 'firefox', pid: 11 }, { name: 'gedit', pid: 12 }]),
    confirmAnswer: vi.fn(async () => {}),
    overlayModel: vi.fn(async () => ({ state: 'idle', say: null, drawings: [], confirm: null, error: null, rev: 0 })),
    settingsGet: vi.fn(async () => view()),
    settingsSet: vi.fn(async (patch: Record<string, unknown>) => view({}, patch as Partial<Settings>)),
    acceptConsent: vi.fn(async () => view()),
    ollamaModels: vi.fn(async () => [{ name: 'qwen3.5:4b', vision: true }, { name: 'deepseek-r1:8b', vision: false }]),
    fitPopover: vi.fn(async () => {}),
    hidePopover: vi.fn(async () => {}),
    listMics: vi.fn(async () => ['Microphone Array', 'Headset Mic']),
    codexModels: vi.fn(async () => [{ id: 'gpt-6.3-astra', name: 'GPT-6.3-Astra', vision: true, default: true }, { id: 'gpt-6.2-astra', name: 'GPT-6.2-Astra', vision: true, default: false }]),
    micLevel: vi.fn(async () => 0.4),
    onSummon: vi.fn(async () => () => {}),
    setContext: vi.fn(async () => {}),
    pttPress: vi.fn(async () => {}),
    pttRelease: vi.fn(async () => {}),
    speechStatus: vi.fn(async () => ({ runtime: { state: 'ready' }, models: [['parakeet:v3', false], ['whisper:small', true]] })),
    speechInstall: vi.fn(async () => {}),
    speechCancel: vi.fn(async () => {}),
    speechRemove: vi.fn(async () => {}),
    historyList: vi.fn(async () => []),
    historyClear: vi.fn(async () => {}),
    notes: vi.fn(async () => ({ ok: true, error: null, app: null, apps: {}, enabled: true })),
    updateCheck: vi.fn(async () => ({ status: 'up-to-date' })),
    permissionsCheck: vi.fn(async () => []),
    chatgptCheck: vi.fn(async () => 'missing'),
    onboarding: vi.fn(async () => ({ flow: { step: 'agent', seen: ['agent'], finished: false }, can_continue: true, can_back: false, can_skip: true, skip_target: 'share', may_send: false, can_finish: false, consent_covered: true, permissions_ok: true })),
    onTask: vi.fn(async (f: (p: never) => void) => { handlers.task = f; return () => {} }),
    onBrain: vi.fn(async (f: (p: never) => void) => { handlers.brain = f; return () => {} }),
    onOverlay: vi.fn(async (f: (p: never) => void) => { handlers.overlay = f; return () => {} }),
    onOverlayWindowError: vi.fn(async (f: (failed: boolean) => void) => { handlers.overlayWindowError = f as (p: never) => void; return () => {} }),
    onSpeech: vi.fn(async (f: (p: never) => void) => { handlers.speech = f; return () => {} }),
    ...over,
  } as unknown as Api
  return { api, handlers }
}
