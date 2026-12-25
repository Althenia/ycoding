import { expect, test } from "bun:test"
import { readWireMessage, prepareRemoteRequest, writeWireMessage } from "../../../shared/src/remote/wire"
import { decodeStrict } from "../../../shared/src/protocol/v5/index"
import { decodeRemoteResult, remotePayloadCodecs } from "../../../shared/src/remote/client"
import { emptyMcpDraft, mcpAddition, mcpRequest, mcpTemplateLine, readMcpServers, readMcpTemplates } from "./mcp-servers"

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

test("each refused address names its own reason and builds no request", () => {
  const refusal = (url: string) => mcpAddition({ ...emptyMcpDraft, name: "docs", url })
  for (const command of ["npx -y @scope/server", "/usr/local/bin/server", "./server --stdio", "~/bin/server"])
    expect(refusal(command)).toBe("A server that runs a command must be added on the machine itself. Nothing was sent.")
  expect(refusal("http://example.test/mcp")).toBe("Use an HTTPS address.")
  expect(refusal("https://user:pw@example.test/mcp")).toBe("Remove the user name and password from the address.")
  expect(refusal("nonsense")).toBe("Enter a complete HTTPS address.")
})

test("a template read names the Session or workspace and never a Location", () => {
  for (const [target, scope] of [[{ sessionID: "ses_browser" }, "session"], [{ workspaceID: "ws_browser" }, "workspace"]] as const) {
    const request = prepareRemoteRequest("mcp.resource.catalog", mcpRequest(target))
    const codec = remotePayloadCodecs.get("mcp.resource.catalog")!
    const decoded = readWireMessage(codec.request.schema, decodeStrict(codec.request.schema, request.payload)) as { readonly query?: { readonly location?: unknown } }
    expect(request.scope.target.case).toBe(scope)
    expect(decoded.query?.location).toBeUndefined()
  }
})

test("the machine's answer gives each server's templates with their server", () => {
  const codec = remotePayloadCodecs.get("mcp.resource.catalog")!
  const message = writeWireMessage(codec.result.schema, {
    location: { directory: "/work/app", project: { id: "prj_app", directory: "/work/app" } },
    data: {
      resources: [{ server: "docs", name: "guide", uri: "docs://guide" }],
      templates: [
        { server: "docs", name: "page", uriTemplate: "docs://page/{id}", description: "One page" },
        { server: "search", name: "query", uriTemplate: "search://{term}" },
      ],
    },
  })
  const bytes = codec.result.encode(message)
  const value = readWireMessage(codec.result.schema, decodeRemoteResult("mcp.resource.catalog", { typeName: codec.result.schema.typeName, payload: bytes } as never))
  expect(readMcpTemplates(value)).toEqual([
    { server: "docs", name: "page", uriTemplate: "docs://page/{id}", description: "One page" },
    { server: "search", name: "query", uriTemplate: "search://{term}" },
  ])
  expect(readMcpTemplates({ data: {} })).toBeUndefined()
})

test("each server says how many templates it has, that it has none, or why they are not listed", () => {
  const templates = [
    { server: "docs", name: "page", uriTemplate: "docs://page/{id}" },
    { server: "docs", name: "tag", uriTemplate: "docs://tag/{id}" },
    { server: "search", name: "query", uriTemplate: "search://{term}" },
  ]
  expect(mcpTemplateLine({ name: "docs", status: "connected" }, templates)).toBe("2 resource templates")
  expect(mcpTemplateLine({ name: "search", status: "connected" }, templates)).toBe("1 resource template")
  expect(mcpTemplateLine({ name: "bare", status: "connected" }, templates)).toBe("No resource templates")
  for (const status of ["pending", "disabled", "failed", "needs_auth", "needs_client_registration"] as const)
    expect(mcpTemplateLine({ name: "docs", status }, templates)).toBe("Resource templates are listed once it is connected")
  expect(mcpTemplateLine({ name: "docs", status: "connected" }, "unread")).toBe("Resource templates could not be read")
  expect(mcpTemplateLine({ name: "docs", status: "connected" }, undefined)).toBe("Reading resource templates…")
})
