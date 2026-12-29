import { expect, test } from "bun:test"
import type { createVoiceSession } from "./voice-session"

const load = import("./voice-session").then((module) => module.createVoiceSession, () => undefined)

async function fixture(refuse?: (provider: "geminiLive" | "openaiRealtime", selection: { readonly profile?: string }) => string | undefined | Promise<string | undefined>) {
  const create = await load
  expect(create).toBeFunction()
  if (!create) throw new Error("Voice session is not wired")
  type Options = Parameters<typeof createVoiceSession>[0]
  const calls: unknown[] = []
  const audioOpens: Parameters<Options["openAudio"]>[] = []
  const wireOpens: Parameters<Options["openStream"]>[] = []
  const audio = {
    setMuted: (muted: boolean) => { calls.push(["device mute", muted]) },
    close: () => { calls.push("close audio") },
    play: (id: string, pcm: Uint8Array) => { calls.push(["play", id, pcm.byteLength]) },
    interrupt: () => { calls.push("cut playback"); return { outputID: "out_1", playedSamples: 713 } },
  }
  const stream = {
    sendAudio: (pcm: Uint8Array) => { calls.push(["send", pcm.byteLength]); return true },
    setMuted: (muted: boolean) => { calls.push(["wire mute", muted]); return true },
    interrupt: (id: string, played: number) => { calls.push(["interrupt audio", id, played]); return true },
    stop: () => { calls.push("stop stream") },
  }
  let openAudio: Options["openAudio"] = () => Promise.resolve(audio)
  let openStream: Options["openStream"] = () => Promise.resolve(stream)
  let epoch = 0
  const states: unknown[] = []
  const voice = create({
    openAudio: (...args) => { audioOpens.push(args); return openAudio(...args) },
    openStream: (...args) => { wireOpens.push(args); return openStream(...args) },
    epoch: () => `epoch_${++epoch}`,
    onState: (next) => { states.push(next) },
    ...(refuse ? { refuse } : {}),
  })
  return { voice, audio, stream, calls, audioOpens, wireOpens, states,
    audioOpen: (open: Options["openAudio"]) => { openAudio = open },
    wireOpen: (open: Options["openStream"]) => { openStream = open } }
}

test("explicit provider and start gate synthetic capture, mute, and audio-only barge-in", async () => {
  const f = await fixture()
  expect(f.audioOpens).toHaveLength(0)
  expect(f.wireOpens).toHaveLength(0)
  await f.voice.start("ses_1", "geminiLive")
  expect(f.wireOpens[0]?.[0]).toMatchObject({ sessionID: "ses_1", provider: "geminiLive", clientEpoch: "epoch_1" })
  const capture = f.audioOpens[0]![0]
  const receive = f.wireOpens[0]![1]
  const pcm = new Uint8Array(960)
  capture.frame(pcm)
  receive({ kind: "audio", outputID: "out_1", pcm })
  receive({ kind: "speechStarted" })
  receive({ kind: "audio", outputID: "out_1", pcm })
  f.voice.mute(true)
  capture.frame(pcm)
  f.voice.mute(false)
  capture.frame(pcm)
  expect(f.calls).toEqual([
    ["send", 960], ["play", "out_1", 960], "cut playback", ["interrupt audio", "out_1", 713],
    ["device mute", true], ["wire mute", true], ["device mute", false], ["wire mute", false], ["send", 960],
  ])
  expect(f.voice.state()).toMatchObject({ kind: "live", muted: false })
  f.voice.stop()
  expect(f.calls.slice(-2)).toEqual(["close audio", "stop stream"])
})

