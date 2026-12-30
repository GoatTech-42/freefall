<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { api as realApi, asAppError, type Api } from './api'
import HistoryView from './components/HistoryView.vue'
import HomeView from './components/HomeView.vue'
import OnboardingView from './components/OnboardingView.vue'
import SettingsPage from './components/SettingsView.vue'
import TitleBar from './components/TitleBar.vue'
import { thread } from './history'
import { format, langFromLocale, setLang, t } from './i18n'
import { patient } from './patient'
import type { AppError, BrainStatus, HistoryEntry, ModeName, OverlayModel, SettingsTab, SettingsView, TaskInfo } from './types'

// The API is injectable so the tests run without Tauri.
const props = withDefaults(defineProps<{ api?: Api }>(), { api: () => realApi })

type Page = 'home' | 'history' | 'settings'
type LiveTask = TaskInfo & { started_ms: number }
const page = ref<Page>('home')
/** Where the back button of History goes: Settings links to it too. */
const before = ref<Page>('home')
const tab = ref<SettingsTab>('model')
const onboarding = ref(false)
const loaded = ref(false)

const modes = ref<ModeName[]>(['dry-run', 'background', 'guide', 'drive'])
const run = ref(0)
const brain = ref<BrainStatus>({ state: 'checking' })
const view = ref<SettingsView | null>(null)
const stored = ref<HistoryEntry[]>([])
const live = ref<LiveTask[]>([])
const overlay = ref<OverlayModel | null>(null)

// The request being written. It survives a look at Settings or a refusal.
const text = ref('')
const mode = ref<ModeName>('dry-run')
const app = ref('')
/** What the user wrote before a suggestion or a plan to run took the box, first draft first; each comes back after a request. */
const aside = ref<string[]>([])
let filled = ''
let dropped = false
/** Drive was picked while it was off: allowing it in Settings completes the choice. */
let wantsDrive = false
const retrying = ref<'' | 'busy' | 'failed'>('')
/** A newer version the daily check found. */
const newer = ref('')
const pending = ref<{ text: string; mode: ModeName; app: string | null } | null>(null)
const error = ref<{ key: string; detail: string | null } | null>(null)

const home = ref<InstanceType<typeof HomeView>>()
const unlisten: Array<() => void> = []
let gone = false

const scripted = computed(() => view.value?.providers.find((p) => p.id === view.value?.settings.provider)?.vendor === 'fake')
// Drive is always listed, and usable only while the user allows it.
const gated = computed<ModeName[]>(() => (view.value?.settings.drive_consent ? [] : ['drive']))
const gate = computed<'key' | 'brain' | 'consent' | null>(() => {
  const v = view.value
  if (!v) return null
  if (!v.model_ready) return 'key'
  if (brain.value.state === 'disconnected' || retrying.value === 'busy') return 'brain'
  return v.consent_covered ? null : 'consent'
})
const uid = (t: TaskInfo) => `${run.value}-${t.id}`
const tasks = computed(() => thread(stored.value, live.value, run.value))
const latest = computed(() => {
  const newest = live.value[live.value.length - 1]
  if (newest) return uid(newest)
  return view.value?.settings.home_layout === 'conversation' ? (stored.value[0]?.uid ?? null) : null
})

function upsert(task: TaskInfo) {
  const i = live.value.findIndex((x) => x.id === task.id)
  const ended = i >= 0 && live.value[i]!.state === 'running' && task.state !== 'running'
  if (i >= 0) live.value[i] = { ...task, started_ms: live.value[i]!.started_ms }
  else live.value.push({ ...task, started_ms: Date.now() })
  // The Stop button that had the focus is gone.
  if (ended) void nextTick(focused)
}
function applyView(v: SettingsView) {
  view.value = v
  const solved = { 'error.no_key': v.model_ready, 'error.consent': v.consent_covered }[error.value?.key ?? '']
  if (solved) error.value = null
  if (v.settings.language) setLang(v.settings.language)
  if (wantsDrive && v.settings.drive_consent) {
    wantsDrive = false
    mode.value = 'drive'
  }
  const acts = mode.value === 'background' || mode.value === 'drive'
  if ((mode.value === 'drive' && !v.settings.drive_consent) || (scripted.value && acts)) mode.value = 'dry-run'
}
async function loadSettings(tries = 1) {
  const v = await patient(() => props.api.settingsGet(), () => gone, tries)
  if (v) applyView(v)
}

