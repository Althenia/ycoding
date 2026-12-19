import { decodeScenarioContent, type ScenarioEntry } from "../../scenario-sync"
import { adoptSnapshot } from "./history"
import type { Saved, SaveOutcome } from "./block-state"

export function toSaved(entry: ScenarioEntry): Saved | undefined {
  const content = decodeScenarioContent(entry.content)
  return content && {
    id: entry.id,
    label: entry.label,
    revision: entry.revision,
    values: content.values,
    ...(content.selected !== undefined ? { selected: content.selected } : {}),
    ...(content.hidden !== undefined ? { hidden: content.hidden } : {}),
    ...(content.isolated !== undefined ? { isolated: content.isolated } : {}),
    ...(content.explode !== undefined ? { explode: content.explode } : {}),
    ...(content.camera !== undefined ? { camera: content.camera } : {}),
    inputs: content.inputs,
    result: content.result,
    from: entry.from,
    action: entry.action,
  }
}

export function savedList(entries: readonly ScenarioEntry[]): readonly Saved[] {
  const all = entries.flatMap(entry => toSaved(entry) ?? [])
  return all.map(entry => {
    const source = entry.action === "restore" ? all.find(candidate => candidate.id === entry.from) : undefined
    return source ? { ...entry, label: `Restored ${source.label}` } : entry
  })
}

export async function restoreInto(scope: string, entry: Saved, request: () => Promise<SaveOutcome>): Promise<SaveOutcome> {
  const outcome = await request()
  if (outcome === "saved") return adoptSnapshot(scope, entry) ? "saved" : "failed"
  return outcome
}
