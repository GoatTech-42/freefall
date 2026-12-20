// The only place the webview talks to Rust. The capability file allows
// exactly these commands and the two event listeners; nothing else.
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  AppEntry, AppError, Boot, CodexModel, BrainStatus, ChatgptSignIn, HistoryEntry, NotesAnswer, OnboardingView, OverlayModel,
  OllamaModel, PermissionRow, SettingsView, SpeechProgress, SpeechStatus, TaskInfo,
} from './types'

export const api = {
  boot: (locale: string) => invoke<Boot>('boot', { locale }),
  ask: (text: string, mode: string, appName?: string | null, previous?: number) =>
    invoke<number>('ask', { text, mode, appName: appName ?? null, previous }),
  listApps: () => invoke<AppEntry[]>('list_apps'),
  confirmAnswer: (confirmId: string, approved: boolean) => invoke<void>('confirm_answer', { confirmId, approved }),
  overlayModel: () => invoke<OverlayModel>('overlay_model'),
  stopTask: (id: number) => invoke<boolean>('stop_task', { id }),
  listTasks: () => invoke<TaskInfo[]>('list_tasks'),
  brainStatus: (retry: boolean) => invoke<BrainStatus>('brain_status', { retry }),
  keyStatus: () => invoke<Record<string, boolean>>('key_status'),
  keySet: (name: string, value: string) => invoke<void>('key_set', { name, value }),
  keyRemove: (name: string) => invoke<void>('key_remove', { name }),
  onTask: (f: (t: TaskInfo) => void): Promise<UnlistenFn> => listen<TaskInfo>('task-changed', (e) => f(e.payload)),
  settingsGet: () => invoke<SettingsView>('settings_get'),
  settingsSet: (patch: Record<string, unknown>) => invoke<SettingsView>('settings_set', { patch }),
  acceptConsent: () => invoke<SettingsView>('accept_consent'),
  setContext: (mode: string, appName: string | null) => invoke<void>('set_context', { mode, appName }),
  pttPress: (previous?: number, live = false) => invoke<void>('ptt_press', { previous, live }),
  pttRelease: () => invoke<void>('ptt_release'),
  speechStatus: () => invoke<SpeechStatus>('speech_status'),
  speechInstall: (model: string) => invoke<void>('speech_install', { model }),
  speechCancel: () => invoke<void>('speech_cancel'),
  speechRemove: (model: string) => invoke<void>('speech_remove', { model }),
  historyList: () => invoke<HistoryEntry[]>('history_list'),
  historyClear: () => invoke<void>('history_clear'),
  notes: (action: 'list' | 'add' | 'remove', appName?: string, note?: string) =>
    invoke<NotesAnswer>('notes', { action, appName: appName ?? null, note: note ?? null }),
  updateCheck: () => invoke<{ status: string; version?: string; error?: string }>('update_check'),
  permissionsCheck: () => invoke<PermissionRow[]>('permissions_check'),
  chatgptCheck: () => invoke<ChatgptSignIn>('chatgpt_check'),
  onboarding: (action: 'state' | 'next' | 'back' | 'skip' | 'restart') => invoke<OnboardingView>('onboarding', { action }),
  onSpeech: (f: (p: SpeechProgress) => void): Promise<UnlistenFn> =>
    listen<SpeechProgress>('speech-progress', (e) => f(e.payload)),
  onOverlay: (f: (m: OverlayModel) => void): Promise<UnlistenFn> =>
    listen<OverlayModel>('overlay-model', (e) => f(e.payload)),
  onOverlayWindowError: (f: (failed: boolean) => void): Promise<UnlistenFn> =>
    listen<boolean>('overlay-window-error', (e) => f(e.payload)),
  onBrain: (f: (s: BrainStatus) => void): Promise<UnlistenFn> =>
    listen<BrainStatus>('brain-status', (e) => f(e.payload)),
  ollamaModels: () => invoke<OllamaModel[]>('ollama_models'),
  codexModels: () => invoke<CodexModel[]>('codex_models'),
  fitPopover: (height: number) => invoke<void>('fit_popover', { height }),
  hidePopover: () => invoke<void>('hide_popover'),
  listMics: () => invoke<string[]>('list_mics'),
  micLevel: () => invoke<number | null>('mic_level'),
  onSummon: (f: () => void): Promise<UnlistenFn> => listen('summon', () => f()),
}

export type Api = typeof api

export function asAppError(e: unknown): AppError {
  if (e && typeof e === 'object' && 'code' in e) return e as AppError
  return { code: 'generic', detail: typeof e === 'string' ? e : null }
}
