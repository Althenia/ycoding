import { describe, expect, test } from "bun:test"
import { autoModelLabel, nextMessageModel, autocompleteBound, autocompleteGap, createSelectionSlots, defaultVariantForModel, modelSelection, modelSelectionKey, optionsForTrigger, applyMention, pickModelOption, profileForModel, reconcileMentions, sameModel, submission, suggestionTrigger, tokenKey, triggerAt, orderedVariants, visibleModels, orderedModelOptions, modelSpeeds, switchModelSpeed, effortLabel, effortLevel, needsCatalogRead, createDraftRevisions, selectedMachineName, settledCursor } from "./composer-logic"
import { readCatalog, type CatalogView, type ModelOption } from "../catalog"

const models: ModelOption[] = [
  { providerID: "openai", id: "gpt-6-sol", name: "GPT-6 Sol", variants: ["low", "medium", "high"] },
  { providerID: "openai", id: "gpt-6-sol-fast", name: "GPT-6 Sol Fast", variants: ["low", "high"], speed: { base: "gpt-6-sol", tier: "fast" } },
  { providerID: "anthropic", id: "claude-opus-5-5", name: "Claude Opus 5.5", variants: ["high", "max"] },
  { providerID: "anthropic", id: "claude-opus-5-5-fast", name: "Claude Opus 5.5 Fast", variants: ["medium", "high"], speed: { base: "claude-opus-5-5", tier: "fast" } },
  { providerID: "openai", id: "gpt-6-lite", name: "GPT-6 Lite", variants: [] },
  { providerID: "openrouter", id: "router-fast-latest", name: "Router Fast Latest", variants: [] },
  { providerID: "openai", id: "quant-fp8-fast", name: "Quant FP8 Fast", variants: [] },
]

test("Auto preserves Grok display names while loading the catalog", async () => {
  const snapshot = await Bun.file(new URL("../../../../runtime/assets/models-dev.snapshot.json", import.meta.url)).json()
  const source = snapshot.openrouter.models["x-ai/grok-4.7"]
  const selection = Object.freeze({ providerID: "grok", id: source.id.slice("x-ai/".length) })
  expect(autoModelLabel([], selection)).toBe("Auto · " + source.name)
  expect(autoModelLabel([], undefined)).toBe("Auto")
  expect(autoModelLabel([], { ...selection, providerID: "openrouter" })).toBe("Auto · " + selection.id)
})

test("draft targets are isolated by session, machine, and connection generation", () => {
  const a = modelSelectionKey({ sessionID: "ses_a" }, "dev_1", 1)
  expect(a).not.toBe(modelSelectionKey({ sessionID: "ses_b" }, "dev_1", 1))
  expect(a).not.toBe(modelSelectionKey({ sessionID: "ses_a" }, "dev_2", 1))
  expect(a).not.toBe(modelSelectionKey({ sessionID: "ses_a" }, "dev_1", 2))
})

test("model selection uses only offered effort and explains unsupported incoming references", () => {
  const incoming = { providerID: "openai", id: "gpt-6-sol", variant: "max" }
  expect(modelSelection(models, incoming)).toMatchObject({ model: incoming, blocked: true })
  expect(modelSelection(models, incoming).warning).toContain("max")
  expect(incoming.variant).toBe("max")
  expect(modelSelection(models, { providerID: "openai", id: "gpt-6-lite", variant: "max" }).blocked).toBe(true)
  expect(modelSelection(models, { providerID: "openai", id: "absent" }).blocked).toBe(true)
  expect(modelSelection(models, { providerID: "openai", id: "absent" }).warning).toContain("Choose another model")
  expect(modelSelection(models, { providerID: "openai", id: "gpt-6-sol" }).model).toEqual({ providerID: "openai", id: "gpt-6-sol" })
  expect(sameModel(incoming, { ...incoming })).toBe(true)
  expect(sameModel(incoming, { ...incoming, variant: "high" })).toBe(false)
  expect(sameModel({ providerID: "openai", id: "gpt-6-sol", profile: "work" }, { providerID: "openai", id: "gpt-6-sol", profile: "other" })).toBe(false)
  expect(modelSelection([{ ...models[0]!, profiles: [{ name: "work", active: true }] }], { providerID: "openai", id: "gpt-6-sol", profile: "missing" })).toMatchObject({ blocked: true, model: { profile: "missing" } })
  expect(modelSelection([{ ...models[0]!, profiles: [{ name: "work", active: true }] }], { providerID: "openai", id: "gpt-6-sol", profile: "work" }).blocked).toBeUndefined()
})

test("paired fast models hide from the picker and switch model identity without changing an offered effort", () => {
  expect(visibleModels(models).map((item) => item.id)).toEqual(["gpt-6-sol", "claude-opus-5-5", "gpt-6-lite", "router-fast-latest", "quant-fp8-fast"])
  const normal = { providerID: "openai", id: "gpt-6-sol", variant: "high" }
  const fast = { providerID: "openai", id: "gpt-6-sol-fast", variant: "high" }
  expect(modelSpeeds(models, normal)).toMatchObject({ base: models[0], active: "standard" })
  expect(switchModelSpeed(models, normal, "fast")).toEqual(fast)
  expect(modelSpeeds(models, fast)).toMatchObject({ base: models[0], active: "fast" })
  expect(switchModelSpeed(models, fast, "standard")).toEqual(normal)
  expect(switchModelSpeed(models, { ...normal, variant: "medium" }, "fast")).toEqual({ providerID: "openai", id: "gpt-6-sol-fast" })
  expect(switchModelSpeed(models, { providerID: "anthropic", id: "claude-opus-5-5-fast", variant: "medium" }, "standard")).toEqual({ providerID: "anthropic", id: "claude-opus-5-5" })
  expect(modelSpeeds(models, { providerID: "openrouter", id: "router-fast-latest" })?.options.map((entry) => entry.speed)).toEqual(["standard"])
  expect(switchModelSpeed(models, { providerID: "openai", id: "gpt-6-lite" }, "fast")).toBeUndefined()
})

