import { createMemo, createSignal, onCleanup, onMount, Show, type JSX } from "solid-js"
import { buildAppAllow, buildAppCsp, type AppCsp, type AppPermissions } from "../mcp-app"
import "./mcp-app.css"

export interface McpAppView {
  readonly resourceUri: string
  readonly html: string | null
  readonly tool: unknown
  readonly input: unknown
  readonly output: unknown
  readonly csp?: AppCsp
  readonly permissions?: AppPermissions
  readonly prefersBorder?: boolean
}

export interface McpAppHostHandlers {
  readonly callTool?: (tool: string, args: Record<string, unknown>) => Promise<unknown>
  readonly readResource?: (uri: string) => Promise<unknown>
  readonly sendMessage?: (text: string) => Promise<void>
  readonly openLink?: (url: string) => void
}

export interface McpAppProps {
  readonly view?: McpAppView | null
  readonly fallback: JSX.Element
  readonly displayMode?: "inline" | "fullscreen" | "pip"
  readonly handlers?: McpAppHostHandlers
}

const protocolVersion = "2026-01-26"
const maxHtml = 256 * 1024
const maxNodes = 4096
const maxFrameRequests = 4096
const maxDepth = 32
const handshakeTimeout = 2_000
const minHeight = 64
const maxHeight = 1600
const staticElements = new Set([
  "article", "aside", "b", "blockquote", "br", "caption", "code", "dd", "details", "div", "dl", "dt", "em", "figcaption",
  "figure", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "i", "kbd", "li", "main", "mark", "ol", "p",
  "pre", "s", "samp", "section", "small", "span", "strong", "sub", "summary", "sup", "table", "tbody", "td", "tfoot",
  "th", "thead", "tr", "u", "ul", "var",
])

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)

function staticMarkup(html: string): string | undefined {
  if (html.length > maxHtml || !html.trim()) return undefined
  const template = document.createElement("template")
  template.innerHTML = html
  let remaining = maxNodes
  let hasContent = false
  const serialize = (parent: ParentNode, depth: number): string | undefined => {
    if (depth > maxDepth) return undefined
    let result = ""
    for (const child of parent.childNodes) {
      if (--remaining < 0) return undefined
      if (child.nodeType === Node.COMMENT_NODE) continue
      if (child.nodeType === Node.TEXT_NODE) {
        const text = child.textContent ?? ""
        if (text.trim()) hasContent = true
        result += text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
        continue
      }
      if (!(child instanceof HTMLElement) || child.namespaceURI !== "http://www.w3.org/1999/xhtml"
        || child.attributes.length !== 0 || !staticElements.has(child.localName)) return undefined
      const tag = child.localName
      if (tag === "br" || tag === "hr") {
        result += `<${tag}>`
        continue
      }
      const contents = serialize(child, depth + 1)
      if (contents === undefined) return undefined
      result += `<${tag}>${contents}</${tag}>`
    }
    return result
  }
  const result = serialize(template.content, 0)
  return hasContent ? result : undefined
}

function staticFrameDocument(markup: string, nonce: string, initId: string, parentOrigin: string, cspMeta: string): string {
  return `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="${cspMeta}">
<meta charset="utf-8"><meta name="referrer" content="no-referrer">
<style nonce="${nonce}">
  :root { color-scheme: light dark; overflow-wrap: anywhere; }
  body { margin: 1rem; font: 1rem/1.5 system-ui, sans-serif; }
  pre { white-space: pre-wrap; }
</style></head><body>${markup}
<script nonce="${nonce}">
  const origin = ${JSON.stringify(parentOrigin)};
  const version = ${JSON.stringify(protocolVersion)};
  const id = ${JSON.stringify(initId)};
  const send = (message) => parent.postMessage({ jsonrpc: "2.0", ...message }, origin === "null" ? "*" : origin);
  function receive(event) {
    if (event.source !== parent || event.origin !== origin) return;
    const data = event.data;
    if (data?.jsonrpc !== "2.0" || data.id !== id || data.result?.protocolVersion !== version) return;
    removeEventListener("message", receive);
    send({ method: "ui/notifications/initialized" });
  }
  addEventListener("message", receive);
  send({ method: "ui/initialize", id, params: {
    appInfo: { name: "Static MCP App", version }, appCapabilities: {}, protocolVersion: version,
  } });
</script></body></html>`
}

