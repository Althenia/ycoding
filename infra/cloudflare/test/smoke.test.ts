import { expect, test } from "bun:test"
import { smoke } from "./smoke"

test("smoke checks both current relay routes and retired v5 paths", async () => {
  const origin = "https://relay.example"
  const expected = [
    ["GET", "/health", 200],
    ["GET", "/", 200],
    ["GET", "/changelog", 200],
    ["GET", "/remote/status", 200],
    ["GET", "/api/me", 401],
    ["GET", "/api/me", 401],
    ["POST", "/api/devices/enrollments", 403],
    ...["/ws/v4", "/moq/v5"].flatMap((prefix) => [
      ["GET", `${prefix}/agent`, 401],
      ["GET", `${prefix}/client?device=dev_unknown`, 403],
      ["GET", `${prefix}/client?device=dev_unknown`, 403],
      ["GET", `${prefix}/client?device=dev_unknown`, 401],
    ]),
    ...[
      "/ws/v3/agent",
      "/ws/v3/client",
      "/ws/v5/agent",
      "/ws/v5/client",
      "/ws/smoke/agent",
      "/ws/smoke/client",
      "/ws",
    ].map((path) => ["GET", path, 404]),
    ["POST", "/api/devices/challenge", 401],
  ] as const
  let index = 0
  const request: typeof fetch = async (input, init) => {
    if (typeof input !== "string") throw new Error("Expected a URL string")
    const url = new URL(input)
    const entry = expected[index++]
    if (!entry) throw new Error("Unexpected request")
    expect([init?.method ?? "GET", url.pathname + url.search]).toEqual([entry[0], entry[1]])
    const headers = new Headers(init?.headers)
    if (url.pathname.startsWith("/moq/v5/")) {
      expect(headers.get("upgrade")).toBe("websocket")
      expect(headers.get("sec-websocket-protocol")).toBe("qmux-01.moqt-16")
    }
    if (url.pathname === "/health") return Response.json({ status: "ok" })
    if (["/", "/changelog", "/remote/status"].includes(url.pathname))
      return new Response("html", { headers: { "content-type": "text/html", "x-frame-options": "DENY" } })
    return new Response(null, { status: Number(entry[2]), headers: { "content-type": "application/json" } })
  }
  await smoke(origin, request)
  expect(index).toBe(expected.length)
})
