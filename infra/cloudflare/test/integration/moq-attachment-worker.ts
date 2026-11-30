import { FrameSchema, decodeStrict } from "../../../../packages/protocol/src/v5"
import production, { DeviceRelay as ProductionRelay, PreviewDirectory } from "../../src/index"
import type { WorkerEnv } from "../../src/env"

export { PreviewDirectory }

const bindingPath = "/__test/attachment-bindings"
const resetPath = "/__test/reset-relay"

export class DeviceRelay extends ProductionRelay {
  private bindings = 0
  private consumedPiece = false

  override async webSocketMessage(socket: WebSocket, message: string | ArrayBuffer) {
    await super.webSocketMessage(socket, message)
    if (message instanceof ArrayBuffer && this.ctx.getTags(socket).includes("client")) {
      const { body } = decodeStrict(FrameSchema, new Uint8Array(message))
      if (body.case === "control" && body.value.kind.case === "credit" &&
          body.value.kind.value.transferId && body.value.kind.value.consumedThrough === 1n) this.consumedPiece = true
    }
  }

  override async fetch(request: Request): Promise<Response> {
    if (new URL(request.url).pathname === resetPath) this.ctx.abort("Isolated attachment relay reset")
    if (new URL(request.url).pathname === bindingPath) return Response.json({ bindings: this.bindings, consumedPiece: this.consumedPiece })
    const response = await super.fetch(request)
    if (response.status === 101 && response.headers.get("sec-websocket-protocol") === "qmux-01.moqt-16") this.bindings++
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
