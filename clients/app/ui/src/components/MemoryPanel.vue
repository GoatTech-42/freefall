<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { t } from '../i18n'
import type { Api } from '../api'
import type { Memory } from '../types'

const props = defineProps<{ api: Api }>()
const memory = ref<Memory>({ tasks: [], preferences: [] })
const load = async () => {
  memory.value = await props.api.memoryList()
}
async function clear() {
  await props.api.memoryClear()
  await load()
}
onMounted(load)
</script>

<template>
  <ul v-if="memory.preferences.length || memory.tasks.length" class="mute sm" data-testid="memory-list">
    <li v-for="(item, i) in [...memory.preferences, ...memory.tasks]" :key="i">{{ item.text }}</li>
  </ul>
  <p v-else class="mute sm">{{ t('memory.empty') }}</p>
  <button v-if="memory.preferences.length || memory.tasks.length" type="button" class="btn quiet" data-testid="memory-clear" @click="clear">{{ t('memory.clear') }}</button>
</template>
