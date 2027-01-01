const retiredRouteIDs = new Set([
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
])

function isRetiredRouteID(id: string) {
  const normalized = id.toLowerCase()
  return retiredRouteIDs.has(normalized) || (id !== "antigravity" && normalized === "antigravity")
}

const builtInProviders = [
  ["openai", "OpenAI"],
  ["anthropic", "Claude"],
  ["openrouter", "OpenRouter"],
  ["grok", "Grok"],
] as const

export const customEndpointChoice = { id: "custom-openai-endpoint", name: "Custom OpenAI-compatible Endpoint" } as const

export function isBuiltInProvider(id: string) {
  return builtInProviders.some(([provider]) => provider === id)
}

export function providerChoices<T extends { readonly id: string; readonly name: string }>(
  items: readonly T[],
  integrationIDs?: ReadonlySet<string>,
) {
  const offered = items.filter((item) => !isRetiredRouteID(item.id) && (integrationIDs === undefined || integrationIDs.has(item.id)))
  return {
    builtIn: builtInProviders.flatMap(([id, name]) => {
      const item = offered.find((entry) => entry.id === id)
      return item ? [{ ...item, id, name }] : []
    }),
    custom: offered.filter((item) => !isBuiltInProvider(item.id)),
  }
}
