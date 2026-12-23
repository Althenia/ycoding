import { expect, test } from "bun:test"
import { readWireMessage, prepareRemoteRequest } from "../../../shared/src/remote/wire"
import { decodeStrict } from "../../../shared/src/protocol/v5/index"
import { remotePayloadCodecs } from "../../../shared/src/remote/client"
import { emptyMcpDraft, mcpAddition, readMcpServers } from "./mcp-servers"

test("the Web draft only ever adds an HTTPS server", () => {
  const added = mcpAddition({ ...emptyMcpDraft, name: "docs", url: "https://example.test/mcp", secrets: "x-team: docs" })
  expect(added).toEqual({ server: "docs", config: { type: "remote", url: "https://example.test/mcp", headers: { "x-team": "docs" } } })
})

test("an HTTPS server is accepted and other addresses are refused", () => {
  expect(mcpAddition({ ...emptyMcpDraft, name: "search", url: "https://example.test/mcp" })).toEqual({ server: "search", config: { type: "remote", url: "https://example.test/mcp" } })
  for (const url of ["http://example.test/mcp", "https://user:pw@example.test/mcp", "file:///etc/passwd", "nonsense"])
    expect(typeof mcpAddition({ ...emptyMcpDraft, name: "search", url })).toBe("string")
})

test("remote MCP requests carry the Session scope and never a Location", () => {
  for (const [operation, input] of [["mcp.list", {}], ["mcp.connect", { server: "docs" }], ["mcp.disconnect", { server: "docs" }], ["mcp.add", { server: "docs", config: { type: "remote", url: "https://example.test/mcp" } }]] as const) {
    const request = prepareRemoteRequest(operation, { sessionID: "ses_browser", input })
    const codec = remotePayloadCodecs.get(operation)!
    const decoded = readWireMessage(codec.request.schema, decodeStrict(codec.request.schema, request.payload)) as { readonly query?: { readonly location?: unknown } }
    expect(request.scope.target.case).toBe("session")
    expect(decoded.query?.location).toBeUndefined()
  }
})

test("a failed server shows its reason", () => {
  expect(readMcpServers({ data: [{ name: "docs", status: { status: "failed", error: "refused" } }] })).toEqual([{ name: "docs", status: "failed", error: "refused" }])
})
