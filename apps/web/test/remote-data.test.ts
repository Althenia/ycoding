import { describe, expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { loadWorkspaces } from "./remote-queries"
import { createRemoteStoreClock } from "./remote-store-clock"
import { startRelayDouble, waitFor, type RelayHandlerResult } from "./relay-double"

async function setup(handler?: (request: { operation: string; input?: Readonly<Record<string, unknown>>; sessionID?: string }) => RelayHandlerResult, requestTimeoutMs = 30_000, pingIntervalMs?: number, storeClock?: ReturnType<typeof createRemoteStoreClock>) {
  const relay = await startRelayDouble({ handler })
  let nextMessage = 0
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers, fence) => createRemoteTransport({ ...fence, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10, maxDelayMs: 20, requestTimeoutMs, pingIntervalMs }),
    now: () => 1_000,
    ...(storeClock === undefined ? {} : { schedule: storeClock.schedule, monotonicNow: storeClock.now }),
    createMessageID: () => `msg_local_${++nextMessage}`,
    createSessionID: () => "ses_created",
  })
  return { store, relay, stop: async () => { store.dispose(); await relay.stop() } }
}

describe("remote data", () => {
  test("a failure-only root is failed rather than waiting, still raises one Needs your attention notice, and a pending request restores its dot", async () => {
    const test = await setup()
    const rows = () => test.store.state().sessions.map((row) => [row.id, row.attention, row.failed])
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined && test.store.state().sessions.length === 2 && test.store.state().noticeSync.status === "ready")
      test.relay.pushStatus([], ["ses_a", "ses_b"], undefined, ["ses_a"])
      test.relay.pushNotices({ type: "notice.added", total: 2, notices: [
        { id: "ntc_1", category: "approval-requested", sessionID: "ses_a", createdAt: 1 },
        { id: "ntc_2", category: "approval-requested", sessionID: "ses_b", createdAt: 2 },
      ] })
      await waitFor(() => test.store.state().sessionStatus?.failed.has("ses_a") === true && test.store.state().notifications.length === 2)
      expect(rows()).toEqual([["ses_b", true, false], ["ses_a", false, true]])
      expect(test.store.state().notifications).toHaveLength(2)
      expect(test.store.state().notifications.map((notice) => [notice.category, notice.sessionID])).toEqual(expect.arrayContaining([["approval-requested", "ses_a"], ["approval-requested", "ses_b"]]))
      test.relay.pushStatus([], ["ses_a", "ses_b"])
      await waitFor(() => test.store.state().sessionStatus?.failed.size === 0)
      expect(rows()).toEqual([["ses_a", true, false], ["ses_b", true, false]])
      expect(test.store.state().notifications).toHaveLength(2)
    } finally { await test.stop() }
  })
  test("the initial session.status read carries the failed subset into the Session rows", async () => {
    const test = await setup((request) => request.operation === "session.status"
      ? { ok: true, value: { running: [], attention: ["ses_a"], failed: ["ses_a"] } } : "default")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus?.failed.has("ses_a") === true && test.store.state().sessions.length === 2)
      expect(test.store.state().sessions.map((row) => [row.id, row.attention, row.failed])).toEqual([["ses_a", false, true], ["ses_b", false, false]])
    } finally { await test.stop() }
  })
  test("loads running roots across workspaces with names before recent rows", async () => {
    const row = (id: string, projectID: string, directory: string, parentID?: string) => ({ id, title: `Session ${id}`,
      projectID, location: { directory }, ...(parentID ? { parentID } : {}), time: { created: 1, updated: 2 } })
    const test = await setup((request) => {
      if (request.operation === "session.status") return { ok: true, value: { running: ["ses_r1", "ses_r2", "ses_r3"], attention: [] } }
      if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) return { ok: true, value: { data: [
        { id: "wsp_a", projectID: "prj_a", directory: "/work/a", name: "Alpha" },
        { id: "wsp_b", projectID: "prj_b", directory: "/work/b", name: "Beta" },
        { id: "wsp_c", projectID: "prj_c", directory: "/work/c", name: "Gamma" },
      ] } }
      if (request.operation === "session.list" && request.input?.status === "running") return { ok: true, value: {
        data: [row("ses_r1", "prj_a", "/work/a"), row("ses_r2", "prj_b", "/work/b"), row("ses_r3", "prj_c", "/work/c")], cursor: {},
      } }
      if (request.operation === "session.list" && request.input?.status === "idle") return { ok: true, value: { data: [] } }
      return "default"
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().carouselSessions?.length === 3)
      expect(test.store.state().carouselSessions?.map((session) => [session.id, session.workspaceName])).toEqual([
        ["ses_r1", "Alpha"], ["ses_r2", "Beta"], ["ses_r3", "Gamma"],
      ])
      const reads = test.relay.requests.filter((request) => request.operation === "session.list" && request.input?.status === "running")
      expect(reads).toHaveLength(1)
      expect(reads[0]?.input).toMatchObject({ order: "active", status: "running", parentID: null, limit: 10 })
      expect(reads[0]?.input).not.toHaveProperty("workspace")
      expect(test.relay.requests.some((request) => request.operation === "session.list" && request.input?.status === "idle" && request.input.workspace === undefined)).toBe(true)
      await test.store.selectSession("ses_r2")
      expect(test.store.state().activeSessionID).toBe("ses_r2")
      expect(test.relay.requests.some((request) => request.operation === "event.subscribe" && request.sessionID === "ses_r2")).toBe(true)
    } finally { await test.stop() }
  })
  test("coalesces running-set changes until the shared status refresh boundary", async () => {
    const clock = createRemoteStoreClock()
    const refreshed = Promise.withResolvers<void>()
    let current = ["ses_r1"]
    let runningReads = 0
    const sessions = ["ses_r1", "ses_r2", "ses_r3"].map((id) => ({ id, title: id, projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }))
    const test = await setup((request) => {
      if (request.operation === "session.status") return { ok: true, value: { running: ["ses_r1"], attention: [] } }
      if (request.operation === "session.list" && request.input?.workspace !== undefined) return { ok: true, value: { data: sessions } }
      if (request.operation === "session.list" && request.input?.status === "running") {
        runningReads += 1
        if (runningReads === 2) refreshed.resolve()
        const running = request.input.cursor === undefined ? current : []
        return { ok: true, value: { data: running.map((id) => ({ id, title: id, projectID: "prj_a", location: { directory: "/work/a" }, time: { created: 1, updated: 2 } })) } }
      }
      if (request.operation === "session.list" && request.input?.status === "idle") return { ok: true, value: { data: [] } }
      return "default"
    }, 30_000, undefined, clock)
    try {
      await test.store.load()
      await waitFor(() => test.store.state().carouselSessions?.[0]?.id === "ses_r1")
      await waitFor(() => test.store.state().sessions.length === 3 && test.store.state().sessionListStatus === "ready")
      expect(runningReads).toBe(1)
      current = ["ses_r2"]
      test.relay.pushStatus(["ses_r2"], [])
      current = ["ses_r3"]
      test.relay.pushStatus(["ses_r3"], [])
      await waitFor(() => test.store.state().sessionStatus?.running.has("ses_r3") === true)
      expect(test.store.state().carouselSessions?.map((session) => [session.id, session.running])).toEqual([["ses_r1", false]])
      expect(runningReads).toBe(1)
      await waitFor(() => clock.pendingDelays().some((delay) => delay > 4_900))
      await clock.advanceBy(4_999)
      expect(runningReads).toBe(1)
      expect(test.store.state().carouselSessions?.[0]?.id).toBe("ses_r1")
      await clock.advanceBy(1)
      await waitFor(() => runningReads === 2, 250)
      await refreshed.promise
      await waitFor(() => test.store.state().carouselSessions?.[0]?.id === "ses_r3")
      expect(runningReads).toBe(2)
    } finally { await test.stop() }
  })
  test("uploads a large attachment in bounded acknowledged chunks before prompt admission", async () => {
    const uploads: { index: number; offset: number; last: boolean; data: Uint8Array; uploadID: string }[] = []
    const completed = Promise.withResolvers<void>()
    const test = await setup(async (request) => {
      if (request.operation !== "session.attachment.upload") return "default"
      const fields = request.input
      if (typeof fields?.index !== "number" || typeof fields.offset !== "number" || typeof fields.last !== "boolean" || !(fields.data instanceof Uint8Array) || typeof fields.uploadID !== "string") throw new Error("Invalid upload request")
      const chunk = { index: fields.index, offset: fields.offset, last: fields.last, data: fields.data, uploadID: fields.uploadID }
      uploads.push(chunk)
      if (chunk.last) await completed.promise
      return { ok: true, value: chunk.last ? { uri: `ycoding-upload://${chunk.uploadID}` } : { received: chunk.offset + chunk.data.byteLength } }
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      const data = Buffer.from(Uint8Array.from({ length: 42_001 }, (_, index) => index % 256))
      expect(await test.store.sendPrompt({ text: "Review", delivery: "steer", files: [{ uri: `data:image/png;base64,${data.toString("base64")}`, name: "capture.png" }] })).toBe(true)
      await waitFor(() => uploads.at(-1)?.last === true)
      const uploadID = uploads[0]!.uploadID
      expect(uploads.map(({ index, offset, last, data, uploadID }) => [index, offset, last, data.byteLength, uploadID])).toEqual([
        [0, 0, false, 21_000, uploadID], [1, 21_000, false, 21_000, uploadID], [2, 42_000, true, 1, uploadID],
      ])
      expect(Buffer.concat(uploads.map((chunk) => chunk.data))).toEqual(data)
      expect(test.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
      completed.resolve()
      await waitFor(() => test.store.state().mutations.length === 0)
      expect(test.relay.requests.filter((request) => request.operation === "session.prompt")).toMatchObject([
        { sessionID: "ses_a", input: { text: "Review", delivery: "steer", files: [{ uri: `ycoding-upload://${uploadID}`, name: "capture.png" }] } },
      ])
      expect(test.store.state().upload).toBeUndefined()
    } finally { completed.resolve(); await test.stop() }
  })
  test("uploads a command attachment and forwards only the completed reference", async () => {
    const test = await setup((request) => request.operation === "session.attachment.upload"
      ? { ok: true, value: { uri: `ycoding-upload://${String(request.input?.uploadID)}` } } : "default")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      await test.store.runCommand({ command: "plan", delivery: "queue", files: [{ uri: "data:text/plain;base64,aGVsbG8=", name: "notes.txt" }] })
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.command"))
      const upload = test.relay.requests.find((request) => request.operation === "session.attachment.upload")
      expect(upload?.sessionID).toBe("ses_a")
      expect(test.relay.requests.find((request) => request.operation === "session.command")?.input).toMatchObject({ command: "plan", files: [{ uri: `ycoding-upload://${String(upload?.input?.uploadID)}`, name: "notes.txt" }] })
    } finally { await test.stop() }
  })

  test("a refused upload never admits a prompt and holds it under its message ID with the machine's reason", async () => {
    const test = await setup((request) => request.operation === "session.attachment.upload"
      ? { ok: false, code: "message_too_large", message: "Attachment rejected" } : "default")
    const uploads = () => test.relay.requests.filter((request) => request.operation === "session.attachment.upload")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      expect(await test.store.sendPrompt({ text: "Review", delivery: "steer", files: [{ uri: "data:image/png;base64,AAAA", name: "capture.png" }] })).toBe(true)
      await waitFor(() => test.store.state().mutations.some((entry) => entry.state === "failed"))
      expect(uploads()).toHaveLength(1)
      expect(test.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
      expect(test.store.state().mutations).toMatchObject([{ id: "msg_local_1", kind: "prompt", state: "failed", detail: "Attachment rejected" }])
      expect(test.store.state().mutationToasts ?? []).toEqual([])
    } finally { await test.stop() }
  })
  test("rejects a message exceeding the relay frame before uploading any file", async () => {
    const test = await setup()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      // Long prompt text is staged as an upload, so only inline references can exceed the frame.
      expect(await test.store.sendPrompt({ text: "Review", delivery: "steer", files: [
        { uri: "data:image/png;base64,AAAA", name: "capture.png" },
        { uri: `file:///work/${"a".repeat(32_768)}.ts`, name: "a.ts" },
      ] })).toBe(false)
      expect(test.store.state().uploadError).toContain("32,768")
      expect(test.relay.requests.some((request) => request.operation === "session.attachment.upload" || request.operation === "session.prompt")).toBe(false)
    } finally { await test.stop() }
  })
  test("cancel stops a multi-chunk upload after its acknowledged chunk without admitting a prompt", async () => {
    const test = await setup((request) => {
      if (request.operation !== "session.attachment.upload") return "default"
      return { ok: true, value: { received: 21_000 } }
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      const unsubscribe = test.store.subscribe(() => { if (test.store.state().upload?.percent) test.store.cancelUpload() })
      const sent = await test.store.sendPrompt({ text: "Review", delivery: "steer", files: [{ uri: `data:image/png;base64,${Buffer.alloc(100_000, 42).toString("base64")}` }] })
      expect(sent).toBe(true)
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.attachment.upload") && test.store.state().mutations.length === 0)
      unsubscribe()
      // A user cancel withdraws the send, so no backoff retry uploads it again.
      await Bun.sleep(300)
      expect(test.relay.requests.filter((request) => request.operation === "session.attachment.upload")).toHaveLength(1)
      expect(test.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
      expect(test.store.state().upload).toBeUndefined()
      expect(test.store.state().uploadError).toBeUndefined()
      expect(test.store.state().view?.messages.some((message) => message.id === "msg_local_1")).toBe(false)
    } finally { await test.stop() }
  })
  test("a frame before the initial list remains the status baseline after the later read", async () => {
    let release: (() => void) | undefined
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await setup(async (request) => {
      if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) await gate
      if (request.operation === "session.status") return { ok: true, value: { running: [], attention: [] } }
      return "default" as const
    })
    try {
      await test.store.load()
      await waitFor(() => test.relay.requests.some((request) => request.operation === "workspace.list" && request.input?.sessionsOnly === true))
      test.relay.pushStatus(["ses_b"], ["ses_a"])
      await waitFor(() => test.store.state().sessionStatus?.running.has("ses_b") === true)
      release?.()
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.status"))
      await waitFor(() => test.store.state().sessions.length === 2)
      await Bun.sleep(15)
      expect(test.store.state().sessionStatus?.attention.has("ses_a")).toBe(true)
      expect(test.store.state().notifications).toEqual([])
    } finally { release?.(); await test.stop() }
  })
  test("keeps an uncertain command sending and resends it automatically with its original ID", async () => {
    let commands = 0
    const test = await setup((request) => {
      if (request.operation !== "session.command") return "default"
      commands += 1
      return commands === 1 ? "silent" : { ok: true, value: { data: { id: request.input?.id } } }
    }, 25)
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      expect(await test.store.runCommand({ command: "build", delivery: "steer" })).toBe(true)
      await waitFor(() => commands === 1)
      const mutation = test.store.state().mutations.find((entry) => entry.kind === "command")
      expect(mutation).toMatchObject({ state: "sending", operation: "session.command", input: { command: "build" } })
      if (!mutation) throw new Error("missing uncertain command")
      test.store.setDraft("ses_a", "Newer draft")
      await waitFor(() => commands === 2 && test.store.state().mutations.length === 0)
      expect(test.relay.requests.filter((request) => request.operation === "session.command").map((request) => request.input?.id)).toEqual([mutation.input.id, mutation.input.id])
      const sent = test.relay.requests.filter(request => request.operation === "session.command")
      expect(sent.map(request => request.sessionID)).toEqual(["ses_a", "ses_a"])
      expect(sent[1]?.input).toEqual(sent[0]?.input)
      const checked = test.relay.requests.slice(test.relay.requests.indexOf(sent[0]!) + 1, test.relay.requests.indexOf(sent[1]!))
      expect(checked.filter(request => request.sessionID === "ses_a").map(request => request.operation)).toEqual(expect.arrayContaining(["session.pending.list", "session.snapshot"]))
      expect(test.store.state().view?.messages.filter(message => message.id === mutation.input.id)).toHaveLength(1)
      expect(test.store.state().drafts.ses_a).toBe("Newer draft")
      expect(test.store.state().mutationToasts ?? []).toEqual([])
    } finally { await test.stop() }
  })
  for (const disposition of ["pending", "promoted", "unreadable", "advanced", "moved", "expired twice", "wrong receipt"] as const) {
    test(`command deadline: ${disposition} keeps the original identity without a blind replay`, async () => {
      const issued = { id: "msg_local_1", command: "build", arguments: "--fast", delivery: "queue", files: [{ uri: "file:///work/a.ts" }] }
      let attempts = 0
      const test = await setup(request => {
        if (request.operation === "session.command") {
          attempts += 1
          if (disposition === "wrong receipt") return { ok: true, value: { data: { id: "msg_other", delivery: "queue" } } }
          return "silent"
        }
        if (!attempts || request.sessionID !== "ses_a") return "default"
        if (request.operation === "session.pending.list") {
          if (disposition === "unreadable") return { ok: false, code: "internal_error", message: "Pending list is not readable" }
          if (disposition === "pending") return { ok: true, value: { data: [{
            id: issued.id, sessionID: "ses_a", type: "user", delivery: "queue", admittedSeq: 1, timeCreated: 1, data: { text: "Expanded command" },
          }] } }
        }
        if (request.operation === "session.snapshot" && ["promoted", "advanced", "moved"].includes(disposition)) return { ok: true, value: {
          sourceEpoch: "epoch_1", session: { id: "ses_a", location: { directory: disposition === "moved" ? "/different" : "/work" } },
          messages: disposition === "promoted" ? [{ id: issued.id, type: "user", text: "Expanded command", time: { created: 1 } }] : [],
          watermark: { type: "log.synced", aggregateID: "ses_a", seq: disposition === "moved" ? 0 : 2 },
        } }
        return "default"
      }, 100)
      try {
        await test.store.load()
        await waitFor(() => test.store.state().sessions.length === 2)
        await test.store.selectSession("ses_a")
        expect(await test.store.runCommand({ command: "build", arguments: "--fast", delivery: "queue", files: issued.files })).toBe(true)
        test.store.setDraft("ses_a", "Keep typing")
        await waitFor(() => attempts > 0 && test.store.state().mutations.every(entry => entry.state !== "sending"))
        const delivered = disposition === "pending" || disposition === "promoted"
        expect(test.store.state().mutations).toEqual(delivered ? [] : [expect.objectContaining({
          id: issued.id, kind: "command", sessionID: "ses_a", state: "unknown", phase: "admitting", input: issued,
        })])
        const requests = test.relay.requests.filter(request => request.operation === "session.command")
        expect(requests).toHaveLength(disposition === "expired twice" ? 2 : 1)
        for (const request of requests) {
          expect(request.sessionID).toBe("ses_a")
          expect(request.input).toEqual(issued)
        }
        const reads = test.relay.requests.slice(test.relay.requests.indexOf(requests[0]!) + 1)
        if (disposition !== "wrong receipt") expect(reads.some(request => request.operation === "session.pending.list" && request.sessionID === "ses_a")).toBe(true)
        expect(reads.some(request => request.operation === "session.prompt" || request.operation === "session.shell")).toBe(false)
        expect(test.store.state().view?.messages.filter(message => message.id === issued.id)).toMatchObject([{
          kind: "user", text: delivered ? "Expanded command" : "/build --fast", state: disposition === "promoted" ? "promoted" : "pending",
        }])
        expect(test.store.state().drafts.ses_a).toBe("Keep typing")
        expect(test.store.state().mutationToasts).toEqual([])
      } finally { await test.stop() }
    })
  }

  test("a frame arriving before the status read cannot be overwritten by that read", async () => {
    let release: (() => void) | undefined
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await setup(async (request) => {
      if (request.operation !== "session.status") return "default"
      await gate
      return { ok: true, value: { running: [], attention: [] } }
    })
    try {
      await test.store.load()
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.status"))
      test.relay.pushStatus(["ses_b"], ["ses_a"])
      await waitFor(() => test.store.state().sessionStatus?.running.has("ses_b") === true)
      release?.()
      await Bun.sleep(15)
      expect(test.store.state().sessionStatus?.attention.has("ses_a")).toBe(true)
      test.relay.pushStatus([], ["ses_a"])
      await waitFor(() => test.store.state().sessionStatus?.running.size === 0)
      expect(test.store.state().sessionStatus?.attention.has("ses_a")).toBe(true)
    } finally { release?.(); await test.stop() }
  })
  test("follows durable active-session agent and model changes in the selected list row", async () => {
    const test = await setup()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      test.relay.pushEvent("ses_a", { type: "session.agent.selected", data: { sessionID: "ses_a", agent: "reviewer" },
        durable: { aggregateID: "ses_a", seq: 1, version: 1 } })
      test.relay.pushEvent("ses_a", { type: "session.model.selected", data: { sessionID: "ses_a", model: { providerID: "openai", id: "gpt-6" } },
        durable: { aggregateID: "ses_a", seq: 2, version: 1 } })
      await waitFor(() => test.store.state().selectedSessionInfo?.model?.id === "gpt-6")
      expect(test.store.state().selectedSessionInfo).toMatchObject({ agent: "reviewer", model: { providerID: "openai", id: "gpt-6" } })
    } finally { await test.stop() }
  })
  test("coalesces missing attention roots into one first-page reload during a status burst", async () => {
    const test = await setup()
    const workspaceReads = () => test.relay.requests.filter((request) => request.operation === "session.list" && request.input?.workspace !== undefined)
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2 && test.store.state().carouselStatus === "ready")
      const before = workspaceReads().length
      test.relay.pushStatus([], ["ses_missing"])
      test.relay.pushStatus(["ses_missing"], ["ses_missing"])
      test.relay.pushStatus(["ses_missing"], [])
      await waitFor(() => workspaceReads().length > before && test.store.state().sessionStatus?.running.has("ses_missing") === true && test.store.state().sessionStatus?.attention.size === 0)
      expect(workspaceReads()).toHaveLength(before + 1)
    } finally { await test.stop() }
  })

  test("runs one trailing missing-root reload at its cooldown boundary", async () => {
    const clock = createRemoteStoreClock()
    let release: (() => void) | undefined
    const gate = new Promise<void>((resolve) => { release = resolve })
    const thirdList = Promise.withResolvers<void>()
    let lists = 0
    const test = await setup(async (request) => {
      if (request.operation === "session.list" && request.input?.workspace !== undefined) {
        lists += 1
        if (lists === 2) await gate
        if (lists === 3) {
          thirdList.resolve()
          return { ok: true, value: { data: [{ id: "ses_missing", title: "Missing root", projectID: "prj_default", location: { directory: "/work" }, time: { created: 1, updated: 2 } }] } }
        }
      }
      return "default" as const
    }, 30_000, undefined, clock)
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      test.relay.pushStatus([], ["ses_missing"])
      await waitFor(() => lists === 2)
      test.relay.pushStatus(["ses_missing"], ["ses_missing"])
      expect(lists).toBe(2)
      test.relay.pushStatus(["ses_missing"], [])
      release?.()
      await waitFor(() => clock.pendingDelays().some((delay) => delay >= 4_900))
      await clock.advanceBy(4_999)
      expect(lists).toBe(2)
      await clock.advanceBy(1)
      await thirdList.promise
      await waitFor(() => test.store.state().sessions.some((session) => session.id === "ses_missing"))
      expect(lists).toBe(3)
    } finally { release?.(); await test.stop() }
  })

  test("serializes file searches per target and drops superseded results", async () => {
    let release: (() => void) | undefined
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await setup(async (request) => {
      if (request.operation !== "fs.find") return "default"
      if (request.input?.query === "first") await gate
      return { ok: true, value: { files: [{ path: String(request.input?.query), uri: "file:///work/a.ts", kind: "file" }] } }
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      const target = { sessionID: "ses_a" }
      const first = test.store.findFiles(target, "first")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "fs.find"))
      const second = test.store.findFiles(target, "second")
      const third = test.store.findFiles(target, "third")
      expect(test.relay.requests.filter((request) => request.operation === "fs.find")).toHaveLength(1)
      release?.()
      expect((await first).status).toBe("failed")
      expect((await second).status).toBe("failed")
      expect(await third).toMatchObject({ status: "ok", files: [{ path: "third" }] })
      expect(test.relay.requests.filter((request) => request.operation === "fs.find").map((request) => request.input?.query)).toEqual(["first", "third"])
    } finally { release?.(); await test.stop() }
  })

  test("a device switch drops pending catalog and file results from the former connection", async () => {
    let release: (() => void) | undefined
    const gate = new Promise<void>((resolve) => { release = resolve })
    const test = await setup(async (request) => {
      if (request.operation === "catalog.get" || request.operation === "fs.find") await gate
      return request.operation === "catalog.get"
        ? { ok: true, value: { agents: [], models: [], commands: [], skills: [], references: [], resources: [] } }
        : request.operation === "fs.find" ? { ok: true, value: { files: [] } } : "default"
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      const catalog = test.store.loadCatalog({ sessionID: "ses_a" })
      const files = test.store.findFiles({ sessionID: "ses_a" }, "a")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "fs.find"))
      test.store.connect("dev_other")
      release?.()
      await catalog
      expect((await files).status).toBe("failed")
      expect(test.store.state().catalogs).toEqual({})
    } finally { release?.(); await test.stop() }
  })
  test("creates with selected defaults, then opens and submits the first prompt exactly once", async () => {
    const test = await setup((request) => {
      if (request.operation === "workspace.list" && request.input?.sessionsOnly !== true)
        return { ok: true, value: { data: [{ id: "wsp_project", projectID: "prj_a", directory: "/work/a", name: "Project A" }] } }
      if (request.operation === "session.create") return { ok: true, value: { data: {
        id: request.input?.id, projectID: "prj_a", location: { directory: "/work/a" }, agent: "reviewer",
        model: { providerID: "openai", id: "gpt-6" }, time: { created: 1, updated: 1 },
      } } }
      return "default"
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await loadWorkspaces(test.store)
      const id = await test.store.createSession({ workspaceID: "wsp_project", agent: "reviewer", model: { providerID: "openai", id: "gpt-6" },
        prompt: { text: "Start", files: [{ uri: "file:///work/a.ts" }], skills: ["audit"] } })
      expect(id).toBe("ses_created")
      expect(test.store.state().activeSessionID).toBe(id)
      expect(test.relay.requests.find((request) => request.operation === "session.create")).toMatchObject({
        workspaceID: "wsp_project", input: { id, agent: "reviewer", model: { providerID: "openai", id: "gpt-6" } },
      })
      await waitFor(() => test.store.state().mutations.length === 0)
      expect(test.relay.requests.filter((request) => request.operation === "session.prompt")).toMatchObject([
        { sessionID: id, input: { text: "Start", files: [{ uri: "file:///work/a.ts" }], metadata: { skills: [{ id: "audit" }] } } },
      ])
      expect(test.relay.requests.filter((request) => request.operation === "session.skill")).toHaveLength(0)
    } finally { await test.stop() }
  })
  test("switches only changed selections and admits selected skills in one prompt with attachments", async () => {
    const test = await setup((request) => request.operation === "session.snapshot" ? { ok: true, value: {
      sourceEpoch: "epoch_1", session: { agent: "god", model: { providerID: "openai", id: "gpt-5" } }, messages: [],
      watermark: { type: "log.synced", aggregateID: request.sessionID, seq: 0 },
    } } : "default")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      await test.store.sendPrompt({ text: "Review", delivery: "steer", agent: "reviewer", model: { providerID: "openai", id: "gpt-6" },
        files: [{ uri: "file:///work/a.ts", name: "a.ts" }], agents: [{ name: "helper" }], skills: ["audit", "test"] })
      await waitFor(() => test.store.state().mutations.length === 0)
      expect(test.relay.requests.filter((request) => ["session.switchAgent", "session.switchModel", "session.skill", "session.prompt"].includes(request.operation))
        .map((request) => [request.operation, request.input])).toMatchObject([
        ["session.switchAgent", { agent: "reviewer" }], ["session.switchModel", { model: { providerID: "openai", id: "gpt-6" } }],
        ["session.prompt", { text: "Review", delivery: "steer", metadata: { skills: [{ id: "audit" }, { id: "test" }] }, files: [{ uri: "file:///work/a.ts", name: "a.ts" }], agents: [{ name: "helper" }] }],
      ])
      const prompts = test.relay.requests.filter((request) => request.operation === "session.prompt")
      expect(prompts).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("activates a slash skill without admitting a user prompt", async () => {
    const test = await setup()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      expect(await test.store.activateSkill("audit")).toBe(true)
      await waitFor(() => test.store.state().mutations.length === 0)
      expect(test.relay.requests.filter((request) => request.operation === "session.skill").map((request) => request.input)).toMatchObject([{ skill: "audit" }])
      expect(test.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(0)
    } finally { await test.stop() }
  })

  test("a failed skill activation keeps retrying while a failed goal setup reports failure, without admitting a prompt", async () => {
    const test = await setup((request) => request.operation === "session.skill" || (request.operation === "session.autonomy.set" && typeof request.input?.goal === "string")
      ? { ok: false, code: "invalid_message", message: "Unavailable" } : "default")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      expect(await test.store.activateSkill("audit")).toBe(true)
      await waitFor(() => test.relay.requests.filter((request) => request.operation === "session.skill").length >= 2)
      expect(test.store.state().mutations).toMatchObject([{ kind: "skill", state: "sending" }])
      expect(await test.store.setGoal("Finish safely")).toBe(true)
      await waitFor(() => test.store.state().mutations.some((item) => item.kind === "goal" && item.state === "failed"))
      expect(test.store.state().mutationToasts).toMatchObject([{ label: "Set goal", state: "failed", detail: "Unavailable" }])
      expect(test.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(0)
    } finally { await test.stop() }
  })

  test("stops submission after a selection failure and runs a command with its own durable ID", async () => {
    const test = await setup((request) => request.operation === "session.switchModel"
      ? { ok: false, code: "invalid_message", message: "Unavailable" } : "default")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      await test.store.sendPrompt({ text: "Do not send", delivery: "steer", model: { providerID: "openai", id: "unavailable" } })
      await waitFor(() => test.store.state().mutations.some((item) => item.kind === "prompt" && item.phase === "preparing" && item.state === "failed"))
      expect(test.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
      expect(test.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(0)
      expect(test.store.state().mutations.some((item) => item.kind === "prompt" && item.phase === "preparing" && item.state === "failed" && item.detail === "Model switch refused. Unavailable")).toBe(true)
      await test.store.runCommand({ command: "build", arguments: "--fast", delivery: "queue", files: [{ uri: "file:///work/a.ts" }] })
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.command"))
      expect(test.relay.requests.find((request) => request.operation === "session.command")?.input).toMatchObject({
        command: "build", arguments: "--fast", delivery: "queue", files: [{ uri: "file:///work/a.ts" }], id: "msg_local_2",
      })
    } finally { await test.stop() }
  })
  test("re-reads a catalog whose first read failed instead of caching the failure", async () => {
    let failing = true
    const test = await setup((request) => {
      if (request.operation !== "catalog.get") return "default"
      if (failing) return { ok: false, code: "internal_error", message: "Catalog read failed" }
      return { ok: true, value: { agents: [], models: [], commands: [], skills: [], references: [], resources: [] } }
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      const target = { sessionID: "ses_a" }
      await test.store.loadCatalog(target)
      expect(test.store.state().catalogs["session:ses_a"]).toMatchObject({ status: "error" })
      // A failed read must not become a cached verdict: the model picker stays disabled
      // for as long as the catalog is not ready.
      failing = false
      await test.store.loadCatalog(target)
      expect(test.store.state().catalogs["session:ses_a"]).toMatchObject({ status: "ready" })
      expect(test.relay.requests.filter(request => request.operation === "catalog.get").map(request => request.input?.commandsOnly)).toEqual([true, undefined, true, undefined])
    } finally { await test.stop() }
  })
  test("keeps a read catalog when a heartbeat round trip is sampled", async () => {
    const test = await setup((request) => request.operation === "catalog.get"
      ? { ok: true, value: { agents: [], models: [], commands: [], skills: [], references: [], resources: [] } } : "default", 30_000, 50)
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      await test.store.loadCatalog({ sessionID: "ses_a" })
      await waitFor(() => {
        const transport = test.store.state().transport
        return transport.kind === "open" && transport.rttMs !== undefined
      })
      expect(test.store.state().catalogs["session:ses_a"]).toMatchObject({ status: "ready" })
      expect(test.relay.requests.filter(request => request.operation === "catalog.get").map(request => request.input?.commandsOnly)).toEqual([true, undefined])
    } finally { await test.stop() }
  })
  test("keeps the status dots and carousel when a heartbeat round trip is sampled, and rebuilds them on reopen without flashing empty or loading", async () => {
    const test = await setup(undefined, 30_000, 50)
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessionStatus !== undefined && test.store.state().carouselStatus === "ready" && test.store.state().sessionListStatus === "ready")
      const sessionStatus = test.store.state().sessionStatus
      const carouselSessions = test.store.state().carouselSessions
      const sampled = test.store.state().transport
      await waitFor(() => test.store.state().transport !== sampled && test.store.state().transport.kind === "open")
      expect(test.store.state().sessionStatus).toBe(sessionStatus)
      expect(test.store.state().carouselSessions).toBe(carouselSessions)
      expect(test.store.state().carouselStatus).toBe("ready")
      const observed: { readonly statusMissing: boolean; readonly carouselEmpty: boolean; readonly carouselLoading: boolean; readonly listLoading: boolean }[] = []
      const unsubscribe = test.store.subscribe(() => {
        const current = test.store.state()
        observed.push({
          statusMissing: current.sessionStatus === undefined,
          carouselEmpty: (current.carouselSessions?.length ?? 0) === 0,
          carouselLoading: current.carouselStatus === "loading",
          listLoading: current.sessionListStatus === "loading",
        })
      })
      try {
        test.relay.dropConnections(1012, "restart")
        await waitFor(() => test.relay.connections === 2 && test.store.state().sessionStatus !== sessionStatus && test.store.state().carouselSessions !== carouselSessions)
      } finally { unsubscribe() }
      expect(test.store.state().sessionStatus).not.toBe(sessionStatus)
      expect(observed.some((frame) => frame.statusMissing || frame.carouselEmpty || frame.carouselLoading || frame.listLoading)).toBe(false)
    } finally { await test.stop() }
  })
  test("reads notices and session status on connect and reopen but not on a heartbeat round trip", async () => {
    const test = await setup(undefined, 30_000, 50)
    const count = (operation: string) => [...test.relay.requests, ...test.relay.noticeRequests].filter((request) => request.operation === operation).length
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      await waitFor(() => count("notice.subscribe") === 1 && count("session.status") >= 1)
      const status = count("session.status")
      const first = test.store.state().transport
      await waitFor(() => test.store.state().transport !== first && test.store.state().transport.kind === "open")
      const second = test.store.state().transport
      await waitFor(() => test.store.state().transport !== second && test.store.state().transport.kind === "open")
      expect(count("notice.subscribe")).toBe(1)
      expect(count("session.status")).toBe(status)
      test.relay.dropConnections(1012, "restart")
      await waitFor(() => test.relay.connections === 2 && count("notice.subscribe") === 2 && count("session.status") > status)
    } finally { await test.stop() }
  })
  test("keeps catalogs visible on reopen and refreshes them in the background", async () => {
    let reads = 0
    const test = await setup((request) => {
      if (request.operation !== "catalog.get") return "default"
      if (request.input?.commandsOnly) return { ok: true, value: { agents: [], models: [], commands: [], skills: [], references: [], resources: [] } }
      reads += 1
      return { ok: true, value: { agents: [{ id: reads === 1 ? "build" : "plan", name: reads === 1 ? "Build" : "Plan", mode: "primary", hidden: false }], models: [], commands: [], skills: [], references: [], resources: [] } }
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      await test.store.loadCatalog({ sessionID: "ses_a" })
      expect(test.store.state().catalogs["session:ses_a"]).toMatchObject({ status: "ready", agents: [{ id: "build" }] })
      const observed: (string | undefined)[] = []
      const unsubscribe = test.store.subscribe(() => observed.push(test.store.state().catalogs["session:ses_a"]?.status))
      try {
        test.relay.dropConnections(1012, "restart")
        await waitFor(() => test.relay.connections === 2 && test.store.state().catalogs["session:ses_a"]?.agents[0]?.id === "plan")
      } finally { unsubscribe() }
      expect(observed.every((status) => status === "ready")).toBe(true)
      expect(reads).toBe(2)
      expect(test.relay.requests.filter(item => item.operation === "catalog.get" && item.input?.commandsOnly === true)).toHaveLength(2)
    } finally { await test.stop() }
  })
  test("caches catalogs per target and connection, refreshes explicitly, and reads bounded file matches", async () => {
    const test = await setup((request) => {
      if (request.operation === "catalog.get") return { ok: true, value: {
        agents: [], models: [], commands: [], skills: [], references: [], resources: [],
      } }
      if (request.operation === "fs.find") return {
        ok: true, value: { files: [{ path: "src/a.ts", uri: "file:///work/src/a.ts", kind: "file" }] },
      }
      return "default"
    })
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await test.store.selectSession("ses_a")
      const target = { sessionID: "ses_a" }
      await test.store.loadCatalog(target)
      await test.store.loadCatalog(target)
      expect(test.store.state().catalogs["session:ses_a"]).toMatchObject({ status: "ready" })
      expect(test.relay.requests.filter(request => request.operation === "catalog.get").map(request => request.input?.commandsOnly)).toEqual([true, undefined])
      await test.store.loadCatalog(target, { refresh: true })
      expect(test.relay.requests.filter(request => request.operation === "catalog.get").map(request => request.input?.commandsOnly)).toEqual([true, undefined, true, undefined])
      expect(await test.store.findFiles(target, "a", 12)).toEqual({ status: "ok", files: [{ path: "src/a.ts", uri: "file:///work/src/a.ts", kind: "file" }] })
      expect(test.relay.requests.find((request) => request.operation === "fs.find")?.input).toEqual({ query: "a", limit: 12 })
      test.store.disconnect()
      expect(test.store.state().catalogs).toEqual({})
    } finally { await test.stop() }
  })
  test("status frames replace family sets and reorder roots without raising a local notice", async () => {
    const test = await setup()
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await waitFor(() => test.store.state().sessionStatus !== undefined)
      test.relay.pushStatus(["ses_b"], ["ses_a"])
      await waitFor(() => test.store.state().sessionStatus?.attention.has("ses_a") === true)
      expect(test.store.state().sessions.map((row) => row.id)).toEqual(["ses_a", "ses_b"])
      expect(test.store.state().notifications).toEqual([])

      test.relay.pushStatus(["ses_a"], ["ses_b"])
      await waitFor(() => test.store.state().sessionStatus?.running.has("ses_a") === true)
      expect(test.store.state().sessions.map((row) => [row.id, row.running, row.attention])).toEqual([
        ["ses_b", false, true], ["ses_a", true, false],
      ])
      expect(test.store.state().notifications).toEqual([])
    } finally { await test.stop() }
  })
  test("reads family status once and loads root Sessions in active order without a per-page active read", async () => {
    const test = await setup((request) => request.operation === "session.status"
      ? { ok: true, value: { running: ["ses_b"], attention: ["ses_a"] } } : "default")
    try {
      await test.store.load()
      await waitFor(() => test.store.state().sessions.length === 2)
      await waitFor(() => test.store.state().sessionStatus?.running.has("ses_b") === true)
      expect(test.store.state().sessions.map((row) => [row.id, row.running, row.attention])).toEqual([
        ["ses_a", false, true], ["ses_b", true, false],
      ])
      expect(test.relay.requests.filter((request) => request.operation === "session.status")).toHaveLength(1)
      expect(test.relay.requests.filter((request) => request.operation === "session.active")).toHaveLength(0)
      expect(test.relay.requests.find((request) => request.operation === "session.list")?.input).toMatchObject({ order: "active", limit: 25, parentID: null })
    } finally { await test.stop() }
  })
})

