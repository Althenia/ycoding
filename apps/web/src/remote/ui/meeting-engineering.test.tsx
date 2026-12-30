import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { transportFixture } from "../../../test/wire-peer"
import { createMeetingWorkspace, textOf } from "../meeting"
import { MeetingSurface } from "./meeting-surfaces"

const scope = { deviceID: "host", generation: 3 }
const workspace = "wsp_demo"
const denial = (request: Promise<unknown>) => request.then(() => { throw new Error("Expected a refused meeting request") }, (cause: unknown) => {
  expect(cause).toBeInstanceOf(Error)
  return cause instanceof Error ? cause.message : ""
})
const meeting = { meeting_id: "demo", title: "Contract review", status: "stopped", created_at: "2026-01-01T00:00:00Z", updated_at: "2026-01-01T00:05:00Z" }
const page = {
  cards: [{ meeting, source: "YMinutes", coverage: "Partial · 1 gap", revision: "v1", unresolved: 1 }],
  moments: [{ segment: { id: "s", text: "ไม่บังคับ data_date", start_ms: 1200, end_ms: 1560 }, revision: 2, raw_text: "data_date required", sequence: 2, finalised: true }],
  conclusions: [{ finding: { id: "f", text: "Check optional fields", status: "unconfirmed", segment_ids: ["s"] }, kind: "impact", revision: "f2", acceptance: "Test missing field", citations: [{ id: "src", path: "api.json", first_line: 4, last_line: 4, revision: "rev-10", excerpt: "optional" }] }],
}

const clip = { action: "clip", meeting_id: "demo", session_id: "ses_demo", segment_id: "s", revision: "2" } as const
const wave = (size = 64) => {
  const data = new Uint8Array(size).fill(128)
  const header = new DataView(data.buffer)
  data.set(new TextEncoder().encode("RIFF    WAVEfmt "))
  data.set(new TextEncoder().encode("data"), 36)
  for (const [offset, field] of [[4, size - 8], [16, 16], [20, 65537], [24, 8000], [28, 8000], [32, 524289], [40, size - 44]] as const) header.setUint32(offset, field, true)
  return data
}
const sample = (data = wave()) => ({ segment_id: "s", revision: 2, mime: "audio/wav", size_bytes: data.length, data, sha256: new Bun.CryptoHasher("sha256").update(data).digest("hex") })
const available = { meeting_id: "demo", state: "available", artifact: "yminutes://fixture/demo/clips/a.wav" }

for (const mode of ["tracks", "legacy"] as const) test(`explicit Meeting preview sends a scoped moment revision over v5 ${mode} and verifies a 16 MiB typed bulk`, async () => {
  const preview = sample(wave(16 * 1024 * 1024))
  const requests: unknown[] = []
  const fixture = transportFixture({ mode, handler(request, dispatch, peer) {
    requests.push({ operation: request.operation, workspace: request.workspaceID, session: request.sessionID, input: request.input })
    peer.result(dispatch, { ...available, preview })
  } })
  const desk = createMeetingWorkspace({ request: (_, operation, request) => fixture.transport.request(operation, request), hasMatchingContract: () => true }, () => scope)
  try {
    const result = await desk.revise(scope, workspace, clip, new AbortController().signal)
    expect(requests).toEqual([{ operation: "meeting.revise", workspace, session: undefined, input: { ...clip, preview: true, paths: [], request_id: expect.any(String) } }])
    expect(result.preview?.data.byteLength).toBe(16 * 1024 * 1024)
    expect(textOf(result.preview?.sha256)).toBe(preview.sha256)
    expect(fixture.sockets[0]?.failures).toEqual([])
    expect(fixture.transport.status().kind).toBe("open")
  } finally { fixture.transport.close() }
}, 30000)

