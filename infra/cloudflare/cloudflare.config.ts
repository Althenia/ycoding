import { bindings, defineConfig, exports, triggers } from "@cloudflare/config";

export default defineConfig({
  worker: {
    name: "ycoding-cloud",
    compatibilityDate: "2026-09-20",
    entrypoint: "src/index.ts",
    workersDev: true,
    previewUrls: false,
    domains: ["ycoding.althenia.app"],
    assets: {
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
    },
    triggers: [triggers.scheduled({ schedule: "17 * * * *" })],
    env: {
      ASSETS: bindings.assets(),
      DB: bindings.d1({ name: "ycoding-prod-db", id: "3384fc56-42d6-40a1-af04-5a75bd391132" }),
      DEVICE_RELAY: bindings.durableObject({ worker: "ycoding-cloud", exportName: "DeviceRelay" }),
      PREVIEW_DIRECTORY: bindings.durableObject({ worker: "ycoding-cloud", exportName: "PreviewDirectory" }),
      PREVIEW_ORIGINS: { type: "text", value: "" },
    },
    exports: {
      DeviceRelay: exports.durableObject({ storage: "sqlite" }),
      PreviewDirectory: exports.durableObject({ storage: "sqlite" }),
    },
  },
});