test("speed siblings group by typed base metadata, never by ID suffix", () => {
  const catalog: ModelOption[] = [
    ...models,
    { providerID: "openai", id: "gpt-6-sol-ultrafast", name: "GPT-6 Sol Ultrafast", variants: ["high"], speed: { base: "gpt-6-sol", tier: "ultrafast" } },
    { providerID: "openrouter", id: "orphan-ultrafast", name: "Orphan Ultrafast", variants: [], speed: { base: "orphan", tier: "ultrafast" } },
    { providerID: "openrouter", id: "pair-a", name: "Pair Fast", variants: [], speed: { base: "pair", tier: "fast" } },
    { providerID: "openrouter", id: "pair-b", name: "Pair Ultrafast", variants: [], speed: { base: "pair", tier: "ultrafast" } },
  ]
  expect(visibleModels(catalog).map((item) => [item.providerID, item.id])).toEqual([
    ...visibleModels(models).map((item) => [item.providerID, item.id]),
    ["openrouter", "orphan-ultrafast"], ["openrouter", "pair-a"],
  ])
  expect(modelSpeeds(catalog, { providerID: "openai", id: "gpt-6-sol-ultrafast" })?.options.map((entry) => entry.label)).toEqual(["Standard", "Fast", "Ultrafast"])
  expect(modelSpeeds(catalog, { providerID: "openrouter", id: "pair-b" })?.options.map((entry) => entry.label)).toEqual(["Fast", "Ultrafast"])
  expect(modelSpeeds(catalog, { providerID: "openrouter", id: "orphan-ultrafast" })?.options.map((entry) => entry.label)).toEqual(["Ultrafast"])
  expect(switchModelSpeed(catalog, { providerID: "openrouter", id: "orphan-ultrafast" }, "standard")).toBeUndefined()
  expect(switchModelSpeed(catalog, { providerID: "openai", id: "gpt-6-sol", variant: "high" }, "ultrafast")).toEqual({ providerID: "openai", id: "gpt-6-sol-ultrafast", variant: "high" })
  expect(modelSpeeds(catalog.filter((item) => item.id !== "gpt-6-sol-fast"), { providerID: "openai", id: "gpt-6-sol" })?.options.map((entry) => entry.label)).toEqual(["Standard", "Ultrafast"])
  expect(switchModelSpeed(catalog, { providerID: "openai", id: "gpt-6-sol", variant: "medium" }, "ultrafast")).toEqual({ providerID: "openai", id: "gpt-6-sol-ultrafast" })
})

test("catalog rows without speed metadata are never grouped by name", () => {
  const plain: ModelOption[] = [
    { providerID: "openai", id: "gpt-6-sol", name: "Sol", variants: [] },
    { providerID: "openai", id: "gpt-6-sol-fast", name: "Sol Fast", variants: [] },
  ]
  expect(visibleModels(plain).map((item) => item.id)).toEqual(["gpt-6-sol", "gpt-6-sol-fast"])
  expect(modelSpeeds(plain, { providerID: "openai", id: "gpt-6-sol" })?.options.map((entry) => entry.speed)).toEqual(["standard"])
  expect(switchModelSpeed(plain, { providerID: "openai", id: "gpt-6-sol" }, "fast")).toBeUndefined()
})

test("remote catalog reads typed speed metadata and drops malformed tiers", () => {
  const catalog = readCatalog({ agents: [], commands: [], skills: [], references: [], resources: [], defaultModel: null, models: [
    { providerID: "openai", id: "m", name: "M", variants: [] },
    { providerID: "openai", id: "m-x", name: "M X", variants: [], speed: { base: "m", tier: "ultrafast" } },
    { providerID: "openai", id: "m-y", name: "M Y", variants: [], speed: { base: "m", tier: "turbo" } },
  ] })!
  expect(catalog.models.map((item) => item.speed)).toEqual([undefined, { base: "m", tier: "ultrafast" }, undefined])
})

test("same-provider changes retain unavailable profile identity and block it while provider changes do not inherit it", () => {
  const profiled: ModelOption[] = [
    { providerID: "openai", id: "base", name: "Base", variants: ["low", "high"], profiles: [{ name: "work", active: true }] },
    { providerID: "openai", id: "base-fast", name: "Base Fast", variants: ["low"], profiles: [{ name: "work", active: false }], speed: { base: "base", tier: "fast" } },
    { providerID: "openai", id: "other", name: "Other", variants: [], profiles: [{ name: "private", active: false }] },
    { providerID: "anthropic", id: "claude", name: "Claude", variants: [], profiles: [{ name: "work", active: true }] },
  ]
  const selected = { providerID: "openai", id: "base", variant: "high", profile: "work" }
  expect(profileForModel(profiled, selected, profiled[2]!)).toBe("work")
  expect(profileForModel(profiled, selected, profiled[3]!)).toBeUndefined()
  expect(switchModelSpeed(profiled, selected, "fast")).toEqual({ providerID: "openai", id: "base-fast", profile: "work" })
  expect(modelSelection(profiled, { providerID: "openai", id: "other", profile: "work" })).toMatchObject({ blocked: true, model: { profile: "work" } })
  expect(modelSelection(profiled, { providerID: "openai", id: "other", profile: "private" }).blocked).toBeUndefined()
  const profileFast: ModelOption[] = [
    { providerID: "openai", id: "base", name: "Base", variants: ["high"], profiles: [{ name: "work", active: true, variants: ["high"] }] },
    { providerID: "openai", id: "base-fast", name: "Base Fast", variants: ["low"], profiles: [{ name: "personal", active: false, variants: ["low"] }], speed: { base: "base", tier: "fast" } },
  ]
  const fastSelection = switchModelSpeed(profileFast, { providerID: "openai", id: "base", variant: "high", profile: "work" }, "fast")
  expect(fastSelection).toBeUndefined()
  expect(modelSpeeds(profileFast, { providerID: "openai", id: "base", profile: "work" })?.options.find((entry) => entry.speed === "fast")?.available).toBe(false)
})

