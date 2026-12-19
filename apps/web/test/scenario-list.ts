import type { RelayRequestView } from "../src/remote/wire-views"

export function answerScenarioList(request: RelayRequestView) {
  const input = request.input ?? {}
  const unexpected = Object.keys(input).filter((key) => key !== "messageID" && key !== "limit")
  if (request.sessionID === undefined || unexpected.length > 0 || (input.messageID !== undefined && typeof input.messageID !== "string") || (input.limit !== undefined && typeof input.limit !== "number"))
    throw new Error(`Malformed session.scenario.list request: ${JSON.stringify({ sessionID: request.sessionID, input })}`)
  return { data: { blocks: [], truncated: false } }
}
