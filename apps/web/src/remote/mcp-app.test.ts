import { expect, test } from "bun:test"
import { isAppView } from "./mcp-app"

test("validates MCP app views and their byte limit", () => {
  const view = { resourceUri: "ui://view", html: "<p>ok</p>", tool: "open", input: {}, output: null }
  expect(isAppView(view)).toBe(true)
  expect(isAppView({ ...view, resourceUri: "" })).toBe(false)
  expect(isAppView({ ...view, html: "é".repeat(131_073) })).toBe(false)
  expect(isAppView({ ...view, input: undefined })).toBe(false)
})
