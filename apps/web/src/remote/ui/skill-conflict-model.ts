import { catalogKey, type CatalogView, type SkillScopeKind, type SkillSource } from "../catalog"
import type { SkillScope } from "../store"

export type SkillSourceDisplay = {
  readonly kind: SkillSource | "unreported"
  readonly label: string
}

export function skillConflictSourceLabel(source: SkillSource | undefined): string | undefined {
  if (source === "builtin") return "Built-in"
  if (source === "project") return "Project"
  if (source === "global") return "Global"
  if (source === "directory") return "Directory"
  if (source === "url") return "URL"
  return undefined
}

const CANONICAL_PREFIXES: readonly { readonly prefix: string; readonly kind: SkillSource; readonly label: string }[] = [
  { prefix: "project:", kind: "project", label: "Project" },
  { prefix: "global:", kind: "global", label: "Global" },
  { prefix: "builtin:", kind: "builtin", label: "Built-in" },
  { prefix: "directory:", kind: "directory", label: "Directory" },
  { prefix: "url:", kind: "url", label: "URL" },
]

export function resolveSkillSourceLabel(
  skill: { readonly id: string },
  catalogSkills?: readonly { readonly id: string; readonly source?: SkillSource; readonly scope?: SkillScopeKind }[],
): SkillSourceDisplay {
  const entry = catalogSkills?.find((candidate) => candidate.id === skill.id)
  if (entry?.source) {
    const label = skillConflictSourceLabel(entry.source)
    if (label) return { kind: entry.source, label }
  }
  if (entry?.scope === "project") return { kind: "project", label: "Project" }
  if (entry?.scope === "global") return { kind: "global", label: "Global" }

  const normalized = skill.id.toLowerCase()
  const matched = CANONICAL_PREFIXES.find((candidate) => normalized.startsWith(candidate.prefix))
  if (matched) return { kind: matched.kind, label: matched.label }
  return { kind: "unreported", label: "Source not advertised" }
}

export function sameSkillScope(a: SkillScope | undefined, b: SkillScope | undefined): boolean {
  return a?.sessionID === b?.sessionID && a?.deviceID === b?.deviceID && a?.generation === b?.generation
}

export function resolveSkillConflictScope(input: {
  readonly active: boolean
  readonly scoped: boolean
  readonly connected: boolean
  readonly deviceID?: string
  readonly sessionID?: string
  readonly viewSessionID?: string
  readonly generation: number
}): SkillScope | undefined {
  if (!input.active || !input.scoped || !input.connected || !input.deviceID || !input.sessionID || input.viewSessionID !== input.sessionID) {
    return undefined
  }
  return { sessionID: input.sessionID, deviceID: input.deviceID, generation: input.generation }
}

export function skillConflictEmptyMessage(input: {
  readonly hasSession: boolean
  readonly connected: boolean
  readonly scoped: boolean
}): string {
  if (!input.hasSession) return "Select a Session to compare active skills."
  if (!input.connected) return "Connect to this machine to compare active skills."
  if (!input.scoped) return "Open the selected Session to compare active skills."
  return "Loading Session view…"
}

export function catalogSkillsForActiveSession(state: {
  readonly activeSessionID?: string
  readonly selectedSessionInfo?: { readonly id: string; readonly workspaceID?: string }
  readonly sessions: readonly { readonly id: string; readonly workspaceID?: string }[]
  readonly catalogs: Readonly<Record<string, CatalogView>>
}): readonly { readonly id: string; readonly source?: SkillSource; readonly scope?: SkillScopeKind }[] | undefined {
  const sessionID = state.activeSessionID
  if (!sessionID) return undefined
  const sessionCatalog = state.catalogs[catalogKey({ sessionID })]
  if (sessionCatalog?.status === "ready") return sessionCatalog.skills
  const selectedWorkspaceID =
    state.selectedSessionInfo?.id === sessionID ? state.selectedSessionInfo.workspaceID : undefined
  const workspaceID = selectedWorkspaceID ?? state.sessions.find((row) => row.id === sessionID)?.workspaceID
  if (!workspaceID) return undefined
  const workspaceCatalog = state.catalogs[catalogKey({ workspaceID })]
  if (workspaceCatalog?.status === "ready") return workspaceCatalog.skills
  return undefined
}

export type SkillConflictResolutionResult = {
  readonly status: "ok" | "failed" | "unknown"
  readonly message: string
}

export type SkillConflictResolutionSettlement = {
  readonly status: "ok" | "failed" | "unknown"
  readonly statusMessage: string
  readonly errorMessage: string
  readonly refresh: boolean
}

export type SkillResolutionAttempt = {
  readonly owner: SkillScope
}

export function ownsSkillResolution(
  attempt: SkillResolutionAttempt,
  active: SkillResolutionAttempt | undefined,
  currentScope: SkillScope | undefined,
  disposed: boolean,
): boolean {
  return !disposed && active === attempt && currentScope === attempt.owner
}

export function settleSkillConflictResolution(
  result: SkillConflictResolutionResult,
): SkillConflictResolutionSettlement {
  if (result.status === "ok") {
    return {
      status: "ok",
      statusMessage: result.message,
      errorMessage: "",
      refresh: true,
    }
  }
  if (result.status === "unknown") {
    return {
      status: "unknown",
      statusMessage: "",
      errorMessage: result.message || "Could not confirm the skill choice. Refresh active skills before retrying.",
      refresh: false,
    }
  }
  return {
    status: "failed",
    statusMessage: "",
    errorMessage: result.message || "Could not update the active skill.",
    refresh: false,
  }
}
