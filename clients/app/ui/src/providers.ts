import type { Provider } from './types'

// The order people see: the ones that need a key first.
const ORDER = ['anthropic', 'openai', 'gemini', 'openrouter', 'deepseek', 'chatgpt', 'local', 'server', 'demo']
/** Providers with a few words beside their name (`provider.<id>.note`). */
export const NOTED = ['openrouter', 'chatgpt', 'local', 'server', 'demo']

const rank = (id: string) => (ORDER.indexOf(id) + 1 || ORDER.length + 1)

export function grouped(providers: Provider[]): { key: 'with' | 'without'; list: Provider[] }[] {
  const sorted = [...providers].sort((a, b) => rank(a.id) - rank(b.id))
  return [
    { key: 'with' as const, list: sorted.filter((p) => p.key_account) },
    { key: 'without' as const, list: sorted.filter((p) => !p.key_account) },
  ].filter((g) => g.list.length)
}

/** "https://openrouter.ai/keys" -> "openrouter.ai/keys" */
export const bare = (url: string) => url.replace(/^https:\/\//, '')

export type KeyTypo = 'empty' | 'short' | null

/** A paste that cannot be a key; the provider answers the rest. */
export function keyTypo(value: string): KeyTypo {
  const v = value.trim()
  return !v ? 'empty' : v.length < 20 || /\s/.test(v) ? 'short' : null
}
