<script setup lang="ts">
import { ref } from 'vue'
import type { Api } from '../api'
import { appLabel } from '../apps'
import { format, t } from '../i18n'
import AppList from './AppList.vue'
import DropMenu from './DropMenu.vue'
import Icon from './Icon.vue'

// Apps the user never shows the model, next to the password managers.
const props = defineProps<{ api: Pick<Api, 'listApps'>; apps: string[] }>()
const emit = defineEmits<{ set: [string[]] }>()
const drop = ref<InstanceType<typeof DropMenu>>()
const box = ref<HTMLElement>()
function add(name: string) {
  if (!props.apps.includes(name)) emit('set', [...props.apps, name])
}
function remove(name: string) {
  emit('set', props.apps.filter((a) => a !== name))
  // The row goes away with its button.
  box.value?.querySelector<HTMLElement>('[data-testid="hidden-add"]')?.focus()
}
</script>

<template>
  <div ref="box">
    <h2 class="grph">{{ t('privacy.hidden') }}</h2>
    <p class="mute sm">{{ t('privacy.hidden.hint') }}</p>
    <ul v-if="apps.length" class="grp panel gap-tm" data-testid="hidden-apps">
      <li v-for="a in apps" :key="a" class="opt" :data-hidden="a">
        <span class="grow">{{ appLabel(a) }}</span>
        <button type="button" class="btn" :aria-label="format('privacy.hidden.remove', { app: appLabel(a) })" @click="remove(a)">{{ t('stt.remove') }}</button>
      </li>
    </ul>
    <div class="gap-tm">
      <DropMenu ref="drop" look="select" data-testid="hidden-add" role="dialog" menu-class="scopemenu" :name="t('privacy.hidden')" :value="t('privacy.hidden.add')">
        <template #icon><Icon name="app-window" /></template>
        <template #default="{ done }"><AppList :api="api" @loaded="drop?.place()" @pick="(a) => { done(); add(a) }" /></template>
      </DropMenu>
    </div>
  </div>
</template>
