import { expect, test } from "bun:test"
import { browserAuditionEngine, createAudition, type AuditionEngine, type AuditionState, type PlaybackEvents } from "./voice-audition"

type Started = { readonly key: string; readonly events: PlaybackEvents; stopped: boolean }

function fixture(overrides: Partial<AuditionEngine> = {}) {
  const started: Started[] = []
  const log: string[] = []
  const states: AuditionState[] = []
  const engine: AuditionEngine = {
    start(request, events) {
      const entry: Started = { key: request.key, events, stopped: false }
      log.push(`start ${request.key}`)
      started.push(entry)
      return { stop: () => { entry.stopped = true; log.push(`stop ${request.key}`) } }
    },
    ...overrides,
  }
  const audition = createAudition(engine, (state) => states.push(state))
  return { audition, started, log, states, last: () => states.at(-1) }
}

const request = (key: string) => ({ key, route: "device" as const, text: "Use plus or minus to change the job limit.", voice: "Samantha", persona: "direct" as const, locale: "en", speed: 100 })

test("choosing another row cancels the previous preview before the new one starts", () => {
  const run = fixture()
  run.audition.play(request("a"))
  run.audition.play(request("b"))
  expect(run.log).toEqual(["start a", "stop a", "start b"])
  expect(run.last()).toEqual({ kind: "loading", key: "b" })
})

test("late audio and endings from a cancelled preview never change the current one", () => {
  const run = fixture()
  run.audition.play(request("a"))
  const first = run.started[0]!
  run.audition.play(request("b"))
  first.events.position(0.9, 4)
  first.events.ended()
  first.events.failed("late failure")
  expect(run.last()).toEqual({ kind: "loading", key: "b" })
})

test("playing the same row again stops it", () => {
  const run = fixture()
  run.audition.play(request("a"))
  run.audition.play(request("a"))
  expect(run.log).toEqual(["start a", "stop a"])
  expect(run.last()).toEqual({ kind: "idle" })
})

test("progress follows the reported playback position and holds while playback stalls", () => {
  const run = fixture()
  run.audition.play(request("a"))
  const events = run.started[0]!.events
  events.position(0.25, 3)
  expect(run.last()).toEqual({ kind: "playing", key: "a", progress: 0.25, duration: 3 })
  const count = run.states.length
  events.position(0.25, 3)
  expect(run.states.length).toBe(count)
  events.ended()
  expect(run.last()).toEqual({ kind: "idle" })
})

test("an engine that cannot play reports why and leaves nothing running", () => {
  const run = fixture({ start: () => { throw new Error("No installed voice matches Samantha.") } })
  run.audition.play(request("a"))
  expect(run.last()).toEqual({ kind: "error", key: "a", message: "No installed voice matches Samantha." })
})

test("a failure during playback is shown for that preview only", () => {
  const run = fixture()
  run.audition.play(request("a"))
  run.started[0]!.events.failed("Playback could not start.")
  expect(run.last()).toEqual({ kind: "error", key: "a", message: "Playback could not start." })
  run.audition.stop()
  expect(run.last()).toEqual({ kind: "idle" })
})

test("an external interruption settles the current preview and the next Play starts on the first click", () => {
  const run = fixture()
  run.audition.play(request("a"))
  run.started[0]!.events.position(0.4, 3)
  run.started[0]!.events.interrupted()
  expect(run.last()).toEqual({ kind: "idle" })
  expect(run.started[0]!.stopped).toBe(true)
  run.audition.play(request("a"))
  expect(run.log).toEqual(["start a", "stop a", "start a"])
  expect(run.last()).toEqual({ kind: "loading", key: "a" })
})

test("an interruption from a replaced sample is ignored", () => {
  const run = fixture()
  run.audition.play(request("a"))
  const first = run.started[0]!
  run.audition.play(request("b"))
  first.events.interrupted()
  expect(run.last()).toEqual({ kind: "loading", key: "b" })
  expect(run.started[1]!.stopped).toBe(false)
})

test("a denied start can be retried on the first click", () => {
  const run = fixture()
  run.audition.play(request("a"))
  run.started[0]!.events.failed("Audio is not allowed.")
  run.audition.play(request("a"))
  expect(run.log.filter((entry) => entry === "start a")).toHaveLength(2)
  expect(run.last()).toEqual({ kind: "loading", key: "a" })
})

