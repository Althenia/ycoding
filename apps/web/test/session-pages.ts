type Session = { id: string; title: string; parentID?: string; origin?: string; time: { updated: number; active?: number } }

type Cursor = { offset: number; direction: "next" | "previous"; epoch: string }

export function sessionPage<T extends Session>(sessions: readonly T[], input: Readonly<Record<string, unknown>> = {}, running: ReadonlySet<string> = new Set(), waiting: ReadonlySet<string> = new Set()) {
  const data = sessions.filter((session) => (input.background !== "exclude" || session.origin !== "dots-unattributed")
    && (typeof input.search !== "string" || session.title.toLowerCase().includes(input.search.toLowerCase()))
    && (input.status === undefined || (input.status === "waiting" ? waiting.has(session.id) : input.status === "running" ? running.has(session.id) && !waiting.has(session.id) : !running.has(session.id) && !waiting.has(session.id))))
    .sort((left, right) => Number(waiting.has(right.id)) - Number(waiting.has(left.id)) || Number(running.has(right.id)) - Number(running.has(left.id)) || (right.time.active ?? right.time.updated) - (left.time.active ?? left.time.updated) || left.id.localeCompare(right.id))
  const epoch = Bun.hash(JSON.stringify(data.map((item) => [item.id, waiting.has(item.id), running.has(item.id)]))).toString()
  const anchor: Cursor | undefined = typeof input.cursor === "string" ? JSON.parse(input.cursor) : undefined
  if (anchor && anchor.epoch !== epoch) return { data: [], cursor: {}, stale: true }
  const limit = typeof input.limit === "number" ? input.limit : 50
  const start = anchor ? anchor.offset : typeof input.around === "string" ? Math.max(0, data.findIndex((item) => item.id === input.around) - (typeof input.before === "number" ? input.before : 0)) : 0
  const page = data.slice(start, start + limit)
  const cursor = {
    ...(start > 0 ? { previous: JSON.stringify({ offset: Math.max(0, start - limit), direction: "previous", epoch }) } : {}),
    ...(start + page.length < data.length ? { next: JSON.stringify({ offset: start + page.length, direction: "next", epoch }) } : {}),
  }
  return { data: page, status: { running: page.filter((item) => running.has(item.id)).map((item) => item.id), attention: page.filter((item) => waiting.has(item.id)).map((item) => item.id) }, cursor }
}
