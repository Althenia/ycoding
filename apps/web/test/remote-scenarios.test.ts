import { describe, expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { scenarioEntries, scenarioKey } from "../src/remote/scenario-sync"
import { noResend } from "./transport-fence"
import { startRelayDouble, waitFor, type RelayHandlerOutcome, type RelayHandlerResult } from "./relay-double"
import type { RelayRequestView } from "../src/remote/wire-views"

const key = { messageID: "msg_reply", part: 0, blockID: "lens" }
const content = JSON.stringify({ values: { aperture: 4 }, inputs: [] })
const entry = (id: string) => ({ id, action: "save", label: id, revision: 1, content, created: 1 })
const block = (blockID: string, head: number, ids: readonly string[]) =>
  ({ messageID: key.messageID, part: 0, blockID, head, current: ids.at(-1), entries: ids.map(entry) })
const list = (...blocks: readonly unknown[]): RelayHandlerOutcome => ({ ok: true, value: { data: { blocks, truncated: false } } })
const savedEvent = (sessionID: string, id: string, head: number) => ({
  type: "session.scenario.saved", created: 2,
  data: { sessionID, messageID: key.messageID, part: 0, blockID: key.blockID, entry: entry(id), head, current: id },
})
const ids = (store: { state: () => { view?: { scenarios?: Parameters<typeof scenarioEntries>[0] } } }) =>
  scenarioEntries(store.state().view?.scenarios, key).map((saved) => saved.id)
const settle = () => new Promise((resolve) => setTimeout(resolve, 60))

async function setup(handler: (request: RelayRequestView) => RelayHandlerResult) {
  const relay = await startRelayDouble({ handler })
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers) => createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10 }),
    batchMs: 1,
  })
  await store.load()
  await waitFor(() => store.state().sessions.length > 0, 5_000)
  return { store, relay, stop: async () => { store.dispose(); await relay.stop() } }
}

