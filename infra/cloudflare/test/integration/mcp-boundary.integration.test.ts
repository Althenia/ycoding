import { expect, test } from "bun:test"
import { rm } from "node:fs/promises"
import path from "node:path"
import type { Subprocess } from "bun"
import { createLocalWorker, reservePort, startLocalWorker, type LocalWorker } from "../support/local-worker"

test("local workerd refuses retired MCP ingress and internal dispatch without a D1 schema", async () => {
  const root = new URL("../../../../", import.meta.url).pathname
  const port = await reservePort()
  const origin = `http://127.0.0.1:${port}`
  let local: LocalWorker | undefined
  let child: Subprocess | undefined
  let output = Promise.resolve("")
  try {
    local = await createLocalWorker({ name: "ycoding-mcp-boundary-local", entrypoint: path.join(root, "infra/cloudflare/test/support/mcp-boundary-worker.ts") })
    child = await startLocalWorker(local, port, "pipe")
    if (child.stderr instanceof ReadableStream) output = new Response(child.stderr).text()
    const paths = [
      "/api/mcp", "/api/mcp/", "/api/mcp/devices/device", "/api/mcp/device/device",
      ...["register", "authorize", "login", "google/callback", "consent", "token", "revoke"].map((name) => `/api/mcp/oauth/${name}`),
      "/.well-known", "/.well-known/oauth-authorization-server",
      "/.well-known/oauth-protected-resource/api/mcp/devices/device", "/api/devices/device/mcp/events/authorize",
    ]
    for (const target of paths)
      for (const method of ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "PROPFIND"]) {
        const response = await fetch(`${origin}${target}`, {
          method, redirect: "manual", headers: { accept: "text/html", authorization: "Bearer synthetic-token", cookie: "yc_mcp_auth=synthetic" },
        })
        expect(response.status, `${method} ${target}`).toBe(404)
        expect(response.headers.get("content-type")).toContain("application/json")
        expect(response.headers.get("www-authenticate")).toBeNull()
        expect(response.headers.get("set-cookie")).toBeNull()
        if (method !== "HEAD") expect(await response.json()).toEqual({ error: { code: "invalid_message", message: "Not found" } })
      }
    for (const target of ["/_ycoding/mcp", "/_ycoding/mcp-events/authorize"])
      for (const trusted of ["true", "false"])
        for (const method of ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]) {
          const response = await fetch(`${origin}/__fixture/relay?path=${encodeURIComponent(target)}&trusted=${trusted}`, { method })
          expect(response.status, `${method} ${target}, trusted=${trusted}`).toBe(404)
        }
    const presence = await fetch(`${origin}/__fixture/relay?path=/_ycoding/presence&trusted=true`)
    expect(presence.status).toBe(200)
    expect(await presence.json()).toEqual({ online: false })
    expect((await fetch(`${origin}/api/me`)).status).toBe(401)
    expect((await fetch(`${origin}/ws/v4/agent`, { headers: { upgrade: "websocket" } })).status).toBe(401)
    expect((await fetch(`${origin}/ws/v4/client`, { headers: { upgrade: "websocket", origin } })).status).toBe(401)
    const asset = await fetch(`${origin}/remote/session/ses_fixture`)
    expect(asset.status).toBe(200)
    expect(asset.headers.get("content-type")).toContain("text/html")
  } finally {
    child?.kill()
    if (child) await child.exited
    const diagnostics = await output
    if (local) await rm(local.root, { recursive: true, force: true })
    expect(diagnostics).not.toContain("Uncaught")
  }
}, 60_000)
