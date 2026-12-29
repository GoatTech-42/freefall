<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import type { Api } from '../api'
import { t } from '../i18n'
import type { SettingsView } from '../types'
import ConfirmRemove from './ConfirmRemove.vue'
import Icon from './Icon.vue'

// The user's own server: nothing changes until address and model are given
// together. A typed key lives here only until then; a saved one is not read back.
const props = defineProps<{ api: Pick<Api, 'serverSet'>; view: SettingsView }>()
const emit = defineEmits<{ changed: [SettingsView]; removed: [] }>()
const CODES = ['bad_address', 'open_address', 'bad_model', 'bad_key']
const used = computed(() => props.view.settings.provider === 'server')
const url = ref(props.view.settings.server_url)
const model = ref(used.value ? props.view.settings.model : '')
const key = ref('')
const busy = ref(false)
const problem = ref('')
/** The saved key belongs to the saved address only. */
const moved = computed(() => url.value.trim().replace(/\/+$/, '') !== props.view.settings.server_url)
const saved = computed(() => props.view.server_key && !moved.value)
const code = ref('')
watch([url, model, key], () => { problem.value = ''; code.value = '' })

async function use() {
  if (busy.value) return
  busy.value = true
  problem.value = ''
  try {
    const v = await props.api.serverSet(url.value.trim(), model.value.trim(), key.value.trim())
    emit('changed', v)
    url.value = v.settings.server_url
    model.value = v.settings.model
    key.value = ''
  } catch (e) {
    const why = String(e)
    code.value = CODES.find((c) => why.startsWith(c)) ?? 'other'
    problem.value = code.value === 'other' ? why : t('server.' + code.value)
    await nextTick()
    document.getElementById(code.value === 'bad_model' ? 'server-model' : code.value === 'bad_key' ? 'server-key' : 'server-url')?.focus()
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <form data-testid="server" novalidate @submit.prevent="use">
    <p class="mute sm">{{ t('provider.server.about') }}</p>
    <label class="lb gap-t" for="server-url">{{ t('server.url') }}</label>
    <input id="server-url" v-model="url" class="in" type="text" inputmode="url" maxlength="200" autocomplete="off" spellcheck="false" placeholder="https://ai.example.com/v1" :aria-invalid="code.endsWith('address')" aria-describedby="server-problem" />
    <p class="mute sm gap-ts">{{ t('server.url.hint') }}</p>
    <label class="lb gap-t" for="server-model">{{ t('models.model') }}</label>
    <input id="server-model" v-model="model" class="in" type="text" maxlength="100" autocomplete="off" spellcheck="false" :aria-invalid="code === 'bad_model'" aria-describedby="server-problem" />
    <p class="mute sm gap-ts">{{ t('server.model.hint') }}</p>
    <label class="lb gap-t" for="server-key">{{ t('server.key') }}</label>
    <input id="server-key" v-model="key" class="in" type="password" autocomplete="off" spellcheck="false" :placeholder="t(saved ? 'key.replace' : 'key.paste')" :aria-invalid="code === 'bad_key'" aria-describedby="server-problem" />
    <div v-if="saved" class="saved gap-tm" data-testid="server-key-saved">
      <Icon name="lock" /><span>{{ t('key.saved') }}</span>
      <ConfirmRemove :label="t('key.remove')" :question="t('key.remove.ask')" @yes="emit('removed')" />
    </div>
    <p v-else-if="view.server_key" class="mute sm gap-ts">{{ t('server.key.clears') }}</p>
    <p id="server-problem" class="err" role="alert" :hidden="!problem">{{ problem }}</p>
    <button type="submit" class="btn pri gap-tm" data-testid="server-use" :disabled="busy">{{ t(used ? 'server.save' : 'server.use') }}</button>
  </form>
</template>
