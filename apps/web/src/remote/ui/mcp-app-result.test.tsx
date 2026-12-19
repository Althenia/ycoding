import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { McpAppResult } from "./mcp-app-result"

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
