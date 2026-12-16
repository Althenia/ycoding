type Operation = "credential.lookup" | "credential.issue" | "credential.rotate" | "device.lookup" | "browser.lookup" | "auth.cleanup" | "push.lookup" | "push.reconcile"

type Cost = {
  readonly operation: Operation
  readonly calls: number
  readonly statements: number
  readonly errors: number
  readonly rowsRead?: number
  readonly rowsWritten?: number
}

export type CostSink = (cost: Cost) => void

const totals = new Map<Operation, Cost>()

export const recordCost: CostSink = (cost) => {
  const last = totals.get(cost.operation)
  const sum = (key: "rowsRead" | "rowsWritten") => last?.[key] === undefined || cost[key] === undefined ? undefined : last[key] + cost[key]
  const total = last === undefined ? cost : {
    operation: cost.operation,
    calls: cost.calls + last.calls,
    statements: cost.statements + last.statements,
    errors: cost.errors + last.errors,
    rowsRead: sum("rowsRead"),
    rowsWritten: sum("rowsWritten"),
  }
  if (total.calls < 64 && !cost.errors) return void totals.set(cost.operation, total)
  totals.delete(cost.operation)
  console.info("d1-usage", total)
}

export function measureD1<T extends D1Result<unknown> | D1Result<unknown>[]>(
  sink: CostSink, operation: Operation, promise: Promise<T>,
): Promise<T> {
  return promise.then((result) => {
    const statements: readonly D1Result<unknown>[] = Array.isArray(result) ? result : [result]
    const sum = (key: "rows_read" | "rows_written") => statements.every((item) => Number.isSafeInteger(item.meta?.[key]))
      ? statements.reduce((n, item) => n + item.meta[key], 0) : undefined
    const rowsRead = sum("rows_read")
    const rowsWritten = sum("rows_written")
    sink({ operation, calls: 1, statements: statements.length, errors: 0,
      ...(rowsRead === undefined ? {} : { rowsRead }), ...(rowsWritten === undefined ? {} : { rowsWritten }) })
    return result
  }, (error: unknown) => {
    sink({ operation, calls: 1, statements: 0, errors: 1 })
    throw error
  })
}
