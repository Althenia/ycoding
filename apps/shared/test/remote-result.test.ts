import { expect, test } from "bun:test"
import { decodeRemoteResult } from "../src/remote/client"
import { Connector_Error_code, Connector_ErrorSchema, create, encodeLossless, encodeStrict, TypedPayloadSchema } from "../src/protocol/v5/index"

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
