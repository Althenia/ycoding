import { expect, test } from "bun:test"
import { catalogKey, type CatalogView } from "./catalog"
import { skillConflicts } from "./projection"
import type { SkillScope } from "./store"
import {
  catalogSkillsForActiveSession,
  ownsSkillResolution,
  resolveSkillConflictScope,
  resolveSkillSourceLabel,
  sameSkillScope,
  settleSkillConflictResolution,
  skillConflictEmptyMessage,
  type SkillResolutionAttempt,
} from "./ui/skill-conflict-model"

type SolidClientRuntime = Pick<typeof import("solid-js"), "createMemo" | "createRoot" | "createSignal">

function isSolidClientRuntime(value: unknown): value is SolidClientRuntime {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof Reflect.get(value, "createMemo") === "function" &&
    typeof Reflect.get(value, "createRoot") === "function" &&
    typeof Reflect.get(value, "createSignal") === "function"
  )
}

async function loadSolidClient(): Promise<SolidClientRuntime> {
  const specifier = "solid-js/dist/solid.js"
  const loaded: unknown = await import(specifier)
  if (!isSolidClientRuntime(loaded)) throw new Error("Expected solid-js client reactive runtime exports")
  return loaded
}

const project = { id: "project:release", name: "Release", state: "active", activationMessageID: "msg_1", content: "Project instructions", conflicts: [{ type: "skill", id: "global:release" }, { type: "instruction", id: "global" }] }
const global = { ...project, id: "global:release", activationMessageID: "msg_2", content: "User instructions", conflicts: [{ type: "skill", id: project.id }] }

test("session skill comparison keeps distinct sources and both instruction texts despite a shared name", () => {
  const pairs = skillConflicts({ data: [project, global] })
  expect(pairs).toHaveLength(1)
  expect(pairs?.[0]?.map((entry) => [entry.id, entry.content])).toEqual([[project.id, project.content], [global.id, global.content]])
  expect(skillConflicts({ data: [project, { ...global, state: "inactive" }] })).toEqual([])
  expect(skillConflicts({ data: [project, { ...global, conflicts: [] }] })).toEqual([])
  expect(skillConflicts({ data: [project, project, global] })).toBeUndefined()
  expect(skillConflicts({ data: [{ ...project, id: undefined }, global] })).toBeUndefined()
})

test("resolveSkillSourceLabel derives genuine labels from catalog metadata or canonical prefixes without leaking paths or URLs", () => {
  const catalogSkills = [
    { id: "release-a", source: "project" as const, scope: "project" as const },
    { id: "release-b", source: "global" as const, scope: "global" as const },
    { id: "release-c", source: "builtin" as const },
    { id: "release-d", source: "directory" as const },
    { id: "release-e", source: "url" as const },
    { id: "release-scope-only", scope: "project" as const },
  ]
  expect(resolveSkillSourceLabel({ id: "release-a" }, catalogSkills)).toEqual({ kind: "project", label: "Project" })
  expect(resolveSkillSourceLabel({ id: "release-b" }, catalogSkills)).toEqual({ kind: "global", label: "Global" })
  expect(resolveSkillSourceLabel({ id: "release-c" }, catalogSkills)).toEqual({ kind: "builtin", label: "Built-in" })
  expect(resolveSkillSourceLabel({ id: "release-d" }, catalogSkills)).toEqual({ kind: "directory", label: "Directory" })
  expect(resolveSkillSourceLabel({ id: "release-e" }, catalogSkills)).toEqual({ kind: "url", label: "URL" })
  expect(resolveSkillSourceLabel({ id: "release-scope-only" }, catalogSkills)).toEqual({ kind: "project", label: "Project" })

  expect(resolveSkillSourceLabel({ id: "project:release" })).toEqual({ kind: "project", label: "Project" })
  expect(resolveSkillSourceLabel({ id: "global:release" })).toEqual({ kind: "global", label: "Global" })
  expect(resolveSkillSourceLabel({ id: "builtin:review" })).toEqual({ kind: "builtin", label: "Built-in" })
  expect(resolveSkillSourceLabel({ id: "directory:team-rules" })).toEqual({ kind: "directory", label: "Directory" })
  expect(resolveSkillSourceLabel({ id: "url:docs-skill" })).toEqual({ kind: "url", label: "URL" })

  expect(resolveSkillSourceLabel({ id: "/Users/private/secrets/skill.md" })).toEqual({ kind: "unreported", label: "Source not advertised" })
  expect(resolveSkillSourceLabel({ id: "https://private.internal/skill?token=abc" })).toEqual({ kind: "unreported", label: "Source not advertised" })
  expect(resolveSkillSourceLabel({ id: "custom-release" })).toEqual({ kind: "unreported", label: "Source not advertised" })
})

