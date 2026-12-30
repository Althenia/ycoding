import { describe, expect, test } from "bun:test"
import { runInNewContext } from "node:vm"
import {
  canCatchup,
  catchupPayload,
  chatNoteDraft,
  describeView,
  formatChatAuthor,
  formatQuestionSources,
  formatSeconds,
  formatSegmentSource,
  questionError,
  readCredentials,
  startPlan,
} from "../view/model.js"
import { createCapture } from "../view/capture.js"
import { createDelivery } from "../view/delivery.js"

describe("Meeting Passage live view-model", () => {
  test("requires the view credential only in a single canonical fragment field", () => {
    const key = "a".repeat(64)
    expect(readCredentials(`#key=${key}`)).toEqual({ key })
    for (const hash of ["", "#key=short", `#key=${key}&key=${key}`, `#key=${key}&token=other`])
      expect(readCredentials(hash)).toBeUndefined()
  })

  test("unknown metrics remain unreported, while actual zero retains its unit", () => {
    expect(formatSeconds(undefined)).toBe("Unreported")
    expect(formatSeconds(null)).toBe("Unreported")
    expect(formatSeconds(Number.NaN)).toBe("Unreported")
    expect(formatSeconds(-1)).toBe("Unreported")
    expect(formatSeconds(0)).toBe("0.0 s")
    expect(formatSeconds(12.34)).toBe("12.3 s")
  })

  test("uses runtime statuses for armed, recording, finalizing and summary-ready views", () => {
    expect(describeView({ meeting: { status: "ready" } }).status).toBe("Ready · nothing is recording")
    expect(describeView({ meeting: { status: "recording" } }).status).toBe("Waiting for audio")
    expect(describeView({ meeting: { status: "stopping" } }).status).toBe("Finalizing audio")
    expect(describeView({ meeting: { status: "stopped" }, analysis: { status: "analyzing" } }).status).toBe(
      "Finalizing analysis",
    )
    expect(describeView({ meeting: { status: "stopped" }, summary: { final: true, summary: "Ready" } }).status).toBe(
      "Summary ready",
    )
    expect(describeView({}).status).toBe("Waiting for a meeting")
  })

  test("derives all lifecycle screens from reported state without fabricating analysis completion", () => {
    for (const [view, phase] of [
      [{}, "setup"],
      [{ meeting: { status: "ready" } }, "setup"],
      [{ meeting: { status: "recording" }, analysis: { status: "analyzing" } }, "live"],
      [{ meeting: { status: "stopping" }, summary: { final: true } }, "finalizing"],
      [{ meeting: { status: "stopped" }, analysis: { status: "analyzing" } }, "finalizing"],
      [{ meeting: { status: "stopped" } }, "review"],
      [{ meeting: { status: "interrupted" } }, "recovery"],
      [{ meeting: { status: "interrupted" }, analysis: { status: "analyzing" } }, "recovery"],
      [{ meeting: { status: "error" } }, "recovery"],
      [{ meeting: { status: "stopped" }, audio: { error: "failed", backlog: 2 } }, "recovery"],
      [{ meeting: { status: "stopped" }, analysis: { status: "error" } }, "recovery"],
    ] as const)
      expect(describeView(view).phase).toBe(phase)
    expect(describeView({ meeting: { status: "stopped" }, analysis: { status: "idle" } }).status).toBe(
      "Capture stopped",
    )
    expect(describeView({ meeting: { status: "stopped" }, analysis: { status: "running" } }).status).toBe(
      "Capture stopped",
    )
    expect(describeView({ meeting: { status: "interrupted" }, analysis: { status: "analyzing" } }).status).toBe(
      "Finalizing analysis",
    )
  })

  test("failed inference exposes retained-audio recovery without claiming capture is active", () => {
    const view = describeView({
      meeting: { status: "stopped", error: "inference_failed" },
      health: { status: "error", error: "inference_failed" },
      audio: { backlog: 2, error: "inference_failed", sources: { remote: "inactive", microphone: "disabled" } },
    })
    expect(view.status).toBe("Capture stopped · audio failed")
    expect(view.canRetry).toBe(true)
    expect(view.canStop).toBe(false)
    expect(view.notice).toContain("Retry failed audio")
    expect(view.notice).not.toContain("consent")
  })

  test("analysis errors have terminal guidance, not an invented view action", () => {
    const view = describeView({
      meeting: { status: "stopped" },
      analysis: { status: "error", error: "Analysis failed" },
    })
    expect(view.status).toBe("Analysis failed")
    expect(view.canRetry).toBe(false)
    expect(view.notice).toContain("/meeting summary")
    const recording = describeView({
      meeting: { status: "recording" },
      audio: { captureState: "flowing" },
      analysis: { status: "error" },
    })
    expect(recording.status).toBe("REC · Recording")
    expect(recording.tone).toBe("error")
    expect(recording.notice).toContain("Analysis failed")
  })

  test("reported backlog/health warnings mark degradation; absence does not become zero", () => {
    expect(describeView({ meeting: { status: "recording" }, audio: { backlog: 3 } }).tone).toBe("warning")
    expect(describeView({ health: { status: "ready", warning: "CPU fallback" } }).health).toBe("Degraded")
    const unknown = describeView({})
    expect(unknown.buffered).toBe("Unreported")
    expect(unknown.backlog).toBe("Unreported")
    expect(unknown.lag).toBe("Unreported")
    expect(unknown.remote).toBe("Unreported")
    expect(describeView({ audio: { bufferedSeconds: 12, processedSeconds: 30, backlog: 2 } }).lag).toBe("Unreported")
  })

  test("advisory chat maps reachable server errors into actionable local feedback", () => {
    expect(questionError("busy")).toContain("one question")
    expect(questionError("no_transcript")).toContain("transcript")
    expect(questionError("select_meeting")).toContain("meeting")
    expect(questionError("answer_failed")).toContain("Retry")
  })

  test("segment sources name the audio channel or consented chat label", () => {
    expect(formatSegmentSource({ source: "remote" })).toBe("Remote / Meet tab")
    expect(formatSegmentSource({ source: "microphone" })).toBe("You / microphone")
    expect(formatSegmentSource({ source: "chat", speakerID: "chat:Priya" })).toBe("Google Meet chat · Priya")
    expect(formatSegmentSource({ source: "chat", speakerID: "Teammate" })).toBe("Google Meet chat · Teammate")
    expect(formatSegmentSource({ source: "chat" })).toBe("Google Meet chat · participant")
    expect(formatSegmentSource({ source: "chat", speakerID: "chat:" })).toBe("Google Meet chat · participant")
    expect(formatSegmentSource({ source: "unknown" })).toBe("Source unreported")
    expect(formatSegmentSource("remote")).toBe("Source unreported")
    expect(formatSegmentSource(undefined)).toBe("Source unreported")
  })

  test("question provenance lists segment, chat, skill, document and knowledge refs", () => {
    expect(
      formatQuestionSources([
        { kind: "segment", id: "seg-1" },
        { kind: "chat", id: "seg-2" },
        { kind: "skill", id: "garm" },
        { kind: "document", id: "docs/meeting-intelligence.md" },
        { kind: "knowledge", id: "repository:decisions/auth" },
      ]),
    ).toBe(
      "Context · segment:seg-1 · chat:seg-2 · skill:garm · doc:docs/meeting-intelligence.md · knowledge:repository:decisions/auth",
    )
    expect(formatQuestionSources([])).toBe("Context")
    expect(formatQuestionSources(undefined)).toBe("Context")
    expect(formatQuestionSources([{ kind: "segment", id: "" }, undefined])).toBe("Context")
  })

  test("catch-up builds a modeless payload, labels its author and gates on transcript", () => {
    expect(catchupPayload("")).toEqual({ mode: "catchup" })
    expect(catchupPayload("  focus on rollout  ")).toEqual({ mode: "catchup", question: "focus on rollout" })
    expect(catchupPayload(undefined)).toEqual({ mode: "catchup" })
    expect(formatChatAuthor({ mode: "catchup" })).toBe("You · Catch me up")
    expect(formatChatAuthor({ mode: "catchup", question: "rollout focus" })).toBe("You · Catch me up · rollout focus")
    expect(formatChatAuthor({ question: "status?" })).toBe("You · status?")
    expect(formatChatAuthor({})).toBe("You · Question unreported")
    expect(canCatchup({ hasTranscript: true, busy: false })).toBe(true)
    expect(canCatchup({ hasTranscript: true, busy: true })).toBe(false)
    expect(canCatchup({ hasTranscript: false, busy: false })).toBe(false)
    expect(canCatchup(undefined)).toBe(false)
  })
})

