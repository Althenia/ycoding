import { describe, expect, test } from "bun:test"
import type { Decision } from "@ycoding-ai/remote"
import { storeTracksFixture } from "../../test/tracks-store"
import { fixtureSession, fixtureSourceEpoch, type BinarySocket } from "../../test/wire-peer"
import { FOLLOWING, READING } from "./history-window"
import type { RemoteStore } from "./store"

type Dispatch = Extract<Decision, { type: "dispatch" }>
type Place = { readonly before?: unknown; readonly after?: unknown; readonly around?: unknown; readonly oldest?: unknown; readonly search?: unknown }

const id = (index: number) => `msg_${String(index).padStart(6, "0")}`
const PAGE = 100

/** A device with one long Session that answers each history place the way the runtime does. */
function device(total: number) {
  let messages = Array.from({ length: total }, (_, index) => id(index))
  let seq = 1
  const places: Place[] = []
  let hold: ((send: () => void) => void) | undefined
  let refuse = false
  let newestOnly = false
  const large = new Map<string, string>()
  const replies = new Set<string>()
  const reads: Record<string, unknown>[] = []
  let revision = "first"
  let delayPart: ((send: () => void) => void) | undefined
  let invalid = false
  const words = new Map<string, string>()
  const slice = 250
  const notices = new Map<string, "skill" | "agent-switched" | "model-switched" | "compaction">()
  const row = (messageID: string) => {
    const base = { id: messageID, time: { created: Number(messageID.slice(4)) + 1 } }
    if (replies.has(messageID)) return { ...base, time: { ...base.time, completed: 60 }, type: "assistant", agent: "build", model: { providerID: "openai", id: "gpt-6" },
      metadata: { "ycoding.shortened": true }, content: [{ type: "text", text: "**Conclusion**", phase: "final_answer" }] }
    const type = notices.get(messageID)
    if (type === "compaction") return { ...base, type, status: "pending", trigger: "manual", jobID: "cmp_test" }
    if (type === "skill") return { ...base, type, skill: "review", name: "Review", text: "Review the changes" }
    if (type === "agent-switched") return { ...base, type, agent: "reviewer" }
    if (type === "model-switched") return { ...base, type, model: { providerID: "openai", id: "gpt-6" } }
    return { ...base, type: "user", text: words.get(messageID) ?? `text of ${messageID}`, files: [], agents: [] }
  }
  const page = (place: Place) => {
    const at = (value: unknown) => messages.indexOf(String(value))
    const range = place.oldest === true ? [0, PAGE] : typeof place.before === "string" ? [at(place.before) - PAGE, at(place.before)] :
      typeof place.after === "string" ? [at(place.after) + 1, at(place.after) + 1 + PAGE] :
      typeof place.around === "string" ? [at(place.around) - PAGE / 2, at(place.around) + PAGE / 2] : [messages.length - PAGE, messages.length]
    const start = Math.max(0, range[0]!)
    const end = Math.min(messages.length, range[1]!)
    const bidirectional = place.oldest === true || place.after !== undefined || place.around !== undefined || place.before !== undefined
    return { data: { sourceEpoch: fixtureSourceEpoch, session: fixtureSession("ses_a"), messages: messages.slice(start, end).map(row),
      ...(messages.slice(start, end).some((messageID) => large.has(messageID)) ? { oversized: messages.slice(start, end).filter((messageID) => large.has(messageID)) } : {}),
      ...(start > 0 ? { before: messages[start]! } : {}), ...(bidirectional && end < messages.length ? { after: messages[end - 1]! } : {}),
      watermark: { type: "log.synced", aggregateID: "ses_a", seq } } }
  }
  const found = (search: string, before: unknown) => {
    const end = typeof before === "string" ? messages.indexOf(before) : messages.length
    const start = Math.max(0, end - slice)
    const match = messages.slice(start, end).findLast((messageID) => (large.get(messageID) ?? words.get(messageID))?.includes(search))
    const answer = page(match === undefined ? {} : { around: match })
    if (match !== undefined) return { data: { ...answer.data, found: match } }
    const { before: _before, ...rest } = answer.data
    return { data: { ...rest, messages: [], ...(start > 0 ? { before: messages[start]! } : {}) } }
  }
  const respond = (request: { readonly operation: string; readonly sessionID?: string; readonly input?: Record<string, unknown> }, dispatch: Dispatch, peer: BinarySocket) => {
    const text = large.get(String(request.input?.messageID))
    if (request.operation === "session.message" && text !== undefined) {
      const input = request.input!
      reads.push({ sessionID: request.sessionID, ...input })
      const bytes = Buffer.from(text)
      const search = typeof input.search === "string" ? input.search : undefined
      const hit = search ? bytes.indexOf(search) : -1
      const offset = hit < 0 ? Number(input.offset ?? 0) : hit - 11
      const body = bytes.subarray(offset, offset + 1024)
      const end = offset + body.byteLength
      const slice = { revision, text: body.toString(), total: bytes.length, offset,
        ...(invalid ? { next: offset } : end < bytes.length ? { next: end } : {}),
        ...(hit < 0 ? {} : { found: hit, foundEnd: hit + Buffer.byteLength(search!) }) }
      const send = () => peer.result(dispatch, { data: row(String(input.messageID)), slice })
      if (delayPart) delayPart(send)
      else send()
      return true
    }
    if (request.operation !== "session.snapshot" || request.sessionID !== "ses_a") return false
    const { before, after, around, oldest, search } = request.input ?? {}
    const place = { ...(before === undefined ? {} : { before }), ...(after === undefined ? {} : { after }), ...(around === undefined ? {} : { around }), ...(oldest === undefined ? {} : { oldest }), ...(search === undefined ? {} : { search }) }
    places.push(place)
    if (refuse && Object.keys(place).length > 0) {
      peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", ref: "fixture", message: "Session history is busy" })
      return true
    }
    const answer = search === undefined ? page(newestOnly && place.oldest === true ? {} : place) : found(String(search), before)
    const send = () => peer.result(dispatch, answer)
    if (hold !== undefined && Object.keys(place).length > 0) hold(send)
    else send()
    return true
  }
  return {
    places, respond, large, words, notices, replies, reads,
    revise: (value: string) => { revision = value },
    delayPart: (value: typeof delayPart) => { delayPart = value },
    invalidate: (value: boolean) => { invalid = value },
    refuse: (value: boolean) => { refuse = value },
    newestOnly: () => { newestOnly = true },
    hold: (value: typeof hold) => { hold = value },
    remove: (index: number) => { messages = messages.filter((messageID) => messageID !== id(index)); seq += 1; return seq },
    append: () => { const messageID = id(total + seq); messages = [...messages, messageID]; seq += 1; return { messageID, seq } },
  }
}