test("W72 unnamed recent models keep the same-provider account until an explicit default choice", () => {
  const active = { providerID: "openai", id: "model-a", profile: "work", variant: "high" }
  const account = { name: "work", active: false, variants: ["high"] }
  const other = { name: "personal", active: true, variants: ["low"] }
  const offered: ModelOption[] = [
    { providerID: "openai", id: "model-a", name: "A", variants: ["low"], profiles: [account] },
    { providerID: "openai", id: "model-b", name: "B", variants: ["low"], profiles: [other] },
    { providerID: "openai", id: "model-c", name: "C", variants: ["low"], profiles: [account, other] },
    { providerID: "openai", id: "model-c-fast", name: "C Fast", speed: { base: "model-c", tier: "fast" }, variants: ["low"], profiles: [account] },
    { providerID: "anthropic", id: "claude", name: "Claude", variants: ["high"], profiles: [account, other] },
  ]
  const unavailable = { providerID: "openai", id: "model-b" }
  const fast = { providerID: "openai", id: "model-c-fast" }
  const explicit = { providerID: "openai", id: "model-c", profile: "personal" }
  const foreign = { providerID: "anthropic", id: "claude" }
  const named = { ...foreign, profile: "personal" }
  const recent = [unavailable, fast, explicit, foreign, named]
  const rows = orderedModelOptions(offered, recent, active)
  const pick = (index: number) => pickModelOption(offered, rows[index]!, active)
  const blocked = { ...unavailable, profile: "work" }
  expect(pick(0)).toEqual(blocked)
  expect(modelSelection(offered, pick(0))).toMatchObject({ model: blocked, blocked: true })
  expect(modelSelection(offered, unavailable)).toEqual({ model: unavailable })
  expect(pick(1)).toEqual({ ...fast, profile: "work" })
  expect(modelSelection(offered, pick(1)).blocked).toBeUndefined()
  expect(pick(2)).toEqual(explicit)
  expect(pick(3)).toEqual(foreign)
  expect(pick(4)).toEqual(named)
  expect(pickModelOption(offered, orderedModelOptions(offered, recent, undefined)[0]!, undefined)).toEqual(unavailable)
  const duplicate = orderedModelOptions(offered, [fast, { ...fast, profile: "work" }, explicit], active)
  expect(duplicate.filter(row => row.recentSelection).map(row => pickModelOption(offered, row, active))).toEqual([{ ...fast, profile: "work" }, explicit])
})

test("named profiles use only their own variants, and disabled provider defaults require an explicit profile", () => {
  const catalog = readCatalog({ agents: [], commands: [], skills: [], references: [], resources: [], defaultModel: null,
    models: [{ providerID: "anthropic", id: "claude", name: "Claude", enabled: false, variants: ["high", "low"], profiles: [
      { name: "work", active: true, variants: ["high"] }, { name: "personal", active: false, variants: ["low"] },
    ] }] })!
  expect(modelSelection(catalog.models, { providerID: "anthropic", id: "claude" })).toMatchObject({ blocked: true })
  expect(modelSelection(catalog.models, { providerID: "anthropic", id: "claude", profile: "work", variant: "high" }).blocked).toBeUndefined()
  expect(modelSelection(catalog.models, { providerID: "anthropic", id: "claude", profile: "personal", variant: "low" }).blocked).toBeUndefined()
  expect(modelSelection(catalog.models, { providerID: "anthropic", id: "claude", profile: "personal", variant: "high" })).toMatchObject({ blocked: true })
  expect(modelSelection(catalog.models, { providerID: "anthropic", id: "claude", profile: "work", variant: "low" })).toMatchObject({ blocked: true })
  const unlisted = readCatalog({ agents: [], commands: [], skills: [], references: [], resources: [], models: [
    { providerID: "openai", id: "gpt", name: "GPT", variants: ["high"], profiles: [{ name: "work", active: true }] },
  ] })!
  expect(modelSelection(unlisted.models, { providerID: "openai", id: "gpt", profile: "work" }).blocked).toBeUndefined()
  expect(modelSelection(unlisted.models, { providerID: "openai", id: "gpt", profile: "work", variant: "high" }).blocked).toBe(true)
})

test("missing-profile recovery takes precedence over stale effort while valid profiles report unsupported effort", () => {
  const models: ModelOption[] = [{ providerID: "openai", id: "gpt", name: "GPT", enabled: false, variants: ["high", "low"], profiles: [
    { name: "work", active: true, variants: ["high"] },
  ] }]
  expect(modelSelection(models, { providerID: "openai", id: "gpt", profile: "removed", variant: "high" }).warning).toContain("Profile removed is not offered")
  expect(modelSelection(models, { providerID: "openai", id: "gpt", profile: "work", variant: "low" }).warning).toContain("Saved effort low is not offered by profile work")
})