function captureFixture(
  options: {
    noAudio?: boolean
    cancel?: boolean
    micDenied?: boolean
    micBlocked?: boolean
    picker?: Promise<void>
    response?: (message: Record<string, unknown>) => Response
  } = {},
) {
  const tracks: ReturnType<typeof track>[] = []
  const messages: Record<string, unknown>[] = []
  const phases: string[] = []
  const reasons: (string | undefined)[] = []
  const constraints: Record<string, unknown>[] = []
  const sources: { connections: unknown[]; disconnected: boolean }[] = []
  function track() {
    const listeners = new Map<string, () => void>()
    return {
      stopped: false,
      stop() {
        this.stopped = true
      },
      addEventListener(type: string, listener: () => void) {
        listeners.set(type, listener)
      },
      removeEventListener(type: string) {
        listeners.delete(type)
      },
      end() {
        listeners.get("ended")?.()
      },
    }
  }
  function stream() {
    const item = track()
    tracks.push(item)
    return { getTracks: () => [item], getAudioTracks: () => (options.noAudio ? [] : [item]) }
  }
  class Context {
    sampleRate = 48000
    destination = {}
    audioWorklet = { addModule: async () => {} }
    createMediaStreamSource() {
      const source = {
        connections: [] as unknown[],
        disconnected: false,
        connect(value: unknown) {
          this.connections.push(value)
        },
        disconnect() {
          this.disconnected = true
        },
      }
      sources.push(source)
      return source
    }
    async resume() {}
    async close() {}
  }
  const nodes: Worklet[] = []
  class Worklet {
    port: {
      onmessage:
        | ((event: {
            data:
              | {
                  type: "audio"
                  source: string
                  sequence: number
                  startMs: number
                  sampleRate: number
                  samples: ArrayBuffer
                }
              | { type: "flushed" }
          }) => void)
        | null
      postMessage: () => void
      close: () => void
    } = { onmessage: null, postMessage: () => this.port.onmessage?.({ data: { type: "flushed" } }), close: () => {} }
    constructor() {
      nodes.push(this)
    }
    connect() {}
    disconnect() {}
    addEventListener() {}
    removeEventListener() {}
    emit(source: string, sequence: number) {
      this.port.onmessage?.({
        data: {
          type: "audio",
          source,
          sequence,
          startMs: sequence * 250,
          sampleRate: 48000,
          samples: new Float32Array([0.5, -0.25]).buffer,
        },
      })
    }
  }
  const stopped = Promise.withResolvers<void>()
  const capture = createCapture({
    mediaDevices: {
      getDisplayMedia: async (value) => {
        constraints.push(value)
        if (options.picker) await options.picker
        if (options.cancel) throw new DOMException("Cancelled", "NotAllowedError")
        return stream()
      },
      getUserMedia: async () => {
        if (options.micDenied) throw new DOMException("Denied", "NotAllowedError")
        return stream()
      },
    },
    AudioContext: Context,
    AudioWorkletNode: Worklet,
    microphonePermission: async () => (options.micBlocked ? "denied" : "prompt"),
    fetch: async (_url, request) => {
      messages.push(JSON.parse(String(request.body)))
      return (
        options.response?.(messages.at(-1)!) ??
        Response.json(messages.at(-1)?.type === "stop" ? { stop: true } : { accepted: true })
      )
    },
    wait: async () => {},
    workletURL: "/view/worklet.js",
    onState: (value) => {
      phases.push(value.phase)
      reasons.push(value.reason)
      if (value.phase === "stopped" || value.phase === "error") stopped.resolve()
    },
  })
  return {
    capture,
    stream,
    tracks,
    messages,
    phases,
    reasons,
    constraints,
    sources,
    nodes,
    stopped: stopped.promise,
    start: { key: "view", captureID: "c", microphone: false },
  }
}

