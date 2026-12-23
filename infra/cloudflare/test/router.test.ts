import { describe, expect, spyOn, test } from "bun:test"
import { browserSessionTtlMs, createAuthService } from "../src/auth/service"
import { parseAllowedEmails } from "../src/auth/allowlist"
import { boundedCleanupInterval, cleanupIntervalMs, maxCleanupIntervalMs, minCleanupIntervalMs } from "../src/router"
import { sha256Hex } from "../src/auth/crypto"
import { clearCookie, readCookie, setCookie } from "../src/http"
import { createRouter, type RelayNamespace } from "../src/router"
import { RemoteWebSocketPath, deviceSignaturePayload, type RemotePublicKey } from "../../../apps/shared/src/remote/index"
import { createMemoryAuthStore } from "./support/memory-store"
import {
  googleFetch,
  rsaIdentity,
  signedToken,
  testAllowedEmail,
  testClaims,
  testEndpoints,
  testClientID,
  testIssuer,
} from "./support/google"
import { base64UrlEncode } from "../src/auth/crypto"
import { remoteDocumentRedirect } from "../../../apps/web/src/routes"

const origin = "https://relay.test"
const moqProtocol = "qmux-01.moqt-16"
const sameOrigin = { origin }
const crossSite = { origin: "https://evil.example", "sec-fetch-site": "cross-site" }

async function harness(
  options: {
    readonly rateLimit?: (key: string) => boolean
    readonly allowedEmails?: ReadonlySet<string>
    readonly service?: ReturnType<typeof createAuthService>
    readonly assets?: { readonly fetch: (request: Request) => Promise<Response> }
    readonly cleanupEveryMs?: number
    readonly relay?: RelayNamespace
  } = {},
) {
  let now = 1_700_000_000_000
  const store = createMemoryAuthStore()
  const service = options.service ?? createAuthService(store, { now: () => now })
  const relayCalls: { readonly name: string; readonly request: Request }[] = []
  const relay = options.relay ?? {
    getByName: (name: string) => ({
      fetch: async (request: Request) => {
        relayCalls.push({ name, request })
        return new Response("relay-ok", { status: 200 })
      },
    }),
  }
  const identity = await rsaIdentity()
  const endpoints = testEndpoints()
  let idToken = ""
  const router = createRouter({
    service,
    relay,
    endpoints,
    allowedEmails: options.allowedEmails ?? new Set([testAllowedEmail]),
    fetch: googleFetch({ jwk: identity.jwk, idToken: () => idToken }),
    now: () => now,
    ...(options.cleanupEveryMs === undefined ? {} : { cleanupEveryMs: options.cleanupEveryMs }),
    ...(options.rateLimit === undefined ? {} : { rateLimit: options.rateLimit }),
    ...(options.assets === undefined ? {} : { assets: options.assets }),
  })
  return {
    store,
    service,
    router,
    relayCalls,
    identity,
    endpoints,
    setIDToken: (value: string) => {
      idToken = value
    },
    advance: (milliseconds: number) => {
      now += milliseconds
    },
    at: () => now,
  }
}

type Harness = Awaited<ReturnType<typeof harness>>

async function signIn(h: Harness, subject = "subject-1") {
  return h.service.signIn({ provider: "google", subject })
}

async function enrollDevice(h: Harness, userID: string, name = "Studio Mac") {
  const created = await h.service.createEnrollment(userID)
  const pair = (await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, [
    "sign",
    "verify",
  ])) as CryptoKeyPair
  const jwk = await crypto.subtle.exportKey("jwk", pair.publicKey)
  const publicKey: RemotePublicKey = { kty: "EC", crv: "P-256", x: jwk.x ?? "", y: jwk.y ?? "" }
  const completed = await h.service.completeEnrollment({
    enrollmentID: created.enrollmentID,
    code: created.code,
    name,
    publicKey,
  })
  if (!completed.ok) throw new Error("enrollment failed")
  return { pair, deviceID: completed.value.deviceID, code: created.code, enrollmentID: created.enrollmentID }
}

function sessionCookie(token: string) {
  return { cookie: setCookie("yc_session", token, { maxAgeSeconds: 3600, path: "/" }).split(";")[0]! }
}

function jsonRequest(url: string, body: unknown, headers: Record<string, string> = {}) {
  return new Request(url, {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: JSON.stringify(body),
  })
}

test("attachment upgrade requires the exact draft-16 token and a live owner binding", async () => {
  const h = await harness()
  const owner = await signIn(h)
  const other = await signIn(h, "subject-2")
  const { deviceID } = await enrollDevice(h, owner.userID)
  const endpoint = `${origin}/api/remote/devices/${deviceID}/sessions/ses_1/attachments/${"a".repeat(64)}`
  const url = `${endpoint}?connectionEpoch=epoch&requestID=1&transferID=transfer`
  const protocol = "qmux-01.moqt-16"
  const headers = {
    ...sameOrigin,
    ...sessionCookie(owner.token),
    upgrade: "websocket",
    "sec-websocket-protocol": protocol,
  }
  expect((await h.router(new Request(url, { headers: { ...headers, "sec-websocket-protocol": "qmux-02.moqt-16" } }))).status).toBe(400)
  expect((await h.router(new Request(endpoint, { headers }))).status).toBe(400)
  expect((await h.router(new Request(url, { headers: { ...headers, ...crossSite } }))).status).toBe(403)
  expect((await h.router(new Request(url, { headers: { ...headers, ...sessionCookie(other.token) } }))).status).toBe(403)
  expect(h.relayCalls).toHaveLength(0)

  const response = await h.router(new Request(url, { headers: { ...headers, "x-ycoding-owner": other.userID } }))
  expect(response.status).toBe(200)
  expect(h.relayCalls).toHaveLength(1)
  const { name, request } = h.relayCalls[0]!
  expect(name).toBe(`v5:${owner.userID}:${deviceID}`)
  expect(new URL(request.url).pathname).toBe("/_ycoding/v5/moq-attachment")
  expect(request.headers.get("sec-websocket-protocol")).toBe(protocol)
  expect(request.headers.get("x-ycoding-owner")).toBe(owner.userID)
  expect(request.headers.get("x-ycoding-target-session")).toBe("ses_1")
  expect(request.headers.get("x-ycoding-target-digest")).toBe("a".repeat(64))
  expect(request.headers.get("x-ycoding-connection-epoch")).toBe("epoch")
  expect(request.headers.get("x-ycoding-request-id")).toBe("1")
  expect(request.headers.get("x-ycoding-transfer-id")).toBe("transfer")
})

describe("router: health and unknown routes", () => {
  test("reports health, rejects unknown routes, and fails closed on a remote deep link without assets", async () => {
    const h = await harness()
    expect((await h.router(new Request(`${origin}/health`))).status).toBe(200)
    expect((await h.router(new Request(`${origin}/`))).status).toBe(404)
    expect((await h.router(new Request(`${origin}/remote/chat`))).status).toBe(503)
    expect((await h.router(new Request(`${origin}/api/unknown`))).status).toBe(404)
    expect((await h.router(new Request(`${origin}/api/me`, { method: "POST" }))).status).toBe(405)
  })
})

describe("router: google sign-in", () => {
  test("starts sign-in with PKCE, state, nonce, and a scoped transaction cookie", async () => {
    const h = await harness()
    const response = await h.router(new Request(`${origin}/api/auth/google/start?redirect_after=/remote/chat`))
    expect(response.status).toBe(302)
    const location = new URL(response.headers.get("location") ?? "")
    expect(location.origin + location.pathname).toBe(`${testIssuer}/authorize`)
    expect(location.searchParams.get("code_challenge_method")).toBe("S256")
    expect(location.searchParams.get("response_type")).toBe("code")
    expect(location.searchParams.get("redirect_uri")).toBe(`${origin}/api/auth/google/callback`)
    expect(location.searchParams.get("state")).toBeTruthy()

    const cookie = response.headers.get("set-cookie") ?? ""
    expect(cookie).toContain("yc_oauth=")
    expect(cookie).toContain("HttpOnly")
    expect(cookie).toContain("Secure")
    expect(cookie).toContain("SameSite=Lax")
    expect(cookie).toContain("Path=/api/auth")
    expect(response.headers.get("cache-control")).toBe("no-store")
  })

  test("completes sign-in without an Origin header and issues a session cookie", async () => {
    const h = await harness()
    const started = await h.router(new Request(`${origin}/api/auth/google/start?redirect_after=/remote/chat`))
    const oauthCookie = started.headers.get("set-cookie") ?? ""
    const cookieToken = readCookie(oauthCookie, "yc_oauth") ?? ""
    const state = new URL(started.headers.get("location") ?? "").searchParams.get("state") ?? ""
    const transaction = await h.store.findOAuthTransaction(await sha256Hex(cookieToken))
    h.setIDToken(await signedToken(h.identity.pair, testClaims({ nonce: transaction?.nonce })))

    const callback = await h.router(
      new Request(`${origin}/api/auth/google/callback?code=code-1&state=${state}`, {
        headers: { cookie: `yc_oauth=${cookieToken}` },
      }),
    )
    expect(callback.status).toBe(302)
    expect(callback.headers.get("location")).toBe("/remote/chat")
    const sessionCookie = callback.headers.get("set-cookie") ?? ""
    expect(sessionCookie).toContain("yc_session=")
    expect(sessionCookie).toContain("Path=/")
    expect(sessionCookie).toContain(clearCookie("yc_oauth", "/api/auth").split(";")[0] ?? "yc_oauth=")

    const sessionToken = readCookie(sessionCookie, "yc_session") ?? ""
    const session = await h.service.resolveBrowserSession(sessionToken)
    expect(session.ok).toBe(true)
  })

  test("rejects invalid state, replayed transactions, and unauthenticated callbacks", async () => {
    const h = await harness()
    const started = await h.router(new Request(`${origin}/api/auth/google/start`))
    const cookieToken = readCookie(started.headers.get("set-cookie"), "yc_oauth") ?? ""
    const state = new URL(started.headers.get("location") ?? "").searchParams.get("state") ?? ""
    const transaction = await h.store.findOAuthTransaction(await sha256Hex(cookieToken))
    h.setIDToken(await signedToken(h.identity.pair, testClaims({ nonce: transaction?.nonce })))

    const wrongState = await h.router(
      new Request(`${origin}/api/auth/google/callback?code=code-1&state=attacker`, {
        headers: { cookie: `yc_oauth=${cookieToken}` },
      }),
    )
    expect(wrongState.status).toBe(302)
    expect(wrongState.headers.get("location")).toBe("/remote/?auth=error")

    const replayed = await h.router(
      new Request(`${origin}/api/auth/google/callback?code=code-1&state=${state}`, {
        headers: { cookie: `yc_oauth=${cookieToken}` },
      }),
    )
    expect(replayed.headers.get("location")).toBe("/remote/?auth=error")

    const noCookie = await h.router(new Request(`${origin}/api/auth/google/callback?code=code-1&state=${state}`))
    expect(noCookie.headers.get("location")).toBe("/remote/?auth=error")
    expect(h.relayCalls).toEqual([])
  })

  test("rejects an id token whose nonce, audience, or signature does not match", async () => {
    const cases: ((current: Harness) => Promise<string>)[] = [
      async (current) => signedToken(current.identity.pair, testClaims({ nonce: "replayed-nonce" })),
      async (current) => signedToken(current.identity.pair, testClaims({ aud: "other-client" })),
      async (current) => signedToken(current.identity.pair, testClaims({ iss: "https://accounts.evil.example" })),
      async (current) => signedToken(current.identity.pair, testClaims({ exp: 1 })),
      async () => {
        const other = await rsaIdentity()
        return signedToken(other.pair, testClaims())
      },
      async () => "not-a-jwt",
    ]
    for (const build of cases) {
      const h = await harness()
      const started = await h.router(new Request(`${origin}/api/auth/google/start`))
      const cookieToken = readCookie(started.headers.get("set-cookie"), "yc_oauth") ?? ""
      const state = new URL(started.headers.get("location") ?? "").searchParams.get("state") ?? ""
      h.setIDToken(await build(h))

      const callback = await h.router(
        new Request(`${origin}/api/auth/google/callback?code=code-1&state=${state}`, {
          headers: { cookie: `yc_oauth=${cookieToken}` },
        }),
      )
      expect(callback.headers.get("location")).toBe("/remote/?auth=error")
      expect(callback.headers.get("set-cookie")).not.toContain("yc_session=")
    }

    const unconfigured = createRouter({
      service: createAuthService(createMemoryAuthStore()),
      relay: { getByName: () => ({ fetch: async () => new Response(null) }) },
      endpoints: testEndpoints({ clientId: "", clientSecret: "" }),
      fetch: googleFetch({ jwk: (await rsaIdentity()).jwk, idToken: () => "" }),
    })
    expect((await unconfigured(new Request(`${origin}/api/auth/google/start`))).status).toBe(503)
  })
})

