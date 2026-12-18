<script setup lang="ts">
import { computed, ref } from 'vue'
import type { Api } from '../api'
import { t } from '../i18n'
import type { SettingsView } from '../types'

// The bar's Voice chip: which microphone records, and which speech-to-text
// model turns it into text. Both are settings; the brain restarts for the latter.
const props = defineProps<{
  api: Pick<Api, 'listMics' | 'speechStatus' | 'settingsSet'>
  view: SettingsView | null
}>()
const emit = defineEmits<{ changed: [SettingsView] }>()
const open = ref(false)
const mics = ref<string[] | null>(null)
const downloaded = ref<string[]>([])

const WHISPER_LOCAL = 'whisper-local'

function sttName(stt: string): string {
  if (stt === WHISPER_LOCAL) return t('voice.stt.whisper_local')
  if (stt === '') return t('voice.stt.default')
  return stt
}

const summary = computed(() => {
  const s = props.view?.settings
  if (!s) return '…'
  return `${sttName(s.stt)} · ${s.mic_device || t('voice.mic.default')}`
})

async function toggle() {
  open.value = !open.value
  if (!open.value) return
  const [m, sp] = await Promise.allSettled([props.api.listMics(), props.api.speechStatus()])
  mics.value = m.status === 'fulfilled' ? m.value : []
  downloaded.value = sp.status === 'fulfilled' ? sp.value.models.filter(([, ok]) => ok).map(([name]) => name) : []
}

async function set(patch: Record<string, unknown>) {
  emit('changed', await props.api.settingsSet(patch))
}
</script>

<template>
  <div class="voice-picker">
    <button type="button" class="chip" data-testid="voice-chip" :aria-expanded="open" @click="toggle">
      <span class="chip-k">{{ t('voice.label') }}</span> {{ summary }} <span aria-hidden="true">▾</span>
    </button>
    <div v-if="open" class="model-menu voice-menu">
      <h3>{{ t('voice.mic.title') }}</h3>
      <ul role="listbox">
        <li>
          <button type="button" role="option" data-mic="" :aria-selected="!view?.settings.mic_device" @click="set({ mic_device: '' })">
            <strong>{{ t('voice.mic.default') }}</strong><small>{{ t('voice.mic.default_hint') }}</small>
          </button>
        </li>
        <li v-if="mics === null" class="muted">{{ t('model.loading') }}</li>
        <li v-else-if="mics.length === 0" class="muted">{{ t('voice.mic.none') }}</li>
        <li v-for="m in mics ?? []" :key="m">
          <button type="button" role="option" :data-mic="m" :aria-selected="view?.settings.mic_device === m" @click="set({ mic_device: m })">
            <strong>{{ m }}</strong>
          </button>
        </li>
      </ul>
      <h3>{{ t('voice.stt.title') }}</h3>
      <ul role="listbox">
        <li v-for="stt in [WHISPER_LOCAL, ...downloaded, '']" :key="stt">
          <button type="button" role="option" :data-stt="stt" :aria-selected="view?.settings.stt === stt" @click="set({ stt })">
            <strong>{{ sttName(stt) }}</strong>
            <small v-if="stt === WHISPER_LOCAL">{{ t('voice.stt.whisper_local_hint') }}</small>
            <small v-else-if="stt === ''">{{ t('voice.stt.default_hint') }}</small>
            <small v-else>{{ t('voice.stt.on_device') }}</small>
          </button>
        </li>
      </ul>
    </div>
  </div>
</template>
