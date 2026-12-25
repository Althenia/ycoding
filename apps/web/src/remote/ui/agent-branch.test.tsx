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
  expect(await readSessionDirectory(link({ data: { location: { directory: "/work/api" } } }), {} as never, "ses_child", signal)).toBe("/work/api")
  expect(await readSessionDirectory(link({ data: {} }), {} as never, "ses_child", signal)).toBeUndefined()
  expect(asked[0]).toEqual(["session.get", "ses_child"])
})