describe("router: browser session routes", () => {
  test("reads /api/me without an Origin header and without writing cookies", async () => {
    const h = await harness()
    const session = await signIn(h)
    const response = await h.router(new Request(`${origin}/api/me`, { headers: sessionCookie(session.token) }))
    expect(response.status).toBe(200)
    expect(response.headers.get("set-cookie")).toBeNull()
    const body = (await response.json()) as { user: { id: string }; devices: unknown[] }
    expect(body.user.id).toBe(session.userID)
    expect(body.devices).toEqual([])
  })

  test("rejects unauthenticated and revoked sessions on read routes", async () => {
    const h = await harness()
    expect((await h.router(new Request(`${origin}/api/me`))).status).toBe(401)
    expect((await h.router(new Request(`${origin}/api/devices`))).status).toBe(401)

    const session = await signIn(h)
    await h.service.signOut(session.token)
    const revoked = await h.router(new Request(`${origin}/api/me`, { headers: sessionCookie(session.token) }))
    expect(revoked.status).toBe(401)
    // `GET /api/me` is read-only and writes no cookie: a dead cookie stays
    // non-authoritative until sign-in or explicit logout replaces it, and deleting it
    // here could discard a newer cookie a concurrent rotation already installed.
    expect(revoked.headers.get("set-cookie")).toBeNull()
  })

  test("rotates the browser session only on the explicit same-origin route", async () => {
    const h = await harness()
    const session = await signIn(h)
    h.advance(16 * 24 * 60 * 60 * 1000)

    expect(
      (await h.router(new Request(`${origin}/api/auth/session/refresh`, { method: "POST", headers: sessionCookie(session.token) }))).status,
    ).toBe(403)
    expect(
      (
        await h.router(
          new Request(`${origin}/api/auth/session/refresh`, {
            method: "POST",
            headers: { ...sessionCookie(session.token), ...crossSite },
          }),
        )
      ).status,
    ).toBe(403)

    const rotated = await h.router(
      new Request(`${origin}/api/auth/session/refresh`, {
        method: "POST",
        headers: { ...sessionCookie(session.token), ...sameOrigin },
      }),
    )
    expect(rotated.status).toBe(200)
    const rotatedToken = readCookie(rotated.headers.get("set-cookie"), "yc_session") ?? ""
    expect(rotatedToken).not.toBe(session.token)
    expect((await h.service.resolveBrowserSession(session.token)).ok).toBe(false)
    expect((await h.service.resolveBrowserSession(rotatedToken)).ok).toBe(true)
  })

  test("signs out on a same-origin mutation and closes every device's relay sockets", async () => {
    const h = await harness()
    const session = await signIn(h)
    const first = await enrollDevice(h, session.userID)
    const second = await enrollDevice(h, session.userID, "Second Mac")

    const response = await h.router(
      new Request(`${origin}/api/auth/logout`, { method: "POST", headers: { ...sessionCookie(session.token), ...sameOrigin } }),
    )
    expect(response.status).toBe(200)
    expect(response.headers.get("set-cookie")).toContain("Max-Age=0")
    expect((await h.service.resolveBrowserSession(session.token)).ok).toBe(false)
    expect(h.relayCalls.map((call) => call.name).sort()).toEqual(
      [first.deviceID, second.deviceID].flatMap((id) => [`${session.userID}:${id}`, `v5:${session.userID}:${id}`]).sort(),
    )
    for (const call of h.relayCalls) {
      expect(new URL(call.request.url).pathname).toBe(call.name.startsWith("v5:") ? "/_ycoding/v5/revoke-session" : "/_ycoding/revoke-session")
      expect(call.request.headers.get("x-ycoding-target-session")).toBe(session.sessionID)
    }
  })

  test("does not notify relay objects for a signed-out session's untouched devices", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner")
    const other = await signIn(h, "other")
    await enrollDevice(h, other.userID)

    await h.router(new Request(`${origin}/api/auth/logout`, { method: "POST", headers: { ...sessionCookie(owner.token), ...sameOrigin } }))
    expect(h.relayCalls).toEqual([])
  })

  test("closes sockets of the replaced session after rotation", async () => {
    const h = await harness()
    const session = await signIn(h)
    const device = await enrollDevice(h, session.userID)
    h.advance(16 * 24 * 60 * 60 * 1000)

    const rotated = await h.router(
      new Request(`${origin}/api/auth/session/refresh`, {
        method: "POST",
        headers: { ...sessionCookie(session.token), ...sameOrigin },
      }),
    )
    expect(rotated.status).toBe(200)
    expect(h.relayCalls.map((call) => call.name)).toEqual([`${session.userID}:${device.deviceID}`, `v5:${session.userID}:${device.deviceID}`])
    for (const call of h.relayCalls) expect(call.request.headers.get("x-ycoding-target-session")).toBe(session.sessionID)
  })

  test("keeps the session read-only on GET while rotation is a mutation", async () => {
    const h = await harness()
    const session = await signIn(h)
    const before = await h.router(new Request(`${origin}/api/me`, { headers: sessionCookie(session.token) }))
    expect(before.headers.get("set-cookie")).toBeNull()
    expect(h.relayCalls).toEqual([])
  })

  test("lists only the authenticated owner's devices", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner")
    const intruder = await signIn(h, "intruder")
    const device = await enrollDevice(h, owner.userID)

    const ownerList = (await (
      await h.router(new Request(`${origin}/api/devices`, { headers: sessionCookie(owner.token) }))
    ).json()) as { devices: { id: string; online: boolean }[] }
    expect(ownerList.devices.map((entry) => entry.id)).toEqual([device.deviceID])
    expect(ownerList.devices[0]?.online).toBe(false)

    const intruderList = (await (
      await h.router(new Request(`${origin}/api/devices`, { headers: sessionCookie(intruder.token) }))
    ).json()) as { devices: unknown[] }
    expect(intruderList.devices).toEqual([])
  })

  test("reports authenticated relay presence instead of enrollment or last-seen state", async () => {
    const online = new Set<string>()
    const h = await harness({
      relay: {
        getByName: (name) => ({
          fetch: async (request) =>
            /^\/_ycoding\/(?:v5\/)?presence$/.test(new URL(request.url).pathname)
              ? Response.json({ online: online.has(name) })
              : new Response(null, { status: 204 }),
        }),
      },
    })
    const owner = await signIn(h, "owner")
    const first = await enrollDevice(h, owner.userID)
    const second = await enrollDevice(h, owner.userID, "Native Mac")
    online.add(`${owner.userID}:${first.deviceID}`)
    online.add(`v5:${owner.userID}:${second.deviceID}`)

    const response = await h.router(new Request(`${origin}/api/devices`, { headers: sessionCookie(owner.token) }))
    const body = (await response.json()) as { devices: { id: string; online: boolean }[] }
    expect(new Map(body.devices.map((device) => [device.id, device.online]))).toEqual(
      new Map([
        [first.deviceID, true],
        [second.deviceID, false],
      ]),
    )
    for (const endpoint of ["/api/devices", "/api/me"]) {
      const response = await h.router(new Request(`${origin}${endpoint}?relay=5`, { headers: sessionCookie(owner.token) }))
      const body = (await response.json()) as { devices: { id: string; online: boolean }[] }
      expect(new Map(body.devices.map((device) => [device.id, device.online]))).toEqual(new Map([[first.deviceID, false], [second.deviceID, true]]))
    }
  })
})

