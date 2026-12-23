export const usageRereadMs = 60_000
export const usageFollowUpMs = [2_000, 10_000] as const

type Page = Pick<Document, "visibilityState" | "addEventListener" | "removeEventListener">
type Timers = {
  readonly every: (run: () => void, ms: number) => () => void
  readonly later: (run: () => void, ms: number) => () => void
}

const browserTimers: Timers = {
  every: (run, ms) => {
    const timer = setInterval(run, ms)
    return () => clearInterval(timer)
  },
  later: (run, ms) => {
    const timer = setTimeout(run, ms)
    return () => clearTimeout(timer)
  },
}

export function keepUsageCurrent(read: () => unknown, page: Page = document, timers: Timers = browserTimers) {
  let reading = false
  let followUps: readonly (() => void)[] = []
  const reread = () => {
    if (reading || page.visibilityState !== "visible") return
    reading = true
    void Promise.resolve()
      .then(read)
      .catch(() => {})
      .finally(() => {
        reading = false
      })
  }
  const stop = timers.every(reread, usageRereadMs)
  page.addEventListener("visibilitychange", reread)
  return {
    reread,
    afterCheck: () => {
      followUps.forEach((cancel) => cancel())
      followUps = usageFollowUpMs.map((ms) => timers.later(reread, ms))
    },
    stop: () => {
      stop()
      followUps.forEach((cancel) => cancel())
      page.removeEventListener("visibilitychange", reread)
    },
  }
}
