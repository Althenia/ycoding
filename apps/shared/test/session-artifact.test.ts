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
  expect(parse({ ...entry, artifactID: "task:ses_artifact:run4", expectedRevision: "v1:10:0:1:abcd" }).ok).toBe(true)
  expect(parse(entry, "").ok).toBe(false)
  for (const input of [
    undefined, { path: entry.path }, { ...entry, directory: "/different" }, { ...entry, path: "" },
    { ...entry, resource: "" }, { ...entry, resource: "x".repeat(4097) },
    { ...entry, artifactID: "" }, { ...entry, artifactID: "x".repeat(513) },
    { ...entry, expectedRevision: "" }, { ...entry, expectedRevision: "x".repeat(257) },
    { ...entry, offset: Number.MAX_SAFE_INTEGER + 1 }, { ...entry, offset: -1 }, { ...entry, offset: 0.5 },
    { ...entry, length: 1_048_577 }, { ...entry, length: -1 }, { ...entry, length: 0.5 },
  ]) expect(parse(input).ok).toBe(false)
})

test("the v5 artifact codec preserves bytes and converts size to a safe JS number", () => {
  const input = { ...entry, resource: "assets/media.mp4", artifactID: "task:ses_artifact:run4", expectedRevision: "v1:2:0:1:abcd" }
  const request = prepareRemoteRequest(operation, { sessionID, input })
  expect(request.codec.operation.operationId).toBe(5056)
  expect(request.payload.byteLength).toBeGreaterThan(0)
  const schema = request.codec.result.schema
  const data = Uint8Array.of(0, 255)
  const wire = encodeStrict(schema, writeWireMessage(schema, { data, size: Number.MAX_SAFE_INTEGER, revision: "v1:2:0:1:abcd", mime: "video/mp4" }))
  expect(readWireMessage(schema, decodeRemoteResult(operation, { typeName: schema.typeName, payload: wire }))).toEqual({
    data, size: Number.MAX_SAFE_INTEGER, revision: "v1:2:0:1:abcd", mime: "video/mp4",
  })
  expect(() => encodeStrict(schema, writeWireMessage(schema, { data, size: BigInt(Number.MAX_SAFE_INTEGER) + 1n }))).toThrow()
  expect(() => encodeStrict(schema, writeWireMessage(schema, { data: new Uint8Array(1_048_577), size: 1_048_577 }))).toThrow()
  expect(() => prepareRemoteRequest(operation, { sessionID, input: { ...input, length: 1_048_577 } })).toThrow()
})

test("session.artifact.resolve and session.artifact.list validate inputs and round-trip v5 wire payloads", () => {
  const parseOp = (op: string, input: unknown, target: string | undefined = sessionID) => parseClientMessage(JSON.stringify({
    type: "request", id: "req_art_op", operation: op, sessionID: target || undefined, input,
  }))
  expect(parseOp("session.artifact.resolve", { path: "~/.ycoding/data/tasks/ses_artifact/evidence-run4/" }).ok).toBe(true)
  expect(parseOp("session.artifact.resolve", { artifactID: "task:ses_artifact:run4", subpath: "videos" }).ok).toBe(true)
  expect(parseOp("session.artifact.resolve", {}).ok).toBe(false)
  expect(parseOp("session.artifact.resolve", { path: "" }).ok).toBe(false)
  expect(parseOp("session.artifact.resolve", { path: "x" }, "").ok).toBe(false)

  expect(parseOp("session.artifact.list", { artifactID: "task:ses_artifact:run4", limit: 100, filter: "shot", kind: "image", cursor: "v1:f:shot-001.png" }).ok).toBe(true)
  expect(parseOp("session.artifact.list", {}).ok).toBe(false)
  expect(parseOp("session.artifact.list", { artifactID: "task:ses_artifact:run4", limit: 201 }).ok).toBe(false)
  expect(parseOp("session.artifact.list", { artifactID: "task:ses_artifact:run4", limit: 0 }).ok).toBe(false)

  const resolveReq = prepareRemoteRequest("session.artifact.resolve", { sessionID, input: { path: "~/.ycoding/data/tasks/ses_artifact/evidence-run4/" } })
  expect(resolveReq.codec.operation.operationId).toBe(5059)
  const resolveSchema = resolveReq.codec.result.schema
  const resolvePayload = {
    artifactID: "task:ses_artifact:run4", ownerSessionID: sessionID, runID: "run4",
    displayName: "evidence-run4", resolvedPath: "/tmp/tasks/ses_artifact/evidence-run4",
    kind: "directory", mime: "inode/directory", size: 0, modifiedMs: 1_700_000_000_000,
    revision: "dir:312:1:abcd", status: "ready", entryCount: 312, actions: ["browse"],
  }
  const resolveWire = encodeStrict(resolveSchema, writeWireMessage(resolveSchema, resolvePayload))
  expect(readWireMessage(resolveSchema, decodeRemoteResult("session.artifact.resolve", { typeName: resolveSchema.typeName, payload: resolveWire }))).toEqual(resolvePayload)

  const listReq = prepareRemoteRequest("session.artifact.list", { sessionID, input: { artifactID: "task:ses_artifact:run4", limit: 100 } })
  expect(listReq.codec.operation.operationId).toBe(5060)
  const listSchema = listReq.codec.result.schema
  const listPayload = {
    artifactID: "task:ses_artifact:run4", revision: "dir:312:1:abcd", subpath: "", totalCount: 312,
    items: [{ path: "shot-001.png", name: "shot-001.png", kind: "image", mime: "image/png", size: 128, modifiedMs: 1_700_000_000_000, revision: "v1:128:1:1:abcd", thumbnail: true }],
    nextCursor: "v1:f:shot-001.png",
  }
  const listWire = encodeStrict(listSchema, writeWireMessage(listSchema, listPayload))
  expect(readWireMessage(listSchema, decodeRemoteResult("session.artifact.list", { typeName: listSchema.typeName, payload: listWire }))).toEqual(listPayload)
})
