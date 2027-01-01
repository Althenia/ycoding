import { strict } from "node:assert"
import { decodeNumber, decodeString, settled } from "./cdp"
import { checkReads, type PhoneObserver } from "./phone-connected-observer"

type Row = Record<string, unknown>

export async function sheetBoundary(observer: PhoneObserver) {
  await settled(async () => {
    await observer.flush()
    const ended = new Set(observer.trace.filter(row => row.event === "result" || row.event === "cancel" && row.matched === true)
      .map(row => row.request))
    return observer.trace.every(row => row.event !== "request" || ended.has(row.request))
  }, () => "Missing sheet network settlement")
  return { count: observer.trace.length, atMs: performance.now() }
}

export function sheetReads(
  key: string, origin: string, target: Parameters<typeof checkReads>[1], network: Row[],
  active: string[], start: number, pending: Row[],
) {
  strict(start > 0 && start <= network.length && Number.isSafeInteger(start), "Missing sheet boundary")
  const initial = network.slice(0, start)
  const admitted = network.filter(row => row.event === "fact")
  const live = `session/${target.sessionID}/live`
  if (key === "message") {
    strict(origin === "focus" && target.sessionID && pending.length === 2 && admitted.length === 2, "Expected two queued admissions")
    const subscription = initial.find(row => row.event === "subscribeOk" && row.track === live)
    strict(subscription && pending[0]!.id !== pending[1]!.id)
    for (const [index, row] of admitted.entries()) {
      const input = pending[index]!
      strict(input.delivery === "queue" && input.type === "user" && input.sessionID === target.sessionID && input.admittedSeq === index + 1)
      strict(initial.indexOf(row) > initial.indexOf(subscription) && row.kind === "session.input.admitted" && row.track === live &&
        row.requestID === subscription.requestID && row.seq === String(input.admittedSeq) && row.input === decodeString(input.id))
    }
  } else strict(!admitted.length && !pending.length, "Unexpected sheet work")
  const superseded: { request: string; replacement: string }[] = []
  const replaced = new Set<Row>()
  const excluded = new Set<Row>()
  const page = (row: Row) => row.event === "request" && row.operation === "session.list" && row.scope === "machine" && row.workspaceID === target.workspaceID
  const success = (row: Row, id: unknown) => row.event === "result" && row.request === id && row.operation === "session.list" &&
    row.outcome === "success" && row.settlement === "COMPLETED" && row.stale === false && row.bytes === undefined && row.chunks === undefined
  const replies = network.filter(row => row.event === "result")
  const allowed = new Set(["http", "open", "request", "result", "subscribe", "subscribeOk", "fact", "cancel"])
  const invalidations = network.filter(row => row.event === "inventoryInvalidated")
  strict(invalidations.length <= 1, "Repeated inventory invalidation during sheet visit")
  for (const [index, row] of network.entries()) {
    strict(decodeNumber(row.atMs) >= (index === 0 ? 0 : decodeNumber(network[index - 1]!.atMs)), "Reordered sheet traffic")
    strict(row.event === "http" || row.generation === 1, "Sheet changed connection")
    if (row.event === "inventoryInvalidated") {
      strict.deepEqual(row, { event: "inventoryInvalidated", generation: 1, atMs: row.atMs, outgoing: false })
      continue
    }
    strict(allowed.has(decodeString(row.event)), "Unexpected sheet event")
    if (index >= start && row.event === "request")
      strict(!["session.snapshot", "session.messages", "session.attachment.read", "notice.subscribe"].includes(decodeString(row.operation)), "Unexpected read during sheet interaction")
    if (row.event === "result" && row.outcome === "success") strict(row.errorType === undefined && row.errorCode === undefined)
    if (row.event !== "cancel") continue
    strict(key === "message" && index < start && row.operation === "session.list" && row.outgoing === true && row.matched === true &&
      row.target === "request", "Unexpected sheet cancellation")
    const request = decodeString(row.request)
    const prior = initial.find(item => page(item) && item.request === request)
    strict(prior && initial.indexOf(prior) < index && network.filter(item => item.event === "request" && item.request === request).length === 1,
      "Missing or duplicate page request")
    const queryHash = decodeString(prior.queryHash)
    strict.match(queryHash, /^[0-9a-f]{64}$/)
    const first = initial.slice(0, initial.indexOf(prior))
    const fact = first.findLast(item => item.event === "fact")
    strict(fact && !replaced.has(fact), "Cancellation does not match the queued setup")
    replaced.add(fact)
    strict(!replies.some(item => item.request === request), "A superseded request must not count as a reply")
    strict(first.some(item => page(item) && first.some(reply => success(reply, item.request))), "Not a redundant page read")
    const following = initial.slice(index + 1)
    const next = following.find(page)
    strict(next && next.request !== request && next.queryHash === queryHash && decodeNumber(next.atMs) > decodeNumber(row.atMs) &&
      following.slice(following.indexOf(next) + 1).some(item => success(item, next.request)), "No completed replacement page before measurement")
    const replacement = decodeString(next.request)
    strict(!superseded.some(item => item.replacement === replacement), "Reused replacement page")
    superseded.push({ request, replacement })
    excluded.add(prior)
    excluded.add(row)
  }
  const verify = (rows: Row[]) => checkReads(origin, target, rows.filter(row => !excluded.has(row)), active)
  verify(initial)
  if (start !== network.length) verify(network)
  const failures = replies.filter(row => row.outcome === "error").map(row => {
    strict(row.operation === "session.usageReport" && network.indexOf(row) < start && row.errorType === "ycoding.v5.InvalidRequestError" &&
      row.errorCode === "InvalidRequestError", "Unexpected failed read in sheet")
    return { operation: row.operation, errorType: row.errorType, errorCode: row.errorCode }
  })
  return { requests: network.filter(row => row.event === "request").length, superseded, replies: replies.length, failures }
}
