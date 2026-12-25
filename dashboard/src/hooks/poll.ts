// Schedule from completion so a slow request never builds a backlog.
export function poll(
  read: (signal: AbortSignal) => Promise<void>,
  fail: (error: unknown) => void,
  visibility: Pick<Document, 'hidden' | 'addEventListener' | 'removeEventListener'> = document,
) {
  let timer: ReturnType<typeof setTimeout> | undefined
  let active: AbortController | undefined
  let stopped = false
  let queued = false
  let delay = 1000

  async function refresh() {
    clearTimeout(timer)
    if (visibility.hidden || stopped) return
    if (active) { queued = true; return }
    active = new AbortController()
    queued = false
    try {
      await read(active.signal)
      delay = 1000
    } catch (error) {
      if (!active.signal.aborted) {
        delay = Math.min(delay * 2, 16000)
        fail(error)
      }
    } finally {
      active = undefined
      if (!stopped && !visibility.hidden) timer = setTimeout(refresh, queued ? 0 : delay)
    }
  }
  function visibilityChange() {
    clearTimeout(timer)
    if (visibility.hidden) active?.abort()
    else void refresh()
  }
  visibility.addEventListener('visibilitychange', visibilityChange)
  void refresh()
  return {
    refresh,
    stop() {
      stopped = true
      clearTimeout(timer)
      visibility.removeEventListener('visibilitychange', visibilityChange)
      active?.abort()
    },
  }
}
