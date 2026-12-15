import { Server } from "@modelcontextprotocol/server"
import { StdioServerTransport } from "@modelcontextprotocol/server/stdio"

const server = new Server({ name: "timeout", version: "1.0.0" }, {
  capabilities: { tools: {}, prompts: {}, resources: {} },
})
const slow = async (name, result) => {
  if (name !== "slow") throw new Error("Unexpected timeout fixture request")
  await Bun.sleep(100)
  return result
}
server.setRequestHandler("tools/list", async () => {
  const catalog = { tools: [{ name: "slow", inputSchema: { type: "object", properties: {}, additionalProperties: false } }] }
  return process.env.MCP_TIMEOUT_TARGET === "catalog" ? slow("slow", catalog) : catalog
})
server.setRequestHandler("tools/call", request => {
  if (Object.keys(request.params.arguments ?? {}).length) throw new Error("Unexpected tool arguments")
  return slow(request.params.name, { content: [], isError: false })
})
server.setRequestHandler("prompts/list", () => ({ prompts: [{ name: "slow" }] }))
server.setRequestHandler("prompts/get", request => slow(request.params.name, { messages: [] }))
server.setRequestHandler("resources/list", () => ({ resources: [{ name: "slow", uri: "test://slow" }] }))
server.setRequestHandler("resources/read", request => {
  if (request.params.uri !== "test://slow") throw new Error("Unexpected resource URI")
  return slow("slow", { contents: [{ uri: request.params.uri, text: "slow" }] })
})
await server.connect(new StdioServerTransport())