describe("router: pending enrollment revocation", () => {
  const publicKey = { kty: "EC", crv: "P-256", x: "a".repeat(43), y: "b".repeat(43) }
  const revoke = (h: Harness, enrollmentID: string, headers: Record<string, string>) =>
    h.router(new Request(`${origin}/api/devices/enrollments/${enrollmentID}/revoke`, { method: "POST", headers }))
  const replace = (h: Harness, enrollmentID: string, headers: Record<string, string>) =>
    h.router(new Request(`${origin}/api/devices/enrollments/${enrollmentID}/replace`, { method: "POST", headers }))
  const redeem = (h: Harness, created: { enrollmentID: string; code: string }) =>
    h.router(jsonRequest(`${origin}/api/devices/enroll`, { enrollmentID: created.enrollmentID, code: created.code, name: "Studio Mac", publicKey }))

  test("the owner revokes a pending code, which stops working at once, and a repeat is harmless", async () => {
    const h = await harness()
    const session = await signIn(h)
    const owner = { ...sessionCookie(session.token), ...sameOrigin }
    const created = await h.service.createEnrollment(session.userID)

    const first = await revoke(h, created.enrollmentID, owner)
    expect(first.status).toBe(204)
    expect(await first.text()).toBe("")
    expect((await redeem(h, created)).status).toBe(400)
    expect((await revoke(h, created.enrollmentID, owner)).status).toBe(204)
    expect(await h.service.listDevices(session.userID)).toEqual([])

    const next = await h.service.createEnrollment(session.userID)
    expect((await redeem(h, next)).status).toBe(200)
  })

  test("another account, a missing session or a foreign origin cannot revoke, and ownership is not disclosed", async () => {
    const h = await harness()
    const session = await signIn(h)
    const other = await signIn(h, "subject-2")
    const created = await h.service.createEnrollment(session.userID)

    expect((await revoke(h, created.enrollmentID, sessionCookie(session.token))).status).toBe(403)
    expect((await revoke(h, created.enrollmentID, { ...sessionCookie(session.token), ...crossSite })).status).toBe(403)
    expect((await revoke(h, created.enrollmentID, sameOrigin)).status).toBe(401)
    const foreign = await revoke(h, created.enrollmentID, { ...sessionCookie(other.token), ...sameOrigin })
    const unknown = await revoke(h, "enr_missing", { ...sessionCookie(other.token), ...sameOrigin })
    expect([foreign.status, unknown.status]).toEqual([404, 404])
    expect(await foreign.text()).toBe(await unknown.text())
    expect((await h.router(new Request(`${origin}/api/devices/enrollments/${created.enrollmentID}/revoke`, { headers: { ...sessionCookie(session.token), ...sameOrigin } }))).status).toBe(405)
    expect((await redeem(h, created)).status).toBe(200)
  })

  test("a used code cannot be revoked and its device stays enrolled", async () => {
    const h = await harness()
    const session = await signIn(h)
    const owner = { ...sessionCookie(session.token), ...sameOrigin }
    const { enrollmentID, deviceID, code } = await enrollDevice(h, session.userID)

    const response = await revoke(h, enrollmentID, owner)
    expect(response.status).toBe(409)
    expect(await response.text()).not.toContain(code)
    expect((await h.service.listDevices(session.userID)).map((device) => [device.id, device.status])).toEqual([[deviceID, "active"]])
  })

  test("replacing a pending code stops the old one and returns only a new one, even after expiry", async () => {
    const h = await harness()
    const session = await signIn(h)
    const owner = { ...sessionCookie(session.token), ...sameOrigin }
    const old = await h.service.createEnrollment(session.userID)

    const response = await replace(h, old.enrollmentID, owner)
    expect(response.status).toBe(200)
    const text = await response.text()
    expect(text).not.toContain(old.code)
    expect(text).not.toContain(old.enrollmentID)
    const next = JSON.parse(text) as { enrollmentID: string; code: string; expiresAt: number }
    expect(next.code).toMatch(/^[A-Z0-9]{4}(-[A-Z0-9]{4}){4}$/)
    expect((await redeem(h, old)).status).toBe(400)

    h.advance(11 * 60 * 1000)
    const later = await h.router(new Request(`${origin}/api/devices/enrollments/${next.enrollmentID}/replace`, { method: "POST", headers: owner }))
    expect(later.status).toBe(200)
    expect((await redeem(h, (await later.json()) as { enrollmentID: string; code: string })).status).toBe(200)
  })

  test("a used, foreign or unknown code is not replaced and no new code is issued", async () => {
    const h = await harness()
    const session = await signIn(h)
    const other = await signIn(h, "subject-2")
    const used = await enrollDevice(h, session.userID)
    const pending = await h.service.createEnrollment(session.userID)
    const inserted = spyOn(h.store, "insertEnrollment")

    expect((await replace(h, used.enrollmentID, { ...sessionCookie(session.token), ...sameOrigin })).status).toBe(409)
    const foreign = await replace(h, pending.enrollmentID, { ...sessionCookie(other.token), ...sameOrigin })
    const unknown = await replace(h, "enr_missing", { ...sessionCookie(other.token), ...sameOrigin })
    expect([foreign.status, unknown.status]).toEqual([404, 404])
    expect(await foreign.text()).toBe(await unknown.text())
    expect((await replace(h, pending.enrollmentID, sessionCookie(session.token))).status).toBe(403)
    expect((await replace(h, pending.enrollmentID, sameOrigin)).status).toBe(401)
    expect(inserted).not.toHaveBeenCalled()
    expect((await redeem(h, pending)).status).toBe(200)
  })

  test("an expired pending code revokes harmlessly", async () => {
    const h = await harness()
    const session = await signIn(h)
    const created = await h.service.createEnrollment(session.userID)
    h.advance(11 * 60 * 1000)
    expect((await revoke(h, created.enrollmentID, { ...sessionCookie(session.token), ...sameOrigin })).status).toBe(204)
    expect((await redeem(h, created)).status).toBe(400)
  })
})

describe("router: pending enrollment list", () => {
  const list = (h: Harness, headers: Record<string, string> = {}) => h.router(new Request(`${origin}/api/devices/enrollments`, { headers }))
  const listed = async (h: Harness, headers: Record<string, string>) =>
    ((await (await list(h, headers)).json()) as { enrollments: Record<string, unknown>[] }).enrollments

  test("the owner reads each pending code's ID and times only, newest first", async () => {
    const h = await harness()
    const session = await signIn(h)
    const first = await h.service.createEnrollment(session.userID)
    h.advance(1_000)
    const second = await h.service.createEnrollment(session.userID)

    const response = await list(h, sessionCookie(session.token))
    expect(response.status).toBe(200)
    expect(response.headers.get("cache-control")).toBe("no-store")
    const text = await response.text()
    for (const secret of [first.code, second.code, await sha256Hex(first.code), await sha256Hex(second.code), session.userID]) expect(text).not.toContain(secret)
    expect(JSON.parse(text)).toEqual({ enrollments: [
      { enrollmentID: second.enrollmentID, createdAt: h.at(), expiresAt: second.expiresAt },
      { enrollmentID: first.enrollmentID, createdAt: h.at() - 1_000, expiresAt: first.expiresAt },
    ] })
  })

  test("another account sees only its own codes and a missing session sees none", async () => {
    const h = await harness()
    const session = await signIn(h)
    const other = await signIn(h, "subject-2")
    await h.service.createEnrollment(session.userID)

    expect(await listed(h, sessionCookie(other.token))).toEqual([])
    const signedOut = await list(h)
    expect(signedOut.status).toBe(401)
    expect(await signedOut.text()).not.toContain("enr_")
    expect((await h.router(new Request(`${origin}/api/devices/enrollments`, { method: "DELETE", headers: { ...sessionCookie(session.token), ...sameOrigin } }))).status).toBe(405)
  })

  test("used, revoked, replaced and expired codes are not listed", async () => {
    const h = await harness()
    const session = await signIn(h)
    const owner = sessionCookie(session.token)
    await enrollDevice(h, session.userID)
    const revoked = await h.service.createEnrollment(session.userID)
    await h.service.revokeEnrollment(session.userID, revoked.enrollmentID)
    const replaced = await h.service.createEnrollment(session.userID)
    const response = await h.router(new Request(`${origin}/api/devices/enrollments/${replaced.enrollmentID}/replace`, { method: "POST", headers: { ...owner, ...sameOrigin } }))
    const current = (await response.json()) as { enrollmentID: string }
    expect((await listed(h, owner)).map((entry) => entry.enrollmentID)).toEqual([current.enrollmentID])

    h.advance(10 * 60 * 1000 - 1)
    expect((await listed(h, owner)).map((entry) => entry.enrollmentID)).toEqual([current.enrollmentID])
    h.advance(1)
    expect(await listed(h, owner)).toEqual([])
  })
})

