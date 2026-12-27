import { isSessionDirectoryPath } from "@ycoding-ai/remote"
import { readSessionInfo } from "../store"
import type { RemoteLink } from "../queries"
import { readBranchHeads } from "./revision-diff"

export async function readSessionBranch(
  link: Pick<RemoteLink, "request">,
  scope: Parameters<RemoteLink["request"]>[0],
  sessionID: string,
  signal: AbortSignal,
) {
  const outcome = await link.request(scope, "vcs.branch", { sessionID, signal }).catch(() => undefined)
  if (signal.aborted || outcome?.status !== "ok") return undefined
  return readBranchHeads(outcome.value)?.current?.trim() || undefined
}

export async function readSessionDirectory(
  link: Pick<RemoteLink, "request">,
  scope: Parameters<RemoteLink["request"]>[0],
  sessionID: string,
  signal: AbortSignal,
) {
  const outcome = await link.request(scope, "session.get", { sessionID, signal }).catch(() => undefined)
  if (signal.aborted || outcome?.status !== "ok" || typeof outcome.value !== "object" || outcome.value === null) return undefined
  const session = readSessionInfo(Reflect.get(outcome.value, "data"))
  return session?.id === sessionID && isSessionDirectoryPath(session.directory) ? session.directory : undefined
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
