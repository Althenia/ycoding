import { Server } from "@modelcontextprotocol/server"
import { StdioServerTransport } from "@modelcontextprotocol/server/stdio"

const server = new Server({ name: "output-schema", version: "1.0.0" }, { capabilities: { tools: {} } })
const tool = (name: string, value: Record<string, unknown>, required?: string[]) => ({
  name,
  inputSchema: { type: "object" as const, properties: {} },
  outputSchema: { type: "object" as const, properties: { value }, ...(required ? { required } : {}) },
})
server.setRequestHandler("tools/list", (request) =>
  request.params?.cursor === "tools-2"
    ? { tools: [tool("second", { type: "number" }, ["value"]), tool("unresolved", { $ref: "#/$defs/missing" })] }
    : { tools: [tool("first", { type: "string" }, ["value"])], nextCursor: "tools-2" },
)
server.setRequestHandler("tools/call", () => ({ content: [], structuredContent: { value: 1 } }))
await server.connect(new StdioServerTransport())
