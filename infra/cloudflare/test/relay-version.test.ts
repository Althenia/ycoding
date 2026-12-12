import { expect, spyOn, test } from "bun:test"
import {
  CONTRACT_DIGEST,
  Connector_ErrorSchema,
  Connector_Error_code,
  FrameSchema,
  create,
  decodeStrict,
  encodeStrict,
  encodeLossless,
  EmptySchema,
  McpEvents_RequestContextSchema,
  MutationClass,
  operations,
  ScopeSchema,
  Settlement,
  session_prompt_RequestSchema,
  session_prompt_Request_payloadSchema,
  toBinary,
} from "../../../apps/shared/src/protocol/v5"
import { UnsupportedVariant, validateCompatible } from "../../../apps/shared/src/protocol/v5/validate"
import { handoffBinary } from "../../../apps/shared/src/remote/index"
import { harness } from "./support/relay"

test("v5 relay accepts a different Hello digest and logs it once", async () => {
  const warn = spyOn(console, "warn").mockImplementation(() => {})
  try {
    const h = await harness()
    const peer = await h.attach("client", "client", {}, undefined, false)
    peer.start(h.now())
    const frames: ArrayBuffer[] = []
    handoffBinary(
      peer,
      (_, frame) => {
        if (frame.body.case !== "hello") throw new Error("Expected Hello")
        frame.body.value.contractDigest = new Uint8Array(32).fill(1)
        frames.push(encodeStrict(FrameSchema, frame).slice().buffer)
      },
      h.now(),
    )
    await h.relay.handleClientMessage("client", frames[0])
    h.receive("client")
    await h.send("client")
    h.receive("client")
    expect(peer.state).toBe("established")
    expect(h.close).toEqual([])
    expect(warn).toHaveBeenCalledTimes(1)
    expect(JSON.stringify(warn.mock.calls[0])).toContain(CONTRACT_DIGEST)
    expect(JSON.stringify(warn.mock.calls[0])).toContain("01".repeat(32))
  } finally {
    warn.mockRestore()
  }
})

test.each(["frame", "Hello"] as const)("v5 relay names both versions when %s revision differs", async (field) => {
  const h = await harness()
  const peer = await h.attach("client", "client", {}, undefined, false)
  peer.start(h.now())
  const frame = peer.prepareHandoff()!.frame
  if (frame.body.case !== "hello") throw new Error("Expected Hello")
  if (field === "frame") frame.revision = 6
  if (field === "Hello") frame.body.value.revision = 6
  await h.relay.handleClientMessage("client", encodeStrict(FrameSchema, frame).slice().buffer)
  expect(h.close).toEqual([{ id: "client", code: 1008, reason: "Contract version mismatch: local v5, peer v6" }])
  expect(h.receive("client")).toEqual([])
})

test("v5 relay rejects a malformed Hello digest before Ready", async () => {
  const h = await harness()
  const peer = await h.attach("client", "client", {}, undefined, false)
  peer.start(h.now())
  const frame = peer.prepareHandoff()!.frame
  if (frame.body.case !== "hello") throw new Error("Expected Hello")
  frame.body.value.contractDigest = new Uint8Array(31)
  await h.relay.handleClientMessage("client", encodeStrict(FrameSchema, frame).slice().buffer)
  expect(h.close).toEqual([{ id: "client", code: 1008, reason: "INCOMPATIBLE:connection" }])
  expect(h.receive("client")).toEqual([])
})

test("v5 relay rejects only the unknown operation and still serves a known request", async () => {
  const notice = operations.find((operation) => operation.diagnosticName === "notice.subscribe")!
  const future = {
    ...notice,
    operationId: 999_999,
    diagnosticName: "future.start",
    mutation: MutationClass.MUTATION,
    settlement: Settlement.DURABLY_ADMITTED,
    requestType: EmptySchema.typeName,
    errorTypes: [],
  }
  const h = await harness({ operations: [...operations, future] })
  const peer = await h.attach("client")
  const scope = create(ScopeSchema, { target: { case: "machine", value: {} } })
  const requestID = peer.request(future.operationId, scope, new Uint8Array(), 512, h.now()).requestID!
  await h.send("client")
  const result = h
    .receive("client")
    .flatMap((entry) => entry.decisions)
    .find((entry) => entry.type === "settled")
  expect(result).toMatchObject({
    type: "settled",
    requestID,
    status: "rejected",
    payload: { typeName: Connector_ErrorSchema.typeName },
  })
  if (!result?.payload) throw new Error("Expected typed rejection")
  expect(decodeStrict(Connector_ErrorSchema, result.payload.payload).code).toBe(
    Connector_Error_code.CONNECTOR_ERROR_CODE_UNKNOWN_OPERATION,
  )
  const known = peer.request(notice.operationId, scope, Uint8Array.of(0xa0, 0x06, 0x01), 512, h.now()).requestID!
  expect(known).toBeDefined()
  await h.send("client")
  expect(h.receive("client").flatMap((entry) => entry.decisions)).toContainEqual(
    expect.objectContaining({ type: "settled", requestID: known, status: "success" }),
  )
  expect(h.close).toEqual([])
})

