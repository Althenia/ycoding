import { parseDeviceAliasRequest, type DeviceAliasResponse, type CreateEnrollmentResponse, type MeResponse, type PendingEnrollment, type RemoteDeviceInfo, type PushKeyResponse, type PushRegistration } from "@ycoding-ai/remote"

type RemoteHttpFailureReason = "http" | "unexpected-body" | "network"

export type RemoteHttpResult<T> =
  | { readonly ok: true; readonly value: T }
  | {
      readonly ok: false
      readonly status: number
      readonly message: string
      readonly kind: RemoteHttpFailureReason
    }

export type RemoteHttp = {
  readonly me: () => Promise<RemoteHttpResult<MeResponse>>
  readonly devices: () => Promise<RemoteHttpResult<readonly RemoteDeviceInfo[]>>
  readonly setDeviceAlias: (deviceID: string, alias: string | null) => Promise<RemoteHttpResult<DeviceAliasResponse>>
  readonly enrollments: () => Promise<RemoteHttpResult<readonly PendingEnrollment[]>>
  readonly createEnrollment: (replaces?: string) => Promise<RemoteHttpResult<CreateEnrollmentResponse>>
  readonly revokeEnrollment: (enrollmentID: string) => Promise<RemoteHttpResult<void>>
  readonly revokeDevice: (deviceID: string) => Promise<RemoteHttpResult<void>>
  readonly removeRevokedDevices: (deviceID?: string) => Promise<RemoteHttpResult<void>>
  readonly logout: () => Promise<RemoteHttpResult<void>>
}

export type RemoteHttpOptions = {
  /** Absolute or same-origin base. Empty string keeps same-origin requests relative. */
  readonly baseURL?: string
  readonly fetch?: typeof fetch
}

/** The OAuth providers the relay accepts, in the order the sign-in screen offers them. */
export const SIGN_IN_PROVIDERS = [{ id: "google", label: "Continue in browser", name: "Google" }] as const

export function createInviteHttp(options: RemoteHttpOptions = {}) {
  const base = options.baseURL ?? ""
  const send = options.fetch ?? globalThis.fetch
  const request = async (path: string, body: unknown): Promise<RemoteHttpResult<unknown>> => {
    try {
      const response = await send(`${base}${path}`, { method: "POST", credentials: "same-origin",
        headers: { "content-type": "application/json" }, body: JSON.stringify(body) })
      if (!response.ok) return failure(response.status, await errorMessage(response), "http")
      return { ok: true, value: response.status === 204 ? undefined : await readJson(response) }
    } catch (cause) {
      return failure(0, cause instanceof Error ? cause.message : "The request could not be sent", "network")
    }
  }
  return {
    async redeem(token: string): Promise<RemoteHttpResult<{ readonly accessKey: string }>> {
      const result = await request("/api/auth/invite", { token })
      if (!result.ok) return result
      if (!isRecord(result.value) || typeof result.value.accessKey !== "string")
        return failure(201, "The response was not an API document", "unexpected-body")
      return { ok: true, value: { accessKey: result.value.accessKey } }
    },
    async signIn(accessKey: string): Promise<RemoteHttpResult<void>> {
      const result = await request("/api/auth/key", { accessKey })
      return result.ok ? { ok: true, value: undefined } : result
    },
  }
}

export type SignInProvider = (typeof SIGN_IN_PROVIDERS)[number]["id"]

/** Same-origin sign-in entry point for one provider. `redirectAfter` must begin with `/remote`. */
export function signInURL(provider: SignInProvider, redirectAfter: string, baseURL = ""): string {
  const target = redirectAfter.startsWith("/remote") ? redirectAfter : "/remote"
  return `${baseURL}/api/auth/${provider}/start?redirect_after=${encodeURIComponent(target)}`
}

