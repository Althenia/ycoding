import { expect, test } from "bun:test"
import { lstat, mkdir, mkdtemp, realpath, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createLocalWorker } from "./support/local-worker"
import relay from "../cloudflare.config"
import preview from "../preview/cloudflare.config"

test("adopts the existing production Worker, only the requested Cloudflare resources, and Worker-first relay routes the SPA fallback cannot mask", () => {
  const worker = relay.worker
  expect(worker).toMatchObject({
    name: "ycoding-cloud",
    compatibilityDate: "2026-09-20",
    workersDev: true,
    previewUrls: false,
    domains: ["ycoding.althenia.app"],
    triggers: [{ type: "scheduled", schedule: "17 * * * *" }],
  })
  expect(worker.env).toEqual({
    ASSETS: { type: "assets" },
    DB: { type: "d1", name: "ycoding-prod-db", id: "3384fc56-42d6-40a1-af04-5a75bd391132" },
    DEVICE_RELAY: { type: "durable-object", worker: "ycoding-cloud", exportName: "DeviceRelay" },
    PREVIEW_DIRECTORY: { type: "durable-object", worker: "ycoding-cloud", exportName: "PreviewDirectory" },
    PREVIEW_ORIGINS: { type: "text", value: "" },
  })
  expect(worker.exports).toEqual({
    DeviceRelay: { type: "durable-object", storage: "sqlite" },
    PreviewDirectory: { type: "durable-object", storage: "sqlite" },
  })
  expect(worker.assets).toEqual({
    notFoundHandling: "none",
    runWorkerFirst: [
      "/api",
      "/api/*",
      "/.well-known",
      "/.well-known/*",
      "/ws",
      "/ws/*",
      "/moq",
      "/moq/*",
      "/health",
      "/remote",
      "/remote/*",
      "/docs",
      "/docs/*",
      "/changelog",
      "/changelog/*",
      "/",
    ],
  })
  expect(JSON.stringify(relay)).not.toContain("_redirects")
  expect(JSON.stringify(relay)).not.toContain("api.ycoding.althenia.app")
  expect(JSON.stringify(relay)).not.toContain("relay.ycoding.althenia.app")
})

test("the app preview Worker is disabled, has no route, logs nothing, and reaches only the relay's Durable Objects", () => {
  expect(preview.worker).toEqual({
    name: "ycoding-preview",
    entrypoint: "../src/preview/index.ts",
    compatibilityDate: "2026-09-20",
    workersDev: true,
    previewUrls: false,
    observability: { enabled: false },
    env: {
      DEVICE_RELAY: { type: "durable-object", worker: "ycoding-cloud", exportName: "DeviceRelay" },
      PREVIEW_DIRECTORY: { type: "durable-object", worker: "ycoding-cloud", exportName: "PreviewDirectory" },
      PREVIEW_ORIGINS: { type: "text", value: "" },
    },
  })
})

test("local D1 commands and cf dev disable network metadata and telemetry and use private caches", async () => {
  const scratchRoot = await mkdtemp(join(tmpdir(), "ycoding-worker-env-"))
  try {
    const worker = await createLocalWorker({ name: "offline", scratchRoot })
    const home = worker.root
    expect(worker.environment).toEqual({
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
    })
  } finally {
    await rm(scratchRoot, { recursive: true })
  }
})

test("concurrent local Workers load Cloudflare and Vite but never share node_modules/.vite-temp", async () => {
  const scratchRoot = await realpath(await mkdtemp(join(tmpdir(), "ycoding-worker-vite-")))
  try {
    const workers = await Promise.all(["phone", "wide"].map(name => createLocalWorker({ name, scratchRoot })))
    expect(workers[0].root).not.toBe(workers[1].root)
    for (const worker of workers) {
      const modules = join(worker.root, "node_modules")
      expect((await lstat(modules)).isDirectory()).toBe(true)
      expect(await realpath(modules)).toBe(modules)
      const temporary = join(modules, ".vite-temp")
      await mkdir(temporary)
      expect(await realpath(temporary)).toBe(temporary)
      for (const [name, member] of [["vite", "defineConfig"], ["@cloudflare/vite-plugin", "cloudflare"], ["@cloudflare/config", "defineConfig"]] as const) {
        const entry = await Bun.resolve(name, worker.root)
        expect(await realpath(entry)).toBe(await realpath(await Bun.resolve(name, import.meta.dir)))
        expect(typeof (await import(entry))[member]).toBe("function")
      }
    }
  } finally {
    await rm(scratchRoot, { recursive: true })
  }
})
