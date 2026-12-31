<script setup lang="ts">
import { nextTick, ref, useTemplateRef } from 'vue'
import type { Api } from '../api'
import { format, langFromLocale, setLang, t } from '../i18n'
import type { SettingsTab, SettingsView } from '../types'
import Icon from './Icon.vue'
import ModelSettings from './ModelSettings.vue'
import DisplaySettings from './DisplaySettings.vue'
import HiddenApps from './HiddenApps.vue'
import MoreGroup from './MoreGroup.vue'
import MemoryPanel from './MemoryPanel.vue'
import NotesPanel from './NotesPanel.vue'
import SelectMenu from './SelectMenu.vue'
import ShareFacts from './ShareFacts.vue'
import ShortcutField from './ShortcutField.vue'
import SwitchRow from './SwitchRow.vue'
import TitleBar from './TitleBar.vue'
import VoiceSettings from './VoiceSettings.vue'

// One section at a time. Every control saves by itself; only a failure is said.
const props = defineProps<{ api: Api; view: SettingsView }>()
const tab = defineModel<SettingsTab>('tab', { required: true })
const emit = defineEmits<{ changed: [SettingsView]; back: []; history: []; setup: [] }>()

const TABS = [
  { id: 'model', icon: 'cpu' },
  { id: 'voice', icon: 'mic' },
  { id: 'control', icon: 'mouse-pointer-2' },
  { id: 'privacy', icon: 'shield-check' },
  { id: 'general', icon: 'sliders-horizontal' },
] as const
const LAYOUTS = ['one-box', 'conversation'] as const
const problem = ref('')
const said = ref('')
const askDrive = ref(false)
const update = ref('')
const strip = useTemplateRef<HTMLElement>('strip')

function changed(v: SettingsView) {
  problem.value = ''
  emit('changed', v)
}
const CODES = ['shortcut_reserved', 'shortcut_double', 'shortcut_unknown']
const failed = (why: string) => (problem.value = format('settings.failed', { why: CODES.includes(why) ? t('settings.why.' + why) : why }))
async function set(patch: Record<string, unknown>) {
  said.value = ''
  try {
    changed(await props.api.settingsSet(patch))
    if ('language' in patch) setLang((patch.language as 'en' | 'nl') || langFromLocale(navigator.language))
    said.value = t('settings.saved')
  } catch (e) {
    failed(String(e))
  }
}
/** A radio shows the press at once; after a failed save it shows the setting again. */
async function layout(l: string, e: Event) {
  const group = (e.target as HTMLElement).closest('[role="radiogroup"]')
  await set({ home_layout: l })
  await nextTick()
  group?.querySelectorAll('input').forEach((i) => (i.checked = i.value === props.view.settings.home_layout))
}
function show(id: SettingsTab) {
  askDrive.value = false
  problem.value = ''
  tab.value = id
}
function arrows(e: KeyboardEvent) {
  const at = TABS.findIndex((x) => x.id === tab.value)
  const to = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: TABS.length - 1 }[e.key]
  if (to === undefined) return
  e.preventDefault()
  show(TABS[(to + TABS.length) % TABS.length]!.id)
  void nextTick(() => strip.value?.querySelector<HTMLElement>('[aria-selected="true"]')?.focus())
}
function drive(on: boolean) {
  // Turning it on is asked twice; turning it off is one press.
  if (on) askDrive.value = !askDrive.value
  else void set({ drive_consent: false })
}
function allowDrive() {
  askDrive.value = false
  void set({ drive_consent: true })
}
async function openLogs() {
  try {
    await props.api.openLogs()
  } catch (e) {
    problem.value = format('general.logs.failed', { why: String(e) })
  }
}
async function checkUpdate() {
  update.value = t('update.checking')
  try {
    const r = await props.api.updateCheck()
    update.value = r.status === 'available' ? format('update.available', { v: r.version ?? '' }) : t(r.status === 'error' ? 'update.error' : 'update.up_to_date')
  } catch {
    update.value = t('update.error')
  }
}
</script>