describe("router: device enrollment and credentials", () => {
  test("mints a one-use enrollment code for a same-origin browser request", async () => {
    const h = await harness()
    const session = await signIn(h)
    expect(
      (await h.router(new Request(`${origin}/api/devices/enrollments`, { method: "POST", headers: sessionCookie(session.token) }))).status,
    ).toBe(403)

    const created = await h.router(
      new Request(`${origin}/api/devices/enrollments`, {
        method: "POST",
        headers: { ...sessionCookie(session.token), ...sameOrigin },
      }),
    )
    expect(created.status).toBe(200)
    const body = (await created.json()) as { enrollmentID: string; code: string }
    expect(body.code).toMatch(/^[A-Z0-9]{4}(-[A-Z0-9]{4}){4}$/)

    const enrolled = await h.router(
      jsonRequest(`${origin}/api/devices/enroll`, {
        enrollmentID: body.enrollmentID,
        code: body.code,
        name: "Studio Mac",
        publicKey: { kty: "EC", crv: "P-256", x: "a".repeat(43), y: "b".repeat(43) },
      }),
    )
    expect(enrolled.status).toBe(200)
    expect((await enrolled.json()) as { deviceID: string }).toMatchObject({ deviceID: expect.stringContaining("dev_") })

    const replay = await h.router(
      jsonRequest(`${origin}/api/devices/enroll`, {
        enrollmentID: body.enrollmentID,
        code: body.code,
        name: "Studio Mac",
        publicKey: { kty: "EC", crv: "P-256", x: "a".repeat(43), y: "b".repeat(43) },
      }),
    )
    expect(replay.status).toBe(400)
  })

  test("rejects malformed and oversized enrollment bodies without an Origin header", async () => {
    const h = await harness()
    expect((await h.router(jsonRequest(`${origin}/api/devices/enroll`, { code: "nope" }))).status).toBe(400)
    expect(
      (
        await h.router(
          new Request(`${origin}/api/devices/enroll`, {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify({ enrollmentID: "enr_1", code: "x".repeat(9000) }),
          }),
        )
      ).status,
    ).toBe(400)
    expect((await h.router(new Request(`${origin}/api/devices/enroll`))).status).toBe(405)
  })

  test("runs the challenge, token, and rotation flow headlessly", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner")
    const device = await enrollDevice(h, owner.userID)

    const challenge = await h.router(jsonRequest(`${origin}/api/devices/challenge`, { deviceID: device.deviceID }))
    expect(challenge.status).toBe(200)
    const challengeBody = (await challenge.json()) as { challengeID: string; nonce: string }

    const signature = base64UrlEncode(
      new Uint8Array(
        await crypto.subtle.sign(
          { name: "ECDSA", hash: "SHA-256" },
          device.pair.privateKey,
          new TextEncoder().encode(deviceSignaturePayload(challengeBody.challengeID, challengeBody.nonce)),
        ),
      ),
    )
    const issued = await h.router(
      jsonRequest(`${origin}/api/devices/token`, {
        deviceID: device.deviceID,
        challengeID: challengeBody.challengeID,
        signature,
      }),
    )
    expect(issued.status).toBe(200)
    const tokens = (await issued.json()) as { accessToken: string; refreshToken: string }

    const replay = await h.router(
      jsonRequest(`${origin}/api/devices/token`, {
        deviceID: device.deviceID,
        challengeID: challengeBody.challengeID,
        signature,
      }),
    )
    expect(replay.status).toBe(401)

    const refreshed = await h.router(
      jsonRequest(`${origin}/api/devices/refresh`, { deviceID: device.deviceID, refreshToken: tokens.refreshToken }),
    )
    expect(refreshed.status).toBe(200)
    const rotated = (await refreshed.json()) as { accessExpiresAt: number; refreshToken: string }
    const renewals = h.relayCalls.filter((call) => new URL(call.request.url).pathname === "/_ycoding/v5/renew-agent")
    expect(renewals.map((call) => [call.name, call.request.headers.get("x-ycoding-credential-expires-at")])).toEqual([
      [`v5:${owner.userID}:${device.deviceID}`, String((tokens as { accessExpiresAt: number }).accessExpiresAt)],
      [`v5:${owner.userID}:${device.deviceID}`, String(rotated.accessExpiresAt)],
    ])
    expect(
      (
        await h.router(
          jsonRequest(`${origin}/api/devices/refresh`, { deviceID: device.deviceID, refreshToken: tokens.refreshToken }),
        )
      ).status,
    ).toBe(401)
    expect(
      (
        await h.router(
          jsonRequest(`${origin}/api/devices/refresh`, { deviceID: device.deviceID, refreshToken: rotated.refreshToken }),
        )
      ).status,
    ).toBe(200)
  })

  test("refuses a challenge for an unknown device with a generic failure", async () => {
    const h = await harness()
    const response = await h.router(jsonRequest(`${origin}/api/devices/challenge`, { deviceID: "dev_unknown" }))
    expect(response.status).toBe(401)
    expect(await response.json()).toEqual({ error: { code: "unauthorized", message: "Device is not available for authentication" } })
  })

  test("rate limits device credential routes by client address", async () => {
    const h = await harness({ rateLimit: () => false })
    const response = await h.router(jsonRequest(`${origin}/api/devices/challenge`, { deviceID: "dev_1" }))
    expect(response.status).toBe(429)
    expect(await response.json()).toEqual({ error: { code: "rate_limited", message: "Too many requests" } })
  })

  test("revokes an owned device, closes its relay sockets, and rejects other owners", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner")
    const intruder = await signIn(h, "intruder")
    const device = await enrollDevice(h, owner.userID)

    expect(
      (
        await h.router(
          new Request(`${origin}/api/devices/${device.deviceID}/revoke`, {
            method: "POST",
            headers: { ...sessionCookie(intruder.token), ...sameOrigin },
          }),
        )
      ).status,
    ).toBe(403)

    const revoked = await h.router(
      new Request(`${origin}/api/devices/${device.deviceID}/revoke`, {
        method: "POST",
        headers: { ...sessionCookie(owner.token), ...sameOrigin },
      }),
    )
    expect(revoked.status).toBe(200)
    expect(h.relayCalls.map(({ name, request }) => [name, new URL(request.url).pathname])).toEqual([
      [`${owner.userID}:${device.deviceID}`, "/_ycoding/close-device"],
      [`v5:${owner.userID}:${device.deviceID}`, "/_ycoding/v5/close-device"],
    ])
    expect((await h.service.createChallenge(device.deviceID)).ok).toBe(false)
    const listed = (await (
      await h.router(new Request(`${origin}/api/devices`, { headers: sessionCookie(owner.token) }))
    ).json()) as { devices: { id: string; status: string; online: boolean }[] }
    expect(listed.devices.find((entry) => entry.id === device.deviceID)).toMatchObject({
      status: "revoked",
      online: false,
    })
  })

  test("removes only the authenticated owner's revoked devices after a same-origin request", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner-cleanup")
    const other = await signIn(h, "other-cleanup")
    const single = await enrollDevice(h, owner.userID, "Old laptop")
    const remainder = await enrollDevice(h, owner.userID, "Old desktop")
    const enrolled = await enrollDevice(h, owner.userID, "Current machine")
    const foreign = await enrollDevice(h, other.userID, "Another account")
    for (const device of [single, remainder]) await h.service.revokeDevice({ deviceID: device.deviceID, userID: owner.userID })
    await h.service.revokeDevice({ deviceID: foreign.deviceID, userID: other.userID })
    const singleURL = `${origin}/api/devices/${single.deviceID}`
    const activeURL = `${origin}/api/devices/${enrolled.deviceID}`
    const foreignURL = `${origin}/api/devices/${foreign.deviceID}`
    const allURL = `${origin}/api/devices/revoked`
    const remove = (url: string, token = owner.token, headers: Record<string, string> = sameOrigin) =>
      h.router(new Request(url, { method: "DELETE", headers: { ...sessionCookie(token), ...headers } }))

    expect((await h.router(new Request(singleURL, { method: "DELETE", headers: sameOrigin }))).status).toBe(401)
    expect((await remove(singleURL, owner.token, crossSite)).status).toBe(403)
    expect((await remove(singleURL, owner.token, {})).status).toBe(403)
    expect((await remove(activeURL)).status).toBe(409)
    expect((await remove(foreignURL)).status).toBe(204)
    expect((await remove(singleURL)).status).toBe(204)
    expect((await remove(singleURL)).status).toBe(204)
    expect((await remove(allURL)).status).toBe(204)
    expect((await remove(allURL)).status).toBe(204)
    expect((await h.service.listDevices(owner.userID)).map((device) => device.id)).toEqual([enrolled.deviceID])
    expect((await h.service.listDevices(other.userID)).map((device) => device.id)).toEqual([foreign.deviceID])
    expect(h.relayCalls).toEqual([])
  })
})

describe.each([4, 5])("router: websocket upgrades v%i", (protocol) => {
  const clientPath = protocol === 5 ? "/moq/v5/client" : "/ws/v4/client"
  const agentPath = protocol === 5 ? "/moq/v5/agent" : "/ws/v4/agent"
  const offer = protocol === 5 ? { "sec-websocket-protocol": moqProtocol } : {}

  test("requires a same-origin Origin on the browser socket", async () => {
    const h = await harness()
    const session = await signIn(h)
    const device = await enrollDevice(h, session.userID)
    const url = `${origin}${clientPath}?device=${device.deviceID}`
    const upgrade = { upgrade: "websocket", ...offer }

    expect((await h.router(new Request(url))).status).toBe(426)
    expect(
      (
        await h.router(
          new Request(url, {
            headers: { ...upgrade, ...sessionCookie(session.token), "sec-fetch-site": "cross-site", origin: "https://evil.example" },
          }),
        )
      ).status,
    ).toBe(403)
    expect(
      (await h.router(new Request(url, { headers: { ...upgrade, ...sessionCookie(session.token) } }))).status,
    ).toBe(403)
    expect((await h.router(new Request(url, { headers: upgrade }))).status).toBe(403)
    expect((await h.router(new Request(url, { headers: { ...upgrade, origin } }))).status).toBe(401)
    expect((await h.router(new Request(url, { headers: { ...upgrade, origin, ...sessionCookie("invalid") } }))).status).toBe(401)
    const issued = await h.service.issueCredentials(device.deviceID)
    if (!issued.ok) throw new Error("issue failed")
    expect((await h.router(new Request(url, { headers: { ...upgrade, origin, authorization: `Bearer ${issued.value.accessToken}` } }))).status).toBe(401)
    expect(h.relayCalls).toEqual([])
  })

  test("forwards trusted relay headers and strips browser-supplied ones", async () => {
    const h = await harness()
    const session = await signIn(h)
    const device = await enrollDevice(h, session.userID)
    const response = await h.router(
      new Request(`${origin}${clientPath}?device=${device.deviceID}`, {
        headers: {
          upgrade: "websocket",
          ...offer,
          origin,
          "x-ycoding-role": "agent",
          "x-ycoding-owner": "usr_attacker",
          "x-ycoding-device": "dev_attacker",
          ...sessionCookie(session.token),
        },
      }),
    )
    expect(response.status).toBe(200)
    const called = h.relayCalls.at(-1)!
    expect(called.name).toBe(`${protocol === 5 ? "v5:" : ""}${session.userID}:${device.deviceID}`)
    expect(called.request.headers.get("x-ycoding-role")).toBe("client")
    expect(called.request.headers.get("x-ycoding-owner")).toBe(session.userID)
    expect(called.request.headers.get("x-ycoding-device")).toBe(device.deviceID)
    expect(called.request.headers.get("x-ycoding-browser-session")).toBe(session.sessionID)
    expect(called.request.headers.get("x-ycoding-credential-expires-at")).toBe(String(session.expiresAt))
  })

  test("rejects an unowned or unknown device on the browser socket", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner")
    const intruder = await signIn(h, "intruder")
    const device = await enrollDevice(h, owner.userID)
    const upgrade = { upgrade: "websocket", ...offer, origin }

    expect(
      (
        await h.router(
          new Request(`${origin}${clientPath}?device=${device.deviceID}`, {
            headers: { ...upgrade, ...sessionCookie(intruder.token) },
          }),
        )
      ).status,
    ).toBe(403)
    expect(
      (
        await h.router(
          new Request(`${origin}${clientPath}?device=dev_unknown`, { headers: { ...upgrade, ...sessionCookie(owner.token) } }),
        )
      ).status,
    ).toBe(404)
    expect(
      (await h.router(new Request(`${origin}${clientPath}`, { headers: { ...upgrade, ...sessionCookie(owner.token) } }))).status,
    ).toBe(400)
  })

  test("authenticates the agent socket with a bearer access credential only", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner")
    const device = await enrollDevice(h, owner.userID)
    const issued = await h.service.issueCredentials(device.deviceID)
    if (!issued.ok) throw new Error("issue failed")
    const url = `${origin}${agentPath}`
    const upgrade = { upgrade: "websocket", ...offer }

    expect((await h.router(new Request(url))).status).toBe(426)
    expect((await h.router(new Request(url, { headers: upgrade }))).status).toBe(401)
    expect((await h.router(new Request(url, { headers: { ...upgrade, authorization: "Bearer short" } }))).status).toBe(401)
    expect(
      (
        await h.router(
          new Request(url, { headers: { ...upgrade, authorization: `Bearer ${issued.value.refreshToken}` } }),
        )
      ).status,
    ).toBe(401)
    expect(
      (await h.router(new Request(url, { headers: { ...upgrade, cookie: `yc_session=${owner.token}` } }))).status,
    ).toBe(401)

    const accepted = await h.router(new Request(url, { headers: { ...upgrade, authorization: `Bearer ${issued.value.accessToken}` } }))
    expect(accepted.status).toBe(200)
    const called = h.relayCalls.at(-1)!
    expect(called.name).toBe(`${protocol === 5 ? "v5:" : ""}${owner.userID}:${device.deviceID}`)
    expect(called.request.headers.get("x-ycoding-role")).toBe("agent")
    expect(called.request.headers.get("authorization")).toBe(`Bearer ${issued.value.accessToken}`)
  })

  test("rejects a revoked device on the agent socket", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner")
    const device = await enrollDevice(h, owner.userID)
    const issued = await h.service.issueCredentials(device.deviceID)
    if (!issued.ok) throw new Error("issue failed")
    await h.service.revokeDevice({ deviceID: device.deviceID, userID: owner.userID })
    const response = await h.router(
      new Request(`${origin}${agentPath}`, {
        headers: { upgrade: "websocket", ...offer, authorization: `Bearer ${issued.value.accessToken}` },
      }),
    )
    expect(response.status).toBe(401)
    expect(h.relayCalls).toEqual([])
  })
})

