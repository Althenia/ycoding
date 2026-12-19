import { createMemo } from "solid-js"
import { scenarioEntries, type ScenarioKey } from "../../scenario-sync"
import { useRemote } from "../../context"
import { restoreInto, savedList } from "./scenario-saved"
import type { Saved, SaveOutcome } from "./block-state"

export function useScenarios(key: () => ScenarioKey | undefined) {
  const remote = useRemote()
  const saved = createMemo(() => {
    const at = key()
    return at ? savedList(scenarioEntries(remote.state().view?.scenarios, at)) : []
  })
  const offline = async (): Promise<SaveOutcome> => "offline"
  return {
    saved,
    save: async (entry: Omit<Saved, "id">): Promise<SaveOutcome> => {
      const at = key()
      return at ? remote.store.saveScenario(at, {
        label: entry.label,
        revision: entry.revision,
        content: {
          values: entry.values,
          selected: entry.selected,
          inputs: entry.inputs,
          result: entry.result,
          ...(entry.hidden !== undefined ? { hidden: [...entry.hidden] } : {}),
          ...(entry.isolated !== undefined ? { isolated: entry.isolated } : {}),
          ...(entry.explode !== undefined ? { explode: entry.explode } : {}),
          ...(entry.camera !== undefined ? { camera: entry.camera === null ? null : { ...entry.camera, target: [...entry.camera.target] as [number, number, number] } } : {}),
        },
      }) : offline()
    },
    fork: async (entry: Saved): Promise<SaveOutcome> => {
      const at = key()
      return at ? remote.store.forkScenario(at, entry.id, `Fork of ${entry.label}`) : offline()
    },
    restore: async (scope: string, entry: Saved): Promise<SaveOutcome> => {
      const at = key()
      return at ? restoreInto(scope, entry, () => remote.store.restoreScenario(at, entry.id)) : offline()
    },
    load: () => remote.store.loadScenarios(key()?.messageID),
  }
}
