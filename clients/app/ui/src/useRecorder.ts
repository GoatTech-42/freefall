import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { Api } from './api'
import { comboFromEvent } from './shortcut'

/** How often the app hears that the recorder is still open; it waits three times as long. */
const RENEW_MS = 1000

/**
 * While `recording`, the next key combination is taken as a shortcut; Escape
 * cancels. The shortcuts in use are off meanwhile, or their keys would act and
 * never get here.
 */
export function useRecorder(api: Pick<Api, 'shortcutRecording'>, taken: (combo: string) => void) {
  const recording = ref(false)
  let told: Promise<void> = Promise.resolve()
  let timer: ReturnType<typeof setInterval> | undefined
  function tell(on: boolean) {
    // A recorder that could not say so still records.
    told = told.then(() => api.shortcutRecording(on)).catch(() => {})
  }
  watch(
    recording,
    (on) => {
      clearInterval(timer)
      if (on) timer = setInterval(() => tell(true), RENEW_MS)
      tell(on)
    },
    { flush: 'sync' },
  )
  async function onKey(e: KeyboardEvent) {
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
    // The shortcuts are back before one of them changes, so what the change says about them is true.
    await told
    taken(combo)
  }
  onMounted(() => window.addEventListener('keydown', onKey, true))
  onBeforeUnmount(() => {
    window.removeEventListener('keydown', onKey, true)
    recording.value = false
  })
  return recording
}
