<script setup lang="ts">
import { computed } from 'vue'
import { appLabel } from '../apps'
import { clock } from '../history'
import { format, t } from '../i18n'
import { failure, readLines } from '../outcome'
import type { HistoryEntry, OverlayModel, SettingsTab } from '../types'
import Icon from './Icon.vue'
import TechDetails from './TechDetails.vue'

// One task: what happened in a sentence, what to do next, the details behind a button.
const props = defineProps<{
  entry: HistoryEntry
  /** What the running task says right now. */
  live?: OverlayModel | null
  title?: boolean
  /** An older task in the conversation: only what happened. */
  brief?: boolean
  /** Asked for, and waiting for the brain to start. */
  starting?: boolean
  canRun?: boolean
  /** The model can act, so a plan can be done for real. */
  canAct?: boolean
}>()
const emit = defineEmits<{ stop: []; again: []; act: []; settings: [SettingsTab] }>()
const o = computed(() => readLines(props.entry.lines))
/** A typing request kept only as its length: there is nothing to run again. */
const redacted = computed(() => props.entry.text.includes('[typed '))
const running = computed(() => props.starting || props.entry.state === 'running')
const wrong = computed(() => failure(props.entry.error))
/** Ended, but a step on the way did not work. */
const partly = computed(() => props.entry.state === 'done' && o.value.steps.some((s) => !s.ok))
const count = (key: string, n: number) => format(key + (n === 1 ? '.one' : ''), { n })

const status = computed(() => {
  const e = props.entry
  if (props.starting) return t('result.starting')
  if (e.state === 'running') return t(props.live?.state === 'listening' ? 'result.listening' : 'result.working')
  if (e.state === 'stopped') return t('result.stopped')
  if (e.state === 'failed')
    return wrong.value.kind === 'no_window' ? format('result.no_window', { app: appLabel(wrong.value.app) }) : t('result.failed.' + wrong.value.kind)
  const n = o.value.steps.length
  const bad = o.value.steps.filter((s) => !s.ok).length
  if (e.mode === 'dry-run') return n ? count('result.planned', n) : t('result.planned.none')
  if (e.mode === 'guide') return t('result.guided')
  return bad ? format('result.done.some', { ok: n - bad, n }) : n ? count('result.done', n) : t('result.done.none')
})
const text = computed(() => {
  const e = props.entry
  if (props.starting) return t('result.starting.text')
  if (e.state === 'running') return props.live?.say || t('result.live.' + (props.live?.state === 'listening' ? 'listening' : e.mode))
  if (e.state === 'failed') {
    const k = wrong.value.kind
    return k === 'no_window' ? format('result.no_window.text', { app: appLabel(wrong.value.app) }) : k === 'other' ? (e.error ?? '').replace(/^provider error: /, '') : t(`result.failed.${k}.text`)
  }
  // The client adds this last line itself, in English.
  const gone = failure(o.value.say).kind
  return gone === 'closed' || gone === 'hidden' ? t('result.failed.' + gone) : o.value.say || e.note || ''
})
const meta = computed(() => {
  const e = props.entry
  const where = e.app ? format('result.in_app', { mode: t('mode.' + e.mode), app: appLabel(e.app) }) : t('mode.' + e.mode)
  return `${where}, ${clock(e.started_ms)}`
})
</script>

<template>
  <div :data-state="starting ? 'starting' : entry.state" data-testid="result">
    <div v-if="title" class="top">
      <h2 class="grow wrap">{{ entry.text || t('history.voice') }}</h2>
      <button v-if="running" type="button" class="btn" data-testid="stop" @click="emit('stop')"><Icon name="square" :size="14" />{{ t('tasks.stop') }}</button>
    </div>
    <div class="runline">
      <p class="st" :class="running ? 'running' : partly ? 'partly' : entry.state" role="status">
        <span v-if="running" class="pulse"></span><Icon v-else-if="entry.state === 'failed' || partly" name="circle-alert" /><Icon v-else-if="entry.state === 'done'" name="check" />{{ status }}
      </p>
      <button v-if="!title && running" type="button" class="btn" data-testid="stop" @click="emit('stop')"><Icon name="square" :size="14" />{{ t('tasks.stop') }}</button>
    </div>
    <p v-if="text" class="gap-ts wrap" data-testid="result-text">{{ text }}</p>
    <p v-if="running && !starting" class="mute sm gap-tm">{{ t('result.esc') }}</p>
    <p v-if="brief" class="mute sm gap-ts">{{ meta }}</p>
    <template v-else-if="!running">
      <div v-if="canRun || wrong.kind === 'key' || wrong.kind === 'speech'" class="acts">
        <button v-if="wrong.kind === 'key'" type="button" class="btn" data-testid="fix-key" @click="emit('settings', 'model')">{{ t('result.fix_key') }}</button>
        <button v-if="wrong.kind === 'speech'" type="button" class="btn" data-testid="fix-speech" @click="emit('settings', 'voice')">{{ t('result.fix_speech') }}</button>
        <button v-if="canRun && canAct && entry.text && !redacted && entry.state === 'done' && entry.mode === 'dry-run'" type="button" class="btn" data-testid="act" @click="emit('act')">{{ t('result.act') }}</button>
        <button v-if="canRun && entry.text && !redacted" type="button" class="btn" data-testid="again" @click="emit('again')"><Icon name="rotate-ccw" :size="14" />{{ t('history.again') }}</button>
      </div>
      <TechDetails :entry="entry" />
    </template>
  </div>
</template>