test("Meeting preview rejects changed identity, type, bytes, size or digest and preserves further reads", async () => {
  const preview = sample()
  const bad = [
    { ...available, meeting_id: "other", preview }, { ...available, state: "failed", preview },
    { ...available, session_id: "ses_other", preview }, { ...available, issue: "Removed", preview },
    ...[{ segment_id: "t" }, { revision: 1 }, { mime: "image/png" }, { mime: "text/html" },
      { sha256: "0".repeat(64) }, { sha256: preview.sha256.toUpperCase() }, { size_bytes: 63 },
      { size_bytes: 0, data: new Uint8Array() }, sample(wave(16 * 1024 * 1024 + 1)),
      sample(new Uint8Array(64)), { data: wave().fill(0, 62) }, { ...sample(new Uint8Array(64)), mime: "audio/x-wav" },
      { ...sample(new Uint8Array(64)), mime: "audio/wave" }, { ...sample(new Uint8Array(64)), mime: "audio/vnd.wave" },
      { mime: "audio/wave; codecs=1" }, { mime: "audio/x-wav; codecs=1" },
    ].map(change => ({ ...available, preview: { ...preview, ...change } })),
  ]
  let calls = 0
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async (_, operation) => {
    if (operation === "meeting.review") return { status: "ok", value: page }
    return { status: "ok", value: bad[calls++] ?? { ...available, preview } }
  } }, () => scope)
  for (const _ of bad) expect(await denial(desk.revise(scope, workspace, clip, new AbortController().signal))).toMatch(/preview|media|verified/i)
  expect((await desk.revise(scope, workspace, clip, new AbortController().signal)).preview?.data).toEqual(preview.data)
  expect(calls).toBe(bad.length + 1)
  expect((await desk.review(scope, workspace, { meeting_id: "demo" })).moments).toHaveLength(1)
})

test("macOS YMinutes audio/x-wav previews retain the verified MIME and raw RIFF/WAVE bytes", async () => {
  const result = { ...available, preview: { ...sample(), mime: "audio/x-wav" } }
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async () => ({ status: "ok", value: result }) }, () => scope)
  const opened = await desk.revise(scope, workspace, clip, new AbortController().signal)
  expect(textOf(opened.preview?.mime)).toBe("audio/x-wav")
  expect(opened.preview?.data).toEqual(result.preview.data)
  expect(opened.preview?.sizeBytes).toBe(64)
})

for (const mime of ["audio/wave", "audio/vnd.wave"]) test(`Meeting preview accepts verified RIFF/WAVE bytes with the host's exact ${mime} descriptor`, async () => {
  const result = { ...available, preview: { ...sample(), mime } }
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async () => ({ status: "ok", value: result }) }, () => scope)
  const opened = await desk.revise(scope, workspace, clip, new AbortController().signal)
  expect(textOf(opened.preview?.mime)).toBe(mime)
  expect(opened.preview?.data).toEqual(result.preview.data)
})

test("Meeting preview refuses truncated or oversized PNG dimensions before opening even with an exact digest", async () => {
  const frame = { ...clip, action: "frame" } as const
  const png = Uint8Array.fromBase64("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=")
  const picture = (width: number, height: number) => {
    const data = png.slice()
    const header = new DataView(data.buffer)
    header.setUint32(16, width)
    header.setUint32(20, height)
    return data
  }
  const invalid = [png.slice(0, 8), png.slice(0, 32), png.slice().fill(0, 12, 16), picture(0, 800), picture(800, 0), picture(8193, 2), picture(2, 8193), picture(4097, 4096)]
  let calls = 0
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async () => ({ status: "ok", value: {
    meeting_id: "demo", state: "available", preview: { ...sample(invalid[calls++] ?? png), mime: "image/png" },
  } }) }, () => scope)
  for (const _ of invalid) expect(await denial(desk.revise(scope, workspace, frame, new AbortController().signal))).toContain("verified")
  expect((await desk.revise(scope, workspace, frame, new AbortController().signal)).preview?.data).toEqual(png)
  expect(calls).toBe(invalid.length + 1)
})

