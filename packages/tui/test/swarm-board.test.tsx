/** @jsxImportSource @opentui/solid */
import { expect, test } from "bun:test"
import { eventTime } from "../src/routes/session/swarm-board"
import { events, expected, flatten, lineOf, mountSwarm, recorded } from "./fixture/swarm-execution"

type Swarm = Awaited<ReturnType<typeof mountSwarm>>

async function ready(swarm: Swarm) {
  recorded.forEach((event) => swarm.stream.emit(event as never))
  await swarm.app.waitForFrame((frame) => frame.includes("swarm-available"))
}

async function openBoard(swarm: Swarm) {
  swarm.app.mockInput.pressKey("x", { ctrl: true })
  swarm.app.mockInput.pressKey("w")
  await swarm.app.waitForFrame((frame) => frame.includes("Swarm board"))
}

const section = (frame: string, from: string, to?: string) => {
  const lines = frame.split("\n")
  const start = lines.findIndex((line) => line.includes(from))
  const end = to === undefined ? lines.length : lines.findIndex((line, index) => index > start && line.includes(to))
  return lines.slice(start + 1, end)
}
const rosterLine = (frame: string, title: string) => section(frame, "ROSTER", "FEED").find((line) => line.includes(title)) ?? ""
const detailLine = (frame: string, key: string) =>
  section(frame, "DETAILS").find((line) => line.trimStart().startsWith(key)) ?? ""
const timeOf = (eventID: string) => eventTime(events.find((event) => event.id === eventID)!.created)

const last = expected.feed.at(-1)!
const visible = (frame: string, entry: { summary: string }) => frame.includes(entry.summary)

test("the board stays unavailable until a swarm exists, then the roster shows the recorded active, waiting and blocked counts", async () => {
  const swarm = await mountSwarm()
  try {
    await swarm.app.renderOnce()
    expect(swarm.app.captureCharFrame()).not.toContain("swarm-available")
    await ready(swarm)
    await openBoard(swarm)
    const frame = swarm.app.captureCharFrame()
    expect(lineOf(frame, "ROSTER")).toContain(expected.statusRow.text)
    expect(frame).not.toContain("SWARM ")
    expect(expected.statusRow).toMatchObject({
      active: Object.values(expected.states).filter((state) => ["running", "starting", "supervising", "cancelling"].includes(state)).length,
      waiting: Object.values(expected.states).filter((state) => state === "waiting").length,
      blocked: expected.blocked.length,
    })
  } finally {
    swarm.app.renderer.destroy()
  }
})

test("the shortcut opens the board with the recorded roster and Escape closes it", async () => {
  const swarm = await mountSwarm()
  try {
    await ready(swarm)
    await openBoard(swarm)
    const frame = swarm.app.captureCharFrame()
    const rows = flatten(expected.hierarchy)
    rows.forEach((row) => expect(rosterLine(frame, row.title)).toContain(`${row.role} · ${row.state}`))
    const column = (title: string) => rosterLine(frame, title).indexOf(title)
    rows
      .filter((row) => row.depth > 0)
      .forEach((row) => {
        const parent = rows.findLast((candidate) => candidate.depth === row.depth - 1 && rows.indexOf(candidate) < rows.indexOf(row))!
        expect(column(row.title)).toBeGreaterThan(column(parent.title))
      })
    swarm.app.mockInput.pressEscape()
    await swarm.app.waitFor(async () => {
      await swarm.app.renderOnce()
      return !swarm.app.captureCharFrame().includes("Swarm board")
    })
    expect(swarm.app.captureCharFrame()).toContain("swarm-available")
  } finally {
    swarm.app.renderer.destroy()
  }
})

test("a blocked request is listed with its reason and never as a running child", async () => {
  const swarm = await mountSwarm()
  try {
    await ready(swarm)
    await openBoard(swarm)
    const blocked = expected.blocked[0]!
    const frame = swarm.app.captureCharFrame()
    const line = rosterLine(frame, blocked.agent)
    expect(blocked.running).toBe(false)
    expect(line).toContain("subagent · blocked")
    expect(line).toContain(blocked.reason)
    expect(line).not.toContain("running")
    expect(frame.split("\n").filter((row) => row.includes("subagent · running"))).toHaveLength(
      Object.entries(expected.states).filter(([id, state]) => state === "running" && flatten(expected.hierarchy).find((row) => row.id === id)?.role === "subagent").length,
    )
  } finally {
    swarm.app.renderer.destroy()
  }
})

