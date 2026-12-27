import { expect, test } from "bun:test"
import type { VoiceEvent, VoiceOptions, VoiceStream } from "@ycoding-ai/remote"
import { cloudPreviewEngine, type PcmOutputHandlers } from "./voice-preview"

function fixture(events: readonly VoiceEvent[], ready?: Promise<void>) {
  const starts: VoiceOptions[] = []
  const log: string[] = []
  let handlers: PcmOutputHandlers | undefined
  const stream: VoiceStream = {
    conversationID: "conv_preview",
    sendAudio: () => { log.push("microphone audio sent") },
    mute: () => { log.push("mute") },
    interrupt: () => { log.push("interrupt") },
    stop: () => { log.push("stream stopped") },
    async *[Symbol.asyncIterator]() { for (const event of events) yield event },
  }
  const engine = cloudPreviewEngine({ sessionID: "ses_open", start: (input) => { starts.push(input); return Promise.resolve(stream) } }, (next) => {
    handlers = next
    return { ...(ready ? { ready } : {}), play: (pcm) => log.push(`play ${pcm.byteLength}`), close: () => log.push("output closed") }
  }, () => "epoch_preview")
  const outcome: string[] = []
  const reported = { position: (progress: number, duration: number) => outcome.push(`position ${progress} ${duration}`), ended: () => outcome.push("ended"), interrupted: () => outcome.push("interrupted"), failed: (message: string) => outcome.push(`failed ${message}`) }
  return { engine, starts, log, outcome, reported, handlers: () => handlers! }
}

const request = { key: "voice:openaiRealtime:cedar", route: "openaiRealtime" as const, text: "unused", voice: "cedar", persona: "coach" as const, locale: "th-TH", speed: 120 }

test("a provider preview asks the machine for an output-only sample with the exact voice, persona, locale and speed", async () => {
  const run = fixture([{ type: "status", status: "speaking" }, { type: "audio", pcm: new Uint8Array(960), outputID: "out_1" }, { type: "end" }])
  run.engine(request, run.reported)
  await Bun.sleep(0)
  expect(run.starts).toHaveLength(1)
  expect(run.starts[0]).toMatchObject({ sessionID: "ses_open", provider: "openaiRealtime", clientEpoch: "epoch_preview", voice: "cedar", persona: "coach", locale: "th-TH", speedPercent: 120, preview: true })
  expect(run.log).toContain("play 960")
  expect(run.log).not.toContain("microphone audio sent")
  expect(run.outcome).not.toContain("ended")
  run.handlers().progress(0.01, 0.02)
  run.handlers().idle()
  expect(run.outcome).toEqual(["position 0.5 0.02", "ended"])
  expect(run.log).toContain("output closed")
})

test("Gemini previews omit speed because that route cannot honor it", async () => {
  const run = fixture([{ type: "end" }])
  run.engine({ ...request, route: "geminiLive", voice: "Puck" }, run.reported)
  await Bun.sleep(0)
  expect(run.starts[0]?.speedPercent).toBeUndefined()
  expect(run.starts[0]).toMatchObject({ provider: "geminiLive", voice: "Puck", preview: true })
})

test("a choice the machine cannot honor fails with a reason and plays nothing", async () => {
  const run = fixture([{ type: "error", error: "unsupported" }])
  run.engine(request, run.reported)
  await Bun.sleep(0)
  expect(run.outcome).toEqual(["failed The machine cannot use this voice, language or speed on this route. Choose another in Voice & audio."])
  expect(run.log.some((line) => line.startsWith("play"))).toBe(false)
})

test("stopping a preview aborts the request, stops the stream and drops late audio", async () => {
  const run = fixture([{ type: "audio", pcm: new Uint8Array(960), outputID: "out_1" }, { type: "end" }])
  const playback = run.engine(request, run.reported)
  playback.stop()
  await Bun.sleep(0)
  expect(run.starts[0]?.signal?.aborted).toBe(true)
  expect(run.log.some((line) => line.startsWith("play"))).toBe(false)
  expect(run.log).toContain("output closed")
  expect(run.outcome).toEqual([])
})

test("an empty sample ends with an actionable failure and releases the output", async () => {
  const run = fixture([{ type: "end" }])
  run.engine(request, run.reported)
  await Bun.sleep(0)
  expect(run.log).toEqual(["stream stopped", "output closed"])
  expect(run.outcome).toEqual(["failed No audio arrived. Choose another voice or try again."])
})

test("a voice sample that exceeds the playback budget closes before scheduling excess audio", async () => {
  const run = fixture([{ type: "audio", pcm: new Uint8Array(24_000 * 2 * 30 + 2), outputID: "over" }])
  run.engine(request, run.reported)
  await Bun.sleep(0)
  expect(run.log).toEqual(["stream stopped", "output closed"])
  expect(run.outcome).toEqual(["failed The sample exceeded 30 seconds. Choose another voice."])
})

test("a preview names the selected API-key profile only when one was chosen", async () => {
  const named = fixture([{ type: "end" }])
  named.engine({ ...request, profile: "work" }, named.reported)
  const active = fixture([{ type: "end" }])
  active.engine(request, active.reported)
  await Bun.sleep(0)
  expect(named.starts[0]).toMatchObject({ provider: "openaiRealtime", profile: "work", preview: true })
  expect("profile" in active.starts[0]!).toBe(false)
})

test("pending output, rejection or cancellation cannot start a billable provider preview", async () => {
  const ready = Promise.withResolvers<void>()
  const stopped = fixture([], ready.promise)
  const blocked = fixture([], ready.promise)
  const live = fixture([{ type: "end" }], ready.promise)
  const stop = stopped.engine(request, stopped.reported)
  blocked.engine(request, blocked.reported)
  live.engine(request, live.reported)
  expect(live.starts).toHaveLength(0)
  stop.stop()
  blocked.handlers().blocked?.()
  ready.resolve()
  await Bun.sleep(0)
  expect(stopped.starts).toHaveLength(0)
  expect(stopped.outcome).toEqual([])
  expect(blocked.starts).toHaveLength(0)
  expect(blocked.outcome).toEqual(["failed Audio output is blocked. Allow audio in this browser, then retry the preview."])
  expect(live.starts).toHaveLength(1)
})

test("a blocked audio output closes the preview once and ignores late progress", async () => {
  const run = fixture([{ type: "audio", pcm: new Uint8Array(960), outputID: "out_1" }, { type: "end" }])
  const playback = run.engine(request, run.reported)
  await Bun.sleep(0)
  run.handlers().blocked?.()
  run.handlers().progress(1, 1)
  run.handlers().idle()
  playback.stop()
  expect(run.outcome).toEqual(["failed Audio output is blocked. Allow audio in this browser, then retry the preview."])
  expect(run.log).toEqual(["play 960", "stream stopped", "output closed"])
})

test("audition sends exactly the advertised route reference instead of the legacy profile", async () => {
  const run = fixture([{ type: "end" }])
  const routeToken = "b".repeat(64)
  run.engine({ ...request, routeToken }, run.reported)
  await Bun.sleep(0)
  expect(run.starts[0]).toMatchObject({ provider: "openaiRealtime", routeToken, voice: "cedar", preview: true })
  expect(run.starts[0]).not.toHaveProperty("profile")
})
