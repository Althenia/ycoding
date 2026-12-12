export const autonomyModes = ["manual", "approve_for_me", "auto"] as const
export const autonomyCategories = ["permissions", "guardrails", "answers"] as const
export const executionModes = ["sandboxed", "full_access"] as const

export type AutonomyMode = (typeof autonomyModes)[number]
export type AutonomyCategory = (typeof autonomyCategories)[number]
export type ExecutionMode = (typeof executionModes)[number]
export type AutonomyModes = { readonly [Category in AutonomyCategory]: AutonomyMode }
export type EffectiveAutonomyView = AutonomyModes & {
  readonly inherited: { readonly [Category in AutonomyCategory]?: string }
  readonly deferred: boolean
  readonly guardrailsEnabled: boolean
  readonly execution: ExecutionMode
}

const modeLabels = { manual: "Manual", approve_for_me: "Approve for me", auto: "Auto" } as const
const modeRank = { manual: 0, approve_for_me: 1, auto: 2 } as const
const categoryTitles = { permissions: "Permissions", guardrails: "Guardrails", answers: "Answers" } as const
const approvalCycle = { manual: "approve_for_me", approve_for_me: "auto", auto: "manual" } as const
const executionLabels = { sandboxed: "Sandboxed", full_access: "Full Access" } as const

export function readAutonomyMode(value: unknown): AutonomyMode | undefined {
  return autonomyModes.find((mode) => mode === value)
}

export function strongerAutonomyMode(left: AutonomyMode, right: AutonomyMode): AutonomyMode {
  return modeRank[left] >= modeRank[right] ? left : right
}

export function readExecutionMode(value: unknown): ExecutionMode | undefined {
  return executionModes.find((mode) => mode === value)
}

export function executionModeWord(mode: ExecutionMode | undefined): string {
  return executionLabels[mode ?? "sandboxed"]
}

export function nextExecutionMode(mode: ExecutionMode | undefined): ExecutionMode {
  return mode === "full_access" ? "sandboxed" : "full_access"
}

function uniformMode(modes: AutonomyModes) {
  return modes.permissions === modes.guardrails && modes.guardrails === modes.answers ? modes.permissions : undefined
}

export function approvalModeWord(modes: AutonomyModes | undefined) {
  if (!modes) return "Unknown"
  const mode = uniformMode(modes)
  return mode === undefined ? "Mixed" : approvalWord(mode)
}

export function approvalWord(mode: AutonomyMode) {
  return mode === "manual" ? "Always Ask" : modeLabels[mode]
}

export function nextApprovalMode(modes: AutonomyModes | undefined): AutonomyMode {
  const mode = modes === undefined ? undefined : uniformMode(modes)
  return mode === undefined ? "manual" : approvalCycle[mode]
}

export function autonomySummary(modes: AutonomyModes) {
  const uniform = uniformMode(modes)
  return {
    label: uniform === undefined ? "Autonomous" : `Autonomous ${modeLabels[uniform]}`,
    chips: uniform === undefined
      ? autonomyCategories.map((category) => ({
          key: category,
          label: `${categoryTitles[category]} ${modeLabels[modes[category]]}`,
          mode: modes[category],
        }))
      : [],
  }
}

export function autonomyLabels(modes: AutonomyModes): readonly string[] {
  const summary = autonomySummary(modes)
  return summary.chips.length === 0 ? [summary.label] : summary.chips.map((chip) => chip.label)
}
