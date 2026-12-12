import { expect, test } from "bun:test"
import type { SessionInfo } from "@ycoding-ai/client"
import { mkdir, mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import path from "node:path"
import { listScopedRecentSessions, resolveRecentSessionScope } from "../src/util/session-scope"

test("recent sessions retain matching rows when directories repeat", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "ycoding-session-scope-"))
  const repo = path.join(root, "repo")
  const other = path.join(root, "other")
  try {
    await Promise.all([mkdir(path.join(repo, ".git"), { recursive: true }), mkdir(path.join(other, ".git"), { recursive: true })])
    const session = (id: string, directory: string, updated: number): SessionInfo => ({
      id, title: id, projectID: "proj_test", scope: "bound", agent: "build", location: { directory }, cost: 0,
      tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, time: { created: 1, updated },
    })
    const rows = [session("ses_first", repo, 2), session("ses_second", repo, 3), session("ses_unrelated", other, 4)]
    const scope = resolveRecentSessionScope({ directory: repo, project: { id: "proj_test", directory: repo } })
    const result = await listScopedRecentSessions({ scope, list: async () => ({ data: rows, cursor: {} }) })
    expect(result.map((entry) => entry.id)).toEqual(["ses_second", "ses_first"])
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
