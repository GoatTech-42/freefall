<script setup lang="ts">
import { computed } from 'vue'
import { api as realApi, type Api } from '../api'
import { t } from '../i18n'
import type { Drawing } from '../types'
import AgentCursor from './AgentCursor.vue'
import { useOverlayModel } from './useModel'

// The click-through companion: seven states, the model's drawings, the agent's
// last words. It never takes input (the window ignores the pointer).
const props = withDefaults(defineProps<{ api?: Api }>(), { api: () => realApi })
const model = useOverlayModel(props.api)
const visible = computed(() => model.value.state !== 'idle')

// On Windows both capture and input use physical pixels. Let SVG map
// those coordinates to the actual WebView size at any display scaling.
const viewBox = computed(() => {
  const display = model.value.display
  return display ? `0 0 ${display[2]} ${display[3]}` : undefined
})

/** An arrow head: two short strokes back from the tip. */
function head(d: Extract<Drawing, { shape: 'arrow' }>): string {
  const a = Math.atan2(d.y2 - d.y1, d.x2 - d.x1)
  const len = 14
  const p = (da: number) => `${d.x2 - len * Math.cos(a + da)},${d.y2 - len * Math.sin(a + da)}`
  return `${p(0.45)} ${d.x2},${d.y2} ${p(-0.45)}`
}
</script>

<template>
  <div class="overlay" data-testid="overlay">
    <svg class="draw" :viewBox="viewBox" preserveAspectRatio="none" width="100%" height="100%" aria-hidden="true">
      <template v-for="d in model.drawings" :key="d.id">
        <circle v-if="d.shape === 'circle'" class="ink" :cx="d.x" :cy="d.y" :r="d.r" />
        <rect v-else-if="d.shape === 'highlight'" class="ink hl" :x="d.x" :y="d.y" :width="d.w" :height="d.h" rx="4" />
        <g v-else-if="d.shape === 'arrow'">
          <line class="ink" :x1="d.x1" :y1="d.y1" :x2="d.x2" :y2="d.y2" />
          <polyline class="ink" fill="none" :points="head(d)" />
        </g>
        <g v-else>
          <circle class="ink dot" :cx="d.x" :cy="d.y" r="10" />
          <circle class="ink" :cx="d.x" :cy="d.y" r="22" />
        </g>
        <text
          v-if="d.label"
          class="ink-label"
          :x="d.shape === 'arrow' ? d.x1 : d.x"
          :y="(d.shape === 'arrow' ? d.y1 : d.y) - 12"
        >{{ d.label }}</text>
      </template>
    </svg>
    <AgentCursor :pointer="model.pointer" />
    <div v-if="visible" class="companion" :class="'st-' + model.state" role="status" data-testid="companion">
      <span class="orb" aria-hidden="true"></span>
      <span class="state">{{ t('overlay.state.' + model.state) }}</span>
      <span v-if="model.say" class="say">{{ model.say }}</span>
      <span v-if="model.state === 'error' && model.error" class="say err">{{ model.error }}</span>
    </div>
  </div>
</template>
