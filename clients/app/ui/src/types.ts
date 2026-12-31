export type Lang = 'en' | 'nl'
export type ModeName = 'dry-run' | 'background' | 'guide' | 'drive'
export type TaskState = 'running' | 'done' | 'stopped' | 'failed'

export interface TaskInfo {
  id: number
  text: string
  mode: ModeName
  app?: string | null
  state: TaskState
  lines: string[]
  error: string | null
  /** The answer of a task that ended without saying it. */
  note?: string | null
}

export type BrainStatus =
  | { state: 'connected' }
  | { state: 'started' }
  | { state: 'disconnected'; detail: string }
  | { state: 'checking' }

export interface Boot {
  /** A task of this run is `<run>-<id>` in History. */
  run: number
  lang: Lang
  fake: boolean
  modes: ModeName[]
  gated: ModeName[]
  backend: string
  brain: BrainStatus
}

/** A refusal from the Rust side: a stable code the UI translates. */
export interface AppError {
  code: 'no_speech' | 'cancelled' | 'no_key' | 'starting' | 'drive_gated' | 'busy' | 'empty' | 'backend' | 'brain' | 'generic' | 'pick_app' | 'no_apps' | 'consent' | 'mic' | 'drive_owner'
  detail: string | null
}

export interface DisplayEntry {
  id: number
  name: string
  primary: boolean
  bounds: [number, number, number, number]
  key: string
}

export interface AppEntry {
  name: string
  pid: number
}

export type CompanionState = 'idle' | 'listening' | 'thinking' | 'working' | 'paused' | 'error' | 'done'

/** A drawing in points on the overlay's display (origin top left). */
export type Drawing = { id: number } & (
  | { shape: 'circle'; x: number; y: number; r: number; label: string | null }
  | { shape: 'arrow'; x1: number; y1: number; x2: number; y2: number; label: string | null }
  | { shape: 'highlight'; x: number; y: number; w: number; h: number; label: string | null }
  | { shape: 'point'; x: number; y: number; label: string | null }
)

export interface ConfirmView {
  confirm_id: string
  summary: string
  countdown_s: number
}

export interface OverlayModel {
  state: CompanionState
  say: string | null
  drawings: Drawing[]
  confirm: ConfirmView | null
  error: string | null
  rev: number
}

export const emptyOverlay: OverlayModel = {
  state: 'idle', say: null, drawings: [], confirm: null, error: null, rev: 0,
}

export interface Provider {
  id: string
  name: string
  vendor: string
  key_account: string | null
  default_model: string
  key_page: string | null
}

/** What the provider said about a key. */
export type KeyVerdict = 'valid' | 'limited' | 'refused' | 'unreachable' | 'not-verified'

export type HomeLayout = 'one-box' | 'conversation'
export type SettingsTab = 'model' | 'voice' | 'control' | 'privacy' | 'general'

export interface Settings {
  language: '' | 'en' | 'nl'
  onboarded: boolean
  onboarding_step: string
  provider: string
  model: string
  server_url: string
  default_mode: string
  talk_shortcut: string
  /** '' = off. */
  open_shortcut: string
  stop_shortcut: string
  voice_on: boolean
  voice_rate: number
  stt: string
  stt_language: string
  /** '' = the one the system uses. */
  microphone: string
  auto_start_brain: boolean
  launch_at_login: boolean
  update_daily: boolean
  consent_given: boolean
  consent_recipients: string[]
  private_app: string
  drive_consent: boolean
  memory_on: boolean
  /** The key of the display to share; '' = the main one. */
  display: string
  /** Programs that are black in every picture. */
  hidden_apps: string[]
  /** '' = as the system. */
  theme: '' | 'light' | 'dark'
  home_layout: HomeLayout
}

export type HotkeySupport = { state: 'global' } | { state: 'wayland' } | { state: 'failed'; detail: string }

export interface SettingsView {
  settings: Settings
  recipients: string[]
  consent_covered: boolean
  /** The chosen model has its key, or needs none. */
  model_ready: boolean
  /** Where the chosen model's key is; null when it needs none. */
  key_state: 'saved' | 'environment' | 'missing' | 'unreadable' | null
  /** The user runs the brain: these settings do not say who receives data. */
  own_brain: boolean
  /** Who turns speech into text; off: talking cannot work yet. */
  speech: { state: 'here' } | { state: 'service'; name: string } | { state: 'off' } | { state: 'unknown' }
  hotkey: HotkeySupport
  talk_display: string
  layouts: number
  default_talk: string
  voice_local: boolean
  providers: Provider[]
  speech_models: string[]
  stt_languages: string[]
  mic: string
  recording: boolean
  /** There is a log folder to open. */
  logs: boolean
  /** Why an extra shortcut does not work now. */
  /** Not everything in the settings file could be read at the start. */
  settings_lost: boolean
  shortcut_errors: { open?: string; stop?: string }
  /** A key is saved for the user's own server. */
  server_key: boolean
}

export type SpeechRuntime = { state: 'ready' } | { state: 'needs-runtime' } | { state: 'unavailable' }
export interface SpeechStatus {
  runtime: SpeechRuntime
  models: [string, boolean][]
}
export type SpeechProgress = { model: string } & (
  | { state: 'progress'; fraction: number }
  | { state: 'ready' }
  | { state: 'error'; detail: string }
)

export interface HistoryEntry {
  uid: string
  text: string
  mode: string
  app: string | null
  state: string
  started_ms: number
  lines: string[]
  error: string | null
  note?: string | null
}

export interface Mics {
  names: string[]
  /** Windows does not let the app use one. */
  refused: boolean
}

export interface NotesAnswer {
  ok: boolean
  error: string | null
  app: string | null
  apps: Record<string, string[]>
  enabled: boolean
}

export type ChatgptSignIn = 'missing' | 'chatgpt' | 'api-key' | 'signed-out' | 'unknown'
export interface PermissionRow {
  id: string
  state: 'ok' | 'missing' | 'unknown' | 'info'
}

export type OnboardingStepName = 'agent' | 'share' | 'ready'
export interface OnboardingView {
  flow: { step: OnboardingStepName; finished: boolean }
  can_continue: boolean
  can_back: boolean
  may_send: boolean
}

/** What the app remembers for the model (`~/.freefall/memory.json`). */
export interface Memory {
  tasks: { text: string }[]
  preferences: { text: string }[]
}
