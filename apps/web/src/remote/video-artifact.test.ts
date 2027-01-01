import { expect, test } from "bun:test"
import { fixtureSession, fixtureSnapshot } from "../../test/wire-peer"
import { createRemoteHttp } from "./http"
import { createRemoteStore, type RemoteStore } from "./store"
import { videoBlob, videoStatus, videoStream, type VideoSource } from "./video-artifact"
import type { VideoJob } from "./presentation/video-results"

const job: VideoJob = { jobID: `vid_${"2".repeat(32)}`, revision: 2, operation: "generate", route: "flow", model: "omni_flash_1_2", duration: 3, resolution: "360p", aspectRatio: "16:9", stage: "generating" }
const statusID = `video:${job.jobID}:status`
const owner = { deviceID: "d", sessionID: "s" }
const encode = (value: unknown) => new TextEncoder().encode(JSON.stringify(value))
const status = { mime: "application/json", displayName: "Video status.json", kind: "json", actions: ["preview"] }
const poster = { mime: "image/jpeg", displayName: "Video poster.jpg", kind: "image", actions: ["preview", "download"] }
const original = { mime: "video/mp4", displayName: "Generated video.mp4", kind: "video", actions: ["preview", "download"] }
const controls = (data: Uint8Array, metadata = status, revision = "r1") => {
  const resolutions: unknown[] = []
  const ranges: unknown[] = []
  const store: Pick<RemoteStore, "resolveArtifact" | "readArtifact"> = {
    async resolveArtifact(input) {
      resolutions.push(input)
      return { artifactID: input.artifactID!, resolvedPath: input.artifactID!, ownerSessionID: owner.sessionID, status: "ready", size: data.length, revision, modifiedMs: 1, ...metadata }
    },
    async readArtifact(input) {
      ranges.push(input)
      return { data: data.slice(input.offset, input.offset + input.length), size: data.length, revision, mime: metadata.mime }
    },
  }
  const source: VideoSource = { ...owner, store }
  return { source, resolutions, ranges }
}

test("subscription videos: missing or malformed decoded grants stop status, poster, original and stream before any content request", async () => {
  const deviceID = "dev_video", sessionID = "ses_a"
  const calls: unknown[] = []
  const replies: unknown[] = []
  const store = createRemoteStore({
    http: createRemoteHttp(), batchMs: 0,
    createTransport: (_deviceID, handlers) => ({
      connect: () => handlers.onStatus?.({ kind: "open" }), close: () => {}, setPriority: () => {},
      status: () => ({ kind: "open" }), hasMatchingContract: () => true,
      request: async (operation, request) => {
        if (operation.startsWith("session.artifact.") || operation === "session.file.read" || operation === "session.attachment.read") {
          calls.push([operation, request?.sessionID, request?.input])
          if (operation !== "session.artifact.resolve") throw new Error("Unexpected content read")
          return { status: "ok", value: replies.shift() }
        }
        if (operation === "session.get") return { status: "ok", value: { data: fixtureSession(sessionID) } }
        if (operation === "session.snapshot") return { status: "ok", value: fixtureSnapshot(sessionID) }
        if (operation === "event.subscribe") return { status: "ok", value: { subscription_id: "sub_video" } }
        return { status: "ok", value: { data: [] } }
      },
    }),
  })
  try {
    store.connect(deviceID)
    await store.selectSession(sessionID)
    const source = { deviceID, sessionID, store }
    const signal = new AbortController().signal
    const file = { artifactID: `video:${job.jobID}:original`, bytes: 12, mime: original.mime, digest: "a".repeat(64) }
    const image = { ...file, artifactID: `video:${job.jobID}:poster`, mime: poster.mime }
    const errors: unknown[] = []
    const cases = [
      { artifactID: statusID, metadata: status, open: () => videoStatus(source, job, signal) },
      { artifactID: image.artifactID, metadata: poster, open: () => videoBlob(source, image, signal) },
      { artifactID: file.artifactID, metadata: original, open: () => videoBlob(source, file, signal) },
      { artifactID: file.artifactID, metadata: original, open: () => videoStream(source, file, signal, error => errors.push(error)) },
    ]
    for (const item of cases) {
      const base = { artifactID: item.artifactID, ownerSessionID: sessionID, resolvedPath: item.artifactID, status: "ready", size: file.bytes,
        revision: "r1", modifiedMs: 1, displayName: item.metadata.displayName, mime: item.metadata.mime }
      const invalid = [
        { actions: item.metadata.actions }, { kind: item.metadata.kind },
        { ...item.metadata, actions: item.metadata.actions.join(",") }, { ...item.metadata, actions: [...item.metadata.actions, null] },
        ...(item.metadata === original ? [{ ...original, kind: "image" }, { ...original, actions: ["preview"] }, { ...original, actions: ["download"] }] : []),
      ]
      for (const fields of invalid) {
        replies.push({ ...base, ...fields })
        const outcome = await item.open().catch((error: unknown) => error)
        expect(calls.splice(0), JSON.stringify(fields)).toEqual([["session.artifact.resolve", sessionID, { artifactID: item.artifactID }]])
        expect(outcome, JSON.stringify(fields)).toEqual(new Error("kind" in fields ? "Invalid video resolution" : "Invalid artifact resolution"))
      }
    }
    expect(errors).toEqual([])
    expect(replies).toEqual([])
  } finally { store.dispose() }
})