export function createRemoteHttp(options: RemoteHttpOptions = {}): RemoteHttp {
  const base = options.baseURL ?? ""
  const request = options.fetch ?? globalThis.fetch
  const send = (input: string, init?: RequestInit) => request(`${base}${input}`, { credentials: "same-origin", ...init })

  const json = async <T>(
    input: string,
    init?: RequestInit,
    read?: (payload: unknown, status: number) => T | undefined,
  ): Promise<RemoteHttpResult<T>> => {
    try {
      const response = await send(input, init)
      if (!response.ok) return failure<T>(response.status, await errorMessage(response), "http")
      const payload = await readJson(response)
      if (read === undefined) return { ok: true, value: undefined as T }
      const value = read(payload, response.status)
      return value === undefined
        ? failure<T>(response.status, "The response was not an API document", "unexpected-body")
        : { ok: true, value }
    } catch (cause) {
      return failure<T>(0, cause instanceof Error ? cause.message : "The request could not be sent", "network")
    }
  }

  return {
    me: () => json<MeResponse>("/api/me?relay=5", undefined, readMe),
    devices: () => json<readonly RemoteDeviceInfo[]>("/api/devices?relay=5", undefined, readDevices),
    setDeviceAlias: (deviceID, alias) => json<DeviceAliasResponse>(`/api/devices/${encodeURIComponent(deviceID)}/alias`, {
      method: "PATCH", headers: { "content-type": "application/json" }, body: JSON.stringify({ alias }),
    }, (payload) => {
      if (!isRecord(payload) || payload.deviceID !== deviceID) return undefined
      const parsed = parseDeviceAliasRequest({ alias: payload.alias })
      return parsed.ok && parsed.value.alias === payload.alias ? { deviceID, alias: parsed.value.alias } : undefined
    }),
    enrollments: () => json<readonly PendingEnrollment[]>("/api/devices/enrollments", undefined, readPendingEnrollments),
    createEnrollment: (replaces) =>
      json<CreateEnrollmentResponse>(replaces === undefined ? "/api/devices/enrollments" : `/api/devices/enrollments/${encodeURIComponent(replaces)}/replace`,
        { method: "POST" }, readEnrollment),
    revokeEnrollment: (enrollmentID) =>
      json<void>(`/api/devices/enrollments/${encodeURIComponent(enrollmentID)}/revoke`, { method: "POST" }),
    revokeDevice: (deviceID) =>
      json<void>(`/api/devices/${encodeURIComponent(deviceID)}/revoke`, { method: "POST" }),
    removeRevokedDevices: (deviceID) =>
      json<void>(deviceID === undefined ? "/api/devices/revoked" : `/api/devices/${encodeURIComponent(deviceID)}`, { method: "DELETE" }),
    logout: async () => {
      const result = await json("/api/auth/logout", { method: "POST" }, (payload, status) =>
        status === 204 || isRecord(payload) && payload.signedOut === true ? true : undefined)
      return result.ok ? { ok: true, value: undefined } : result
    },
  }
}

export function createPushHttp(options: RemoteHttpOptions = {}) {
  const base = options.baseURL ?? ""
  const send = options.fetch ?? globalThis.fetch
  const request = async (method: "GET" | "POST" | "DELETE", path: string, body?: unknown): Promise<RemoteHttpResult<unknown>> => {
    try {
      const response = await send(`${base}${path}`,
        { method, credentials: "same-origin", ...(body === undefined ? {} : { headers: { "content-type": "application/json" }, body: JSON.stringify(body) }) })
      if (!response.ok) return failure(response.status, await errorMessage(response), "http")
      return { ok: true, value: path === "/api/push/subscriptions" ? undefined : await readJson(response) }
    } catch (cause) {
      return failure(0, cause instanceof Error ? cause.message : "The request could not be sent", "network")
    }
  }
  return {
    key: async (): Promise<RemoteHttpResult<PushKeyResponse>> => {
      const result = await request("GET", "/api/push/key")
      if (!result.ok) return result
      if (!isRecord(result.value) || typeof result.value.publicKey !== "string" || result.value.publicKey.length === 0)
        return failure(200, "The response was not an API document", "unexpected-body")
      return { ok: true, value: { publicKey: result.value.publicKey, ...(result.value.projectFilters === true ? { projectFilters: true as const } : {}) } }
    },
    subscribe: async (input: PushRegistration): Promise<RemoteHttpResult<void>> => {
      const result = await request("POST", "/api/push/subscriptions", input)
      return result.ok ? { ok: true, value: undefined } : result
    },
    remove: async (endpoint: string): Promise<RemoteHttpResult<void>> => {
      const result = await request("DELETE", "/api/push/subscriptions", { endpoint })
      return result.ok ? { ok: true, value: undefined } : result
    },
  }
}

