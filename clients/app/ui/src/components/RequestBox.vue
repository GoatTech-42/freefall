<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import type { Api } from '../api'
import { asAppError } from '../api'
import { format, lang, t } from '../i18n'
import type { ModeName, SettingsView } from '../types'
import Icon from './Icon.vue'
import Kbd from './Kbd.vue'
import ModeMenu from './ModeMenu.vue'
import ScopeMenu from './ScopeMenu.vue'

// The one box: type or hold to talk, what Freefall may do, what it can see.
// Hold to talk: the microphone opens on press and closes on release (the
// backend does both); the global shortcut does the same where the OS allows it.
const props = defineProps<{
  api: Pick<Api, 'pttPress' | 'pttRelease' | 'listApps'>
  view: SettingsView
  modes: ModeName[]
  gated: ModeName[]
  scripted: boolean
  /** The microphone in the middle of the box (One box). */
  big?: boolean
  /** The talk key is held somewhere else. */
  listening?: boolean
  pending?: boolean
  /** The user's own draft waits while other words are in the box. */
  aside?: boolean
  error?: { key: string; detail: string | null } | null
}>()
const text = defineModel<string>('text', { required: true })
const mode = defineModel<ModeName>('mode', { required: true })
const app = defineModel<string>('app', { required: true })
const emit = defineEmits<{ submit: [string]; error: [string, string | null]; locked: []; restore: []; voice: [] }>()

const LIMIT = 4000
const field = ref<HTMLTextAreaElement>()
const scope = ref<InstanceType<typeof ScopeMenu>>()
const held = ref(false)
let opening: Promise<void> | null = null

/** Nothing can turn speech into text yet: the microphone leads to where that is set up. */
const mute = computed(() => props.view.speech.state === 'off')
const empty = computed(() => !text.value)
const live = computed(() => held.value || !!props.listening)
const global = computed(() => props.view.hotkey.state === 'global' && !!props.view.talk_display)
const hint = computed(() => {
  const h = props.view.hotkey
  if (h.state === 'wayland') return t('talk.wayland')
  return h.state === 'failed' ? t('talk.failed') : ''
})

/** Background mode acts inside one app: it must be chosen before anything starts. */
function needsApp(): boolean {
  if (mode.value !== 'background' || app.value || props.scripted) return false
  scope.value?.show()
  return true
}
function send() {
  const v = text.value.trim()
  if (!v || props.pending || needsApp()) return
  emit('submit', v)
}
function enter(e: KeyboardEvent) {
  // Shift+Enter is a new line; Enter that ends an input method's word is not a request.
  if (e.shiftKey || e.isComposing) return
  e.preventDefault()
  send()
}
async function down(e?: Event) {
  if (mute.value) return emit('voice')
  if (held.value || (e instanceof PointerEvent && e.button !== 0) || needsApp()) return
  held.value = true
  opening = props.api.pttPress()
  try {
    await opening
  } catch (err) {
    held.value = false
    const x = asAppError(err)
    emit('error', 'error.' + x.code, x.detail)
  }
}
async function up() {
  if (!held.value) return
  held.value = false
  // A quick tap: close only what has opened.
  if (await opening?.then(() => true, () => false)) await props.api.pttRelease()
}
onBeforeUnmount(up)
defineExpose({ focus: () => field.value?.focus(), chooseApp: () => scope.value?.show() })
</script>

<template>
  <form class="panel comp" :class="{ big }" data-testid="ask" @submit.prevent="send">
    <div class="pad">
      <textarea ref="field" v-model="text" class="ask" :maxlength="LIMIT" :aria-label="t('ask.label')" @keydown.enter="enter"></textarea>
      <p v-if="empty" class="ph" aria-hidden="true">
        <template v-if="live && !big">{{ t('talk.listening') }}</template>
        <template v-else-if="global && !mute">{{ t('ask.or_hold') }} <Kbd :keys="view.talk_display" /> {{ t('ask.and_talk') }}</template>
        <template v-else>{{ t('ask.type') }}</template>
      </p>
      <template v-if="big && empty">
        <button
          type="button" class="bigmic" :class="{ live, mute }" data-testid="talk" :aria-label="t(mute ? 'talk.set_up' : 'talk.hold')"
          @pointerdown.prevent="down" @pointerup="up" @pointerleave="up" @pointercancel="up" @blur="up"
          @keydown.space.prevent="down" @keyup.space.prevent="up" @keydown.enter.prevent="down" @keyup.enter.prevent="up"
        ><Icon name="mic" :size="28" /></button>
        <p class="micsay" aria-live="polite">{{ t(mute ? 'talk.set_up' : live ? 'talk.listening' : 'talk.hold') }}</p>
      </template>
    </div>
    <p v-if="text.length >= LIMIT" class="err askerr" role="status">{{ format('ask.limit', { n: LIMIT.toLocaleString(lang) }) }}</p>
    <p v-if="aside" class="mute sm askerr">{{ t('ask.aside') }} <button type="button" class="link" data-testid="restore" @click="emit('restore')">{{ t('ask.restore') }}</button></p>
    <p v-if="error" class="err askerr" role="alert">{{ t(error.key) }}{{ error.detail ? ' ' + error.detail : '' }}</p>
    <div class="comprow">
      <ModeMenu v-model="mode" :modes="modes" :gated="gated" :scripted="scripted" @locked="emit('locked')" />
      <ScopeMenu ref="scope" v-model="app" :api="api" :mode="scripted && mode === 'background' ? 'dry-run' : mode" />
      <span class="grow"></span>
      <button
        v-if="!big || !empty" type="button" class="ib mic" :class="{ live }" data-testid="talk" :aria-label="t(mute ? 'talk.set_up' : 'talk.hold')" :title="t(mute ? 'talk.set_up' : 'talk.hold')"
        @pointerdown.prevent="down" @pointerup="up" @pointerleave="up" @pointercancel="up" @blur="up"
        @keydown.space.prevent="down" @keyup.space.prevent="up" @keydown.enter.prevent="down" @keyup.enter.prevent="up"
      ><Icon name="mic" :size="18" /></button>
      <button type="submit" class="send" data-testid="send" :disabled="!text.trim() || pending" :aria-label="t('ask.send')" :title="t('ask.send')"><Icon name="arrow-up" :size="18" /></button>
    </div>
  </form>
  <p v-if="hint" class="mute sm talk-hint" data-testid="talk-hint">{{ hint }}</p>
</template>
