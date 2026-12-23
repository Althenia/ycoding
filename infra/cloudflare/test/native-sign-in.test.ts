import { describe, expect, test } from "bun:test"
import { sha256Base64Url } from "../src/auth/crypto"
import { createAuthService } from "../src/auth/service"
import { createRouter } from "../src/router"
import { createMemoryAuthStore } from "./support/memory-store"
import { testEndpoints } from "./support/google"

const origin = "https://relay.test"
const redirectUri = "http://127.0.0.1:49321/callback"
const verifier = "v".repeat(43)
const state = "s".repeat(32)

async function harness() {
  let now = 1_700_000_000_000
  const service = createAuthService(createMemoryAuthStore(), { now: () => now })
  const browser = await service.signIn({ provider: "google", subject: "native-owner" })
  const router = createRouter({ service, endpoints: testEndpoints(), allowedEmails: new Set(), now: () => now,
    fetch: Object.assign(async () => { throw new Error("Unexpected outbound request") }, { preconnect: () => {} }),
    relay: { getByName: () => ({ fetch: async () => Response.json({ online: false }) }) },
  })
  const query = async (over: Record<string, string> = {}) =>
    new URLSearchParams({ app: "Desktop", host: "Studio <Mac>", redirect_uri: redirectUri, state, code_challenge: await sha256Base64Url(verifier), ...over })
  const page = async (token: string | null, over: Record<string, string> = {}) =>
    router(new Request(`${origin}/api/auth/native/authorize?${await query(over)}`, { headers: token === null ? {} : { cookie: `yc_session=${token}` } }))
  const decide = async (decision: string, headers: Record<string, string> = { origin }, over: Record<string, string> = {}) =>
    router(new Request(`${origin}/api/auth/native/authorize`, {
      method: "POST",
      headers: { cookie: `yc_session=${browser.token}`, "content-type": "application/x-www-form-urlencoded", ...headers },
      body: new URLSearchParams([...(await query(over)), ["decision", decision]]).toString(),
    }))
  const code = async () => new URL((await decide("allow")).headers.get("location") ?? "").searchParams.get("code") ?? ""
  const redeem = (body: Record<string, string>) =>
    router(new Request(`${origin}/api/auth/native/token`, { method: "POST", headers: { origin, "content-type": "application/json" }, body: JSON.stringify(body) }))
  const api = (token: string, path: string, method = "GET") =>
    router(new Request(`${origin}${path}`, { method, headers: { origin, cookie: `yc_session=${token}` } }))
  return { browser, page, decide, code, redeem, api, advance: (ms: number) => { now += ms } }
}

const session = (response: Response) => /yc_session=([^;]+)/.exec(response.headers.get("set-cookie") ?? "")?.[1] ?? ""

describe("native app sign-in", () => {
  test("a signed-in person sees the app, host and account and can allow it", async () => {
    const h = await harness()
    const page = await h.page(h.browser.token)
    const html = await page.text()
    expect(page.status).toBe(200)
    expect(page.headers.get("cache-control")).toBe("no-store")
    for (const text of ["Desktop", "Studio &#60;Mac&#62;", h.browser.userID, "Allow", "Cancel"]) expect(html).toContain(text)
    expect(html).not.toContain("<Mac>")
    expect(html).not.toContain(h.browser.token)

    const allowed = await h.decide("allow")
    const location = new URL(allowed.headers.get("location") ?? "")
    expect(allowed.status).toBe(303)
    expect(`${location.origin}${location.pathname}`).toBe(redirectUri)
    expect(location.searchParams.get("state")).toBe(state)
    expect(location.searchParams.get("code")?.length).toBeGreaterThan(20)
    expect(location.href).not.toContain(h.browser.token)
  })

  test("a signed-out person is offered sign-in that returns to this request and gets no form", async () => {
    const h = await harness()
    const html = await (await h.page(null)).text()
    expect(html).toContain("/api/auth/google/start?redirect_after=%2Fapi%2Fauth%2Fnative%2Fauthorize")
    expect(html).not.toContain("<form")
  })

  test("cancel returns to the app without a code", async () => {
    const h = await harness()
    const location = new URL((await h.decide("cancel")).headers.get("location") ?? "")
    expect(location.searchParams.get("error")).toBe("cancelled")
    expect(location.searchParams.get("state")).toBe(state)
    expect(location.searchParams.has("code")).toBe(false)
  })

  test("the code and verifier buy a session that is revoked without ending the browser session", async () => {
    const h = await harness()
    const redeemed = await h.redeem({ code: await h.code(), verifier, redirectUri })
    const native = session(redeemed)
    expect(redeemed.status).toBe(204)
    expect(native).not.toBe("")
    expect(native).not.toBe(h.browser.token)
    expect((await h.api(native, "/api/devices")).status).toBe(200)
    expect((await h.api(native, "/api/auth/logout", "POST")).status).toBe(200)
    expect((await h.api(native, "/api/devices")).status).toBe(401)
    expect((await h.api(h.browser.token, "/api/devices")).status).toBe(200)
  })

  test("a code works once, for five minutes, with its own verifier and loopback address", async () => {
    const h = await harness()
    const reused = await h.code()
    await h.redeem({ code: reused, verifier, redirectUri })
    expect((await h.redeem({ code: reused, verifier, redirectUri })).status).toBe(400)

    const expired = await h.code()
    h.advance(5 * 60 * 1000)
    expect((await h.redeem({ code: expired, verifier, redirectUri })).status).toBe(410)

    const guessed = await h.code()
    expect((await h.redeem({ code: guessed, verifier: "w".repeat(43), redirectUri })).status).toBe(400)
    expect((await h.redeem({ code: guessed, verifier, redirectUri })).status).toBe(400)

    const foreign = await h.code()
    expect((await h.redeem({ code: foreign, verifier, redirectUri: "http://127.0.0.1:50000/callback" })).status).toBe(400)
    expect((await h.redeem({ code: "x".repeat(43), verifier, redirectUri })).status).toBe(400)
  })

  test("only a same-origin decision for a loopback address is accepted", async () => {
    const h = await harness()
    expect((await h.decide("allow", {})).status).toBe(403)
    expect((await h.decide("allow", { origin: "https://evil.test" })).status).toBe(403)
    for (const redirect of ["https://evil.test/callback", "http://localhost:49321/callback", "http://127.0.0.1.evil.test:1/callback", "http://127.0.0.1:80/callback"]) {
      expect((await h.decide("allow", { origin }, { redirect_uri: redirect })).status).toBe(400)
      expect((await h.page(h.browser.token, { redirect_uri: redirect })).status).toBe(400)
    }
  })
})
