import { onBeforeUnmount, onMounted, ref } from 'vue'
import { comboFromEvent } from './shortcut'

/** While `recording`, the next key combination is taken as a shortcut; Escape cancels. */
export function useRecorder(taken: (combo: string) => void) {
  const recording = ref(false)
  function onKey(e: KeyboardEvent) {
    if (!recording.value) return
    e.preventDefault()
    e.stopPropagation()
    if (e.key === 'Escape') {
      recording.value = false
      return
    }
    const combo = comboFromEvent(e)
    if (!combo) return
    recording.value = false
    taken(combo)
  }
  onMounted(() => window.addEventListener('keydown', onKey, true))
  onBeforeUnmount(() => window.removeEventListener('keydown', onKey, true))
  return recording
}