test("page capture starts in one click without consent or policy gates", async () => {
  const f = captureFixture()
  await f.capture.start(f.start)
  expect(f.constraints).toHaveLength(1)
  expect(f.messages[0]).toEqual({ type: "start", captureID: "c", microphone: false })
  await f.capture.stop("user")
})

test("native start sends one startNative message, opens no picker and stops through the runtime", async () => {
  const f = captureFixture()
  await f.capture.start({ ...f.start, native: true })
  expect(f.constraints).toEqual([])
  expect(f.messages).toEqual([{ type: "startNative", captureID: "c" }])
  expect(f.phases).not.toContain("picker")
  expect(f.phases.at(-1)).toBe("capturing")
  expect(f.capture.active()).toBe(true)
  await f.capture.heartbeat()
  expect(f.messages.at(-1)).toEqual({ type: "heartbeat", captureID: "c" })
  await f.capture.stop("user")
  expect(f.messages.at(-1)).toEqual({ type: "stop", captureID: "c", reason: "user" })
  expect(f.capture.active()).toBe(false)
  expect(f.phases.at(-1)).toBe("stopped")
})

test("native permission failure reports its reason and never falls back to tab capture", async () => {
  for (const reason of ["native_permission_denied", "native_unsupported", "native_failed"]) {
    const f = captureFixture({
      response: (message) =>
        Response.json(message.type === "startNative" ? { accepted: false, native: true, reason } : { stop: true }),
    })
    await expect(f.capture.start({ ...f.start, native: true })).rejects.toThrow(reason)
    expect(f.constraints).toEqual([])
    expect(f.phases.at(-1)).toBe("error")
    expect(f.reasons.at(-1)).toBe(reason)
    expect(f.capture.active()).toBe(false)
  }
})

