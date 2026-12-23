import { Server } from "@modelcontextprotocol/server"
import { StdioServerTransport } from "@modelcontextprotocol/server/stdio"

await Bun.write(process.env.MCP_TEST_START_MARKER!, "started")
await new Server({ name: "spawn-marker", version: "1.0.0" }, { capabilities: {} }).connect(new StdioServerTransport())