test("Grok 4.7 retains every reported subscription effort in the model picker", () => {
  const variants = ["low", "medium", "high", "xhigh"]
  const identity = { providerID: "grok", id: "grok-4.7" }
  const catalog = readCatalog({ agents: [], commands: [], skills: [], references: [], resources: [], models: [
    { ...identity, name: "Grok 4.7", enabled: true, variants, profiles: [{ name: "work", active: true, variants }] },
  ] })!
  expect(catalog.models[0]?.variants).toEqual(variants)
  for (const variant of variants) {
    const model = { ...identity, profile: "work", variant }
    expect(modelSelection(catalog.models, model)).toEqual({ model })
  }
  expect(modelSelection(catalog.models, { ...identity, profile: "work", variant: "max" }).blocked).toBe(true)
})

test("Antigravity ACP variant-only models require an offered effort rather than a named profile", () => {
  const agModels: ModelOption[] = [
    { providerID: "antigravity", providerName: "Antigravity", id: "gemini-4-neon", name: "Gemini 4 Neon", enabled: false, variants: ["low", "medium", "high"] },
    { providerID: "antigravity", providerName: "Antigravity", id: "solo", name: "Solo", enabled: true, variants: [] },
  ]
  expect(modelSelection(agModels, { providerID: "antigravity", id: "gemini-4-neon", variant: "medium" })).toEqual({
    model: { providerID: "antigravity", id: "gemini-4-neon", variant: "medium" },
  })
  const missingVariant = modelSelection(agModels, { providerID: "antigravity", id: "gemini-4-neon" })
  expect(missingVariant.blocked).toBe(true)
  expect(missingVariant.warning).not.toContain("named profile")
  expect(modelSelection(agModels, { providerID: "antigravity", id: "solo" })).toEqual({
    model: { providerID: "antigravity", id: "solo" },
  })
  expect(defaultVariantForModel(agModels[0]!, undefined)).toBe("medium")
  expect(defaultVariantForModel({ ...agModels[0]!, variants: ["low", "high"] }, undefined)).toBe("high")
  expect(defaultVariantForModel(agModels[0]!, undefined, "low")).toBe("low")
  expect(defaultVariantForModel(agModels[1]!, undefined)).toBeUndefined()
  expect(defaultVariantForModel({ providerID: "openai", id: "gpt", name: "GPT", variants: ["low", "high"] }, undefined)).toBeUndefined()
})

test("pending model selections are fenced by connection device and generation", () => {
  const target = { sessionID: "ses_same" }
  expect(modelSelectionKey(target, "dev_a", 2)).toBe(modelSelectionKey(target, "dev_a", 2))
  expect(modelSelectionKey(target, "dev_a", 2)).not.toBe(modelSelectionKey(target, "dev_b", 2))
  expect(modelSelectionKey(target, "dev_a", 2)).not.toBe(modelSelectionKey(target, "dev_a", 3))
  expect(modelSelectionKey(undefined, "dev_a", 2)).toBeUndefined()
})

test("model rows show available recents once before the selected provider and stable remaining provider groups", () => {
  const catalog = [
    { providerID: "openrouter", id: "router-a", name: "Router A", variants: [] },
    { providerID: "openai", id: "gpt-a", name: "GPT A", variants: [] },
    { providerID: "anthropic", id: "claude-a", name: "Claude A", variants: [] },
    { providerID: "openai", id: "gpt-b", name: "GPT B", variants: [] },
    { providerID: "openai", id: "gpt-b-fast", name: "GPT B Fast", variants: [], speed: { base: "gpt-b", tier: "fast" } },
  ] satisfies ModelOption[]
  expect(orderedModelOptions(catalog, [
    { providerID: "openrouter", id: "router-a" },
    { providerID: "openai", id: "gpt-b" },
    { providerID: "openai", id: "gpt-b" },
    { providerID: "missing", id: "gone" },
  ], { providerID: "openai", id: "gpt-a" }).map((item) => item.id)).toEqual([
    "router-a", "gpt-b", "gpt-a", "claude-a",
  ])
  expect(orderedModelOptions(catalog, [], { providerID: "missing", id: "gone" }).map((item) => item.id)).toEqual([
    "claude-a", "gpt-a", "gpt-b", "router-a",
  ])
  expect(orderedModelOptions(catalog, [{ providerID: "openai", id: "gpt-a", profile: "work" }, { providerID: "openai", id: "gpt-a", profile: "personal" }], undefined).map((item) => item.id).slice(0, 2)).toEqual(["gpt-a", "gpt-a"])
})

test("speed families collapse recent identities while preserving their exact selection", () => {
  const catalog = [
    { providerID: "p", id: "base", name: "Atlas", variants: ["high"] },
    { providerID: "p", id: "accelerated", name: "Atlas Fast", variants: ["high"], speed: { base: "base", tier: "fast" }, profiles: [{ name: "work", active: true, variants: ["high"] }] },
    { providerID: "p", id: "orphan-a", name: "Nova Fast", variants: [], speed: { base: "missing", tier: "fast" } },
    { providerID: "p", id: "orphan-b", name: "Nova Ultrafast", variants: [], speed: { base: "missing", tier: "ultrafast" } },
    { providerID: "p", id: "untyped-fast", name: "Untyped Fast", variants: [] },
  ] satisfies ModelOption[]
  const recent = { providerID: "p", id: "accelerated", variant: "high", profile: "work" }
  const rows = orderedModelOptions(catalog, [recent, { providerID: "p", id: "base", profile: "work" }, { providerID: "p", id: "orphan-b" }], undefined)
  expect(rows.map((item) => item.name)).toEqual(["Atlas", "Nova", "Untyped Fast"])
  expect(rows[0]?.recentSelection).toEqual(recent)
  expect(pickModelOption(catalog, rows[0]!, undefined)).toEqual(recent)
  expect(pickModelOption(catalog, { ...rows[0]!, recentSelection: { providerID: "p", id: "accelerated", profile: "work" } }, undefined, (model) => model.id === "accelerated" ? "high" : undefined)).toEqual(recent)
  expect(rows[1]?.recentSelection?.id).toBe("orphan-b")
  expect(modelSpeeds(catalog, { providerID: "p", id: "orphan-b" })?.base.name).toBe("Nova")
  expect(switchModelSpeed(catalog, { providerID: "p", id: "base", variant: "high" }, "fast")).toEqual({ providerID: "p", id: "accelerated", variant: "high" })
})