test("start plan names system audio only when the runtime reports native support and no microphone is chosen", () => {
  const native = { audio: { native: true } }
  expect(startPlan(native, false)).toMatchObject({ native: true, label: "Start · capture system audio" })
  expect(startPlan(native, true)).toMatchObject({ native: false, label: "Start · choose Meet tab" })
  expect(startPlan({ audio: { native: false } }, false)).toMatchObject({
    native: false,
    label: "Start · choose Meet tab",
  })
  expect(startPlan({}, false)).toMatchObject({ native: false })
  expect(startPlan(native, false).hint).toContain("system audio")
  expect(startPlan(native, true).hint).toContain("tab")
})

test("no tab audio and picker cancellation release tracks without admitting capture", async () => {
  for (const options of [{ noAudio: true }, { cancel: true }]) {
    const f = captureFixture(options)
    await expect(f.capture.start(f.start)).rejects.toThrow(options.noAudio ? "no_tab_audio" : "picker_cancelled")
    expect(f.tracks.every((item) => item.stopped)).toBe(true)
    expect(f.capture.active()).toBe(false)
    expect(f.messages).toEqual([])
  }
})

test("microphone denied and blocked never silently start tab-only recording", async () => {
  for (const options of [{ micDenied: true }, { micBlocked: true }]) {
    const f = captureFixture(options)
    await expect(f.capture.start({ ...f.start, microphone: true })).rejects.toThrow(
      options.micDenied ? "microphone_denied" : "microphone_blocked",
    )
    expect(f.phases).toContain(options.micDenied ? "microphone_prompt" : "microphone_blocked")
    expect(f.tracks.every((item) => item.stopped)).toBe(true)
    expect(f.messages).toEqual([])
  }
})