test("command-only Retry works while full discovery is blocked and stale replies cannot overwrite a newer result", async () => {
  const full = Promise.withResolvers<void>()
  const fast = Promise.withResolvers<void>()
  let starts = 0
  const test = await setup(async request => {
    if (request.operation !== "catalog.get") return "default"
    if (request.sessionID !== "ses_a") throw new Error("Unexpected catalog scope")
    const commandsOnly = request.input?.commandsOnly === true
    if (commandsOnly) {
      if (++starts === 1) return { ok: false, code: "internal_error", message: "Commands unavailable" }
      if (starts === 3) await fast.promise
    } else await full.promise
    return { ok: true, value: { agents: [], models: [], skills: [], commands: [{ name: commandsOnly ? "dev:quick" : "dev:full" }], resources: [], references: [] } }
  })
  try {
    await test.store.load()
    await waitFor(() => test.store.state().sessions.length === 2)
    const target = { sessionID: "ses_a" }
    await test.store.selectSession(target.sessionID)
    const current = () => test.store.state().catalogs["session:ses_a"]
    const initial = test.store.loadCatalog(target)
    await waitFor(() => current()?.commandStatus === "error")
    expect(current()?.status).toBe("loading")
    const retries = [1, 2, 3].map(() => test.store.loadCatalog(target, { refresh: true }))
    await retries[0]
    expect(current()?.commandStatus).toBe("ready")
    expect(current()).toMatchObject({ status: "loading", commands: [{ name: "dev:quick" }] })
    expect(test.relay.requests.filter(item => item.operation === "catalog.get").map(item => item.input)).toEqual([{ commandsOnly: true }, undefined, { commandsOnly: true }])
    full.resolve()
    await Promise.all([initial, ...retries])
    await test.store.loadCatalog(target, { refresh: true })
    expect(starts).toBe(3)
    fast.resolve()
    await test.store.reloadMessages()
    expect(current()).toMatchObject({ status: "ready", commands: [{ name: "dev:full" }] })
    expect(test.relay.requests.filter(item => item.operation === "catalog.get")).toHaveLength(5)
    expect(test.relay.requests.filter(item => item.operation === "session.prompt" || item.operation === "session.command")).toEqual([])
  } finally { full.resolve(); fast.resolve(); await test.stop() }
})
