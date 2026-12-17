import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import path from "node:path"
import { probeBlock, probeStop } from "./helper-stop"

const fakeHelper = `
import net from "node:net"
import { appendFileSync } from "node:fs"
const [, , flag, socket] = process.argv
if (flag !== "--interaction") process.exit(64)
const connection = net.createConnection(socket)
let buffer = ""
connection.on("data", (chunk) => {
  buffer += chunk.toString()
  const lines = buffer.split("\\n")
  buffer = lines.pop() ?? ""
  for (const line of lines) {
    appendFileSync(process.env.FAKE_FRAMES, line + "\\n")
    const command = JSON.parse(line)
    connection.write(JSON.stringify({ id: command.id, generation: command.generation, state: "ok" }) + "\\n")
  }
})
connection.on("close", () => process.exit(0))
`

const fakeV4Helper = `
import net from "node:net"
import { appendFileSync } from "node:fs"
const [, , , socket] = process.argv
const connection = net.createConnection(socket)
let buffer = ""
const target = { pid: 42, started: "1", bundleID: "local.synthetic.BuildSettings", windowID: 7 }
const reply = (value) => connection.write(JSON.stringify(value) + "\\n")
connection.on("data", (chunk) => {
  buffer += chunk.toString()
  const lines = buffer.split("\\n")
  buffer = lines.pop() ?? ""
  for (const line of lines) {
    appendFileSync(process.env.FAKE_FRAMES, line + "\\n")
    const command = JSON.parse(line)
    const base = { id: command.id, generation: command.generation, state: "ok" }
    if (command.operation === "hello") reply({ ...base, version: 4, capabilities: { modes: ["background", "attended", "show_me"], permissions: { accessibility: "granted" } } })
    if (command.operation === "inventory") reply({ ...base, targets: [{ target: { ...target, bundleID: "other" }, label: "Other" }, { target, label: "BuildSettings" }] })
    if (command.operation === "attach") reply({ ...base, lease: "11111111-1111-4111-8111-111111111111" })
    if (command.operation === "block") reply({ generation: command.generation, state: "blocked", lease: command.lease, stoppedAt: command.stoppedAt, blockedAt: command.stoppedAt + 250000 })
  }
})
connection.on("close", () => process.exit(0))
`

test("the v4 Stop probe attaches to the named app in attended mode and measures stoppedAt to blockedAt on the helper clock", async () => {
  const directory = mkdtempSync(path.join(tmpdir(), "helper-stop-"))
  const helper = path.join(directory, "helper.ts")
  const frames = path.join(directory, "frames.jsonl")
  writeFileSync(helper, fakeV4Helper)
  process.env.FAKE_FRAMES = frames
  const result = await probeBlock([process.execPath, helper], "local.synthetic.BuildSettings", 3)
  const sent = readFileSync(frames, "utf8").trim().split("\n").map((line) => JSON.parse(line))
  expect(sent.map((frame) => frame.operation)).toEqual(["hello", "inventory", "attach", "block"])
  expect(sent[0]).toMatchObject({ version: 3, maxVersion: 4, ownerPID: process.pid })
  expect(sent[2]).toMatchObject({ control: "attended", target: { bundleID: "local.synthetic.BuildSettings", windowID: 7 } })
  expect(sent[3]).toMatchObject({ lease: "11111111-1111-4111-8111-111111111111" })
  expect(typeof sent[3].stoppedAt).toBe("number")
  expect(result).toMatchObject({ version: 4, accessibility: "granted", attached: true, blockMilliseconds: 0.25 })
})

test("the v3 Stop probe handshakes as the owner, sends one detach per round and times every reply", async () => {
  const directory = mkdtempSync(path.join(tmpdir(), "helper-stop-"))
  const helper = path.join(directory, "helper.ts")
  const frames = path.join(directory, "frames.jsonl")
  writeFileSync(helper, fakeHelper)
  process.env.FAKE_FRAMES = frames
  const result = await probeStop([process.execPath, helper], 5)
  const sent = readFileSync(frames, "utf8").trim().split("\n").map((line) => JSON.parse(line))
  expect(sent[0]).toMatchObject({ id: 1, operation: "hello", ownerPID: process.pid, version: 3 })
  expect(sent.slice(1).map((frame) => [frame.id, frame.operation, frame.generation])).toEqual(
    [2, 3, 4, 5, 6].map((id) => [id, "detach", sent[0].generation]))
  expect(new Set(sent.slice(1).map((frame) => frame.lease)).size).toBe(5)
  expect(result.stop.count).toBe(5)
  expect(result.stop.p95).toBeGreaterThan(0)
  expect(result.refused).toBe(0)
})
