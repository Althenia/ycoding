import { expect, test } from "bun:test"
import { createAudition, type AuditionEngine, type AuditionState, type PlaybackEvents } from "./voice-audition"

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
