import { expect, test } from "bun:test"
import { readWireMessage } from "../src/remote/wire"
import { decodeRemoteResult } from "../src/remote/client"
import { Connector_Error_code, Connector_ErrorSchema, create, decodeCompatible, encodeLossless, encodeStrict, IndexNoticeSchema, TypedPayloadSchema } from "../src/protocol/v5/index"

const connectorError = (code: Connector_Error_code) =>
  create(TypedPayloadSchema, {
    typeName: Connector_ErrorSchema.typeName,
    payload: encodeStrict(Connector_ErrorSchema, create(Connector_ErrorSchema, { code, message: encodeLossless("agent-lost: The machine could not take this request") })),
  })

for (const code of [
  Connector_Error_code.CONNECTOR_ERROR_CODE_UNKNOWN_OPERATION,
  Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE,
  Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN,
])
  test(`a relay Connector_Error ${Connector_Error_code[code]} settles an operation that does not declare it`, () => {
    expect(decodeRemoteResult("session.snapshot", connectorError(code))).toMatchObject({ code })
  })

test("any other Connector_Error code stays a result type mismatch for an operation that does not declare it", () => {
  expect(() => decodeRemoteResult("session.snapshot", connectorError(Connector_Error_code.CONNECTOR_ERROR_CODE_FORBIDDEN))).toThrow(
    "Remote result type does not match its operation",
  )
})

test("index notice wire decoding preserves Usage and session labels in a mixed batch", () => {
  const read = (kind: number, state?: number, attentionNeed?: number) => {
    const encoded = encodeStrict(IndexNoticeSchema, create(IndexNoticeSchema, { kind, state, attentionNeed }))
    return readWireMessage(IndexNoticeSchema, decodeCompatible(IndexNoticeSchema, encoded))
  }
  expect(read(13)).toEqual({ kind: "INDEX_NOTICE_USAGE_UPDATED" })
  expect(read(6)).toEqual({ kind: "INDEX_NOTICE_QUOTA_PACE" })
  expect(read(3, 3, 1)).toMatchObject({ kind: "INDEX_NOTICE_ATTENTION", state: "INDEX_SESSION_STATE_ATTENTION" })
})