test("Meeting preview requires a current signal and canonical revision", async () => {
  let calls = 0
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async () => {
    calls++
    return { status: "ok", value: available }
  } }, () => scope)
  for (const revision of [undefined, "", "0", "-1", "1.0", "01", "9007199254740992"]) {
    await denial(desk.revise(scope, workspace, { ...clip, revision }, new AbortController().signal))
  }
  await denial(desk.revise(scope, workspace, clip, AbortSignal.abort()))
  await denial(desk.revise(scope, workspace, clip))
  expect(calls).toBe(0)
})

test("no caller can start passive capture remotely even with a Session and revision", async () => {
  const sent: string[] = []
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async (_, operation) => {
    sent.push(operation)
    return { status: "ok", value: available }
  } }, () => scope)
  const invalid = { ...clip, action: "passive-start", finding_id: "f" }
  expect(await denial(Reflect.apply(desk.revise, desk, [scope, workspace, invalid]))).toContain("Start passive capture on the runtime computer in Desktop or the terminal.")
  expect(sent).toEqual([])
})

test("refusing a media read revokes the current reader, not just the player", async () => {
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async (_, operation) => operation === "meeting.review"
    ? { status: "ok", value: page }
    : { status: "failed", error: { code: "forbidden", message: "Access revoked" } } }, () => scope)
  await desk.review(scope, workspace, { meeting_id: "demo" })
  desk.reader(scope, workspace, "demo").question = "private draft"
  await denial(desk.revise(scope, workspace, clip, new AbortController().signal))
  expect(desk.revoked()).toContain("Access revoked")
  expect(desk.reader(scope, workspace, "demo").question).toBe("")
})

test("a cancelled or obsolete preview drops its late result, never holds a mutation or invalidates the new reader", async () => {
  for (const end of ["cancel", "switch", "generation", "clear", "missing"]) {
    let current = scope
    let project = workspace
    const wait = Promise.withResolvers<void>()
    const signal = new AbortController()
    const seen: (AbortSignal | undefined)[] = []
    const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async (_, operation, request) => {
      if (operation === "meeting.review") return { status: "ok", value: page }
      seen.push(request?.signal)
      if (seen.length === 1) {
        await wait.promise
        if (end === "cancel" || end === "missing") return { status: "failed", error: { code: end === "cancel" ? "forbidden" : "not_found", message: "Frame missing" } }
      }
      return { status: "ok", value: { ...available, preview: sample() } }
    } }, () => current, () => project)
    await desk.review(scope, workspace, { meeting_id: "demo" })
    const pending = desk.revise(scope, workspace, clip, signal.signal)
    if (end === "cancel") signal.abort()
    if (end === "switch") project = "another"
    if (end === "generation") current = { ...scope, generation: 4 }
    if (end === "clear") desk.clear()
    wait.resolve()
    await denial(pending)
    expect(seen).toEqual([signal.signal])
    expect(desk.revoked()).toBe("")
    project = workspace
    expect((await desk.revise(current, workspace, clip, new AbortController().signal)).preview?.sizeBytes).toBe(64)
  }
})

