import { expect, test } from "bun:test"
import { WireLimit } from "@ycoding-ai/remote"
import { MOQ_REQUEST_ERROR_DOES_NOT_EXIST } from "../../../shared/src/protocol/v5/moq"
import { fillWindow, transportFixture } from "../../test/wire-peer"
import { describeOutcome } from "./outcome"
import type { RemoteRequestOutcome, RemoteResendRequest } from "./transport"

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0))

function resendFixture(admission: boolean) {
  const admitted: RemoteResendRequest[] = []
  const f = transportFixture({
    revision: () => 7,
    admit: (request) => {
      admitted.push(request)
      return admission
    },
  })
  return { f, admitted }
}

/** One request that is written and one that is only queued behind the rate window, then a dropped socket. */
async function dropWithSentAndQueued(f: ReturnType<typeof transportFixture>, operation: string) {
  const reads = WireLimit.CLIENT_RATE - 5
  await fillWindow(f, reads)
  const sent = f.transport.request(operation, { sessionID: "ses_a", timeoutMs: 0 })
  const queued = f.transport.request(operation, { sessionID: "ses_a", timeoutMs: 0 })
  expect(f.sockets[0]!.requests().slice(reads)).toEqual([expect.objectContaining({ operation, sessionID: "ses_a" })])
  f.sockets[0]!.drop()
  return { sent, queued }
}

async function reopen(f: ReturnType<typeof transportFixture>) {
  f.advance(1)
  f.sockets[1]!.open()
  await settle()
}

test("REQ-WIRE-009 a request proven never written is resent once when the fence admits it", async () => {
  const { f, admitted } = resendFixture(true)
  try {
    const { sent, queued } = await dropWithSentAndQueued(f, "session.interrupt")
    expect(await sent).toMatchObject({ status: "unknown" })
    await reopen(f)
    const second = f.sockets[1]!
    expect(second.requests()).toEqual([expect.objectContaining({ operation: "session.interrupt", sessionID: "ses_a" })])
    second.result(second.dispatches[0]!, { data: {} })
    expect(await queued).toMatchObject({ status: "ok" })
    expect(admitted).toEqual([{ operation: "session.interrupt", sessionID: "ses_a", issuedRevision: 7 }])
    expect(f.sockets[0]!.requests().filter((request) => request.operation === "session.interrupt")).toHaveLength(1)
  } finally {
    f.transport.close()
  }
})

test("REQ-WIRE-009 a request proven never written is not resent when the fence rejects it", async () => {
  const { f, admitted } = resendFixture(false)
  try {
    const { queued } = await dropWithSentAndQueued(f, "session.interrupt")
    await reopen(f)
    const outcome = await queued
    expect(outcome).toEqual({ status: "unavailable", reason: "connection-changed" })
    expect(describeOutcome(outcome as Exclude<RemoteRequestOutcome, { status: "ok" }>, "Interrupt")).toBe(
      "Interrupt was not sent again because the connection changed. Check the current state, then try again.",
    )
    expect(admitted).toHaveLength(1)
    expect(f.sockets[1]!.requests()).toEqual([])
  } finally {
    f.transport.close()
  }
})

test("REQ-WIRE-009 a request whose transmission is uncertain is never resent and names the changed connection", async () => {
  const { f, admitted } = resendFixture(true)
  try {
    const { sent } = await dropWithSentAndQueued(f, "session.interrupt")
    const outcome = await sent
    expect(outcome).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
    expect(describeOutcome(outcome as Exclude<RemoteRequestOutcome, { status: "ok" }>, "Interrupt")).toContain(
      "connection changed",
    )
    await reopen(f)
    expect(f.sockets[1]!.requests()).toHaveLength(1)
    expect(admitted).toHaveLength(1)
  } finally {
    f.transport.close()
  }
})

test("REQ-WIRE-009 resendUnsent never resends a cancelled request or a transmitted mutation", async () => {
  const { f, admitted } = resendFixture(true)
  try {
    const outcome = f.transport.request("session.interrupt", { sessionID: "ses_a", timeoutMs: 15 })
    expect(f.sockets[0]!.requests()).toEqual([expect.objectContaining({ operation: "session.interrupt" })])
    f.advance(15)
    expect(await outcome).toMatchObject({ status: "unknown", error: { code: "outcome_unknown" } })
    f.sockets[0]!.drop()
    await reopen(f)
    expect(f.sockets[1]!.requests()).toEqual([])
    expect(admitted).toEqual([])
  } finally {
    f.transport.close()
  }
})

test("a socket close after a sent read's deadline does not turn it into an unknown outcome", async () => {
  const { f, admitted } = resendFixture(true)
  try {
    const outcome = f.transport.request("session.get", { sessionID: "ses_a", timeoutMs: 40 })
    expect(f.sockets[0]!.requests()).toEqual([expect.objectContaining({ operation: "session.get" })])
    f.clock.now = 40
    f.sockets[0]!.drop()
    expect(await outcome).toMatchObject({ status: "failed", error: { code: "timeout" } })
    await reopen(f)
    expect(f.sockets[1]!.requests()).toEqual([])
    expect(admitted).toEqual([])
  } finally { f.transport.close() }
})

