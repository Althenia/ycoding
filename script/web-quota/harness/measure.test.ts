import { expect, test } from "bun:test"
import { resolve } from "node:path"

const runner = resolve(import.meta.dir, "final.sh")
const root = resolve(import.meta.dir, "../../..")
const launch = (args: string[], values: Record<string, string> = {}) => {
  const result = Bun.spawnSync(["bash", runner, ...args], { cwd: root, env: { PATH: process.env.PATH, ...values } })
  return { exit: result.exitCode, text: result.stdout.toString() + result.stderr.toString() }
}

test("usage identifies local-only input and output without starting a service", () => {
  const help = launch(["--help"])
  expect(help.exit).toBe(0)
  for (const key of ["--check", "--run", "OUTPUT", "YCODING_WEB_CHROME", "BEFORE_TREE", "AFTER_TREE"]) expect(help.text).toContain(key)
})

test("no arguments and no explicit browser cannot run a measurement", () => {
  expect(launch([]).exit).toBe(2)
  const result = launch(["--check", "/tmp/quota-dry-output"])
  expect(result.exit).toBe(2)
  expect(result.text).toContain("YCODING_WEB_CHROME")
})

test("the checkout is not an output destination even through a relative path", () => {
  const result = launch(["--check", "script/../apps"], { YCODING_WEB_CHROME: process.execPath })
  expect(result.exit).toBe(2)
  expect(result.text).toContain("outside")
})

test("a shared baseline and candidate cannot produce matched evidence", () => {
  const result = launch(["--check", "/tmp/quota-dry-output"], { YCODING_WEB_CHROME: process.execPath, BEFORE_TREE: root, AFTER_TREE: root })
  expect(result.exit).toBe(2)
  expect(result.text).toContain("distinct")
})

test("importing the measurement module is inert", async () => {
  const measurement = await import("./measure")
  expect(typeof measurement.measure).toBe("function")
})

test("simultaneous relay fixtures get OS-assigned inspector ports and isolated Vite caches", async () => {
  const measurement = await import("./measure")
  const input = 'export default defineConfig({ server: { cors: false }, plugins: [cloudflare({ persistState: { path: "state" } })] })'
  for (const directory of ["before fixture", "after fixture"]) {
    const config = measurement.fixtureConfig(input, directory)
    expect(config).toContain(`cacheDir: "${directory}/.vite"`)
    expect(config).toContain('cloudflare({ inspectorPort: 0, persistState: { path: "state" }')
  }
  expect(() => measurement.fixtureConfig("export default defineConfig({ plugins: [] })", "other")).toThrow("Cloudflare")
})

test("the agent must stop, upgrade and deliver again; a stale page close or an unanswered upgrade is not a return", async () => {
  const measurement = await import("./measure")
  const rows: [number, string, ...unknown[]][] = [[99, "close", "agent", 1000], [100, "close", "client", 1013], [101, "fetch", "/moq/v5/agent"], [102, "message", "agent", 35]]
  expect(measurement.reconnect(rows, 100, 200)).toEqual({ closed: false, reopened: false, socketError: false })
  rows.push([111, "close", "agent", 1006, "error"], [120, "fetch", "/moq/v5/agent"], [121, "upgrade", "agent", 101], [122, "message", "client", 36], [125, "message", "agent", 37])
  expect(measurement.reconnect(rows, 100, 124)).toEqual({ closed: true, reopened: false, socketError: true })
  expect(measurement.reconnect(rows, 100, 125)).toEqual({ closed: true, reopened: true, socketError: true })
  rows.push([150, "close", "agent", 1000], [152, "fetch", "/moq/v5/agent"], [153, "upgrade", "agent", 101], [156, "message", "agent", 37])
  expect(measurement.reconnect(rows, 150, 160)).toEqual({ closed: true, reopened: true, socketError: false })
})

test("an upgrade request, rejection or pre-close success cannot stand in for an accepted reconnect", async () => {
  const measurement = await import("./measure")
  const rows: [number, string, ...unknown[]][] = [[90, "upgrade", "agent", 101], [100, "close", "agent", 1000], [120, "fetch", "/moq/v5/agent"], [121, "upgrade", "agent", 403], [125, "message", "agent", 36]]
  expect(measurement.reconnect(rows, 100, 200).reopened).toBe(false)
})

test("latency medians use the midpoint of even samples and retain missing observations", async () => {
  const measurement = await import("./measure")
  expect(measurement.latency([502, 477, null, 801, 240])).toEqual({ median: 489.5, slowest: 801, missed: 1 })
  expect(measurement.latency([502, 477, 801])).toEqual({ median: 502, slowest: 801, missed: 0 })
  expect(measurement.latency([null])).toEqual({ median: null, slowest: null, missed: 1 })
})
