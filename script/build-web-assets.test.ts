import { describe, expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { buildWebAssets } from "./build-web-assets"

const root = path.resolve(import.meta.dirname, "..")
const canonicalSchemaID = "https://ycoding.althenia.app/ycoding.schema.json"
const privateMarker = "SYNTHETIC PRIVATE INTERNAL DOCUMENT"

async function makeFixture(options: { readonly label: string } = { label: "assets" }) {
  const fixture = await fs.mkdtemp(path.join(os.tmpdir(), `ycoding-web-assets-${options.label}-`))
  await fs.mkdir(path.join(fixture, "script"), { recursive: true })
  await fs.copyFile(path.join(root, "script", "ycoding.schema.json"), path.join(fixture, "script", "ycoding.schema.json"))
  await fs.mkdir(path.join(fixture, "docs", "examples"), { recursive: true })
  await fs.mkdir(path.join(fixture, "assets", "brand", "fonts"), { recursive: true })
  await Bun.write(path.join(fixture, "assets", "brand", "fonts", "OFL.txt"), Bun.file(path.join(root, "assets", "brand", "fonts", "OFL.txt")))
  await Bun.write(path.join(fixture, "assets", "brand", "fonts", "Geist.woff2"), new Uint8Array([0x77, 0x4f, 0x46, 0x32, 1, 2, 3]))
  await Bun.write(path.join(fixture, "assets", "brand", "fonts", "GeistMono.woff2"), new Uint8Array([0x77, 0x4f, 0x46, 0x32, 4, 5, 6]))
  await Bun.write(path.join(fixture, "apps", "web", "src", "assets", "providers", "LICENSE.lobehub"), Bun.file(path.join(root, "apps", "web", "src", "assets", "providers", "LICENSE.lobehub")))
  await fs.mkdir(path.join(fixture, "apps", "web", "dist", "assets"), { recursive: true })
  await Bun.write(path.join(fixture, "script", "install.sh"), "#!/bin/sh\necho ycoding\n")
  await Bun.write(
    path.join(fixture, "docs", "examples", "ycoding.jsonc"),
    `{\n  "$schema": "${canonicalSchemaID}",\n  "model": "openrouter/openai/gpt-5#high",\n}\n`,
  )
  // Synthetic internal material that must never reach the published build.
  await Bun.write(path.join(fixture, "docs", "architecture.md"), `# Architecture\n\n${privateMarker}\n`)
  // Existing `vite build` output the asset publisher must extend rather than replace.
  await Bun.write(path.join(fixture, "apps", "web", "dist", "index.html"), "<!doctype html><title>YCoding</title>\n")
  await Bun.write(path.join(fixture, "apps", "web", "dist", "assets", "app-abc123.js"), "console.log('web')\n")
  return { fixture, outdir: path.join(fixture, "apps", "web", "dist") }
}

async function listFiles(directory: string, prefix = ""): Promise<string[]> {
  const entries = await fs.readdir(directory, { withFileTypes: true })
  const nested = await Promise.all(
    entries.map(async (entry) => {
      const relative = prefix ? `${prefix}/${entry.name}` : entry.name
      if (entry.isDirectory()) return listFiles(path.join(directory, entry.name), relative)
      return [relative]
    }),
  )
  return nested.flat().sort()
}

describe("web build asset publisher", () => {
  test("publishes native harness, prediction and extensions configuration", async () => {
    const { fixture, outdir } = await makeFixture({ label: "native-config" })
    try {
      await buildWebAssets({ root: fixture, outdir })
      const publishedSchema = await Bun.file(path.join(outdir, "ycoding.schema.json")).text()
      expect(publishedSchema).toBe(await Bun.file(path.join(root, "script", "ycoding.schema.json")).text())
      const schema = JSON.parse(publishedSchema)
      const config = schema.$defs[schema.$ref.slice("#/$defs/".length)]
      expect(Object.keys(config.properties).sort()).toEqual([
        "$schema", "account_connectors", "agents", "analytics_retention", "attachments", "autonomy", "autoupdate", "capabilities", "commands", "compaction", "coordination", "default_agent", "dots", "efficiency", "enterprise", "experimental", "extensions", "formatter", "goal", "guardrails", "harness", "image_analyzer", "instruction_max_bytes", "instructions", "lsp", "mcp", "meeting", "memory", "model", "model_context_window_tokens", "model_fallbacks", "permissions", "plugins", "prediction", "provider_usage", "providers", "references", "sandbox", "session_retention", "share", "shell", "shell_memory_limit_mb", "skills", "snapshots", "tool_output", "username", "voice", "watcher",
      ])
      for (const feature of [config.properties.voice, config.properties.meeting]) {
        expect(feature.properties.enable.default).toBe(false)
        expect(feature.properties.provider.enum).toEqual(["openai", "google"])
        for (const provider of ["openai", "google"]) {
          expect(feature.properties[provider].properties.profile.pattern).toBe("\\S")
        }
      }
      expect(config.properties.voice.properties.provider.default).toBe("openai")
      expect(config.properties.meeting.properties.provider.default).toBe("google")
      expect(schema.$defs["Config.ProviderUsage"].properties.refresh_interval_seconds).toMatchObject({
        type: "integer",
        minimum: 1,
        maximum: 86400,
        default: 300,
      })
      const harness = schema.$defs["Config.Harness"]
      expect(harness.additionalProperties).toBe(false)
      expect(harness.properties.mode.enum).toEqual(["adaptive", "parallel", "sequential", "disabled"])
      expect(harness.properties.max_depth.allOf).toContainEqual({ minimum: 1, maximum: 255 })
      expect(Object.keys(harness.properties)).toEqual(["enabled", "mode", "steps", "max_concurrency", "max_depth", "max_tokens", "max_latency_ms", "min_signals", "recall_limit", "ceiling"])
      expect(Object.keys(schema.$defs["Config.Harness.Ceiling"].properties)).toEqual(["skills", "agents", "plugins", "scripts", "max_item_bytes", "max_items"])
      expect(config.properties.prediction).toMatchObject({
        type: "object",
        properties: { enabled: { type: "boolean" }, memory: { type: "boolean" } },
        additionalProperties: false,
      })
      expect(config.properties.extensions.type).toBe("array")
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })
  test("rejects the retired second-shell CLI option without changing the build", async () => {
    const { fixture, outdir } = await makeFixture({ label: "retired-option" })
    try {
      const entry = path.join(fixture, "script", "build-web-assets.ts")
      await fs.copyFile(path.join(root, "script", "build-web-assets.ts"), entry)
      const bunDist = path.join(fixture, "bun-dist")
      await Bun.write(path.join(bunDist, "index.html"), '<script src="/assets/bun-abcdef.js"></script>')
      await Bun.write(path.join(bunDist, "assets", "bun-abcdef.js"), "entry")
      const before = await listFiles(outdir)
      const result = Bun.spawnSync(["bun", entry, "--bun-dist", bunDist])
      expect(result.exitCode).not.toBe(0)
      expect(await listFiles(outdir)).toEqual(before)
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })
  test("publishes the installer, configuration assets, and font license into the web build", async () => {
    const { fixture, outdir } = await makeFixture({ label: "content" })
    try {
      await buildWebAssets({ root: fixture, outdir })

      expect(await Bun.file(path.join(outdir, "install.sh")).text()).toBe("#!/bin/sh\necho ycoding\n")
      expect(await Bun.file(path.join(outdir, "examples", "ycoding.jsonc")).text()).toBe(
        await Bun.file(path.join(fixture, "docs", "examples", "ycoding.jsonc")).text(),
      )
      expect(await Bun.file(path.join(outdir, "fonts", "OFL.txt")).text()).toBe(
        await Bun.file(path.join(fixture, "assets", "brand", "fonts", "OFL.txt")).text(),
      )
      for (const font of ["Geist.woff2", "GeistMono.woff2"])
        expect(new Uint8Array(await Bun.file(path.join(outdir, "fonts", font)).arrayBuffer())).toEqual(
          new Uint8Array(await Bun.file(path.join(fixture, "assets", "brand", "fonts", font)).arrayBuffer()),
        )
      expect(await Bun.file(path.join(outdir, "licenses", "provider-logos.txt")).text()).toBe(
        await Bun.file(path.join(fixture, "apps", "web", "src", "assets", "providers", "LICENSE.lobehub")).text(),
      )

      const schema = JSON.parse(await Bun.file(path.join(outdir, "ycoding.schema.json")).text())
      expect(schema).toMatchObject({
        $schema: "https://json-schema.org/draft/2020-12/schema",
        $id: canonicalSchemaID,
        title: "YCoding configuration",
        $ref: "#/$defs/Config.Info",
      })
      expect(schema.$defs["Config.Info"].properties).toHaveProperty("$schema")
      expect(schema.$defs["Config.Info"].properties).toHaveProperty("model")

      expect(await listFiles(outdir)).toEqual([
        "assets/app-abc123.js",
        "examples/ycoding.jsonc",
        "fonts/Geist.woff2",
        "fonts/GeistMono.woff2",
        "fonts/OFL.txt",
        "index.html",
        "install.sh",
        "licenses/provider-logos.txt",
        "ycoding.schema.json",
      ])
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })

  test("never publishes internal documentation and preserves maintained sources", async () => {
    const { fixture, outdir } = await makeFixture({ label: "internal" })
    try {
      await buildWebAssets({ root: fixture, outdir })

      const published = await listFiles(outdir)
      expect(published.filter((entry) => entry.endsWith(".md") || entry.endsWith(".html"))).toEqual(["index.html"])
      expect(published.some((entry) => entry.startsWith("architecture/") || entry.startsWith("docs/"))).toBe(false)

      const contents = await Promise.all(published.map(async (entry) => Bun.file(path.join(outdir, entry)).text()))
      expect(contents.join("\n")).not.toContain(privateMarker)
      expect(await Bun.file(path.join(fixture, "docs", "architecture.md")).text()).toContain(privateMarker)
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })

  test("rejects unsafe output paths before writing anything", async () => {
    const { fixture } = await makeFixture({ label: "output" })
    const sentinel = path.join(fixture, "sentinel")
    try {
      await fs.mkdir(sentinel)
      await Bun.write(path.join(sentinel, "keep.txt"), "preserve me\n")

      const error = await buildWebAssets({ root: fixture, outdir: sentinel }).catch((error) => error)
      expect(error).toBeInstanceOf(Error)
      if (!(error instanceof Error)) throw error
      expect(error.message).toContain("Web asset output must be")

      expect(await Bun.file(path.join(sentinel, "keep.txt")).text()).toBe("preserve me\n")
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })

  test("fails when the maintained installer is missing", async () => {
    const { fixture, outdir } = await makeFixture({ label: "installer" })
    try {
      await fs.rm(path.join(fixture, "script", "install.sh"))

      const error = await buildWebAssets({ root: fixture, outdir }).catch((error) => error)
      expect(error).toBeInstanceOf(Error)
      if (!(error instanceof Error)) throw error
      expect(error.message).toContain("Missing required maintained installer")
      expect(await Bun.file(path.join(outdir, "ycoding.schema.json")).exists()).toBe(false)
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })

  test("runs as the owner build step that follows the web build", async () => {
    const { fixture, outdir } = await makeFixture({ label: "cli" })
    try {
      const entry = path.join(fixture, "script", "build-web-assets.ts")
      await fs.copyFile(path.join(root, "script", "build-web-assets.ts"), entry)

      const result = Bun.spawn(["bun", entry], { stdout: "pipe", stderr: "pipe" })
      const error = await new Response(result.stderr).text()
      expect(await result.exited, error).toBe(0)

      expect(await Bun.file(path.join(outdir, "install.sh")).exists()).toBe(true)
      expect(await Bun.file(path.join(outdir, "ycoding.schema.json")).exists()).toBe(true)
      expect(await Bun.file(path.join(outdir, "examples", "ycoding.jsonc")).exists()).toBe(true)
      expect(await Bun.file(path.join(outdir, "fonts", "OFL.txt")).exists()).toBe(true)
      expect(await Bun.file(path.join(outdir, "fonts", "Geist.woff2")).exists()).toBe(true)
      expect(await Bun.file(path.join(outdir, "fonts", "GeistMono.woff2")).exists()).toBe(true)
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })
  test("rejects a missing provider-logo license before adding public assets", async () => {
    const { fixture, outdir } = await makeFixture({ label: "provider-license" })
    try {
      await fs.rm(path.join(fixture, "apps", "web", "src", "assets", "providers", "LICENSE.lobehub"))
      const error = await buildWebAssets({ root: fixture, outdir }).catch((error) => error)
      expect(error).toBeInstanceOf(Error)
      if (!(error instanceof Error)) throw error
      expect(error.message).toContain("Missing required provider-logo license")
      expect(await Bun.file(path.join(outdir, "install.sh")).exists()).toBe(false)
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })

  test("rejects a missing font license before adding public assets", async () => {
    const { fixture, outdir } = await makeFixture({ label: "font-license" })
    try {
      await fs.rm(path.join(fixture, "assets", "brand", "fonts", "OFL.txt"))
      const error = await buildWebAssets({ root: fixture, outdir }).catch((error) => error)
      expect(error).toBeInstanceOf(Error)
      if (!(error instanceof Error)) throw error
      expect(error.message).toContain("Missing required font license")
      expect(await Bun.file(path.join(outdir, "install.sh")).exists()).toBe(false)
      expect(await Bun.file(path.join(outdir, "assets", "app-abc123.js")).text()).toBe("console.log('web')\n")
    } finally {
      await fs.rm(fixture, { recursive: true, force: true })
    }
  })

  test("rejects a missing canonical font before adding public assets", async () => {
    for (const font of ["Geist.woff2", "GeistMono.woff2"]) {
      const { fixture, outdir } = await makeFixture({ label: "font-file" })
      try {
        await fs.rm(path.join(fixture, "assets", "brand", "fonts", font))
        const error = await buildWebAssets({ root: fixture, outdir }).catch((error) => error)
        expect(error).toBeInstanceOf(Error)
        if (!(error instanceof Error)) throw error
        expect(error.message).toContain(`Missing required font: assets/brand/fonts/${font}`)
        expect(await Bun.file(path.join(outdir, "install.sh")).exists()).toBe(false)
        expect(await Bun.file(path.join(outdir, "fonts", font)).exists()).toBe(false)
      } finally {
        await fs.rm(fixture, { recursive: true, force: true })
      }
    }
  })

  test("the repository ships the canonical fonts under the stable names the publisher copies", async () => {
    for (const font of ["Geist.woff2", "GeistMono.woff2"]) {
      const file = Bun.file(path.join(root, "assets", "brand", "fonts", font))
      expect(await file.exists()).toBe(true)
      expect(new Uint8Array(await file.slice(0, 4).arrayBuffer())).toEqual(new Uint8Array([0x77, 0x4f, 0x46, 0x32]))
    }
  })
})