test("effort levels map known variants exactly and unknown variants to one deterministic fallback", () => {
  expect(["none", "minimal", "low", "medium", "high", "xhigh", "max", "CUSTOM"].map((variant) => effortLevel(variant))).toEqual(["none", "minimal", "low", "medium", "high", "xhigh", "max", "fallback"])
})

test("effort presentation maps recognized levels and keeps unknown or prefixed labels verbatim", () => {
  expect(["none", "minimal", "low", "medium", "high", "xhigh", "extra high", "max", "default"].map((variant) => effortLabel(variant)))
    .toEqual(["None", "Minimal", "Low", "Medium", "High", "Extra High", "Extra High", "Max", "Default"])
  expect(effortLabel("GPT-6 Sol Low")).toBe("GPT-6 Sol Low")
  expect(effortLabel("experimental")).toBe("experimental")
  expect(["constructor", "__proto__", "toString"].map((variant) => effortLabel(variant))).toEqual(["constructor", "__proto__", "toString"])
  expect(orderedVariants(["xhigh", "low", "high", "medium"])).toEqual(["low", "medium", "high", "xhigh"])
  expect(effortLevel("extra high")).toBe("xhigh")
  expect(submission("Use original", [], undefined, "steer", undefined, { providerID: "openai", id: "gpt-6-sol", variant: "high" })).toMatchObject({ input: { model: { variant: "high" } } })
})

const catalog: CatalogView = {
  status: "ready", agents: [
    { id: "gsd", name: "GSD", mode: "primary", hidden: false },
    { id: "reviewer", name: "Reviewer", mode: "subagent", hidden: false },
    { id: "btw", name: "BTW", mode: "subagent", hidden: false },
    { id: "secret", name: "Secret", mode: "subagent", hidden: true },
    { id: "decision", name: "Decision", mode: "subagent", hidden: true },
  ], models: [], commands: [{ name: "plan", description: "Plan work" }],
  skills: [{ id: "research", name: "Research", slash: true }, { id: "audit", name: "Audit", slash: false }],
  references: [{ name: "guide", uri: "file:///guide" }], resources: [{ name: "docs", uri: "mcp://docs" }],
}

