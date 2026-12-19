import { describe, expect, test } from "bun:test"
import { remoteOperations, type ProviderAuthInfo, type RemoteDeviceInfo } from "@ycoding-ai/remote"
import type { CatalogView } from "../catalog"
import {
  browserTargetSummary,
  deviceSummary,
  dotsSessions,
  filterMcpItems,
  filterPluginCatalog,
  filterSkills,
  flattenProviderAccounts,
  groupProviders,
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
    { id: "sk_review", name: "Code review", slash: true, description: "Review code changes" },
    { id: "sk_notes", name: "Notes", slash: false, description: "Draft notes" },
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

  test("filters MCP resources/templates, skills with conflict detection, and read-only plugin items", () => {
    expect(filterMcpItems(undefined, "")).toEqual([])
    expect(filterMcpItems(sampleCatalog, "").map((item) => item.kind)).toEqual(["resource", "template"])
    expect(filterMcpItems(sampleCatalog, "api").map((item) => item.name)).toEqual(["api-spec"])

    expect(filterSkills(sampleCatalog, [], "", "all")).toHaveLength(2)
    expect(filterSkills(sampleCatalog, [], "", "slash").map((item) => item.id)).toEqual(["sk_review"])
    const conflicts = [[
      { id: "sk_review", name: "Code review", content: "A", activationMessageID: "m1" },
      { id: "sk_other", name: "Code review", content: "B", activationMessageID: "m2" },
    ]] as const
    expect(filterSkills(sampleCatalog, conflicts, "", "conflicts").map((item) => item.id)).toEqual(["sk_review"])

    expect(filterPluginCatalog(undefined, "")).toEqual([])
    expect(filterPluginCatalog(sampleCatalog, "").map((item) => item.kind)).toEqual(["command", "agent", "resource"])
    expect(filterPluginCatalog(sampleCatalog, "review").map((item) => item.name)).toEqual(["review"])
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

  test("the remote catalog excludes local credential, MCP, skill and plugin administration", () => {
    expect(remoteOperations).toContain("provider.auth.list")
    expect(remoteOperations).toContain("session.skill")
    expect(remoteOperations.filter(operation => /^(credential\.|mcp\.(?!app\.)|skill\.|plugin\.)/.test(operation))).toEqual([])
  })
})