test("capture sends both sources in order as float32LE and stops on Chrome track ended", async () => {
  const f = captureFixture()
  await f.capture.start({ ...f.start, microphone: true })
  expect(f.constraints[0]).toMatchObject({ video: true, audio: true })
  expect(f.messages[0]).toEqual({ type: "start", captureID: "c", microphone: true })
  expect(f.phases).toContain("microphone_allowed")
  expect(f.sources.every((source) => source.connections.length === 1)).toBe(true)
  f.nodes[0].emit("remote", 0)
  f.nodes[1].emit("microphone", 0)
  f.nodes[0].emit("remote", 1)
  await f.capture.heartbeat()
  f.tracks[0].end()
  await f.stopped
  expect(
    f.messages.filter((value) => value.type === "audio").map((value) => [value.source, value.sequence, value.startMs]),
  ).toEqual([
    ["remote", 0, 0],
    ["microphone", 0, 0],
    ["remote", 1, 250],
  ])
  const audio = f.messages.find((value) => value.type === "audio")!
  expect(Buffer.from(String(audio.pcm), "base64").readFloatLE(0)).toBe(0.5)
  expect(Buffer.from(String(audio.pcm), "base64").readFloatLE(4)).toBe(-0.25)
  expect(f.messages.at(-1)).toEqual({ type: "stop", captureID: "c", reason: "track_ended" })
  expect(f.tracks.every((item) => item.stopped)).toBe(true)
  expect(f.sources.every((source) => source.disconnected)).toBe(true)
  const count = f.messages.length
  await f.capture.heartbeat()
  expect(f.messages.length).toBe(count)
})

test("page hide releases sources and liveness without an unreliable unload mutation", async () => {
  const f = captureFixture()
  await f.capture.start(f.start)
  f.capture.leave()
  await f.capture.heartbeat()
  expect(f.tracks.every((item) => item.stopped)).toBe(true)
  expect(f.messages.map((value) => value.type)).toEqual(["start"])
  expect(f.capture.active()).toBe(false)
})

test("Stop publishes finalizing immediately rather than claiming live capture while it flushes", async () => {
  const f = captureFixture()
  await f.capture.start(f.start)
  const stopping = f.capture.stop("user")
  expect(f.phases.at(-1)).toBe("stopping")
  await stopping
  expect(f.reasons.at(-1)).toBe("user")
})

test("backend inference failure is retained through Start settlement and live audio without another stop mutation", async () => {
  for (const boundary of ["start", "audio"]) {
    const f = captureFixture({
      response: (message) =>
        Response.json(message.type === boundary ? { stop: true, reason: "inference_failed" } : { accepted: true }),
    })
    if (boundary === "start") await expect(f.capture.start(f.start)).rejects.toThrow("inference_failed")
    if (boundary === "audio") {
      await f.capture.start(f.start)
      f.nodes[0].emit("remote", 0)
    }
    await f.stopped
    expect(f.reasons.at(-1)).toBe("inference_failed")
    expect(f.tracks.every((item) => item.stopped)).toBe(true)
    expect(f.messages.some((message) => message.type === "stop")).toBe(false)
    expect(f.capture.active()).toBe(false)
  }
})

test("delivery retries only explicit unaccepted busy, preserves frame ordering and accepts duplicate ACK", async () => {
  const attempts: string[] = []
  const gate = Promise.withResolvers<void>()
  const delivery = createDelivery({
    key: "view",
    fetch: async (url, options) => {
      expect(url).toBe("/view/capture")
      expect(options.credentials).toBe("omit")
      attempts.push(String(options.body))
      if (attempts.length === 1) {
        await gate.promise
        return Response.json({ error: "busy" }, { status: 429 })
      }
      return Response.json({ accepted: true, duplicate: true })
    },
    wait: async () => {},
    onFailure: () => {},
    onState: () => {},
  })
  const first = delivery.send({ type: "audio", sequence: 0 })
  const second = delivery.send({ type: "audio", sequence: 1 })
  expect(attempts.length).toBe(1)
  gate.resolve()
  await Promise.all([first, second])
  expect(attempts.map((value) => JSON.parse(value).sequence)).toEqual([0, 0, 1])
  delivery.close()
})

