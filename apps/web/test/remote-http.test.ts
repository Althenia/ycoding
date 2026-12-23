import { describe, expect, test } from "bun:test"
import { SIGN_IN_PROVIDERS, createRemoteHttp, signInURL } from "../src/remote/http"
import { startRelayDouble } from "./relay-double"

describe("signInURL", () => {
  test("offers every supported OAuth provider, Google first", () => {
    expect(SIGN_IN_PROVIDERS.map((provider) => provider.id)).toEqual(["google"])
    expect(SIGN_IN_PROVIDERS[0]?.label).toBe("Continue with Google")
  })

  test("targets the provider's same-origin sign-in entry point with a /remote return path", () => {
    expect(signInURL("google", "/remote/usage")).toBe("/api/auth/google/start?redirect_after=%2Fremote%2Fusage")
  })

  test("falls back to /remote for a return path outside the remote workspace", () => {
    expect(signInURL("google", "https://evil.example/steal")).toBe("/api/auth/google/start?redirect_after=%2Fremote")
  })

  test("supports an explicit base for cross-host development", () => {
    expect(signInURL("google", "/remote", "https://ycoding.althenia.app")).toBe(
      "https://ycoding.althenia.app/api/auth/google/start?redirect_after=%2Fremote",
    )
  })
})

