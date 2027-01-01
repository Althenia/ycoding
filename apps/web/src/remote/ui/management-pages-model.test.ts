import { interactionWatched } from "./management-pages-model"
import { describe, expect, test } from "bun:test"
import { createRoot, createSignal } from "solid-js"
import { remoteOperations, type ProviderAuthInfo, type RemoteDeviceInfo } from "@ycoding-ai/remote"
import { applySessionEvent, createSessionView, readSessionSkills, type SessionSkillsState } from "../projection"
import type { InteractionView } from "../interaction-control"
import type { CatalogView } from "../catalog"
import type { SkillScope } from "../store"
import {
  browserTargetSummary,
  createSkillsSessionController,
  deviceSummary,
  dotsSessions,
  filterMcpItems,
  filterPluginCatalog,
  filterSkills,
  flattenProviderAccounts,
  groupProviders,
  skillFilterLabel,
  summarizeLatencyStale,
} from "./management-pages-model"

const sampleCatalog: CatalogView = {
  status: "ready",
  agents: [{ id: "build", name: "Build", mode: "primary", hidden: false, description: "Primary coding agent" }],
  models: [
    { providerID: "openai", providerName: "OpenAI", id: "gpt-6", name: "GPT-6", variants: ["high"], profiles: [{ name: "work", active: true }] },
    { providerID: "anthropic", id: "claude-sonnet", name: "Claude Sonnet", variants: [] },
  ],
  commands: [{ name: "review", description: "Review diff" }],
  skills: [
    { id: "sk_review", name: "Code review", slash: true, source: "project", scope: "project", autoinvoke: true, description: "Review code changes" },
    { id: "sk_notes", name: "Notes", slash: false, source: "builtin", autoinvoke: false, description: "Draft notes" },
  ],
  plugins: [
    { id: "core-git", kind: "builtin", tools: ["git_status", "git_diff"] },
    { id: "custom-lint", kind: "extension", tools: ["lint_check"] },
    { id: "minimal-plugin" },
    { id: "empty-tools-plugin", tools: [] },
  ],
  references: [{ name: "api-spec", uri: "ycoding://templates/api", description: "API template" }],
  resources: [{ name: "workspace-doc", uri: "ycoding://docs/readme", description: "Workspace readme" }],
}

const sampleIntegrations: readonly ProviderAuthInfo[] = [
  {
    id: "openai",
    name: "OpenAI",
    providers: ["openai"],
    methods: [{ id: "oauth", label: "Sign in", type: "oauth", available: true }],
    profiles: [{ name: "work", active: true, kind: "oauth", status: "connected" }],
  },
  {
    id: "google",
    name: "Google",
    providers: ["google"],
    methods: [{ id: "key", label: "API key", type: "key", available: true }],
    profiles: [],
  },
]

const generation = "00000000-0000-4000-8000-000000000001"

