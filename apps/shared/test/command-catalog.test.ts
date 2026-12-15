import { expect, test } from "bun:test"
import { prepareRemoteRequest, readWireMessage } from "../src/remote/wire"

test("catalog.get projects commands within the existing remote scopes only", () => {
  for (const scope of [{ sessionID: "ses_fixture" }, { workspaceID: "wsp_fixture" }]) {
    const full = prepareRemoteRequest("catalog.get", scope)
    expect(full.payload.byteLength).toBe(0)
    const read = prepareRemoteRequest("catalog.get", { ...scope, input: { commandsOnly: true } })
    expect(read.scope).toEqual(full.scope)
    expect(readWireMessage(read.codec.request.schema, read.codec.request.decode(read.payload))).toEqual({
      commandsOnly: true,
    })
  }
  expect(() => prepareRemoteRequest("command.list", { sessionID: "ses_fixture" })).toThrow("Unknown remote operation")
})
