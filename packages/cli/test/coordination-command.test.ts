import { expect, test } from "bun:test"
import { InstallationVersion } from "@ycoding-ai/core/installation/version"
import { coordinationRequest } from "../src/commands/coordination"
import { v5Server } from "./fixture/v5-server"

test("CLI advertises Project management without starting a server", async () => {
  const child = Bun.spawn([process.execPath, new URL("../src/tui.ts", import.meta.url).pathname, "coordination", "--help"], { stdout: "pipe", stderr: "pipe" })
  const [stdout, stderr, exit] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited])
  expect(exit).toBe(0)
  expect(stderr).toBe("")
  expect(stdout).toContain("Manage Projects")
  expect(stdout).toContain("list, get, create, update or delete")
})

test("CLI rejects malformed routing and JSON before transport", () => {
  for (const action of ["unknown", "../session", "settings"]) expect(() => coordinationRequest(action, "cgrp_one")).toThrow()
  for (const id of [undefined, "bad", "cgrp_../escape"]) expect(() => coordinationRequest("get", id)).toThrow()
  for (const data of ["null", "[]", "1", "{"]) expect(() => coordinationRequest("create", undefined, data)).toThrow()
  expect(() => coordinationRequest("list", "cgrp_one")).toThrow()
  for (const action of ["get", "delete"]) expect(() => coordinationRequest(action, "cgrp_one", "{}")).toThrow()
  expect(() => coordinationRequest("update", "cgrp_one")).toThrow()
})

const participant = (sessionID: string) => ({ sessionID, title: "Synthetic", location: { directory: "/tmp/project" }, state: "idle", lastActivity: 0, pending: [] })
const detail = (name: string, revision: number) => ({ id: "cgrp_one", name, revision, active: false, master: participant("ses_master"), members: [], settings: { concurrency: null }, time: { created: 0, updated: 0 } })
const summary = { id: "cgrp_one", name: "Project", revision: 1, active: false, masterSessionID: "ses_master", memberCount: 0, settings: { concurrency: null }, time: { created: 0, updated: 0 } }

test("CLI sends the five Project operations over v5, prints data envelopes, accepts empty deletion and preserves backend errors", async () => {
  const seen: { name: string; data: unknown }[] = []
  const httpRequests: string[] = []
  const server = v5Server((name, data) => {
    if (name === "health.get") return { data: { healthy: true, version: InstallationVersion, pid: process.pid } }
    seen.push({ name, data })
    if (name === "coordination.list") return { data: [summary] }
    if (name === "coordination.get") return { data: detail("Project", 1) }
    if (name === "coordination.create") return { data: detail("Project", 1) }
    if (name === "coordination.delete") return { data: {} }
    if (name === "coordination.update") {
      const revision = (data as { payload: { revision: number } }).payload.revision
      return revision === 1 ? { data: detail("Renamed", 2) } : { _tag: "CoordinationError", reason: "conflict", message: "Stale revision" }
    }
    throw new Error(`Unexpected operation: ${name}`)
  }, { httpRequests })
  const run = async (...args: string[]) => {
    const child = Bun.spawn([process.execPath, new URL("../src/tui.ts", import.meta.url).pathname, "coordination", ...args, "--server", server.url], { stdin: "ignore", stdout: "pipe", stderr: "pipe" })
    const [stdout, stderr, exit] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited])
    return { stdout, stderr, exit }
  }
  try {
    const listed = await run("list")
    expect(listed.exit).toBe(0)
    expect(JSON.parse(listed.stdout)).toEqual({ data: [summary] })
    const got = await run("get", "--group", "cgrp_one")
    expect(got.exit).toBe(0)
    expect(JSON.parse(got.stdout)).toEqual({ data: detail("Project", 1) })
    const body = { name: "Project", masterSessionID: "ses_master", memberSessionIDs: [] }
    const created = await run("create", "--data", JSON.stringify(body))
    expect(created.exit).toBe(0)
    expect(JSON.parse(created.stdout)).toEqual({ data: detail("Project", 1) })
    const updated = await run("update", "--group", "cgrp_one", "--data", '{"revision":1,"name":"Renamed"}')
    expect(updated.exit).toBe(0)
    expect(JSON.parse(updated.stdout)).toEqual({ data: detail("Renamed", 2) })
    const deleted = await run("delete", "--group", "cgrp_one")
    expect(deleted.exit).toBe(0)
    expect(deleted.stderr).toBe("")
    expect(deleted.stdout).toBe("")
    const stale = await run("update", "--group", "cgrp_one", "--data", '{"revision":2}')
    expect(stale.exit).toBe(1)
    expect(stale.stdout).toBe("")
    expect(stale.stderr).toContain("Stale revision")
    expect(seen).toEqual([
      { name: "coordination.list", data: {} },
      { name: "coordination.get", data: { params: { groupID: "cgrp_one" } } },
      { name: "coordination.create", data: { payload: body } },
      { name: "coordination.update", data: { params: { groupID: "cgrp_one" }, payload: { revision: 1, name: "Renamed" } } },
      { name: "coordination.delete", data: { params: { groupID: "cgrp_one" } } },
      { name: "coordination.update", data: { params: { groupID: "cgrp_one" }, payload: { revision: 2 } } },
    ])
    expect(httpRequests.filter((request) => request.includes("/api/coordination"))).toEqual([])
  } finally { await server.close() }
}, 60000)
