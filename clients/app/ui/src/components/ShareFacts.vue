<script setup lang="ts">
import { computed } from 'vue'
import { format, t } from '../i18n'
import type { SettingsView } from '../types'
import BrandMark from './BrandMark.vue'

// What is sent and to whom: the same four facts in setup, before a request and in Settings.
const props = defineProps<{ view: SettingsView; flat?: boolean }>()
const request = computed(() => {
  const x = props.view.speech
  if (x.state === 'service') return format('share.request.voice', { name: x.name })
  return t(x.state === 'here' ? 'share.request.text' : x.state === 'off' ? 'share.request.typed' : 'share.request.any')
})
const who = computed(() => props.view.recipients.join(', '))
</script>

<template>
  <dl class="facts panel" :class="{ flat }" data-testid="share">
    <div><dt>{{ t('share.screen') }}</dt><dd>{{ t('share.screen.text') }}</dd></div>
    <div><dt>{{ t('share.request') }}</dt><dd>{{ request }}</dd></div>
    <div v-if="view.settings.memory_on"><dt>{{ t('share.memory') }}</dt><dd>{{ t('share.memory.text') }}</dd></div>
    <div>
      <dt>{{ t('share.to') }}</dt>
      <dd data-testid="share-who"><template v-if="view.own_brain">{{ t('share.own_brain') }}</template><span v-else-if="who" class="ic"><BrandMark :id="view.settings.provider" />{{ who }}</span><template v-else>{{ t('share.nobody') }}</template></dd>
    </div>
    <div><dt>{{ t('share.stop') }}</dt><dd>{{ t('share.stop.text') }}</dd></div>
  </dl>
</template>