describe("router: websocket upgrades", () => {
  test("logs a failed v5 agent upgrade without exposing request credentials", async () => {
    let accessToken = ""
    const cookie = "yc_session=synthetic-browser-cookie"
    const h = await harness({
      relay: {
        getByName: () => ({
          fetch: async () => {
            throw new Error(`Durable Object unavailable: ${accessToken}; ${cookie}`)
          },
        }),
      },
    })
    const owner = await signIn(h)
    const device = await enrollDevice(h, owner.userID)
    const issued = await h.service.issueCredentials(device.deviceID)
    if (!issued.ok) throw new Error("issue failed")
    accessToken = issued.value.accessToken
    const log = spyOn(console, "error").mockImplementation(() => {})
    try {
      const response = await h.router(new Request(`${origin}/moq/v5/agent`, {
        headers: { upgrade: "websocket", "sec-websocket-protocol": moqProtocol, authorization: `Bearer ${accessToken}`, cookie },
      }))
      expect(response.status).toBe(500)
      expect(await response.json()).toEqual({ error: { code: "internal_error", message: "Relay request failed" } })
      expect(log).toHaveBeenCalledTimes(1)
      const diagnostic = JSON.stringify(log.mock.calls[0])
      expect(diagnostic).toContain("Durable Object unavailable")
      expect(diagnostic).toContain("at ")
      expect(diagnostic).not.toContain(accessToken)
      expect(diagnostic).not.toContain("synthetic-browser-cookie")
    } finally {
      log.mockRestore()
    }
  })

  test("rejects missing and unknown WebSocket protocol routes before upgrade", async () => {
    const h = await harness()
    for (const path of ["/ws/client", "/ws/agent", "/ws/v1/client", "/ws/v1/agent", "/ws/v2/client", "/ws/v2/agent", "/ws/v5/client", "/ws/v5/agent", "/ws/v6/client", "/ws/v6/agent", "/moq/v4/client", "/moq/v4/agent", "/moq/v5/local", "/moq/v6/client"])
      for (const headers of [{ upgrade: "websocket" }, { upgrade: "websocket", "sec-websocket-protocol": moqProtocol }])
        expect((await h.router(new Request(`${origin}${path}`, { headers }))).status).toBe(404)
    expect(h.relayCalls).toEqual([])
  })

  test("refuses a v5 upgrade that does not offer exactly the MoQ subprotocol before authentication or a relay socket", async () => {
    const h = await harness()
    const owner = await signIn(h, "subprotocol-owner")
    const device = await enrollDevice(h, owner.userID)
    const issued = await h.service.issueCredentials(device.deviceID)
    if (!issued.ok) throw new Error("issue failed")
    const routes = [
      [`${origin}/moq/v5/client?device=${device.deviceID}`, { upgrade: "websocket", origin, ...sessionCookie(owner.token) }],
      [`${origin}/moq/v5/agent`, { upgrade: "websocket", authorization: `Bearer ${issued.value.accessToken}` }],
    ] as const
    for (const [url, headers] of routes)
      for (const offer of [undefined, "", "qmux-01.moqt-15", "moqt-16", "qmux-01", `${moqProtocol}, qmux-01.moqt-15`, `qmux-01.moqt-15, ${moqProtocol}`]) {
        const response = await h.router(new Request(url, { headers: offer === undefined ? headers : { ...headers, "sec-websocket-protocol": offer } }))
        expect(response.status).toBe(400)
        expect(response.headers.get("sec-websocket-protocol")).toBeNull()
      }
    expect(h.relayCalls).toEqual([])
    for (const [url, headers] of routes)
      expect((await h.router(new Request(url, { headers: { ...headers, "sec-websocket-protocol": moqProtocol } }))).status).toBe(200)
    expect(h.relayCalls.map(({ request }) => [new URL(request.url).pathname, request.headers.get("sec-websocket-protocol")])).toEqual([
      ["/moq/v5/client", moqProtocol],
      ["/moq/v5/agent", moqProtocol],
    ])
  })

  test("routes authenticated v4 and v5 sockets to separate relay objects", async () => {
    const h = await harness()
    const owner = await signIn(h, "version-owner")
    const device = await enrollDevice(h, owner.userID)
    const issued = await h.service.issueCredentials(device.deviceID)
    if (!issued.ok) throw new Error("issue failed")
    const clientHeaders = { upgrade: "websocket", origin, ...sessionCookie(owner.token) }
    const agentHeaders = { upgrade: "websocket", authorization: `Bearer ${issued.value.accessToken}` }
    const moqOffer = { "sec-websocket-protocol": moqProtocol }

    const statuses = [
      (await h.router(new Request(`${origin}/ws/v3/client?device=${device.deviceID}`, { headers: clientHeaders }))).status,
      (await h.router(new Request(`${origin}/ws/v3/agent`, { headers: agentHeaders }))).status,
      (await h.router(new Request(`${origin}/ws/v4/client?device=${device.deviceID}`, { headers: clientHeaders }))).status,
      (await h.router(new Request(`${origin}/ws/v4/agent`, { headers: agentHeaders }))).status,
      (await h.router(new Request(`${origin}/moq/v5/client?device=${device.deviceID}`, { headers: { ...clientHeaders, ...moqOffer, "x-ycoding-protocol": "4" } }))).status,
      (await h.router(new Request(`${origin}/moq/v5/agent`, { headers: { ...agentHeaders, ...moqOffer } }))).status,
    ]
    expect(statuses).toEqual([404, 404, 200, 200, 200, 200])
    expect(h.relayCalls.map(({ name, request }) => [name, request.headers.get("x-ycoding-role"), request.headers.get("x-ycoding-protocol")])).toEqual([
      [`${owner.userID}:${device.deviceID}`, "client", "4"],
      [`${owner.userID}:${device.deviceID}`, "agent", "4"],
      [`v5:${owner.userID}:${device.deviceID}`, "client", "5"],
      [`v5:${owner.userID}:${device.deviceID}`, "agent", "5"],
    ])
  })
})

test("cookie-authenticated same-origin message stream forwards only an owned device and exact Session IDs", async () => {
  const h = await harness()
  const owner = await signIn(h, "stream-owner")
  const intruder = await signIn(h, "stream-intruder")
  const device = await enrollDevice(h, owner.userID)
  const url = `${origin}/api/remote/devices/${device.deviceID}/sessions/ses_stream/messages/msg_large`
  const cancelled = new AbortController()
  expect((await h.router(new Request(url, { headers: { ...sessionCookie(owner.token), origin }, signal: cancelled.signal }))).status).toBe(200)
  const forwarded = h.relayCalls.at(-1)
  expect(forwarded?.name).toBe(`${owner.userID}:${device.deviceID}`)
  expect(forwarded?.request.headers.get("x-ycoding-target-session")).toBe("ses_stream")
  expect(forwarded?.request.headers.get("x-ycoding-target-message")).toBe("msg_large")
  expect(forwarded?.request.signal.aborted).toBe(false)
  cancelled.abort()
  expect(forwarded?.request.signal.aborted).toBe(true)
  const attachment = await h.router(new Request(url.replace("messages/msg_large", `attachments/${"a".repeat(64)}`), { headers: { ...sessionCookie(owner.token), origin } }))
  expect(attachment.status).toBe(200)
  expect(h.relayCalls.at(-1)?.request.headers.get("x-ycoding-target-digest")).toBe("a".repeat(64))
  expect((await h.router(new Request(url, { headers: { ...sessionCookie(intruder.token), origin } }))).status).toBe(403)
  expect((await h.router(new Request(url, { headers: { ...sessionCookie(owner.token), ...crossSite } }))).status).toBe(403)
  expect((await h.router(new Request(url, { headers: { ...sessionCookie(owner.token), origin: "https://evil.example", "sec-fetch-site": "same-origin" } }))).status).toBe(403)
  expect((await h.router(new Request(url, { headers: sessionCookie(owner.token) }))).status).toBe(403)
  expect((await h.router(new Request(url, { headers: { ...sessionCookie(owner.token), "sec-fetch-site": "same-origin" } }))).status).toBe(200)
  expect((await h.router(new Request(url.replace("msg_large", "../private"), { headers: { ...sessionCookie(owner.token), origin } }))).status).toBe(404)
  expect((await h.router(new Request(url, { headers: { origin } }))).status).toBe(401)
})

test("v5 message and attachment bulk selectors stay on the authenticated device relay", async () => {
  const h = await harness()
  const owner = await signIn(h, "bulk-owner")
  const intruder = await signIn(h, "bulk-intruder")
  const device = await enrollDevice(h, owner.userID)
  const session = `${origin}/api/remote/devices/${device.deviceID}/sessions/ses_stream`
  const headers = { ...sessionCookie(owner.token), "sec-fetch-site": "same-origin", "x-ycoding-connection-epoch": "spoofed" }
  const selectors = "connectionEpoch=epoch_1&requestID=123&transferID=transfer_1"
  for (const [content, stream] of [["messages/msg_large", "message"], [`attachments/${"a".repeat(64)}`, "attachment"]]) {
    const url = `${session}/${content}`
    expect((await h.router(new Request(`${url}?${selectors}`, { headers }))).status).toBe(200)
    const call = h.relayCalls.at(-1)!
    expect(call.name).toBe(`v5:${owner.userID}:${device.deviceID}`)
    expect(new URL(call.request.url).pathname).toBe(`/_ycoding/v5/stream-${stream}`)
    expect(call.request.headers.get("x-ycoding-browser-session")).toBe(owner.sessionID)
    expect(call.request.headers.get("x-ycoding-connection-epoch")).toBe("epoch_1")
    expect(call.request.headers.get("x-ycoding-request-id")).toBe("123")
    expect(call.request.headers.get("x-ycoding-transfer-id")).toBe("transfer_1")
    const count = h.relayCalls.length
    for (const invalid of ["requestID=1", `${selectors}&connectionEpoch=other`, selectors.replace("123", "0"), selectors.replace("123", "18446744073709551616")])
      expect((await h.router(new Request(`${url}?${invalid}`, { headers }))).status).toBe(400)
    if (stream === "attachment")
      expect((await h.router(new Request(`${session}/attachments/${"g".repeat(64)}?${selectors}`, { headers }))).status).toBe(400)
    expect((await h.router(new Request(`${url}?${selectors}`, { headers: { ...sessionCookie(intruder.token), origin } }))).status).toBe(403)
    expect(h.relayCalls).toHaveLength(count)
  }
})