describe("management pages model", () => {
  test("groups real providers and accounts without fabricating rows when empty", () => {
    expect(groupProviders([], undefined)).toEqual([])
    const grouped = groupProviders(sampleIntegrations, sampleCatalog)
    expect(grouped.map((item) => [item.id, item.connected, item.modelCount, item.profileCount])).toEqual([
      ["openai", true, 1, 1],
      ["anthropic", false, 1, 0],
      ["google", false, 0, 0],
    ])

    expect(flattenProviderAccounts([])).toEqual([])
    const accounts = flattenProviderAccounts(sampleIntegrations)
    expect(accounts).toHaveLength(1)
    expect(accounts[0]).toMatchObject({
      integrationID: "openai",
      profileName: "work",
      active: true,
      canRefresh: true,
    })
  })

  test("filters MCP resources/templates, skills with activation/conflict state, and real plugins without substituting commands or agents", () => {
    const templates = [
      { server: "docs", name: "page", uriTemplate: "docs://page/{id}" },
      { server: "search", name: "page", uriTemplate: "docs://page/{id}" },
    ]
    expect(filterMcpItems(undefined, undefined, "")).toEqual([])
    expect(filterMcpItems(sampleCatalog, undefined, "").map((item) => item.kind)).toEqual(["resource", "reference"])
    expect(filterMcpItems(sampleCatalog, templates, "").map((item) => [item.kind, item.name, item.server])).toEqual([
      ["resource", "workspace-doc", undefined],
      ["template", "page", "docs"],
      ["template", "page", "search"],
      ["reference", "api-spec", undefined],
    ])
    expect(new Set(filterMcpItems(sampleCatalog, templates, "").map((item) => item.key)).size).toBe(4)
    expect(filterMcpItems(sampleCatalog, templates, "search").map((item) => item.server)).toEqual(["search"])
    expect(filterMcpItems(sampleCatalog, templates, "template").map((item) => item.name)).toEqual(["page", "page", "api-spec"])
    expect(filterMcpItems(undefined, templates, "").map((item) => item.uri)).toEqual(["docs://page/{id}", "docs://page/{id}"])
    expect(filterMcpItems(sampleCatalog, templates, "api").map((item) => item.name)).toEqual(["api-spec"])

    const sessionSkills = {
      active: [{ id: "sk_review", name: "Code review", content: "A", activationMessageID: "m1" }],
      conflicts: [[
        { id: "sk_review", name: "Code review", content: "A", activationMessageID: "m1" },
        { id: "sk_other", name: "Code review", content: "B", activationMessageID: "m2" },
      ]],
    } as const
    expect(filterSkills(sampleCatalog, sessionSkills, "", "all")).toHaveLength(2)
    expect(filterSkills(sampleCatalog, sessionSkills, "", "active").map((item) => item.id)).toEqual(["sk_review"])
    expect(filterSkills(sampleCatalog, sessionSkills, "", "slash").map((item) => item.id)).toEqual(["sk_review"])
    expect(filterSkills(sampleCatalog, sessionSkills, "builtin", "all").map((item) => item.id)).toEqual(["sk_notes"])
    expect(filterSkills(sampleCatalog, sessionSkills, "", "conflicts").map((item) => [item.id, item.conflictingWith])).toEqual([
      ["sk_review", ["sk_other"]],
    ])

    expect(filterPluginCatalog(undefined, "")).toEqual([])
    expect(filterPluginCatalog({ ...sampleCatalog, plugins: undefined }, "")).toEqual([])
    expect(filterPluginCatalog(sampleCatalog, "").map((item) => [item.id, item.kind, item.tools])).toEqual([
      ["core-git", "builtin", ["git_status", "git_diff"]],
      ["custom-lint", "extension", ["lint_check"]],
      ["minimal-plugin", undefined, undefined],
      ["empty-tools-plugin", undefined, []],
    ])
    expect(filterPluginCatalog(sampleCatalog, "lint_check").map((item) => item.id)).toEqual(["custom-lint"])
    expect(filterPluginCatalog(sampleCatalog, "minimal").map((item) => item.id)).toEqual(["minimal-plugin"])
    expect(filterPluginCatalog(sampleCatalog, "builtin").map((item) => item.id)).toEqual(["core-git"])
    expect(filterPluginCatalog(sampleCatalog, "review")).toEqual([])
  })

  test("distinguishes Dots-origin sessions, browser target states, device counts, and stale latency", () => {
    const filtered = dotsSessions([
      { id: "s1", title: "Normal", updatedAt: 1 },
      { id: "s2", title: "Dots exec", updatedAt: 2, origin: "dots-executor" },
      { id: "s3", title: "Dots unknown", updatedAt: 3, origin: "dots-unattributed" },
    ])
    expect(filtered.map((item) => [item.id, item.origin])).toEqual([
      ["s2", "dots-executor"],
      ["s3", "dots-unattributed"],
    ])

    expect(browserTargetSummary(undefined, "closed").state).toBe("disconnected")
    expect(browserTargetSummary({
      revealed: false,
      status: { state: "paused", platform: "chrome", generation, label: "Chrome tab", reason: "user_takeover" },
    }, "open").state).toBe("paused")
    expect(browserTargetSummary({
      revealed: false,
      status: { state: "active", platform: "chrome", generation, label: "Docs tab" },
    }, "open").label).toBe("Docs tab")

    const devices: readonly RemoteDeviceInfo[] = [
      { id: "d1", name: "Mac", createdAt: 1, status: "active", online: true },
      { id: "d2", name: "Box", createdAt: 2, status: "active", online: false },
      { id: "d3", name: "Old", createdAt: 3, status: "revoked", online: false },
    ]
    expect(deviceSummary(devices)).toEqual({ total: 3, active: 2, online: 1, offline: 1, revoked: 1 })

    expect(summarizeLatencyStale(undefined, 100_000)).toEqual({ stale: false, ageSeconds: undefined })
    expect(summarizeLatencyStale(50_000, 100_000)).toEqual({ stale: false, ageSeconds: 50 })
    expect(summarizeLatencyStale(10_000, 100_000)).toEqual({ stale: true, ageSeconds: 90 })
  })

  test("readSessionSkills preserves active skills and conflict pairs from session.skills", () => {
    const parsed = readSessionSkills({
      data: [
        { state: "active", id: "sk_review", name: "Code review", content: "A", activationMessageID: "m1", conflicts: [{ type: "skill", id: "sk_other" }] },
        { state: "active", id: "sk_other", name: "Other review", content: "B", activationMessageID: "m2", conflicts: [{ type: "skill", id: "sk_review" }] },
        { state: "inactive", id: "sk_off", name: "Off", content: "", activationMessageID: "m0", conflicts: [] },
      ],
    })
    expect(parsed?.active.map((item) => item.id)).toEqual(["sk_review", "sk_other"])
    expect(parsed?.conflicts.map(([a, b]) => [a.id, b.id])).toEqual([["sk_review", "sk_other"]])
  })

  test("SkillsPage controller clears pending activation, status, and old conflicts when owner changes during pending activation", async () => {
    await createRoot(async (dispose) => {
      const flush = () => Promise.resolve().then(() => Promise.resolve())
      const [scope, setScope] = createSignal<SkillScope | undefined>({ sessionID: "ses_a", deviceID: "dev_a", generation: 1 })
      const [revision, setRevision] = createSignal(0)
      const reads: string[] = []
      const conflictState: SessionSkillsState = {
        active: [
          { id: "sk_review", name: "Code review", content: "A", activationMessageID: "m1" },
          { id: "sk_other", name: "Other", content: "B", activationMessageID: "m2" },
        ],
        conflicts: [[
          { id: "sk_review", name: "Code review", content: "A", activationMessageID: "m1" },
          { id: "sk_other", name: "Other", content: "B", activationMessageID: "m2" },
        ]],
      }
      const cleanState: SessionSkillsState = { active: [], conflicts: [] }
      let resolveActivation: ((ok: boolean) => void) | undefined
      const controller = createSkillsSessionController({
        scope,
        skillRevision: revision,
        canActivate: () => scope() !== undefined,
        readSessionSkills: async (owner) => {
          reads.push(`${owner.deviceID}:${owner.sessionID}:${owner.generation}`)
          return owner.sessionID === "ses_a" && owner.generation === 1 ? conflictState : cleanState
        },
        activateSkill: () => new Promise<boolean>((resolve) => { resolveActivation = resolve }),
      })
      controller.sync()
      await flush()
      expect(controller.sessionSkills()?.conflicts).toHaveLength(1)
      expect(skillFilterLabel("conflicts", controller.sessionSkills(), controller.sessionSkillsError())).toBe("Conflicts (1)")

      const pending = controller.activate("sk_notes")
      expect(controller.activating()).toBe(true)
      expect(controller.activationStatus()).toBe("Activating sk_notes…")

      setScope({ sessionID: "ses_b", deviceID: "dev_a", generation: 1 })
      controller.sync()
      expect(controller.activating()).toBe(false)
      expect(controller.activationStatus()).toBeUndefined()
      expect(controller.sessionSkills()).toBeUndefined()

      resolveActivation?.(true)
      await pending
      await flush()
      expect(controller.activating()).toBe(false)
      expect(controller.activationStatus()).toBeUndefined()
      expect(controller.sessionSkills()?.conflicts).toEqual([])
      expect(reads).toEqual(["dev_a:ses_a:1", "dev_a:ses_b:1"])

      setScope({ sessionID: "ses_b", deviceID: "dev_a", generation: 2 })
      controller.sync()
      await flush()
      expect(reads).toEqual(["dev_a:ses_a:1", "dev_a:ses_b:1", "dev_a:ses_b:2"])

      const initialView = createSessionView("ses_b")
      const activatedView = applySessionEvent(initialView, { type: "session.skill.activated", data: { id: "sk_review", name: "Code review" } }, 10)
      const deactivatedView = applySessionEvent(activatedView, { type: "session.skill.deactivated", data: { id: "sk_review" } }, 20)
      expect(activatedView.skillRevision).toBe(1)
      expect(deactivatedView.skillRevision).toBe(2)

      setRevision(activatedView.skillRevision ?? 0)
      controller.sync()
      await flush()
      expect(reads).toEqual(["dev_a:ses_a:1", "dev_a:ses_b:1", "dev_a:ses_b:2", "dev_a:ses_b:2"])
      dispose()
    })
  })

  test("SkillsPage controller omits fabricated 0 counts and clears old conflicts when session.skills is unavailable", async () => {
    await createRoot(async (dispose) => {
      const flush = () => Promise.resolve().then(() => Promise.resolve())
      const [scope, setScope] = createSignal<SkillScope | undefined>(undefined)
      let failRead = false
      const controller = createSkillsSessionController({
        scope,
        skillRevision: () => 0,
        canActivate: () => scope() !== undefined,
        readSessionSkills: async () => {
          if (failRead) throw new Error("session.skills unavailable")
          return {
            active: [{ id: "sk_review", name: "Code review", content: "A", activationMessageID: "m1" }],
            conflicts: [[
              { id: "sk_review", name: "Code review", content: "A", activationMessageID: "m1" },
              { id: "sk_other", name: "Other", content: "B", activationMessageID: "m2" },
            ]],
          }
        },
        activateSkill: async () => false,
      })

      controller.sync()
      expect(skillFilterLabel("active", controller.sessionSkills(), controller.sessionSkillsError())).toBe("Active")
      expect(skillFilterLabel("conflicts", controller.sessionSkills(), controller.sessionSkillsError())).toBe("Conflicts")

      setScope({ sessionID: "ses_a", deviceID: "dev_a", generation: 1 })
      controller.sync()
      await flush()
      expect(skillFilterLabel("active", controller.sessionSkills(), controller.sessionSkillsError())).toBe("Active (1)")
      expect(skillFilterLabel("conflicts", controller.sessionSkills(), controller.sessionSkillsError())).toBe("Conflicts (1)")

      failRead = true
      controller.refresh()
      await flush()
      expect(controller.sessionSkills()).toBeUndefined()
      expect(controller.sessionSkillsError()).toBe("session.skills unavailable")
      expect(skillFilterLabel("active", controller.sessionSkills(), controller.sessionSkillsError())).toBe("Active")
      expect(skillFilterLabel("conflicts", controller.sessionSkills(), controller.sessionSkillsError())).toBe("Conflicts")
      dispose()
    })
  })

  test("SkillsPage controller guards disposed instance against late activation refreshes", async () => {
    await createRoot(async (dispose) => {
      const flush = () => Promise.resolve().then(() => Promise.resolve())
      const [scope] = createSignal<SkillScope | undefined>({ sessionID: "ses_a", deviceID: "dev_a", generation: 1 })
      const reads: string[] = []
      let resolveActivation: ((ok: boolean) => void) | undefined
      const controller = createSkillsSessionController({
        scope,
        skillRevision: () => 0,
        canActivate: () => true,
        readSessionSkills: async (owner) => {
          reads.push(`${owner.deviceID}:${owner.sessionID}:${owner.generation}`)
          return { active: [], conflicts: [] }
        },
        activateSkill: () => new Promise<boolean>((resolve) => { resolveActivation = resolve }),
      })

      controller.sync()
      await flush()
      expect(reads).toEqual(["dev_a:ses_a:1"])

      const pending = controller.activate("sk_notes")
      expect(controller.activating()).toBe(true)
      expect(controller.activationStatus()).toBe("Activating sk_notes…")

      controller.dispose()
      resolveActivation?.(true)
      await pending
      await flush()
      expect(reads).toEqual(["dev_a:ses_a:1"])
      expect(controller.activationStatus()).toBe("Activating sk_notes…")

      controller.refresh()
      await flush()
      expect(reads).toEqual(["dev_a:ses_a:1"])
      dispose()
    })
  })

  test("the remote catalog excludes local credential, skill and plugin administration and allows only the W200 MCP server actions", () => {
    expect(remoteOperations).toContain("provider.auth.list")
    expect(remoteOperations).toContain("session.skill")
    expect<readonly string[]>(remoteOperations.filter(operation => /^(credential\.|mcp\.(?!app\.)|skill\.|plugin\.)/.test(operation))).toEqual(["mcp.list", "mcp.add", "mcp.connect", "mcp.disconnect", "mcp.resource.catalog"])
  })
})

