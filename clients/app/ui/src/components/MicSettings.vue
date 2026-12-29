<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { asAppError, type Api } from '../api'
import { format, t } from '../i18n'
import { failure } from '../outcome'
import type { Mics } from '../types'
import MicLevel from './MicLevel.vue'
import SelectMenu from './SelectMenu.vue'

// Settings, Voice: which microphone, how loud it is, and what is heard from it.
const props = defineProps<{ api: Pick<Api, 'micList' | 'micLevel' | 'micTestBegin' | 'micTestEnd' | 'openMicSettings'>; chosen: string }>()
const emit = defineEmits<{ choose: [string] }>()
/** A test that is forgotten ends by itself. */
const LONGEST = 10_000
const mics = ref<Mics>({ names: [], refused: false })
const state = ref<'idle' | 'opening' | 'listening' | 'checking'>('idle')
const said = ref('')
const wrong = ref('')
let gone = false
let timer: ReturnType<typeof setTimeout> | undefined

const options = computed(() => [
  { id: '', label: t('mic.default') },
  ...mics.value.names.map((n) => ({ id: n, label: n })),
  ...(props.chosen && !mics.value.names.includes(props.chosen) ? [{ id: props.chosen, label: props.chosen, hint: t('mic.gone'), disabled: true }] : []),
])
const line = computed(() => (state.value === 'listening' ? t('mic.test.listening') : state.value === 'checking' ? t('mic.test.checking') : said.value || t('mic.test.hint')))

function explain(e: unknown) {
  const x = asAppError(e)
  if (x.code !== 'generic') return t('error.' + x.code)
  const kind = failure(x.detail ?? null).kind
  if (kind === 'declined') return t('mic.test.declined')
  return format('mic.test.failed', { why: kind === 'other' ? (x.detail ?? '') : t(`result.failed.${kind}`) })
}
async function begin() {
  said.value = ''
  wrong.value = ''
  state.value = 'opening'
  try {
    await props.api.micTestBegin()
    if (gone) return void props.api.micTestEnd(true)
    state.value = 'listening'
    timer = setTimeout(end, LONGEST)
  } catch (e) {
    wrong.value = explain(e)
    state.value = 'idle'
    void load()
  }
}
async function end() {
  clearTimeout(timer)
  if (state.value !== 'listening') return
  state.value = 'checking'
  try {
    const text = await props.api.micTestEnd(false)
    if (text) said.value = format('mic.test.heard', { text })
    else wrong.value = t('mic.test.nothing')
  } catch (e) {
    wrong.value = explain(e)
  }
  state.value = 'idle'
}
async function load() {
  try {
    mics.value = await props.api.micList()
  } catch {
    mics.value = { names: [], refused: false }
  }
}
async function openSettings() {
  try {
    await props.api.openMicSettings()
  } catch {
    wrong.value = t('mic.open_failed')
  }
}
onMounted(() => {
  void load()
  // Back from Windows Settings, or a headset was plugged in.
  addEventListener('focus', load)
})
onBeforeUnmount(() => {
  gone = true
  clearTimeout(timer)
  removeEventListener('focus', load)
  if (state.value !== 'idle') void props.api.micTestEnd(true)
})
</script>

<template>
  <div class="fld" data-testid="mic">
    <span class="lb">{{ t('mic.title') }}</span>
    <SelectMenu v-if="mics.names.length" data-testid="mic-choice" :name="t('mic.title')" :options="options" :model-value="chosen" @update:model-value="(v) => emit('choose', v)">
      <MicLevel :api="api" />
    </SelectMenu>
    <div v-if="mics.refused" class="rowf wraps gap-tm" data-testid="mic-refused">
      <p class="err grow" role="alert">{{ t('mic.refused') }}</p>
      <button type="button" class="btn" data-testid="mic-settings" @click="openSettings">{{ t('mic.open_settings') }}</button>
    </div>
    <div class="rowf gap-tm mictest">
      <button type="button" class="btn" data-testid="mic-test" :disabled="state === 'opening' || state === 'checking'" @click="state === 'idle' ? begin() : end()">
        <span class="either"><span :class="{ off: state !== 'idle' && state !== 'opening' }">{{ t('mic.test') }}</span><span :class="{ off: state === 'idle' || state === 'opening' }">{{ t('mic.test.stop') }}</span></span>
      </button>
      <MicLevel v-if="state === 'listening'" :api="api" />
    </div>
    <p v-if="wrong" class="err" role="alert" data-testid="mic-wrong">{{ wrong }}</p>
    <p v-else class="mute sm gap-ts" role="status" data-testid="mic-said">{{ line }}</p>
  </div>
</template>