test.each([
  ["read", "workspace.list", {}],
  ["mutation", "notice.read", { ids: ["notice_1"] }],
] as const)("a typed AGENT_UNAVAILABLE %s settles at once, so the machine reads as offline, and is not re-issued", async (_kind, operation, input) => {
  const { f, admitted } = resendFixture(true)
  try {
    const request = f.transport.request(operation, { input, timeoutMs: 0 })
    const socket = f.sockets[0]!
    socket.error(socket.dispatches[0]!, "ycoding.v5.Connector_Error", { code: "agent_unavailable", message: "agent-unavailable: no machine connection" })
    expect(await request).toEqual({ status: "failed", error: { code: "agent_unavailable", message: "agent-unavailable: no machine connection" } })
    socket.control({ case: "inventoryInvalidated", value: {} })
    await settle()
    expect(socket.requests()).toHaveLength(1)
    expect(admitted).toEqual([])
  } finally {
    f.transport.close()
  }
})

test("a typed OUTCOME_UNKNOWN settles as unknown and is never replayed", async () => {
  const { f, admitted } = resendFixture(true)
  try {
    const write = f.transport.request("notice.read", { input: { ids: ["notice_1"] }, timeoutMs: 0 })
    const socket = f.sockets[0]!
    socket.error(socket.dispatches[0]!, "ycoding.v5.Connector_Error", { code: "outcome_unknown", message: "agent-lost: the machine disconnected after the request was forwarded" })
    expect(await write).toEqual({
      status: "unknown",
      error: { code: "outcome_unknown", message: "agent-lost: the machine disconnected after the request was forwarded" },
    })
    socket.control({ case: "inventoryInvalidated", value: {} })
    await settle()
    expect(socket.requests()).toHaveLength(1)
    expect(admitted).toEqual([])
  } finally {
    f.transport.close()
  }
})

test.each([
  ["agent-unavailable", "agent_unavailable"],
  ["agent-lost", "agent_unavailable"],
  ["source-epoch-changed", "agent_unavailable"],
  ["agent offline", "agent_unavailable"],
  ["agent disconnected", "agent_unavailable"],
  ["not found", "not_found"],
] as const)("a track rejected with %p settles the subscribe as %p", async (reason, code) => {
  const f = transportFixture({
    mode: "tracks",
    trackSubscribe: (requestID, _track, socket) => socket.rejectTrackSubscribe(requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, reason),
  })
  try {
    expect(await f.transport.request("event.subscribe", { sessionID: "ses_a" })).toEqual({ status: "failed", error: { code, message: reason } })
    expect(f.transport.status().kind).toBe("open")
  } finally {
    f.transport.close()
  }
})

test("a never-written read expires during reconnect without resending", async () => {
  const { f, admitted } = resendFixture(true)
  try {
    await fillWindow(f, WireLimit.CLIENT_RATE - 4)
    const result = f.transport.request("session.get", { sessionID: "ses_a", timeoutMs: 50 })
    f.advance(20)
    f.sockets[0]!.drop()
    await Promise.resolve()
    f.advance(30)
    expect(await result).toMatchObject({ status: "failed", error: { code: "timeout" } })
    f.sockets[1]!.open()
    await settle()
    expect(f.sockets[1]!.requests()).toEqual([])
    expect(admitted).toEqual([])
  } finally { f.transport.close() }
})

test("a read resent after reconnect retains the remaining deadline", async () => {
  const { f } = resendFixture(true)
  try {
    await fillWindow(f, WireLimit.CLIENT_RATE - 4)
    const result = f.transport.request("session.get", { sessionID: "ses_a", timeoutMs: 50 })
    f.advance(20)
    f.sockets[0]!.drop()
    await reopen(f)
    const socket = f.sockets[1]!
    expect(socket.requests()).toEqual([expect.objectContaining({ operation: "session.get" })])
    f.advance(29)
    expect(await result).toMatchObject({ status: "failed", error: { code: "timeout" } })
    expect(socket.cancelled.has(socket.dispatches[0]!.requestID)).toBe(true)
  } finally { f.transport.close() }
})

test("aborting a read awaiting reconnect cancels the wait without resending", async () => {
  const { f, admitted } = resendFixture(true)
  try {
    await fillWindow(f, WireLimit.CLIENT_RATE - 4)
    const controller = new AbortController()
    const result = f.transport.request("session.get", { sessionID: "ses_a", timeoutMs: 50, signal: controller.signal })
    f.sockets[0]!.drop()
    await Promise.resolve()
    controller.abort()
    const outcome = await result
    expect(outcome).toEqual({ status: "unavailable", reason: "cancelled" })
    if (outcome.status === "ok") throw new Error("Unexpected successful read")
    expect(describeOutcome(outcome, "Session")).toBe("Session was cancelled.")
    await reopen(f)
    expect(f.sockets[1]!.requests()).toEqual([])
    expect(admitted).toEqual([])
  } finally { f.transport.close() }
})
