<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from 'vue'
import type { PointerView } from '../types'

// The agent's own cursor: it glides to each spot Freefall acts on, in every
// mode, and ripples on a click. It never takes input (the overlay ignores the
// pointer) and is separate from the user's mouse.
const props = defineProps<{ pointer: PointerView | null }>()

// Display points from the session are physical pixels on Windows (the client
// is per-monitor DPI aware); the page works in CSS pixels.
const scale = () => (typeof window !== 'undefined' && window.devicePixelRatio) || 1

const pos = ref<{ x: number; y: number } | null>(null)
const ripple = ref(0)
const rippleKind = ref<'click' | 'double'>('click')
let frame = 0
let from = { x: 0, y: 0 }
let to = { x: 0, y: 0 }
let bend = { x: 0, y: 0 }
let startedAt = 0
let duration = 0
let pending: PointerView | null = null

const raf = (cb: FrameRequestCallback) =>
  typeof requestAnimationFrame === 'function' ? requestAnimationFrame(cb) : (setTimeout(() => cb(performance.now()), 16) as unknown as number)
const cancelRaf = (id: number) => (typeof cancelAnimationFrame === 'function' ? cancelAnimationFrame(id) : clearTimeout(id))

// Minimum-jerk easing: the speed profile of a hand reaching for a point.
const ease = (t: number) => t * t * t * (10 - 15 * t + 6 * t * t)

function step(now: number) {
  const t = Math.min(1, (now - startedAt) / duration)
  const e = ease(t)
  // A quadratic curve through a control point off the straight line: a slight arc.
  const u = 1 - e
  pos.value = {
    x: u * u * from.x + 2 * u * e * bend.x + e * e * to.x,
    y: u * u * from.y + 2 * u * e * bend.y + e * e * to.y,
  }
  if (t < 1) {
    frame = raf(step)
    return
  }
  frame = 0
  if (pending && (pending.action === 'click' || pending.action === 'double')) {
    rippleKind.value = pending.action
    ripple.value += 1
  }
}

function glide(p: PointerView) {
  const k = scale()
  const target = { x: p.x / k, y: p.y / k }
  pending = p
  if (!pos.value) {
    // First action: appear just off the target and settle onto it.
    pos.value = { x: target.x - 60, y: target.y + 40 }
  }
  from = { ...pos.value }
  to = target
  const dx = to.x - from.x
  const dy = to.y - from.y
  const dist = Math.hypot(dx, dy)
  bend = { x: from.x + dx / 2 - dy * 0.12, y: from.y + dy / 2 + dx * 0.12 }
  duration = Math.min(750, Math.max(280, 220 + dist * 0.45))
  startedAt = performance.now()
  if (frame) cancelRaf(frame)
  frame = raf(step)
}

watch(
  () => props.pointer?.seq,
  () => {
    if (props.pointer) glide(props.pointer)
    else {
      if (frame) cancelRaf(frame)
      frame = 0
      pos.value = null
    }
  },
  { immediate: true },
)
onBeforeUnmount(() => frame && cancelRaf(frame))
</script>

<template>
  <div
    v-if="pos"
    class="agent-cursor"
    data-testid="agent-cursor"
    :data-action="pointer?.action"
    :style="{ transform: `translate3d(${pos.x}px, ${pos.y}px, 0)` }"
    aria-hidden="true"
  >
    <span v-if="ripple" :key="ripple" class="ripple" :class="rippleKind" />
    <svg viewBox="0 0 28 28" width="28" height="28">
      <path d="M4 2.5 L4 22 L9.2 17.2 L12.6 25 L16.4 23.4 L13 15.8 L20.5 15.8 Z" />
    </svg>
  </div>
</template>
