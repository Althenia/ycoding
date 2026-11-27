/** @jsxImportSource @opentui/solid */
import { expect, test } from "bun:test"
import { useCoordination } from "../src/context/coordination"
import { SubagentRailContent, swarmRows } from "../src/feature-plugins/sidebar/subagents"
import { events, expected, flatten, lineOf, mountSwarm, recorded } from "./fixture/swarm-execution"

function Rail() {
  const coordination = useCoordination()
  const rows = () => {
    const nodes = coordination.swarmOf(expected.masterID)
    return nodes ? swarmRows(nodes, coordination.blockedIn(nodes)) : []
  }
  return <SubagentRailContent tasks={[]} swarm={rows()} />
}

const mount = () => mountSwarm(() => <Rail />, { width: 110, height: 40 })

test("the recorded swarm events render the Master -> member -> subagent hierarchy, concurrent states and the blocked request", async () => {
  const { app, stream } = await mount()
  try {
    recorded.forEach((event) => stream.emit(event as never))
    await app.waitForFrame((frame) => frame.includes(expected.summary))
    const frame = app.captureCharFrame()
    const rows = flatten(expected.hierarchy)

    expect(rows.map((row) => row.title).map((title) => frame.indexOf(title))).toEqual(
      rows.map((row) => row.title).map((title) => frame.indexOf(title)).toSorted((a, b) => a - b),
    )
    rows.forEach((row) => {
      expect(frame.indexOf(row.title)).toBeGreaterThanOrEqual(0)
      const line = lineOf(frame, row.title)
      expect(line).toContain(`${row.role} · ${row.state}`)
      expect(line.indexOf(row.title)).toBe(line.search(/\S/) )
    })
    const column = (title: string) => lineOf(frame, title).indexOf(title)
    rows.forEach((row) =>
      rows
        .filter((other) => other.depth > row.depth)
        .forEach((other) => expect(column(other.title)).toBeGreaterThan(column(row.title))),
    )
    Object.entries(expected.counts)
      .filter(([, count]) => count > 0)
      .forEach(([bucket, count]) => expect(frame).toContain(`${count} ${bucket}`))
    expect(frame).toContain(expected.summary)
  } finally {
    app.renderer.destroy()
  }
})

test("a blocked subagent request shows its reason and never a running child", async () => {
  const { app, stream } = await mount()
  try {
    recorded.forEach((event) => stream.emit(event as never))
    await app.waitForFrame((frame) => frame.includes(expected.summary))
    const frame = app.captureCharFrame()
    const blocked = expected.blocked[0]!
    expect(blocked.running).toBe(false)
    const line = lineOf(frame, blocked.agent)
    expect(line).toContain("blocked")
    expect(line).not.toContain("running")
    expect(frame).toContain(blocked.reason)
    expect(frame.split("\n").filter((row) => row.includes(blocked.agent))).toHaveLength(1)
    expect(expected.counts.running).toBe(Object.values(expected.states).filter((state) => state === "running").length)
  } finally {
    app.renderer.destroy()
  }
})

test("answering the recorded permission request moves the waiting member back to idle", async () => {
  const { app, stream } = await mount()
  try {
    recorded.forEach((event) => stream.emit(event as never))
    await app.waitForFrame((frame) => frame.includes(expected.summary))
    const asked = events.find((event) => event.type === "permission.asked") as { data: { id: string; sessionID: string } }
    stream.emit({
      id: "evt_swarm_reply",
      created: 4000,
      type: "permission.replied",
      data: { sessionID: asked.data.sessionID, requestID: asked.data.id, reply: "once" },
    } as never)
    await app.waitForFrame((frame) => frame.includes("0 waiting") || !frame.includes("1 waiting"))
    const frame = app.captureCharFrame()
    expect(lineOf(frame, "Docs lane")).toContain("member · idle")
    expect(frame).not.toContain("waiting")
  } finally {
    app.renderer.destroy()
  }
})