async function readJson(response: Response): Promise<unknown> {
  if (response.status === 204) return undefined
  try {
    return await response.json()
  } catch {
    return undefined
  }
}

async function errorMessage(response: Response): Promise<string> {
  const payload = await readJson(response)
  if (payload !== undefined && typeof payload === "object" && payload !== null) {
    const error = (payload as { error?: unknown }).error
    if (typeof error === "object" && error !== null) {
      const message = (error as { message?: unknown }).message
      if (typeof message === "string" && message.length > 0) return message
    }
  }
  return `Request failed with status ${response.status}`
}

function failure<T>(
  status: number,
  message: string,
  kind: RemoteHttpFailureReason,
): RemoteHttpResult<T> {
  return { ok: false, status, message, kind }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function readDeviceInfo(value: unknown): RemoteDeviceInfo | undefined {
  if (!isRecord(value)) return undefined
  if (typeof value.id !== "string" || value.id.length === 0) return undefined
  if (typeof value.name !== "string") return undefined
  if (value.status !== "active" && value.status !== "revoked") return undefined
  if (typeof value.online !== "boolean") return undefined
  const alias = value.alias === undefined ? undefined : parseDeviceAliasRequest({ alias: value.alias })
  if (alias !== undefined && (!alias.ok || alias.value.alias !== value.alias)) return undefined
  return {
    id: value.id,
    name: value.name,
    ...(alias?.ok ? { alias: alias.value.alias } : {}),
    createdAt: typeof value.createdAt === "number" ? value.createdAt : 0,
    ...(typeof value.lastSeenAt === "number" ? { lastSeenAt: value.lastSeenAt } : {}),
    ...(typeof value.revokedAt === "number" ? { revokedAt: value.revokedAt } : {}),
    status: value.status,
    online: value.online,
  }
}

function readMe(payload: unknown): MeResponse | undefined {
  if (!isRecord(payload)) return undefined
  const user = payload.user
  const session = payload.session
  if (!isRecord(user) || typeof user.id !== "string") return undefined
  if (!isRecord(session) || typeof session.expiresAt !== "number") return undefined
  const devices = Array.isArray(payload.devices) ? payload.devices : []
  return {
    user: { id: user.id },
    session: { expiresAt: session.expiresAt },
    devices: devices.flatMap((device) => {
      const info = readDeviceInfo(device)
      return info ? [info] : []
    }),
  }
}

function readDevices(payload: unknown): readonly RemoteDeviceInfo[] | undefined {
  if (!isRecord(payload) || !Array.isArray(payload.devices)) return undefined
  return payload.devices.flatMap((device) => {
    const info = readDeviceInfo(device)
    return info ? [info] : []
  })
}

function readPendingEnrollments(payload: unknown): readonly PendingEnrollment[] | undefined {
  if (!isRecord(payload) || !Array.isArray(payload.enrollments)) return undefined
  return payload.enrollments.flatMap((entry) => {
    if (!isRecord(entry)) return []
    const { enrollmentID, createdAt, expiresAt } = entry
    if (typeof enrollmentID !== "string" || enrollmentID.length === 0) return []
    return typeof createdAt === "number" && typeof expiresAt === "number" ? [{ enrollmentID, createdAt, expiresAt }] : []
  })
}

function readEnrollment(payload: unknown): CreateEnrollmentResponse | undefined {
  if (!isRecord(payload)) return undefined
  const { enrollmentID, code, expiresAt } = payload
  if (typeof enrollmentID !== "string" || enrollmentID.length === 0) return undefined
  if (typeof code !== "string" || code.length === 0) return undefined
  if (typeof expiresAt !== "number") return undefined
  return { enrollmentID, code, expiresAt }
}
