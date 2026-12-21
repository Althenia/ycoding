import type { InteractionPlatform } from "../interaction-control"
import type { QueryScope, RemoteLink } from "../queries"
import { readCapabilityMap } from "./shell-model"

type AccessSource = QueryScope & { readonly owner: string; readonly sessionID: string }

export function missingInteractionAccess(missing: readonly string[], platform: InteractionPlatform | undefined) {
  if (platform === "chrome") return missing.filter(key => key === "extensionAttended")
  if (platform !== "macos") return []
  return missing.filter(key => key === "accessibility" || key === "screenRecording" || key === "helperAttended")
}

export function accessCapabilities(source: () => AccessSource | undefined, publish: (report: ReturnType<typeof readCapabilityMap>) => void) {
  let controller: AbortController | undefined
  const clear = () => {
    controller?.abort()
    publish(readCapabilityMap(undefined))
  }
  const refresh = async (request: RemoteLink["request"]) => {
    const target = source()
    if (!target) return clear()
    controller?.abort()
    controller = new AbortController()
    const signal = controller.signal
    const scope = { deviceID: target.deviceID, generation: target.generation }
    const outcome = await request(scope, "session.interaction.capabilities", { sessionID: target.sessionID, signal }).catch(() => undefined)
    const current = source()
    if (signal.aborted || current?.owner !== target.owner || current.deviceID !== target.deviceID ||
      current.generation !== target.generation || current.sessionID !== target.sessionID) return
    publish(readCapabilityMap(outcome?.status === "ok" ? outcome.value : undefined))
  }
  return { clear, refresh }
}
