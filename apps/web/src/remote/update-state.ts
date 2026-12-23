import { describeOutcome } from "./outcome"
import type { RemoteRequestOutcome } from "./transport"

export type MachineUpdateStatus = {
  readonly running: string
  readonly installed: string
  readonly available?: string
  readonly lastCheckedAt?: number
  readonly progressPercent?: number
  readonly waitingForRestart?: boolean
  readonly failure?: string
  readonly rolledBack?: string
}

export type MachineUpdateState =
  | { readonly read: "idle" | "loading" }
  | { readonly read: "ready"; readonly status: MachineUpdateStatus }
  | { readonly read: "error"; readonly message: string }

const unrecorded = "Not recorded"

function readStatus(payload: unknown): MachineUpdateStatus | undefined {
  if (typeof payload !== "object" || payload === null) return undefined
  const data: unknown = Reflect.get(payload, "data")
  if (typeof data !== "object" || data === null) return undefined
  const text = (key: string) => {
    const value: unknown = Reflect.get(data, key)
    return typeof value === "string" && value !== "" ? value : undefined
  }
  const count = (key: string) => {
    const value: unknown = Reflect.get(data, key)
    return typeof value === "number" || typeof value === "bigint" ? Number(value) : undefined
  }
  const running = text("running")
  const installed = text("installed")
  if (running === undefined || installed === undefined) return undefined
  const waiting: unknown = Reflect.get(data, "waitingForRestart")
  return {
    running,
    installed,
    available: text("available"),
    lastCheckedAt: count("lastCheckedAt"),
    progressPercent: count("progressPercent"),
    waitingForRestart: typeof waiting === "boolean" ? waiting : undefined,
    failure: text("failure"),
    rolledBack: text("rolledBack"),
  }
}

export function machineUpdateAnswer(outcome: RemoteRequestOutcome): MachineUpdateState {
  if (outcome.status === "ok") {
    const status = readStatus(outcome.value)
    return status === undefined
      ? { read: "error", message: "The machine returned an unreadable update state." }
      : { read: "ready", status }
  }
  if (outcome.status === "unknown") return { read: "error", message: "The machine did not answer." }
  if (outcome.status === "failed" && outcome.error.code === "unknown_operation")
    return { read: "error", message: "This machine runs a build that does not report update state." }
  return { read: "error", message: describeOutcome(outcome, "Update state") }
}

export function machineUpdateRows(status: MachineUpdateStatus): ReadonlyArray<readonly [string, string]> {
  return [
    ["Installed build", status.installed],
    ["Running build", status.running],
    ["Available build", status.available ?? unrecorded],
    ["Last check", status.lastCheckedAt === undefined ? unrecorded : new Date(status.lastCheckedAt).toLocaleString()],
    ["Progress", status.progressPercent === undefined ? unrecorded : `${status.progressPercent}%`],
    [
      "Waiting for restart",
      status.waitingForRestart === undefined ? unrecorded : status.waitingForRestart ? `Yes, to run ${status.installed}` : "No",
    ],
    ["Failed installation", status.failure ?? unrecorded],
    ["Rolled back", status.rolledBack ?? unrecorded],
  ]
}
