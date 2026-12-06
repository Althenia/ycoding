import { bindings, defineConfig, triggers } from "@cloudflare/config";

export default defineConfig({
  worker: {
    name: "ycoding-preview",
    compatibilityDate: "2026-09-20",
    entrypoint: "../src/preview/index.ts",
    workersDev: true,
    previewUrls: false,
    observability: { enabled: false },
    env: {
      DEVICE_RELAY: bindings.durableObject({ worker: "ycoding-cloud", exportName: "DeviceRelay" }),
      PREVIEW_DIRECTORY: bindings.durableObject({ worker: "ycoding-cloud", exportName: "PreviewDirectory" }),
      PREVIEW_ORIGINS: { type: "text", value: "" },
    },
  },
});