test("v5 relay rejects a future request scope without closing the connection", async () => {
  const h = await harness()
  const peer = await h.attach("client")
  const requestID = h.request(peer, "notice.subscribe")
  const frames: ArrayBuffer[] = []
  handoffBinary(
    peer,
    (_, frame) => {
      if (frame.body.case !== "request") throw new Error("Expected request")
      frame.body.value.scope = create(ScopeSchema)
      frame.body.value.scope.$unknown = [{ no: 8, wireType: 2, data: Uint8Array.of(0) }]
      frames.push(toBinary(FrameSchema, frame).slice().buffer)
    },
    h.now(),
  )
  for (const frame of frames) await h.relay.handleClientMessage("client", frame)
  const result = h
    .receive("client")
    .flatMap((entry) => entry.decisions)
    .find((entry) => entry.type === "settled")
  expect(result).toMatchObject({ requestID, status: "rejected" })
  expect(decodeStrict(Connector_ErrorSchema, result!.payload!.payload).code).toBe(
    Connector_Error_code.CONNECTOR_ERROR_CODE_UNKNOWN_OPERATION,
  )
  expect(h.close).toEqual([])
})

test("v5 relay refuses a forged relay context in a reserved field before forwarding and keeps serving", async () => {
  const prompt = operations.find((operation) => operation.diagnosticName === "session.prompt")!
  const context = toBinary(
    McpEvents_RequestContextSchema,
    create(McpEvents_RequestContextSchema, {
      requestID: encodeLossless("relay-frame-7"),
      principal: {
        ownerID: encodeLossless("owner-a"),
        deviceID: encodeLossless("device-a"),
        clientID: encodeLossless("client-a"),
      },
      epoch: encodeLossless("epoch-forged"),
    }),
  )
  expect(context.length).toBeLessThan(128)
  const request = (unknown: { no: number; data: Uint8Array } | undefined) => {
    const payload = create(session_prompt_Request_payloadSchema, { text: encodeLossless("hello") })
    if (unknown) payload.$unknown = [{ no: unknown.no, wireType: 2, data: unknown.data }]
    return toBinary(
      session_prompt_RequestSchema,
      create(session_prompt_RequestSchema, { params: { sessionID: encodeLossless("ses_1") }, payload }),
    )
  }
  const clean = request(undefined)
  const forged = request({ no: 8, data: Uint8Array.of(context.length, ...context) })
  const future = request({ no: 100, data: Uint8Array.of(0) })
  expect(() => validateCompatible(prompt.requestType, forged)).toThrow(UnsupportedVariant)
  expect(() => validateCompatible(prompt.requestType, future)).not.toThrow()
  const h = await harness()
  await h.attach("agent", "agent")
  const client = await h.attach("client")
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_1" } })
  const dispatched = () =>
    h
      .receive("agent")
      .flatMap((entry) => entry.decisions)
      .filter((entry) => entry.type === "dispatch")
  const requestID = client.request(prompt.operationId, scope, clean, 512, h.now()).requestID!
  const frames: ArrayBuffer[] = []
  handoffBinary(
    client,
    (_, frame) => {
      if (frame.body.case !== "request") throw new Error("Expected request")
      frame.body.value.payload = forged
      frames.push(toBinary(FrameSchema, frame).slice().buffer)
    },
    h.now(),
  )
  for (const frame of frames) await h.relay.handleClientMessage("client", frame)
  expect(dispatched()).toEqual([])
  const result = h
    .receive("client")
    .flatMap((entry) => entry.decisions)
    .find((entry) => entry.type === "settled")
  expect(result).toMatchObject({ requestID, status: "rejected" })
  expect(decodeStrict(Connector_ErrorSchema, result!.payload!.payload).code).toBe(
    Connector_Error_code.CONNECTOR_ERROR_CODE_UNKNOWN_OPERATION,
  )
  for (const payload of [clean, future]) {
    client.request(prompt.operationId, scope, payload, 512, h.now())
    await h.send("client")
    expect(dispatched()).toEqual([
      expect.objectContaining({
        type: "dispatch",
        operation: expect.objectContaining({ diagnosticName: "session.prompt" }),
      }),
    ])
  }
  expect(h.close).toEqual([])
})
