import { expect, test } from "bun:test"
import { parseClientMessage } from "../src/remote/index"
import { prepareRemoteRequest } from "../src/remote/wire"

const sessionID = "ses_transcript"
const segment = "a".repeat(64)
const row = { messageID: "msg_transcript", revision: "revision", encodedBytes: 4096 }
const claims = { sourceEpoch: "epoch", rows: [row], segments: [segment] }
const parse = (transcript: unknown) => parseClientMessage(JSON.stringify({
  type: "request", id: "req_transcript", operation: "session.snapshot", sessionID,
  input: { limit: 100, before: "older", transcript },
}))

test("snapshot claims are optional and independently bounded before dispatch", () => {
  expect(parse(undefined).ok).toBe(true)
  expect(parse({}).ok).toBe(true)
  expect(parse(claims).ok).toBe(true)
  expect(prepareRemoteRequest("session.snapshot", { sessionID, input: { limit: 100, transcript: claims } }).payload.byteLength).toBeGreaterThan(64)
  expect(parse({ ...claims, rows: [{ ...row, encodedBytes: 0 }] }).ok).toBe(false)
  expect(parse({ ...claims, rows: Array.from({ length: 101 }, () => row) }).ok).toBe(false)
  expect(parse({ ...claims, segments: [segment.toUpperCase()] }).ok).toBe(false)
  expect(parse({ ...claims, segments: Array.from({ length: 513 }, () => segment) }).ok).toBe(false)
})