describe("composer input semantics", () => {
  test("orders reasoning stops by intensity while retaining unknown catalog order", () => {
    expect(orderedVariants(["max", "custom-b", "low", "xhigh", "none", "custom-a", "medium", "minimal", "high"])).toEqual(["none", "minimal", "low", "medium", "high", "xhigh", "max", "custom-b", "custom-a"])
  })
  test("returns the full ranked catalog for bare skill and command triggers", () => {
    const large = { ...catalog, skills: Array.from({ length: 63 }, (_, index) => ({ id: `skill-${index}`, name: `Skill ${index}`, slash: true })), commands: Array.from({ length: 24 }, (_, index) => ({ name: `command-${index}` })) }
    expect(optionsForTrigger("$", "", large, [])).toHaveLength(63)
    const commands = optionsForTrigger("/", "", large, [])
    expect(commands).toHaveLength(97)
    expect(commands.map((option) => option.label)).toEqual(expect.arrayContaining(["/always-ask", "/approve-for-me", "/auto", "/sandbox"]))
    expect(commands.map((option) => option.label)).not.toContain("/yolo")
    expect(commands.map(option => option.label)).toContain("/defer")
    expect(commands.map(option => option.label)).not.toContain("/sleep")
    expect(commands.map(option => option.label)).not.toContain("/wake")
  })
  test("does not offer the obsolete Dots slash action", () => {
    expect(optionsForTrigger("/", "dots", catalog, []).map((option) => option.label)).not.toContain("/dots")
  })
  test("detects a trigger adjacent to the caret without matching prose or later text", () => {
    expect(triggerAt("/pla", 4)).toEqual({ trigger: "/", start: 0, query: "pla" })
    expect(triggerAt("hello @rev later", 10)).toEqual({ trigger: "@", start: 6, query: "rev" })
    expect(triggerAt("word/plan", 9)).toBeUndefined()
    expect(triggerAt("$audit #rev", 11)).toEqual({ trigger: "#", start: 7, query: "rev" })
  })

  test("sources slash commands and skills, references/agents/resources/files, and name-filtered #", () => {
    expect(optionsForTrigger("/", "pla", catalog, []).map((item) => item.label)).toEqual(["/plan", "/always-ask", "/approve-for-me", "/auto"])
    expect(optionsForTrigger("/", "res", catalog, []).map((item) => item.label)).toEqual(["/research", "/defer", "/suggest", "/always-ask"])
    expect(optionsForTrigger("@", "", catalog, [{ path: "src/main.ts", uri: "file:///main", kind: "file" }]).map((item) => item.label)).toEqual(["@docs", "@guide", "@reviewer", "@src/main.ts"])
    expect(optionsForTrigger("$", "audit", catalog, []).map((item) => item.label)).toEqual(["$audit"])
    expect(optionsForTrigger("#", "review", catalog, []).map((item) => item.label)).toEqual(["Reviewer"])
    expect(optionsForTrigger("@", "secret", catalog, [])).toEqual([])
    expect(optionsForTrigger("@", "decision", catalog, [])).toEqual([])
  })

  test("tracks mention ranges across edits and drops edited mention text", () => {
    const option = optionsForTrigger("@", "rev", catalog, []).find((item) => item.label === "@reviewer")!
    const inserted = applyMention("hi @rev done", 3, 7, option, [])
    expect(inserted.text).toBe("hi @reviewer done")
    expect(inserted.parts[0]?.mention).toEqual({ start: 3, end: 12, text: "@reviewer" })
    expect(reconcileMentions(inserted.text, "hey hi @reviewer done", inserted.parts)[0]?.mention?.start).toBe(7)
    expect(reconcileMentions(inserted.text, "hi @reviewed done", inserted.parts)).toEqual([])
    const file = optionsForTrigger("@", "main", catalog, [{ path: "src/main.ts", uri: "file:///main", kind: "file" }])[0]!
    const attachment = applyMention("look @main", 5, 10, file, [])
    expect(submission(attachment.text, attachment.parts, catalog, "steer")).toMatchObject({ kind: "prompt", input: { files: [{ uri: "file:///main", name: "src/main.ts", mention: { start: 5, end: 17, text: "@src/main.ts" } }] } })
    expect(reconcileMentions(attachment.text, "look @src/main.tx", attachment.parts)).toEqual([])
  })

  test("routes known commands, retains attachments and typed skill mentions, and passes pending identity", () => {
    const parts = [{ kind: "agent" as const, name: "reviewer", mention: { start: 6, end: 15, text: "@reviewer" } }]
    expect(submission("/plan now", [], catalog, "queue", "gsd", { providerID: "openai", id: "gpt", variant: "high" })).toEqual({ kind: "command", input: { command: "plan", arguments: "now", delivery: "queue", agent: "gsd", model: { providerID: "openai", id: "gpt", variant: "high" } } })
    expect(submission("hello @reviewer $audit", parts, catalog, "steer", "gsd", undefined)).toEqual({ kind: "prompt", input: { text: "hello @reviewer $audit", delivery: "steer", agents: [{ name: "reviewer", mention: { start: 6, end: 15, text: "@reviewer" } }], skills: ["audit"], agent: "gsd" } })
    expect(submission("/research context", [], catalog, "steer")).toEqual({ kind: "skill", input: { skill: "research" } })
    expect(optionsForTrigger("/", "sug", catalog, []).find((item) => item.value === "suggest")?.description).toBe("Suggest your next message")
    expect(optionsForTrigger("/", "sug", catalog, [], false).some((item) => item.value === "suggest")).toBe(false)
    expect(submission("/suggest", [], catalog, "steer")).toEqual({ kind: "suggest", input: {} })
    expect(submission("/suggest  next step", [], catalog, "queue")).toEqual({ kind: "suggest", input: { hint: "next step" } })
    expect(submission("/unknown", [], catalog, "steer")).toEqual({ kind: "prompt", input: { text: "/unknown", delivery: "steer" } })
  })
  test("marks an explicitly reselected profile for a same-reference rebind without changing request shape", () => {
    expect(submission("hello", [], catalog, "steer", undefined, { providerID: "openai", id: "gpt", profile: "work" }, true)).toEqual({
      kind: "prompt", input: { text: "hello", delivery: "steer", model: { providerID: "openai", id: "gpt", profile: "work" }, forceModelSwitch: true },
    })
  })

})

test("suggestions never exceed the space above the composer or the viewport share, and keep a header tall enough to hold Close", () => {
  expect(autocompleteBound(700, 844)).toBe(337)
  expect(autocompleteBound(300, 400)).toBe(160)
  expect(autocompleteBound(220, 900)).toBe(212)
  expect(autocompleteBound(900, 1400)).toBe(360)
  expect(autocompleteBound(90, 200)).toBe(80)
  expect(autocompleteBound(60, 300)).toBe(54)
  expect(autocompleteBound(30, 300)).toBe(54)
})

test("phone suggestions use the visual viewport space above the field up to three quarters of it, with no fixed cap", () => {
  expect(autocompleteBound(700, 844, true)).toBe(633)
  expect(autocompleteBound(300, 400, true)).toBe(292)
  expect(autocompleteBound(260, 380, true)).toBe(252)
  expect(autocompleteBound(260, 380, true)).toBeGreaterThan(autocompleteBound(260, 380))
  expect(autocompleteBound(1300, 1400, true)).toBe(1050)
  expect(autocompleteBound(60, 300, true)).toBe(54)
  expect(autocompleteBound(30, 300, true)).toBe(54)
  expect(autocompleteBound(700, 844, false)).toBe(autocompleteBound(700, 844))
  expect(autocompleteGap(70)).toBe(8)
  expect(autocompleteGap(62)).toBe(8)
  expect(autocompleteGap(58)).toBe(4)
  expect(autocompleteGap(57)).toBe(3)
  expect(autocompleteGap(54)).toBe(0)
  expect(autocompleteGap(30)).toBe(0)
})

test("a dismissed suggestion token stays closed until the token changes or another token is chosen", () => {
  const text = "hello @rev"
  const dismissed = tokenKey(triggerAt(text, text.length)!)
  expect(suggestionTrigger(text, text.length, dismissed)).toBeUndefined()
  expect(suggestionTrigger(text, text.length, undefined)).toEqual({ trigger: "@", start: 6, query: "rev" })
  expect(suggestionTrigger("hello @revi", 11, dismissed)).toEqual({ trigger: "@", start: 6, query: "revi" })
  expect(suggestionTrigger("hello @re", 9, dismissed)).toEqual({ trigger: "@", start: 6, query: "re" })
  expect(suggestionTrigger("@a hello @rev", 2, dismissed)).toEqual({ trigger: "@", start: 0, query: "a" })
  expect(suggestionTrigger("no token", 8, dismissed)).toBeUndefined()
})

