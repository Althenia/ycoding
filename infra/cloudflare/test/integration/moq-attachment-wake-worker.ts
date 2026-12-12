import production, { DeviceRelay, PreviewDirectory } from "../../src/index"
import type { WorkerEnv } from "../../src/env"
import { binaryRelaySocketTag, moqAttachmentSocketTag } from "../../src/relay/binary-adapter"
import type { DeviceSnapshot, PeerSnapshot, RelayConnection } from "../../src/relay/binary-core"

const statePath = "/__test/wake-state"

function sockets(ctx: DurableObjectState) {
  return {
    control: ctx
      .getWebSockets(binaryRelaySocketTag)
      .map((socket) => {
        const saved: {
          identity: RelayConnection
          carrier?: unknown
          generation?: number
          device?: DeviceSnapshot
          peer?: PeerSnapshot
        } = socket.deserializeAttachment()
        return {
          role: saved.identity.role,
          connectionID: saved.identity.connectionID,
          peerConnectionID: saved.peer?.connectionID,
          epoch: saved.peer?.connection.epoch,
          sourceEpoch: saved.device?.sourceEpoch,
          generation: saved.generation,
          carrier: typeof saved.carrier === "object" && saved.carrier !== null,
        }
      })
      .sort((left, right) => left.role.localeCompare(right.role)),
    moq: ctx.getWebSockets(moqAttachmentSocketTag).map((socket): unknown => socket.deserializeAttachment()),
  }
}

class WakeRelay extends DeviceRelay {
  readonly #instance = crypto.randomUUID()
  readonly #arrival: ReturnType<typeof sockets>

  constructor(ctx: DurableObjectState, env: WorkerEnv) {
    const arrival = sockets(ctx)
    super(ctx, env)
    this.#arrival = arrival
  }

  override fetch(request: Request): Promise<Response> {
    if (new URL(request.url).pathname !== statePath) return super.fetch(request)
    return Promise.resolve(
      Response.json({ instance: this.#instance, arrival: this.#arrival, current: sockets(this.ctx) }),
    )
  }
}

export { WakeRelay as DeviceRelay, PreviewDirectory }

export default {
  fetch(request: Request, env: WorkerEnv): Promise<Response> {
    const url = new URL(request.url)
    if (url.pathname !== statePath) return production.fetch(request, env)
    const name = url.searchParams.get("name")
    if (request.method !== "GET" || !name?.startsWith("v5:"))
      return Promise.resolve(new Response(null, { status: 400 }))
    return env.DEVICE_RELAY.getByName(name).fetch(request)
  },
}
