import { expect, test } from "bun:test"
import { groupID, leadID, docsID } from "../fixture/coordination-backend"
import { mountCoordination, waitForFrame } from "../fixture/coordination-screen"
import { json } from "../fixture/tui-client"

const board = (url: URL) =>
  url.pathname === `/api/coordination/${groupID}/board`
    ? json({
        data: {
          groupID,
          nodes: [
            { sessionID: leadID, role: "master", title: "Lead", state: "running" },
            { sessionID: docsID, parentSessionID: leadID, role: "member", title: "Docs worker", state: "idle" },
          ],
          tasks: [],
          handoffs: [],
          reviews: [],
        },
      })
    : undefined

test("a Session whose Project board is unavailable shows neither a swarm strip nor a board hint", async () => {
  const { screen } = await mountCoordination()
  try {
    await waitForFrame(screen, "⌃p")
    await Bun.sleep(300)
    await screen.renderOnce()
    expect(screen.frame()).not.toMatch(/SWARM|Swarm unavailable|Loading swarm|active ·|⌃x w/)
  } finally {
    screen.renderer.destroy()
  }
}, 15_000)

test("a Project board snapshot puts the board hint in the footer group and draws no strip, at 200, 120 and 60 columns", async () => {
  for (const width of [200, 120, 60]) {
    const { screen } = await mountCoordination({ width, respond: board })
    try {
      await waitForFrame(screen, "⌃x w")
      const lines = screen.lines()
      expect(lines.some((line) => /SWARM|active ·/.test(line))).toBe(false)
      const row = lines.find((line) => line.includes("⌃x w")) ?? ""
      const compact = row.replace(/ +/g, " ")
      if (width >= 120) expect(compact).toMatch(/⌃x p project ⌃x ⇧u usage ⌃x w board ⌃p commands $/)
      else {
        expect(compact).toMatch(/⌃x w ⌃p $/)
        expect(compact).not.toMatch(/board|commands/)
      }
      expect(row.trim().length).toBeLessThanOrEqual(width - 6)
      expect(row.slice(0, 3).trim()).toBe("")
      expect(row.slice(width - 3).trim()).toBe("")
    } finally {
      await screen.dispose()
    }
  }
}, 30_000)

test("Ctrl+X then W opens the swarm board from the full Session", async () => {
  const { screen } = await mountCoordination({ respond: board })
  try {
    await waitForFrame(screen, "⌃x w")
    screen.input.pressKey("x", { ctrl: true })
    screen.input.pressKey("w")
    await waitForFrame(screen, "Swarm board")
  } finally {
    await screen.dispose()
  }
}, 30_000)

test("a Project board snapshot makes the board command available", async () => {
  const { screen } = await mountCoordination({ respond: board })
  try {
    await waitForFrame(screen, "⌃x w")
    expect(screen.frame()).not.toContain("Swarm unavailable")
  } finally {
    screen.renderer.destroy()
  }
}, 15_000)

test("the Project board loads while delegation settings are pending", async () => {
  const settings = Promise.withResolvers<Response>()
  const { screen } = await mountCoordination({
    respond: (url) => url.pathname === "/api/coordination/settings" ? settings.promise :
      url.pathname === `/api/coordination/${groupID}/board` ? json({ data: {
        groupID,
        nodes: [
          { sessionID: leadID, role: "master", title: "Lead", state: "running" },
          { sessionID: docsID, parentSessionID: leadID, role: "member", title: "Docs worker", state: "idle" },
        ],
        tasks: [], handoffs: [], reviews: [],
      } }) : undefined,
  })
  try {
    await waitForFrame(screen, "⌃x w")
    expect(screen.frame()).not.toContain("Swarm unavailable")
  } finally {
    settings.resolve(json({ data: { enabled: true, categories: [] } }))
    await screen.dispose()
  }
}, 30_000)
