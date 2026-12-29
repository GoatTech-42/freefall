<script setup lang="ts">
import { ref } from 'vue'
import { t } from '../i18n'
import Icon from './Icon.vue'

// The rare settings of a section, closed until asked for. One that is in use is never hidden.
const props = defineProps<{ active?: boolean }>()
const open = ref(!!props.active)
</script>

<template>
  <section class="more">
    <button type="button" data-testid="more" :aria-expanded="open" @click="open = !open"><Icon name="chevron-right" :size="14" />{{ t('settings.more') }}</button>
    <div v-if="open"><slot /></div>
  </section>
</template>
