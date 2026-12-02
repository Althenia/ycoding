import { expect, test } from "bun:test"
import { prepareRemoteRequest, readWireMessage } from "../src/remote/wire"

test("session.prompt carries an optional text upload through the public wire codec", () => {
  const request = prepareRemoteRequest("session.prompt", { sessionID: "ses_fixture", input: { text: "", textUpload: "upload_fixture" } })
  const decoded = readWireMessage(request.codec.request.schema, request.codec.request.decode(request.payload))
  expect(decoded).toMatchObject({ payload: { text: "", textUpload: "upload_fixture" } })
  const without = prepareRemoteRequest("session.prompt", { sessionID: "ses_fixture", input: { text: "hello" } })
  expect(readWireMessage(without.codec.request.schema, without.codec.request.decode(without.payload))).toMatchObject({ payload: { text: "hello" } })
})
