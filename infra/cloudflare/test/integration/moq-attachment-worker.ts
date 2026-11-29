import production, { DeviceRelay as ProductionRelay, PreviewDirectory } from "../../src/index"
import type { WorkerEnv } from "../../src/env"

export { PreviewDirectory }

const resetPath = "/__test/reset-relay"

export class DeviceRelay extends ProductionRelay {
  override fetch(request: Request): Promise<Response> {
    if (new URL(request.url).pathname === resetPath) this.ctx.abort("Isolated attachment relay reset")
    return super.fetch(request)
  }
}

export default {
  fetch(request: Request, env: WorkerEnv): Promise<Response> {
    const url = new URL(request.url)
    if (url.pathname !== resetPath) return production.fetch(request, env)
    const name = url.searchParams.get("name")
    if (request.method !== "POST" || !name?.startsWith("v5:"))
      return Promise.resolve(new Response(null, { status: 400 }))
    return env.DEVICE_RELAY.getByName(name).fetch(request)
  },
}
