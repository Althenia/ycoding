/**
 * Deployed auth-boundary smoke check. Read-only and credential-free: it proves
 * the deployed worker exposes no unauthenticated relay path.
 *
 * Usage: bun infra/cloudflare/test/smoke.ts https://ycoding-cloud.<account>.workers.dev
 */

import { MOQ_SUBPROTOCOL } from "../../../apps/shared/src/protocol/v5/moq"

export async function smoke(base: string, request: typeof fetch = fetch) {
  const origin = new URL(base).origin
  const checks: string[] = []

  const health = await request(`${origin}/health`)
  expect(health.status === 200, `/health returned ${health.status}`)
  expect((await health.json()).status === "ok", "/health did not report ok")
  checks.push("GET /health 200")

  const landing = await request(`${origin}/`, { headers: { "sec-fetch-mode": "navigate" } })
  expect(landing.status === 200, `/ returned ${landing.status}`)
  expect(landing.headers.get("content-type")?.includes("text/html") === true, "/ is not HTML")
  expect(landing.headers.get("x-frame-options") === "DENY", "/ is missing baseline security headers")
  checks.push("GET / serves the built landing page with security headers")

  const changelog = await request(`${origin}/changelog`, { headers: { "sec-fetch-mode": "navigate" } })
  expect(
    changelog.status === 200 && changelog.headers.get("content-type")?.includes("text/html") === true,
    "/changelog did not return HTML",
  )
  checks.push("GET /changelog serves the built Web page")

  const deepLink = await request(`${origin}/remote/status`, { headers: { "sec-fetch-mode": "navigate" } })
  expect(deepLink.status === 200, `/remote/status returned ${deepLink.status}`)
  expect(deepLink.headers.get("content-type")?.includes("text/html") === true, "SPA deep link is not HTML")
  checks.push("GET /remote/status falls back to the SPA shell")

  const apiNavigation = await request(`${origin}/api/me`, {
    headers: { "sec-fetch-mode": "navigate", accept: "text/html" },
  })
  expect(apiNavigation.status === 401, `API navigation returned ${apiNavigation.status}`)
  expect(
    apiNavigation.headers.get("content-type")?.includes("application/json") === true,
    "API navigation was masked by the SPA fallback",
  )
  checks.push("SPA fallback never masks API routes")

  const me = await request(`${origin}/api/me`)
  expect(me.status === 401, `/api/me without a session returned ${me.status}`)
  checks.push("GET /api/me unauthenticated 401")

  const enrollments = await request(`${origin}/api/devices/enrollments`, { method: "POST" })
  expect(enrollments.status === 403, `/api/devices/enrollments without an Origin returned ${enrollments.status}`)
  checks.push("POST /api/devices/enrollments without Origin 403")

  const upgrade = {
    connection: "Upgrade",
    upgrade: "websocket",
    "sec-websocket-version": "13",
    "sec-websocket-key": btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(16)))),
  }
  for (const version of [4, 5]) {
    const prefix = version === 5 ? "/moq/v5" : "/ws/v4"
    const agent = `${prefix}/agent`
    const client = `${prefix}/client?device=dev_unknown`
    const offer = version === 5 ? { "sec-websocket-protocol": MOQ_SUBPROTOCOL } : {}
    for (const { path, headers, status, condition } of [
      { path: agent, headers: { ...upgrade, ...offer }, status: 401, condition: "without a device credential" },
      { path: client, headers: { ...upgrade, ...offer }, status: 403, condition: "without Origin" },
      {
        path: client,
        headers: { ...upgrade, ...offer, origin: "https://cross-origin.invalid" },
        status: 403,
        condition: "with a foreign Origin",
      },
      { path: client, headers: { ...upgrade, ...offer, origin }, status: 401, condition: "without a browser session" },
    ]) {
      const response = await request(`${origin}${path}`, { headers })
      expect(response.status === status, `${path} ${condition} returned ${response.status}`)
      checks.push(`GET ${path} ${condition} ${status}`)
    }
  }

  for (const retired of [
    "/ws/v3/agent",
    "/ws/v3/client",
    "/ws/v5/agent",
    "/ws/v5/client",
    "/ws/smoke/agent",
    "/ws/smoke/client",
    "/ws",
  ])
    expect((await request(`${origin}${retired}`)).status === 404, `${retired} is still routed`)
  checks.push("no unauthenticated relay route")

  const challenge = await request(`${origin}/api/devices/challenge`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ deviceID: "dev_unknown" }),
  })
  expect(challenge.status === 401, `challenge for an unknown device returned ${challenge.status}`)
  checks.push("POST /api/devices/challenge unknown device 401")

  for (const line of checks) console.log(`ok - ${line}`)
  console.log("Authenticated relay auth-boundary smoke passed")
}

if (import.meta.main) {
  const base = process.argv[2]
  if (!base) throw new Error("usage: bun infra/cloudflare/test/smoke.ts <https://worker-host>")
  await smoke(base)
}

function expect(condition: boolean, message: string): void {
  if (!condition) throw new Error(`Smoke check failed: ${message}`)
}
