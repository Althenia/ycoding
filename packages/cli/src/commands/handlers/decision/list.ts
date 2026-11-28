import { Effect, Option } from "effect"
import { DecisionCommand, shellCommand } from "../../decision"
import { Runtime } from "../../../framework/runtime"
import { frontendClient } from "../../../services/client"
import { ServerConnection } from "../../../services/server-connection"

export default Runtime.handler(DecisionCommand.commands.list, Effect.fn("cli.decision.list")(function* (input) {
  const connection = yield* ServerConnection.resolve({ server: Option.getOrUndefined(input.server), standalone: input.standalone, mismatch: "ignore" })
  const client = yield* frontendClient(connection.endpoint)
  const items = yield* Effect.tryPromise({
    try: (signal) => client.decision.list({ signal }),
    catch: (error) => new Error(
      typeof error === "object" && error !== null && "message" in error && typeof error.message === "string"
        ? error.message
        : String(error),
      { cause: error },
    ),
  })
  if (input.json) return yield* Effect.sync(() => { process.stdout.write(`${JSON.stringify(items, null, 2)}\n`) })
  const rows = items.map((item) => [item.kind, `${item.sessionTitle} (${item.sessionID})`, item.directory, item.id, item.summary])
  const headings = ["KIND", "SESSION", "DIRECTORY", "ID", "SUMMARY"]
  const widths = headings.map((heading, index) => Math.max(heading.length, ...rows.map((row) => row[index]!.length)))
  const line = (row: string[]) => row.map((value, index) => value.replaceAll(/[\r\n\t\x1b]/g, " ").padEnd(widths[index]!)).join("  ").trimEnd()
  process.stdout.write(`${line(headings)}\n`)
  for (const [index, item] of items.entries()) {
    process.stdout.write(`${line(rows[index]!)}\n`)
    for (const choice of item.decide) {
      process.stdout.write(`  ${choice.label}${choice.template ? " [template]" : ""}: ${shellCommand(choice.argv)}\n`)
      if (choice.hint) process.stdout.write(`    ${choice.hint}\n`)
    }
  }
  if (items.length === 0) process.stdout.write("No pending decisions.\n")
}, Effect.catch((error) => Effect.sync(() => {
  process.stderr.write(`ycoding: ${error.message}\n`)
  process.exitCode = 1
}))))
