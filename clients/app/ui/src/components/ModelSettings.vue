<script setup lang="ts">
import { computed, nextTick, onMounted, ref } from 'vue'
import type { Api } from '../api'
import { format, t } from '../i18n'
import type { SettingsView } from '../types'
import { useProvider } from '../useProvider'
import Icon from './Icon.vue'
import ConfirmRemove from './ConfirmRemove.vue'
import KeyField from './KeyField.vue'
import ModelField from './ModelField.vue'
import ModelNotes from './ModelNotes.vue'
import ProviderMenu from './ProviderMenu.vue'
import ServerForm from './ServerForm.vue'

// Settings, Model: who plans the steps, its key, and which of its models.
const props = defineProps<{
  api: Pick<Api, 'settingsSet' | 'settingsGet' | 'chatgptCheck' | 'keyStatus' | 'keySet' | 'keyCheck' | 'keyRemove' | 'openKeyPage' | 'providerModels' | 'serverSet'>
  view: SettingsView
}>()
const emit = defineEmits<{ changed: [SettingsView]; failed: [string] }>()
const { id, provider, waiting, checking, signIn, pick, recheck } = useProvider(props.api, () => props.view, (v) => emit('changed', v))
const saved = computed(() => props.view.key_state === 'saved')
const SERVER_KEY = 'OPENAI_COMPATIBLE_API_KEY'
/** Keys of other providers: the brain gets them too, so they can be seen and removed. */
const stored = ref<string[]>([])
const others = computed(() => stored.value.filter((k) => k !== provider.value?.key_account && !(k === SERVER_KEY && id.value === 'server')))
const keyName = (k: string) => props.view.providers.find((p) => (k === SERVER_KEY ? p.id === 'server' : p.key_account === k))?.name ?? 'AI Gateway'
async function loadKeys() {
  try {
    const keys = await props.api.keyStatus()
    stored.value = Object.keys(keys).filter((k) => keys[k])
  } catch {
    // The field above says when the store cannot be read.
    stored.value = []
  }
}

/** What fails is said in the strip under the tabs, whichever control it was. */
async function attempt(f: () => Promise<unknown>) {
  try {
    await f()
  } catch (e) {
    emit('failed', String(e))
  }
}
const choose = (p: string) => {
  return attempt(() => pick(p))
}
async function serverSaved(v: SettingsView) {
  emit('changed', v)
  await loadKeys()
}
async function keySaved() {
  await attempt(async () => emit('changed', await props.api.settingsGet()))
  await loadKeys()
}
const remove = (account: string) =>
  attempt(async () => {
    await props.api.keyRemove(account)
    emit('changed', await props.api.settingsGet())
    await loadKeys()
    await nextTick()
    // The removed row is gone: the key field, or the provider above it, is the next place.
    ;(document.getElementById('key') ?? document.querySelector<HTMLElement>('[data-testid="provider"]'))?.focus()
  })
const setModel = (model: string) => attempt(async () => emit('changed', await props.api.settingsSet({ model })))
onMounted(() => {
  void loadKeys()
  if (id.value === 'chatgpt') void recheck()
})
</script>

<template>
  <div class="fld">
    <span class="lb">{{ t('models.provider') }}</span>
    <ProviderMenu :providers="view.providers" :model-value="id" @update:model-value="choose" />
  </div>
  <div class="fld">
    <template v-if="provider?.key_account">
      <template v-if="saved">
        <span class="lb">{{ format('key.label', { name: provider.name }) }}</span>
        <div class="saved" data-testid="key-saved">
          <Icon name="lock" /><span>{{ t('key.saved') }}</span>
          <ConfirmRemove data-testid="key-remove" :label="t('key.remove')" :question="t('key.remove.ask')" @yes="remove(provider.key_account)" />
        </div>
      </template>
      <template v-else>
        <p v-if="view.key_state === 'environment' || view.key_state === 'unreadable'" class="mute sm" data-testid="key-note">{{ t('key.' + view.key_state) }}</p>
        <KeyField :api="api" :provider="provider" :saved="false" :button="t('key.save')" @saved="keySaved" />
      </template>
    </template>
    <ServerForm v-else-if="id === 'server'" :api="api" :view="view" @changed="serverSaved" @removed="remove(SERVER_KEY)" />
    <ModelNotes v-else :id="id" :sign-in="signIn" :checking="checking" @recheck="attempt(recheck)" />
  </div>
  <div v-if="provider && !waiting && provider.vendor !== 'fake' && id !== 'server'" class="fld">
    <ModelField :key="provider.id" :api="api" :provider="provider" :model="view.settings.model" @set="setModel" />
  </div>
  <div v-if="others.length" class="fld" data-testid="other-keys">
    <h2 class="grph">{{ t('key.others') }}</h2>
    <p class="mute sm">{{ t('key.others.hint') }}</p>
    <ul class="grp panel gap-tm">
      <li v-for="k in others" :key="k" class="opt" :data-key="k">
        <span class="grow">{{ keyName(k) }}</span>
        <ConfirmRemove :label="t('key.remove')" :name="format('key.remove_named', { name: keyName(k) })" :question="t('key.remove.ask')" @yes="remove(k)" />
      </li>
    </ul>
  </div>
</template>