describe("router: google client id", () => {
  test("uses the configured client id for audience checks", async () => {
    expect(testClientID).toContain("apps.googleusercontent.com")
    expect(testEndpoints().clientId).toBe(testClientID)
  })
})

async function completeSignIn(h: Harness, claims: Record<string, unknown> = {}) {
  const started = await h.router(new Request(`${origin}/api/auth/google/start`))
  const cookieToken = readCookie(started.headers.get("set-cookie"), "yc_oauth") ?? ""
  const state = new URL(started.headers.get("location") ?? "").searchParams.get("state") ?? ""
  const transaction = await h.store.findOAuthTransaction(await sha256Hex(cookieToken))
  h.setIDToken(await signedToken(h.identity.pair, { ...testClaims({ nonce: transaction?.nonce }), ...claims }))
  return h.router(
    new Request(`${origin}/api/auth/google/callback?code=code-1&state=${state}`, {
      headers: { cookie: `yc_oauth=${cookieToken}` },
    }),
  )
}

describe("router: sign-in allowlist", () => {
  test("admits an allowlisted verified account", async () => {
    const h = await harness()
    const response = await completeSignIn(h)
    expect(response.status).toBe(302)
    expect(response.headers.get("location")).toBe("/remote/")
    expect(response.headers.get("set-cookie")).toContain("yc_session=")
  })

  test("denies an unapproved account without leaking configured addresses", async () => {
    const h = await harness()
    const response = await completeSignIn(h, { email: "stranger@example.invalid" })
    expect(response.status).toBe(302)
    expect(response.headers.get("location")).toBe("/remote/?auth=error")
    expect(response.headers.get("set-cookie") ?? "").not.toContain("yc_session=")
    expect(await response.text()).not.toContain(testAllowedEmail)
    expect(h.relayCalls).toEqual([])
  })

  test("denies an allowlisted address whose email is not verified", async () => {
    const h = await harness()
    const response = await completeSignIn(h, { email_verified: false })
    expect(response.headers.get("location")).toBe("/remote/?auth=error")
    const unverified = await completeSignIn(h, { email_verified: "false" })
    expect(unverified.headers.get("location")).toBe("/remote/?auth=error")
  })

  test("denies every account when the allowlist is missing or empty", async () => {
    for (const allowedEmails of [new Set<string>(), new Set([" "]), new Set([""])]) {
      const h = await harness({ allowedEmails })
      const response = await completeSignIn(h)
      expect(response.headers.get("location")).toBe("/remote/?auth=error")
      expect(response.headers.get("set-cookie") ?? "").not.toContain("yc_session=")
    }
  })

  test("denies an identity without an email claim and matches exactly", async () => {
    const absent = await harness()
    expect((await completeSignIn(absent, { email: undefined })).headers.get("location")).toBe("/remote/?auth=error")

    const suffix = await harness({ allowedEmails: new Set(["example.invalid"]) })
    expect((await completeSignIn(suffix)).headers.get("location")).toBe("/remote/?auth=error")

    const variant = await harness()
    expect((await completeSignIn(variant, { email: "owner@example.invalid.evil" })).headers.get("location")).toBe(
      "/remote/?auth=error",
    )
  })

  test("normalizes configured addresses and the presented claim", async () => {
    const h = await harness({ allowedEmails: parseAllowedEmails({ GOOGLE_ALLOWED_EMAILS: " Owner@Example.INVALID ,second@example.invalid\n" }) })
    expect((await completeSignIn(h)).headers.get("location")).toBe("/remote/")
  })

  test("rate limits repeated unauthenticated sign-in starts", async () => {
    const h = await harness({ rateLimit: (key) => !key.startsWith("oauth-start:") })
    const response = await h.router(new Request(`${origin}/api/auth/google/start`))
    expect(response.status).toBe(429)
  })
})

describe("router: expired metadata cleanup", () => {
  test("leaves expiry sweeps to cron unless lazy cleanup is explicitly configured", async () => {
    const store = createMemoryAuthStore()
    let sweeps = 0
    const counting = {
      ...store,
      deleteExpired: async (now: number, retentionMs: number, limit: number) => {
        sweeps += 1
        return store.deleteExpired(now, retentionMs, limit)
      },
    }
    const h = await harness({ service: createAuthService(counting, { now: () => Date.now() }) })
    await h.router(new Request(`${origin}/api/me`))
    await h.router(new Request(`${origin}/api/me`))
    expect(sweeps).toBe(0)

    h.advance(cleanupIntervalMs + 1)
    await h.router(new Request(`${origin}/api/me`))
    expect(sweeps).toBe(0)
  })

  test("clamps an operator sweep cadence to the bounded range", () => {
    expect(boundedCleanupInterval(undefined)).toBe(cleanupIntervalMs)
    expect(boundedCleanupInterval("nonsense")).toBe(cleanupIntervalMs)
    expect(boundedCleanupInterval(String(minCleanupIntervalMs - 1))).toBe(cleanupIntervalMs)
    expect(boundedCleanupInterval(String(maxCleanupIntervalMs + 1))).toBe(cleanupIntervalMs)
    expect(boundedCleanupInterval(String(minCleanupIntervalMs))).toBe(minCleanupIntervalMs)
    expect(boundedCleanupInterval("30000")).toBe(30_000)
  })

  test("honours a bounded sweep cadence override", async () => {
    const store = createMemoryAuthStore()
    let sweeps = 0
    const counting = {
      ...store,
      deleteExpired: async (now: number, retentionMs: number, limit: number) => {
        sweeps += 1
        return store.deleteExpired(now, retentionMs, limit)
      },
    }
    const h = await harness({ service: createAuthService(counting, { now: () => Date.now() }), cleanupEveryMs: 1_000 })
    await h.router(new Request(`${origin}/api/me`))
    await h.router(new Request(`${origin}/api/me`))
    expect(sweeps).toBe(1)
    h.advance(1_001)
    await h.router(new Request(`${origin}/api/me`))
    expect(sweeps).toBe(2)
  })

  test("serves requests even when cleanup fails", async () => {
    const store = createMemoryAuthStore()
    const failing = {
      ...store,
      deleteExpired: async () => {
        throw new Error("database unavailable")
      },
    }
    const h = await harness({ service: createAuthService(failing, { now: () => Date.now() }), cleanupEveryMs: cleanupIntervalMs })
    expect((await h.router(new Request(`${origin}/health`))).status).toBe(200)
    const session = await h.service.signIn({ provider: "google", subject: "s" })
    expect((await h.router(new Request(`${origin}/api/me`, { headers: sessionCookie(session.token) }))).status).toBe(200)
  })
})

