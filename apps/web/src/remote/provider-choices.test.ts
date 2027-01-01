import { expect, test } from "bun:test"
import { customEndpointChoice, isBuiltInProvider, providerChoices } from "@ycoding-ai/remote"

const kept = ["openai", "anthropic", "openrouter", "google", "grok"] as const
const retired = [
  "agy",
  "alibaba",
  "amazon-bedrock",
  "azure",
  "azure-cognitive-services",
  "cerebras",
  "cloudflare-ai-gateway",
  "cloudflare-workers-ai",
  "cohere",
  "cursor",
  "deepinfra",
  "gateway",
  "github-copilot",
  "gitlab",
  "google-vertex",
  "google-vertex-anthropic",
  "groq",
  "kilo",
  "llmgateway",
  "meta",
  "mistral",
  "muse",
  "nvidia",
  "opencode",
  "opencode-go",
  "perplexity",
  "runpod",
  "sap-ai-core",
  "snowflake-cortex",
  "togetherai",
  "vercel",
  "venice",
  "xai",
  "zai",
  "zai-coding-plan",
  "zenmux",
] as const

test("auth choices exclude all 36 retired IDs and CLI-only Antigravity while keeping supported providers", () => {
  const items = [
    ...kept.map((id) => ({ id, name: id })),
    ...retired.flatMap((id) => [
      { id, name: id },
      { id: id.toUpperCase(), name: id.toUpperCase() },
    ]),
    { id: "antigravity", name: "Antigravity" },
    { id: "AntiGravity", name: "AntiGravity" },
    { id: "ANTIGRAVITY", name: "ANTIGRAVITY" },
    { id: "custom-openai", name: "Team endpoint" },
  ]
  const choices = providerChoices(items)
  expect(choices.builtIn.map((item) => [item.id, item.name])).toEqual([
    ["openai", "OpenAI"],
    ["anthropic", "Claude"],
    ["openrouter", "OpenRouter"],
    ["grok", "Grok"],
  ])
  expect(choices.custom.map((item) => item.id)).toEqual(["google", "custom-openai"])
  expect(isBuiltInProvider("openai")).toBe(true)
  expect(isBuiltInProvider("anthropic")).toBe(true)
  expect(isBuiltInProvider("openrouter")).toBe(true)
  expect(isBuiltInProvider("grok")).toBe(true)
  expect(isBuiltInProvider("xai")).toBe(false)
  expect(isBuiltInProvider("antigravity")).toBe(false)
  expect(isBuiltInProvider("cursor")).toBe(false)
  expect(customEndpointChoice).toEqual({
    id: "custom-openai-endpoint",
    name: "Custom OpenAI-compatible Endpoint",
  })
})
