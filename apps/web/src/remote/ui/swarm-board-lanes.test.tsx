import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { SwarmBoard, swarmTaskLane, type SwarmBoardView } from "./swarm-board"

const view: SwarmBoardView = {
  participants: [
    { id: "ses_lead", role: "master", title: "Architect", state: "running" },
    { id: "ses_atlas", parentID: "ses_lead", role: "member", title: "Atlas", state: "running" },
    { id: "ses_iris", parentID: "ses_lead", role: "member", title: "Iris", state: "waiting" },
    { id: "ses_nova", parentID: "ses_lead", role: "member", title: "Nova", state: "completed" },
  ],
  tasks: [
    { id: "t_plan", title: "Write notes", sessionID: "ses_lead", ownerID: "ses_lead", dependencies: [], state: "pending" },
    { id: "t_work", title: "Verify release", sessionID: "ses_atlas", ownerID: "ses_atlas", dependencies: [], state: "running" },
    { id: "t_wait", title: "Check voices", sessionID: "ses_iris", ownerID: "ses_iris", dependencies: [], state: "blocked" },
    { id: "t_done", title: "Build tests", sessionID: "ses_nova", ownerID: "ses_nova", dependencies: [], state: "completed" },
  ],
  handoffs: [],
  reviews: [],
}

test("swarmTaskLane maps real task states into planned, working, blocked, and finished lanes", () => {
  expect(swarmTaskLane("pending")).toBe("planned")
  expect(swarmTaskLane("queued")).toBe("planned")
  expect(swarmTaskLane("running")).toBe("working")
  expect(swarmTaskLane("starting")).toBe("working")
  expect(swarmTaskLane("waiting")).toBe("blocked")
  expect(swarmTaskLane("blocked")).toBe("blocked")
  expect(swarmTaskLane("failed")).toBe("blocked")
  expect(swarmTaskLane("completed")).toBe("finished")
  expect(swarmTaskLane("done")).toBe("finished")
})

test("Screen 86 SwarmBoard renders independently collapsible lanes and open owner/session actions", () => {
  const html = renderToString(() => <SwarmBoard view={() => view} onOpenSession={() => {}} />)
  expect(html).toContain('data-lane="planned"')
  expect(html).toContain('data-lane="working"')
  expect(html).toContain('data-lane="blocked"')
  expect(html).toContain('data-lane="finished"')
  expect(html).toContain("Planned · 1")
  expect(html).toContain("Working · 1")
  expect(html).toContain("Needs input · 1")
  expect(html).toContain("Finished · 1")
  expect(html).toContain("Open owner")
  expect(html).toContain("Open session")
  expect(html).toContain("Write notes")
  expect(html).toContain("Verify release")
  expect(html).toContain("Check voices")
  expect(html).toContain("Build tests")
  expect(html).toContain('data-owner-id="ses_atlas"')
  expect(html).toContain('data-task-session-id="ses_iris"')
  expect(html).toContain("Owners")
  expect(html).toContain("Architect")
  expect(html).toContain("Nova")
})

test("Screen 86 SwarmBoard keeps owner and task session identities distinct when different", () => {
  const crossOwner: SwarmBoardView = {
    ...view,
    tasks: [
      {
        id: "t_cross",
        title: "Audit bindings",
        sessionID: "ses_iris",
        ownerID: "ses_lead",
        dependencies: [],
        state: "waiting",
      },
    ],
  }
  const html = renderToString(() => <SwarmBoard view={() => crossOwner} onOpenSession={() => {}} />)
  expect(html).toContain('data-owner-id="ses_lead"')
  expect(html).toContain('data-task-session-id="ses_iris"')
  expect(html).toContain('aria-label="Open owner Architect"')
  expect(html).toContain('aria-label="Open session Iris"')
})

test("Screen 86 leads with lanes of title and owner and an Owners list; the rest is under More", () => {
  const html = renderToString(() => <SwarmBoard view={() => view} onOpenSession={() => {}} />)
  const lead = html.slice(0, html.indexOf("swarm-board__more"))
  for (const text of ["Planned · 1", "Verify release", "Owners", 'aria-label="Open owner Nova"', "Build tests"]) expect(lead).toContain(text)
  for (const text of ["Session ses_", "Dependencies:", "Hierarchy", "Handoffs"]) expect(lead).not.toContain(text)
  for (const text of ["Dependencies:", "Hierarchy", "Handoffs", "Reviews"]) expect(html).toContain(text)
})
