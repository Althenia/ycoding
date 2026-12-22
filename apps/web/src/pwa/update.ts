import { createSignal } from "solid-js"
import { ACTIVATE_UPDATE } from "./update-protocol"

export const UPDATE_CHECK_MS = 30 * 60_000
const RESUME_CHECK_MS = 60_000

type Listener = () => void
type WorkerLike = { readonly state: string; postMessage: (message: unknown) => void; addEventListener: (type: "statechange", listener: Listener) => void }
export type RegistrationLike = {
  readonly installing?: WorkerLike | null
  readonly waiting?: WorkerLike | null
  update: () => Promise<unknown>
  addEventListener: (type: "updatefound", listener: Listener) => void
}
export type UpdateEnvironment = {
  readonly container: { readonly controller: unknown; addEventListener: (type: "controllerchange", listener: Listener) => void }
  readonly reload: () => void
  readonly every: (ms: number, run: () => void) => () => void
  readonly onResume: (listener: Listener) => () => void
  readonly unsaved: () => boolean
  readonly now: () => number
}

export function hasUnsavedWork(page: {
  readonly fields: readonly { readonly value: string }[]
  readonly attachments: number
  readonly choices: number
  readonly delivering: number
}): boolean {
  return page.delivering > 0 || page.attachments > 0 || page.choices > 0 || page.fields.some((field) => field.value.trim() !== "")
}

export function createAppUpdate() {
  const [offered, setOffered] = createSignal<WorkerLike>()
  const [active, setActive] = createSignal(false)
  const [dismissed, setDismissed] = createSignal(false)
  const [blocked, setBlocked] = createSignal(false)
  const [applying, setApplying] = createSignal(false)
  let environment: UpdateEnvironment | undefined
  const holds = new Set<() => boolean>()
  const unsaved = () => environment?.unsaved() || [...holds].some(check => check())
  let reloaded = false
  const offer = (worker: WorkerLike) => {
    if (offered() === worker) return
    setOffered(worker)
    setActive(false)
    setDismissed(false)
    setBlocked(false)
    setApplying(false)
  }
  const reload = () => {
    if (environment === undefined || reloaded) return
    if (unsaved()) {
      setApplying(false)
      setBlocked(true)
      setDismissed(false)
      return
    }
    reloaded = true
    environment.reload()
  }
  return {
    holdWhile(check: () => boolean) {
      holds.add(check)
      return () => { holds.delete(check) }
    },
    available: () => offered() !== undefined && !dismissed(),
    pending: () => offered() !== undefined,
    dismissed,
    blocked,
    applying,
    dismiss: () => setDismissed(true),
    apply() {
      const worker = offered()
      if (worker === undefined || environment === undefined || applying()) return
      if (unsaved()) { setBlocked(true); return }
      setBlocked(false)
      if (active()) { reload(); return }
      setApplying(true)
      worker.postMessage({ type: ACTIVATE_UPDATE })
    },
    start(registration: RegistrationLike, next: UpdateEnvironment): () => void {
      environment = next
      const controlled = () => next.container.controller !== null && next.container.controller !== undefined
      const watch = (worker: WorkerLike) => {
        if (worker.state === "installed" && controlled()) offer(worker)
        worker.addEventListener("statechange", () => { if (worker.state === "installed" && controlled()) offer(worker) })
      }
      if (registration.waiting) watch(registration.waiting)
      if (registration.installing) watch(registration.installing)
      registration.addEventListener("updatefound", () => { if (registration.installing) watch(registration.installing) })
      next.container.addEventListener("controllerchange", () => {
        if (offered() === undefined) return
        setActive(true)
        if (applying()) reload()
      })
      let checked = next.now()
      const check = () => {
        checked = next.now()
        void registration.update().catch(() => undefined)
      }
      const stopTimer = next.every(UPDATE_CHECK_MS, check)
      const stopResume = next.onResume(() => { if (next.now() - checked >= RESUME_CHECK_MS) check() })
      return () => { stopTimer(); stopResume() }
    },
  }
}

export const appUpdate = createAppUpdate()