function escapeAttr(value: string): string {
  return value.replaceAll("&", "&amp;").replaceAll("\"", "&quot;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
}

function interactiveFrameDocument(html: string, cspMeta: string): string {
  const securityMeta = `<meta http-equiv="Content-Security-Policy" content="${escapeAttr(cspMeta)}"><meta name="referrer" content="no-referrer">`
  const headMatch = /<head(?:\s[^>]*)?>/i.exec(html)
  if (headMatch) {
    const insertAt = headMatch.index + headMatch[0].length
    return `${html.slice(0, insertAt)}${securityMeta}${html.slice(insertAt)}`
  }
  const htmlMatch = /<html(?:\s[^>]*)?>/i.exec(html)
  if (htmlMatch) {
    const insertAt = htmlMatch.index + htmlMatch[0].length
    return `${html.slice(0, insertAt)}<head>${securityMeta}</head>${html.slice(insertAt)}`
  }
  return `<!doctype html><html><head><meta charset="utf-8">${securityMeta}</head><body>${html}</body></html>`
}

function resultParams(output: unknown) {
  if (typeof output === "string") return { content: [{ type: "text", text: output }] }
  if (!isRecord(output)) return undefined
  const content = Array.isArray(output.content) ? output.content.flatMap((block: unknown) =>
    isRecord(block) && block.type === "text" && typeof block.text === "string" ? [{ type: "text", text: block.text }] : [],
  ) : []
  return {
    content,
    ...(isRecord(output.structuredContent) ? { structuredContent: output.structuredContent } : {}),
    ...(typeof output.isError === "boolean" ? { isError: output.isError } : {}),
  }
}

function messageText(content: unknown): string | undefined {
  if (typeof content === "string") return content.trim() || undefined
  if (!Array.isArray(content)) return undefined
  const parts = content.flatMap((block) =>
    isRecord(block) && block.type === "text" && typeof block.text === "string" ? [block.text] : [],
  )
  const joined = parts.join("\n").trim()
  return joined || undefined
}

function safeExternalUrl(raw: unknown): string | undefined {
  if (typeof raw !== "string" || raw.length === 0 || raw.length > 2048) return undefined
  try {
    const parsed = new URL(raw)
    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") return undefined
    return parsed.toString()
  } catch {
    return undefined
  }
}

function currentTheme(): "light" | "dark" {
  if (typeof document !== "undefined") {
    const attr = document.documentElement.dataset.theme
    if (attr === "dark" || attr === "light") return attr
  }
  if (typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches) return "dark"
  return "light"
}

export function McpApp(props: McpAppProps): JSX.Element {
  const prepared = createMemo(() => {
    const view = props.view
    if (typeof document === "undefined" || !view || typeof view.resourceUri !== "string" || typeof view.html !== "string") return undefined
    if (!view.html.trim() || new TextEncoder().encode(view.html).byteLength > maxHtml) return undefined
    try {
      const resource = new URL(view.resourceUri)
      if (resource.protocol !== "ui:" || !resource.hostname) return undefined
      const staticHtml = staticMarkup(view.html)
      if (staticHtml !== undefined) {
        return {
          mode: "static" as const,
          html: staticHtml,
          csp: view.csp,
          permissions: view.permissions,
          prefersBorder: view.prefersBorder === true,
          input: isRecord(view.input) ? view.input : undefined,
          output: resultParams(view.output),
        }
      }
      return {
        mode: "interactive" as const,
        html: view.html,
        csp: view.csp,
        permissions: view.permissions,
        prefersBorder: view.prefersBorder === true,
        input: isRecord(view.input) ? view.input : undefined,
        output: resultParams(view.output),
      }
    } catch {
      return undefined
    }
  })
  return (
    <Show keyed when={prepared()} fallback={props.fallback}>
      {(value) => <AppFrame {...value} displayMode={props.displayMode ?? "inline"} handlers={props.handlers} fallback={props.fallback} />}
    </Show>
  )
}

function AppFrame(props: {
  readonly mode: "static" | "interactive"
  readonly html: string
  readonly csp: AppCsp | undefined
  readonly permissions: AppPermissions | undefined
  readonly prefersBorder: boolean
  readonly input: Record<string, unknown> | undefined
  readonly output: ReturnType<typeof resultParams>
  readonly displayMode: "inline" | "fullscreen" | "pip"
  readonly handlers: McpAppHostHandlers | undefined
  readonly fallback: JSX.Element
}): JSX.Element {
  const [status, setStatus] = createSignal<"loading" | "ready" | "failed">("loading")
  const [heightPx, setHeightPx] = createSignal<number | undefined>(undefined)
  let frame: HTMLIFrameElement | undefined

  onMount(() => {
    const element = frame
    const parent = element?.ownerDocument.defaultView
    const source = element?.contentWindow
    if (!element || !parent || !source || !("srcdoc" in element) || !element.sandbox?.supports?.("allow-scripts")) {
      setStatus("failed")
      return
    }
    const bytes = parent.crypto?.getRandomValues(new Uint8Array(16))
    if (!bytes) {
      setStatus("failed")
      return
    }
    const nonce = Array.from(bytes, (value) => value.toString(16).padStart(2, "0")).join("")
    const initId = `init-${nonce}`
    let phase: "initialize" | "ready" | "done" = "initialize"
    let loaded = false
    let receiverActive = true
    const send = (message: Record<string, unknown>) => source.postMessage({ jsonrpc: "2.0", ...message }, "*")
    const stop = () => {
      if (receiverActive && phase === "done") {
        try {
          send({ id: `teardown-${nonce}`, method: "ui/resource-teardown", params: {} })
        } catch {
          // ignore teardown postMessage errors on detached frames
        }
      }
      receiverActive = false
      parent.clearTimeout(timer)
      parent.removeEventListener("message", receive)
      element.removeEventListener("load", load)
    }
    const fail = () => {
      stop()
      setStatus("failed")
    }
    const load = () => {
      if (loaded) fail()
      else loaded = true
    }

    const hostCapabilities = () => {
      if (props.mode === "static") return {}
      return {
        openLinks: {},
        logging: {},
        ...(props.handlers?.callTool ? { serverTools: {} } : {}),
        ...(props.handlers?.readResource ? { serverResources: {} } : {}),
        ...(props.csp || props.permissions ? {
          sandbox: {
            ...(props.csp ? { csp: props.csp } : {}),
            ...(props.permissions ? { permissions: props.permissions } : {}),
          },
        } : {}),
      }
    }

    const hostContext = () => {
      if (props.mode === "static") return {}
      return {
        theme: currentTheme(),
        displayMode: props.displayMode,
        availableDisplayModes: [props.displayMode],
        platform: "web",
        locale: typeof navigator !== "undefined" ? navigator.language || "en-US" : "en-US",
        timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC",
        containerDimensions: {
          ...(element.clientWidth > 0 ? { maxWidth: element.clientWidth } : {}),
          maxHeight,
        },
      }
    }

    const handleRequest = async (id: string | number, method: string, params: Record<string, unknown>) => {
      const reply = (payload: Record<string, unknown>) => {
        if (receiverActive && element.isConnected && element.contentWindow === source) send({ id, ...payload })
      }
      if (method === "tools/call") {
        if (!props.handlers?.callTool) {
          reply({ error: { code: -32601, message: "Server tools are not available" } })
          return
        }
        const name = typeof params.name === "string" ? params.name : ""
        const args = isRecord(params.arguments) ? params.arguments : {}
        if (!name || name.length > 256) {
          reply({ error: { code: -32602, message: "Invalid tool name" } })
          return
        }
        try {
          const result = await props.handlers.callTool(name, args)
          if (result === undefined) {
            reply({ error: { code: -32603, message: "Tool call unavailable" } })
            return
          }
          reply({ result })
        } catch (error) {
          reply({ error: { code: -32603, message: error instanceof Error ? error.message : "Tool call failed" } })
        }
        return
      }
      if (method === "resources/read") {
        if (!props.handlers?.readResource) {
          reply({ error: { code: -32601, message: "Server resources are not available" } })
          return
        }
        const uri = typeof params.uri === "string" ? params.uri : ""
        if (!uri || uri.length > 2048) {
          reply({ error: { code: -32602, message: "Invalid resource URI" } })
          return
        }
        try {
          const result = await props.handlers.readResource(uri)
          if (result === undefined) {
            reply({ error: { code: -32603, message: "Resource unavailable" } })
            return
          }
          reply({ result })
        } catch (error) {
          reply({ error: { code: -32603, message: error instanceof Error ? error.message : "Resource read failed" } })
        }
        return
      }
      if (method === "ui/open-link") {
        const url = safeExternalUrl(params.url)
        if (!url) {
          reply({ error: { code: -32602, message: "Only http and https URLs are allowed" } })
          return
        }
        if (props.handlers?.openLink) props.handlers.openLink(url)
        else parent.open(url, "_blank", "noopener,noreferrer")
        reply({ result: {} })
        return
      }
      if (method === "ui/message") {
        const text = messageText(params.content)
        if (!text) {
          reply({ error: { code: -32602, message: "Message content is empty" } })
          return
        }
        if (!props.handlers?.sendMessage) {
          reply({ error: { code: -32601, message: "Sending messages is not available" } })
          return
        }
        try {
          await props.handlers.sendMessage(text)
          reply({ result: {} })
        } catch (error) {
          reply({ error: { code: -32603, message: error instanceof Error ? error.message : "Message failed" } })
        }
        return
      }
      if (method === "ui/update-model-context") {
        reply({ result: {} })
        return
      }
      if (method === "ui/request-display-mode") {
        reply({ result: { mode: props.displayMode } })
        return
      }
      reply({ error: { code: -32601, message: `Unsupported method: ${method}` } })
    }

    const received = new Set<string | number>()
    const receive = (event: MessageEvent<unknown>) => {
      if (!receiverActive || !element.isConnected || element.contentWindow !== source || event.source !== source || event.origin !== "null") return
      const message = event.data
      if (!isRecord(message) || message.jsonrpc !== "2.0") return
      try {
        const validInitId = props.mode === "static"
          ? message.id === initId
          : (typeof message.id === "string" || typeof message.id === "number")
        if (phase === "initialize" && message.method === "ui/initialize" && validInitId && isRecord(message.params)
          && typeof message.params.protocolVersion === "string"
          && (props.mode === "interactive" || message.params.protocolVersion === protocolVersion)
          && isRecord(message.params.appCapabilities)
          && isRecord(message.params.appInfo) && typeof message.params.appInfo.name === "string"
          && typeof message.params.appInfo.version === "string") {
          phase = "ready"
          send({
            id: message.id,
            result: {
              protocolVersion,
              hostInfo: { name: "YCoding", version: protocolVersion },
              hostCapabilities: hostCapabilities(),
              hostContext: hostContext(),
            },
          })
        } else if (phase === "ready" && message.method === "ui/notifications/initialized" && !("id" in message)
          && (!("params" in message) || isRecord(message.params))) {
          phase = "done"
          parent.clearTimeout(timer)
          send({ method: "ui/notifications/tool-input", params: props.input ? { arguments: props.input } : {} })
          if (props.output) send({ method: "ui/notifications/tool-result", params: props.output })
          setStatus("ready")
        } else if (phase === "done" && props.mode === "interactive" && typeof message.method === "string") {
          const params = isRecord(message.params) ? message.params : {}
          if (message.method === "ui/notifications/size-changed" && !("id" in message)) {
            if (typeof params.height === "number" && Number.isFinite(params.height)) {
              setHeightPx(Math.max(minHeight, Math.min(maxHeight, Math.round(params.height))))
            }
          } else if (message.method === "notifications/message" && !("id" in message)) {
            // Accepted MCP Apps log notification
          } else if (typeof message.id === "string" || typeof message.id === "number") {
            if (received.has(message.id)) return
            if (received.size >= maxFrameRequests) {
              fail()
              return
            }
            received.add(message.id)
            void handleRequest(message.id, message.method, params)
          }
        }
      } catch {
        fail()
      }
    }
    const timer = parent.setTimeout(fail, handshakeTimeout)
    parent.addEventListener("message", receive)
    element.addEventListener("load", load)
    onCleanup(stop)
    try {
      const cspMeta = buildAppCsp(props.csp, props.mode === "interactive", nonce)
      element.srcdoc = props.mode === "static"
        ? staticFrameDocument(props.html, nonce, initId, parent.origin, cspMeta)
        : interactiveFrameDocument(props.html, cspMeta)
    } catch {
      fail()
    }
  })

  const allowAttr = () => buildAppAllow(props.permissions)

  return (
    <>
      <Show when={status() !== "ready"}>{props.fallback}</Show>
      <Show when={status() !== "failed"}>
        <iframe
          class={props.prefersBorder ? "mcp-app-frame mcp-app-frame--bordered" : "mcp-app-frame"}
          style={heightPx() !== undefined ? { "block-size": `${heightPx()}px` } : undefined}
          title="MCP App preview"
          sandbox="allow-scripts"
          allow={allowAttr()}
          referrerpolicy="no-referrer"
          hidden={status() !== "ready"}
          ref={(element) => { frame = element }}
        />
      </Show>
    </>
  )
}
