import { approvalWord, autonomyCategories, executionModes, readAutonomyMode, type AutonomyModes, type ExecutionMode } from "./autonomy"

export type SessionDefaults = AutonomyModes & { readonly execution?: ExecutionMode }
export type SessionDefaultsChange = Partial<SessionDefaults>
export type SessionDefaultsState = {
  readonly read: "idle" | "loading" | "ready" | "failed"
  readonly defaults?: SessionDefaults
  readonly sending?: SessionDefaultsChange
  readonly message?: string
}

export function readSessionDefaults(value: unknown): SessionDefaults | undefined {
  const data: unknown = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
  if (typeof data !== "object" || data === null) return undefined
  const permissions = readAutonomyMode(Reflect.get(data, "permissions"))
  const guardrails = readAutonomyMode(Reflect.get(data, "guardrails"))
  const answers = readAutonomyMode(Reflect.get(data, "answers"))
  if (!permissions || !guardrails || !answers) return undefined
  const execution = executionModes.find((mode) => mode === Reflect.get(data, "execution"))
  return { permissions, guardrails, answers, ...(execution ? { execution } : {}) }
}

export function autonomyDefaultsChange(on: boolean): SessionDefaultsChange {
  const mode = on ? "approve_for_me" : "manual"
  return { permissions: mode, guardrails: mode, answers: mode }
}

export function autonomyDefaultOn(modes: AutonomyModes) {
  return autonomyCategories.some((category) => modes[category] !== "manual")
}

export function autonomyDefaultLabel(modes: AutonomyModes) {
  return autonomyCategories.every((category) => modes[category] === modes.permissions) ? approvalWord(modes.permissions) : "Custom"
}
