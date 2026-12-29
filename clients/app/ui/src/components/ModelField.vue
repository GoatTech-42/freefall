<script setup lang="ts">
import { computed, nextTick, onMounted, ref, useTemplateRef } from 'vue'
import type { Api } from '../api'
import { format, t } from '../i18n'
import type { Provider } from '../types'
import SelectMenu from './SelectMenu.vue'

// Which model of the provider. One with its models on this computer has a
// list; a name can always be typed.
const props = defineProps<{ api: Pick<Api, 'providerModels'>; provider: Provider; model: string }>()
const emit = defineEmits<{ set: [string] }>()
const OTHER = ' other'
const listed = computed(() => props.provider.id === 'local' || props.provider.id === 'chatgpt')
const names = ref<string[]>([])
const asked = ref(!listed.value)
const typing = ref(false)
const field = useTemplateRef<HTMLInputElement>('field')

const other = computed(() => typing.value || (!!props.model && !names.value.includes(props.model)))
const options = computed(() => [
  { id: '', label: format('models.default', { name: props.provider.default_model }) },
  ...names.value.map((n) => ({ id: n, label: n })),
  { id: OTHER, label: t('models.other') },
])
async function pick(id: string) {
  typing.value = id === OTHER
  if (id !== OTHER) return emit('set', id)
  await nextTick()
  field.value?.focus()
}
function typed(e: Event) {
  emit('set', (e.target as HTMLInputElement).value.trim())
}
onMounted(async () => {
  if (!listed.value) return
  try {
    names.value = await props.api.providerModels(props.provider.id)
  } catch {
    names.value = []
  }
  asked.value = true
})
</script>

<template>
  <span class="lb">{{ t('models.model') }}</span>
  <SelectMenu v-if="names.length" data-testid="model-choice" :name="t('models.model')" :options="options" :model-value="other ? OTHER : model" @update:model-value="pick" />
  <template v-if="!names.length || other">
    <input
      id="model" ref="field" class="in" :class="{ 'gap-tm': names.length }" type="text" maxlength="100" spellcheck="false" :aria-label="t('models.other.name')"
      :value="model" :placeholder="provider.default_model" @change="typed"
    />
    <p class="mute sm gap-ts">{{ t(asked && !names.length && provider.id === 'local' ? 'models.none_here' : 'models.model.hint') }}</p>
  </template>
</template>
