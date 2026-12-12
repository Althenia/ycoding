import { expect, test } from "bun:test"
import { mkdir, writeFile } from "node:fs/promises"
import path from "node:path"
import { pathToFileURL } from "node:url"
import { createTestRenderer } from "@opentui/core/testing"
import { TextareaRenderable } from "@opentui/core"
import { Effect, FileSystem } from "effect"
import { make } from "@ycoding-ai/client/v5"
import { Service } from "@ycoding-ai/client/service"
import { fixture } from "../../../rust/crates/runtime/tests/support/launcher-client"
import { FrontendPaths } from "../src/frontend-paths"
import { saveCustomEndpoint } from "../src/custom-endpoint-save"

const skillBody = "PATH-GUIDE-BODY keep the borrow checker happy"

function provider() {
  return Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request) {
      if (new URL(request.url).pathname.endsWith("/models")) return Response.json({ object: "list", data: [{ id: "cue-model" }] })
      return new Response(
        'data: {"id":"cue-reply","choices":[{"index":0,"delta":{"content":"Done"},"finish_reason":null}]}\n\ndata: {"id":"cue-reply","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1}}\n\ndata: [DONE]\n\n',
        { headers: { "content-type": "text/event-stream" } },
      )
    },
  })
}

async function connect(client: ReturnType<typeof make>, directory: string, url: string) {
  let listed = [] as Awaited<ReturnType<typeof client.integration.list>>["data"]
  await saveCustomEndpoint(directory, {
    provider: "cue-provider", baseURL: url + "v1", api: "chat", apiKey: "synthetic-cue-key",
    profile: "cue-profile", catalog: "openai-models", models: [{ id: "cue-model" }],
  }, {
    async syncRegistration() { listed = (await client.integration.list({ location: { directory } })).data },
    registered: (id) => listed.some((item) => item.id === id && item.methods.some((method) => method.type === "key")),
    connectKey: ({ integrationID, key, label }) => client.integration.connect.key({ integrationID, key, label, location: { directory } }),
    activate: (credentialID) => client.credential.activate({ credentialID, location: { directory } }),
    refresh: () => client.model.list(),
  })
}

const recallLines = (frame: string) => frame.split("\n").filter((line) => line.includes("↺"))

