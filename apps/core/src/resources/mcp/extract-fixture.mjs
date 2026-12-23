import path from "node:path"
import { pathToFileURL } from "node:url"

const [name, directory] = Bun.argv.slice(2)
const fixtures = {
  "mcp-output-schema": "mcp_output_schema.ts",
  "mcp-protocol": "mcp_protocol.ts",
  "mcp-protocol-http": "mcp_protocol_http.ts",
  "mcp-spawn-marker": "mcp_spawn_marker.ts",
  "mcp-timeout": "mcp_timeout.mjs",
}
if (!Object.hasOwn(fixtures, name) || !directory) {
  throw new Error("Expected a supported MCP fixture and an output directory")
}
const server =
  process.env.YCODING_MCP_SERVER_ROOT ??
  path.join(import.meta.dir, "../../../../../node_modules/@modelcontextprotocol/server")
const manifest = await Bun.file(path.join(server, "package.json")).json()
if (manifest.version !== "2.3.1") throw new Error("MCP fixtures require @modelcontextprotocol/server 2.3.1")
const source = await Bun.file(path.join(import.meta.dir, "../../../tests", fixtures[name])).text()
const output = path.join(directory, `${name}.ts`)
await Bun.write(
  output,
  source.replace(
    /(["'])@modelcontextprotocol\/server(\/[^"']+)?\1/g,
    (_, quote, subpath) => {
      const target = manifest.exports[`.${subpath ?? ""}`]?.import?.default
      if (!target) throw new Error(`Unknown MCP server export: ${subpath}`)
      return `${quote}${pathToFileURL(path.join(server, target)).href}${quote}`
    },
  ),
)
process.stdout.write(output)