async function refused(e: AppError) {
  if (e.code === 'cancelled') return
  error.value = { key: 'error.' + e.code, detail: e.detail }
  // A missing key or consent has its own panel; the settings say which one.
  if (e.code === 'no_key' || e.code === 'consent') await loadSettings()
  if (e.code === 'pick_app') {
    await nextTick()
    home.value?.chooseApp()
  }
}
async function ask(words: string, m: ModeName, inApp: string | null, draft = false) {
  if (pending.value) return
  error.value = null
  dropped = false
  pending.value = { text: words, mode: m, app: inApp }
  // Run again and its row are gone.
  void nextTick(focused)
  try {
    const id = await props.api.ask(words, m, inApp)
    if (draft && text.value.trim() === words) {
      text.value = aside.value.shift() ?? ''
      filled = ''
    }
    // The first event may still be on its way.
    if (!live.value.some((x) => x.id === id)) upsert({ id, text: words, mode: m, app: inApp, state: 'running', lines: [], error: null })
    if (dropped) void props.api.stopTask(id)
  } catch (e) {
    await refused(asAppError(e))
  } finally {
    pending.value = null
  }
}
/** Put words in the box to send; what the user was writing comes back afterwards. */
function fill(words: string) {
  if (text.value.trim() && text.value !== filled) aside.value.push(text.value)
  text.value = filled = words
}
/** The user's own words again, in place of the ones put in the box. */
function restore() {
  const back = aside.value.shift() ?? ''
  // Words changed since they were put there are the user's too.
  if (text.value.trim() && text.value !== filled) aside.value.push(text.value)
  text.value = back
  filled = ''
  void nextTick(() => home.value?.focus())
}
/** Stop, before the task has started. */
function drop() {
  dropped = true
  void props.api.askCancel()
}
function again(e: HistoryEntry) {
  page.value = 'home'
  void ask(e.text, e.mode as ModeName, e.app)
}
/** A plan that looked right, now for real. Background needs one app to work in. */
async function act(e: HistoryEntry) {
  // From History the app chosen on Home is out of sight: it is asked for, never assumed.
  const inApp = e.app || (page.value === 'home' ? app.value : '')
  page.value = 'home'
  mode.value = 'background'
  if (inApp) {
    app.value = inApp
    void ask(e.text, 'background', inApp)
    return
  }
  fill(e.text)
  await nextTick()
  home.value?.chooseApp()
}
function stop(id: string) {
  const task = live.value.find((x) => uid(x) === id)
  if (task) void props.api.stopTask(task.id)
}
async function retry() {
  retrying.value = 'busy'
  try {
    brain.value = await props.api.brainStatus(true)
  } catch (e) {
    brain.value = { state: 'disconnected', detail: asAppError(e).detail ?? String(e) }
  }
  retrying.value = brain.value.state === 'disconnected' ? 'failed' : ''
}
function locked() {
  wantsDrive = true
  settings('control')
}
function settings(to: SettingsTab) {
  tab.value = to
  page.value = 'settings'
}
function open(p: 'history' | 'settings') {
  before.value = page.value
  if (p === 'settings') settings('model')
  else page.value = p
}
function leave() {
  wantsDrive = false
  page.value = 'home'
}
async function loadHistory() {
  try {
    stored.value = await props.api.historyList()
  } catch {
    stored.value = []
  }
}
async function cleared() {
  live.value = live.value.filter((x) => x.state === 'running')
  await loadHistory()
}
/** One task of History is gone; this run's own copy of it goes too. */
async function forgotten(uid: string) {
  live.value = live.value.filter((x) => `${run.value}-${x.id}` !== uid)
  await loadHistory()
}
const DAY = 24 * 3600_000
/** The daily check, when it is on: at the start and while the app stays open. */
async function daily() {
  if (!view.value?.settings.update_daily || Date.now() - Number(localStorage.getItem('update-checked') ?? 0) < DAY) return
  try {
    const r = await props.api.updateCheck()
    if (r.status === 'error') return
    localStorage.setItem('update-checked', String(Date.now()))
    newer.value = r.status === 'available' ? (r.version ?? '') : ''
  } catch {
    // Offline: the next hour tries again.
  }
}
let hourly = 0
async function setup() {
  try {
    await props.api.onboarding('restart')
    onboarding.value = true
  } catch (e) {
    error.value = { key: 'error.generic', detail: String(e) }
  }
}
function setupDone(sample: boolean) {
  onboarding.value = false
  page.value = 'home'
  void loadSettings()
  if (sample) void ask(t(navigator.userAgent.includes('Windows') ? 'try.write.windows' : 'try.write'), 'dry-run', null)
}

