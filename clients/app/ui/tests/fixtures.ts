import { vi } from 'vitest'
import type { Api } from '../src/api'
import type { Settings, SettingsView } from '../src/types'

export const settings = (over: Partial<Settings> = {}): Settings => ({
  language: '', onboarded: true, onboarding_step: 'agent', provider: 'openai', model: '', server_url: '', default_mode: 'dry-run',
  talk_shortcut: 'ctrl+space', open_shortcut: '', stop_shortcut: '', voice_on: false, voice_rate: 0.5, stt: '', stt_language: '', microphone: '', auto_start_brain: true,
  launch_at_login: false, update_daily: false, consent_given: true, consent_recipients: ['OpenAI'], private_app: '', drive_consent: false, memory_on: true,
  home_layout: 'one-box', theme: '', hidden_apps: [], display: '', ...over,
})

export const providers = [
  { id: 'openai', name: 'OpenAI', vendor: 'openai', key_account: 'OPENAI_API_KEY', default_model: 'gpt', key_page: 'https://platform.openai.com/api-keys' },
  { id: 'chatgpt', name: 'ChatGPT plan', vendor: 'chatgpt', key_account: null, default_model: 'default', key_page: null },
  { id: 'server', name: 'Your own server', vendor: 'openai-compatible', key_account: null, default_model: '', key_page: null },
  { id: 'demo', name: 'Demo', vendor: 'fake', key_account: null, default_model: 'demo', key_page: null },
]

export const view = (over: Partial<SettingsView> = {}, s: Partial<Settings> = {}): SettingsView => ({
  settings: settings(s), recipients: ['OpenAI'], consent_covered: true, model_ready: true, key_state: 'saved', own_brain: false, speech: { state: 'service', name: 'OpenAI' }, hotkey: { state: 'global' }, talk_display: 'Ctrl+Space',
  layouts: 1, default_talk: 'ctrl+space', voice_local: false, providers, speech_models: ['parakeet:v3', 'whisper:small'],
  stt_languages: ['', 'en', 'nl'], mic: 'fake', recording: false, logs: true, server_key: false, settings_lost: false, shortcut_errors: {}, ...over,
})

export const step = (name: string, over: Record<string, unknown> = {}) => ({
  flow: { step: name, finished: false }, can_continue: true, can_back: name !== 'agent', may_send: true, ...over,
})

/** Every call the UI can make, as a mock; override what a test cares about. */
export function mockApi(over: Record<string, unknown> = {}) {
  const handlers: Record<string, (p: never) => void> = {}
  const api = {
    boot: vi.fn(async () => ({ run: 7, lang: 'en', fake: false, backend: 'fake', modes: ['dry-run', 'background', 'guide', 'drive'], gated: ['drive'], brain: { state: 'connected' } })),
    ask: vi.fn(async () => 1),
    stopTask: vi.fn(async () => true),
    askCancel: vi.fn(async () => {}),
    listTasks: vi.fn(async () => []),
    brainStatus: vi.fn(async () => ({ state: 'started' })),
    keyStatus: vi.fn(async () => ({ OPENAI_API_KEY: false })),
    keySet: vi.fn(async () => {}),
    keyRemove: vi.fn(async () => {}),
    keyCheck: vi.fn(async () => 'valid'),
    openKeyPage: vi.fn(async () => {}),
    hideWindow: vi.fn(async () => {}),
    listApps: vi.fn(async () => [{ name: 'firefox', pid: 11 }, { name: 'gedit', pid: 12 }]),
    listDisplays: vi.fn(async () => [{ id: 1, name: 'DELL U2720Q', primary: true, bounds: [0, 0, 1920, 1080], key: 'a' }]),
    confirmAnswer: vi.fn(async () => {}),
    overlayModel: vi.fn(async () => ({ state: 'idle', say: null, drawings: [], confirm: null, error: null, rev: 0 })),
    settingsGet: vi.fn(async () => view()),
    settingsSet: vi.fn(async (patch: Record<string, unknown>) => view({}, patch as Partial<Settings>)),
    serverSet: vi.fn(async (server_url: string, model: string) => view({}, { provider: 'server', server_url, model })),
    shortcutRecording: vi.fn(async () => {}),
    acceptConsent: vi.fn(async () => view()),
    setContext: vi.fn(async () => {}),
    pttPress: vi.fn(async () => {}),
    pttRelease: vi.fn(async () => {}),
    speechStatus: vi.fn(async () => ({ runtime: { state: 'ready' }, models: [['parakeet:v3', false], ['whisper:small', true]] })),
    speechInstall: vi.fn(async () => {}),
    speechCancel: vi.fn(async () => {}),
    speechRemove: vi.fn(async () => {}),
    historyList: vi.fn(async () => []),
    historyRemove: vi.fn(async () => {}),
    historyClear: vi.fn(async () => {}),
    memoryList: vi.fn(async () => ({ tasks: [], preferences: [] })),
    memoryClear: vi.fn(async () => {}),
    notes: vi.fn(async () => ({ ok: true, error: null, app: null, apps: {}, enabled: true })),
    updateCheck: vi.fn(async () => ({ status: 'up-to-date' })),
    micList: vi.fn(async () => ({ names: ['Headset (USB)', 'Microphone Array'], refused: false })),
    micLevel: vi.fn(async () => 0.5),
    micTestBegin: vi.fn(async () => {}),
    micTestEnd: vi.fn(async () => 'open the calculator'),
    openMicSettings: vi.fn(async () => {}),
    openLogs: vi.fn(async () => {}),
    permissionsCheck: vi.fn(async () => []),
    providerModels: vi.fn(async () => [] as string[]),
    chatgptCheck: vi.fn(async () => 'missing'),
    onboarding: vi.fn(async () => step('agent')),
    onTask: vi.fn(async (f: (p: never) => void) => { handlers.task = f; return () => {} }),
    onBrain: vi.fn(async (f: (p: never) => void) => { handlers.brain = f; return () => {} }),
    onOverlay: vi.fn(async (f: (p: never) => void) => { handlers.overlay = f; return () => {} }),
    onTalkRefused: vi.fn(async (f: (p: never) => void) => { handlers.refused = f; return () => {} }),
    onSpeech: vi.fn(async (f: (p: never) => void) => { handlers.speech = f; return () => {} }),
    ...over,
  } as unknown as Api
  return { api, handlers }
}