test("the selected Session's interaction is watched while the conversation, Manual takeover or Browser targets is open, and not otherwise", () => {
  const watched = (conversationShown: boolean, settingsPageID: number | undefined, sessionSelected = true) =>
    interactionWatched({ conversationShown, settingsPageID, sessionSelected })
  expect(watched(true, undefined)).toBe(true)
  expect(watched(false, 108)).toBe(true)
  expect(watched(false, 107)).toBe(false)
  expect(watched(false, undefined)).toBe(false)
  expect(watched(false, 108, false)).toBe(false)
  const takeover = { conversationShown: false, settingsPageID: undefined, takeoverShown: true }
  expect(interactionWatched({ ...takeover, sessionSelected: true })).toBe(true)
  expect(interactionWatched({ ...takeover, sessionSelected: false })).toBe(false)
})

describe("browser target state", () => {
  const generation = "11111111-1111-4111-8111-111111111111"
  const chrome = { platform: "chrome", generation } as const
  const of = (status: InteractionView["status"]) => browserTargetSummary({ revealed: false, status }, "open")
  const stopped = (reason: string) => of(JSON.parse(JSON.stringify({ state: "stopped", ...chrome, reason, cleanup: "complete" })))

  test("an active and a paused Chrome target keep their label", () => {
    expect(of({ state: "active", ...chrome, label: "Docs tab" })).toMatchObject({ state: "active", label: "Docs tab" })
    expect(of({ state: "paused", ...chrome, label: "Docs tab", reason: "user_takeover" })).toMatchObject({ state: "paused", label: "Docs tab" })
  })

  test("a normal stop and every other known reason stay a stop", () => {
    for (const reason of ["stopped", "rejected", "expired", "uncertain", "permission", "shutdown"])
      expect(stopped(reason).detail).toBe("Target control stopped.")
  })

  test("a lost target says it was lost and how to connect again", () => {
    expect(stopped("target_lost").detail).toBe("Target lost. To connect again, open Live Control.")
    expect(stopped("disconnected").detail).toBe("Target lost: the platform disconnected. To connect again, open Live Control.")
  })

  test("an unknown reason is never called a loss", () => {
    for (const reason of ["something_new", "constructor", "toString"]) expect(stopped(reason).detail).toBe("Target control stopped.")
  })

  test("a target that returns after a loss is shown as active again", () => {
    expect(stopped("target_lost").state).toBe("stopped")
    expect(of({ state: "active", ...chrome, label: "Docs tab" })).toMatchObject({ state: "active", label: "Docs tab", detail: "Active chrome target." })
  })

  test("a macOS window is never filed under Chrome", () => {
    for (const status of [
      { state: "pending", platform: "macos", generation },
      { state: "active", platform: "macos", generation, label: "Editor window" },
      { state: "paused", platform: "macos", generation, label: "Editor window", reason: "user_takeover" },
      { state: "stopped", platform: "macos", generation, reason: "target_lost", cleanup: "complete" },
    ] as const)
      expect(of(status)).toEqual({ state: "unavailable", label: "No active target", detail: "No paired Chrome tab is currently attached." })
  })

  test("the live target belongs to the entry its kind names, and to Chrome when the kind is unknown", () => {
    const view = { revealed: false, status: { state: "active", ...chrome, label: "Docs tab" } } as const
    for (const [target, entry] of [["chrome-tab", "chrome"], ["chrome-owned", "tab"], ["chrome-isolated", "isolated"], [undefined, "chrome"]] as const)
      expect(browserTargetSummary({ ...view, ...(target ? { target } : {}) }, "open").entry).toBe(entry)
  })
})