describe("saved scenarios in the remote store", () => {
  test("a list that settles after A → B → A on one transport is dropped while the newer list stays", async () => {
    const late = Promise.withResolvers<RelayHandlerOutcome>()
    let reads = 0
    const h = await setup((request) => {
      if (request.operation !== "session.scenario.list") return "default"
      if (request.sessionID !== "ses_a") return list()
      reads += 1
      return reads === 1 ? late.promise : list(block(key.blockID, 2, ["scn_old", "scn_new"]))
    })
    try {
      await h.store.selectSession("ses_a")
      await waitFor(() => reads === 1)
      await h.store.selectSession("ses_b")
      await h.store.selectSession("ses_a")
      await waitFor(() => ids(h.store).length === 2)
      late.resolve(list(block("ghost", 1, ["scn_ghost"])))
      await settle()
      expect(Object.keys(h.store.state().view?.scenarios ?? {})).toEqual([scenarioKey(key)])
      expect(ids(h.store)).toEqual(["scn_old", "scn_new"])
    } finally { await h.stop() }
  })

  test("a save acknowledged after A → B → A settles stale and appears once, from the event, however often it is delivered", async () => {
    const ack = Promise.withResolvers<RelayHandlerOutcome>()
    const h = await setup((request) => {
      if (request.operation === "session.scenario.list") return list()
      return request.operation === "session.scenario.save" ? ack.promise : "default"
    })
    try {
      await h.store.selectSession("ses_a")
      const pending = h.store.saveScenario(key, { id: "scn_late", label: "late", revision: 1, content: { values: {}, inputs: [] } })
      await waitFor(() => h.relay.requests.some((request) => request.operation === "session.scenario.save"))
      await h.store.selectSession("ses_b")
      await h.store.selectSession("ses_a")
      ack.resolve({ ok: true, value: { data: { entry: entry("scn_late"), head: 1, current: "scn_late" } } })
      expect(await pending).toBe("stale")
      expect(ids(h.store)).toEqual([])
      h.relay.pushEvent("ses_a", savedEvent("ses_a", "scn_late", 1))
      h.relay.pushEvent("ses_a", savedEvent("ses_a", "scn_late", 1))
      await waitFor(() => ids(h.store).length === 1)
      await h.relay.delivered()
      await settle()
      expect(ids(h.store)).toEqual(["scn_late"])
      expect(h.store.state().view?.scenarios?.[scenarioKey(key)]?.head).toBe(1)
    } finally { await h.stop() }
  })

  test("an acknowledgement and its event for the same entry leave one entry", async () => {
    const h = await setup((request) => {
      if (request.operation === "session.scenario.list") return list()
      return request.operation === "session.scenario.save" ? { ok: true, value: { data: { entry: entry("scn_a"), head: 1, current: "scn_a" } } } : "default"
    })
    try {
      await h.store.selectSession("ses_a")
      expect(await h.store.saveScenario(key, { id: "scn_a", label: "a", revision: 1, content: { values: {}, inputs: [] } })).toBe("saved")
      const saved = h.relay.requests.find(request => request.operation === "session.scenario.save")
      expect(JSON.parse(String(saved?.input?.content))).toEqual({ values: {}, inputs: [], selected: null })
      h.relay.pushEvent("ses_a", savedEvent("ses_a", "scn_a", 1))
      await h.relay.delivered()
      await settle()
      expect(ids(h.store)).toEqual(["scn_a"])
    } finally { await h.stop() }
  })

  test("a late event that names another or a deleted session is ignored", async () => {
    const h = await setup((request) => request.operation === "session.scenario.list" ? list() : "default")
    try {
      await h.store.selectSession("ses_b")
      h.relay.pushEvent("ses_b", savedEvent("ses_gone", "scn_ghost", 1))
      await h.relay.delivered()
      await settle()
      expect(Object.keys(h.store.state().view?.scenarios ?? {})).toEqual([])
    } finally { await h.stop() }
  })

  test("a reconnect re-reads the list, adopts the newer head and keeps one copy of each entry", async () => {
    let head = 1
    const h = await setup((request) => request.operation === "session.scenario.list"
      ? list(block(key.blockID, head, head === 1 ? ["scn_a"] : ["scn_a", "scn_b"]))
      : "default")
    try {
      await h.store.selectSession("ses_a")
      await waitFor(() => ids(h.store).length === 1)
      head = 2
      h.relay.dropConnections(1012, "synthetic reconnect")
      await waitFor(() => ids(h.store).length === 2, 5_000)
      await settle()
      expect(ids(h.store)).toEqual(["scn_a", "scn_b"])
      expect(h.store.state().view?.scenarios?.[scenarioKey(key)]?.head).toBe(2)
    } finally { await h.stop() }
  })

  test("a Session removed by another client while this one was away is retired on reconnect, with no stale rail row, scenario view or late event", async () => {
    let removed = false
    const gone = { ok: false as const, code: "not_found" as const, message: "Session not found" }
    const h = await setup((request) => {
      if (removed && request.sessionID === "ses_a" && request.operation === "session.snapshot") return gone
      if (removed && request.operation === "session.list") return { ok: true, value: { data: [{ id: "ses_b", title: "Beta session", time: { created: 1, updated: 1 } }] } }
      return request.operation === "session.scenario.list" ? list(block(key.blockID, 1, ["scn_a"])) : "default"
    })
    try {
      await h.store.selectSession("ses_a")
      await waitFor(() => ids(h.store).length === 1)
      expect(h.store.state().sessions.some((row) => row.id === "ses_a")).toBe(true)
      removed = true
      h.relay.dropConnections(1012, "away while another client deleted the Session")
      await waitFor(() => h.store.state().activeSessionID === undefined, 5_000)
      await settle()
      expect(h.store.state().view).toBeUndefined()
      expect(ids(h.store)).toEqual([])
      expect(h.store.state().sessions.some((row) => row.id === "ses_a")).toBe(false)
      expect(h.store.state().advertised).not.toContain("ses_a")
      h.relay.pushEvent("ses_a", savedEvent("ses_a", "scn_late", 2))
      await h.relay.delivered()
      await settle()
      expect(h.store.state().activeSessionID).toBeUndefined()
      expect(h.store.state().view).toBeUndefined()
    } finally { await h.stop() }
  })

  for (const recovered of [true, false]) {
    test(`a scenario list timeout retries only the read once, then ${recovered ? "restores saved work" : "reports the timeout"}`, async () => {
      const held = Promise.withResolvers<RelayHandlerOutcome>()
      let reads = 0
      const h = await setup((request) => {
        if (request.operation !== "session.scenario.list") return "default"
        expect(request.sessionID).toBe("ses_a")
        reads += 1
        return reads === 2 && recovered ? list(block(key.blockID, 1, ["scn_saved"])) : held.promise
      })
      try {
        await h.store.selectSession("ses_a")
        await waitFor(() => reads === 2, 7_000)
        if (recovered) {
          await waitFor(() => ids(h.store).length === 1)
          expect(ids(h.store)).toEqual(["scn_saved"])
        } else {
          await waitFor(() => h.store.state().notice?.includes("Saved scenarios: The request timed out.") === true, 7_000)
        }
        held.resolve(list(block(key.blockID, 1, ["scn_stale"])))
        await settle()
        expect(ids(h.store)).toEqual(recovered ? ["scn_saved"] : [])
        expect(h.store.state().view?.id).toBe("ses_a")
        expect(reads).toBe(2)
        expect(h.relay.requests.some((request) => request.operation === "session.scenario.save")).toBe(false)
      } finally {
        held.resolve(list())
        await h.stop()
      }
    }, 18_000)
  }

  test("a scenario list refusal never retires a Session that still answers its snapshot", async () => {
    const h = await setup((request) => request.operation === "session.scenario.list"
      ? { ok: false, code: "not_found", message: "No scenarios for this block" }
      : "default")
    try {
      await h.store.selectSession("ses_a")
      await waitFor(() => h.relay.requests.some((request) => request.operation === "session.scenario.list"))
      await settle()
      expect(h.store.state().activeSessionID).toBe("ses_a")
      expect(h.store.state().view?.id).toBe("ses_a")
      expect(h.store.state().sessions.some((row) => row.id === "ses_a")).toBe(true)
    } finally { await h.stop() }
  })

  test("a not-found list error that settles after A → B → A neither retires nor changes the reselected Session", async () => {
    const late = Promise.withResolvers<RelayHandlerOutcome>()
    let reads = 0
    const h = await setup((request) => {
      if (request.operation !== "session.scenario.list" || request.sessionID !== "ses_a") return request.operation === "session.scenario.list" ? list() : "default"
      reads += 1
      return reads === 1 ? late.promise : list(block(key.blockID, 1, ["scn_a"]))
    })
    try {
      await h.store.selectSession("ses_a")
      await waitFor(() => reads === 1)
      await h.store.selectSession("ses_b")
      await h.store.selectSession("ses_a")
      await waitFor(() => ids(h.store).length === 1)
      late.resolve({ ok: false, code: "not_found", message: "late" })
      await settle()
      expect(h.store.state().activeSessionID).toBe("ses_a")
      expect(ids(h.store)).toEqual(["scn_a"])
    } finally { await h.stop() }
  })

  test("an acknowledgement for another entry or action is not applied and the list is read again without repeating the mutation", async () => {
    let reads = 0
    const h = await setup((request) => {
      if (request.operation === "session.scenario.list") { reads += 1; return list() }
      return request.operation === "session.scenario.save" ? { ok: true, value: { data: { entry: { ...entry("scn_other"), action: "save" }, head: 1, current: "scn_other" } } } : "default"
    })
    try {
      await h.store.selectSession("ses_a")
      await waitFor(() => reads >= 1)
      const before = reads
      expect(await h.store.saveScenario(key, { id: "scn_mine", label: "mine", revision: 1, content: { values: {}, inputs: [] } })).toBe("unknown")
      expect(await h.store.forkScenario(key, "scn_other", "copy", "scn_fork")).toBe("unknown")
      await waitFor(() => reads >= before + 2)
      expect(ids(h.store)).toEqual([])
      expect(h.relay.requests.filter((request) => request.operation === "session.scenario.save")).toHaveLength(2)
    } finally { await h.stop() }
  })

  test("retrying a lost reply with the same scenario id sends the same operation identity and leaves one entry", async () => {
    let saves = 0
    const h = await setup((request) => {
      if (request.operation === "session.scenario.list") return list()
      if (request.operation !== "session.scenario.save") return "default"
      saves += 1
      return saves === 1 ? "close" : { ok: true, value: { data: { entry: entry("scn_retry"), head: 1, current: "scn_retry" } } }
    })
    try {
      await h.store.selectSession("ses_a")
      const first = await h.store.saveScenario(key, { id: "scn_retry", label: "retry", revision: 1, content: { values: {}, inputs: [] } })
      expect(["unknown", "offline", "failed", "stale"]).toContain(first)
      await waitFor(() => h.store.state().activeSessionID === "ses_a" && h.store.state().view?.id === "ses_a", 5_000)
      await waitFor(() => h.store.state().transport.kind === "open", 5_000)
      expect(await h.store.saveScenario(key, { id: "scn_retry", label: "retry", revision: 1, content: { values: {}, inputs: [] } })).toBe("saved")
      const sent = h.relay.requests.filter((request) => request.operation === "session.scenario.save").map((request) => request.input?.scenarioID)
      expect(new Set(sent)).toEqual(new Set(["scn_retry"]))
      expect(ids(h.store)).toEqual(["scn_retry"])
    } finally { await h.stop() }
  })
})
