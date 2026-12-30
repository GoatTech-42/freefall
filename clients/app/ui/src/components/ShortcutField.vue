<script setup lang="ts">
import { nextTick, useTemplateRef } from 'vue'
import type { Api } from '../api'
import { t } from '../i18n'
import { displayCombo } from '../shortcut'
import { useRecorder } from '../useRecorder'
import Kbd from './Kbd.vue'

// One extra shortcut: off until one is set. The backend checks it.
const props = defineProps<{ api: Pick<Api, 'shortcutRecording'>; label: string; hint: string; combo: string; failed?: string }>()
const emit = defineEmits<{ set: [string] }>()
const button = useTemplateRef<HTMLButtonElement>('button')
const recording = useRecorder(props.api, (c) => emit('set', c))
async function off() {
  emit('set', '')
  // The pressed button goes with the shortcut.
  await nextTick()
  button.value?.focus()
}
</script>

<template>
  <div class="opt short" role="group" :aria-label="label">
    <span class="grow">{{ label }}<small>{{ hint }}</small></span>
    <span class="keyset" :class="{ on: combo }">
      <Kbd v-if="combo" :keys="displayCombo(combo)" />
      <button ref="button" type="button" class="btn" data-act="record" :aria-pressed="recording" @click="recording = !recording" @blur="recording = false">{{ t(recording ? 'voice.recording' : combo ? 'shortcut.change' : 'shortcut.set') }}</button>
      <button v-if="combo" type="button" class="btn quiet" data-act="off" @click="off">{{ t('shortcut.off') }}</button>
    </span>
    <p v-if="combo && failed" class="err" role="alert">{{ t('shortcut.failed') }}</p>
  </div>
</template>
