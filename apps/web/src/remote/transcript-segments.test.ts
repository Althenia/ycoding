import { expect, test } from "bun:test"
import { WireLimit, encodeStrict } from "@ycoding-ai/remote"
import { prepareRemoteRequest, writeWireMessage } from "@ycoding-ai/remote/wire"
import { Session_Message_InfoSchema } from "../../../shared/src/protocol/generated/v5/ycoding/v5/session_pb"
import { inventory, materializePage } from "./transcript-segments"

const owner = "ses_test"
const id = "msg_stable"
const revision = "first"
const header = { session: { id: owner }, sourceEpoch: "epoch", watermark: { aggregateID: owner, seq: 8 }, messages: [] }
const message = { type: "user", id, text: "test", time: { created: 2 } }
const encoded = encodeStrict(Session_Message_InfoSchema, writeWireMessage(Session_Message_InfoSchema, message))
const hash = async (bytes: Uint8Array) => Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes.slice())), (n) => n.toString(16).padStart(2, "0")).join("")

test("immutable row matches bind to source, owner, identity, revision and complete bytes", async () => {
  const digest = await hash(encoded)
  const row = { messageID: id, revision, encodedBytes: encoded.length }
  const segment = { revision: digest, data: encoded }
  const full = { rows: [{ row, references: [digest] }], segments: [segment] }
  const first = await materializePage({ ...header, transcript: full }, owner)
  expect(first?.value.messages).toEqual([message])
  expect(inventory(first?.page)).toEqual({ sourceEpoch: "epoch", rows: [row], segments: [digest] })
  const hit = { ...header, transcript: { rows: [{ row }], segments: [] } }
  expect((await materializePage(hit, owner, first!.page))?.value.messages[0]).toBe(first!.value.messages[0])
  const other = "ses_other"
  expect(await materializePage({ ...hit, session: { id: other }, watermark: { aggregateID: other, seq: 8 } }, other, first!.page)).toBeUndefined()
  for (const invalid of [{ ...hit, sourceEpoch: "another" }, { ...hit, session: { id: "ses_other" } },
    { ...hit, watermark: { aggregateID: "ses_other" } }, { ...hit, messages: [message] },
    ...[{ rows: [{ row, references: [digest] }], segments: [{ ...segment, data: Uint8Array.of(0) }] },
      { ...full, rows: [{ row: { ...row, messageID: "msg_other" }, references: [digest] }] },
      { ...full, rows: [{ row: { ...row, encodedBytes: 1 }, references: [digest] }] },
      { rows: [{ row: { ...row, revision: "changed" } }], segments: [] },
      { ...full, segments: [segment, segment] }, { ...full, rows: [...full.rows, ...full.rows] }].map((transcript) => ({ ...header, transcript }))]) {
    expect(await materializePage(invalid, owner, first!.page)).toBeUndefined()
  }
})


test("page claims with long multibyte IDs fit the inline snapshot request", () => {
  const ids = Array.from({ length: 100 }, (_, n) => `msg_${"界".repeat(120)}${n}`)
  const rows = new Map(ids.map((messageID) => [messageID, { messageID, revision: "a".repeat(64), refs: [], message: {}, size: 10 }]))
  const segments = new Map(Array.from({ length: 512 }, (_, n) => [n.toString(16).padStart(64, "0"), new Uint8Array(1)] as const))
  const transcript = inventory({ sessionID: owner, sourceEpoch: "epoch", rows, segments, size: 1000 })
  const request = prepareRemoteRequest("session.snapshot", { sessionID: owner, input: { limit: 100, transcript } })
  expect(request.payload.byteLength).toBeLessThanOrEqual(WireLimit.INLINE_BODY_BYTES)
  expect(transcript.rows).toHaveLength(100)
})
