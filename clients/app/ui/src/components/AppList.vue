<script setup lang="ts">
import { computed, nextTick, onMounted, ref } from 'vue'
import type { Api } from '../api'
import { asAppError } from '../api'
import { appChoices, filterApps, type AppChoice } from '../apps'
import { format, t } from '../i18n'
import Icon from './Icon.vue'
import MenuItem from './MenuItem.vue'

// The open apps in a menu, read each time it opens, with a search field.
const props = defineProps<{ api: Pick<Api, 'listApps'>; chosen?: string }>()
const emit = defineEmits<{ pick: [string]; loaded: [AppChoice[]] }>()
const apps = ref<AppChoice[] | null>(null)
const problem = ref('')
const query = ref('')
const found = computed(() => filterApps(apps.value ?? [], query.value))
onMounted(async () => {
  let list: AppChoice[] = []
  try {
    list = appChoices(await props.api.listApps())
  } catch (e) {
    problem.value = asAppError(e).detail ?? t('error.no_apps')
  }
  apps.value = list
  await nextTick()
  emit('loaded', problem.value ? [] : list)
})
</script>

<template>
  <div class="afind">
    <Icon name="search" :size="14" />
    <input v-model="query" type="search" class="in" autocomplete="off" :placeholder="t('scope.find')" :aria-label="t('scope.find')" />
  </div>
  <div class="applist" role="group" data-list :aria-label="t('scope.open_apps')">
    <MenuItem v-for="a in found" :key="a.name" :data-app="a.name" :checked="a.name === chosen" @click="emit('pick', a.name)">{{ a.label }}</MenuItem>
    <p v-if="problem" role="alert">{{ problem }}</p>
    <p v-else-if="!apps">{{ t('scope.loading') }}</p>
    <p v-else-if="!apps.length">{{ t('scope.none') }}</p>
    <p v-else-if="!found.length">{{ format('scope.no_match', { q: query.trim() }) }}</p>
  </div>
</template>
