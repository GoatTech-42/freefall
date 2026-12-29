<script setup lang="ts">
import { computed, ref } from 'vue'
import type { Api } from '../api'
import { appLabel, type AppChoice } from '../apps'
import { format, t } from '../i18n'
import type { ModeName } from '../types'
import AppList from './AppList.vue'
import DropMenu from './DropMenu.vue'
import Icon from './Icon.vue'
import MenuItem from './MenuItem.vue'

// What Freefall can see: the whole screen, or the windows of one app. Background always works in one app.
const props = defineProps<{ api: Pick<Api, 'listApps'>; mode: ModeName; modelValue: string }>()
const emit = defineEmits<{ 'update:modelValue': [string] }>()
const drop = ref<InstanceType<typeof DropMenu>>()
const one = computed(() => props.mode === 'background')
const label = computed(() =>
  props.modelValue ? format('scope.only', { app: appLabel(props.modelValue) }) : one.value ? t('scope.pick') : t('scope.screen'),
)

function loaded(apps: AppChoice[]) {
  // The chosen app was closed: do not keep a choice that is not there.
  if (props.modelValue && !apps.some((a) => a.name === props.modelValue)) emit('update:modelValue', '')
  drop.value?.place()
}
defineExpose({ show: () => drop.value?.show() })
</script>

<template>
  <DropMenu ref="drop" class="scope" data-testid="scope" role="dialog" menu-class="scopemenu" :name="t('scope.label')" :value="label">
    <template #icon><Icon :name="modelValue || one ? 'app-window' : 'monitor'" /></template>
    <template #default="{ done }">
      <MenuItem v-if="!one" data-scope="screen" :checked="!modelValue" @click="done(); emit('update:modelValue', '')">
        <template #icon><Icon name="monitor" /></template>{{ t('scope.screen') }}
      </MenuItem>
      <p class="mhead" data-testid="scope-head">{{ t(one ? 'scope.background' : 'scope.app') }}</p>
      <AppList :api="api" :chosen="modelValue" @loaded="loaded" @pick="(a) => { done(); emit('update:modelValue', a) }" />
    </template>
  </DropMenu>
</template>
