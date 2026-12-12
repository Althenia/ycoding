import { createRemoteTransport as createTransport, type RemoteTransportOptions } from "@ycoding-ai/remote/transport"
export * from "@ycoding-ai/remote/transport"

export function createRemoteTransport(options: RemoteTransportOptions) {
  return createTransport({
    ...options,
    document: options.document ?? (typeof document === "undefined" ? undefined : document),
    window: options.window ?? (typeof window === "undefined" ? undefined : window),
  })
}
