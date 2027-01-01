import { mkdir, mkdtemp, symlink, writeFile } from "node:fs/promises"
import { join, resolve } from "node:path"
import { randomUUID } from "node:crypto"
import { spawn, type Subprocess } from "bun"
import relay from "../../cloudflare.config"

const cloudflareRoot = resolve(import.meta.dir, "../..")
const repositoryRoot = resolve(cloudflareRoot, "../..")
const cfBin = join(repositoryRoot, "node_modules/.bin/cf")
const scratchRoot = join(cloudflareRoot, ".cloudflare/integration")
const relayEntrypoint = join(cloudflareRoot, "src/index.ts")
const webDistribution = join(repositoryRoot, "apps/web/dist")

export type LocalWorker = {
  root: string
  persist: string
  databaseID: string
  environment: Record<string, string>
}

type Binding = Record<string, unknown>

export function isolatedCloudflareEnvironment(home: string) {
  return {
    PATH: process.env.PATH ?? "",
    HOME: home,
    XDG_CONFIG_HOME: join(home, "config"),
    XDG_CACHE_HOME: join(home, "cache"),
    MINIFLARE_CACHE_DIR: join(home, ".mf"),
    WRANGLER_CACHE_DIR: join(home, ".wrangler", "cache"),
    CLOUDFLARE_CF_FETCH_ENABLED: "false",
    CF_SEND_TELEMETRY: "false",
    WRANGLER_SEND_METRICS: "false",
    CI: "1",
    CF_QUIET: "1",
    CF_NO_OSC_PROGRESS: "1",
  }
}

export async function createLocalWorker(input: {
  name: string
  scratchRoot?: string
  entrypoint?: string
  entrypointSource?: string
  define?: Record<string, string | number>
  publicDir?: string
  databaseID?: string
  vars?: Record<string, string>
  env?: Record<string, Binding>
  exports?: Record<string, unknown>
}): Promise<LocalWorker> {
  const withAssets = input.env === undefined
  const directory = input.scratchRoot ?? scratchRoot
  await mkdir(directory, { recursive: true })
  const root = await mkdtemp(join(directory, `${input.name}-`))
  const persist = join(root, "state")
  const databaseID = input.databaseID ?? randomUUID()
  const bindings: Record<string, Binding> = {}
  for (const [name, value] of Object.entries(input.env ?? relay.worker.env))
    bindings[name] = value.type === "durable-object" ? { ...value, worker: input.name } : { ...value }
  if (!input.env) {
    bindings.DB = { type: "d1", name: input.name, id: databaseID }
    bindings.PREVIEW_ORIGINS = { type: "text", value: "" }
  }
  for (const [name, value] of Object.entries(input.vars ?? {})) bindings[name] = { type: "text", value }
  const worker = {
    name: input.name,
    compatibilityDate: relay.worker.compatibilityDate,
    entrypoint: input.entrypointSource === undefined ? input.entrypoint ?? relayEntrypoint : join(root, "worker.ts"),
    workersDev: false,
    previewUrls: false,
    env: bindings,
    exports: input.exports ?? relay.worker.exports,
    ...(withAssets ? { assets: relay.worker.assets } : {}),
  }
  if (input.entrypointSource !== undefined) await writeFile(join(root, "worker.ts"), input.entrypointSource)
  const define = Object.fromEntries(Object.entries(input.define ?? {}).map(([name, value]) => [name, JSON.stringify(value)]))
  await writeFile(join(root, "package.json"), JSON.stringify({ name: input.name, private: true, type: "module", devDependencies: { "@cloudflare/vite-plugin": "2.0.0-rc.8" } }))
  const modules = join(root, "node_modules")
  await mkdir(join(modules, "@cloudflare"), { recursive: true })
  await Promise.all(["vite", "@cloudflare/config", "@cloudflare/vite-plugin"].map(name =>
    symlink(join(cloudflareRoot, "node_modules", name), join(modules, name), "dir"),
  ))
  await writeFile(join(root, "cloudflare.config.ts"), `export default ${JSON.stringify({ worker }, null, 2)}\n`)
  await writeFile(join(root, "vite.config.ts"), [
    `import { cloudflare } from "@cloudflare/vite-plugin"`,
    `import { defineConfig } from "vite"`,
    `export default defineConfig({ server: { cors: false }, define: ${JSON.stringify(define)}, ${withAssets ? `publicDir: ${JSON.stringify(input.publicDir ?? webDistribution)}, ` : ""}plugins: [cloudflare({ persistState: { path: ${JSON.stringify(persist)} }${withAssets ? ", experimental: { headersAndRedirectsDevModeSupport: true }" : ""} })] })`,
    "",
  ].join("\n"))
  return { root, persist, databaseID, environment: isolatedCloudflareEnvironment(root) }
}

export async function runCloudflare(worker: LocalWorker, args: readonly string[]): Promise<string> {
  const process = spawn([cfBin, ...args], { cwd: worker.root, env: worker.environment, stdin: "ignore", stdout: "pipe", stderr: "pipe" })
  const [stdout, stderr, code] = await Promise.all([new Response(process.stdout).text(), new Response(process.stderr).text(), process.exited])
  if (code !== 0) throw new Error(`cf ${args.join(" ")} failed (${code})\n${stdout}\n${stderr}`)
  return stdout
}

export function migrateLocal(worker: LocalWorker, migrationsDirectory: string) {
  return runCloudflare(worker, ["d1", "migrations", "apply", worker.databaseID, "--local", "--dir", migrationsDirectory, "--persist-to", worker.persist])
}

type RawResults = { columns: string[]; rows: unknown[][] } | Record<string, unknown>[]
type RawBatch = { results?: RawResults } & Record<string, unknown>

function rowObjects(results: RawResults | undefined): Record<string, unknown>[] {
  if (results === undefined) return []
  if (Array.isArray(results)) return results
  return results.rows.map((row) => Object.fromEntries(results.columns.map((column, index) => [column, row[index]])))
}

export async function queryLocal(worker: LocalWorker, sql: string): Promise<string> {
  const output = await runCloudflare(worker, ["d1", "raw", worker.databaseID, "--local", "--persist-to", worker.persist, "--sql", sql])
  const parsed: RawBatch[] | RawBatch = JSON.parse(output)
  const batches = Array.isArray(parsed) ? parsed : [parsed]
  return JSON.stringify(batches.map((batch) => ({ ...batch, results: rowObjects(batch.results) })))
}

export async function startLocalWorker(worker: LocalWorker, port: number, stderr: "ignore" | "pipe" = "ignore"): Promise<Subprocess> {
  const process = spawn([cfBin, "dev", "--host", "127.0.0.1", "--port", String(port)], { cwd: worker.root, env: worker.environment, stdout: "ignore", stderr })
  const origin = `http://127.0.0.1:${port}`
  for (let attempt = 0; attempt < 1200; attempt += 1) {
    if (process.exitCode !== null) throw new Error(`Local Worker exited during startup (${process.exitCode})`)
    if (await fetch(`${origin}/health`, { signal: AbortSignal.timeout(1_000) }).then((response) => response.ok, () => false)) return process
    await Bun.sleep(100)
  }
  process.kill()
  await process.exited
  throw new Error("The local Cloudflare dev server did not become ready")
}

export async function reservePort(): Promise<number> {
  const reservation = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => new Response(null, { status: 404 }) })
  const port = reservation.port
  await reservation.stop(true)
  if (port === undefined) throw new Error("Loopback port unavailable")
  return port
}
