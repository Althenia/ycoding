import { describe, expect, test } from "bun:test"
import { catalogKey, modelDisplayLabel, readCatalog, readFileFind, type CatalogView } from "./catalog"

const emptyCatalog: CatalogView = { status: "ready", agents: [], models: [], commands: [], skills: [], references: [], resources: [] }

describe("catalogKey", () => {
  test("keeps Session and workspace targets apart", () => {
    expect(catalogKey({ sessionID: "ses_1" })).toBe("session:ses_1")
    expect(catalogKey({ workspaceID: "ses_1" })).toBe("workspace:ses_1")
  })
})

describe("modelDisplayLabel", () => {
  test("native Grok refreshes only stale display names without rewriting the selection", () => {
    for (const [id, expected] of [
      ["grok-4.7", "Grok 4.7"],
      ["grok-4.20", "Grok 4.20"],
      ["grok-4.20-multi-agent-0309", "Grok 4.20 Multi-Agent 0309"],
      ["grok-build-0.1", "Grok Build 0.1"],
      ["grok-code-fast-2", "grok-code-fast-2"],
    ] as const) {
      const selection = Object.freeze({ providerID: "grok", id, variant: "medium" })
      expect(modelDisplayLabel(selection)).toBe(expected)
      for (const name of ["", id, "Grok/" + id, "grok/" + id, "My alias"]) {
        const models = [{ ...selection, name, variants: [] }]
        expect(modelDisplayLabel(selection, { ...emptyCatalog, models })).toBe(name === "My alias" ? name : expected)
      }
    }
  })

  test("names the model the way the TUI header does", () => {
    const models = [{ providerID: "openai", id: "gpt-6-sol", name: "GPT-6 Sol", variants: ["low", "high"] }]
    expect(modelDisplayLabel({ providerID: "openai", id: "gpt-6-sol", variant: "high" }, { ...emptyCatalog, models })).toBe("openai/GPT-6 Sol")
    expect(modelDisplayLabel({ providerID: "anthropic", id: "claude-opus-5-5" })).toBe("anthropic/Claude Opus 5 5")
  })

  test("keeps the recorded profile while the catalog is cleared and loaded again", () => {
    const route = Object.freeze({ providerID: "openai", id: "gpt-6.2-sol-fast", profile: "work", variant: "high" })
    const catalog: CatalogView = { ...emptyCatalog, models: [
      { providerID: "openai", id: "gpt-6.2-sol-fast", name: "GPT 6.2 Sol Fast", variants: ["high"], profiles: [{ name: "work", active: true }] },
    ] }
    expect(modelDisplayLabel(route, catalog)).toBe("openai/GPT 6.2 Sol Fast · profile work")
    expect(modelDisplayLabel(route)).toBe("openai/Gpt 6.2 Sol Fast · profile work")
    expect(modelDisplayLabel(route, { ...emptyCatalog, status: "loading" })).toBe("openai/Gpt 6.2 Sol Fast · profile work")
    expect(modelDisplayLabel(route, catalog)).toBe("openai/GPT 6.2 Sol Fast · profile work")
  })

  test.each(["error", "unsupported"] as const)("shows the recorded profile when the catalog is %s", (status) => {
    expect(modelDisplayLabel({ providerID: "openai", id: "gpt-6", profile: "work" }, { ...emptyCatalog, status }))
      .toBe("openai/Gpt 6 · profile work")
  })
})

test("reads the device catalog while rejecting malformed entries", () => {
  expect(readCatalog({
    agents: [{ id: "god", name: "God", mode: "primary", hidden: false }, { id: "bad", mode: "primary" }],
    models: [{ providerID: "openai", id: "gpt-6", name: "GPT-6", variants: ["low", "high"], enabled: false, profiles: [
      { name: "work", active: true, variants: ["high"], credentialID: "private", daybreak: ["daybreak_blue"] },
      { name: "private", active: false, variants: ["low"], credentialID: "secret" },
    ] }],
    defaultModel: { providerID: "openai", id: "gpt-6" },
    commands: [{ name: "test" }], skills: [{ id: "review", name: "Review", slash: true }],
    references: [{ name: "guide", uri: "https://example.test/guide" }], resources: [],
  })).toEqual({ status: "ready", agents: [{ id: "god", name: "God", mode: "primary", hidden: false }],
    models: [{ providerID: "openai", id: "gpt-6", name: "GPT-6", variants: ["low", "high"], enabled: false, profiles: [
      { name: "work", active: true, variants: ["high"] }, { name: "private", active: false, variants: ["low"] },
    ] }],
    defaultModel: { providerID: "openai", id: "gpt-6" }, commands: [{ name: "test" }],
    skills: [{ id: "review", name: "Review", slash: true }], references: [{ name: "guide", uri: "https://example.test/guide" }], resources: [] })
  expect(readCatalog({})).toBeUndefined()
})

