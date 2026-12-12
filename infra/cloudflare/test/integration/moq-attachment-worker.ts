import { FrameSchema, decodeStrict } from "../../../../apps/shared/src/protocol/v5"
import { MoqCarrier } from "../../../../apps/shared/src/protocol/v5/moq"
import production, { DeviceRelay as ProductionRelay, PreviewDirectory } from "../../src/index"
import type { WorkerEnv } from "../../src/env"

export { PreviewDirectory }

const bindingPath = "/__test/attachment-bindings"
const resetPath = "/__test/reset-relay"

// The relay decodes a socket's MoQ input synchronously at the start of webSocketMessage, so the browser's
// v5 Frames are observed by tapping the carrier only while that call is being entered.
let observe: ((frame: Uint8Array) => void) | undefined
const receive = MoqCarrier.prototype.receive
MoqCarrier.prototype.receive = function (message: Uint8Array) {
  const received = receive.call(this, message)
  for (const frame of received.frames) observe?.(frame)
  return received
}

export class DeviceRelay extends ProductionRelay {
  private bindings = 0
  private consumedPiece = false

  override webSocketMessage(socket: WebSocket, message: string | ArrayBuffer) {
    observe = this.ctx.getTags(socket).includes("client") ? (frame) => {
      const { body } = decodeStrict(FrameSchema, frame)
      if (body.case === "control" && body.value.kind.case === "credit" &&
          body.value.kind.value.transferId && body.value.kind.value.consumedThrough === 1n) this.consumedPiece = true
    } : undefined
    const handled = super.webSocketMessage(socket, message)
    observe = undefined
    return handled
  }

  override async fetch(request: Request): Promise<Response> {
    const pathname = new URL(request.url).pathname
    if (pathname === resetPath) this.ctx.abort("Isolated attachment relay reset")
    if (pathname === bindingPath) return Response.json({ bindings: this.bindings, consumedPiece: this.consumedPiece })
    const response = await super.fetch(request)
    if (pathname === "/_ycoding/v5/moq-attachment" && response.status === 101) this.bindings++
    return response
  }
}

export default {
  fetch(request: Request, env: WorkerEnv): Promise<Response> {
    const url = new URL(request.url)
    if (url.pathname !== resetPath && url.pathname !== bindingPath) return production.fetch(request, env)
    const name = url.searchParams.get("name")
    if (request.method !== "POST" || !name?.startsWith("v5:"))
      return Promise.resolve(new Response(null, { status: 400 }))
    return env.DEVICE_RELAY.getByName(name).fetch(request)
  },
}