test("the feed follows the newest event live and the details panel shows the blocked request's reason", async () => {
  const swarm = await mountSwarm()
  try {
    await ready(swarm)
    await openBoard(swarm)
    const frame = swarm.app.captureCharFrame()
    expect(frame).toContain("FEED")
    expect(lineOf(frame, "FEED")).toContain("live")
    expected.feed.slice(-5).forEach((entry) => expect(visible(frame, entry)).toBe(true))
    expect(visible(frame, expected.feed[0]!)).toBe(false)
    const blocked = expected.blocked[0]!
    expect(detailLine(frame, "Event")).toContain(last.eventID)
    expect(detailLine(frame, "Type")).toContain(last.type)
    expect(detailLine(frame, "Session")).toContain(last.sessionID)
    expect(detailLine(frame, "Time")).toContain(timeOf(last.eventID))
    expect(detailLine(frame, "Reason")).toContain(blocked.reason)
    expect(detailLine(frame, "Message")).toContain(blocked.message.slice(0, 40))

    swarm.stream.emit({
      id: "evt_swarm_extra",
      created: 4000,
      type: "permission.replied",
      data: { sessionID: "ses_swarm_docs", requestID: "per_swarm_docs", reply: "once" },
    } as never)
    await swarm.app.waitForFrame((next) => next.includes("permission request settled"))
    const following = swarm.app.captureCharFrame()
    expect(detailLine(following, "Event")).toContain("evt_swarm_extra")
    expect(lineOf(following, "FEED")).toContain("live")
  } finally {
    swarm.app.renderer.destroy()
  }
})

test("selecting an older event pauses following and the details panel keeps that event until follow resumes", async () => {
  const swarm = await mountSwarm()
  try {
    await ready(swarm)
    await openBoard(swarm)
    swarm.app.mockInput.pressTab()
    swarm.app.mockInput.pressArrow("up")
    swarm.app.mockInput.pressArrow("up")
    const picked = expected.feed.at(-3)!
    await swarm.app.waitForFrame((frame) => lineOf(frame, "FEED").includes("paused"))
    let frame = swarm.app.captureCharFrame()
    expect(detailLine(frame, "Event")).toContain(picked.eventID)
    expect(detailLine(frame, "Type")).toContain(picked.type)
    expect(detailLine(frame, "Time")).toContain(timeOf(picked.eventID))

    swarm.stream.emit({
      id: "evt_swarm_extra",
      created: 4000,
      type: "permission.replied",
      data: { sessionID: "ses_swarm_docs", requestID: "per_swarm_docs", reply: "once" },
    } as never)
    await swarm.app.waitForFrame((next) => next.includes("permission request settled"))
    frame = swarm.app.captureCharFrame()
    expect(lineOf(frame, "FEED")).toContain("paused")
    expect(detailLine(frame, "Event")).toContain(picked.eventID)

    swarm.app.mockInput.pressKey("f")
    await swarm.app.waitForFrame((next) => lineOf(next, "FEED").includes("live"))
    expect(detailLine(swarm.app.captureCharFrame(), "Event")).toContain("evt_swarm_extra")
  } finally {
    swarm.app.renderer.destroy()
  }
})

test("tab moves between roster, feed and details and the keys act within the focused part", async () => {
  const swarm = await mountSwarm()
  try {
    await ready(swarm)
    await openBoard(swarm)
    expect(lineOf(swarm.app.captureCharFrame(), "ROSTER")).toContain("▸")
    swarm.app.mockInput.pressTab()
    await swarm.app.waitForFrame((frame) => lineOf(frame, "FEED").includes("▸"))
    swarm.app.mockInput.pressTab()
    await swarm.app.waitForFrame((frame) => lineOf(frame, "DETAILS").includes("▸"))
    swarm.app.mockInput.pressTab({ shift: true })
    await swarm.app.waitForFrame((frame) => lineOf(frame, "FEED").includes("▸"))
    swarm.app.mockInput.pressTab({ shift: true })
    await swarm.app.waitForFrame((frame) => lineOf(frame, "ROSTER").includes("▸"))
    swarm.app.mockInput.pressArrow("down")
    await swarm.app.waitForFrame((frame) => rosterLine(frame, flatten(expected.hierarchy)[1]!.title).includes("›"))
    expect(lineOf(swarm.app.captureCharFrame(), "FEED")).toContain("live")
  } finally {
    swarm.app.renderer.destroy()
  }
})
