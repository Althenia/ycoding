import { expect, test } from "bun:test"
import { buildAppAllow, buildAppCsp, isAppView, sanitizeCspDomains } from "./mcp-app"

test("validates MCP app views, metadata, and byte limits", () => {
  const view = { resourceUri: "ui://view", html: "<p>ok</p>", tool: "open", input: {}, output: null }
  expect(isAppView(view)).toBe(true)
  expect(isAppView({
    ...view,
    csp: { connectDomains: ["https://api.example.com"], resourceDomains: ["https://cdn.example.com"] },
    permissions: { clipboardWrite: true, camera: false },
    prefersBorder: true,
  })).toBe(true)
  expect(isAppView({ ...view, resourceUri: "" })).toBe(false)
  expect(isAppView({ ...view, html: "é".repeat(131_073) })).toBe(false)
  expect(isAppView({ ...view, input: undefined })).toBe(false)
  expect(isAppView({ ...view, csp: { connectDomains: [123] } })).toBe(false)
  expect(isAppView({ ...view, permissions: { camera: "yes" } })).toBe(false)
  expect(isAppView({ ...view, prefersBorder: "true" })).toBe(false)
})

test("sanitizes CSP domains and builds strict CSP and allow attributes", () => {
  expect(sanitizeCspDomains([
    "https://api.example.com",
    "wss://*.example.com",
    "https://evil.test; script-src 'unsafe-inline'",
    "javascript:alert(1)",
    "data:text/html,hi",
  ])).toEqual(["https://api.example.com", "wss://*.example.com"])

  const csp = buildAppCsp({
    connectDomains: ["https://api.example.com"],
    resourceDomains: ["https://cdn.example.com"],
    frameDomains: ["https://embed.example.com"],
    baseUriDomains: ["https://base.example.com"],
  })
  expect(csp).toContain("default-src 'none'")
  expect(csp).toContain("connect-src https://api.example.com")
  expect(csp).toContain("script-src 'unsafe-inline' 'unsafe-eval' https://cdn.example.com")
  expect(csp).toContain("frame-src https://embed.example.com")
  expect(csp).toContain("base-uri https://base.example.com")
  expect(csp).toContain("object-src 'none'")

  expect(buildAppAllow(undefined)).toBeUndefined()
  expect(buildAppAllow({ camera: false, clipboardWrite: true, geolocation: true })).toBe("geolocation; clipboard-write")
})
