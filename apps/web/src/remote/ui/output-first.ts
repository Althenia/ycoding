import { createSignal } from "solid-js"
import { formatPartDuration } from "../projection"
import type { PromptUnit } from "./prompt-units"

/** Client view state only: which units show their full progression. */
const [all, setAll] = createSignal(false)
const [flipped, setFlipped] = createSignal<ReadonlySet<string>>(new Set())

export const outputFirst = {
  all,
  setAll: (value: boolean) => { setAll(value); setFlipped(new Set<string>()) },
  expanded: (unitID: string) => all() !== flipped().has(unitID),
  toggle: (unitID: string) => setFlipped((current) => {
    const next = new Set(current)
    if (!next.delete(unitID)) next.add(unitID)
    return next
  }),
}

export function stepsLabel(steps: number): string {
  return steps === 1 ? "1 step" : `${steps} steps`
}

/** One line for a running unit: elapsed time, Steps so far and the current activity. */
export function liveStatusLine(unit: Pick<PromptUnit, "started" | "steps" | "activity">, now: number): string {
  const elapsed = unit.started === undefined ? undefined : formatPartDuration(Math.max(0, now - unit.started))
  return [elapsed, stepsLabel(unit.steps), unit.activity ?? "Working"].filter((part): part is string => part !== undefined).join(" · ")
}