const shown = (store: RemoteStore) => (store.state().view?.messages ?? []).map((message) => message.id)
const deleted = (index: number, seq: number, created: number) => ({ id: `evt_deleted_${seq}`, type: "session.input.deleted", created, sourceEpoch: fixtureSourceEpoch,
  durable: { aggregateID: "ses_a", seq, version: 1 }, data: { sessionID: "ses_a", inputID: id(index) } })

const reply = (index: number, seq: number, created: number) => ({ id: `evt_text_${seq}`, type: "session.text.ended", created, sourceEpoch: fixtureSourceEpoch,
  durable: { aggregateID: "ses_a", seq, version: 1 }, data: { sessionID: "ses_a", assistantMessageID: `msg_live_${index}`, ordinal: 0, text: `reply ${index}` } })

async function opened(total: number, options: { readonly olderDevice?: boolean; readonly prepare?: (peer: ReturnType<typeof device>) => void } = {}) {
  const peer = device(total)
  options.prepare?.(peer)
  const f = storeTracksFixture({ respond: peer.respond, olderDevice: options.olderDevice })
  await f.store.selectSession("ses_a")
  return { peer, ...f, f }
}

/** Scrolls up page by page the way the transcript does: the reader stands at the first row. */
async function scrollUp(store: RemoteStore, pages: number) {
  for (let page = 0; page < pages; page += 1) {
    store.readAt(shown(store)[0])
    await store.loadOlderMessages()
  }
}

