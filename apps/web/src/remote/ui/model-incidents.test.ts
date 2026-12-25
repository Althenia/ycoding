import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier model incidents use serif headings and open details with guidance in a recess", async () => {
  const sheet = await readStylesheet("../remote/ui/model-incidents.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".incidents__head h2").font).toContain("var(--yc-font-serif)")
  expect(base(".incidents__detail")).toMatchObject({ background: "transparent", "border-block-start": "var(--yc-border-width) solid var(--yc-line-divider)" })
  expect(base(".incidents__preview").background).toBe("var(--yc-plane-recess)")
  const source = await Bun.file(new URL("./model-incidents.tsx", import.meta.url)).text()
  expect(source).toContain('class="usage-toggle incidents__range" role="group" aria-label="Incident range"')
})

test("the incident page leads with its two figures and never guesses a total from one page", async () => {
  const { incidentSummaryTotal } = await import("./model-incident-model")
  const row = { fallbacks: 2, escalated: 1, rejected: 1 }
  expect(incidentSummaryTotal({ rows: [row, row], groups: 2 })).toBe("8")
  expect(incidentSummaryTotal({ rows: [row], groups: 40 })).toBe("not reported")
  const source = await Bun.file(new URL("./model-incidents.tsx", import.meta.url)).text()
  for (const text of ["<h3>Model incidents</h3>", "<h3>Recovered</h3><strong>not reported</strong>", "Incident details</h3>"]) expect(source).toContain(text)
})

const held = { sessionID: "ses_1", requestID: "grd_1" }
const item = (kind: "fallback" | "guardrail-escalated" | "guardrail-rejected", retry?: typeof held) =>
  ({ id: "inc_1", time: 1, kind, category: "risk", ruleIDs: [], agent: "god", ...(retry === undefined ? {} : { retry }) })

test("only an incident the service names as retryable offers Retry and every other one says why", async () => {
  const { incidentRetryAbsent } = await import("./model-incident-model")
  expect(incidentRetryAbsent(item("guardrail-escalated", held))).toBeUndefined()
  expect(incidentRetryAbsent(item("fallback"))).toBe("Nothing to retry: the request already ran on the fallback model.")
  expect(incidentRetryAbsent(item("guardrail-rejected"))).toBe("Nothing to retry: the request was rejected.")
  expect(incidentRetryAbsent(item("guardrail-escalated"))).toBe("Nothing to retry: this machine reports no review still waiting for this escalation.")
})

test("Retry is sent once per review, a second press while waiting sends nothing and the list is read again", async () => {
  const { incidentRetrier } = await import("./model-incident-model")
  const sent: unknown[] = []
  const reads: number[] = []
  const reply = Promise.withResolvers<{ status: "ok"; value: unknown }>()
  const retry = incidentRetrier((target) => { sent.push(target); return reply.promise }, () => reads.push(1))
  const first = retry(held)
  expect(await retry(held)).toBeUndefined()
  reply.resolve({ status: "ok", value: {} })
  expect(await first).toBe("The review is waiting in its Session again. Nothing was approved or run.")
  expect(sent).toEqual([held])
  expect(reads).toHaveLength(1)
})

test("a settled review says it is no longer waiting and a lost reply is not confirmed or repeated", async () => {
  const { incidentRetrier } = await import("./model-incident-model")
  const settled = incidentRetrier(async () => ({ status: "failed", error: { code: "not_found", message: "gone" } }), () => {})
  expect(await settled(held)).toBe("No longer waiting.")
  let calls = 0
  const lost = incidentRetrier(async () => { calls += 1; return { status: "unknown", error: { code: "outcome_unknown", message: "Socket closed" } } }, () => {})
  expect(await lost(held)).toBe("Retry not confirmed. It was not sent again.")
  expect(calls).toBe(1)
  const offline = incidentRetrier(async () => ({ status: "unavailable", reason: "not-connected" }), () => {})
  expect(await offline(held)).toBe("Retry is unavailable while the relay connection is closed.")
})

test("the opened evidence sends the guardrail retry to the incident's own Session", async () => {
  const source = await Bun.file(new URL("./model-incidents.tsx", import.meta.url)).text()
  expect(source).toContain('"session.guardrail.request.retry", { sessionID: target.sessionID, input: { requestID: target.requestID } }')
  expect(source).not.toContain("Activity")
})

test("the recent incident reader keeps a complete retry and drops a half or wrong one", async () => {
  const { readIncidentRecent } = await import("../queries")
  const read = (retry: unknown) => readIncidentRecent({ items: [{ ...item("guardrail-escalated"), retry }] })?.items[0]
  expect(read(held)).toMatchObject({ id: "inc_1", retry: held })
  expect(read({ sessionID: "ses_1" })).not.toHaveProperty("retry")
  expect(read({ sessionID: "ses_1", requestID: "g".repeat(129) })).not.toHaveProperty("retry")
  expect(read("grd_1")).not.toHaveProperty("retry")
  expect(read(null)).toMatchObject({ id: "inc_1" })
})

test("a narrow incident row under the pointer does not paint a block behind each figure", async () => {
  const sheet = await readStylesheet("../remote/ui/model-incidents.css")
  const cells = declarationsWhere(sheet, (rule) => rule.header === ".incidents .incidents__table tbody tr[data-incident-row] > *" && rule.conditions.length === 1)
  expect(cells.background).toBe("transparent")
})
