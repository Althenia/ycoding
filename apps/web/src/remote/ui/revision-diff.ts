import type { DiffFileEntry } from "./diff-compare"

const statuses = { added: "created", deleted: "deleted", modified: "modified" } as const

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

export function readRevisionDiff(value: unknown, revision: "working" | "branch"): readonly DiffFileEntry[] | undefined {
  if (!record(value) || !Array.isArray(value.data)) return undefined
  const files = value.data.flatMap((entry: unknown): DiffFileEntry[] => {
    if (!record(entry) || typeof entry.file !== "string" || entry.file === "" || typeof entry.patch !== "string" ||
      typeof entry.additions !== "number" || typeof entry.deletions !== "number" ||
      entry.status !== "added" && entry.status !== "deleted" && entry.status !== "modified") return []
    const file = { path: entry.file, additions: entry.additions, deletions: entry.deletions, status: statuses[entry.status] }
    return [{ ...file, placementMessageID: revision, files: [{ ...file, diff: entry.patch, ...(entry.patch === "" ? { unavailable: true as const } : {}) }] }]
  })
  return files.length === value.data.length ? files : undefined
}

export function readBranchHeads(value: unknown): { readonly current?: string; readonly default?: string } | undefined {
  if (!record(value) || !record(value.data)) return undefined
  return {
    ...(typeof value.data.current === "string" ? { current: value.data.current } : {}),
    ...(typeof value.data.default === "string" ? { default: value.data.default } : {}),
  }
}