describe("a long conversation in the browser", () => {
  test("scrolling far back and forward again shows every message once and never keeps more than the limits", async () => {
    const { f, store } = await opened(3_000)
    try {
      const seen = new Set(shown(store))
      while (store.state().history?.before !== undefined) {
        await scrollUp(store, 1)
        for (const messageID of shown(store)) seen.add(messageID)
        expect(shown(store).length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows)
        expect(shown(store)).toEqual([...new Set(shown(store))].sort())
        expect(shown(store).at(-1)).toBe(id(2_999))
      }
      expect(seen.size).toBe(3_000)
      expect(shown(store)[0]).toBe(id(0))
      const down = new Set<string>()
      while (store.state().history?.gap !== undefined) {
        store.readAt(store.state().history!.gap!.after)
        await store.loadNewerMessages()
        for (const messageID of shown(store)) down.add(messageID)
        expect(shown(store).length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows)
      }
      expect(down.has(id(1_500))).toBe(true)
      const last = shown(store).map((messageID) => Number(messageID.slice(4)))
      expect(last.every((value, index) => index === 0 || value === last[index - 1]! + 1)).toBe(true)
    } finally { f.cleanup() }
  })

  for (const kind of ["skill", "agent-switched", "model-switched", "compaction"] as const) test(`forward paging past ${kind} at a page boundary reaches every intervening message before the live tail`, async () => {
    const { f, store, peer } = await opened(400, { prepare: (peer) => peer.notices.set(id(99), kind) })
    try {
      expect(await store.openHistoryAt()).toBe(true)
      const seen = new Set(shown(store))
      expect(store.state().history?.gap?.after).toBe(id(99))
      for (let step = 0; step < 6 && store.state().history?.gap !== undefined; step += 1) {
        const end = store.state().history!.gap!.after
        store.readAt(end)
        await store.loadNewerMessages()
        expect(peer.places.at(-1)).toEqual({ after: end })
        const ids = shown(store)
        expect(ids).toContain(end)
        expect(ids[ids.indexOf(end) + 1]).toBe(id(Number(end.slice(4)) + 1))
        expect(ids).toEqual([...new Set(ids)].sort())
        expect(ids.length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows)
        ids.forEach((entry) => seen.add(entry))
      }
      expect(store.state().history?.gap).toBeUndefined()
      expect(seen.size).toBe(400)
    } finally { f.cleanup() }
  })

  test("a device that answers the first-message read with its newest page has not opened the first message", async () => {
    const { f, store, peer } = await opened(5_000, { prepare: (peer) => peer.newestOnly() })
    try {
      const rows = shown(store)
      expect(await store.openHistoryAt()).toBe(false)
      expect(shown(store)).toEqual(rows)
      await scrollUp(store, 1)
      expect(shown(store)[0]).toBe(id(4_800))
      expect(peer.places.at(-1)).toEqual({ before: rows[0]! })
    } finally { f.cleanup() }
  })

  test("the first message and a message in the middle open with one read each, and Latest needs none", async () => {
    const { f, store, peer } = await opened(5_000)
    try {
      const before = peer.places.length
      expect(await store.openHistoryAt()).toBe(true)
      expect(shown(store)[0]).toBe(id(0))
      expect(store.state().history?.before).toBeUndefined()
      expect(await store.openHistoryAt(id(2_500))).toBe(true)
      expect(shown(store)).toContain(id(2_500))
      expect(shown(store)).not.toContain(id(0))
      expect(peer.places.slice(before)).toEqual([{ oldest: true }, { around: id(2_500) }])
      store.readAt(undefined)
      expect(store.state().history?.gap).toBeUndefined()
      expect(shown(store).at(-1)).toBe(id(4_999))
      expect(shown(store).length).toBeLessThanOrEqual(FOLLOWING.rows)
      expect(peer.places.length).toBe(before + 2)
    } finally { f.cleanup() }
  })

  test("a search reaches the oldest messages in bounded steps and goes on to each older match", async () => {
    const { f, store, peer } = await opened(3_000)
    try {
      peer.words.set(id(20), "the needle")
      peer.words.set(id(1_400), "another needle")
      const before = peer.places.length
      expect(await store.findInHistory("needle")).toEqual({ status: "found", id: id(1_400) })
      expect(shown(store)).toContain(id(1_400))
      expect(shown(store).length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows)
      expect(await store.findInHistory("needle", id(1_400))).toEqual({ status: "found", id: id(20) })
      expect(shown(store)).toContain(id(20))
      const rows = shown(store)
      expect(await store.findInHistory("needle", id(20))).toEqual({ status: "none" })
      expect(shown(store)).toEqual(rows)
      expect(store.state().history?.status).toBe("idle")
      const asked = peer.places.slice(before)
      expect(asked.length).toBeGreaterThan(8)
      expect(asked.every((place) => place.search === "needle")).toBe(true)
    } finally { f.cleanup() }
  })

  test("a search ends when the person goes to the newest message, and a refused one says so", async () => {
    const { f, store, peer } = await opened(2_000)
    try {
      peer.words.set(id(5), "needle")
      const held: (() => void)[] = []
      peer.hold((send) => { held.push(send) })
      const search = store.findInHistory("needle")
      await f.flushMicrotasks()
      expect(held).toHaveLength(1)
      store.followLatest()
      held[0]!()
      expect(await search).toBeUndefined()
      expect(shown(store).at(-1)).toBe(id(1_999))
      expect(store.state().history?.status).toBe("idle")
      peer.hold(undefined)
      peer.refuse(true)
      expect((await store.findInHistory("needle"))?.status).toBe("stopped")
      expect(store.state().history?.status).toBe("idle")
    } finally { f.cleanup() }
  })

  test("a message that no longer exists leaves the shown rows as they are", async () => {
    const { f, store, peer } = await opened(1_000)
    try {
      peer.refuse(true)
      const rows = shown(store)
      expect(await store.openHistoryAt(id(10))).toBe(false)
      expect(shown(store)).toEqual(rows)
      expect(store.state().history?.status).toBe("idle")
    } finally { f.cleanup() }
  })

  test("a page that crosses a deletion does not bring the message back", async () => {
    const { f, store, peer } = await opened(1_000)
    try {
      const held: (() => void)[] = []
      peer.hold((send) => { held.push(send) })
      const loading = store.loadOlderMessages()
      await f.flushMicrotasks()
      expect(held).toHaveLength(1)
      f.sockets[0]!.events("ses_a", [deleted(850, peer.remove(850), f.clock.now)])
      await f.advance(10)
      held[0]!()
      await loading
      expect(shown(store)).toContain(id(849))
      expect(shown(store)).not.toContain(id(850))
    } finally { f.cleanup() }
  })

  test("a failed page after the reader is offered again and loads on the next try", async () => {
    const { f, store, peer } = await opened(2_000)
    try {
      await store.openHistoryAt()
      const after = store.state().history!.gap!.after
      peer.refuse(true)
      await store.loadNewerMessages()
      expect(store.state().history?.gap).toEqual({ after, failed: true })
      peer.refuse(false)
      await store.loadNewerMessages()
      expect(store.state().history?.gap?.failed).toBeUndefined()
      expect(shown(store)).toContain(id(150))
    } finally { f.cleanup() }
  })

  test("a reload while the reader is far back keeps their rows and reads them again", async () => {
    const { f, store, peer } = await opened(2_000)
    try {
      await store.openHistoryAt(id(500))
      peer.remove(501)
      const added = peer.append()
      await store.reloadMessages()
      await f.advance(10)
      expect(shown(store)).toContain(id(500))
      expect(shown(store)).not.toContain(id(501))
      expect(shown(store).at(-1)).toBe(added.messageID)
      expect(store.state().history?.gap).toBeDefined()
    } finally { f.cleanup() }
  })

  test("an older device that only reads upwards shows every message both ways within the limits", async () => {
    const { f, store, peer } = await opened(2_050, { olderDevice: true })
    try {
      const up = new Set(shown(store))
      while (store.state().history?.before !== undefined) {
        await scrollUp(store, 1)
        for (const messageID of shown(store)) up.add(messageID)
        expect(shown(store).length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows)
      }
      expect(up.size).toBe(2_050)
      const down = new Set(shown(store))
      for (let page = 0; page < 40 && store.state().history?.gap !== undefined; page += 1) {
        store.readAt(store.state().history!.gap!.after)
        await store.loadNewerMessages()
        for (const messageID of shown(store)) down.add(messageID)
        expect(shown(store).length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows)
      }
      expect(store.state().history?.gap).toBeUndefined()
      expect(down.size).toBe(2_050)
      expect(peer.places.every((place) => place.after === undefined && place.around === undefined && place.oldest === undefined)).toBe(true)
    } finally { f.cleanup() }
  })

  for (const olderDevice of [false, true]) test(`live replies stay within the limits while an older page is stalled${olderDevice ? " on an older device" : ""}`, async () => {
    const { f, store, peer } = await opened(1_000, { olderDevice })
    try {
      const held: (() => void)[] = []
      peer.hold((send) => { held.push(send) })
      store.readAt(shown(store)[0])
      const loading = store.loadOlderMessages()
      await f.flushMicrotasks()
      for (let index = 0; index < 600; index += 1) {
        f.sockets[0]!.events("ses_a", [reply(index, 2 + index, f.clock.now)])
        if (index % 50 !== 49) continue
        await f.advance(10)
        expect(shown(store).length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows * 3 / 2)
      }
      expect(shown(store).at(-1)).toBe("msg_live_599")
      peer.hold(undefined)
      held.forEach((send) => send())
      await loading
      expect(store.state().history?.status).not.toBe("loading")
      expect(shown(store).length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows * 3 / 2)
    } finally { f.cleanup() }
  })

  test("opening a visible message or Latest ends a jump that is still loading", async () => {
    for (const next of ["visible", "latest"] as const) {
      const { f, store, peer } = await opened(2_000)
      try {
        const held: (() => void)[] = []
        peer.hold((send) => { held.push(send) })
        const delayed = store.openHistoryAt(id(300))
        await f.flushMicrotasks()
        expect(store.state().history?.status).toBe("loading")
        if (next === "visible") expect(await store.openHistoryAt(id(1_950))).toBe(true)
        else store.followLatest()
        expect(store.state().history?.status).toBe("idle")
        const rows = shown(store)
        held.forEach((send) => send())
        expect(await delayed).toBe(false)
        await f.advance(10)
        expect(shown(store)).toEqual(rows)
        expect(store.state().history?.gap).toBeUndefined()
      } finally { f.cleanup() }
    }
  })

  test("a refresh of the reader's rows that arrives after another jump changes nothing", async () => {
    const { f, store, peer } = await opened(2_000)
    try {
      await store.openHistoryAt(id(500))
      const held: (() => void)[] = []
      peer.hold((send) => { held.push(send) })
      await store.reloadMessages()
      await f.flushMicrotasks()
      peer.hold(undefined)
      expect(await store.openHistoryAt(id(1_200))).toBe(true)
      held.forEach((send) => send())
      await f.advance(10)
      expect(shown(store)).toContain(id(1_200))
      expect(shown(store)).not.toContain(id(500))
      expect(store.state().history?.status).toBe("idle")
    } finally { f.cleanup() }
  })

  const original = "ก🌍x".repeat(400) + "exact ต้นฉบับ"
  const largeReply = (peer: ReturnType<typeof device>) => {
    peer.replies.add(id(20))
    peer.large.set(id(20), original)
  }

  test("a shortened reply opens the readable original in bytes; a new revision must start from the beginning", async () => {
    const { f, store, peer } = await opened(50, { prepare: largeReply })
    const row = () => store.state().view?.messages.find(item => item.id === id(20))
    try {
      expect(peer.reads).toEqual([])
      await store.loadOversizedMessage(id(20), 0)
      expect(peer.reads).toEqual([{ sessionID: "ses_a", messageID: id(20), offset: 0, maxBytes: 2_097_152, limit: 49_152 }])
      expect(row()).toMatchObject({ kind: "assistant", shortened: { state: "parts", part: { revision: "first", text: "ก🌍x".repeat(128), offset: 0, next: 1024 } } })
      peer.revise("second")
      peer.large.set(id(20), "new content".padEnd(2100, "z"))
      await store.loadOversizedMessage(id(20), 1024)
      expect(row()).toMatchObject({ kind: "assistant", shortened: { state: "error", wanted: 0 } })
      expect(row()).not.toHaveProperty("shortened.part")
      await store.loadOversizedMessage(id(20))
      expect(row()).toMatchObject({ shortened: { state: "parts", part: { revision: "second", offset: 0, text: "new content".padEnd(1024, "z") } } })
      peer.invalidate(true)
      await store.loadOversizedMessage(id(20), 1024)
      expect(row()).toMatchObject({ shortened: { state: "error", wanted: 1024, part: { offset: 0 } } })
      peer.invalidate(false)
      await store.loadOversizedMessage(id(20))
      expect(row()).toMatchObject({ shortened: { state: "parts", part: { revision: "second", offset: 1024 } } })
      expect(peer.reads.map(item => item.offset)).toEqual([0, 1024, 0, 1024, 1024])
    } finally { f.cleanup() }
  })

  test("Find loads the original at a UTF-8 match, cancels a held read and leaves the reader still on refusal", async () => {
    const { f, store, peer } = await opened(500, { prepare: largeReply })
    const held: (() => void)[] = []
    try {
      const before = shown(store)
      peer.delayPart(send => { held.push(send) })
      const delayed = store.findInHistory("ต้นฉบับ")
      await f.flushMicrotasks(64)
      expect(held).toHaveLength(1)
      store.followLatest()
      held[0]!()
      expect(await delayed).toBeUndefined()
      expect(shown(store)).toEqual(before)
      peer.delayPart(undefined)
      peer.invalidate(true)
      expect((await store.findInHistory("ต้นฉบับ"))?.status).toBe("stopped")
      expect(shown(store)).toEqual(before)
      peer.invalidate(false)
      expect(await store.findInHistory("ต้นฉบับ")).toEqual({ status: "found", id: id(20) })
      expect(peer.reads.at(-1)).toEqual({ sessionID: "ses_a", messageID: id(20), offset: 0, search: "ต้นฉบับ", maxBytes: 2_097_152, limit: 49_152 })
      expect(store.state().view?.messages.find(item => item.id === id(20))).toMatchObject({ kind: "assistant", shortened: { state: "parts",
        part: { text: "🌍xexact ต้นฉบับ", revision: "first", offset: 3195, found: 3206, foundEnd: 3227 } } })
    } finally { f.cleanup() }
  })

  test("a held part cannot cross a selection, and a reconnect revalidates a loaded original without losing the excerpt", async () => {
    const { f, store, peer } = await opened(50, { prepare: largeReply })
    const held: (() => void)[] = []
    const row = () => store.state().view?.messages.find(item => item.id === id(20))
    try {
      peer.delayPart(send => { held.push(send) })
      const pending = store.loadOversizedMessage(id(20), 0)
      await f.flushMicrotasks()
      expect(held).toHaveLength(1)
      await store.selectSession("ses_b")
      held[0]!()
      await pending
      expect(store.state().view?.id).toBe("ses_b")
      expect(row()).toBeUndefined()
      peer.delayPart(undefined)
      await store.selectSession("ses_a")
      await store.loadOversizedMessage(id(20), 0)
      await store.loadOversizedMessage(id(20), 1024)
      const before = peer.reads.length
      f.sockets[0]!.drop()
      await f.advance(50)
      f.sockets[1]!.open()
      await f.advance(0)
      await f.flushMicrotasks(64)
      expect(peer.reads.slice(before).map(item => item.offset)).toEqual([1024])
      expect(row()).toMatchObject({ kind: "assistant", parts: [{ kind: "text", text: "**Conclusion**" }], shortened: {
        state: "parts", part: { offset: 1024, text: "ก🌍x".repeat(128), revision: "first" } } })
    } finally { f.cleanup() }
  })

  test("a very large message is read part by part and keeps its part over a reload", async () => {
    const text = "ก🌍x".repeat(1_000)
    const { f, store } = await opened(50, { prepare: (peer) => peer.large.set(id(20), text) })
    try {
      const part = () => {
        const message = store.state().view?.messages.find((item) => item.id === id(20))
        return message?.kind === "oversized" ? message.part : undefined
      }
      expect(store.state().view?.messages.find((item) => item.id === id(20))).toEqual({ kind: "oversized", id: id(20), projected: true, state: "parts" })
      await store.loadOversizedMessage(id(20))
      const read = [part()!.text]
      while (part()?.next !== undefined) {
        await store.loadOversizedMessage(id(20), part()!.next)
        read.push(part()!.text)
      }
      expect(read.join("")).toBe(text)
      const last = part()!
      await store.reloadMessages()
      await f.advance(10)
      expect(part()).toEqual(last)
      expect(shown(store)).toHaveLength(50)
    } finally { f.cleanup() }
  })
})
