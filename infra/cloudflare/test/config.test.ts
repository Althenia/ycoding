import { expect, test } from "bun:test"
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