test("a disconnected private output is not a microphone refusal and cannot start a voice stream", async () => {
  const f = await fixture()
  f.audioOpen(() => Promise.reject(new DOMException("Private headphones", "AudioOutputError")))
  await f.voice.start("ses_1", "openaiRealtime")
  expect(f.voice.state()).toEqual({ kind: "error", message: "Audio output is unavailable. Choose another output in Voice & audio and try again." })
  expect(f.wireOpens).toHaveLength(0)
  f.audioOpen(async () => f.audio)
  await f.voice.start("ses_1", "openaiRealtime")
  expect(f.wireOpens).toHaveLength(1)
  f.audioOpens.at(-1)![0].lost("output")
  expect(f.voice.state()).toEqual({ kind: "error", message: "Audio output is unavailable. Choose another output in Voice & audio and try again." })
  expect(f.calls.slice(-2)).toEqual(["close audio", "stop stream"])
})

test("permission denial never starts a provider; permission loss stops both sides and retry gets a fresh epoch", async () => {
  const f = await fixture()
  f.audioOpen(() => Promise.reject(new DOMException("private device detail", "NotAllowedError")))
  await f.voice.start("ses_1", "openaiRealtime")
  expect(f.voice.state()).toEqual({ kind: "error", message: "Microphone permission was denied. Allow it in your browser, then try again." })
  expect(f.wireOpens).toHaveLength(0)
  f.audioOpen(() => Promise.resolve(f.audio))
  await f.voice.start("ses_1", "openaiRealtime")
  expect(f.wireOpens[0]?.[0]).toMatchObject({ sessionID: "ses_1", provider: "openaiRealtime", clientEpoch: "epoch_2" })
  f.audioOpens[1]![0].lost()
  expect(f.voice.state()).toMatchObject({ kind: "error" })
  expect(f.calls).toEqual(["close audio", "stop stream"])
  await f.voice.start("ses_2", "geminiLive")
  expect(f.wireOpens[1]?.[0]).toMatchObject({ sessionID: "ses_2", clientEpoch: "epoch_3" })
  f.voice.stop()
})

test("switch while permission or transport is pending rejects late ownership and stale callbacks", async () => {
  const f = await fixture()
  const grant = Promise.withResolvers<typeof f.audio>()
  f.audioOpen(() => grant.promise)
  const first = f.voice.start("ses_1", "openaiRealtime")
  f.voice.stop()
  expect(f.audioOpens[0]?.[1].aborted).toBe(true)
  grant.resolve(f.audio)
  await first
  expect(f.calls).toEqual(["close audio"])
  expect(f.wireOpens).toHaveLength(0)

  const connect = Promise.withResolvers<typeof f.stream>()
  const wireStarted = Promise.withResolvers<void>()
  f.audioOpen(() => Promise.resolve(f.audio))
  f.wireOpen(() => { wireStarted.resolve(); return connect.promise })
  const second = f.voice.start("ses_2", "geminiLive")
  await wireStarted.promise
  expect(f.wireOpens).toHaveLength(1)
  f.voice.stop()
  expect(f.wireOpens[0]?.[2].aborted).toBe(true)
  connect.resolve(f.stream)
  await second
  f.wireOpens[0]![1]({ kind: "audio", outputID: "old", pcm: new Uint8Array(960) })
  f.audioOpens[1]![0].lost()
  expect(f.voice.state()).toEqual({ kind: "idle" })
  expect(f.calls).toEqual(["close audio", "close audio", "stop stream"])
})

test("the route and profile are checked on the machine before the microphone and the provider stream open, in that order", async () => {
  const order: string[] = []
  const f = await fixture(async () => { order.push("check"); return undefined })
  f.audioOpen(async () => { order.push("microphone"); return f.audio })
  f.wireOpen(async () => { order.push("stream"); return f.stream })
  await f.voice.start("ses_1", "geminiLive", { profile: "studio" })
  expect(order).toEqual(["check", "microphone", "stream"])
})

