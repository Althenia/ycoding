import type { RemoteTransportRequest } from "../../../shared/src/remote/transport"

export type McpServerState = "connected" | "pending" | "disabled" | "failed" | "needs_auth" | "needs_client_registration"
export type McpServerRow = { readonly name: string; readonly status: McpServerState; readonly error?: string }
export type McpServerDraft = {
  readonly name: string
  readonly url: string
  readonly secrets: string
}
export type McpServerAddition = { readonly server: string; readonly config: Readonly<Record<string, unknown>> }

export const emptyMcpDraft: McpServerDraft = { name: "", url: "", secrets: "" }
export const mcpStatusWord: Readonly<Record<McpServerState, string>> = {
  connected: "Connected",
  pending: "Connecting",
  disabled: "Disconnected",
  failed: "Failed",
  needs_auth: "Sign-in needed on the machine",
  needs_client_registration: "Client registration needed",
}

export type McpTemplate = { readonly server: string; readonly name: string; readonly uriTemplate: string; readonly description?: string }

export function readMcpTemplates(value: unknown): readonly McpTemplate[] | undefined {
  const data: unknown = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
  const templates: unknown = typeof data === "object" && data !== null ? Reflect.get(data, "templates") : undefined
  if (!Array.isArray(templates)) return undefined
  return templates.flatMap((item: unknown) => {
    if (typeof item !== "object" || item === null) return []
    const server: unknown = Reflect.get(item, "server")
    const name: unknown = Reflect.get(item, "name")
    const uriTemplate: unknown = Reflect.get(item, "uriTemplate")
    const description: unknown = Reflect.get(item, "description")
    if (typeof server !== "string" || typeof name !== "string" || typeof uriTemplate !== "string") return []
    return [{ server, name, uriTemplate, ...(typeof description === "string" ? { description } : {}) }]
  })
}

export function mcpTemplateLine(row: McpServerRow, templates: readonly McpTemplate[] | "unread" | undefined) {
  if (row.status !== "connected") return "Resource templates are listed once it is connected"
  if (templates === undefined) return "Reading resource templates…"
  if (templates === "unread") return "Resource templates could not be read"
  const count = templates.filter((template) => template.server === row.name).length
  if (count === 0) return "No resource templates"
  return count === 1 ? "1 resource template" : `${count} resource templates`
}

export function mcpRequest(target: RemoteTransportRequest, input?: Readonly<Record<string, unknown>>): RemoteTransportRequest {
  return { ...target, input: input ?? {} }
}

export function readMcpServers(value: unknown): readonly McpServerRow[] | undefined {
  const data: unknown = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
  if (!Array.isArray(data)) return undefined
  return data.flatMap((item: unknown) => {
    if (typeof item !== "object" || item === null) return []
    const name: unknown = Reflect.get(item, "name")
    const status: unknown = Reflect.get(item, "status")
    if (typeof name !== "string" || typeof status !== "object" || status === null) return []
    const state: unknown = Reflect.get(status, "status")
    const error: unknown = Reflect.get(status, "error")
    if (typeof state !== "string" || !(state in mcpStatusWord)) return []
    return [{ name, status: state as McpServerState, ...(typeof error === "string" ? { error } : {}) }]
  })
}

const lines = (text: string) => text.split("\n").map((line) => line.trim()).filter(Boolean)

export function mcpAddition(draft: McpServerDraft): McpServerAddition | string {
  const server = draft.name.trim()
  if (!server) return "Name the server."
  const pairs = lines(draft.secrets).map((line) => {
    const at = line.indexOf(":")
    return at > 0 ? [line.slice(0, at).trim(), line.slice(at + 1).trim()] as const : undefined
  })
  if (pairs.some((pair) => !pair)) return "Write each entry as name: value."
  const secrets = pairs.length ? Object.fromEntries(pairs.filter((pair) => pair !== undefined)) : undefined
  const address = draft.url.trim()
  if (!address.includes("://") && /\s|^[./~]/.test(address)) return "A server that runs a command must be added on the machine itself. Nothing was sent."
  const url = URL.canParse(address) ? new URL(address) : undefined
  if (!url) return "Enter a complete HTTPS address."
  if (url.protocol !== "https:") return "Use an HTTPS address."
  if (url.username || url.password) return "Remove the user name and password from the address."
  return { server, config: { type: "remote", url: address, ...(secrets ? { headers: secrets } : {}) } }
}
