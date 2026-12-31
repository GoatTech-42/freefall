// The only place the webview talks to Rust. The capability file allows
// exactly these commands and the two event listeners; nothing else.
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  AppEntry, AppError, Boot, BrainStatus, ChatgptSignIn, DisplayEntry, HistoryEntry, Memory, KeyVerdict, Mics, NotesAnswer, OnboardingView, OverlayModel,
  PermissionRow, SettingsView, SpeechProgress, SpeechStatus, TaskInfo,
} from './types'

export const api = {
  boot: (locale: string) => invoke<Boot>('boot', { locale }),
  ask: (text: string, mode: string, appName?: string | null) =>
    invoke<number>('ask', { text, mode, appName: appName ?? null }),
  listApps: () => invoke<AppEntry[]>('list_apps'),
  listDisplays: () => invoke<DisplayEntry[]>('list_displays'),
  confirmAnswer: (confirmId: string, approved: boolean) => invoke<void>('confirm_answer', { confirmId, approved }),
  overlayModel: () => invoke<OverlayModel>('overlay_model'),
  stopTask: (id: number) => invoke<boolean>('stop_task', { id }),
  askCancel: () => invoke<void>('ask_cancel'),
  listTasks: () => invoke<TaskInfo[]>('list_tasks'),
  brainStatus: (retry: boolean) => invoke<BrainStatus>('brain_status', { retry }),
  keyStatus: () => invoke<Record<string, boolean>>('key_status'),
  keySet: (name: string, value: string) => invoke<void>('key_set', { name, value }),
  keyRemove: (name: string) => invoke<void>('key_remove', { name }),
  keyCheck: (name: string, value: string) => invoke<KeyVerdict>('key_check', { name, value }),
  openKeyPage: (provider: string) => invoke<void>('open_key_page', { provider }),
  hideWindow: () => invoke<void>('hide_window'),
  onTask: (f: (t: TaskInfo) => void): Promise<UnlistenFn> => listen<TaskInfo>('task-changed', (e) => f(e.payload)),
  settingsGet: () => invoke<SettingsView>('settings_get'),
  settingsSet: (patch: Record<string, unknown>) => invoke<SettingsView>('settings_set', { patch }),
  serverSet: (url: string, model: string, key: string) => invoke<SettingsView>('server_set', { url, model, key }),
  /** Settings records a new shortcut: true again every second until it is done. */
  shortcutRecording: (on: boolean) => invoke<void>('shortcut_recording', { on }),
  acceptConsent: () => invoke<SettingsView>('accept_consent'),
  setContext: (mode: string, appName: string | null) => invoke<void>('set_context', { mode, appName }),
  pttPress: () => invoke<void>('ptt_press'),
  pttRelease: () => invoke<void>('ptt_release'),
  speechStatus: () => invoke<SpeechStatus>('speech_status'),
  speechInstall: (model: string) => invoke<void>('speech_install', { model }),
  speechCancel: () => invoke<void>('speech_cancel'),
  speechRemove: (model: string) => invoke<void>('speech_remove', { model }),
  historyList: () => invoke<HistoryEntry[]>('history_list'),
  historyRemove: (uid: string) => invoke<void>('history_remove', { uid }),
  historyClear: () => invoke<void>('history_clear'),
  memoryList: () => invoke<Memory>('memory_list'),
  memoryClear: () => invoke<void>('memory_clear'),
  notes: (action: 'list' | 'add' | 'remove', appName?: string, note?: string) =>
    invoke<NotesAnswer>('notes', { action, appName: appName ?? null, note: note ?? null }),
  updateCheck: () => invoke<{ status: string; version?: string; error?: string }>('update_check'),
  micList: () => invoke<Mics>('mic_list'),
  micLevel: () => invoke<number>('mic_level'),
  micTestBegin: () => invoke<void>('mic_test_begin'),
  micTestEnd: (cancel: boolean) => invoke<string>('mic_test_end', { cancel }),
  openMicSettings: () => invoke<void>('open_mic_settings'),
  openLogs: () => invoke<void>('open_logs'),
  permissionsCheck: () => invoke<PermissionRow[]>('permissions_check'),
  providerModels: (provider: string) => invoke<string[]>('provider_models', { provider }),
  chatgptCheck: () => invoke<ChatgptSignIn>('chatgpt_check'),
  onboarding: (action: 'state' | 'next' | 'back' | 'later' | 'restart') => invoke<OnboardingView>('onboarding', { action }),
  onSpeech: (f: (p: SpeechProgress) => void): Promise<UnlistenFn> =>
    listen<SpeechProgress>('speech-progress', (e) => f(e.payload)),
  onOverlay: (f: (m: OverlayModel) => void): Promise<UnlistenFn> =>
    listen<OverlayModel>('overlay-model', (e) => f(e.payload)),
  /** The global talk key was pressed and could not start. */
  onTalkRefused: (f: (e: AppError) => void): Promise<UnlistenFn> => listen<AppError>('talk-refused', (e) => f(e.payload)),
  onBrain: (f: (s: BrainStatus) => void): Promise<UnlistenFn> =>
    listen<BrainStatus>('brain-status', (e) => f(e.payload)),
}

export type Api = typeof api

export function asAppError(e: unknown): AppError {
  if (e && typeof e === 'object' && 'code' in e) return e as AppError
  return { code: 'generic', detail: typeof e === 'string' ? e : null }
}