test("unknown ACK/network/5xx and unauthorized never replay; backpressure retries are bounded", async () => {
  for (const failure of ["network", "malformed", "server", "unauthorized", "busy"]) {
    let attempts = 0
    const reasons: string[] = []
    const delivery = createDelivery({
      key: "view",
      fetch: async () => {
        attempts++
        if (failure === "network") throw new Error("lost")
        if (failure === "malformed") return new Response("{}")
        return Response.json(
          { error: failure === "busy" ? "busy" : "failed" },
          { status: failure === "busy" ? 429 : failure === "unauthorized" ? 401 : 500 },
        )
      },
      wait: async () => {},
      onState: () => {},
      onFailure: (reason) => reasons.push(reason),
    })
    await expect(delivery.send({ type: "audio", sequence: 0 })).rejects.toThrow()
    expect(attempts).toBe(failure === "busy" ? 4 : 1)
    expect(reasons).toEqual([
      failure === "busy" ? "backpressure_exhausted" : failure === "unauthorized" ? "unauthorized" : "delivery_unknown",
    ])
  }
})

test("queue overflow rejects pending frames rather than dropping audio", async () => {
  const gate = Promise.withResolvers<Response>()
  const failures: string[] = []
  const delivery = createDelivery({
    key: "view",
    fetch: async () => gate.promise,
    wait: async () => {},
    onState: () => {},
    onFailure: (reason) => failures.push(reason),
  })
  const pending = Array.from({ length: 33 }, (_, sequence) =>
    delivery.send({ type: "audio", sequence }).catch((error: Error) => error.message),
  )
  gate.resolve(Response.json({ accepted: true }))
  expect(await Promise.all(pending)).toEqual(Array.from({ length: 33 }, () => "queue_overflow"))
  expect(failures).toEqual(["queue_overflow"])
})

test("actual AudioWorklet produces quarter-second monotonic frames and flushes the remainder with silent output", async () => {
  const frames: { type: string; sequence: number; startMs: number; samples: ArrayBuffer }[] = []
  type Processor = {
    process: (inputs: Float32Array[][], outputs: Float32Array[][]) => boolean
    port: { onmessage: (event: { data: { type: string } }) => void }
  }
  let Processor: (new (options: { processorOptions: { source: string } }) => Processor) | undefined
  runInNewContext(await Bun.file(new URL("../view/worklet.js", import.meta.url)).text(), {
    sampleRate: 16000,
    Float32Array,
    AudioWorkletProcessor: class {
      port = { postMessage: (frame: (typeof frames)[number]) => frames.push(frame) }
    },
    registerProcessor: (_name: string, value: NonNullable<typeof Processor>) => {
      Processor = value
    },
  })
  if (!Processor) throw new Error("Processor did not register")
  const processor = new Processor({ processorOptions: { source: "remote" } })
  const output = new Float32Array(128).fill(1)
  for (let index = 0; index < 64; index++) processor.process([[new Float32Array(128).fill(0.5)]], [[output]])
  processor.port.onmessage({ data: { type: "flush" } })
  expect(output.every((sample) => sample === 0)).toBe(true)
  const audio = frames.filter((frame) => frame.type === "audio")
  expect(audio.map((frame) => [frame.sequence, frame.startMs, frame.samples.byteLength / 4])).toEqual([
    [0, 0, 4000],
    [1, 250, 4000],
    [2, 500, 192],
  ])
  expect(frames.at(-1)?.type).toBe("flushed")
  expect(processor.process([[]], [[output]])).toBe(false)
})

describe("Added Google Meet chat text", () => {
  test("keeps one note ID while the same text is retried and takes a new one for other text", () => {
    let count = 0
    const next = () => `note-${++count}`
    const first = chatNoteDraft(undefined, "Alice", "Ship on Friday", next)
    expect(first).toEqual({ sender: "Alice", text: "Ship on Friday", noteID: "note-1" })
    expect(chatNoteDraft(first, "Alice", "Ship on Friday", next)).toEqual(first)
    expect(chatNoteDraft(first, "Alice", "Ship on Monday", next).noteID).toBe("note-2")
    expect(chatNoteDraft(first, "Bo", "Ship on Friday", next).noteID).toBe("note-3")
  })
})

