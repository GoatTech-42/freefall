import { onBeforeUnmount, onMounted, ref } from 'vue'
import { api as realApi, type Api } from '../api'
import { langFromLocale, setLang } from '../i18n'
import { patient } from '../patient'
import { emptyOverlay, type OverlayModel } from '../types'

/** The overlay model from the backend: the current snapshot, then every change. */
export function useOverlayModel(api: Api = realApi) {
  const model = ref<OverlayModel>({ ...emptyOverlay })
  let stop: (() => void) | undefined
  let gone = false
  onMounted(async () => {
    // Each part on its own: without the language the pill still has to show its question.
    setLang(langFromLocale(navigator.language))
    const off = await patient(() => api.onOverlay((m) => (model.value = m)), () => gone)
    if (gone) return off?.()
    stop = off
    const boot = await patient(() => api.boot(navigator.language), () => gone)
    if (boot?.lang) setLang(boot.lang)
    const now = await patient(() => api.overlayModel(), () => gone)
    // A change that came in the meantime is newer than this answer.
    if (now && now.rev >= model.value.rev) model.value = now
  })
  onBeforeUnmount(() => {
    gone = true
    stop?.()
  })
  return model
}
