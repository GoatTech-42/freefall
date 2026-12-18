import { onBeforeUnmount, onMounted, ref } from 'vue'
import { api as realApi, type Api } from '../api'
import { langFromLocale, setLang } from '../i18n'
import { emptyOverlay, type OverlayModel } from '../types'

/** The overlay model from the backend: the current snapshot, then every change. */
export function useOverlayModel(api: Api = realApi) {
  const model = ref<OverlayModel>({ ...emptyOverlay })
  let stop: (() => void) | undefined
  onMounted(async () => {
    const update = (m: OverlayModel) => {
      if (m.rev >= model.value.rev) model.value = m
    }
    stop = await api.onOverlay(update)
    const boot = await api.boot(navigator.language)
    setLang(boot.lang ?? langFromLocale(navigator.language))
    update(await api.overlayModel())
  })
  onBeforeUnmount(() => stop?.())
  return model
}
