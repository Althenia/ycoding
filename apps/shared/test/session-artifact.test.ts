import { expect, test } from "bun:test"
import { decodeRemoteResult, encodeStrict, parseClientMessage } from "../src/remote/index"
import { prepareRemoteRequest, readWireMessage, writeWireMessage } from "../src/remote/wire"

const operation = "session.artifact.read"
const sessionID = "ses_artifact"
const entry = { path: "report/index.html", offset: Number.MAX_SAFE_INTEGER, length: 1_048_576 }
const parse = (input: unknown, target: string | undefined = sessionID) => parseClientMessage(JSON.stringify({
  type: "request", id: "req_artifact", operation, sessionID: target || undefined, input,
}))

test("remote artifact reads require a Session and bounded integer ranges", () => {
  expect(parse(entry).ok).toBe(true)
  expect(parse({ ...entry, resource: "assets/media.mp4", length: 0 }).ok).toBe(true)
  expect(parse(entry, "").ok).toBe(false)
  for (const input of [
    undefined, { path: entry.path }, { ...entry, directory: "/different" }, { ...entry, path: "" },
    { ...entry, resource: "" }, { ...entry, resource: "x".repeat(4097) },
    { ...entry, offset: Number.MAX_SAFE_INTEGER + 1 }, { ...entry, offset: -1 }, { ...entry, offset: 0.5 },
    { ...entry, length: 1_048_577 }, { ...entry, length: -1 }, { ...entry, length: 0.5 },
  ]) expect(parse(input).ok).toBe(false)
})

test("the v5 artifact codec preserves bytes and converts size to a safe JS number", () => {
  const input = { ...entry, resource: "assets/media.mp4" }
  const request = prepareRemoteRequest(operation, { sessionID, input })
  expect(request.codec.operation.operationId).toBe(5056)
  expect(request.payload.byteLength).toBeGreaterThan(0)
  const schema = request.codec.result.schema
  const data = Uint8Array.of(0, 255)
  const wire = encodeStrict(schema, writeWireMessage(schema, { data, size: Number.MAX_SAFE_INTEGER }))
  expect(readWireMessage(schema, decodeRemoteResult(operation, { typeName: schema.typeName, payload: wire }))).toEqual({
    data, size: Number.MAX_SAFE_INTEGER,
  })
  expect(() => encodeStrict(schema, writeWireMessage(schema, { data, size: BigInt(Number.MAX_SAFE_INTEGER) + 1n }))).toThrow()
  expect(() => encodeStrict(schema, writeWireMessage(schema, { data: new Uint8Array(1_048_577), size: 1_048_577 }))).toThrow()
  expect(() => prepareRemoteRequest(operation, { sessionID, input: { ...input, length: 1_048_577 } })).toThrow()
})
