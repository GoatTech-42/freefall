<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import type { Api } from '../api'
import { appLabel } from '../apps'
import { clock, filterEntries, groupEntries, thread } from '../history'
import { format, t } from '../i18n'
import type { HistoryEntry, SettingsTab, TaskInfo } from '../types'
import ConfirmRemove from './ConfirmRemove.vue'
import Icon from './Icon.vue'
import TaskResult from './TaskResult.vue'
import TitleBar from './TitleBar.vue'

// Tasks of past runs with what happened. Kept on this computer only.
const props = defineProps<{ api: Pick<Api, 'historyList' | 'historyClear' | 'historyRemove' | 'hideWindow'>; canRun: boolean; canAct: boolean; tasks?: (TaskInfo & { started_ms: number })[]; run?: number }>()
const emit = defineEmits<{ stop: [string]; back: []; again: [HistoryEntry]; act: [HistoryEntry]; settings: [SettingsTab]; cleared: []; forgotten: [string] }>()
const entries = ref<HistoryEntry[] | null>(null)
const query = ref('')
const selected = ref<string | null>(null)
const asking = ref(false)
const problem = ref('')
/** Why the open task could not be deleted: said next to its button. */
const stuck = ref('')
/** The stored tasks with what this run knows of them now, newest first. */
const all = computed(() => (entries.value ? thread(entries.value, props.tasks ?? [], props.run ?? 0).reverse() : []))
const groups = computed(() => groupEntries(filterEntries(all.value, query.value)))
/** The open task ended and took its Stop button along: its row keeps the keyboard. */
watch(
  () => all.value.find((e) => e.uid === selected.value)?.state,
  async (now, before) => {
    if (before !== 'running' || !now || now === 'running') return
    await nextTick()
    if (document.activeElement === document.body) document.querySelector<HTMLElement>('.hrow[aria-expanded="true"]')?.focus({ preventScroll: true })
  },
)
const dayText = (d: string) => (d === 'today' || d === 'yesterday' ? t('history.' + d) : d[0]!.toUpperCase() + d.slice(1))

async function load() {
  try {
    entries.value = await props.api.historyList()
  } catch (e) {
    entries.value = []
    problem.value = String(e)
  }
}
async function ask(on: boolean) {
  asking.value = on
  await nextTick()
  document.querySelector<HTMLElement>(on ? '[data-testid="history-keep"]' : '[data-testid="history-clear"]')?.focus()
}
async function clear() {
  asking.value = false
  try {
    await props.api.historyClear()
    selected.value = null
    query.value = ''
    emit('cleared')
  } catch (e) {
    problem.value = String(e)
  }
  await load()
  await nextTick()
  document.querySelector<HTMLElement>('[data-testid="back"]')?.focus()
}
async function forget(uid: string) {
  stuck.value = ''
  const rows = () => Array.from(document.querySelectorAll<HTMLElement>('.hrow'))
  const at = rows().findIndex((r) => r.dataset.uid === uid)
  try {
    await props.api.historyRemove(uid)
  } catch (e) {
    stuck.value = format('history.not_removed', { why: String(e) })
    return
  }
  selected.value = null
  emit('forgotten', uid)
  await load()
  await nextTick()
  // The row is gone: the one that took its place, or the one before it.
  ;(rows()[at] ?? rows()[at - 1] ?? document.querySelector<HTMLElement>('[data-testid="back"]'))?.focus()
}
onMounted(load)
</script>

<template>
  <TitleBar :api="api" back :title="t('history.title')" @back="emit('back')" />
  <div class="body" data-testid="history">
    <div class="col">
      <input v-if="all.length" v-model="query" type="search" class="in" :placeholder="t('history.search')" :aria-label="t('history.search')" />
      <p v-if="problem" class="err" role="alert">{{ problem }}</p>
      <section v-for="([day, list], g) in groups" :key="day" :class="g ? 'gap-t' : 'gap-tm'">
        <h2 class="sech">{{ dayText(day) }}</h2>
        <div class="panel hl">
          <div v-for="e in list" :key="e.uid" class="hr">
            <button type="button" class="hrow" :data-uid="e.uid" :aria-expanded="e.uid === selected" @click="stuck = ''; selected = e.uid === selected ? null : e.uid">
              <Icon :name="e.app ? 'app-window' : 'monitor'" :size="18" />
              <span class="t">{{ e.text || t('history.voice') }}</span>
              <span v-if="e.state !== 'done'" class="x" :class="e.state">{{ t('tasks.state.' + e.state) }}</span>
              <span class="tm">{{ clock(e.started_ms) }}</span>
            </button>
            <div v-if="e.uid === selected" class="hd" data-testid="history-detail">
              <TaskResult :entry="e" :can-run="canRun && e.state !== 'running'" :can-act="canAct" @stop="emit('stop', e.uid)" @again="emit('again', e)" @act="emit('act', e)" @settings="(s) => emit('settings', s)" />
              <p class="mute sm">{{ t('history.mode') }}: {{ t('mode.' + e.mode) }}<template v-if="e.app">, {{ t('history.app') }}: {{ appLabel(e.app) }}</template></p>
              <ConfirmRemove v-if="e.state !== 'running'" class="gap-tm" data-testid="history-remove" :label="t('history.remove')" :question="t('history.remove.ask')" @yes="forget(e.uid)" />
              <p v-if="stuck" class="err" role="alert">{{ stuck }}</p>
            </div>
          </div>
        </div>
      </section>
      <p class="sr" role="status">{{ all.length && !groups.length ? format('history.no_match', { q: query.trim() }) : '' }}</p>
      <div v-if="entries && !all.length" class="none"><p>{{ t('history.empty') }}</p></div>
      <div v-else-if="entries && !groups.length" class="none">
        <p class="wrap">{{ format('history.no_match', { q: query.trim() }) }}</p>
        <button type="button" class="btn" @click="query = ''">{{ t('history.clear_search') }}</button>
      </div>
    </div>
  </div>
  <footer v-if="all.length" class="foot">
    <div class="col">
      <template v-if="asking">
        <span class="sm grow">{{ format(all.length === 1 ? 'history.ask_clear.one' : 'history.ask_clear', { n: all.length }) }}</span>
        <button type="button" class="btn quiet" data-testid="history-keep" @click="ask(false)">{{ t('history.keep') }}</button>
        <button type="button" class="btn bad" data-testid="history-clear-yes" @click="clear">{{ t('history.clear') }}</button>
      </template>
      <button v-else type="button" class="btn quiet" data-testid="history-clear" @click="ask(true)"><Icon name="trash-2" :size="14" />{{ t('history.clear') }}</button>
    </div>
  </footer>
</template>
