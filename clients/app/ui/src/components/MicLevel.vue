<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'
import type { Api } from '../api'
import { t } from '../i18n'

// How loud the microphone is. It is open only while this is on screen: the
// backend closes it soon after the last question.
const props = defineProps<{ api: Pick<Api, 'micLevel'> }>()
const level = ref(0)
const problem = ref('')
let gone = false
let timer: ReturnType<typeof setTimeout> | undefined

async function read() {
  if (!document.hidden) {
    try {
      level.value = await props.api.micLevel()
      problem.value = ''
    } catch (e) {
      level.value = 0
      problem.value = String(e)
    }
  }
  // What does not open now is asked again, but not ten times a second.
  if (!gone) timer = setTimeout(read, problem.value ? 2000 : 100)
}
onMounted(read)
onBeforeUnmount(() => {
  gone = true
  clearTimeout(timer)
})
</script>

<template>
  <div class="lvl">
    <span class="gauge" role="meter" :aria-label="t('mic.level')" aria-valuemin="0" aria-valuemax="100" :aria-valuenow="Math.round(level * 100)"><i :style="{ transform: `scaleX(${level})` }"></i></span>
    <small v-if="problem">{{ t('error.mic') }}</small>
  </div>
</template>
