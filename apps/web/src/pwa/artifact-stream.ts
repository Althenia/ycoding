const prefix = "/_artifact/"
const channel = "ycoding:artifact"

export type PreviewClient = { id: string; postMessage: (message: unknown, ports: Transferable[]) => void }

function reply<T>(send: (port: MessagePort) => void): Promise<T> {
  const pair = new MessageChannel()
  return new Promise<T>((resolve, reject) => {
    const timeout = setTimeout(() => {
      pair.port1.close()
      reject(new Error("Preview connection expired. Refresh the page."))
    }, 5000)
    pair.port1.onmessage = (event) => {
      clearTimeout(timeout)
      pair.port1.close()
      resolve(event.data)
    }
    send(pair.port2)
  })
}

export function identifyPreviewClient(event: { data: unknown; source: { id?: string } | null; ports: readonly MessagePort[] }) {
  if (event.data === channel && event.source?.id) event.ports[0]?.postMessage(event.source.id)
}

export function streamRequest(request: Request, origin: string, clients: { get: (id: string) => Promise<PreviewClient | undefined> }) {
  const url = new URL(request.url)
  if (url.origin !== origin || !url.pathname.startsWith(prefix)) return undefined
  const match = /^\/_artifact\/([\w-]+)\/([\da-f-]{36})$/.exec(url.pathname)
  if (!match || request.method !== "GET") return Promise.resolve(new Response(null, { status: 404 }))
  return clients.get(match[1]!).then(async (owner) => {
    if (!owner) return new Response(null, { status: 410 })
    const result = await reply<{ stream: ReadableStream | null; status: number; headers: Record<string, string> }>((port) =>
      owner.postMessage({ type: channel, id: match[2], range: request.headers.get("range"), download: url.search === "?download" }, [port]))
    return new Response(result.stream, { status: result.status, headers: result.headers })
  }).catch(() => new Response(null, { status: 410 }))
}

export async function streamURL(respond: (range: string | null) => Response, signal: AbortSignal) {
  const container = navigator.serviceWorker
  if (!container) throw new Error("Streaming requires service worker support in a secure browser context.")
  if (import.meta.env.DEV && !container.controller) await container.register("/sw.js", { type: "module" })
  const worker = container.controller ?? await new Promise<ServiceWorker | null>((resolve) => {
    const timer = setTimeout(() => resolve(null), 5000)
    container.addEventListener("controllerchange", () => { clearTimeout(timer); resolve(container.controller) }, { once: true, signal })
  })
  if (!worker) throw new Error("Preview connection unavailable")
  const owner = await reply<string>((port) => worker.postMessage(channel, [port]))
  signal.throwIfAborted()
  const id = crypto.randomUUID()
  container.addEventListener("message", (event) => {
    if (event.source !== container.controller || event.data?.type !== channel || event.data.id !== id || !event.ports[0]) return
    const response = respond(event.data.range)
    if (event.data.download) {
      response.headers.set("Content-Disposition", "attachment")
      response.headers.set("Content-Type", "application/octet-stream")
    }
    event.ports[0].postMessage({ status: response.status, headers: Object.fromEntries(response.headers), stream: response.body }, response.body ? [response.body] : [])
  }, { signal })
  return `${prefix}${owner}/${id}`
}