describe("router: static asset delegation", () => {
  const documentHeaders = { "sec-fetch-site": "same-origin", "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" }
  const directDocumentHeaders = { ...documentHeaders, "sec-fetch-site": "none" }
  const deniedPolicy = "camera=(), microphone=(), geolocation=()"
  const remotePolicy = "camera=(), microphone=(self), geolocation=()"

  test("delegates landing and SPA routes to the asset binding but never relay routes", async () => {
    const seen: string[] = []
    const h = await harness({
      assets: {
        fetch: async (request: Request) => {
          seen.push(new URL(request.url).pathname)
          return new Response("asset", { status: 200 })
        },
      },
    })
    expect(await (await h.router(new Request(`${origin}/`))).text()).toBe("asset")
    expect(await (await h.router(new Request(`${origin}/remote/chat`))).text()).toBe("asset")
    expect(await (await h.router(new Request(`${origin}/docs/configuration`))).text()).toBe("asset")
    expect(seen).toEqual(["/", "/", "/docs/configuration"])

    expect((await h.router(new Request(`${origin}/api/me`))).status).toBe(401)
    expect((await h.router(new Request(`${origin}/health`))).status).toBe(200)
    expect((await h.router(new Request(`${origin}${RemoteWebSocketPath.client}?device=dev_1`))).status).toBe(426)
    expect(seen).toEqual(["/", "/", "/docs/configuration"])
  })

  test("serves the root shell under /remote and redirects only the legacy Rust route segment", async () => {
    const seen: string[] = []
    const h = await harness({
      assets: {
        fetch: async (request) => {
          const url = new URL(request.url)
          seen.push(`${request.method} ${url.pathname}${url.search}`)
          const html = url.pathname === "/" ? "Web shell" : undefined
          return html === undefined
            ? new Response(null, { status: 404 })
            : new Response(request.method === "HEAD" ? null : html, { headers: { "content-type": "text/html" } })
        },
      },
    })
    for (const path of ["/remote", "/remote/", "/remote/session?session_id=ses_1", "/remote/rusty"]) {
      const response = await h.router(new Request(`${origin}${path}`))
      expect(await response.text(), path).toBe("Web shell")
    }
    for (const [legacy, canonical] of [
      ["/remote/rust", "/remote"],
      ["/remote/rust/", "/remote/"],
      ["/remote/rust/session?session_id=ses_1&device_id=dev_1#panel", "/remote/session?session_id=ses_1&device_id=dev_1#panel"],
      ["/remote/rust/invite#token", "/remote/invite#token"],
      ["/remote/rust/rust/usage", "/remote/usage"],
    ]) {
      const response = await h.router(new Request(`${origin}${legacy}`))
      expect(response.status, legacy).toBe(308)
      expect(response.headers.get("location")).toBe(canonical)
      expect(response.headers.get("x-content-type-options")).toBe("nosniff")
    }
    const legacyHead = await h.router(new Request(`${origin}/remote/rust/usage?device_id=dev_1`, { method: "HEAD" }))
    expect(legacyHead.status).toBe(308)
    expect(legacyHead.headers.get("location")).toBe("/remote/usage?device_id=dev_1")
    expect(await legacyHead.text()).toBe("")
    const head = await h.router(new Request(`${origin}/remote`, { method: "HEAD" }))
    expect(head.status).toBe(200)
    expect(await head.text()).toBe("")
    const docs = await h.router(new Request(`${origin}/docs/installation`, { headers: { "sec-fetch-mode": "navigate" } }))
    expect(await docs.text()).toBe("Web shell")
    expect(seen).toEqual([
      "GET /", "GET /", "GET /", "GET /", "HEAD /",
      "GET /docs/installation", "GET /",
    ])
  })

  test("fails closed when the root shell is missing instead of trying a route-specific asset", async () => {
    const seen: string[] = []
    const h = await harness({
      assets: {
        fetch: async (request) => {
          const path = new URL(request.url).pathname
          seen.push(path)
          if (path === "/remote/session") return new Response("Route fallback", { status: 200 })
          return new Response(null, { status: 404 })
        },
      },
    })
    const unavailable = await h.router(new Request(`${origin}/remote/session`, { headers: documentHeaders }))
    expect(unavailable.status).toBe(503)
    expect(unavailable.headers.get("cache-control")).toBe("no-store")
    expect(unavailable.headers.get("permissions-policy")).toBe(deniedPolicy)
    const head = await h.router(new Request(`${origin}/remote/session`, { method: "HEAD" }))
    expect(head.status).toBe(503)
    expect(await head.text()).toBe("")
    expect(seen).toEqual(["/", "/"])
  })

  test("never delegates an unmatched relay path to the SPA shell", async () => {
    const seen: string[] = []
    const h = await harness({
      assets: {
        fetch: async (request: Request) => {
          seen.push(new URL(request.url).pathname)
          return new Response("<html>shell</html>", { status: 200, headers: { "content-type": "text/html" } })
        },
      },
    })
    for (const path of ["/api", "/api/unknown", "/ws", "/ws/smoke/agent", "/health/extra"]) {
      const response = await h.router(new Request(`${origin}${path}`))
      expect(response.status).toBe(404)
      expect(response.headers.get("content-type")?.includes("application/json")).toBe(true)
    }
    expect(seen).toEqual([])
  })

  test("allows only self for the microphone on a same-origin Remote deep link without dropping other headers", async () => {
    const h = await harness({
      assets: {
        fetch: async () =>
          new Response("<html></html>", {
            status: 200,
            headers: { "content-type": "text/html; charset=utf-8", "cache-control": "public, max-age=60" },
          }),
      },
    })
    const response = await h.router(new Request(`${origin}/remote/deep/link`, { headers: documentHeaders }))
    expect(response.status).toBe(200)
    expect(response.headers.get("content-type")).toBe("text/html; charset=utf-8")
    expect(response.headers.get("cache-control")).toBe("public, max-age=60")
    expect(response.headers.get("x-content-type-options")).toBe("nosniff")
    expect(response.headers.get("referrer-policy")).toBe("strict-origin-when-cross-origin")
    expect(response.headers.get("x-frame-options")).toBe("DENY")
    expect(response.headers.get("cross-origin-opener-policy")).toBe("same-origin")
    expect(response.headers.get("permissions-policy")).toBe(remotePolicy)
    expect(response.headers.get("strict-transport-security")).toBe("max-age=31536000; includeSubDomains")
  })

  test("sets the microphone policy at the Remote document boundary and varies cached responses", async () => {
    const h = await harness({
      assets: {
        fetch: async (request) => new Response(request.method === "HEAD" ? null : "shell", {
          headers: { "content-type": "text/html", vary: "Accept-Encoding" },
        }),
      },
    })
    for (const path of ["/remote", "/remote/", "/remote/chat?session=ses_1"]) {
      const response = await h.router(new Request(`${origin}${path}`, { headers: documentHeaders }))
      expect(response.headers.get("permissions-policy"), path).toBe(remotePolicy)
      expect(response.headers.get("vary")?.toLowerCase().split(/\s*,\s*/), path).toEqual([
        "accept-encoding", "origin", "sec-fetch-site", "sec-fetch-mode", "sec-fetch-dest",
      ])
    }
    for (const path of ["/", "/docs/remote", "/remote-control", "/remote%2Fchat", "/remote/../public"]) {
      const response = await h.router(new Request(`${origin}${path}`, { headers: documentHeaders }))
      expect(response.headers.get("permissions-policy"), path).toBe(deniedPolicy)
    }
    for (const headers of [
      {},
      { "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" },
      { ...directDocumentHeaders, "sec-fetch-dest": "iframe" },
      { ...documentHeaders, "sec-fetch-site": "same-site" },
      { ...documentHeaders, "sec-fetch-site": "cross-site" },
      { ...documentHeaders, "sec-fetch-mode": "same-origin" },
      { ...documentHeaders, "sec-fetch-dest": "iframe" },
      { ...documentHeaders, origin: "https://other.test" },
    ]) {
      const response = await h.router(new Request(`${origin}/remote/chat`, { headers }))
      expect(response.headers.get("permissions-policy"), JSON.stringify(headers)).toBe(deniedPolicy)
      expect(response.headers.get("vary")?.toLowerCase()).toContain("sec-fetch-site")
    }
    const head = await h.router(new Request(`${origin}/remote`, { method: "HEAD", headers: documentHeaders }))
    expect(head.headers.get("permissions-policy")).toBe(deniedPolicy)
    const legacy = await h.router(new Request(`${origin}/remote/rust/chat`, { headers: documentHeaders }))
    expect(legacy.status).toBe(308)
    expect(legacy.headers.get("permissions-policy")).toBe(deniedPolicy)
  })

  test("allows direct Remote document entry only after any legacy redirect", async () => {
    const h = await harness({
      assets: { fetch: async () => new Response("shell", { headers: { "content-type": "text/html" } }) },
    })
    const direct = await h.router(new Request(`${origin}/remote`, { headers: directDocumentHeaders }))
    expect(direct.status).toBe(200)
    expect(direct.headers.get("permissions-policy")).toBe(remotePolicy)
    expect(direct.headers.get("vary")?.toLowerCase()).toContain("sec-fetch-site")

    const redirect = await h.router(new Request(`${origin}/remote/rust/chat`, { headers: directDocumentHeaders }))
    expect(redirect.status).toBe(308)
    expect(redirect.headers.get("location")).toBe("/remote/chat")
    expect(redirect.headers.get("permissions-policy")).toBe(deniedPolicy)
    const canonical = await h.router(new Request(`${origin}${redirect.headers.get("location")}`, { headers: directDocumentHeaders }))
    expect(canonical.status).toBe(200)
    expect(canonical.headers.get("permissions-policy")).toBe(remotePolicy)
    const publicPage = await h.router(new Request(`${origin}/remote-control`, { headers: directDocumentHeaders }))
    expect(publicPage.headers.get("permissions-policy")).toBe(deniedPolicy)
  })

  test("Web SPA entry and exit select the matching document policy without opening public pages", async () => {
    const h = await harness({
      assets: { fetch: async () => new Response("synthetic shell", { headers: { "content-type": "text/html" } }) },
    })
    const policy = async (path: string, headers: Record<string, string>) => {
      const response = await h.router(new Request(new URL(path, origin), { headers }))
      expect(response.status, path).toBe(200)
      return response.headers.get("permissions-policy")
    }
    for (const hop of [
      { from: "/docs", to: "/remote/session?session_id=ses_fixture#voice", before: deniedPolicy, after: remotePolicy },
      { from: "/remote/session?session_id=ses_fixture", to: "/docs/usage/remote#voice-chat", before: remotePolicy, after: deniedPolicy },
      { from: "/remote/usage", to: "/remote-control", before: remotePolicy, after: deniedPolicy },
    ]) {
      expect(await policy(hop.from, directDocumentHeaders)).toBe(hop.before)
      const documentPath = new URL(hop.from, origin).pathname
      expect(remoteDocumentRedirect(documentPath, hop.to, true)).toBeUndefined()
      const result = remoteDocumentRedirect(documentPath, hop.to, false)
      expect(result, `${hop.from} -> ${hop.to}`).toEqual({ href: hop.to, reloadDocument: true, replace: true })
      expect(await policy(result!.href, documentHeaders)).toBe(hop.after)
    }
    expect(await policy("/remote/session?session_id=ses_fixture", directDocumentHeaders)).toBe(remotePolicy)
    expect(remoteDocumentRedirect("/remote/usage", "/remote/session?session_id=ses_fixture", false)).toBeUndefined()
    expect(remoteDocumentRedirect("/remote-other", "/docs", false)).toBeUndefined()
  })

  test("denies microphone access when the Remote shell is not HTML", async () => {
    const h = await harness({ assets: { fetch: async () => Response.json({ asset: true }) } })
    const response = await h.router(new Request(`${origin}/remote/chat`, { headers: documentHeaders }))
    expect(response.status).toBe(200)
    expect(response.headers.get("permissions-policy")).toBe(deniedPolicy)
  })

  test("does not replace a cached Remote document policy on a headerless asset revalidation", async () => {
    const h = await harness({ assets: { fetch: async () => new Response(null, { status: 304 }) } })
    const response = await h.router(new Request(`${origin}/remote/chat`, { headers: documentHeaders }))
    expect(response.status).toBe(304)
    expect(response.headers.get("permissions-policy")).toBeNull()
    expect(response.headers.get("vary")?.toLowerCase()).toContain("sec-fetch-site")
    const unqualified = await h.router(new Request(`${origin}/remote/chat`))
    expect(unqualified.headers.get("permissions-policy")).toBe(deniedPolicy)
  })

  test.each([
    ["camera=(), microphone=(), geolocation=(), payment=()", `${deniedPolicy}, payment=()`],
    ["microphone=(\"https://other.test\"), payment=()", `${deniedPolicy}, payment=()`],
    ["microphone=(\"https://relay.test\" \"https://other.test\"), payment=()", `${remotePolicy}, payment=()`],
    ["camera=*, microphone=*, geolocation=*, payment=()", `${remotePolicy}, payment=()`],
    ["payment=()", `${remotePolicy}, payment=()`],
  ])("retains upstream restrictions without widening the document policy: %s", async (upstream, expected) => {
    const h = await harness({
      assets: {
        fetch: async () => new Response("shell", { headers: { "content-type": "text/html", "permissions-policy": upstream } }),
      },
    })
    const remote = await h.router(new Request(`${origin}/remote`, { headers: documentHeaders }))
    expect(remote.headers.get("permissions-policy")).toBe(expected)
    const publicPage = await h.router(new Request(`${origin}/docs`, { headers: documentHeaders }))
    expect(publicPage.headers.get("permissions-policy")).toBe(`${deniedPolicy}, payment=()`)
  })

  test("adds security headers to worker JSON, redirect, and 404 responses", async () => {
    const h = await harness()
    const unauthorized = await h.router(new Request(`${origin}/api/me`))
    expect(unauthorized.headers.get("x-content-type-options")).toBe("nosniff")
    expect(unauthorized.headers.get("x-frame-options")).toBe("DENY")
    expect(unauthorized.headers.get("permissions-policy")).toBe(deniedPolicy)
    const started = await h.router(new Request(`${origin}/api/auth/google/start`))
    expect(started.headers.get("referrer-policy")).toBe("strict-origin-when-cross-origin")
    expect(started.headers.get("permissions-policy")).toBe(deniedPolicy)
    const missing = await h.router(new Request(`${origin}/nope`))
    expect(missing.status).toBe(404)
    expect(missing.headers.get("x-content-type-options")).toBe("nosniff")
    expect(missing.headers.get("permissions-policy")).toBe(deniedPolicy)
  })

  test("returns the relay upgrade response untouched", async () => {
    const upstream = new Response("upgrade", { status: 200, headers: { "x-relay-marker": "kept" } })
    const h = await harness({ assets: undefined })
    const router = createRouter({
      service: h.service,
      relay: { getByName: () => ({ fetch: async () => upstream }) },
      endpoints: testEndpoints(),
      allowedEmails: new Set([testAllowedEmail]),
      fetch: googleFetch({ jwk: h.identity.jwk, idToken: () => "" }),
      now: () => Date.now(),
    })
    const session = await h.service.signIn({ provider: "google", subject: "subject-1" })
    const device = await enrollDevice(h, session.userID)
    const forwarded = await router(
      new Request(`${origin}${RemoteWebSocketPath.client}?device=${device.deviceID}`, {
        headers: { upgrade: "websocket", "sec-websocket-protocol": moqProtocol, origin, ...sessionCookie(session.token) },
      }),
    )
    expect(forwarded).toBe(upstream)
    expect(forwarded.headers.get("x-relay-marker")).toBe("kept")
    expect(forwarded.headers.get("x-content-type-options")).toBeNull()
  })

  test("reports 404 when no asset binding is configured", async () => {
    const h = await harness()
    expect((await h.router(new Request(`${origin}/`))).status).toBe(404)
  })
})

