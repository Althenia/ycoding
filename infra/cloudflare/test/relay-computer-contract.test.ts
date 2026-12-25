import { describe, expect, test } from "bun:test"
import { create, decodeStrict, encodeStrict, FrameSchema, PeerRole, ScopeSchema, operations, session_todo_list_RequestSchema } from "../../../apps/shared/src/protocol/v5"
import { handoffBinary } from "../../../apps/shared/src/remote/index"
import { harness } from "./support/relay"

type Relay = Awaited<ReturnType<typeof harness>>

const current = undefined
const older = new Uint8Array(32).fill(4)

async function computer(h: Relay, id: string, digest: Uint8Array | undefined) {
  const peer = await h.attach(id, "agent", {}, undefined, false)
  peer.start(h.now())
  const frames: Uint8Array[] = []
  handoffBinary(peer, (bytes) => frames.push(bytes), h.now())
  for (const bytes of frames) {
    const frame = decodeStrict(FrameSchema, bytes)
    if (digest && frame.body.case === "hello") frame.body.value.contractDigest = digest
    await h.relay.handleAgentMessage(id, encodeStrict(FrameSchema, frame).slice().buffer)
  }
  h.receive(id)
  await h.send(id)
  h.receive(id)
  return peer
}

const closedFor = (h: Relay, id: string) => h.close.filter((entry) => entry.id === id).map((entry) => [entry.code, entry.reason])
const changed = [[1012, "EPOCH:computer-contract"]]

describe("a browser learns whether the connected computer speaks its contract", () => {
  test("given an older computer is connected, when a browser connects, then it is told the computer differs", async () => {
    const h = await harness()
    await computer(h, "computer", older)
    const page = await h.attach("page")
    expect(page.state).toBe("established")
    expect(page.hasMatchingContract).toBe(false)
  })

  test("given a current computer is connected, when a browser connects, then it is told the computer matches and stays connected", async () => {
    const h = await harness()
    await computer(h, "computer", current)
    const page = await h.attach("page")
    expect(page.hasMatchingContract).toBe(true)
    expect(closedFor(h, "page")).toEqual([])
  })

  test("given a page open before any computer, when an older computer connects, then the page reconnects and is told it differs", async () => {
    const h = await harness()
    const page = await h.attach("page")
    expect(page.hasMatchingContract).toBe(true)
    await computer(h, "computer", older)
    expect(closedFor(h, "page")).toEqual(changed)
    expect((await h.attach("page-again")).hasMatchingContract).toBe(false)
    expect(closedFor(h, "page-again")).toEqual([])
  })

  test("given a page open before any computer, when a current computer connects, then the page stays connected", async () => {
    const h = await harness()
    await h.attach("page")
    await computer(h, "computer", current)
    expect(closedFor(h, "page")).toEqual([])
  })

  test("given a page on an older computer, when that computer drops and returns unchanged, then no page reconnects", async () => {
    const h = await harness()
    await computer(h, "computer", older)
    await h.attach("page")
    h.relay.detach("computer")
    const meanwhile = await h.attach("meanwhile")
    expect(meanwhile.hasMatchingContract).toBe(false)
    await computer(h, "computer-again", older)
    expect(closedFor(h, "page")).toEqual([])
    expect(closedFor(h, "meanwhile")).toEqual([])
  })

  test("given a page on an older computer, when the computer is updated, then the page reconnects and is told it matches", async () => {
    const h = await harness()
    await computer(h, "computer", older)
    await h.attach("page")
    h.relay.detach("computer")
    await computer(h, "updated", current)
    expect(closedFor(h, "page")).toEqual(changed)
    expect((await h.attach("page-again")).hasMatchingContract).toBe(true)
  })

  test("given a page on a current computer, when the computer is set back, then the page reconnects and is told it differs", async () => {
    const h = await harness()
    await computer(h, "computer", current)
    await h.attach("page")
    h.relay.detach("computer")
    await computer(h, "set-back", older)
    expect(closedFor(h, "page")).toEqual(changed)
    expect((await h.attach("page-again")).hasMatchingContract).toBe(false)
  })

  test("given a request waiting for a computer that returns as another version, when it returns, then the request is not sent to it", async () => {
    const h = await harness()
    await computer(h, "computer", current)
    const page = await h.attach("page")
    h.relay.detach("computer")
    const operation = operations.find((item) => item.diagnosticName === "session.todo.list")!
    page.request(
      operation.operationId,
      create(ScopeSchema, { target: { case: "session", value: "ses_1" } }),
      encodeStrict(session_todo_list_RequestSchema, create(session_todo_list_RequestSchema, { params: { sessionID: { encoding: { case: "utf8", value: "ses_1" } } } })),
      512,
      h.now(),
    )
    const sending = h.send("page")
    await Bun.sleep(10)
    const back = await computer(h, "set-back", older)
    await sending
    expect(closedFor(h, "page")).toEqual(changed)
    expect(h.receive("set-back").flatMap((entry) => entry.decisions).filter((entry) => entry.type === "dispatch")).toEqual([])
    expect(back.options.role).toBe(PeerRole.AGENT)
  })

  test("given the relay slept with a page on an older computer, when it wakes, then new pages are still told it differs and only an update reconnects them", async () => {
    const before = await harness()
    await computer(before, "computer", older)
    await before.attach("page")
    const snapshot = before.relay.snapshot()!
    const h = await harness()
    const identity = (connectionID: string) => ({
      connectionID,
      role: connectionID === "computer" ? "agent" as const : "client" as const,
      ownerID: "owner",
      deviceID: "device",
      browserSessionID: connectionID,
      credentialExpiresAt: 1_000_000,
    })
    h.relay.resume(snapshot.device, snapshot.peers.map((peer) => ({ identity: identity(peer.connectionID), peer })))
    expect((await h.attach("later")).hasMatchingContract).toBe(false)
    expect(closedFor(h, "page")).toEqual([])
    h.relay.detach("computer")
    await computer(h, "updated", current)
    expect(closedFor(h, "page")).toEqual(changed)
    expect(closedFor(h, "later")).toEqual(changed)
  })

  test("given an older computer is connected, when another account's browser asks, then it is refused and told nothing", async () => {
    const h = await harness()
    await computer(h, "computer", older)
    await h.attach("stranger", "client", { ownerID: "someone-else" })
    expect(closedFor(h, "stranger")).toEqual([[4403, "DIRECTION"]])
    expect(h.receive("stranger")).toEqual([])
  })
})
