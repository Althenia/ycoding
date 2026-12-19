import { expect, test } from "bun:test"
import { parseClientMessage } from "../src/remote/index"
import { prepareRemoteRequest, readWireMessage } from "../src/remote/wire"

const sessionID = "ses_parent"
const childID = "ses_child"
const message = { messageID: "msg_correction", delivery: "steer", text: "Use the new value" }
const request = (operation: string, input: Record<string, unknown>) => parseClientMessage(JSON.stringify({ type: "request", id: "r_team", operation, sessionID, input })).ok

test("parent-scoped steering and resume identify the exact child and reject extra authority", () => {
  for (const [operation, input, expected] of [
    ["session.subagent.message", { childID, ...message }, { params: { parentID: sessionID, childID }, payload: message }],
    ["session.subagent.resume", { childID }, { params: { parentID: sessionID, childID } }],
  ] as const) {
    expect(request(operation, input)).toBe(true)
    const wire = prepareRemoteRequest(operation, { sessionID, input })
    expect(readWireMessage(wire.codec.request.schema, wire.codec.request.decode(wire.payload))).toEqual(expected)
    expect(request(operation, { ...input, parentID: "ses_other" })).toBe(false)
  }
  expect(request("session.subagent.message", { childID, ...message, text: " " })).toBe(false)
})

test("shell control takes only an owned execution identity and never client commands or paths", () => {
  for (const action of ["stop", "remove", "restart", "restore"]) {
    const input = { shellID: "sh_job", action }
    const operation = "session.team.shell.control"
    expect(request(operation, input)).toBe(true)
    const wire = prepareRemoteRequest(operation, { sessionID, input })
    expect(readWireMessage(wire.codec.request.schema, wire.codec.request.decode(wire.payload))).toEqual({ payload: input })
    expect(request(operation, { ...input, command: "pwd" })).toBe(false)
    expect(request(operation, { ...input, cwd: "/tmp" })).toBe(false)
    expect(request(operation, { ...input, shellID: 42 })).toBe(false)
  }
})

test("recoverable removal and undo target only the scoped session without a directory or execution request", () => {
  for (const operation of ["session.archive", "session.unarchive"]) {
    expect(parseClientMessage(JSON.stringify({ type: "request", id: "r_archive", operation, sessionID })).ok).toBe(true)
    const wire = prepareRemoteRequest(operation, { sessionID })
    expect(readWireMessage(wire.codec.request.schema, wire.codec.request.decode(wire.payload))).toEqual({ params: { sessionID } })
    expect(request(operation, { resume: true })).toBe(false)
  }
})

test("skill comparisons read the selected session and resolve only distinct exact sources", () => {
  const read = prepareRemoteRequest("session.skills", { sessionID })
  expect(readWireMessage(read.codec.request.schema, read.codec.request.decode(read.payload))).toEqual({ params: { sessionID } })
  const operation = "session.resolveSkillConflict"
  const choice = { winner: "project:release", loser: "global:release" }
  expect(request(operation, choice)).toBe(true)
  const resolution = prepareRemoteRequest(operation, { sessionID, input: choice })
  expect(readWireMessage(resolution.codec.request.schema, resolution.codec.request.decode(resolution.payload))).toEqual({ params: { sessionID }, payload: choice })
  expect(request(operation, { ...choice, sessionID: childID })).toBe(false)
  expect(request(operation, { ...choice, loser: choice.winner })).toBe(false)
  expect(request(operation, { ...choice, winner: " " })).toBe(false)
  expect(request("session.skills", { directory: "/tmp" })).toBe(false)
})
