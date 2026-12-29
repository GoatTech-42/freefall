<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { api as realApi, type Api } from '../api'
import { format, t } from '../i18n'
import { useOverlayModel } from './useModel'

// The confirm pill. Cancel denies, Now approves, Esc cancels. Running out of
// time is a denial (the session denies it too): the pill never approves itself.
const props = withDefaults(defineProps<{ api?: Api; tickMs?: number }>(), { api: () => realApi, tickMs: 250 })
const model = useOverlayModel(props.api)
const confirm = computed(() => model.value.confirm)
const left = ref(0)
let timer: ReturnType<typeof setInterval> | undefined
let deadline = 0

watch(
  () => confirm.value?.confirm_id,
  (id) => {
    clearInterval(timer)
    if (!id || !confirm.value) return
    deadline = Date.now() + confirm.value.countdown_s * 1000
    const tick = () => (left.value = Math.max(0, Math.ceil((deadline - Date.now()) / 1000)))
    tick()
    timer = setInterval(tick, props.tickMs)
  },
  { immediate: true },
)

const expired = computed(() => confirm.value !== null && left.value <= 0)
// The first-frame consent of a real run (who receives the screen) uses the same pill.
const isConsent = computed(() => confirm.value?.confirm_id === 'consent')

function answer(approved: boolean) {
  const c = confirm.value
  if (c && !expired.value) props.api.confirmAnswer(c.confirm_id, approved)
}
function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape') answer(false)
}
onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey)
  clearInterval(timer)
})
</script>

<template>
  <div v-if="confirm" class="pill" :class="{ long: confirm.summary.length > 24 }" role="alertdialog" aria-labelledby="pill-title" data-testid="pill">
    <div class="pill-ring" :class="{ expired }" aria-hidden="true">{{ left }}</div>
    <div class="pill-content">
      <h2 id="pill-title" class="sr-only">{{ isConsent ? t('pill.consent.title') : t('pill.title') }}</h2>
      <p class="summary">{{ confirm.summary }}</p>
      <p class="muted pill-sub">
        {{ expired ? t('pill.expired') : format('pill.countdown', { s: left }) }} <small>{{ t('pill.esc') }}</small>
      </p>
    </div>
    <div class="buttons">
      <button type="button" class="pill-cancel" data-action="cancel" @click="answer(false)">{{ t('pill.cancel') }}</button>
      <button type="button" class="pill-now" data-action="now" :disabled="expired" @click="answer(true)">{{ isConsent ? t('pill.accept') : t('pill.now') }}</button>
    </div>
  </div>
</template>
