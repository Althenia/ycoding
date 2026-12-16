import { Show, createSignal, onCleanup, onMount } from "solid-js"
import { artifactBlob, artifactType, chunkSize, type ArtifactReader } from "../artifact"

const policy = "default-src 'none'; script-src 'unsafe-inline' blob:; style-src 'unsafe-inline' blob:; img-src blob: data:; font-src blob: data:; media-src blob: data:; connect-src blob: data:; worker-src 'none'; base-uri 'none'; form-action 'none'"

function reportFrame() {
  window.addEventListener("message", async (event) => {
    if (event.source !== parent || !event.ports[0]) return
    const host = event.ports[0]
    const root = new URL("https://artifact.invalid/bundle/")
    const base = new URL(event.data.path.split("/").map(encodeURIComponent).join("/"), root)
    const path = (raw: string, relative = base) => {
      const url = new URL(raw, relative)
      if (url.origin !== root.origin || !url.pathname.startsWith(root.pathname)) throw new Error("Not a report resource")
      return decodeURIComponent(url.pathname.slice(root.pathname.length))
    }
    const pending = new Map<string, Promise<Blob>>()
    function read(resource: string) {
      const previous = pending.get(resource)
      if (previous) return previous
      const result = new Promise<Blob>((resolve, reject) => {
        const pair = new MessageChannel()
        pair.port1.onmessage = (reply) => {
          pair.port1.close()
          if (reply.data instanceof Blob) resolve(reply.data)
          else reject(new Error("Report resource unavailable"))
        }
        host.postMessage({ action: "read", resource }, [pair.port2])
      })
      pending.set(resource, result)
      return result
    }
    const local = (value: string) => value !== "" && !/^(?:#|data:|blob:)/i.test(value)
    const blob = async (raw: string, relative = base) => URL.createObjectURL(await read(path(raw, relative)))
    async function styles(text: string, relative: URL) {
      const matches = Array.from(text.matchAll(/url\(\s*['"]?([^'"()\s]+)['"]?\s*\)/gi))
      const urls = await Promise.all(matches.map(async (match) => local(match[1]!)
        ? blob(match[1]!, relative).then((url) => `url("${url}")`, () => "none") : match[0]))
      return matches.reduceRight((result, match, index) => result.slice(0, match.index) + urls[index] + result.slice(match.index + match[0].length), text)
    }
    const nativeFetch = window.fetch.bind(window)
    const web: Window = window
    web.fetch = async (input, init) => {
      const value = input instanceof Request ? input.url : String(input)
      if (!local(value)) return nativeFetch(input, init)
      if ((init?.method ?? (input instanceof Request ? input.method : "GET")) !== "GET") throw new Error("Read-only report")
      return new Response(await read(path(value)))
    }
    const memoryStorage = () => {
      const values = new Map<string, string>()
      const api: Storage = {
        get length() { return values.size },
        key: (index) => [...values.keys()][index] ?? null,
        getItem: (key) => values.get(key) ?? null,
        setItem: (key, value) => { values.set(key, value) },
        removeItem: (key) => { values.delete(key) },
        clear: () => values.clear(),
      }
      const own = (key: string | symbol): key is string => typeof key === "string" && !(key in api)
      return new Proxy(api, {
        get: (target, key) => own(key) ? values.get(key) : Reflect.get(target, key),
        set: (target, key, value) => own(key) ? (values.set(key, String(value)), true) : Reflect.set(target, key, value),
        has: (target, key) => own(key) ? values.has(key) : Reflect.has(target, key),
        deleteProperty: (target, key) => own(key) ? (values.delete(key), true) : Reflect.deleteProperty(target, key),
      })
    }
    for (const name of ["localStorage", "sessionStorage"] as const) {
      try { void window[name] } catch { Object.defineProperty(window, name, { value: memoryStorage(), configurable: true }) }
    }
    const doc = new DOMParser().parseFromString(event.data.html, "text/html")
    doc.querySelectorAll("base, meta[http-equiv], link:not([rel=stylesheet])").forEach((node) => node.remove())
    const sources = new WeakMap<Element, string>()
    const load = async (el: Element) => {
      const src = el.getAttribute("src")
      if (!src || !local(src) || sources.get(el) === src) return
      sources.set(el, src)
      const resource = path(src)
      if (el.matches("video,audio,source") && !el.closest("picture")) {
        const media = el.closest("video,audio")
        if (!media) return
        const play = document.createElement("button")
        play.textContent = `Play ${resource.split("/").at(-1)}`
        play.onclick = () => host.postMessage({ action: "play", resource })
        media.replaceWith(play)
        return
      }
      const url = await blob(src)
      if (el.getAttribute("src") === src) el.setAttribute("src", url)
    }
    const assets = "img[src],video[src],audio[src],source[src]"
    const observe = (node: Node) => {
      if (!(node instanceof Element)) return
      if (node.matches(assets)) void load(node).catch(() => undefined)
      node.querySelectorAll(assets).forEach((el) => void load(el).catch(() => undefined))
    }
    const observer = new MutationObserver((changes) => {
      for (const change of changes) {
        if (change.type === "attributes") observe(change.target)
        change.addedNodes.forEach(observe)
      }
    })
    document.open()
    document.addEventListener("keydown", key => { if (key.key === "Escape") host.postMessage("close") })
    document.addEventListener("click", (click) => {
      const anchor = click.target instanceof Element ? click.target.closest("a") : null
      const href = anchor?.getAttribute("href")
      if (!href || href.startsWith("#")) return
      click.preventDefault()
      if (local(href)) host.postMessage({ action: "navigate", resource: path(href) })
    })
    await Promise.all([...doc.querySelectorAll("script[src],link[rel=stylesheet],style")].map(async (el) => {
      if (el.localName === "style") {
        el.textContent = await styles(el.textContent ?? "", base)
        return
      }
      const attr = el.localName === "link" ? "href" : "src"
      const raw = el.getAttribute(attr)
      if (!raw || !local(raw)) return
      const url = await (async () => {
        if (attr === "src") return blob(raw)
        const css = await (await read(path(raw))).text()
        return URL.createObjectURL(new Blob([await styles(css, new URL(raw, base))], { type: "text/css" }))
      })().catch(() => undefined)
      if (url) el.setAttribute(attr, url)
      else el.remove()
    }))
    observer.observe(document, { childList: true, subtree: true, attributes: true, attributeFilter: ["src"] })
    document.write(event.data.prefix + doc.documentElement.outerHTML)
    document.close()
  }, { once: true })
  parent.postMessage("ycoding:report-ready", "*")
}

export function ArtifactReport(props: {
  html: string
  filename: string
  reader: (resource: string) => ArtifactReader
  play: (resource: string) => void
  fail: (reason: string) => void
  close: () => void
}) {
  const [page, setPage] = createSignal({ path: props.filename, html: props.html })
  const prefix = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${policy}"><meta name="referrer" content="no-referrer">`
  return <Show when={page()} keyed>{(current) => {
    let frame: HTMLIFrameElement | undefined
    const controller = new AbortController()
    const signal = controller.signal
    const channel = new MessageChannel()
    let remaining = 64 * chunkSize
    const handle = async (event: MessageEvent) => {
      const resource = event.data?.resource
      if (typeof resource !== "string" || resource.length > 4096 || /[\\\0]/.test(resource) || resource.split("/").some(part => !part || part.startsWith("."))) throw new Error("Invalid report resource")
      const type = artifactType(resource)
      if ((event.data.action === "play" || event.data.action === "navigate") && /^(audio|video)\//.test(type)) return props.play(resource)
      if (event.data.action === "navigate" && resource === props.filename) return setPage({ path: props.filename, html: props.html })
      if (event.data.action !== "read" && !(event.data.action === "navigate" && type === "text/html")) throw new Error("Unsupported report link")
      const read = props.reader(resource)
      const head = await read(0, 0, signal)
      const size = head.size
      if (size > remaining) throw new Error("Report resources exceed 64 MiB")
      remaining -= size
      const file = await artifactBlob(read, type, signal, size, head.revision)
      signal.throwIfAborted()
      if (event.data.action === "navigate") return setPage({ path: resource, html: await file.text() })
      event.ports[0]?.postMessage(file)
    }
    channel.port1.onmessage = (event) => {
      if (event.data === "close") return props.close()
      void handle(event).catch((error: unknown) => {
        event.ports[0]?.postMessage(null)
        if (!signal.aborted) props.fail(error instanceof Error ? error.message : "Report resource unavailable")
      })
    }
    onMount(() => {
      if (!frame) return
      const win = frame.ownerDocument.defaultView!
      const ready = (event: MessageEvent) => {
        if (!frame?.contentWindow || event.source !== frame.contentWindow || event.origin !== "null" || event.data !== "ycoding:report-ready") return
        win.removeEventListener("message", ready)
        frame.contentWindow.postMessage({ ...current, prefix }, "*", [channel.port2])
      }
      win.addEventListener("message", ready, { signal })
      frame.srcdoc = `${prefix}<script>(${reportFrame.toString()})()</script>`
    })
    onCleanup(() => { controller.abort(); channel.port1.close() })
    return <iframe ref={frame} title={current.path} sandbox="allow-scripts" referrerpolicy="no-referrer" />
  }}</Show>
}
