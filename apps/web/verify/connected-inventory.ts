import { strict } from "node:assert"
import { decodeNumber, decodeString } from "./cdp"

type Row = Record<string, unknown>
const permitted = new Set(["http", "open", "subscribe", "subscribeOk", "request", "result", "fact", "inventoryInvalidated", "cancel"])

export function supersededPages(network: readonly Row[], workspaceID: string) {
  strict(!network.some(row => row.event === "lateResult"), "Late reply after cancellation")
  if (!network.some(row => row.event === "cancel")) return []
  const open = network.find(row => row.event !== "http")
  strict(open?.event === "open" && workspaceID && decodeString(open.deviceID), "Missing inventory connection or workspace")
  const generation = decodeNumber(open.generation)
  strict(Number.isSafeInteger(generation) && generation > 0 && network.filter(row => row.event === "open").length === 1)
  const index = network.filter(row => row.track === "index" && (row.event === "subscribe" || row.event === "subscribeOk"))
  strict(index.length === 2 && index[0]?.event === "subscribe" && index[1]?.event === "subscribeOk" &&
    index[0].requestID === index[1].requestID && Number.isSafeInteger(index[0].requestID) && decodeNumber(index[0].requestID) > 0,
    "Missing current index subscription")
  const confirmed = network.indexOf(index[1])
  const requests = new Map<string, number>()
  const ends = new Map<string, number>()
  const cancellations: number[] = []
  const inventory: number[] = []
  for (const [i, row] of network.entries()) {
    strict(permitted.has(decodeString(row.event)), "Unexpected event or lost connection during inventory refresh")
    strict(decodeNumber(row.atMs) >= (i ? decodeNumber(network[i - 1]!.atMs) : 0), "Reordered inventory traffic")
    if (row.event === "http") {
      strict(["GET", "HEAD", "OPTIONS"].includes(decodeString(row.method)), "Unexpected HTTP write")
      continue
    }
    strict.equal(row.generation, generation, "Inventory crossed connections")
    if (row.event === "inventoryInvalidated") {
      strict.deepEqual(row, { event: "inventoryInvalidated", outgoing: false, generation, atMs: row.atMs })
      continue
    }
    if (row.event !== "request" && row.event !== "result" && row.event !== "cancel") continue
    const id = decodeString(row.request)
    strict(id && decodeString(row.operation))
    if (row.event === "request") {
      strict(!requests.has(id), "Repeated inventory request ID")
      requests.set(id, i)
      if (row.operation === "workspace.list" && row.sessionsOnly === true || row.operation === "session.list" && row.workspaceID !== undefined) {
        strict(row.scope === "machine" && row.sessionID === undefined, "Wrong inventory scope")
        strict.equal(row.workspaceID, row.operation === "session.list" ? workspaceID : undefined, "Wrong inventory workspace")
        inventory.push(i)
      }
      continue
    }
    const start = requests.get(id)
    strict(start !== undefined && network[start]!.operation === row.operation && !ends.has(id), "Orphan or repeated inventory settlement")
    ends.set(id, i)
    if (row.event === "cancel") {
      strict.deepEqual(row, { event: "cancel", operation: "session.list", generation, request: id, atMs: row.atMs,
        outgoing: true, target: "request", matched: true }, "Unidentified cancellation")
      cancellations.push(i)
      continue
    }
    strict(row.settlement === "COMPLETED" && (row.outcome === "success" || row.outcome === "error"), "Unsettled inventory traffic")
  }
  strict.equal(ends.size, requests.size, "Unanswered operations during inventory refresh")
  const success = (id: string) => {
    const reply = network[ends.get(id)!]!
    strict(reply.event === "result" && reply.outcome === "success" && reply.errorType === undefined && reply.errorCode === undefined,
      "Inventory refresh did not succeed")
    return reply
  }
  return cancellations.map(end => {
    const request = decodeString(network[end]!.request)
    const start = requests.get(request)!
    const page = network[start]!
    const at = inventory.indexOf(start)
    strict(at >= 0 && confirmed < start && at + 2 < inventory.length, "Missing scoped replacement")
    const previous = inventory.findLast(i => i < start && network[i]!.operation === "workspace.list")
    strict(previous !== undefined, "Missing initial workspace discovery")
    const discovered = success(decodeString(network[previous]!.request))
    strict.deepEqual(discovered.workspaces, [{ id: workspaceID, local: true }], "Page not bound to the original Location")
    const signals = network.slice(start + 1, end).flatMap((row, i) => row.event === "inventoryInvalidated" ? [start + i + 1] : [])
    strict.equal(signals.length, 1, "Missing or ambiguous inventory invalidation")
    const invalidation = signals[0]!
    const groups = network[inventory[at + 1]!]!
    const next = network[inventory[at + 2]!]!
    strict(groups.operation === "workspace.list" && next.operation === "session.list", "Expected workspace refresh before page replacement")
    const queryHash = decodeString(page.queryHash)
    strict.match(queryHash, /^[0-9a-f]{64}$/)
    strict.equal(next.queryHash, queryHash, "Replacement changed the Session list query")
    const workspace = decodeString(groups.request)
    const replacement = decodeString(next.request)
    const listed = success(workspace)
    strict.deepEqual(listed.workspaces, [{ id: workspaceID, local: true }], "Replacement is not from this Location")
    const result = success(replacement)
    strict.equal(result.stale, false, "Missing current Session page")
    const chain = [network[previous]!, discovered, page, network[invalidation]!, network[end]!, groups, listed, next, result]
    strict(chain.every((row, i) => !i || decodeNumber(row.atMs) > decodeNumber(chain[i - 1]!.atMs)), "Out-of-order inventory replacement")
    return { generation, request, replacement, inventory: workspace, invalidation, queryHash }
  })
}
