import { describe, expect, test } from "bun:test"
import { mkdtemp, rm } from "node:fs/promises"
import path from "node:path"
import { checkBundleGraph } from "../../../script/ycoding-workspace"
import { userAppPackageMetadata } from "../script/user-app-package"
import { build } from "vite"
import { mainConfig } from "../vite.node.config"
import { nodeTarget } from "../src/node/target"

const root = path.resolve(import.meta.dir, "../../..")
const coldBundleTimeout = 60_000

describe("CLI frontend import boundaries", () => {
  test(
    "the Node bundle excludes all Bun ESM imports and Desktop runtime modules",
    async () => {
      const config = mainConfig({
        version: "test",
        channel: "local",
        models: "undefined",
        assetHash: "test",
        target: nodeTarget(process.platform, process.arch),
      })
      const result = await build({ ...config, logLevel: "silent", build: { ...config.build, write: false } })
      const outputs = Array.isArray(result) ? result : [result]
      const chunks = outputs.flatMap((output) =>
        "output" in output ? output.output.filter((chunk) => chunk.type === "chunk") : [],
      )
      expect(chunks.length).toBeGreaterThan(0)
      const imports = chunks.flatMap((chunk) =>
        new Bun.Transpiler({ loader: "js" }).scanImports(chunk.code.replace(/^#![^\n]*\n/, "")),
      )
      const modules = chunks.flatMap((chunk) => Object.keys(chunk.modules).map((id) => id.replaceAll("\\", "/")))
      expect({
        bunImports: imports.filter((item) => item.path.startsWith("bun:")),
        desktopModules: modules.filter((id) => id.includes("/packages/desktop/")),
      }).toEqual({ bunImports: [], desktopModules: [] })
    },
    coldBundleTimeout,
  )

  test(
    "the Bun Desktop client retains the real Desktop worker and editor",
    async () => {
      const graph = await bundleInputs("packages/cli/src/commands/handlers/desktop-client.ts")
      expect(graph).toContain("packages/desktop/src/worker.ts")
      expect(graph).toContain("packages/desktop/src/editor-zed.ts")
    },
    coldBundleTimeout,
  )

  test(
    "exposes only the intentional package entrypoints",
    async () => {
      const run = await import("@ycoding-ai/cli/run")
      const mini = await import("@ycoding-ai/tui/mini")
      const cli: unknown = await Bun.file(path.join(root, "packages/cli/package.json")).json()
      if (!cli || typeof cli !== "object" || !("exports" in cli) || !cli.exports || typeof cli.exports !== "object")
        throw new Error("CLI package exports are missing")
      const advertised = Object.entries(cli.exports)

      expect(Object.keys(run).sort()).toEqual(["runNonInteractive"])
      expect(Object.keys(mini).sort()).toEqual(["runMiniFrontend"])
      expect(advertised.map(([key]) => key).filter((key) => key === "./mini" || key.startsWith("./mini/"))).toEqual([])
      const built = advertised.filter(([, target]) => typeof target !== "string")
      expect(Object.fromEntries(built)).toEqual(userAppPackageMetadata(true).exports ?? {})
      const missing = await Promise.all(
        advertised.map(async ([name, target]) =>
          typeof target !== "string" || (await Bun.file(path.join(root, "packages/cli", target)).exists())
            ? []
            : [name],
        ),
      )
      expect(missing.flat()).toEqual([])
    },
    coldBundleTimeout,
  )

  test("keeps source current-only", async () => {
    const denied = [
      "runV1Bridge",
      "V1RunCommandInput",
      'compatibility: "v1"',
      "Migrate v1 data to v2",
      "TuiConfigV1",
      "migrateV1",
    ]
    const matches: string[] = []
    for await (const file of new Bun.Glob("**/*.{ts,tsx}").scan({ cwd: path.join(root, "packages/cli/src") })) {
      const source = await Bun.file(path.join(root, "packages/cli/src", file)).text()
      for (const value of denied) {
        if (source.includes(value)) matches.push(`${file}: ${value}`)
      }
    }
    expect(matches).toEqual([])
  })

  test(
    "keeps run and Mini on separate evaluation graphs",
    async () => {
      const run = await bundleInputs("packages/cli/src/commands/handlers/run.ts")
      expect(run).toContain("packages/cli/src/run/run.ts")
      expect(run).toContain("packages/tui/src/mini/tool.ts")
      expect(run).not.toContain("packages/tui/src/mini/runtime.ts")
      expect(run).not.toContain("packages/tui/src/mini/runtime.lifecycle.ts")
      expect(run).not.toContain("packages/tui/src/mini/footer.ts")
      expect(run).not.toContain("packages/tui/src/mini/scrollback.surface.ts")
      expect(run).not.toContain("packages/tui/src/runtime.tsx")

      const mini = await bundleInputs("packages/cli/src/commands/handlers/mini.ts")
      expect(mini).toContain("packages/cli/src/mini.ts")
      expect(mini).toContain("packages/tui/src/mini/index.ts")
      expect(mini).toContain("packages/tui/src/mini/runtime.ts")
      expect(mini).not.toContain("packages/cli/src/run/run.ts")
      expect(mini).not.toContain("packages/cli/src/run/noninteractive.ts")
      expect(mini).not.toContain("packages/cli/src/run/ui.ts")
      expect(mini).not.toContain("packages/tui/src/runtime.tsx")
    },
    coldBundleTimeout,
  )

  test(
    "keeps the standalone TUI artifact inside the retained package boundary",
    async () => {
      const graph = await bundleInputs("packages/cli/src/tui.ts")

      expect(graph).toContain("packages/cli/src/commands/handlers/tui.ts")
      expect(graph).toContain("packages/cli/src/commands/api.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/api.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/decision/list.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/decision/watch.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/decision/family.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/decision/follow.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/decision/follow-state.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/attach.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/detach.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/remove.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/request.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/threads.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/tasks.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/read.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/send.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/interrupt.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/resume.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/requests.ts")
      expect(graph).toContain("packages/cli/src/commands/handlers/dots/respond.ts")
      expect(graph.some((file) => file.startsWith("packages/tui/src/"))).toBe(true)
      expect(
        checkBundleGraph({
          frontend: "tui",
          outputs: [{ file: "packages/cli/src/tui.ts", modules: graph.map((file) => path.join(root, file)), imports: [] }],
        }),
      ).toEqual([])
      expect(graph).not.toContain("packages/cli/src/commands/commands.ts")
      const retained = new Set([
        "ai",
        "cli",
        "client",
        "codemode",
        "core",
        "effect-drizzle-sqlite",
        "effect-sqlite-node",
        "http-recorder",
        "httpapi-codegen",
        "plugin",
        "protocol",
        "remote",
        "schema",
        "script",
        "server",
        "simulation",
        "tui",
      ])
      expect(
        graph.filter((file) => {
          const match = /^packages\/([^/]+)\//.exec(file)
          return match ? !retained.has(match[1]) : false
        }),
      ).toEqual([])
      expect(
        graph.filter(
          (file) =>
            file.startsWith("packages/cli/src/commands/handlers/") &&
            file !== "packages/cli/src/commands/handlers/coordination.ts" &&
            file !== "packages/cli/src/commands/handlers/desktop-bridge.ts" &&
            file !== "packages/cli/src/commands/handlers/tui.ts" &&
            file !== "packages/cli/src/commands/handlers/api.ts" &&
            file !== "packages/cli/src/commands/handlers/decision/list.ts" &&
            file !== "packages/cli/src/commands/handlers/decision/watch.ts" &&
            file !== "packages/cli/src/commands/handlers/decision/family.ts" &&
            file !== "packages/cli/src/commands/handlers/decision/follow.ts" &&
            file !== "packages/cli/src/commands/handlers/decision/follow-state.ts" &&
            file !== "packages/cli/src/commands/handlers/decision/follow-delivery.ts" &&
            file !== "packages/cli/src/commands/handlers/decision/decision-text.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/attach.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/detach.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/remove.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/request.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/rejection.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/threads.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/tasks.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/read.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/send.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/interrupt.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/resume.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/requests.ts" &&
            file !== "packages/cli/src/commands/handlers/dots/respond.ts" &&
            file !== "packages/cli/src/commands/handlers/tui-serve.ts" &&
            file !== "packages/cli/src/commands/handlers/tui-shared.ts" &&
            file !== "packages/cli/src/commands/handlers/run.ts" &&
            file !== "packages/cli/src/commands/handlers/run-shared.ts" &&
            file !== "packages/cli/src/commands/handlers/update.ts" &&
            file !== "packages/cli/src/commands/handlers/meeting.ts" &&
            file !== "packages/cli/src/commands/handlers/keep-awake/setup.ts" &&
            !/^packages\/cli\/src\/commands\/handlers\/service\/(?:start|restart|status|stop|get|set|unset)\.ts$/.test(
              file,
            ) &&
            file !== "packages/cli/src/commands/handlers/serve-shared.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/attachment.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/enroll.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/connect.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/disconnect.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/connector.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/lock.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/status.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/sessions.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/allow.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/deny.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/mcp/on.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/mcp/off.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/mcp/status.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/mcp/shared.ts" &&
            file !== "packages/cli/src/commands/handlers/remote/shared.ts",
        ),
      ).toEqual([])
    },
    coldBundleTimeout,
  )

  test(
    "keeps TUI Mini independent from Core, Server, and CLI",
    async () => {
      const glob = new Bun.Glob("**/*.{ts,tsx}")
      const imports: string[] = []
      for await (const file of glob.scan({ cwd: path.join(root, "packages/tui/src/mini") })) {
        const source = await Bun.file(path.join(root, "packages/tui/src/mini", file)).text()
        if (/["']@ycoding-ai\/(?:core|server|cli)(?:\/[^"']*)?["']/.test(source)) imports.push(file)
      }
      expect(imports).toEqual([])

      const graph = await bundleInputs("packages/tui/src/mini/index.ts")
      expect(graph.filter((file) => file.startsWith("packages/core/"))).toEqual([])
      expect(graph.filter((file) => file.startsWith("packages/cli/") || file.startsWith("packages/server/"))).toEqual(
        [],
      )
    },
    coldBundleTimeout,
  )

  test(
    "keeps CLI startup modules free of the TUI renderer",
    async () => {
      const leaves = ["packages/tui/src/config/keybind.ts", "packages/tui/src/config/schema.ts"]
      const main = await bundleInputs("packages/cli/src/main.ts")
      const commands = await bundleInputs("packages/cli/src/commands/commands.ts")
      for (const graph of [main, commands]) {
        expect(graph.filter((file) => file.startsWith("packages/tui/") && !leaves.includes(file))).toEqual([])
        expect(graph.filter((file) => file.includes("@opentui/") || file.includes("@opentui+"))).toEqual([])
      }
      expect(main).toContain("packages/tui/src/config/schema.ts")
      expect(commands).toContain("packages/cli/src/commands/commands.ts")
    },
    coldBundleTimeout * 2,
  )
})

async function bundleInputs(entrypoint: string) {
  const temporary = await mkdtemp(path.join(import.meta.dir, ".import-boundary-"))
  const metafile = path.join(temporary, "meta.json")
  try {
    const child = Bun.spawn(
      [
        process.execPath,
        "build",
        entrypoint,
        "--target=bun",
        "--format=esm",
        "--packages=bundle",
        "--external=@opentui/core-*",
        `--metafile=${metafile}`,
        `--outdir=${path.join(temporary, "out")}`,
      ],
      { cwd: root, stdout: "pipe", stderr: "pipe" },
    )
    const [exitCode, stdout, stderr] = await Promise.all([
      child.exited,
      new Response(child.stdout).text(),
      new Response(child.stderr).text(),
    ])
    if (exitCode !== 0) throw new Error(stdout + stderr)
    const metadata = await Bun.file(metafile).json()
    return Object.keys(metadata.inputs).map((input) =>
      path.relative(root, path.resolve(root, input)).replaceAll(path.sep, "/"),
    )
  } finally {
    await rm(temporary, { recursive: true, force: true })
  }
}