test("resolveSkillConflictScope blocks stale, disconnected, unscoped, and cross-session reads and never leaves empty copy blank", () => {
  const valid = resolveSkillConflictScope({
    active: true,
    scoped: true,
    connected: true,
    deviceID: "dev_1",
    sessionID: "ses_1",
    viewSessionID: "ses_1",
    generation: 3,
  })
  expect(valid).toEqual({ deviceID: "dev_1", sessionID: "ses_1", generation: 3 })
  expect(sameSkillScope(valid, { deviceID: "dev_1", sessionID: "ses_1", generation: 3 })).toBe(true)
  expect(sameSkillScope(valid, { deviceID: "dev_1", sessionID: "ses_2", generation: 3 })).toBe(false)
  expect(sameSkillScope(valid, { deviceID: "dev_2", sessionID: "ses_1", generation: 3 })).toBe(false)
  expect(sameSkillScope(valid, { deviceID: "dev_1", sessionID: "ses_1", generation: 4 })).toBe(false)

  expect(resolveSkillConflictScope({ active: false, scoped: true, connected: true, deviceID: "dev_1", sessionID: "ses_1", viewSessionID: "ses_1", generation: 3 })).toBeUndefined()
  expect(resolveSkillConflictScope({ active: true, scoped: false, connected: true, deviceID: "dev_1", sessionID: "ses_1", viewSessionID: "ses_1", generation: 3 })).toBeUndefined()
  expect(resolveSkillConflictScope({ active: true, scoped: true, connected: false, deviceID: "dev_1", sessionID: "ses_1", viewSessionID: "ses_1", generation: 3 })).toBeUndefined()
  expect(resolveSkillConflictScope({ active: true, scoped: true, connected: true, deviceID: "dev_1", sessionID: "ses_1", viewSessionID: "ses_other", generation: 3 })).toBeUndefined()
  expect(resolveSkillConflictScope({ active: true, scoped: true, connected: true, deviceID: "dev_1", sessionID: undefined, viewSessionID: undefined, generation: 3 })).toBeUndefined()

  expect(skillConflictEmptyMessage({ hasSession: false, connected: true, scoped: true })).toBe("Select a Session to compare active skills.")
  expect(skillConflictEmptyMessage({ hasSession: true, connected: false, scoped: true })).toBe("Connect to this machine to compare active skills.")
  expect(skillConflictEmptyMessage({ hasSession: true, connected: true, scoped: false })).toBe("Open the selected Session to compare active skills.")
  expect(skillConflictEmptyMessage({ hasSession: true, connected: true, scoped: true })).toBe("Loading Session view…")
})