describe("remote HTTP integration", () => {
  test("retains canonical optional aliases in account and device reads without replacing hostnames", async () => {
    const devices = [
      { id: "dev_alias", name: "host.local", alias: "Studio", createdAt: 1, status: "active", online: false },
      { id: "dev_clear", name: "second.local", alias: null, createdAt: 1, status: "active", online: true },
      { id: "dev_plain", name: "third.local", createdAt: 1, status: "active", online: true },
    ] as const
    const paths: string[] = []
    const http = createRemoteHttp({ fetch: Object.assign(async (input: RequestInfo | URL) => {
      const path = typeof input === "string" ? input : input instanceof URL ? input.href : input.url
      paths.push(path)
      return Response.json(new URL(path, "https://relay.test").pathname === "/api/me"
        ? { user: { id: "owner" }, session: { expiresAt: 100 }, devices } : { devices })
    }, { preconnect: () => {} }) })
    const me = await http.me()
    expect(me.ok && me.value.devices).toEqual(devices)
    expect(await http.devices()).toEqual({ ok: true, value: devices })
    expect(paths).toEqual(["/api/me?relay=5", "/api/devices?relay=5"])
  })

  test("updates and clears an alias through the same-origin device endpoint and validates its identity", async () => {
    const requests: { path: string; method?: string; credentials?: RequestCredentials; body: unknown }[] = []
    const http = createRemoteHttp({ fetch: Object.assign(async (input: RequestInfo | URL, init?: RequestInit) => {
      const body: unknown = JSON.parse(String(init?.body))
      requests.push({ path: String(input), method: init?.method, credentials: init?.credentials, body })
      return Response.json({ deviceID: requests.length === 3 ? "dev_other" : "dev_one", alias: requests.length === 2 ? null : "Studio" })
    }, { preconnect: () => {} }) })
    expect(await http.setDeviceAlias("dev_one", "Studio")).toEqual({ ok: true, value: { deviceID: "dev_one", alias: "Studio" } })
    expect(await http.setDeviceAlias("dev_one", null)).toEqual({ ok: true, value: { deviceID: "dev_one", alias: null } })
    expect((await http.setDeviceAlias("dev_one", "Studio")).ok).toBe(false)
    expect(requests.slice(0, 2)).toEqual([
      { path: "/api/devices/dev_one/alias", method: "PATCH", credentials: "same-origin", body: { alias: "Studio" } },
      { path: "/api/devices/dev_one/alias", method: "PATCH", credentials: "same-origin", body: { alias: null } },
    ])
  })

  test("replaces and revokes a pending enrollment code by its ID with same-origin POST", async () => {
    const sent: { readonly url: string; readonly method: string | undefined; readonly credentials: RequestCredentials | undefined; readonly body: BodyInit | null | undefined }[] = []
    const http = createRemoteHttp({ fetch: Object.assign(async (input: RequestInfo | URL, init?: RequestInit) => {
      sent.push({ url: typeof input === "string" ? input : input instanceof URL ? input.href : input.url, method: init?.method, credentials: init?.credentials, body: init?.body })
      if (sent.length === 1) return Response.json({ enrollmentID: "enr_next", code: "AAAA-BBBB-CCCC-DDDD-EEEE", expiresAt: 9 })
      return sent.length === 2 ? new Response(null, { status: 204 })
        : Response.json({ error: { message: "Enrollment code was already used" } }, { status: 409 })
    }, { preconnect: () => {} }) })
    expect(await http.createEnrollment("enr_old")).toEqual({ ok: true, value: { enrollmentID: "enr_next", code: "AAAA-BBBB-CCCC-DDDD-EEEE", expiresAt: 9 } })
    expect(await http.revokeEnrollment("enr_next")).toEqual({ ok: true, value: undefined })
    expect(await http.revokeEnrollment("enr_used")).toEqual({ ok: false, status: 409, message: "Enrollment code was already used", kind: "http" })
    expect(sent).toEqual([
      { url: "/api/devices/enrollments/enr_old/replace", method: "POST", credentials: "same-origin", body: undefined },
      { url: "/api/devices/enrollments/enr_next/revoke", method: "POST", credentials: "same-origin", body: undefined },
      { url: "/api/devices/enrollments/enr_used/revoke", method: "POST", credentials: "same-origin", body: undefined },
    ])
  })

  test("reads pending enrollment codes as ID and times only and rejects a malformed reply", async () => {
    const sent: { readonly url: string; readonly method: string | undefined; readonly credentials: RequestCredentials | undefined }[] = []
    const http = createRemoteHttp({ fetch: Object.assign(async (input: RequestInfo | URL, init?: RequestInit) => {
      sent.push({ url: typeof input === "string" ? input : input instanceof URL ? input.href : input.url, method: init?.method, credentials: init?.credentials })
      return sent.length === 1
        ? Response.json({ enrollments: [{ enrollmentID: "enr_a", createdAt: 1, expiresAt: 9, code: "AAAA" }, { enrollmentID: "", createdAt: 1, expiresAt: 9 }] })
        : Response.json({ devices: [] })
    }, { preconnect: () => {} }) })
    expect(await http.enrollments()).toEqual({ ok: true, value: [{ enrollmentID: "enr_a", createdAt: 1, expiresAt: 9 }] })
    expect((await http.enrollments()).ok).toBe(false)
    expect(sent[0]).toEqual({ url: "/api/devices/enrollments", method: undefined, credentials: "same-origin" })
  })

  test("removes one or all revoked devices with same-origin DELETE and reports refusal", async () => {
    const sent: { readonly url: string; readonly method: string | undefined; readonly credentials: RequestCredentials | undefined }[] = []
    const http = createRemoteHttp({ fetch: Object.assign(async (input: RequestInfo | URL, init?: RequestInit) => {
      sent.push({ url: typeof input === "string" ? input : input instanceof URL ? input.href : input.url, method: init?.method, credentials: init?.credentials })
      return sent.length === 3 ? Response.json({ error: { message: "Revoke this device before removing it" } }, { status: 409 })
        : new Response(null, { status: 204 })
    }, { preconnect: () => {} }) })
    expect(await http.removeRevokedDevices("dev_old")).toEqual({ ok: true, value: undefined })
    expect(await http.removeRevokedDevices()).toEqual({ ok: true, value: undefined })
    expect(await http.removeRevokedDevices("dev_current")).toEqual({ ok: false, status: 409, message: "Revoke this device before removing it", kind: "http" })
    expect(sent).toEqual([
      { url: "/api/devices/dev_old", method: "DELETE", credentials: "same-origin" },
      { url: "/api/devices/revoked", method: "DELETE", credentials: "same-origin" },
      { url: "/api/devices/dev_current", method: "DELETE", credentials: "same-origin" },
    ])
  })

  test("reads owner, session expiry, and devices from /api/me", async () => {
    const relay = await startRelayDouble()
    try {
      const http = createRemoteHttp({ baseURL: relay.httpURL })
      const me = await http.me()
      expect(me.ok).toBe(true)
      if (!me.ok) return
      expect(me.value.user.id).toBe("user_1")
      expect(me.value.session.expiresAt).toBeGreaterThan(0)
      expect(me.value.devices).toEqual([
        { id: "dev_1", name: "Studio Mac", createdAt: 1, status: "active", online: true },
      ])
    } finally {
      await relay.stop()
    }
  })

  test("reports an unauthenticated browser session without throwing", async () => {
    const relay = await startRelayDouble({
      meStatus: 401,
      me: { error: { code: "unauthorized", message: "Sign in required" } },
    })
    try {
      const http = createRemoteHttp({ baseURL: relay.httpURL })
      const me = await http.me()
      expect(me).toEqual({ ok: false, status: 401, message: "Sign in required", kind: "http" })
    } finally {
      await relay.stop()
    }
  })

  test("reads the pinned { devices } list shape", async () => {
    const relay = await startRelayDouble({
      devices: [{ id: "dev_2", name: "Laptop", createdAt: 3, status: "active", online: true }],
    })
    try {
      const devices = await createRemoteHttp({ baseURL: relay.httpURL }).devices()
      expect(devices.ok && devices.value.map((device) => device.id)).toEqual(["dev_2"])
    } finally {
      await relay.stop()
    }
  })

  test("rejects a 200 response that omits the pinned devices key", async () => {
    const relay = await startRelayDouble({ devicesRaw: { data: [{ id: "dev_9", name: "Mini", status: "active" }] } })
    try {
      const devices = await createRemoteHttp({ baseURL: relay.httpURL }).devices()
      expect(devices.ok).toBe(false)
    } finally {
      await relay.stop()
    }
  })

  test("distinguishes a deployment without API routes from a real failure", async () => {
    const relay = await startRelayDouble({ me: "<!doctype html><html></html>", meStatus: 200 })
    try {
      const me = await createRemoteHttp({ baseURL: relay.httpURL }).me()
      expect(me.ok).toBe(false)
      if (me.ok) return
      expect(me.kind).toBe("unexpected-body")
      expect(me.status).toBe(200)
    } finally {
      await relay.stop()
    }
  })

  test("drops malformed device entries instead of trusting them", async () => {
    const relay = await startRelayDouble({
      devices: [
        { id: "dev_ok", name: "Studio Mac", createdAt: 1, status: "active", online: true },
        { id: "dev_missing_status", name: "Broken", createdAt: 1 },
        { name: "No id", createdAt: 1, status: "active", online: true },
      ],
    })
    try {
      const devices = await createRemoteHttp({ baseURL: relay.httpURL }).devices()
      expect(devices.ok && devices.value.map((device) => device.id)).toEqual(["dev_ok"])
    } finally {
      await relay.stop()
    }
  })

  test("mints a one-use enrollment code", async () => {
    const relay = await startRelayDouble()
    try {
      const enrollment = await createRemoteHttp({ baseURL: relay.httpURL }).createEnrollment()
      expect(enrollment.ok).toBe(true)
      if (!enrollment.ok) return
      expect(enrollment.value.code).toMatch(/^[A-Z0-9]{4}(-[A-Z0-9]{4}){4}$/)
      expect(enrollment.value.enrollmentID).toBe("enr_1")
    } finally {
      await relay.stop()
    }
  })

  test("surfaces the server error message for a refused enrollment", async () => {
    const relay = await startRelayDouble({ enrollmentStatus: 403 })
    try {
      const enrollment = await createRemoteHttp({ baseURL: relay.httpURL }).createEnrollment()
      expect(enrollment).toEqual({ ok: false, status: 403, message: "cannot enroll", kind: "http" })
    } finally {
      await relay.stop()
    }
  })

  test("revokes a device and logs out with no response body", async () => {
    const relay = await startRelayDouble()
    try {
      const http = createRemoteHttp({ baseURL: relay.httpURL })
      expect(await http.revokeDevice("dev_1")).toEqual({ ok: true, value: undefined })
      expect(await http.logout()).toEqual({ ok: true, value: undefined })
    } finally {
      await relay.stop()
    }
  })
})