test("project history, evidence and the reviewed draft stay on the selected workspace", async () => {
  const seen: string[] = []
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async (_, operation, request) => {
    expect(request?.workspaceID).toBe(workspace)
    expect(request?.input).not.toHaveProperty("location")
    seen.push(operation)
    if (operation === "meeting.review") return { status: "ok", value: page }
    if (operation === "meeting.revise") {
      expect(request?.input).toMatchObject({ action: "draft", meeting_id: "demo", finding_id: "f", revision: "f2" })
      expect(request?.input?.request_id).toBeString()
      return { status: "ok", value: { meeting_id: "demo", state: "draft", session_id: "ses_draft" } }
    }
    throw new Error(operation)
  } }, () => scope)
  const rows = await desk.listRecent(scope, workspace)
  expect(rows[0]).toMatchObject({ id: "demo", source: "YMinutes", unresolved: 1, coverage: "Partial · 1 gap" })
  const result = await desk.review(scope, workspace, { meeting_id: "demo", finding_id: "f" })
  expect(textOf(result.moments[0]?.rawText)).toBe("data_date required")
  expect(textOf(result.conclusions[0]?.citations[0]?.revision)).toBe("rev-10")
  expect(seen).toEqual(["meeting.review", "meeting.review"])
  const link = await desk.revise(scope, workspace, { action: "draft", meeting_id: "demo", finding_id: "f", revision: "f2" })
  expect(textOf(link.sessionId)).toBe("ses_draft")
  expect(seen).toEqual(["meeting.review", "meeting.review", "meeting.revise"])
  const html = renderToString(() => <MeetingSurface meeting={desk} connected generation={3} deviceID="host" workspaceID={workspace} sessionID="ses_owner" initialScreen="home" />)
  expect(html).toContain("Import recording")
})

test("mismatched runtime never receives an engineering mutation", async () => {
  const desk = createMeetingWorkspace({ hasMatchingContract: () => false, request: async () => { throw new Error("Unexpected wire request") } }, () => scope)
  expect(await denial(desk.revise(scope, workspace, { action: "delete", meeting_id: "demo", revision: "v1", confirmed: true }))).toContain("Update")
})

test("an unknown engineering action is held through reconnect until a fresh read, never replayed or retargeted", async () => {
  const ids: unknown[] = []
  let generation = 3
  const input = { action: "draft", meeting_id: "demo", finding_id: "f", revision: "f2" } as const
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async (_, operation, request) => {
    if (operation === "meeting.review") return { status: "ok", value: page }
    ids.push(request?.input?.request_id)
    if (ids.length === 1) return { status: "unknown", error: { code: "outcome_unknown", message: "Lost reply" } }
    return { status: "ok", value: { meeting_id: "demo", state: "draft", session_id: "ses_work" } }
  } }, () => ({ ...scope, generation }))
  expect(await denial(desk.revise(scope, workspace, input))).toContain("Lost reply")
  generation++
  const reconnected = { ...scope, generation }
  expect(await denial(desk.revise(reconnected, workspace, input))).toMatch(/refresh/i)
  await desk.listRecent(reconnected, workspace)
  expect(await denial(desk.revise(reconnected, workspace, input))).toMatch(/refresh/i)
  await desk.review(reconnected, workspace, { meeting_id: "demo" })
  expect(ids).toHaveLength(1)
  await desk.revise(reconnected, workspace, input)
  expect(ids).toEqual([expect.any(String), ids[0]])
})

test("a double submission does not dispatch a second change, even when the first times out", async () => {
  const reply = Promise.withResolvers<void>()
  const input = { action: "analyze", meeting_id: "demo", revision: "v1", text: "Check the field" } as const
  let requests = 0
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async () => {
    requests++
    if (requests === 1) await reply.promise
    return { status: "failed", error: { code: "timeout", message: "No result yet" } }
  } }, () => scope)
  const first = desk.revise(scope, workspace, input)
  expect(await denial(desk.revise(scope, workspace, input))).toMatch(/pending|progress/i)
  reply.resolve()
  expect(await denial(first)).toMatch(/unknown|unconfirmed/i)
  expect(await denial(desk.revise(scope, workspace, input))).toMatch(/refresh/i)
  expect(requests).toBe(1)
})

test("a detail read may not substitute extra or provisional evidence, or a different finding", async () => {
  const row = page.moments[0]!
  const extra = { ...row, segment: { ...row.segment, id: "other" } }
  for (const value of [
    { ...page, moments: [row, extra] }, { ...page, moments: [row, row] },
    { ...page, moments: [{ ...row, finalised: false }] }, { ...page, moments: [] }, { ...page, conclusions: [] },
  ]) {
    const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async () => ({ status: "ok", value }) }, () => scope)
    expect(await denial(desk.review(scope, workspace, { meeting_id: "demo", finding_id: "f" }))).toMatch(/finding|evidence/i)
  }
})

