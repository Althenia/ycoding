import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { MacSetupPanel } from "./interaction-control-mac"

const html = (capabilities: Record<string, unknown>) =>
  renderToString(() => <MacSetupPanel capabilities={capabilities} features={{ macControl: true }} onRefresh={() => {}} />).replace(/<!--[^>]*-->/g, "")

describe("Mac setup", () => {
  test("a Mac with a missing grant shows the Live Control heading, its access row and Privacy settings", () => {
    const body = html({ accessibility: "granted", screenRecording: "missing" })
    expect(body).toContain("Set up Live Control")
    expect(body).toContain("Privacy settings")
    expect(body.indexOf("Selected features")).toBeGreaterThan(body.indexOf("<summary>More</summary>"))
  })
})