test("starting a preview in one audition stops the preview playing in another", () => {
  const first = fixture()
  const second = fixture()
  first.audition.play(request("a"))
  second.audition.play(request("b"))
  expect(first.started[0]!.stopped).toBe(true)
  expect(first.last()).toEqual({ kind: "idle" })
  expect(second.last()).toEqual({ kind: "loading", key: "b" })
})

function speech() {
  const spoken: { onerror: ((event: { error: string }) => void) | null; onend: (() => void) | null; text: string }[] = []
  let cancels = 0
  const original = { synth: Reflect.get(globalThis, "speechSynthesis"), utterance: Reflect.get(globalThis, "SpeechSynthesisUtterance") }
  const voice = { voiceURI: "Samantha", name: "Samantha", lang: "en-US", localService: true, default: true }
  Reflect.set(globalThis, "speechSynthesis", { getVoices: () => [voice], speak: (utterance: (typeof spoken)[number]) => { spoken.push(utterance) }, cancel: () => { cancels++ } })
  Reflect.set(globalThis, "SpeechSynthesisUtterance", class { onerror = null; onend = null; onstart = null; onboundary = null; voice = null; lang = ""; rate = 1; constructor(readonly text: string) {} })
  return { spoken, cancels: () => cancels, restore: () => { Reflect.set(globalThis, "speechSynthesis", original.synth); Reflect.set(globalThis, "SpeechSynthesisUtterance", original.utterance) } }
}

for (const reason of ["interrupted", "canceled"]) {
  test(`a device voice reporting ${reason} from the browser settles the preview and the next Play speaks again`, () => {
    const browser = speech()
    try {
      const states: AuditionState[] = []
      const audition = createAudition(browserAuditionEngine(), (state) => states.push(state))
      audition.play(request("a"))
      expect(browser.spoken).toHaveLength(1)
      browser.spoken[0]!.onerror!({ error: reason })
      expect(states.at(-1)).toEqual({ kind: "idle" })
      audition.play(request("a"))
      expect(browser.spoken).toHaveLength(2)
      expect(states.at(-1)).toEqual({ kind: "loading", key: "a" })
    } finally { browser.restore() }
  })
}

test("a device voice that really fails still shows the failure", () => {
  const browser = speech()
  try {
    const states: AuditionState[] = []
    const audition = createAudition(browserAuditionEngine(), (state) => states.push(state))
    audition.play(request("a"))
    browser.spoken[0]!.onerror!({ error: "audio-busy" })
    expect(states.at(-1)).toMatchObject({ kind: "error", key: "a" })
  } finally { browser.restore() }
})

test("the first click after a natural end plays the same row again", () => {
  const run = fixture()
  run.audition.play(request("a"))
  run.started[0]!.events.ended()
  expect(run.last()).toEqual({ kind: "idle" })
  run.audition.play(request("a"))
  expect(run.log).toEqual(["start a", "start a"])
  expect(run.last()).toEqual({ kind: "loading", key: "a" })
})

test("the first click after a failure or a refused start plays the same row again", () => {
  let refuse = true
  const run = fixture({ start: () => { if (refuse) throw new Error("Permission denied"); return { stop: () => undefined } } })
  run.audition.play(request("a"))
  expect(run.last()).toEqual({ kind: "error", key: "a", message: "Permission denied" })
  refuse = false
  run.audition.play(request("a"))
  expect(run.last()).toEqual({ kind: "loading", key: "a" })
})

test("a stopped preview ignores its late end and failure and a replacement keeps its own state", () => {
  const run = fixture()
  run.audition.play(request("a"))
  const first = run.started[0]!
  run.audition.stop()
  expect(first.stopped).toBe(true)
  first.events.ended()
  first.events.failed("late")
  expect(run.last()).toEqual({ kind: "idle" })
  run.audition.play(request("a"))
  first.events.ended()
  expect(run.last()).toEqual({ kind: "loading", key: "a" })
  run.started[1]!.events.position(0.5, 2)
  expect(run.last()).toEqual({ kind: "playing", key: "a", progress: 0.5, duration: 2 })
})

test("a preview that fails after playback began frees its handle so the same row replays at once", () => {
  const run = fixture()
  run.audition.play(request("a"))
  run.started[0]!.events.position(0.2, 3)
  run.started[0]!.events.failed("device lost")
  expect(run.started[0]!.stopped).toBe(true)
  run.audition.play(request("a"))
  expect(run.log).toEqual(["start a", "stop a", "start a"])
})
