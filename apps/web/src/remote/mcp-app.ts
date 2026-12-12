export type AppView = { resourceUri: string; html: string; tool: string; input: unknown; output: unknown }

export function isAppView(value: unknown): value is AppView {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false
  const item = value as Record<string, unknown>
  return typeof item.resourceUri === "string" && item.resourceUri.length > 0 && item.resourceUri.length <= 2048 &&
    typeof item.html === "string" && new TextEncoder().encode(item.html).byteLength <= 262_144 &&
    typeof item.tool === "string" && jsonValue(item.input) && jsonValue(item.output)
}

function jsonValue(value: unknown): boolean {
  if (value === null || typeof value === "string" || typeof value === "boolean") return true
  if (typeof value === "number") return Number.isFinite(value)
  if (Array.isArray(value)) return value.every(jsonValue)
  return typeof value === "object" && value !== null && Object.values(value).every(jsonValue)
}
