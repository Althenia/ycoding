import { test } from "bun:test"
import { backend, docsGroupID, groupID, leadID, docsID, apiID, infraID, designID, scribeID, notesID, planningID } from "../fixture/coordination-backend"
import { json } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, freezeSpinners, idle, stableRoute, route, sessionID, type Screen } from "./common"

const minutes = (count: number) => Date.now() - count * 60_000

type Mode = "ready" | "loading" | "error" | "empty" | "many" | "failCreate" | "failWrite"

const many = () =>
  Array.from({ length: 12 }, (_, index) => ({
    id: `cgrp_many${String(index + 1).padStart(8, "0")}`,
    name: `Project ${String(index + 1).padStart(2, "0")}`,
    revision: 1,
    active: index % 2 === 0,
    masterSessionID: planningID,
    memberSessionIDs: [],
    settings: { concurrency: null },
  }))

function projectsRoute(mode: Mode) {
  const server = backend({
    projects: mode === "many" ? many() : [
      {
        id: docsGroupID,
        name: "Docs sweep",
        revision: 2,
        active: false,
        masterSessionID: scribeID,
        memberSessionIDs: [notesID],
        settings: { concurrency: null },
      },
      {
        id: groupID,
        name: "Release train",
        revision: 7,
        active: true,
        masterSessionID: leadID,
        memberSessionIDs: [docsID, apiID, infraID, designID],
        settings: { concurrency: 2 },
      },
      {
        id: "cgrp_paused000001",
        name: "A very long project name that truncates",
        revision: 1,
        active: true,
        masterSessionID: "ses_scratch000001",
        memberSessionIDs: [],
        settings: { concurrency: 1 },
      },
    ],
  })
  if (mode === "empty") server.state.projects = []
  if (mode === "error") server.state.failList = true
  if (mode === "failCreate") server.state.failWrite = "Coordination unavailable"
  return async (url: URL, request: Request) => {
    if (url.pathname === "/api/session") return server.route(url, request)
    if (url.pathname.startsWith("/api/coordination")) {
      if (mode === "loading" && url.pathname === "/api/coordination") return new Promise<Response>(() => {})
      return server.route(url, request)
    }
    return route(url)
  }
}

const inventory = () => [
  { projectID: "global", projectWorktree: "/", directory: "/tmp/scratch", sessions: 1, timeActive: minutes(5), available: true },
  { projectID: "proj_app", projectName: "app", projectWorktree: "/srv/app", directory: "/srv/app", sessions: 4, timeActive: minutes(3), available: true },
  { projectID: "proj_app", projectName: "app", projectWorktree: "/srv/app", directory: "/srv/copies/app-feature", strategy: "git_worktree", sessions: 1, timeActive: minutes(130), available: true },
  { projectID: "proj_app", projectName: "app", projectWorktree: "/srv/app", directory: "/srv/app/packages/core", sessions: 2, timeActive: minutes(60 * 30), available: true },
  { projectID: "proj_app", projectName: "app", projectWorktree: "/srv/app", directory: "/srv/elsewhere/app-old-checkout-with-a-really-long-directory-name", sessions: 12, timeActive: minutes(60 * 24 * 9), available: false },
  { projectID: "proj_docs", projectWorktree: "/srv/docs", directory: "/srv/docs", sessions: 0, timeActive: minutes(59), available: true },
]

const manyInventory = () =>
  Array.from({ length: 30 }, (_, index) => ({
    projectID: "proj_app",
    projectName: "app",
    projectWorktree: "/srv/app",
    directory: `/srv/app/packages/pkg-${String(index + 1).padStart(2, "0")}`,
    sessions: index,
    timeActive: minutes(index * 7),
    available: true,
  }))

function workspacesRoute(mode: Mode) {
  return async (url: URL, request?: Request) => {
    if (url.pathname === "/api/project/inventory") {
      if (mode === "loading") return new Promise<Response>(() => {})
      if (mode === "error") return json({ _tag: "ProjectError", message: "offline" }, { status: 500 })
      if (mode === "empty") return json({ data: [], cursor: {} })
      if (mode === "many") return json({ data: manyInventory(), cursor: {} })
      const query = url.searchParams.get("search")
      return json({ data: inventory().filter((entry) => !query || entry.directory.includes(query)), cursor: {} })
    }
    if (request && request.method !== "GET" && url.pathname.includes("/project/")) {
      if (mode === "failWrite") return json({ _tag: "ProjectError", message: "Copy is busy" }, { status: 500 })
      return new Response(null, { status: 204 })
    }
    if (url.pathname === "/api/session" && url.searchParams.get("directory")) {
      if (url.searchParams.get("directory") !== "/tmp/scratch") return json({ data: [], cursor: {} })
      return json({
        data: ["Fix flaky test", "Investigate memory"].map((title, index) => ({
          id: `ses_recent${index}`, title, projectID: "global", location: { directory: "/tmp/scratch" }, agent: "build",
          cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, time: { created: 1, updated: 2 },
        })),
        cursor: {},
      })
    }
    return route(url)
  }
}

