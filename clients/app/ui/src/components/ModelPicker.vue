<script setup lang="ts">
import { computed, ref } from 'vue'
import type { Api } from '../api'
import { t } from '../i18n'
import type { ChatgptSignIn, OllamaModel, SettingsView } from '../types'

// The bar's model chip: the ChatGPT plan (Codex CLI) or an Ollama model.
const props = defineProps<{
  api: Pick<Api, 'chatgptCheck' | 'ollamaModels' | 'settingsSet'>
  view: SettingsView | null
}>()
const emit = defineEmits<{ changed: [SettingsView]; open: [boolean] }>()
const open = ref(false)
const chatgpt = ref<ChatgptSignIn | null>(null)
const ollama = ref<OllamaModel[] | null>(null)
const ollamaError = ref<string | null>(null)

const label = computed(() => {
  const s = props.view?.settings
  if (!s) return '…'
  if (s.provider === 'chatgpt') return t('model.chatgpt')
  if (s.provider === 'local') return s.model || t('model.ollama')
  return props.view?.providers.find((p) => p.id === s.provider)?.name ?? s.provider
})

async function toggle() {
  open.value = !open.value
  emit('open', open.value)
  if (!open.value) return
  ollamaError.value = null
  const [c, o] = await Promise.allSettled([props.api.chatgptCheck(), props.api.ollamaModels()])
  chatgpt.value = c.status === 'fulfilled' ? c.value : 'unknown'
  if (o.status === 'fulfilled') ollama.value = o.value
  else {
    ollama.value = []
    ollamaError.value = typeof o.reason === 'string' ? o.reason : t('model.ollama_off')
  }
}

async function pick(provider: string, model: string) {
  emit('changed', await props.api.settingsSet({ provider, model }))
  open.value = false
  emit('open', false)
}

const current = (provider: string, model: string) =>
  props.view?.settings.provider === provider && (provider !== 'local' || props.view?.settings.model === model)
</script>

<template>
  <div class="model-picker">
    <button type="button" class="chip" data-testid="model-chip" :aria-expanded="open" @click="toggle">
      <span class="chip-k">{{ t('model.label') }}</span> {{ label }} <span aria-hidden="true">▾</span>
    </button>
    <ul v-if="open" class="model-menu" role="listbox">
      <li>
        <button
          type="button"
          role="option"
          :aria-selected="current('chatgpt', '')"
          :disabled="chatgpt !== 'chatgpt'"
          data-model="chatgpt"
          @click="pick('chatgpt', '')"
        >
          <strong>{{ t('model.chatgpt') }}</strong>
          <small>{{ chatgpt === null ? t('model.loading') : chatgpt === 'chatgpt' ? t('model.chatgpt.ready') : t('model.chatgpt.signin') }}</small>
        </button>
      </li>
      <li v-if="ollama === null" class="muted">{{ t('model.loading') }}</li>
      <li v-else-if="ollamaError" class="muted">{{ ollamaError }}</li>
      <li v-for="m in ollama ?? []" :key="m.name">
        <button
          type="button"
          role="option"
          :aria-selected="current('local', m.name)"
          :disabled="!m.vision"
          :data-model="m.name"
          @click="pick('local', m.name)"
        >
          <strong>{{ m.name }}</strong>
          <small>{{ m.vision ? t('model.ollama') : t('model.no_vision') }}</small>
        </button>
      </li>
    </ul>
  </div>
</template>
