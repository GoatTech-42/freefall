<script setup lang="ts">
import { computed, ref } from 'vue'
import type { Api } from '../api'
import { t } from '../i18n'
import type { ChatgptSignIn, CodexModel, OllamaModel, SettingsView } from '../types'

// The bar's model chip: the ChatGPT plan (Codex CLI) or an Ollama model.
const props = defineProps<{
  api: Pick<Api, 'chatgptCheck' | 'ollamaModels' | 'codexModels' | 'settingsSet'>
  view: SettingsView | null
}>()
const emit = defineEmits<{ changed: [SettingsView]; open: [boolean] }>()
const open = ref(false)
const chatgpt = ref<ChatgptSignIn | null>(null)
const ollama = ref<OllamaModel[] | null>(null)
const ollamaError = ref<string | null>(null)
const codexError = ref(false)
let loadId = 0
const codex = ref<CodexModel[] | null>(null)

const label = computed(() => {
  const s = props.view?.settings
  if (!s) return '…'
  if (s.provider === 'chatgpt') return s.model ? `${t('model.chatgpt')} · ${s.model}` : t('model.chatgpt')
  if (s.provider === 'local') return s.model || t('model.ollama')
  return props.view?.providers.find((p) => p.id === s.provider)?.name ?? s.provider
})

async function toggle() {
  open.value = !open.value
  emit('open', open.value)
  const id = ++loadId
  if (!open.value) return
  chatgpt.value = null
  ollama.value = null
  codexError.value = false
  ollamaError.value = null
  codex.value = null
  const [c, o] = await Promise.allSettled([props.api.chatgptCheck(), props.api.ollamaModels()])
  if (id !== loadId) return
  chatgpt.value = c.status === 'fulfilled' ? c.value : 'unknown'
  // Codex's own list needs the sign-in; it takes a few seconds, so it fills in after.
  if (chatgpt.value === 'chatgpt') {
    props.api.codexModels().then(
      (list) => { if (id === loadId) codex.value = list },
      () => { if (id === loadId) codexError.value = true },
    )
  }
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
  props.view?.settings.provider === provider && props.view?.settings.model === model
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
      <template v-if="chatgpt === 'chatgpt'">
        <li v-if="codexError" class="error sub" role="alert">{{ t('model.codex.error') }}</li>
        <li v-else-if="codex === null" class="muted sub">{{ t('model.loading') }}</li>
        <li v-for="m in codex ?? []" :key="m.id" class="sub">
          <button
            type="button"
            role="option"
            :aria-selected="current('chatgpt', m.id)"
            :disabled="!m.vision"
            :data-codex-model="m.id"
            @click="pick('chatgpt', m.id)"
          >
            <strong>{{ m.name }}</strong>
            <small>{{ !m.vision ? t('model.no_vision') : m.default ? t('model.codex.default') : m.id }}</small>
          </button>
        </li>
      </template>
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
