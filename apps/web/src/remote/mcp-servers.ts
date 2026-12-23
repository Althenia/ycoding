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
  const url = URL.canParse(draft.url.trim()) ? new URL(draft.url.trim()) : undefined
  if (!url || url.protocol !== "https:" || url.username || url.password) return "Use an HTTPS address without a user name or password."
  return { server, config: { type: "remote", url: draft.url.trim(), ...(secrets ? { headers: secrets } : {}) } }
}
