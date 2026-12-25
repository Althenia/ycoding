import type { RemoteLink } from "../queries"
import { readBranchHeads } from "./revision-diff"

export async function readSessionBranch(
  link: Pick<RemoteLink, "request">,
  scope: Parameters<RemoteLink["request"]>[0],
  sessionID: string,
  signal: AbortSignal,
) {
  const outcome = await link.request(scope, "vcs.branch", { sessionID, signal }).catch(() => undefined)
  return outcome?.status === "ok" ? readBranchHeads(outcome.value)?.current : undefined
}

export async function readSessionDirectory(
  link: Pick<RemoteLink, "request">,
  scope: Parameters<RemoteLink["request"]>[0],
  sessionID: string,
  signal: AbortSignal,
) {
  const outcome = await link.request(scope, "session.get", { sessionID, signal }).catch(() => undefined)
  if (outcome?.status !== "ok") return undefined
  const directory = (outcome.value as { readonly data?: { readonly location?: { readonly directory?: unknown } } } | undefined)?.data?.location?.directory
  return typeof directory === "string" && directory !== "" ? directory : undefined
}

export function latestBranch(read: (sessionID: string, signal: AbortSignal) => Promise<string | undefined>, show: (branch: string | undefined) => void) {
  let current: AbortController | undefined
  return (sessionID: string | undefined) => {
    current?.abort()
    const owned = new AbortController()
    current = owned
    show(undefined)
    if (sessionID === undefined) return
    void read(sessionID, owned.signal).then(branch => { if (!owned.signal.aborted) show(branch) }, () => {})
  }
}
