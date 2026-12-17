export type Plan = { call: object } | { text: string }

type Element = { id: string, label: string, actions?: string[], value?: string }

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null
}

function text(content: unknown): string {
  if (typeof content === "string") return content
  if (Array.isArray(content)) return content.map((part) => record(part) && typeof part.text === "string" ? part.text : "").join("")
  return ""
}

function json(source: string): unknown {
  const start = source.indexOf("{")
  if (start < 0) return null
  return JSON.parse(source.slice(start, source.lastIndexOf("}") + 1))
}

function observation(source: string) {
  const parsed = json(source)
  const body = record(parsed) && record(parsed.observation) ? parsed.observation : null
  if (!body || typeof body.revision !== "number" || !Array.isArray(body.elements)) return null
  const elements = body.elements.filter((element): element is Element => record(element) && typeof element.id === "string" && typeof element.label === "string")
  return { revision: body.revision, elements }
}

function calls(turn: unknown[]) {
  return turn.flatMap((message) => record(message) && Array.isArray(message.tool_calls) ? message.tool_calls : [])
    .map((call) => record(call) && record(call.function) && typeof call.function.arguments === "string" ? json(call.function.arguments) : null)
    .filter(record)
}

export function plan(messages: unknown[], label: string, value: string, percent?: number): Plan {
  const users = messages.flatMap((message, index) => record(message) && message.role === "user" ? [{ index, text: text(message.content).toLowerCase() }] : [])
  const instruction = users.findLast((user) => user.text.includes(label.toLowerCase())) ?? users.at(-1)
  const turn = messages.slice((instruction?.index ?? -1) + 1)
  const results = turn.filter((message) => record(message) && message.role === "tool").map((message) => record(message) ? text(message.content) : "")
  const performed = turn.some((message) => record(message) && JSON.stringify(message.tool_calls ?? "").includes("perform"))
  const generation = results.map((result) => /"generation"\s*:\s*"([0-9a-fA-F-]{36})"/.exec(result)?.[1]).find(Boolean)
  const last = results.at(-1)
  const interaction = (input: object): Plan => ({ call: { name: "interaction", arguments: input } })
  if (last === undefined) return interaction({ operation: "status" })
  const held = /"state"\s*:\s*"(paused|stopped)"[^}]*?"reason"\s*:\s*"([a-z_]+)"/.exec(last)
  if (held) return { text: `Live control is ${held[1]}: ${held[2]}.` }
  if (!generation) return { text: `No live control grant: ${last.slice(0, 200)}` }
  const made = calls(turn)
  const lastCall = made.at(-1)
  if (lastCall?.operation === "perform" && /"reason"\s*:\s*"confirmation_required"/.test(last)) return interaction({ ...lastCall, operation: "confirm" })
  const confirmAt = made.findLastIndex((call) => call.operation === "confirm")
  if (confirmAt >= 0 && !made.slice(confirmAt).some((call) => call.operation === "perform")) {
    if (/"confirmation_pending"|"pendingDecisions"\s*:\s*[1-9]/.test(last)) return interaction({ operation: "status" })
    if (/"outcome"\s*:\s*"refused"/.test(last)) return { text: `Confirmation was not given: ${last.slice(0, 200)}` }
    return interaction({ ...made[confirmAt], operation: "perform" })
  }
  const observed = observation(last)
  const target = observed?.elements.find((element) => element.label.toLowerCase() === label.toLowerCase())
  if (observed && target && !performed) {
    return interaction({ operation: "perform", generation, revision: observed.revision,
      action: target.actions?.includes("setValue") || percent === undefined
        ? { platform: "macos", type: "setValue", elementID: target.id, text: value }
        : { platform: "macos", type: "drag", elementID: target.id, positionPercent: percent },
      expect: { label: target.label, value } })
  }
  if (observed && target) return { text: `${target.label} is now ${target.value ?? "unknown"}.` }
  if (observed) return { text: `${label} is not in the observed window.` }
  if (/"type"\s*:\s*"(status|result)"/.test(last)) return interaction({ operation: "observe", generation })
  return { text: `Live control stopped: ${last.slice(0, 200)}` }
}