test("catalogSkillsForActiveSession isolates active Session and workspace catalogs without cross-session leakage", () => {
  const readyCatalog = (id: string, source: "project" | "global"): CatalogView => ({
    status: "ready",
    agents: [],
    models: [],
    commands: [],
    skills: [{ id, name: "Release", slash: false, source }],
    references: [],
    resources: [],
  })
  const loadingCatalog: CatalogView = {
    status: "loading",
    agents: [],
    models: [],
    commands: [],
    skills: [{ id: "stale", name: "Stale", slash: false, source: "global" }],
    references: [],
    resources: [],
  }
  const catalogs: Record<string, CatalogView> = {
    [catalogKey({ sessionID: "ses_1" })]: readyCatalog("project:release", "project"),
    [catalogKey({ sessionID: "ses_2" })]: readyCatalog("global:other", "global"),
    [catalogKey({ workspaceID: "ws_1" })]: readyCatalog("global:release", "global"),
    [catalogKey({ workspaceID: "ws_2" })]: loadingCatalog,
  }
  expect(catalogSkillsForActiveSession({ activeSessionID: "ses_1", sessions: [{ id: "ses_1", workspaceID: "ws_1" }], catalogs })?.map((entry) => entry.id)).toEqual(["project:release"])
  expect(catalogSkillsForActiveSession({ activeSessionID: "ses_no_session_cat", sessions: [{ id: "ses_no_session_cat", workspaceID: "ws_1" }], catalogs })?.map((entry) => entry.id)).toEqual(["global:release"])
  expect(catalogSkillsForActiveSession({ activeSessionID: "ses_loading_ws", sessions: [{ id: "ses_loading_ws", workspaceID: "ws_2" }], catalogs })).toBeUndefined()
  expect(catalogSkillsForActiveSession({ activeSessionID: undefined, sessions: [{ id: "ses_1", workspaceID: "ws_1" }], catalogs })).toBeUndefined()
})

test("catalogSkillsForActiveSession ignores stale selectedSessionInfo from another Session before trusting workspace", () => {
  const wsOneCatalog: CatalogView = {
    status: "ready",
    agents: [],
    models: [],
    commands: [],
    skills: [{ id: "project:stale", name: "Stale", slash: false, source: "project" }],
    references: [],
    resources: [],
  }
  const wsTwoCatalog: CatalogView = {
    status: "ready",
    agents: [],
    models: [],
    commands: [],
    skills: [{ id: "global:active", name: "Active", slash: false, source: "global" }],
    references: [],
    resources: [],
  }
  const catalogs: Record<string, CatalogView> = {
    [catalogKey({ workspaceID: "ws_1" })]: wsOneCatalog,
    [catalogKey({ workspaceID: "ws_2" })]: wsTwoCatalog,
  }
  expect(
    catalogSkillsForActiveSession({
      activeSessionID: "ses_2",
      selectedSessionInfo: { id: "ses_1", workspaceID: "ws_1" },
      sessions: [{ id: "ses_2", workspaceID: "ws_2" }],
      catalogs,
    })?.map((entry) => entry.id),
  ).toEqual(["global:active"])
  expect(
    catalogSkillsForActiveSession({
      activeSessionID: "ses_unlisted",
      selectedSessionInfo: { id: "ses_1", workspaceID: "ws_1" },
      sessions: [],
      catalogs,
    }),
  ).toBeUndefined()
  expect(
    catalogSkillsForActiveSession({
      activeSessionID: "ses_1",
      selectedSessionInfo: { id: "ses_1", workspaceID: "ws_1" },
      sessions: [],
      catalogs,
    })?.map((entry) => entry.id),
  ).toEqual(["project:stale"])
  expect(
    catalogSkillsForActiveSession({
      activeSessionID: "ses_2",
      selectedSessionInfo: { id: "ses_2" },
      sessions: [{ id: "ses_2", workspaceID: "ws_2" }],
      catalogs,
    })?.map((entry) => entry.id),
  ).toEqual(["global:active"])
})

