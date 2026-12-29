/** Ask again for a while: a window can be up a moment before the app answers it. */
export async function patient<T>(ask: () => Promise<T>, gone: () => boolean = () => false, tries = 6): Promise<T | undefined> {
  for (let i = 0; i < tries && !gone(); i++) {
    try {
      return await ask()
    } catch {
      await new Promise((r) => setTimeout(r, 150 * (i + 1)))
    }
  }
}