describe("catalog reads", () => {
  const target = { sessionID: "ses_1" }
  const entry = (status: CatalogView["status"]): CatalogView => ({ ...catalog, status })
  test("requests a missing catalog only for a target and only while the connection is open", () => {
    expect(needsCatalogRead(target, undefined, true)).toBe(true)
    expect(needsCatalogRead(target, undefined, false)).toBe(false)
    expect(needsCatalogRead(undefined, undefined, true)).toBe(false)
  })
  test("never re-requests an entry that already exists, so a failed read cannot loop", () => {
    expect((["loading", "ready", "unsupported", "error"] as const).map((status) => needsCatalogRead(target, entry(status), true))).toEqual([false, false, false, false])
  })
})

describe("namespaced slash triggers", () => {
  const namespaced: CatalogView = { ...catalog, commands: [{ name: "ui:review", description: "Review a screen" }, { name: "ns:sub:cmd" }, { name: "plan", description: "Plan work" }], skills: [{ id: "ui-design", name: "UI design", slash: true }, { id: "audit", name: "Audit", slash: true }] }
  test("keeps the trigger open while a colon-separated namespace is typed", () => {
    for (const text of ["/ui:", "/ui:rev", "/ns:sub:cmd"]) expect(triggerAt(text, text.length)).toEqual({ trigger: "/", start: 0, query: text.slice(1) })
    expect(suggestionTrigger("/ui:", 4, undefined)?.query).toBe("ui:")
  })
  test("lists every command and skill in the typed namespace, whatever separator they declare", () => {
    expect(optionsForTrigger("/", "ui:", namespaced, []).map((option) => option.label).sort()).toEqual(["/ui-design", "/ui:review"])
    expect(optionsForTrigger("/", "ui:rev", namespaced, []).map((option) => option.label)).toEqual(["/ui:review"])
    expect(optionsForTrigger("/", "ns:sub:", namespaced, []).map((option) => option.label)).toEqual(["/ns:sub:cmd"])
    expect(optionsForTrigger("/", "ns:sub:cmd", namespaced, []).map((option) => option.label)).toEqual(["/ns:sub:cmd"])
    expect(optionsForTrigger("/", "zzz:", namespaced, [])).toEqual([])
  })
  test("inserts the full namespaced name", () => {
    const option = optionsForTrigger("/", "ui:rev", namespaced, [])[0]!
    expect(applyMention("/ui:rev", 0, 7, option, [])).toMatchObject({ text: "/ui:review ", cursor: 11 })
  })
})

test("a saved specialty pin absent from the picker stays exact, blocks sending and names the unavailable model", () => {
  const offered = [{ providerID: "openai", id: "gpt-6.2-sol", name: "GPT-6.2 Sol", variants: ["high"] }]
  const pin = { providerID: "openai", id: "gpt-6.2-sol-healthcare", variant: "high", profile: "work" }
  const result = modelSelection(offered, pin)
  expect(result.model).toEqual(pin)
  expect(result.blocked).toBe(true)
  expect(result.warning).toContain("gpt-6.2-sol-healthcare")
  expect(result.warning).toContain("Choose another model")
  expect(switchModelSpeed(offered, pin, "fast")).toBeUndefined()
  expect(orderedModelOptions(offered, [pin], pin).map((item) => item.id)).toEqual(["gpt-6.2-sol"])
})

test("catalog loading never suppresses local slash suggestions or independent workspace file matches", () => {
  const loading = { ...catalog, status: "loading" } as const
  const names = optionsForTrigger("/", "", loading, []).map(option => option.label)
  expect(names).toContain("/compact")
  expect(names).not.toContain("/plan")
  expect(optionsForTrigger("/", "", undefined, [], false).map(option => option.label)).not.toContain("/compact")
  const files = [{ path: "src/main.ts", uri: "file:///main", kind: "file" }] as const
  expect(optionsForTrigger("@", "main", undefined, files).map(option => option.label)).toEqual(["@src/main.ts"])
})

test("instant slash routes keep unresolved commands out of prompts", () => {
  for (const source of [undefined, { ...catalog, status: "loading" as const }, { ...catalog, status: "error" as const }]) {
    expect(optionsForTrigger("/", "goal", source, [])[0]?.value).toBe("goal")
    expect(submission("/goal ship\nnow", [], source, "queue")).toEqual({ kind: "goal", input: { goal: "ship\nnow" } })
    expect(submission("/tmp/a.txt", [], source, "queue").kind).toBe("prompt")
    expect(submission("/dev:xxxx ship now", [], source, "queue").kind).toBe("invalid")
    expect(submission("/plan now", [], source, "queue").kind).toBe("invalid")
  }
  expect(submission("/missing now", [], catalog, "queue").kind).toBe("prompt")
})

test("partial command discovery is independent of skills and preserves argument bytes and selection", () => {
  const partial: CatalogView = { ...catalog, status: "loading", commandStatus: "ready", commands: [{ name: "dev:xxxx" }] }
  const model = { providerID: "fixture", id: "fast", variant: "high" }
  const file = { kind: "file", uri: "file:///spec", name: "spec", mention: { start: 10, end: 15, text: "@spec" } } as const
  for (const status of ["loading", "error"] as const) {
    const view = { ...partial, status }
    expect(optionsForTrigger("/", "dev:", view, []).map(item => item.value)).toEqual(["dev:xxxx"])
    expect(submission("/dev:xxxx @spec  ship\nnext", [file], view, "queue", "builder", model)).toEqual({ kind: "command", input: {
      command: "dev:xxxx", arguments: "@spec  ship\nnext", files: [{ uri: file.uri, name: file.name, mention: file.mention }], delivery: "queue", agent: "builder", model,
    } })
    expect(submission("/research", [], view, "queue").kind).toBe("invalid")
    expect(submission("/goal fix", [], view, "queue").kind).toBe("goal")
    expect(submission("//dev:xxxx", [], view, "queue").kind).toBe("prompt")
  }
  expect(submission("/research", [], catalog, "queue").kind).toBe("skill")
  expect(submission("/research", [], { ...catalog, commands: [{ name: "research" }] }, "queue").kind).toBe("command")
})