test("a refusal that needs a fresh machine check settles before the stream or the microphone and a double start opens one route", async () => {
  const check = Promise.withResolvers<string | undefined>()
  const f = await fixture(() => check.promise)
  const first = f.voice.start("ses_1", "openaiRealtime", { profile: "work" })
  void f.voice.start("ses_1", "openaiRealtime", { profile: "work" })
  await Bun.sleep(0)
  expect(f.wireOpens).toHaveLength(0)
  expect(f.audioOpens).toHaveLength(0)
  check.resolve("The API key profile “work” is not available")
  await first
  expect(f.wireOpens).toHaveLength(0)
  expect(f.audioOpens).toHaveLength(0)
  expect(f.voice.state()).toEqual({ kind: "error", message: "The API key profile “work” is not available" })
})

test("starting voice chat carries the saved voice selection to the machine and never asks for a preview", async () => {
  const f = await fixture()
  await f.voice.start("ses_1", "openaiRealtime", { voice: "cedar", persona: "coach", locale: "th-TH", speedPercent: 120 })
  expect(f.wireOpens[0]?.[0]).toEqual({ sessionID: "ses_1", provider: "openaiRealtime", clientEpoch: "epoch_1", voice: "cedar", persona: "coach", locale: "th-TH", speedPercent: 120 })
})

test("starting voice chat names the saved API-key profile and an active-profile start names none", async () => {
  const f = await fixture()
  await f.voice.start("ses_1", "geminiLive", { voice: "Kore", profile: "studio" })
  expect(f.wireOpens[0]?.[0]).toMatchObject({ provider: "geminiLive", voice: "Kore", profile: "studio" })
  f.voice.stop()
  await f.voice.start("ses_1", "geminiLive", { voice: "Kore" })
  expect("profile" in f.wireOpens[1]![0]).toBe(false)
})

test("a refused selection fails closed before the microphone or the machine is touched, and a later allowed start works", async () => {
  let refused = true
  const f = await fixture((provider, selection) => refused && selection.profile === "gone" ? `no ${provider} profile ${selection.profile}` : undefined)
  await f.voice.start("ses_1", "openaiRealtime", { profile: "gone" })
  expect(f.audioOpens).toHaveLength(0)
  expect(f.wireOpens).toHaveLength(0)
  expect(f.voice.state()).toEqual({ kind: "error", message: "no openaiRealtime profile gone" })
  refused = false
  await f.voice.start("ses_1", "openaiRealtime", { profile: "gone" })
  expect(f.wireOpens).toHaveLength(1)
  expect(f.voice.state().kind).toBe("live")
})

test("a pending profile check opens neither the microphone nor the machine, and a clean result starts each exactly once", async () => {
  let settle: (refusal: string | undefined) => void = () => undefined
  const f = await fixture(() => new Promise((resolve) => { settle = resolve }))
  const starting = f.voice.start("ses_1", "openaiRealtime", { profile: "work" })
  await Promise.resolve()
  expect(f.audioOpens).toHaveLength(0)
  expect(f.wireOpens).toHaveLength(0)
  expect(f.voice.state().kind).toBe("connecting")
  settle(undefined)
  await starting
  expect(f.audioOpens).toHaveLength(1)
  expect(f.wireOpens).toHaveLength(1)
  expect(f.voice.state().kind).toBe("live")
})

test("a profile check that fails keeps the microphone closed and reports why", async () => {
  const f = await fixture(() => Promise.resolve("The profile could not be checked."))
  await f.voice.start("ses_1", "openaiRealtime", { profile: "work" })
  expect(f.audioOpens).toHaveLength(0)
  expect(f.wireOpens).toHaveLength(0)
  expect(f.voice.state()).toEqual({ kind: "error", message: "The profile could not be checked." })
})

test("stopping while the profile check is pending leaves recording off when the check later succeeds", async () => {
  let settle: (refusal: string | undefined) => void = () => undefined
  const f = await fixture(() => new Promise((resolve) => { settle = resolve }))
  const starting = f.voice.start("ses_1", "openaiRealtime", { profile: "work" })
  f.voice.stop()
  settle(undefined)
  await starting
  expect(f.audioOpens).toHaveLength(0)
  expect(f.wireOpens).toHaveLength(0)
  expect(f.voice.state().kind).toBe("idle")
})