test("subscription videos: cancelling a pending status resolution prevents its first read even when the reply grants preview", async () => {
  const f = controls(encode(job))
  const controller = new AbortController()
  const pending = videoStatus(f.source, job, controller.signal)
  expect(f.resolutions).toEqual([{ ...owner, artifactID: statusID }])
  controller.abort(new Error("Viewer closed"))
  expect(await pending.catch((error: unknown) => error)).toBe(controller.signal.reason)
  expect(f.ranges).toEqual([])
})

test("subscription videos: a prepared status replaces only the exact job at the same or newer revision", async () => {
  const next = { ...job, revision: 3, progress: 33 }
  const signal = new AbortController().signal
  for (const value of [next, job]) {
    const bytes = encode(value)
    const f = controls(bytes)
    expect(await videoStatus(f.source, job, signal)).toEqual(value)
    expect(f.resolutions).toEqual([{ ...owner, artifactID: statusID }])
    expect(f.ranges).toEqual([{ ...owner, artifactID: statusID, path: statusID, offset: 0, length: bytes.length, expectedRevision: "r1" }])
  }
  for (const bytes of [encode({ ...next, jobID: `vid_${"4".repeat(32)}` }), encode({ ...job, revision: 1 }), encode({ ...job, stage: "completed" }),
    encode({ ...next, model: "veo_3_1_lite" }), encode({ ...next, operation: "animate" }), encode({ ...next, prompt: "private" }), encode({ ...job, progress: 44 }), Uint8Array.of(0xff), encode(null)]) {
    const f = controls(bytes)
    expect(await videoStatus(f.source, job, signal).catch((error: unknown) => error)).toBeInstanceOf(Error)
    expect(f.ranges).toHaveLength(1)
  }
})

test("subscription videos: exact original bytes, corruption and cancellation stay separate", async () => {
  const data = new Uint8Array(524289)
  data.set([0, 0, 0, 24, 102, 116, 121, 112, 105, 115, 111, 109])
  data[data.length - 1] = 7
  const digest = new Bun.CryptoHasher("sha256").update(data).digest("hex")
  const file = { artifactID: `video:${job.jobID}:original`, bytes: data.length, mime: "video/mp4", digest, width: 640, height: 360, durationMs: 3000, audio: false }
  const f = controls(data, original)
  const controller = new AbortController()
  const media = await videoBlob(f.source, file, controller.signal)
  expect(new Uint8Array(await media.arrayBuffer())).toEqual(data)
  expect(f.ranges).toHaveLength(2)
  data[data.length - 1] = 8
  expect(await videoBlob(f.source, file, controller.signal).catch((error: unknown) => error)).toEqual(new Error("Video digest changed"))
  expect(f.ranges).toHaveLength(4)
  controller.abort()
  expect(await videoBlob(f.source, file, controller.signal).catch((error: unknown) => error)).toBe(controller.signal.reason)
  expect(f.resolutions).toHaveLength(2)
  expect(f.ranges).toHaveLength(4)
})

test("subscription videos: authorized poster and playback ranges keep the resolved owner and revision", async () => {
  const controller = new AbortController()
  const data = Uint8Array.of(0xff, 0xd8, 0xff, 0xd9)
  const digest = new Bun.CryptoHasher("sha256").update(data).digest("hex")
  const image = { artifactID: `video:${job.jobID}:poster`, bytes: data.length, mime: poster.mime, digest }
  const thumbnail = controls(data, poster, `${job.jobID}:poster:2`)
  const blob = await videoBlob(thumbnail.source, image, controller.signal)
  expect(blob.type).toBe(poster.mime)
  expect(new Uint8Array(await blob.arrayBuffer())).toEqual(data)
  expect(thumbnail.resolutions).toEqual([{ ...owner, artifactID: image.artifactID }])
  expect(thumbnail.ranges).toEqual([{ ...owner, artifactID: image.artifactID, path: image.artifactID, offset: 0, length: 4, expectedRevision: `${job.jobID}:poster:2` }])

  const bytes = Uint8Array.of(0, 0, 0, 12, 102, 116, 121, 112, 105, 115, 111, 109)
  const video = { artifactID: `video:${job.jobID}:original`, bytes: bytes.length, mime: original.mime, digest: new Bun.CryptoHasher("sha256").update(bytes).digest("hex") }
  const playback = controls(bytes, original, `${job.jobID}:original:2`)
  const errors: unknown[] = []
  const stream = await videoStream(playback.source, video, controller.signal, error => errors.push(error))
  expect(playback.resolutions).toEqual([{ ...owner, artifactID: video.artifactID }])
  expect(playback.ranges).toEqual([])
  const response = stream("bytes=4-7")
  expect(response.status).toBe(206)
  expect(response.headers.get("Content-Type")).toBe(original.mime)
  expect(new Uint8Array(await response.arrayBuffer())).toEqual(bytes.slice(4, 8))
  expect(playback.ranges).toEqual([{ ...owner, artifactID: video.artifactID, path: video.artifactID, offset: 4, length: 4, expectedRevision: `${job.jobID}:original:2` }])
  expect(errors).toEqual([])
})
