export const autonomyModes = ["manual", "yolo", "auto"] as const
export const autonomyCategories = ["permissions", "guardrails", "answers"] as const

export type AutonomyMode = (typeof autonomyModes)[number]
export type AutonomyCategory = (typeof autonomyCategories)[number]
export type AutonomyModes = { readonly [Category in AutonomyCategory]: AutonomyMode }
export type EffectiveAutonomyView = AutonomyModes & {
  readonly inherited: { readonly [Category in AutonomyCategory]?: string }
  readonly deferred: boolean
  readonly guardrailsEnabled: boolean
}

const modeLabels = { manual: "Manual", yolo: "YOLO", auto: "Auto" } as const
const categoryTitles = { permissions: "Permissions", guardrails: "Guardrails", answers: "Answers" } as const
const approvalCycle = { manual: "auto", auto: "yolo", yolo: "manual" } as const

export function readAutonomyMode(value: unknown): AutonomyMode | undefined {
  return autonomyModes.find((mode) => mode === value)
}

export function requiresYoloConfirmation(own: AutonomyModes, change: Partial<AutonomyModes>) {
  return autonomyCategories.some((category) => change[category] === "yolo" && own[category] !== "yolo")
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

export function autonomyTone(modes: AutonomyModes): "attention" | "neutral" {
  return autonomyCategories.some((category) => modes[category] === "yolo") ? "attention" : "neutral"
}