test("a host offer overrides machine defaults, sends no audio before confirmation and never substitutes a source", async () => {
  const tab = { captureID: "one", source: "meet-tab", microphone: false } as const
  const system = { captureID: "two", source: "system-audio", microphone: true } as const
  expect(startPlan({ audio: { native: true, offer: tab } }, false).native).toBe(false)
  expect(startPlan({ audio: { native: true, offer: system } }, true).native).toBe(true)
  expect(startPlan({ audio: { native: false, offer: system } }, true).native).toBe(true)
  for (const offer of [tab, system]) {
    const f = captureFixture()
    expect(f.messages).toEqual([])
    await f.capture.start({ key: "view", ...offer, native: offer.source === "system-audio" })
    expect(f.messages).toEqual([{ type: "confirm", ...offer }])
    expect(f.constraints).toHaveLength(offer === tab ? 1 : 0)
    expect(f.nodes).toHaveLength(1)
    f.nodes[0].emit(offer === tab ? "remote" : "microphone", 0)
    await f.capture.stop()
    expect(f.messages[1]).toMatchObject({
      type: "audio",
      captureID: offer.captureID,
      source: offer === tab ? "remote" : "microphone",
    })
    expect(f.tracks.every((track) => track.stopped)).toBe(true)
  }
})

test("a refused or unavailable host source never confirms, and a superseded grant releases every pending stream", async () => {
  for (const scenario of [{ cancel: true }, { noAudio: true }, { micDenied: true }]) {
    const f = captureFixture(scenario)
    await expect(f.capture.start({ ...f.start, source: "meet-tab", microphone: true })).rejects.toThrow()
    expect(f.messages).toEqual([{ type: "decline", captureID: "c", unavailable: !!scenario.noAudio }])
    expect(f.tracks.every((track) => track.stopped)).toBe(true)
  }
  const f = captureFixture({ response: () => Response.json({ stop: true }) })
  await expect(f.capture.start({ ...f.start, source: "meet-tab" })).rejects.toThrow()
  expect(f.messages.map((entry) => entry.type)).toEqual(["confirm"])
  expect(f.tracks.every((track) => track.stopped)).toBe(true)
  expect(f.phases).not.toContain("capturing")
})

test("the private view distinguishes an armed source, actual audio, pause and loss", () => {
  const status = (captureState: "silent" | "flowing" | "paused") =>
    describeView({ meeting: { status: "recording" }, audio: { captureState } }).status
  expect(status("silent")).toContain("Waiting for audio")
  expect(status("flowing")).toContain("Recording")
  expect(status("paused")).toContain("Paused")
  expect(describeView({ meeting: { status: "interrupted" }, audio: { captureState: "lost" } }).status).toContain(
    "interrupted",
  )
})

test("a replaced picker cannot confirm or stop the next sharing attempt when its old result arrives", async () => {
  const picker = Promise.withResolvers<void>()
  const f = captureFixture({ picker: picker.promise })
  const old = f.capture.start({ ...f.start, source: "meet-tab" })
  f.capture.leave()
  await f.capture.start({ ...f.start, captureID: "next", source: "system-audio", native: true })
  picker.resolve()
  await expect(old).rejects.toThrow("capture_cancelled")
  expect(f.tracks.every((track) => track.stopped)).toBe(true)
  expect(f.messages).toEqual([{ type: "confirm", captureID: "next", source: "system-audio", microphone: false }])
  expect(f.capture.active()).toBe(true)
  await f.capture.stop()
})

test("screen evidence and mixed sound never appear as identified remote speech", () => {
  expect(formatSegmentSource({ source: "ocr", track: "screen" })).toBe("Screen text · OCR")
  expect(formatSegmentSource({ source: "visual" })).toBe("Visual observation")
  expect(formatSegmentSource({ source: "remote", track: "mixed", speakerID: "unknown" })).toBe("Mixed audio · speaker unknown")
  expect(formatSegmentSource({ source: "remote" })).toBe("Remote / Meet tab")
})
