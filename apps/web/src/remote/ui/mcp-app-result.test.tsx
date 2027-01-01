import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { appCandidate, currentAppSource, McpAppResult } from "./mcp-app-result"

test("subscription videos: neither the picker nor a retained callback exposes video jobs as MCP results", () => {
  const source = { deviceID: "d", sessionID: "s", generation: 1, messageID: "m", callID: "c" }
  const tool = { kind: "tool", name: "video_gen", callID: "c", content: [], status: "completed" } as const
  for (const part of [tool, { ...tool, name: "execute", structured: { toolCalls: [{ name: "video_gen" }] } }]) {
    const view = { id: "s", messages: [{ kind: "assistant", id: "m", created: 1, parts: [part] }] } as const
    const state = { activeDeviceID: "d", activeSessionID: "s", generation: 1, view }
    expect([appCandidate(part), currentAppSource({ ...source, name: part.name }, state)]).toEqual([false, false])
  }
})

describe("McpAppResult screen 100", () => {
  test("labels the completed tool result and offers an Interactive / Text toggle contract", () => {
    const html = renderToString(() => (
      <McpAppResult
        scope="ses_1/msg_1/call_1"
        text="Mac build and web checks passed."
        load={async () => ({
          resourceUri: "ui://checks/release",
          html: "<p>Mac build passed</p>",
          tool: "release_checks",
          input: {},
          output: { content: [{ type: "text", text: "Mac build and web checks passed." }] },
        })}
        onOpen={() => {}}
      />
    ))
    expect(html).toContain("MCP app · Completed tool result")
    expect(html).toContain("Show MCP App")
  })
})

test("a completed MCP result loses authority on call replacement, not on an unrelated message update", async () => {
  const { currentAppSource } = await import("./mcp-app-result")
  const source = { deviceID: "d", sessionID: "s", generation: 5, messageID: "m", callID: "c", name: "forecast", sourceEpoch: "one" }
  const part = { kind: "tool" as const, name: "forecast", status: "completed" as const, callID: "c", content: [] }
  const message = { kind: "assistant" as const, id: "m", created: 1, parts: [part] }
  const view = { id: "s", sourceEpoch: "one", messages: [message, { ...message, id: "sibling" }] }
  const state = { activeDeviceID: "d", activeSessionID: "s", generation: 5, view }
  expect(currentAppSource(source, state)).toBe(true)
  for (const image of [{ ...part, name: "image_gen" }, { ...part, name: "execute", structured: { toolCalls: [{ name: "image_gen" }] } }]) {
    expect(currentAppSource({ ...source, name: image.name }, { ...state, view: { ...view, messages: [{ ...message, parts: [image] }] } })).toBe(false)
  }
  expect(currentAppSource(source, { ...state, view: { ...view, messages: [{ ...message, parts: [{ ...part, status: "running" }] }] } })).toBe(false)
  expect(currentAppSource(source, { ...state, view: { ...view, messages: [{ ...message, id: "sibling" }] } })).toBe(false)
  expect(currentAppSource(source, { ...state, view: { ...view, sourceEpoch: "two" } })).toBe(false)
  expect(currentAppSource(source, { ...state, generation: 6 })).toBe(false)
  expect(currentAppSource(source, { ...state, activeDeviceID: "other" })).toBe(false)
})
