export type AppCsp = {
  readonly connectDomains?: readonly string[]
  readonly resourceDomains?: readonly string[]
  readonly frameDomains?: readonly string[]
  readonly baseUriDomains?: readonly string[]
}

export type AppPermissions = {
  readonly camera?: boolean
  readonly microphone?: boolean
  readonly geolocation?: boolean
  readonly clipboardWrite?: boolean
}

export type AppView = {
  readonly resourceUri: string
  readonly html: string
  readonly tool: string
  readonly input: unknown
  readonly output: unknown
  readonly csp?: AppCsp
  readonly permissions?: AppPermissions
  readonly prefersBorder?: boolean
}

export function isAppView(value: unknown): value is AppView {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false
  const item = value as Record<string, unknown>
  return typeof item.resourceUri === "string" && item.resourceUri.length > 0 && item.resourceUri.length <= 2048 &&
    typeof item.html === "string" && new TextEncoder().encode(item.html).byteLength <= 262_144 &&
    typeof item.tool === "string" && jsonValue(item.input) && jsonValue(item.output) &&
    (item.csp === undefined || isAppCsp(item.csp)) &&
    (item.permissions === undefined || isAppPermissions(item.permissions)) &&
    (item.prefersBorder === undefined || typeof item.prefersBorder === "boolean")
}

function isAppCsp(value: unknown): value is AppCsp {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false
  const csp = value as Record<string, unknown>
  return ["connectDomains", "resourceDomains", "frameDomains", "baseUriDomains"].every((key) =>
    csp[key] === undefined || (Array.isArray(csp[key]) && csp[key].every((entry) => typeof entry === "string")),
  )
}

function isAppPermissions(value: unknown): value is AppPermissions {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false
  const permissions = value as Record<string, unknown>
  return ["camera", "microphone", "geolocation", "clipboardWrite"].every((key) =>
    permissions[key] === undefined || typeof permissions[key] === "boolean",
  )
}

export function sanitizeCspDomains(domains?: readonly string[]): string[] {
  if (!domains) return []
  return domains.filter((domain) =>
    domain.length > 0 && domain.length <= 256 &&
    !/[\u0000-\u001f\u007f\s;'",\\]/.test(domain) &&
    /^(?:https?|wss?):\/\/[^\s/]+/.test(domain),
  ).slice(0, 32)
}

export function buildAppCsp(csp?: AppCsp, interactive = true, nonce?: string): string {
  const connect = sanitizeCspDomains(csp?.connectDomains)
  const resource = sanitizeCspDomains(csp?.resourceDomains)
  const frame = sanitizeCspDomains(csp?.frameDomains)
  const baseUri = sanitizeCspDomains(csp?.baseUriDomains)
  const resSuffix = resource.length > 0 ? ` ${resource.join(" ")}` : ""
  if (!interactive && nonce) {
    return [
      "default-src 'none'",
      `script-src 'nonce-${nonce}'`,
      `style-src 'nonce-${nonce}'`,
      `connect-src ${connect.length > 0 ? connect.join(" ") : "'none'"}`,
      "worker-src 'none'",
      "child-src 'none'",
      `frame-src ${frame.length > 0 ? frame.join(" ") : "'none'"}`,
      "object-src 'none'",
      `base-uri ${baseUri.length > 0 ? baseUri.join(" ") : "'none'"}`,
      "form-action 'none'",
    ].join("; ")
  }
  return [
    "default-src 'none'",
    `script-src 'unsafe-inline' 'unsafe-eval'${resSuffix}`,
    `style-src 'unsafe-inline'${resSuffix}`,
    `img-src data: blob:${resSuffix}`,
    `font-src data: blob:${resSuffix}`,
    `media-src data: blob:${resSuffix}`,
    `connect-src ${connect.length > 0 ? connect.join(" ") : "'none'"}`,
    "worker-src 'none'",
    `frame-src ${frame.length > 0 ? frame.join(" ") : "'none'"}`,
    "object-src 'none'",
    `base-uri ${baseUri.length > 0 ? baseUri.join(" ") : "'none'"}`,
    "form-action 'none'",
  ].join("; ")
}

export function buildAppAllow(permissions?: AppPermissions): string | undefined {
  if (!permissions) return undefined
  const items = [
    permissions.camera ? "camera" : undefined,
    permissions.microphone ? "microphone" : undefined,
    permissions.geolocation ? "geolocation" : undefined,
    permissions.clipboardWrite ? "clipboard-write" : undefined,
  ].filter((item): item is string => item !== undefined)
  return items.length > 0 ? items.join("; ") : undefined
}

function jsonValue(value: unknown): boolean {
  if (value === null || typeof value === "string" || typeof value === "boolean") return true
  if (typeof value === "number") return Number.isFinite(value)
  if (Array.isArray(value)) return value.every(jsonValue)
  return typeof value === "object" && value !== null && Object.values(value).every(jsonValue)
}
