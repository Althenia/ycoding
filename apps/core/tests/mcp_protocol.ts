import { appendFileSync } from "node:fs"
import { PROTOCOL_VERSION_META_KEY, Server } from "@modelcontextprotocol/server"
import { serveStdio, StdioServerTransport } from "@modelcontextprotocol/server/stdio"

const era = process.env.MCP_PROTOCOL_ERA
const log = (line: string) => appendFileSync(process.env.MCP_PROTOCOL_LOG!, `${line}\n`)
const refusals = {
  legacy: { code: -32601, message: "Method not found" },
  unsupported: { code: -32022, message: "Unsupported protocol version", data: { supported: ["2027-01-01"] } },
}

const build = () => {
  const server = new Server({ name: "protocol", version: "1.0.0" }, { capabilities: { tools: {} } })
  server.setRequestHandler("tools/list", () => ({
    tools: [{ name: "protocol", inputSchema: { type: "object" as const, properties: {} } }],
  }))
  server.setRequestHandler("tools/call", (_request, ctx) => {
    const envelope: Record<string, unknown> | undefined = ctx.mcpReq.envelope
    const claimed = envelope?.[PROTOCOL_VERSION_META_KEY]
    return {
      content: [
        {
          type: "text" as const,
          text: typeof claimed === "string" ? claimed : String(server.getNegotiatedProtocolVersion()),
        },
      ],
    }
  })
  return server
}

const legacy = async () => {
  const transport = new StdioServerTransport()
  await build().connect(transport)
  const deliver = transport.onmessage
  transport.onmessage = (message) => {
    const method = "method" in message ? message.method : undefined
    if (method === "initialize") log(method)
    if (method !== "server/discover" || !("id" in message)) return deliver?.(message)
    log(method)
    if (era === "exits") process.exit(0)
    if (era === "silent") return
    void transport.send({ jsonrpc: "2.0", id: message.id, error: refusals[era as keyof typeof refusals] })
  }
}

log("spawn")
if (era === "modern") serveStdio(build)
if (era !== "modern") await legacy()
