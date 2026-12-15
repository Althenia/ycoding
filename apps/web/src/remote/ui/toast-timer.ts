export const toastDuration = 6_000
export const toastExit = 220

type PauseReason = "hover" | "focus"

export function createToastTimer(options: {
  readonly duration: number
  readonly exit: number
  readonly onChange: (state: { readonly paused: boolean; readonly leaving: boolean }) => void
  readonly onDone: () => void
}) {
  let remaining = options.duration
  let started = performance.now()
  const pauses = new Set<PauseReason>()
  let leaving = false
  let exitTimer: ReturnType<typeof setTimeout> | undefined
  const dismiss = () => {
    if (leaving) return false
    clearTimeout(timer)
    leaving = true
    options.onChange({ paused: pauses.size > 0, leaving })
    exitTimer = setTimeout(options.onDone, options.exit)
    return true
  }
  let timer = setTimeout(dismiss, remaining)
  return {
    dismiss,
    pause: (reason: PauseReason) => {
      if (leaving || pauses.has(reason)) return
      pauses.add(reason)
      if (pauses.size > 1) return
      remaining -= performance.now() - started
      clearTimeout(timer)
      options.onChange({ paused: true, leaving })
    },
    resume: (reason: PauseReason) => {
      if (leaving || !pauses.delete(reason) || pauses.size > 0) return
      started = performance.now()
      timer = setTimeout(dismiss, Math.max(0, remaining))
      options.onChange({ paused: false, leaving })
    },
    dispose: () => {
      clearTimeout(timer)
      clearTimeout(exitTimer)
    },
  }
}
