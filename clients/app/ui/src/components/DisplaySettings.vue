<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import type { Api } from '../api'
import { t } from '../i18n'
import type { DisplayEntry } from '../types'
import SelectMenu from './SelectMenu.vue'

// Which display a task sees: a choice on a computer with more than one, and
// wherever one was chosen, or that choice could never be undone.
const props = defineProps<{ api: Pick<Api, 'listDisplays'>; display: string }>()
const emit = defineEmits<{ set: [string] }>()
const there = ref<DisplayEntry[] | null>(null)
const chosen = ref(!!props.display)
const gone = computed(() => !!props.display && !there.value?.some((d) => d.key === props.display))
const options = computed(() => [
  { id: '', label: t('display.main') },
  ...(there.value ?? []).filter((d) => !d.primary || d.key === props.display).map((d) => ({ id: d.key, label: d.name })),
  ...(gone.value ? [{ id: props.display, label: t(there.value ? 'display.gone' : 'display.chosen') }] : []),
])
onMounted(async () => {
  try {
    there.value = await props.api.listDisplays()
  } catch {
    // A system that asks for the screen by itself has no list.
  }
})
</script>

<template>
  <div v-if="chosen || (there && there.length > 1)" class="fld">
    <span class="lb">{{ t('display.title') }}</span>
    <SelectMenu data-testid="display" :name="t('display.title')" :options="options" :model-value="display" @update:model-value="(v) => emit('set', v)" />
    <p class="mute sm gap-ts">{{ t('display.hint') }}</p>
  </div>
</template>
