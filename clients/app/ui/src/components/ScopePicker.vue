<script setup lang="ts">
import { onMounted, ref, watch } from 'vue'
import type { Api } from '../api'
import { asAppError } from '../api'
import { t } from '../i18n'
import type { AppEntry } from '../types'

// Whole screen, or Private mode: one app, chosen from the running ones.
const props = defineProps<{ api: Pick<Api, 'listApps'>; scope: 'screen' | 'app'; app: string }>()
const emit = defineEmits<{ 'update:scope': ['screen' | 'app']; 'update:app': [string] }>()
const apps = ref<AppEntry[]>([])
const problem = ref('')

async function refresh() {
  problem.value = ''
  try {
    apps.value = await props.api.listApps()
    if (props.app && !apps.value.some((a) => a.name === props.app)) emit('update:app', '')
  } catch (e) {
    apps.value = []
    emit('update:app', '')
    problem.value = asAppError(e).detail ?? t('error.no_apps')
  }
}
watch(
  () => props.scope,
  (s) => s === 'app' && refresh(),
)
onMounted(() => props.scope === 'app' && refresh())
</script>

<template>
  <section>
    <h2 id="scope-label">{{ t('private.label') }}</h2>
    <div class="scope" role="radiogroup" aria-labelledby="scope-label">
      <label><input type="radio" name="scope" value="screen" :checked="scope === 'screen'" @change="emit('update:scope', 'screen')" /> {{ t('private.screen') }}</label>
      <label><input type="radio" name="scope" value="app" :checked="scope === 'app'" @change="emit('update:scope', 'app')" /> {{ t('private.app') }}</label>
    </div>
    <div v-if="scope === 'app'" class="picker">
      <select :value="app" :aria-label="t('private.pick')" @change="emit('update:app', ($event.target as HTMLSelectElement).value)">
        <option value="">{{ apps.length || problem ? t('private.pick') : t('private.none') }}</option>
        <option v-for="a in apps" :key="a.pid" :value="a.name">{{ a.name }}</option>
      </select>
      <button type="button" @click="refresh">{{ t('private.refresh') }}</button>
      <p class="muted">{{ t('private.hint') }}</p>
      <p v-if="problem" class="error"><small>{{ problem }}</small></p>
    </div>
  </section>
</template>