<template>
  <TitleBar :api="api" back :title="t('nav.settings')" @back="emit('back')" />
  <nav ref="strip" class="tabs" role="tablist" :aria-label="t('nav.settings')" @keydown="arrows">
    <button
      v-for="x in TABS" :id="'tab-' + x.id" :key="x.id" type="button" role="tab" :data-tab="x.id" :aria-selected="tab === x.id" aria-controls="pane"
      :tabindex="tab === x.id ? 0 : -1" @click="show(x.id)"
    ><Icon :name="x.icon" :size="20" />{{ t('settings.' + x.id) }}</button>
  </nav>
  <div id="pane" :key="tab" class="body setb" data-testid="settings" role="tabpanel" :aria-labelledby="'tab-' + tab">
    <div class="col">
      <ModelSettings v-if="tab === 'model'" :api="api" :view="view" @changed="changed" @failed="failed" />
      <VoiceSettings v-else-if="tab === 'voice'" :api="api" :view="view" @set="set" @changed="changed" />

      <template v-else-if="tab === 'control'">
        <div class="grp panel" data-testid="drive">
          <SwitchRow data-testid="drive-switch" :on="view.settings.drive_consent" :label="t('drive.allow')" :hint="t('drive.explain')" @toggle="drive" />
          <div v-if="askDrive" class="opt ask2">
            <span class="grow">{{ t('drive.ask') }}</span>
            <button type="button" class="btn pri" data-testid="drive-allow" @click="allowDrive">{{ t('drive.yes') }}</button>
            <button type="button" class="btn" data-testid="drive-cancel" @click="askDrive = false">{{ t('drive.cancel') }}</button>
          </div>
        </div>
        <ul class="mute sm dots">
          <li>{{ t('drive.takeover') }}</li>
          <li>{{ t('drive.confirm') }}</li>
          <li>{{ t('drive.revoke') }}</li>
        </ul>
        <h2 class="grph">{{ t('settings.brain') }}</h2>
        <div class="grp panel">
          <SwitchRow data-testid="brain-auto" :on="view.settings.auto_start_brain" :label="t('brain.auto')" :hint="t('brain.auto.hint')" @toggle="(v) => set({ auto_start_brain: v })" />
        </div>
        <DisplaySettings :api="api" :display="view.settings.display" @set="(v) => set({ display: v })" />
        <!-- Wayland has no shortcuts for apps. -->
        <MoreGroup v-if="view.hotkey.state !== 'wayland'" :active="!!(view.settings.open_shortcut || view.settings.stop_shortcut)">
          <div class="grp panel">
            <ShortcutField
              data-testid="open-shortcut" :api="api" :label="t('shortcut.open')" :hint="t('shortcut.open.hint')" :combo="view.settings.open_shortcut" :failed="view.shortcut_errors.open"
              @set="(v) => set({ open_shortcut: v })"
            />
            <ShortcutField
              data-testid="stop-shortcut" :api="api" :label="t('shortcut.stop')" :hint="t('shortcut.stop.hint')" :combo="view.settings.stop_shortcut" :failed="view.shortcut_errors.stop"
              @set="(v) => set({ stop_shortcut: v })"
            />
          </div>
        </MoreGroup>
      </template>

      <template v-else-if="tab === 'privacy'">
        <h2 class="grph">{{ t('share.title') }}</h2>
        <ShareFacts :view="view" flat />
        <h2 class="grph">{{ t('memory.title') }}</h2>
        <SwitchRow data-testid="memory-switch" :on="view.settings.memory_on" :label="t('memory.on')" :hint="t('memory.hint')" @toggle="(v) => set({ memory_on: v })" />
        <MemoryPanel :api="api" />
        <h2 class="grph">{{ t('privacy.notes') }}</h2>
        <p class="mute sm">{{ t('privacy.notes.hint') }}</p>
        <NotesPanel :api="api" />
        <h2 class="grph">{{ t('history.title') }}</h2>
        <p class="mute sm">{{ t('privacy.history.hint') }}</p>
        <button type="button" class="btn gap-tm" data-testid="open-history" @click="emit('history')">{{ t('privacy.history') }}</button>
        <MoreGroup :active="!!view.settings.hidden_apps.length">
          <HiddenApps :api="api" :apps="view.settings.hidden_apps" @set="(v) => set({ hidden_apps: v })" />
        </MoreGroup>
      </template>

      <template v-else>
        <div class="fld">
          <span id="layout" class="lb">{{ t('layout.title') }}</span>
          <div class="grp panel" role="radiogroup" aria-labelledby="layout">
            <label v-for="l in LAYOUTS" :key="l" class="opt" :data-layout="l">
              <input class="sr" type="radio" name="layout" :value="l" :checked="view.settings.home_layout === l" @change="(e) => layout(l, e)" />
              <span class="grow">{{ t('layout.' + l) }}<small>{{ t(`layout.${l}.hint`) }}</small></span><span class="rd"></span>
            </label>
          </div>
        </div>
        <div class="fld">
          <span class="lb">{{ t('general.language') }}</span>
          <SelectMenu
            data-testid="ui-language" :name="t('general.language')" :model-value="view.settings.language"
            :options="[{ id: '', label: t('general.language.os') }, { id: 'en', label: 'English' }, { id: 'nl', label: 'Nederlands' }]" @update:model-value="(v) => set({ language: v })"
          />
        </div>
        <div class="fld">
          <span class="lb">{{ t('theme.title') }}</span>
          <SelectMenu
            data-testid="theme" :name="t('theme.title')" :model-value="view.settings.theme"
            :options="[{ id: '', label: t('theme.system') }, { id: 'light', label: t('theme.light') }, { id: 'dark', label: t('theme.dark') }]" @update:model-value="(v) => set({ theme: v })"
          />
        </div>
        <div class="grp panel">
          <SwitchRow data-testid="login" :on="view.settings.launch_at_login" :label="t('general.login')" @toggle="(v) => set({ launch_at_login: v })" />
          <SwitchRow data-testid="update-daily" :on="view.settings.update_daily" :label="t('general.update_daily')" @toggle="(v) => set({ update_daily: v })" />
        </div>
        <div class="fld rowf wraps">
          <button type="button" class="btn" data-testid="update-now" @click="checkUpdate">{{ t('general.update_now') }}</button>
          <span class="mute sm" role="status" data-testid="update-status">{{ update }}</span>
        </div>
        <div class="fld"><button type="button" class="btn" data-testid="setup-again" @click="emit('setup')">{{ t('general.onboarding') }}</button></div>
        <MoreGroup v-if="view.logs">
          <button type="button" class="btn" data-testid="open-logs" @click="openLogs">{{ t('general.logs') }}</button>
          <p class="mute sm gap-ts">{{ t('general.logs.hint') }}</p>
        </MoreGroup>
      </template>
    </div>
  </div>
  <p class="sr" role="status" data-testid="settings-said">{{ said }}</p>
  <footer v-if="problem" class="foot" data-testid="settings-problem"><div class="col"><p class="err" role="alert">{{ problem }}</p></div></footer>
</template>
