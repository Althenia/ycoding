import { expect, test } from "bun:test"
import { parseClientMessage, remoteOperationAccess, remoteOperations } from "../src/remote/index"
import { prepareRemoteRequest, readWireMessage } from "../src/remote/wire"

const operation = "coordination.continuity"
const groupID = "cgrp_example"
const parse = (input: unknown, sessionID?: string) =>
  parseClientMessage(JSON.stringify({ type: "request", id: "r_project", operation, input, sessionID }))

test("Project continuity is a machine read with a scoped optional opaque revision", () => {
  expect(remoteOperations).toContain(operation)
  expect(remoteOperationAccess[operation]).toBe("read")
  for (const input of [{ groupID }, { groupID, sinceRevision: "rev_123" }]) {
    expect(parse(input).ok).toBe(true)
    const read = prepareRemoteRequest(operation, { input })
    expect(read.scope.target.case).toBe("machine")
    expect(readWireMessage(read.codec.request.schema, read.codec.request.decode(read.payload))).toEqual({ params: input })
  }
  for (const input of [undefined, {}, { groupID: "ses_example" }, { groupID, sinceRevision: 1 }, { groupID, directory: "/tmp/demo" }, { groupID, resume: true }])
    expect(parse(input).ok).toBe(false)
  expect(parse({ groupID }, "ses_example").ok).toBe(false)
})