// The talk key uses the mode and app chosen here.
watch([mode, app], () => void props.api.setContext(mode.value, app.value || null))
watch([text, mode, app], () => (error.value = null))
/** The window was opened to ask for something: be ready to type. */
function focused() {
  if (document.activeElement !== document.body) return
  if (home.value) home.value.focus()
  else document.querySelector<HTMLElement>('[data-testid="back"]')?.focus({ preventScroll: true })
}
// Tab that comes round again also gives the window focus; the next button is its place, not the box.
let tabbed = 0
const onTab = (e: KeyboardEvent) => void (e.key === 'Tab' && (tabbed = Date.now()))
const opened = () => void (Date.now() - tabbed > 300 && focused())
watch([page, onboarding, gate, loaded], () => void nextTick(focused))

async function hear(...subscriptions: Promise<() => void>[]) {
  for (const s of subscriptions) {
    try {
      const off = await s
      if (gone) off()
      else unlisten.push(off)
    } catch {
      // A listener can race the start of the window; the state below still loads.
    }
  }
}
onMounted(async () => {
  addEventListener('focus', opened)
  addEventListener('keydown', onTab)
  await hear(
    props.api.onTask(upsert),
    props.api.onBrain((s) => {
      brain.value = s
      void loadSettings()
    }),
    props.api.onOverlay((m) => (overlay.value = m)),
    props.api.onTalkRefused((e) => {
      if (onboarding.value) return
      page.value = 'home'
      void refused(e)
    }),
  )
  // The webview's language is the display language of the system.
  const boot = await patient(() => props.api.boot(navigator.language), () => gone)
  if (boot) {
    setLang(boot.lang ?? langFromLocale(navigator.language))
    modes.value = boot.modes
    brain.value = boot.brain
    run.value = boot.run
  }
  try {
    for (const x of await props.api.listTasks()) if (!live.value.some((l) => l.id === x.id)) upsert(x)
  } catch {
    // None to show.
  }
  await loadHistory()
  await loadSettings(6)
  onboarding.value = !!view.value && !view.value.settings.onboarded
  loaded.value = true
  await nextTick()
  if (view.value?.settings_lost) error.value = { key: 'error.settings_lost', detail: null }
  void daily()
  hourly = window.setInterval(daily, 3600_000)
})
onBeforeUnmount(() => {
  gone = true
  clearInterval(hourly)
  removeEventListener('focus', opened)
  removeEventListener('keydown', onTab)
  unlisten.forEach((f) => f())
})
</script>

<template>
  <OnboardingView v-if="onboarding && view" :api="props.api" :view="view" @settings="applyView" @finished="setupDone" />
  <main v-else class="win">
    <template v-if="!loaded || !view">
      <TitleBar :api="props.api" @go="open" />
      <div v-if="loaded" class="body"><p class="err" role="alert">{{ t('error.settings') }}</p></div>
    </template>
    <HistoryView
      v-else-if="page === 'history'" :api="props.api" :can-run="!gate" :can-act="!scripted" :tasks="live" :run="run" @stop="stop" @back="page = before" @again="again" @act="act"
      @settings="settings" @cleared="cleared" @forgotten="forgotten"
    />
    <SettingsPage
      v-else-if="page === 'settings'" v-model:tab="tab" :api="props.api" :view="view" @changed="applyView" @back="leave"
      @history="open('history')" @setup="setup"
    />
    <template v-else>
      <TitleBar :api="props.api" :note="newer && format('update.available', { v: newer })" @go="open" />
      <HomeView
        ref="home" v-model:text="text" v-model:mode="mode" v-model:app="app" :api="props.api" :view="view" :brain="brain" :modes="modes"
        :gated="gated" :gate="gate" :tasks="tasks" :latest="latest" :pending="pending" :live="overlay" :error="error" :aside="aside.length > 0" :retrying="retrying"
        @ask="(v) => ask(v, mode, app || null, true)" @stop="stop" @drop="drop" @fill="fill" @restore="restore" @locked="locked" @again="again" @act="act" @error="(key, detail) => refused({ code: key.replace('error.', '') as AppError['code'], detail })"
        @settings="settings" @accepted="applyView" @saved="loadSettings()" @retry="retry" @history="open('history')"
      />
    </template>
  </main>
</template>
