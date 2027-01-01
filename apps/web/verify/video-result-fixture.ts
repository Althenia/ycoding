import type { RelayRequestHandler } from "../test/relay-double"

function media(input: string, args: string[]) {
  const process = Bun.spawnSync(["ffmpeg", "-nostdin", "-v", "error", "-filter_threads", "1", "-f", "lavfi", "-i", input, ...args, "pipe:1"])
  if (process.exitCode !== 0 || !process.stdout.length) throw new Error(`The local video fixture requires FFmpeg: ${process.stderr.toString()}`)
  return new Uint8Array(process.stdout)
}

export function videoFixture(nested: boolean) {
  const frames = "testsrc2=size=640x360:rate=12:duration=3"
  const bytes = media(frames, ["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=3", "-c:v", "libx264", "-threads:v", "1", "-bf", "0", "-g", "12", "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "-f", "mp4"])
  const jpg = media(frames, ["-frames:v", "1", "-c:v", "mjpeg", "-f", "image2pipe"])
  const jobID = `vid_${"a".repeat(32)}`
  const prefix = `video:${jobID}:`
  const file = (role: string, mime: string, data: Uint8Array) => ({ artifactID: prefix + role, mime, bytes: data.byteLength, digest: new Bun.CryptoHasher("sha256").update(data).digest("hex") })
  const original = { ...file("original", "video/mp4", bytes), width: 640, height: 360, audio: true, durationMs: 3000 }
  const poster = file("poster", "image/jpeg", jpg)
  const video = { jobID, revision: 1, route: "flow", model: "omni_flash_1_2", duration: 3, aspectRatio: "16:9", resolution: "360p", audio: true,
    operation: nested ? "animate" : "generate", stage: "generating", progress: 31, estimatedCredits: 8 }
  const terminal = { ...video, revision: 2, stage: "completed", progress: 100, original, poster, confirmedCredits: 6, export: nested ? "failed" : "saved" }
  const time = { created: 3, completed: 5 }
  const input = { operation: video.operation, prompt: "private-brief", savePath: "private-path/original.mp4" }
  const structured = nested ? { toolCalls: [{ name: "video_gen", tool: "video_gen", id: "private-leaf", index: 0, status: "completed", input, structured: { video } }] } : { video }
  const call = { type: "tool", name: nested ? "execute" : "video_gen", executed: false, id: "private-call", time: { ...time, ran: 4 },
    state: { status: "completed", input: nested ? { code: "private-script" } : input, structured, content: [{ type: "text", text: "private-text" }] } }
  const messages = [
    { id: "msg_request", type: "user", text: "Check the timing on this clip.", time: { created: 1, consumed: 2 } },
    { id: "msg_result", type: "assistant", agent: "god", model: { providerID: "openai", id: "gpt-5" }, time, content: [call] },
  ]
  const invalid = [{ ...messages[1], id: "msg_invalid", content: [{ ...call, name: "video_gen", state: { ...call.state,
    structured: { video: { ...terminal, original: { ...original, artifactID: "https://private-download.invalid/clip" } } } } }] }]
  const status = (job: typeof video) => new TextEncoder().encode(JSON.stringify(job))
  const active = status(video), complete = status(terminal)
  const invalidRequests: string[] = []
  let ready = false
  let forbidden = false
  const handler: RelayRequestHandler = request => {
    if (!request.operation.startsWith("session.artifact.")) return "default"
    const reject = () => {
      invalidRequests.push(request.operation)
      return { ok: false, code: "invalid_message", message: "Invalid video fixture request" } as const
    }
    const params = request.input
    const id = params?.artifactID
    if (request.sessionID !== "ses_a" || !params || typeof id !== "string" || ![prefix + "status", original.artifactID, poster.artifactID].includes(id)) return reject()
    if (forbidden) return { ok: false, code: "forbidden", message: "private-revocation" }
    if (!ready && id !== prefix + "status") return reject()
    const asset = id === original.artifactID ? { role: "original", kind: "video", displayName: "Generated video.mp4", mime: original.mime, data: bytes }
      : id === poster.artifactID ? { role: "poster", kind: "image", displayName: "Video poster.jpg", mime: poster.mime, data: jpg }
      : { role: "status", kind: "json", displayName: "Video status.json", mime: "application/json", data: ready ? complete : active }
    const revision = `${jobID}:${asset.role}:${ready ? terminal.revision : video.revision}`
    const data = asset.data
    if (request.operation === "session.artifact.resolve" && Object.keys(params).length === 1) return { ok: true, value: {
      artifactID: id, ownerSessionID: "ses_a", resolvedPath: id, displayName: asset.displayName, kind: asset.kind, size: data.length,
      mime: asset.mime, status: "ready", modifiedMs: 7, revision, actions: asset.role === "status" ? ["preview"] : ["preview", "download"],
    } }
    const offset = params.offset, length = params.length
    if (request.operation !== "session.artifact.read" || params.expectedRevision !== revision || params.path !== id || params.resource !== undefined ||
      typeof offset !== "number" || typeof length !== "number" || length <= 0 || length > 524288 || offset < 0 || offset + length > data.length) return reject()
    return { ok: true, value: { size: data.length, data: data.slice(offset, offset + length), revision, mime: asset.mime } }
  }
  return { jobID, prefix, bytes, handler, messages, invalid, invalidRequests, finish: () => { ready = true }, revoke: () => { forbidden = true } }
}
