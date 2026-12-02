import { Effect } from "effect"
import { Runtime } from "../../../framework/runtime"
import { readRelayAttachment } from "@ycoding-ai/remote/bun-attachment"
import { RemoteCommand } from "../../remote"

export default Runtime.handler(
  RemoteCommand.commands.attachment,
  Effect.fn("cli.remote.attachment")(function* (input) {
    const file = yield* Effect.tryPromise((signal) => readRelayAttachment(input.profile, input, signal))
    process.stdout.write(JSON.stringify(file) + "\n")
  }),
)