test("instant slash filtering and cached selector ranking fit their local budgets", () => {
  const commands = Array.from({ length: 1000 }, (_, index) => ({ name: `dev:task-${index}`, description: `Inspect task ${index}` }))
  const skills = Array.from({ length: 1000 }, (_, index) => ({ id: `review-${index}`, name: `Reviewer ${index}`, slash: true }))
  const models = Array.from({ length: 1000 }, (_, index) => ({ providerID: `source-${index % 10}`, id: `m-${index}`, name: `Model ${index}`, variants: ["low", "high"] }))
  const source = { ...catalog, commands, skills, models }
  const sample = (read: () => number, size: number) => Array.from({ length: 21 }, () => {
    const started = performance.now()
    const count = read()
    const elapsed = performance.now() - started
    expect(count).toBe(size)
    return elapsed
  }).sort((a, b) => a - b)[19]!
  const filter = sample(() => optionsForTrigger("/", "dev:task-999", source, []).length, 1)
  const selector = sample(() => orderedModelOptions(models, [models[5]!], models[0]).length, models.length)
  console.info(`Local p95: slash ${filter.toFixed(2)} ms; cached selector ${selector.toFixed(2)} ms`)
  expect(filter).toBeLessThan(16)
  expect(selector).toBeLessThan(50)
})

describe("draft revisions", () => {
  test("accepting A keeps B typed after sending A and clears an untouched A", () => {
    const drafts = createDraftRevisions()
    const sentA = drafts.capture("ses_a")
    drafts.edit("ses_a")
    expect(sentA()).toBe(false)
    expect(drafts.capture("ses_a")()).toBe(true)
  })

  test("editing back to identical text still counts as a newer revision", () => {
    const drafts = createDraftRevisions()
    const sentA = drafts.capture("ses_a")
    drafts.edit("ses_a")
    drafts.edit("ses_a")
    expect(sentA()).toBe(false)
  })

  test("a rejected send releases nothing and a later send of the same text is its own revision", () => {
    const drafts = createDraftRevisions()
    const rejected = drafts.capture("ses_a")
    const resent = drafts.capture("ses_a")
    expect(rejected()).toBe(true)
    drafts.edit("ses_a")
    expect(resent()).toBe(false)
  })

  test("edits in another Session never invalidate the acknowledged Session", () => {
    const drafts = createDraftRevisions()
    const sentA = drafts.capture("ses_a")
    drafts.edit("ses_b")
    expect(sentA()).toBe(true)
  })
})

test("the voice route names the selected machine by its alias, else its name, and none when unselected", () => {
  const devices = [{ id: "dev_1", name: "studio-mac", alias: "Studio Mac" }, { id: "dev_2", name: "office-linux" }]
  expect(selectedMachineName(devices, "dev_1")).toBe("Studio Mac")
  expect(selectedMachineName(devices, "dev_2")).toBe("office-linux")
  expect(selectedMachineName(devices, undefined)).toBeUndefined()
  expect(selectedMachineName(devices, "dev_3")).toBeUndefined()
})

describe("caret after an acknowledged send", () => {
  test("B typed after sending A keeps its caret, and a cleared draft moves the caret to the start", () => {
    expect(settledCursor("B in progress", 4)).toBe(4)
    expect(settledCursor("", 9)).toBe(0)
    expect(settledCursor("short", 40)).toBe(5)
  })
})

describe("selection slots", () => {
  test("a Session's caret and selection come back after another Session was edited, clamped to the draft that is there now", () => {
    const slots = createSelectionSlots()
    slots.park("ses_a", 2, 7, "backward")
    slots.park("ses_b", 1, 1)
    expect(slots.recall("ses_a", "Draft B notes")).toEqual({ start: 2, end: 7, direction: "backward" })
    expect(slots.recall("ses_a", "Dr")).toEqual({ start: 2, end: 2, direction: "backward" })
    expect(slots.recall("ses_a", "")).toEqual({ start: 0, end: 0, direction: "backward" })
    expect(slots.recall("ses_b", "x")).toEqual({ start: 1, end: 1, direction: "none" })
    expect(slots.recall("ses_c", "text")).toBeUndefined()
  })
})

test("the next message uses the Session model, else its agent's, else the Location default, also after the agent changes", () => {
  const model = (id: string) => ({ providerID: "fixture", id })
  const catalog = { defaultModel: model("default"), agents: [
    { id: "build", name: "Build", mode: "primary" as const, hidden: false, model: model("agent") },
    { id: "plain", name: "Plain", mode: "primary" as const, hidden: false },
  ] }
  expect(nextMessageModel({ agent: "build", model: model("own") }, catalog)?.id).toBe("own")
  expect(nextMessageModel({ agent: "build" }, catalog)?.id).toBe("agent")
  expect(nextMessageModel({ agent: "plain" }, catalog)?.id).toBe("default")
  expect(nextMessageModel({}, catalog)?.id).toBe("default")
})

test("the persistent variant is named and listed after the strongest effort", () => {
  expect(effortLabel("persistent")).toBe("Persistent")
  expect(orderedVariants(["persistent", "max", "low"])).toEqual(["low", "max", "persistent"])
})