test("cue rows show found and no-match outcomes and survive reconnect and reopen without duplicates", async () => {
  const binary = process.env.YCODING_TEST_RUST_RUNTIME
  if (!binary) throw new Error("YCODING_TEST_RUST_RUNTIME must name the built Rust runtime")
  const runtime = await fixture(binary)
  const model = provider()
  const directory = runtime.configDir
  await mkdir(path.join(directory, "skills", "path-guide"), { recursive: true })
  await writeFile(
    path.join(directory, "skills", "path-guide", "SKILL.md"),
    `---\nname: path-guide\ndescription: Guidance for one source tree.\nmetadata:\n  version: "1"\n  activation: auto\n  paths: "src/**/*.rs"\n---\n${skillBody}\n`,
  )
  await mkdir(path.join(directory, "src"))
  await writeFile(path.join(directory, "src", "match.rs"), "fn first() {}\n")
  await writeFile(path.join(directory, "src", "other.rs"), "fn second() {}\n")
  const endpoint = await Service.ensure({ file: runtime.file, command: runtime.command("cue-transcript") })
  const client = make({ endpoint, location: { directory } })
  const renderers: Awaited<ReturnType<typeof createTestRenderer>>[] = []
  const tasks: Promise<void>[] = []
  let reconnects = 0
  const { run } = await import("../src/app")
  const evidence: Record<string, unknown> = {}
  const open = async (sessionID: string) => {
    const screen = await createTestRenderer({ width: 140, height: 70, useThread: false, kittyKeyboard: true })
    screen.renderer.start()
    renderers.push(screen)
    const current = await Service.ensure({ file: runtime.file, command: runtime.command("cue-transcript") })
    tasks.push(
      Effect.runPromise(
        run({
          server: {
            endpoint: current,
            service: {
              async reconnect() {
                reconnects++
                return Service.ensure({ file: runtime.file, command: runtime.command("cue-transcript") })
              },
              restart: () => Service.stop({ file: runtime.file }),
            },
          },
          args: { sessionID },
          config: { get: async () => ({ animations: false, session: { sidebar: "hide" } }), update: async () => ({}) },
          packages: { resolve: async () => undefined },
          terminalHandoff: async () => ({ renderer: screen.renderer, mode: "dark", complete: () => {} }),
          log: () => {},
        }).pipe(
          Effect.provide(FrontendPaths.layerWith({ state: path.join(directory, `tui-state-${renderers.length}`) })),
          Effect.provide(FileSystem.layerNoop({})),
        ),
      ).catch((error) => {
        evidence[`appFailure${renderers.length}`] = String(error)
      }),
    )
    const wait = async (ready: (frame: string) => boolean, label: string) => {
      const deadline = Date.now() + 15_000
      while (Date.now() < deadline && !screen.renderer.isDestroyed) {
        await screen.renderOnce()
        if (ready(screen.captureCharFrame())) return screen.captureCharFrame()
        await new Promise<void>((resolve) => setImmediate(resolve))
      }
      throw new Error(`${label} did not settle:\n${screen.captureCharFrame()}`)
    }
    await wait((frame) => screen.renderer.currentFocusedEditor instanceof TextareaRenderable && frame.includes("ready"), "session")
    return { screen, wait }
  }
  try {
    await connect(client, directory, model.url.href)
    await client.server.telemetry.consent.set({ enabled: false, noticeVersion: 1 })
    const session = await client.session.create({ location: { directory }, model: { providerID: "cue-provider", id: "cue-model", profile: "cue-profile" } })
    const live = await open(session.id)
    const file = (name: string) => [{ uri: pathToFileURL(path.join(directory, "src", name)).href }]
    await client.session.prompt({ sessionID: session.id, id: "msg_cue_found", text: "First turn with a cue", files: file("match.rs") })
    await client.session.wait({ sessionID: session.id })
    await client.session.prompt({ sessionID: session.id, id: "msg_cue_miss", text: "Second turn with a cue", files: file("other.rs") })
    await client.session.wait({ sessionID: session.id })
    await client.session.prompt({ sessionID: session.id, id: "msg_plain", text: "Third turn without a cue" })
    await client.session.wait({ sessionID: session.id })

    const log: { type: string; id: string; data: Record<string, unknown> }[] = []
    for await (const event of client.session.log({ sessionID: session.id, follow: false }))
      if (event.type === "session.cue.detected" || event.type === "session.recall.recorded") log.push(event as never)
    evidence.log = log
    const settledLive = await live.wait((frame) => frame.includes("Third turn without a cue") && (frame.match(/cue-model · /g)?.length ?? 0) >= 3, "live transcript").catch((error) => {
      evidence.liveFrame = live.screen.captureCharFrame()
      throw error
    })
    evidence.liveFrame = settledLive
    const rows = (frame: string) => recallLines(frame).map((line) => line.trim())
    const order = (frame: string) =>
      frame.split("\n").flatMap((line) => {
        if (line.includes("↺")) return [line.includes("No match") ? "no-match" : "found"]
        if (line.includes("First turn with a cue")) return ["turn-1"]
        if (line.includes("Second turn with a cue")) return ["turn-2"]
        if (line.includes("Third turn without a cue")) return ["turn-3"]
        return []
      })

    expect(log.filter((event) => event.type === "session.cue.detected").map((event) => [event.data.kind, event.data.subject])).toEqual([
      ["path", "src/match.rs"],
      ["path", "src/other.rs"],
    ])
    const records = log.filter((event) => event.type === "session.recall.recorded")
    expect(records.map((event) => [event.data.outcome, event.data.abstention ?? null])).toEqual([
      ["injected", null],
      ["abstained", "no_match"],
    ])
    expect(JSON.stringify(log)).not.toContain("PATH-GUIDE-BODY")
    expect(JSON.stringify(log)).not.toContain("borrow checker")

    const found = await live.wait((frame) => rows(frame).length >= 1, "found row")
    expect(rows(found)[0]).toContain("Recalled 1 skill")
    expect(rows(found)[0]).toContain("path-guide")
    expect(rows(found)[0]).toContain("path src/match.rs")
    const both = await live.wait((frame) => rows(frame).length === 2, "no-match row")
    expect(rows(both)[1]).toContain("No match")
    expect(rows(both)[1]).toContain("path src/other.rs")
    expect(order(both)).toEqual(["turn-1", "found", "turn-2", "no-match", "turn-3"])
    const before = rows(both)

    let stable = 0
    let previous = ""
    await live.wait((frame) => {
      stable = frame === previous ? stable + 1 : 0
      previous = frame
      return stable >= 200
    }, "idle frame")
    await Service.stop({ file: runtime.file })
    const reconnected = await live.wait((frame) => reconnects > 0 && frame.includes("ready") && !frame.includes("Reconnecting") && rows(frame).length >= 2, "reconnect")
    await live.screen.renderOnce()
    evidence.reconnectFrame = live.screen.captureCharFrame()
    expect(rows(live.screen.captureCharFrame())).toEqual(before)
    expect(order(reconnected)).toEqual(["turn-1", "found", "turn-2", "no-match", "turn-3"])

    live.screen.renderer.destroy()
    await tasks[0]
    const reopened = await open(session.id)
    const again = await reopened.wait((frame) => frame.includes("Third turn without a cue") && rows(frame).length >= 2, "reopen")
    evidence.reopenFrame = again
    expect(rows(again)).toEqual(before)
    expect(order(again)).toEqual(["turn-1", "found", "turn-2", "no-match", "turn-3"])
  } finally {
    const out = process.env.CUE_TRANSCRIPT_EVIDENCE
    if (out) await writeFile(out, JSON.stringify(evidence, null, 2))
    for (const screen of renderers) if (!screen.renderer.isDestroyed) screen.renderer.destroy()
    await Promise.allSettled(tasks)
    client.transport.close()
    await runtime.dispose()
    await model.stop(true)
  }
}, 120_000)