describe("router: revocation pushes, failure boundaries, and cookie hygiene", () => {
  function clock() {
    let value = 1_700_000_000_000
    return {
      now: () => value,
      advance: (milliseconds: number) => {
        value += milliseconds
      },
    }
  }

  async function serviceWith(options: { readonly failListDevices?: boolean } = {}) {
    const time = clock()
    const store = createMemoryAuthStore()
    const base = createAuthService(store, { now: time.now })
    const service = options.failListDevices
      ? {
          ...base,
          listDevices: async (): Promise<readonly never[]> => {
            throw new Error("device store unavailable")
          },
        }
      : base
    return { time, service }
  }

  test("completes sign-out when device enumeration fails", async () => {
    const { service } = await serviceWith({ failListDevices: true })
    const session = await service.signIn({ provider: "google", subject: "subject-1" })
    const h = await harness({ service })

    const response = await h.router(
      new Request(`${origin}/api/auth/logout`, {
        method: "POST",
        headers: { ...sessionCookie(session.token), ...sameOrigin },
      }),
    )

    expect(response.status).toBe(200)
    expect(response.headers.get("set-cookie")).toContain("Max-Age=0")
    expect(await response.json()).toEqual({ signedOut: true })
    expect((await service.resolveBrowserSession(session.token)).ok).toBe(false)
  })

  test("returns the rotated cookie when device enumeration fails", async () => {
    const { time, service } = await serviceWith({ failListDevices: true })
    const session = await service.signIn({ provider: "google", subject: "subject-2" })
    time.advance(browserSessionTtlMs / 2 + 1)
    const h = await harness({ service })

    const response = await h.router(
      new Request(`${origin}/api/auth/session/refresh`, {
        method: "POST",
        headers: { ...sessionCookie(session.token), ...sameOrigin },
      }),
    )

    expect(response.status).toBe(200)
    const rotated = readCookie(response.headers.get("set-cookie"), "yc_session")
    expect(rotated).toBeTruthy()
    expect(rotated).not.toBe(session.token)
    expect((await service.resolveBrowserSession(rotated ?? "")).ok).toBe(true)
  })

  test("completes sign-out when the relay namespace rejects the push", async () => {
    const { service } = await serviceWith()
    const session = await service.signIn({ provider: "google", subject: "subject-3" })
    const h = await harness({
      service,
      relay: {
        getByName: () => ({
          fetch: async () => {
            throw new Error("relay unavailable")
          },
        }),
      },
    })
    await enrollDevice(h, session.userID)

    const response = await h.router(
      new Request(`${origin}/api/auth/logout`, {
        method: "POST",
        headers: { ...sessionCookie(session.token), ...sameOrigin },
      }),
    )

    expect(response.status).toBe(200)
    expect(response.headers.get("set-cookie")).toContain("Max-Age=0")
  })

  test("answers a failed handler with the generic error envelope", async () => {
    const { service } = await serviceWith({ failListDevices: true })
    const session = await service.signIn({ provider: "google", subject: "subject-4" })
    const h = await harness({ service })

    const response = await h.router(new Request(`${origin}/api/me`, { headers: sessionCookie(session.token) }))

    expect(response.status).toBe(500)
    expect(await response.json()).toEqual({ error: { code: "internal_error", message: "Relay request failed" } })
    expect(response.headers.get("cache-control")).toBe("no-store")
  })

  test("does not clear the cookie for a rotation that lost a concurrent race", async () => {
    const { time, service } = await serviceWith()
    const session = await service.signIn({ provider: "google", subject: "subject-5" })
    time.advance(browserSessionTtlMs / 2 + 1)
    const h = await harness({ service })
    const refresh = () =>
      h.router(
        new Request(`${origin}/api/auth/session/refresh`, {
          method: "POST",
          headers: { ...sessionCookie(session.token), ...sameOrigin },
        }),
      )

    const [first, second] = await Promise.all([refresh(), refresh()])
    const winner = first.status === 200 ? first : second
    const loser = first.status === 200 ? second : first

    expect([first.status, second.status].sort((left, right) => left - right)).toEqual([200, 401])
    expect(readCookie(winner.headers.get("set-cookie"), "yc_session")).toBeTruthy()
    expect(loser.headers.get("set-cookie")).toBeNull()
  })

  test("denies an unknown cookie without deleting it or changing the error envelope", async () => {
    const h = await harness()

    const response = await h.router(new Request(`${origin}/api/me`, { headers: sessionCookie("unknown-token") }))

    expect(response.status).toBe(401)
    expect(await response.json()).toEqual({
      error: { code: "unauthorized", message: "Browser session is not authenticated" },
    })
    expect(response.headers.get("set-cookie")).toBeNull()

    const devices = await h.router(new Request(`${origin}/api/devices`, { headers: sessionCookie("unknown-token") }))
    expect(devices.status).toBe(401)
    expect(devices.headers.get("set-cookie")).toBeNull()
  })

  test("does not let an in-flight request delete the cookie a concurrent rotation installed", async () => {
    const { time, service } = await serviceWith()
    const session = await service.signIn({ provider: "google", subject: "subject-6" })
    time.advance(browserSessionTtlMs / 2 + 1)
    let entered = false
    let release: () => void = () => {}
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    const gated = {
      ...service,
      resolveBrowserSession: async (token: string) => {
        if (!entered) {
          entered = true
          await gate
        }
        return service.resolveBrowserSession(token)
      },
    }
    const h = await harness({ service: gated })
    const headers = { ...sessionCookie(session.token), ...sameOrigin }

    const inFlight = h.router(new Request(`${origin}/api/me`, { headers }))
    for (let attempt = 0; attempt < 200 && !entered; attempt += 1) await Promise.resolve()
    expect(entered).toBe(true)

    const rotated = await h.router(new Request(`${origin}/api/auth/session/refresh`, { method: "POST", headers }))
    expect(rotated.status).toBe(200)
    const fresh = readCookie(rotated.headers.get("set-cookie"), "yc_session")
    expect(fresh).toBeTruthy()

    release()
    const stale = await inFlight
    expect(stale.status).toBe(401)
    expect(stale.headers.get("set-cookie")).toBeNull()
    expect((await service.resolveBrowserSession(fresh ?? "")).ok).toBe(true)
  })
})

describe("router: retired MCP events authorization", () => {
  async function issueDeviceTokens(h: Harness, device: Awaited<ReturnType<typeof enrollDevice>>) {
    const challenge = await h.router(jsonRequest(`${origin}/api/devices/challenge`, { deviceID: device.deviceID }))
    expect(challenge.status).toBe(200)
    const challengeBody = (await challenge.json()) as { challengeID: string; nonce: string }
    const signature = base64UrlEncode(
      new Uint8Array(
        await crypto.subtle.sign(
          { name: "ECDSA", hash: "SHA-256" },
          device.pair.privateKey,
          new TextEncoder().encode(deviceSignaturePayload(challengeBody.challengeID, challengeBody.nonce)),
        ),
      ),
    )
    const issued = await h.router(jsonRequest(`${origin}/api/devices/token`, { deviceID: device.deviceID, challengeID: challengeBody.challengeID, signature }))
    expect(issued.status).toBe(200)
    return (await issued.json()) as { accessToken: string; refreshToken: string }
  }

  test("returns 404 for anonymous, browser and enrolled-device credentials without forwarding or rotation", async () => {
    const h = await harness()
    const owner = await signIn(h, "owner")
    const device = await enrollDevice(h, owner.userID)
    const tokens = await issueDeviceTokens(h, device)
    h.relayCalls.length = 0
    const url = `${origin}/api/devices/${device.deviceID}/mcp/events/authorize`
    for (const headers of [{}, sessionCookie(owner.token), { authorization: `Bearer ${tokens.accessToken}` }])
      for (const method of ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]) {
        const response = await h.router(new Request(url, { method, headers }))
        expect(response.status).toBe(404)
        expect(await response.json()).toEqual({ error: { code: "invalid_message", message: "Not found" } })
      }
    expect(h.relayCalls).toEqual([])
    const refreshed = await h.router(jsonRequest(`${origin}/api/devices/refresh`, { deviceID: device.deviceID, refreshToken: tokens.refreshToken }))
    expect(refreshed.status).toBe(200)
  })

})

test("a daily D1 block fails closed, reports the UTC reset and does not replay the request", async () => {
  const store = createMemoryAuthStore()
  const attempts: number[] = []
  const now = 1_700_000_000_000
  const reset = (Math.floor(now / 86_400_000) + 1) * 86_400_000
  const service = createAuthService({
    ...store,
    async listDevices(id) {
      attempts.push(h.at())
      if (h.at() < reset) throw new Error("D1_ERROR: exceeded the daily limit for rows read")
      return store.listDevices(id)
    },
  }, { now: () => now })
  const h = await harness({ service })
  const session = await service.signIn({ provider: "google", subject: "daily-block" })
  const read = () => h.router(new Request(`${origin}/api/me`, { headers: sessionCookie(session.token) }))
  const blocked = await read()
  expect(blocked.status).toBe(429)
  expect(blocked.headers.get("retry-after")).toBe(String((reset - now) / 1000))
  expect(await blocked.json()).toMatchObject({ error: { code: "rate_limited" } })
  expect(h.relayCalls).toEqual([])
  h.advance(reset - now)
  expect(attempts).toEqual([now])
  expect((await read()).status).toBe(200)
  expect(attempts).toEqual([now, reset])
})
