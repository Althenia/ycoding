import { expect, test } from "bun:test"
import { groupID, leadID, docsID } from "../fixture/coordination-backend"
import { mountCoordination, waitForFrame } from "../fixture/coordination-screen"
import { json } from "../fixture/tui-client"

test("the Session shows that its Project board is unavailable", async () => {
  const { screen } = await mountCoordination()
  try {
    await waitForFrame(screen, "Swarm unavailable")
    expect(screen.frame()).not.toContain("0 active · 0 waiting · 0 blocked")
  } finally {
    screen.renderer.destroy()
  }
}, 15_000)

test("a Project board snapshot makes the Swarm status available", async () => {
  const { screen } = await mountCoordination({
    respond: (url) => url.pathname === `/api/coordination/${groupID}/board` ? json({ data: {
      groupID,
      nodes: [
        { sessionID: leadID, role: "master", title: "Lead", state: "running" },
        { sessionID: docsID, parentSessionID: leadID, role: "member", title: "Docs worker", state: "idle" },
      ],
      tasks: [], handoffs: [], reviews: [],
    } }) : undefined,
  })
  try {
    await waitForFrame(screen, "active ·")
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
    await waitForFrame(screen, "active ·")
    expect(screen.frame()).not.toContain("Swarm unavailable")
  } finally {
    settings.resolve(json({ data: { enabled: true, categories: [] } }))
    await screen.dispose()
  }
}, 30_000)