test("a just-ended room without a stored review is not reported as a different meeting", async () => {
  for (const [cards, message] of [[[], "No saved evidence"], [[{ ...page.cards[0], meeting: { ...meeting, meeting_id: "other" } }], "another meeting"]] as const) {
    const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async () => ({ status: "ok", value: { ...page, cards } }) }, () => scope)
    expect(await denial(desk.review(scope, workspace, { meeting_id: "demo" }))).toContain(message)
  }
})

test("a removed meeting drops the current recap, history, bookmarks and late reads but not another workspace", async () => {
  const delay = Promise.withResolvers<void>()
  let late = false
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async (_, operation) => {
    if (operation === "meeting.revise") return { status: "ok", value: { meeting_id: "demo", state: "delete" } }
    if (late) await delay.promise
    if (operation === "meeting.intelligence") return { status: "ok", value: { meeting_id: "demo", segments: [], findings: [], proposals: [] } }
    return { status: "ok", value: page }
  } }, () => scope)
  const rows = await desk.listRecent(scope, workspace)
  expect(await desk.openRecent(scope, workspace, rows[0]!)).toBe(true)
  late = true
  const list = desk.listRecent(scope, workspace)
  const opening = desk.openRecent(scope, workspace, rows[0]!)
  await desk.revise(scope, workspace, { action: "delete", confirmed: true, meeting_id: "demo", revision: "v1" })
  delay.resolve()
  await list
  expect(await opening).toBe(false)
  expect(desk.reopened()).toBeUndefined()
  expect(desk.recent()).toEqual([])
})

test("rename retains coverage, source and unresolved work and does not send invalid titles", async () => {
  let sent = 0
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async (_, operation, request) => {
    if (operation === "meeting.review") return { status: "ok", value: page }
    sent++
    return { status: "ok", value: { ...meeting, title: request?.input?.title } }
  } }, () => scope)
  await desk.listRecent(scope, workspace)
  await desk.rename(scope, workspace, "demo", "Release contract")
  expect(desk.recent()[0]).toMatchObject({ title: "Release contract", source: "YMinutes", unresolved: 1, coverage: "Partial · 1 gap" })
  await desk.rename(scope, workspace, "demo", "a".repeat(121))
  await desk.rename(scope, workspace, "demo", "invalid\nname")
  expect(sent).toBe(1)
})

test("invalid project inputs and missing authority are rejected before a private operation", async () => {
  let sent = 0
  const desk = createMeetingWorkspace({ hasMatchingContract: () => true, request: async () => {
    sent++
    return { status: "ok", value: { meeting_id: "demo", state: "imported" } }
  } }, () => scope)
  for (const input of [
    { action: "import", path: "file.mp4", session_id: "ses_demo" },
    { action: "import", path: "../file.mp4", provider: "openai", session_id: "ses_demo" },
    { action: "import", package: "yminutes://wrong", session_id: "ses_demo" },
    { action: "import", package: "yminutes://scope/demo/package", provider: "google", session_id: "ses_demo" },
    { action: "passive-stop", meeting_id: "demo" }, { action: "delete", meeting_id: "demo", revision: "v1" },
    { action: "analyze", meeting_id: "demo", revision: "v1", paths: ["api.ts"] },
    { action: "analyze", meeting_id: "demo", revision: "v1", session_id: "ses_demo", paths: ["api.ts#L1-L201"] },
    { action: "analyze", meeting_id: "demo", revision: "v1", session_id: "ses_demo", paths: Array.from({ length: 13 }, (_, i) => `${i}.ts`) },
  ] as const) expect(await denial(desk.revise(scope, workspace, input))).not.toBe("")
  expect(sent).toBe(0)
})
