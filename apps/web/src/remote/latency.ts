import type { RemoteConnectionDiagnostic, RemoteRequestOutcome, RemoteRequestTiming } from "./transport"

export type LatencySample =
  | {
      readonly kind: "request"
      readonly at: string
      readonly operation: RemoteRequestTiming["operation"] | "account.read"
      readonly outcome: RemoteRequestTiming["outcome"]
      readonly reason?: RemoteRequestTiming["reason"]
      readonly queueMs: number
      readonly settlementMs?: number
      readonly totalMs: number
    }
  | { readonly kind: "long-task"; readonly at: string; readonly durationMs: number }
  | { readonly kind: "client"; readonly at: string; readonly surface: "web"; readonly metric: "prompt.admit" | "stream.delay" | "transcript.load"; readonly durationMs: number }

export type TracedOperation = "session.create" | "session.get" | "session.list" | "session.snapshot" | "workspace.list"
export type SessionCreationPhase =
  | "unavailable"
  | "started"
  | "reconciling"
  | "accepted"
  | "mismatch"
  | "failed"
  | "unknown"
  | "connection-changed"
/**
 * Local-only connection and Session-creation trace. It never leaves this tab: the machine upload accepts only
 * `LatencySample` request samples. `connection` and `requestID` join the relay and runtime logs.
 */
export type DiagnosticTrace =
  | ({ readonly kind: "connection"; readonly at: string } & RemoteConnectionDiagnostic)
  | {
      readonly kind: "request"
      readonly at: string
      readonly operation: TracedOperation
      readonly outcome: RemoteRequestTiming["outcome"]
      readonly reason?: RemoteRequestTiming["reason"]
      readonly connection?: string
      readonly requestID?: string
      readonly totalMs: number
    }
  | { readonly kind: "create"; readonly at: string; readonly phase: SessionCreationPhase; readonly cause?: string }

const maxSamples = 60
const maxTrace = 40
const tracedOperations: ReadonlySet<string> = new Set<TracedOperation>(["session.create", "session.get", "session.list", "session.snapshot", "workspace.list"])
const isTraced = (operation: string): operation is TracedOperation => tracedOperations.has(operation)

/** A fixed label for a non-success outcome: the unavailable reason or the typed error code, never its message. */
export function outcomeCause(outcome: Exclude<RemoteRequestOutcome, { status: "ok" }>) {
  if (outcome.status === "unavailable") return outcome.reason
  return /^[a-z][a-z_]{0,47}$/.test(outcome.error.code) ? outcome.error.code : "other"
}

export function createLatencyDiagnostics(now = () => Date.now()) {
  const samples: LatencySample[] = []
  const trace: DiagnosticTrace[] = []
  const listeners = new Set<(sample?: LatencySample | DiagnosticTrace) => void>()
  const longTasksSupported =
    typeof window !== "undefined" &&
    typeof PerformanceObserver !== "undefined" &&
    (PerformanceObserver.supportedEntryTypes?.includes("longtask") ?? false)
  let disposed = false
  const record = (sample: LatencySample) => {
    if (disposed) return
    samples.push(sample)
    if (samples.length > maxSamples) samples.shift()
    listeners.forEach((listener) => listener(sample))
  }
  const remember = (entry: DiagnosticTrace) => {
    if (disposed) return
    trace.push(entry)
    if (trace.length > maxTrace) trace.shift()
    listeners.forEach((listener) => listener(entry))
  }
  const observer = longTasksSupported
    ? new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) {
          if (Number.isFinite(entry.duration))
            record({ kind: "long-task", at: new Date(now()).toISOString(), durationMs: Math.round(entry.duration) })
        }
      })
    : undefined
  observer?.observe({ entryTypes: ["longtask"] })
  return {
    snapshot: () => ({ longTasksSupported, samples: [...samples], trace: [...trace] }),
    subscribe: (listener: (sample?: LatencySample | DiagnosticTrace) => void) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    recordConnection: (diagnostic: RemoteConnectionDiagnostic) =>
      remember({ kind: "connection", at: new Date(now()).toISOString(), ...diagnostic }),
    recordCreation: (phase: SessionCreationPhase, cause?: string) =>
      remember({ kind: "create", at: new Date(now()).toISOString(), phase, ...(cause === undefined ? {} : { cause }) }),
    recordTrace: (timing: RemoteRequestTiming) => {
      if (!isTraced(timing.operation)) return
      remember({
        kind: "request",
        at: new Date(now()).toISOString(),
        operation: timing.operation,
        outcome: timing.outcome,
        ...(timing.reason === undefined ? {} : { reason: timing.reason }),
        ...(timing.connection === undefined ? {} : { connection: timing.connection }),
        ...(timing.requestID === undefined ? {} : { requestID: timing.requestID }),
        totalMs: timing.totalMs,
      })
    },
    recordRequest: (
      timing: RemoteRequestTiming | (Omit<RemoteRequestTiming, "operation"> & { readonly operation: "account.read" }),
    ) =>
      record({
        kind: "request",
        at: new Date(now()).toISOString(),
        operation: timing.operation,
        outcome: timing.outcome,
        ...(timing.reason === undefined ? {} : { reason: timing.reason }),
        queueMs: timing.queueMs,
        ...(timing.settlementMs === undefined ? {} : { settlementMs: timing.settlementMs }),
        totalMs: timing.totalMs,
      }),
    recordClient: (metric: "prompt.admit" | "stream.delay" | "transcript.load", durationMs: number) =>
      record({ kind: "client", at: new Date(now()).toISOString(), surface: "web", metric, durationMs: Math.max(0, Math.min(600_000, Math.round(durationMs))) }),
    clear: () => {
      if (samples.length === 0) return
      samples.length = 0
      listeners.forEach((listener) => listener())
    },
    clearTrace: () => {
      if (trace.length === 0) return
      trace.length = 0
      listeners.forEach((listener) => listener(undefined))
    },
    dispose: () => {
      observer?.disconnect()
      samples.length = 0
      trace.length = 0
      listeners.clear()
      disposed = true
    },
  }
}
