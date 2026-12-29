<script setup lang="ts">
import { computed } from 'vue'
import DropMenu from './DropMenu.vue'
import MenuItem from './MenuItem.vue'

// A choice from a short list, in the look of the other controls.
const props = defineProps<{ name: string; options: { id: string; label: string; disabled?: boolean; hint?: string }[]; modelValue: string }>()
const emit = defineEmits<{ 'update:modelValue': [string] }>()
const value = computed(() => props.options.find((o) => o.id === props.modelValue)?.label ?? props.modelValue)
</script>

<template>
  <DropMenu v-slot="{ done }" look="select" :name="name" :value="value">
    <MenuItem
      v-for="o in options" :key="o.id" :checked="o.id === modelValue" :hint="o.hint" :data-option="o.id" :disabled="o.disabled"
      @click="done(); emit('update:modelValue', o.id)"
    >{{ o.label }}</MenuItem>
    <slot />
  </DropMenu>
</template>