test("reads file-finder entries without inventing unsafe missing fields", () => {
  expect(readFileFind({ files: [{ path: "src/a.ts", uri: "file:///work/src/a.ts", kind: "file" }, { path: "bad" }] }))
    .toEqual([{ path: "src/a.ts", uri: "file:///work/src/a.ts", kind: "file" }])
  expect(readFileFind({ data: [
    { path: "src", uri: "file:///work/src", type: "directory" },
    { path: "src/b.ts", uri: "file:///work/src/b.ts", type: "file" },
    { path: "missing-uri", type: "file" },
  ] })).toEqual([
    { path: "src", uri: "file:///work/src", kind: "directory" },
    { path: "src/b.ts", uri: "file:///work/src/b.ts", kind: "file" },
  ])
  expect(readFileFind({ data: [] })).toEqual([])
  expect(readFileFind({ files: "wrong" })).toBeUndefined()
})

test("reads the Rust catalog result envelope and preserves selections", () => {
  const data = {
    agents: [{ id: "primary", name: "Primary", mode: "primary", hidden: false, model: { providerID: "openai", id: "gpt-6", variant: "high", profile: "work" } },
      { id: "helper", name: "Helper", mode: "subagent", hidden: true }, { id: "any", name: "Any", mode: "all", hidden: false }],
    models: [{ providerID: "openai", providerName: "OpenAI", id: "gpt-6", name: "GPT-6", variants: ["low", "high"], enabled: false,
      profiles: [{ name: "work", active: true, variants: ["high"] }, { name: "other", active: false }] }],
    defaultModel: { providerID: "openai", id: "gpt-6", variant: "high", profile: "work" },
    commands: [{ name: "test" }], skills: [{ id: "review", name: "Review", slash: true }],
    references: [{ name: "guide", uri: "file:///guide" }], resources: [{ name: "resource", uri: "file:///resource" }],
  } as const
  const expected = { status: "ready" as const, ...data }
  expect(readCatalog({ data })).toEqual(expected)
  expect(readCatalog(data)).toEqual(expected)
  expect(readCatalog({ ...data, data: null })).toEqual(expected)
  expect(readCatalog({ data: {} })).toBeUndefined()
})

test("reads optional skill metadata and real plugin inventory from wire items without inventing fields", () => {
  const parsed = readCatalog({
    data: {
      agents: [],
      models: [],
      commands: [{ name: "init", description: "Should not appear as a plugin" }],
      skills: [
        { id: "sk_proj", name: "Project Skill", slash: true, source: "project", scope: "project", autoinvoke: true, location: "/secret/path/SKILL.md" },
        { id: "sk_bad_meta", name: "Fallback Skill", slash: false, source: "unknown", scope: "machine", autoinvoke: "yes" },
      ],
      plugins: {
        items: [
          { id: "core-tools", kind: "builtin", tools: ["read", "grep"] },
          { id: "acme-ext", kind: "extension", tools: { items: ["deploy"] }, executable: "/usr/local/bin/secret" },
          { id: "id-only-plugin" },
          { id: "explicit-empty-tools", tools: [] },
          { id: "unknown-kind-kept", kind: "custom", tools: { items: [] } },
          { id: "/usr/local/bin/secret-plugin", kind: "extension", tools: ["bad"] },
          { id: "./relative-plugin", kind: "extension" },
          { id: "C:\\plugins\\win-plugin", kind: "extension" },
          { id: "https://example.test/plugin.js", kind: "extension" },
          { id: "file:///tmp/plugin", kind: "extension" },
        ],
      },
      references: [],
      resources: [],
    },
  })
  expect(parsed).toEqual({
    status: "ready",
    agents: [],
    models: [],
    commands: [{ name: "init", description: "Should not appear as a plugin" }],
    skills: [
      { id: "sk_proj", name: "Project Skill", slash: true, source: "project", scope: "project", autoinvoke: true },
      { id: "sk_bad_meta", name: "Fallback Skill", slash: false },
    ],
    plugins: [
      { id: "core-tools", kind: "builtin", tools: ["read", "grep"] },
      { id: "acme-ext", kind: "extension", tools: ["deploy"] },
      { id: "id-only-plugin" },
      { id: "explicit-empty-tools", tools: [] },
      { id: "unknown-kind-kept", tools: [] },
    ],
    references: [],
    resources: [],
  })
  const emptyPlugins = readCatalog({
    agents: [], models: [], commands: [], skills: [], plugins: { items: [] }, references: [], resources: [],
  })
  expect(emptyPlugins?.plugins).toEqual([])
})

test("labels an unavailable profile honestly without exposing profile metadata", () => {
  const route = { providerID: "openai", id: "gpt-6", profile: "deleted" }
  expect(modelDisplayLabel(route, { ...emptyCatalog, models: [
    { providerID: "openai", id: "gpt-6", name: "GPT-6", variants: [], profiles: [{ name: "work", active: true }] },
  ] })).toBe("openai/GPT-6 · profile unavailable: deleted")
  expect(modelDisplayLabel(route, emptyCatalog)).toBe("openai/Gpt 6 · profile unavailable: deleted")
})