test("a stop during the machine check ends the attempt so a late verdict opens neither the microphone nor the stream", async () => {
  const check = Promise.withResolvers<string | undefined>()
  const f = await fixture(() => check.promise)
  const first = f.voice.start("ses_1", "geminiLive", { profile: "studio" })
  f.voice.stop()
  check.resolve(undefined)
  await first
  expect(f.audioOpens).toHaveLength(0)
  expect(f.wireOpens).toHaveLength(0)
  expect(f.voice.state()).toEqual({ kind: "idle" })
})

test("a replaced attempt cannot be approved by the late verdict of the one it replaced", async () => {
  const verdicts: ReturnType<typeof Promise.withResolvers<string | undefined>>[] = []
  const f = await fixture(() => { const verdict = Promise.withResolvers<string | undefined>(); verdicts.push(verdict); return verdict.promise })
  const first = f.voice.start("ses_1", "geminiLive", { profile: "studio" })
  f.voice.stop()
  const second = f.voice.start("ses_1", "openaiRealtime", { profile: "work" })
  verdicts[0]!.resolve(undefined)
  await first
  expect(f.audioOpens).toHaveLength(0)
  expect(f.wireOpens).toHaveLength(0)
  verdicts[1]!.resolve("The API key profile “work” is not available")
  await second
  expect(f.audioOpens).toHaveLength(0)
  expect(f.wireOpens).toHaveLength(0)
  expect(f.voice.state()).toMatchObject({ kind: "error" })
})

test("an interrupted reply cannot reclaim the meter or interrupt twice before the next reply", async () => {
  const f = await fixture()
  await f.voice.start("ses_1", "geminiLive")
  const audio = f.audioOpens[0]![0]
  const receive = f.wireOpens[0]![1]
  audio.playback("out_1")
  f.voice.interrupt()
  audio.playback("out_1")
  receive({ kind: "speechStarted" })
  expect(f.voice.state()).toMatchObject({ kind: "live", playing: false })
  expect(f.calls.filter((entry) => Array.isArray(entry) && entry[0] === "interrupt audio")).toHaveLength(1)
  audio.playback("out_2")
  expect(f.voice.state()).toMatchObject({ kind: "live", playing: true })
  f.voice.stop()
})

test("speech during playback reaches the provider and cuts only the current reply", async () => {
  const f = await fixture()
  await f.voice.start("ses_1", "openaiRealtime")
  const capture = f.audioOpens[0]![0]
  const receive = f.wireOpens[0]![1]
  const loud = new Uint8Array(960).fill(32)
  receive({ kind: "thinking" })
  capture.playback("out_1")
  expect(f.voice.state()).toMatchObject({ kind: "live", playing: true, thinking: false })
  capture.frame(loud)
  capture.frame(loud)
  capture.frame(loud)
  receive({ kind: "speechStarted" })
  receive({ kind: "audio", outputID: "out_1", pcm: loud })
  receive({ kind: "audio", outputID: "out_2", pcm: loud })
  expect(f.calls.filter(Array.isArray)).toEqual([
    ["send", 960], ["send", 960], ["interrupt audio", "out_1", 713], ["send", 960], ["play", "out_2", 960],
  ])
  f.voice.stop()
})

test("an unavailable microphone and a failed audio processor give different recovery steps", async () => {
  for (const [name, hint] of [["NotReadableError", "Sound"], ["AudioProcessorError", "Reload"]] as const) {
    const f = await fixture()
    f.audioOpen(() => Promise.reject(new DOMException("private detail", name)))
    await f.voice.start("ses_1", "geminiLive")
    const state = f.voice.state()
    expect(state.kind === "error" && state.message.includes(hint)).toBe(true)
    expect(JSON.stringify(state).includes("private detail")).toBe(false)
    expect(f.wireOpens).toHaveLength(0)
  }
})
