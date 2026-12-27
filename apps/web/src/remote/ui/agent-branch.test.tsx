import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { latestBranch, readSessionBranch, readSessionDirectory } from "./agent-branch"
import { AgentDetailView } from "./team-ops-views"
import type { TeamSubagent } from "./team-model"

const scope = { deviceID: "dev_a", generation: 1 }
const link = (outcome: unknown, seen: unknown[] = []) => ({
  request: async (...args: unknown[]) => { seen.push(args.slice(1)); return outcome },
}) as never

test("an opened agent reads the branch of its own Session", async () => {
  const seen: unknown[] = []
  const signal = new AbortController().signal
  const branch = await readSessionBranch(link({ status: "ok", value: { data: { current: "feat/child", default: "main" } } }, seen), scope as never, "ses_child", signal)
  expect(branch).toBe("feat/child")
  expect(seen).toEqual([["vcs.branch", { sessionID: "ses_child", signal }]])
})

test("no Git, a failed read and a thrown read give no branch and no error", async () => {
  const signal = new AbortController().signal
  expect(await readSessionBranch(link({ status: "ok", value: { data: {} } }), scope as never, "ses_child", signal)).toBeUndefined()
  expect(await readSessionBranch(link({ status: "failed", message: "no" }), scope as never, "ses_child", signal)).toBeUndefined()
  expect(await readSessionBranch({ request: async () => { throw new Error("gone") } } as never, scope as never, "ses_child", signal)).toBeUndefined()
})

test("a default branch, blank branch or cancelled reply cannot stand in for the selected Session’s current branch", async () => {
  const controller = new AbortController()
  const read = (current?: string) => readSessionBranch(link({ status: "ok", value: { data: { current, default: "main" } } }), scope, "ses_child", controller.signal)
  expect(await read()).toBeUndefined()
  expect(await read("  ")).toBeUndefined()
  const late = read("foreign")
  controller.abort()
  expect(await late).toBeUndefined()
})

test("a late answer for the previous agent is dropped", async () => {
  const replies = new Map<string, (value: string) => void>()
  const shown: (string | undefined)[] = []
  const open = latestBranch(sessionID => new Promise(resolve => replies.set(sessionID, resolve)), branch => shown.push(branch))
  open("ses_first")
  open("ses_second")
  replies.get("ses_second")!("second")
  replies.get("ses_first")!("first")
  await Promise.resolve()
  await Promise.resolve()
  expect(shown).toEqual([undefined, undefined, "second"])
})

test("Agent detail shows the branch read for it", () => {
  const task = { sessionID: "ses_child", parentID: "ses_root", description: "Inspect", state: "running", revision: 1, updatedAt: 1 } as TeamSubagent
  const html = renderToString(() => <AgentDetailView task={task} branch="feat/child" rootID="ses_root" linkedShells={[]} projects={[]} machines={[]}
    now={() => 2} canMessage={false} canResume={false} onBack={() => {}} onOpenSession={() => {}} onSelectShell={() => {}}
    onStop={async () => ({ status: "ok" })} onRemove={() => {}} />)
  expect(html).toContain("<dt>Branch</dt>")
  expect(html).toContain("feat/child")
})

test("an agent's directory is read from its own Session and stays unreported when none is sent", async () => {
  const asked: unknown[] = []
  const link = (value: unknown) => ({ request: async (_: unknown, operation: string, input: { sessionID?: string }) => {
    asked.push([operation, input.sessionID])
    return { status: "ok", value }
  } }) as unknown as Parameters<typeof readSessionDirectory>[0]
  const signal = new AbortController().signal
  expect(await readSessionDirectory(link({ data: { id: "ses_child", location: { directory: "/work/api" } } }), {} as never, "ses_child", signal)).toBe("/work/api")
  expect(await readSessionDirectory(link({ data: {} }), {} as never, "ses_child", signal)).toBeUndefined()
  expect(asked[0]).toEqual(["session.get", "ses_child"])
})

test("an invalid, foreign or cancelled Session lookup cannot supply the selected child’s work location", async () => {
  const controller = new AbortController()
  const own = { id: "ses_child", location: { directory: "/work/child" } }
  for (const data of [{ ...own, id: "ses_other" }, { location: own.location }, { ...own, location: { directory: "  " } }, { ...own, location: { directory: "relative" } }]) {
    expect(await readSessionDirectory(link({ status: "ok", value: { data } }), scope, "ses_child", controller.signal)).toBeUndefined()
  }
  const late = readSessionDirectory(link({ status: "ok", value: { data: own } }), scope, "ses_child", controller.signal)
  controller.abort()
  expect(await late).toBeUndefined()
})

test("a resolved child Location is its exact work directory, not the machine label, Master or linked shell", () => {
  const task = { sessionID: "ses_child", parentID: "ses_root", description: "Inspect", machineID: "dev_a", state: "running", revision: 1, updatedAt: 1 } as const
  const html = renderToString(() => <AgentDetailView task={task} rootID="ses_root" directory="/repo/worker" branch="worker/topic"
    linkedShells={[{ id: "sh_other", ownerID: task.sessionID, command: "pwd", status: "running", startedAt: 1, cwd: "/shell" }]}
    projects={[{ id: "project", name: "Repo", directory: "/repo", branch: "main" }]} machines={[{ id: "dev_a", name: "Desk", location: "Local · macOS" }]}
    now={() => 2} canMessage={false} canResume={false} onBack={() => {}} onOpenSession={() => {}} onSelectShell={() => {}}
    onStop={async () => ({ status: "ok" })} onRemove={() => {}} />)
  expect(html).toContain("<dt>Location</dt>")
  expect(html).toContain('title="/repo/worker"')
  expect(html).toContain('aria-label="/repo/worker"')
  expect(html.match(/>\/repo\/worker</g)).toHaveLength(1)
  expect(html).toContain("<dt>Branch</dt><dd>worker/topic</dd>")
})
