import { formatPartDuration } from "../projection"
import type { PromptUnit } from "./prompt-units"

export function stepsLabel(steps: number): string {
  return steps === 1 ? "1 step" : `${steps} steps`
}

/** One line for a running unit: elapsed time, Steps so far and the current activity. */
export function liveStatusLine(unit: Pick<PromptUnit, "started" | "steps" | "activity">, now: number): string {
  const elapsed = unit.started === undefined ? undefined : formatPartDuration(Math.max(0, now - unit.started))
  return [elapsed, stepsLabel(unit.steps), unit.activity ?? "Working"].filter((part): part is string => part !== undefined).join(" · ")
}
