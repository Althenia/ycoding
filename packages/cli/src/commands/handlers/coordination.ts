import { Effect, Option } from "effect"
import { CoordinationCommand, coordinationRequest } from "../coordination"
import { Runtime } from "../../framework/runtime"
import { frontendClient } from "../../services/client"
import { ServerConnection } from "../../services/server-connection"

export default Runtime.handler(CoordinationCommand, Effect.fn("cli.coordination")(function* (input) {
  const request = yield* Effect.try(() => coordinationRequest(input.action, Option.getOrUndefined(input.group), Option.getOrUndefined(input.data)))
  const connection = yield* ServerConnection.resolve({ server: Option.getOrUndefined(input.server), standalone: input.standalone, mismatch: "ignore" })
  const client = yield* frontendClient(connection.endpoint)
  const data = yield* Effect.tryPromise({
    try: (signal): Promise<unknown> => {
      switch (request.action) {
        case "list": return client.coordination.list({ signal })
        case "get": return client.coordination.get(request.input, { signal })
        case "create": return client.coordination.create(request.input, { signal })
        case "update": return client.coordination.update(request.input, { signal })
        case "delete": return client.coordination.delete(request.input, { signal })
      }
    },
    catch: (error) => new Error(
      typeof error === "object" && error !== null && "message" in error && typeof error.message === "string"
        ? error.message
        : String(error),
      { cause: error },
    ),
  })
  if (request.action !== "delete") process.stdout.write(`${JSON.stringify({ data })}\n`)
}, Effect.catch((error) => Effect.sync(() => {
  process.stderr.write(`ycoding: ${error.message}\n`)
  process.exitCode = 1
}))))