async function capture(
  name: string,
  width: number,
  height: number,
  handler: (url: URL, request: Request) => Promise<Response | undefined> | Response | undefined,
  slash: string,
  ready: string,
  keys: (screen: Screen) => Promise<void> = async () => {},
) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    settle: (s) => {
      const frame = s.captureCharFrame()
      return frame.includes("Message YCoding…") && !frame.includes("Loading session…")
    },
    route: stableRoute(handler),
  })
  try {
    await idle(screen)
    screen.input.pressKey("p", { ctrl: true })
    await screen.renderOnce()
    await Bun.sleep(50)
    await screen.input.typeText(slash)
    await screen.renderOnce()
    await Bun.sleep(50)
    screen.input.pressEnter()
    for (let i = 0; i < 100 && !screen.frame().includes(ready); i++) {
      await Bun.sleep(20)
      await screen.renderOnce()
    }
    await idle(screen)
    await keys(screen)
    await Bun.sleep(150)
    await freezeSpinners(screen)
    await Bun.write(`${fixtures}/${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
  }
}

const press = (...names: string[]) => async (screen: Screen) => {
  for (const name of names) {
    if (name.startsWith("type:")) await screen.input.typeText(name.slice(5))
    else if (name === "enter") screen.input.pressEnter()
    else if (name === "escape") screen.input.pressEscape()
    else if (name === "tab") screen.input.pressTab()
    else if (name === "shift+tab") screen.input.pressTab({ shift: true })
    else if (name === "D") screen.input.pressKey("d", { shift: true })
    else if (name.startsWith("ctrl+")) screen.input.pressKey(name.slice(5), { ctrl: true })
    else if (name === "left" || name === "right") screen.input.pressArrow(name)
    else if (name === "up" || name === "down") screen.input.pressArrow(name)
    else if (name === "home" || name === "end") screen.input.pressKey(name === "home" ? "HOME" : "END")
    else screen.input.pressKey(name)
    await Bun.sleep(60)
    await screen.renderOnce()
  }
}
const refresh = press("r")

for (const [width, height] of [[80, 24], [110, 30], [140, 40]] as const) {
  test(`projects ${width}x${height}`, () => capture("projects-list", width, height, projectsRoute("ready"), "projects", "PROJECTS 3", refresh), 40_000)
}
test("projects down", () => capture("projects-down", 110, 30, projectsRoute("ready"), "projects", "PROJECTS 3", press("down")), 40_000)
test("projects end", () => capture("projects-end", 110, 30, projectsRoute("ready"), "projects", "PROJECTS 3", press("end")), 40_000)
test("projects end up", () => capture("projects-end-up", 80, 24, projectsRoute("ready"), "projects", "PROJECTS 3", press("down", "down", "down", "down", "up")), 40_000)
test("projects wide down", () => capture("projects-down", 140, 40, projectsRoute("ready"), "projects", "PROJECTS 3", press("r", "down", "down")), 40_000)
test("projects loading", () => capture("projects-loading", 110, 30, projectsRoute("loading"), "projects", "Loading projects"), 40_000)
test("projects error", () => capture("projects-error", 110, 30, projectsRoute("error"), "projects", "Retry"), 40_000)
test("projects empty", () => capture("projects-empty", 140, 40, projectsRoute("empty"), "projects", "No projects", refresh), 40_000)
test("projects home", () => capture("projects-home", 80, 24, projectsRoute("ready"), "projects", "PROJECTS 3", press("end", "home")), 40_000)

for (const [width, height] of [[80, 24], [110, 30], [140, 40]] as const) {
  test(`workspaces ${width}x${height}`, () => capture("workspaces-list", width, height, workspacesRoute("ready"), "workspaces", "Search workspaces"), 40_000)
}
test("workspaces down", () => capture("workspaces-down", 110, 30, workspacesRoute("ready"), "workspaces", "Search workspaces", press("down", "down")), 40_000)
test("workspaces bottom", () => capture("workspaces-bottom", 140, 40, workspacesRoute("ready"), "workspaces", "Search workspaces", press("down", "down", "down", "down", "down", "down", "down", "up")), 40_000)
test("workspaces loading", () => capture("workspaces-loading", 110, 30, workspacesRoute("loading"), "workspaces", "Search workspaces"), 40_000)
test("workspaces error", () => capture("workspaces-error", 110, 30, workspacesRoute("error"), "workspaces", "Could not load"), 40_000)
test("workspaces empty", () => capture("workspaces-empty", 110, 30, workspacesRoute("empty"), "workspaces", "No workspaces"), 40_000)
const search = async (screen: Screen) => {
  await screen.input.typeText("app")
  await Bun.sleep(400)
  await screen.renderOnce()
}
test("workspaces search", () => capture("workspaces-search", 110, 30, workspacesRoute("ready"), "workspaces", "Search workspaces", search), 40_000)

const projectAction = (name: string, width: number, height: number, ...keys: string[]) =>
  test(`actions ${name} ${width}x${height}`, () => capture(`projects-${name}`, width, height, projectsRoute("ready"), "projects", "PROJECTS 3", press(...keys)), 40_000)
projectAction("new", 110, 30, "n")
projectAction("new", 80, 24, "n")
projectAction("new-named", 110, 30, "n", "type:Alpha", "enter")
projectAction("new-directory", 110, 30, "n", "type:Alpha", "enter", "right")
projectAction("new-chosen", 110, 30, "n", "type:Alpha", "enter", "down", "down", "enter")
projectAction("new-find", 110, 30, "n", "type:Alpha", "enter", "down", "enter", "type:docs", "enter")
projectAction("new-required", 110, 30, "n", "enter", "c")
projectAction("new-master", 110, 30, "n", "type:Alpha", "enter", "c")
projectAction("open-new", 110, 30, "end", "enter")
projectAction("settings", 110, 30, "s")
projectAction("settings", 80, 24, "s")
projectAction("settings-edit", 110, 30, "s", "enter")
projectAction("settings-down", 110, 30, "s", "down", "down", "down")
projectAction("settings-members", 110, 30, "s", "tab")
projectAction("settings-delegation", 110, 30, "down", "s", "tab", "tab")
projectAction("settings-notifications", 110, 30, "s", "shift+tab")
projectAction("settings-required", 110, 30, "s", "enter", "ctrl+u", "enter")
projectAction("members", 110, 30, "m")
projectAction("members", 140, 40, "m")
projectAction("members-down", 110, 30, "down", "m", "down", "down")
projectAction("members-add", 110, 30, "a")
projectAction("members-new", 110, 30, "m", "n")
projectAction("members-remove", 110, 30, "down", "m", "down", "x")
projectAction("members-delete", 110, 30, "down", "m", "down", "D")
projectAction("delete", 110, 30, "D")
projectAction("delete", 80, 24, "D")
projectAction("delete-cancel", 110, 30, "D", "up")
projectAction("delete-wide", 140, 40, "D", "left")

const workspaceAction = (name: string, width: number, height: number, ...keys: string[]) =>
  test(`actions ${name} ${width}x${height}`, () => capture(`workspaces-${name}`, width, height, workspacesRoute("ready"), "workspaces", "Search workspaces", press(...keys)), 40_000)
workspaceAction("armed", 110, 30, "down", "down", "ctrl+d")
workspaceAction("armed-moved", 110, 30, "down", "down", "ctrl+d", "down")
workspaceAction("forget", 110, 30, "down", "ctrl+x")
workspaceAction("forget", 80, 24, "down", "ctrl+x")

test("projects many down", () => capture("projects-many-down", 80, 24, projectsRoute("many"), "projects", "PROJECTS 12", press(...Array(10).fill("down"))), 40_000)
test("projects many end", () => capture("projects-many-end", 80, 24, projectsRoute("many"), "projects", "PROJECTS 12", press("end")), 40_000)
test("projects many back", () => capture("projects-many-back", 80, 24, projectsRoute("many"), "projects", "PROJECTS 12", press("end", "up", "up", "up", "up", "up", "up", "up", "up")), 40_000)
test("projects many new", () => capture("projects-many-new", 110, 30, projectsRoute("many"), "projects", "PROJECTS 12", press(...Array(11).fill("down"), "n")), 40_000)
const recovery = ["n", "type:Alpha", "enter", "right", "down", "enter", "type:/srv/alpha", "enter", "c"]
test("projects recovery", () => capture("projects-recovery", 110, 30, projectsRoute("failCreate"), "projects", "PROJECTS 3", press(...recovery)), 40_000)
test("projects recovery reopen", () => capture("projects-recovery-reopen", 110, 30, projectsRoute("failCreate"), "projects", "PROJECTS 3", press(...recovery, "escape", "n")), 40_000)
test("workspaces many", () => capture("workspaces-many", 110, 30, workspacesRoute("many"), "workspaces", "Search workspaces", press(...Array(25).fill("down"))), 40_000)
test("workspaces many up", () => capture("workspaces-many-up", 110, 30, workspacesRoute("many"), "workspaces", "Search workspaces", press(...Array(29).fill("down"), ...Array(27).fill("up"))), 40_000)
test("workspaces unavailable", () => capture("workspaces-unavailable", 110, 30, workspacesRoute("ready"), "workspaces", "Search workspaces", press("down", "down", "down", "down", "enter")), 40_000)
test("workspaces forgotten", () => capture("workspaces-forgotten", 110, 30, workspacesRoute("ready"), "workspaces", "Search workspaces", press("down", "ctrl+x", "enter")), 40_000)
test("workspaces forget failed", () => capture("workspaces-forget-failed", 110, 30, workspacesRoute("failWrite"), "workspaces", "Search workspaces", press("down", "ctrl+x", "enter")), 40_000)
test("workspaces delete failed", () => capture("workspaces-delete-failed", 110, 30, workspacesRoute("failWrite"), "workspaces", "Search workspaces", press("down", "down", "ctrl+d", "ctrl+d")), 40_000)