test("settleSkillConflictResolution treats only TeamResult status === ok as success and retains failure or unknown alerts without refreshing", () => {
  expect(settleSkillConflictResolution({ status: "ok", message: "Kept project:release for this Session." })).toEqual({
    status: "ok",
    statusMessage: "Kept project:release for this Session.",
    errorMessage: "",
    refresh: true,
  })
  expect(settleSkillConflictResolution({ status: "failed", message: "Choose skill failed: permission denied" })).toEqual({
    status: "failed",
    statusMessage: "",
    errorMessage: "Choose skill failed: permission denied",
    refresh: false,
  })
  expect(settleSkillConflictResolution({ status: "unknown", message: "The Session changed. Check its active skills before retrying." })).toEqual({
    status: "unknown",
    statusMessage: "",
    errorMessage: "The Session changed. Check its active skills before retrying.",
    refresh: false,
  })
  expect(settleSkillConflictResolution({ status: "failed", message: "" })).toEqual({
    status: "failed",
    statusMessage: "",
    errorMessage: "Could not update the active skill.",
    refresh: false,
  })
  expect(settleSkillConflictResolution({ status: "unknown", message: "" })).toEqual({
    status: "unknown",
    statusMessage: "",
    errorMessage: "Could not confirm the skill choice. Refresh active skills before retrying.",
    refresh: false,
  })
})

test("ownsSkillResolution rejects delayed responses after A -> B -> A scope round-trip by owner identity and preserves newer pending attempts", async () => {
  const solid = await loadSolidClient()
  solid.createRoot((dispose) => {
    const [sessionID, setSessionID] = solid.createSignal<string | undefined>("ses_1")
    const [active, setActive] = solid.createSignal(true)
    const [tick, setTick] = solid.createSignal(0)
    const scope = solid.createMemo((): SkillScope | undefined => {
      tick()
      const currentSession = sessionID()
      return resolveSkillConflictScope({
        active: active(),
        scoped: true,
        connected: true,
        deviceID: "dev_1",
        sessionID: currentSession,
        viewSessionID: currentSession,
        generation: 3,
      })
    }, undefined, { equals: sameSkillScope })

    const scopeA1 = scope()
    expect(scopeA1).toEqual({ deviceID: "dev_1", sessionID: "ses_1", generation: 3 })
    if (!scopeA1) {
      dispose()
      return
    }
    const attemptA1: SkillResolutionAttempt = { owner: scopeA1 }

    setTick(1)
    expect(scope()).toBe(scopeA1)
    expect(ownsSkillResolution(attemptA1, attemptA1, scope(), false)).toBe(true)

    setSessionID("ses_2")
    const scopeB = scope()
    expect(scopeB).toEqual({ deviceID: "dev_1", sessionID: "ses_2", generation: 3 })
    expect(ownsSkillResolution(attemptA1, undefined, scopeB, false)).toBe(false)
    expect(ownsSkillResolution(attemptA1, attemptA1, scopeB, false)).toBe(false)

    setSessionID("ses_1")
    const scopeA2 = scope()
    expect(scopeA2).toEqual({ deviceID: "dev_1", sessionID: "ses_1", generation: 3 })
    expect(sameSkillScope(scopeA1, scopeA2)).toBe(true)
    expect(scopeA2).not.toBe(scopeA1)
    expect(ownsSkillResolution(attemptA1, attemptA1, scopeA2, false)).toBe(false)
    expect(ownsSkillResolution(attemptA1, undefined, scopeA2, false)).toBe(false)

    if (!scopeA2) {
      dispose()
      return
    }
    const attemptA2: SkillResolutionAttempt = { owner: scopeA2 }
    expect(ownsSkillResolution(attemptA1, attemptA2, scopeA2, false)).toBe(false)
    expect(ownsSkillResolution(attemptA2, attemptA2, scopeA2, false)).toBe(true)
    expect(ownsSkillResolution(attemptA2, attemptA2, scopeA2, true)).toBe(false)

    setActive(false)
    expect(scope()).toBeUndefined()
    setActive(true)
    const scopeA3 = scope()
    expect(sameSkillScope(scopeA2, scopeA3)).toBe(true)
    expect(scopeA3).not.toBe(scopeA2)
    expect(ownsSkillResolution(attemptA2, attemptA2, scopeA3, false)).toBe(false)

    dispose()
  })
})
