import { appendFile, mkdir, readFile, writeFile } from "node:fs/promises"
import { join, resolve } from "node:path"
import { randomBytes } from "node:crypto"
import { connect, createServer, type Socket } from "node:net"

export function fixtureConfig(source: string, root: string) {
  if (!source.includes("defineConfig({ ") || !source.includes("cloudflare({ ")) throw new Error("Unexpected local Cloudflare fixture configuration")
  return source.replace("defineConfig({ ", `defineConfig({ cacheDir: ${JSON.stringify(join(root, ".vite"))}, `)
    .replace("cloudflare({ ", "cloudflare({ inspectorPort: 0, ")
}

export function reconnect(rows: readonly [number, string, ...unknown[]][], start: number, end: number) {
  const events = rows.filter(row => row[0] >= start && row[0] <= end && row[2] === "agent")
  const close = events.findIndex(row => row[1] === "close")
  const accepted = events.findIndex((row, index) => index > close && row[1] === "upgrade" && row[3] === 101)
  const reopened = close >= 0 && accepted > close && events.some((row, index) => index > accepted && row[1] === "message")
  return { closed: close >= 0, reopened, socketError: events[close]?.[4] === "error" }
}

export function latency(values: readonly (number | null)[]) {
  const sorted = values.filter((value): value is number => value !== null).sort((left, right) => left - right)
  const middle = Math.floor(sorted.length / 2)
  const median = sorted.length ? (sorted[middle]! + sorted[Math.floor((sorted.length - 1) / 2)]!) / 2 : null
  return { median, slowest: sorted.at(-1) ?? null, missed: values.length - sorted.length }
}

export async function measure(args: string[]) {
  type CDPReply = { result?: { result?: { value?: unknown } } }
  const numbers = (value: unknown): number[] => {
    if (!Array.isArray(value) || !value.every(Number.isSafeInteger)) throw new Error("Expected numbered words")
    return value
  }
  const text = (value: unknown) => {
    if (typeof value !== "string") throw new Error("Expected a string from a local fixture")
    return value
  }
  const pageSocket = async (port: string) => {
    if (!/^\d+$/.test(port)) throw new Error("Missing local Chrome debug port")
    const pages = await fetch(`http://127.0.0.1:${port}/json/list`).then(response => response.json())
    if (!Array.isArray(pages)) throw new Error("Missing browser tabs")
    const address = text(pages.find(page => page.type === "page")?.webSocketDebuggerUrl)
    if (!address.startsWith(`ws://127.0.0.1:${port}/`)) throw new Error("Expected a local browser socket")
    return new WebSocket(address)
  }
  const [treeArg, distArg, binArg, outArg, plan] = args
  if (!treeArg || !distArg || !binArg || !outArg || !plan) throw new Error("Use harness/final.sh --help")
  const tree = resolve(treeArg)
  const dist = resolve(distArg)
  const bin = resolve(binArg)
  const out = resolve(outArg)
  const steps = plan.split(",").map((part) => {
    const [name, seconds] = part.split(":")
    return { name: name!, seconds: Number(seconds) }
  })
  const chrome = process.env.YCODING_WEB_CHROME
  if (!chrome) throw new Error("Set YCODING_WEB_CHROME to a local Chrome executable")
  const rate = 30

  const localWorker = await import(join(tree, "infra/cloudflare/test/support/local-worker.ts"))
  const cf = join(tree, "node_modules/.bin/cf")

  await mkdir(out, { mode: 0o700 })
  const root = join(out, "scratch")
  const home = join(root, "home")
  const work = join(root, "work")
  const profile = join(root, "chrome")
  await mkdir(join(home, "tmp"), { recursive: true })
  await mkdir(work, { recursive: true })
  await mkdir(profile, { recursive: true })
  const children: { kill: (signal?: number) => void; exited: Promise<number> }[] = []
  const log = (text: string) => console.log(`[${new Date().toTimeString().slice(0, 8)}] ${text}`)

  const provider = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    idleTimeout: 0,
    async fetch(request) {
      if (request.method !== "POST") return new Response(null, { status: 404 })
      const body = await request.json()
      if (!body || typeof body !== "object" || !("messages" in body) || !Array.isArray(body.messages) || !("model" in body))
        return new Response(null, { status: 400 })
      const last = [...body.messages].reverse().find((message) => message.role === "user")
      const said = typeof last?.content === "string" ? last.content : JSON.stringify(last?.content ?? "")
      const wanted = "tools" in body && Array.isArray(body.tools) && body.tools.length ? /STREAM=(\d+)/.exec(said) : null
      const turn = /active (\d+)/.exec(said)?.[1]
      const count = wanted ? Number(wanted[1]) * rate : 2
      const encoder = new TextEncoder()
      const chunk = (delta: object, finish: string | null) =>
        encoder.encode(`data: ${JSON.stringify({ id: "c1", object: "chat.completion.chunk", created: 1, model: body.model, choices: [{ index: 0, delta, finish_reason: finish }] })}\n\n`)
      return new Response(
        new ReadableStream({
          async start(controller) {
            const began = performance.now()
            for (let index = 0; index < count; index++) {
              const wait = began + (index * 1000) / rate - performance.now()
              if (wait > 0) await Bun.sleep(wait)
              controller.enqueue(chunk({ role: "assistant", content: `${turn ? `a${turn}` : ""}w${index} ` }, null))
            }
            controller.enqueue(chunk({}, "stop"))
            controller.enqueue(encoder.encode(`data: ${JSON.stringify({ id: "c1", object: "chat.completion.chunk", created: 1, model: body.model, choices: [], usage: { prompt_tokens: 100, completion_tokens: count, total_tokens: 100 + count } })}\n\ndata: [DONE]\n\n`))
            controller.close()
          },
        }),
        { headers: { "content-type": "text/event-stream" } },
      )
    },
  })

  const password = randomBytes(32).toString("base64url")
  const env = {
    PATH: "/usr/bin:/bin:/usr/sbin:/sbin",
    HOME: home,
    TMPDIR: join(home, "tmp"),
    LANG: "C.UTF-8",
    TERM: "xterm-256color",
    YCODING_CHANNEL: "latest",
    YCODING_DISABLE_MODELS_FETCH: "true",
    YCODING_DISABLE_UPDATE_CHECK: "true",
    YCODING_CONFIG_PROJECT_DISABLE: "true",
    YCODING_PASSWORD: password,
  }

  const run = async (command: string[], options: { cwd: string; env: Record<string, string> }) => {
    const child = Bun.spawn(command, { ...options, stdout: "pipe", stderr: "pipe" })
    const [stdout, stderr, code] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited])
    if (code !== 0) throw new Error(`${command.slice(0, 4).join(" ")} failed ${code}: ${(stderr || stdout).slice(-500)}`)
    return stdout
  }

  let socket: WebSocket | undefined
  try {
    const paths = JSON.parse(await run([join(bin, "ycoding-runtime"), "--paths"], { cwd: work, env }))
    for (const key of ["state", "config", "data", "cache"])
      if (!resolve(paths[key]).startsWith(resolve(home) + "/")) throw new Error(`${key} left the made-up home`)
    const config = paths.config
    await mkdir(config, { recursive: true })
    await writeFile(join(config, "ycoding.json"), JSON.stringify({
      model: "fixture/scripted",
      providers: { fixture: { name: "Scripted", package: "@ai-sdk/openai-compatible", settings: { baseURL: `http://127.0.0.1:${provider.port}/v1`, apiKey: "fixture" }, models: { scripted: { name: "Scripted", api: "chat", capabilities: { tools: true, input: ["text"], output: ["text"] }, limit: { context: 2000000, output: 200000 } } } } },
    }))
    const servicePort = await localWorker.reservePort()
    await writeFile(join(paths.config, paths.serviceFilename), JSON.stringify({ hostname: "127.0.0.1", port: servicePort, password }))
    const server = Bun.spawn([join(bin, "ycoding-runtime"), "serve", "--hostname", "127.0.0.1", "--port", String(servicePort)], { cwd: work, env, stdout: Bun.file(join(out, "service.log")), stderr: Bun.file(join(out, "service.err")) })
    children.push(server)
    const url = `http://127.0.0.1:${servicePort}`
    const auth = `Basic ${Buffer.from(`ycoding:${password}`).toString("base64")}`
    for (let tries = 0; ; tries++) {
      if (await fetch(`${url}/health`, { headers: { authorization: auth }, signal: AbortSignal.timeout(2000) }).then((response) => response.ok, () => false)) break
      if (tries > 480) throw new Error("the service did not become healthy")
      await Bun.sleep(250)
    }
    const api = async (operation: string, session?: string, body?: object) => {
      const args = [join(bin, "ycoding"), "api", operation, "--server", url]
      args.push(...(session ? ["--param", `sessionID=${session}`] : ["-H", `x-ycoding-directory:${encodeURIComponent(work)}`]))
      if (body) args.push("-d", JSON.stringify(body))
      return JSON.parse((await run(args, { cwd: work, env })) || "{}").data
    }
    log("service up")

    const admin = randomBytes(48).toString("base64url")
    const source = `
  import app, { DeviceRelay as Relay, PreviewDirectory } from ${JSON.stringify(join(tree, "infra/cloudflare/src/index.ts"))}
  export { PreviewDirectory }
  const note = (...row) => console.log("QM " + JSON.stringify([Date.now(), ...row]))
  const real = new WeakMap()
  const spent = (result) => (note("d1rows", result.meta?.rows_read ?? null, result.meta?.rows_written ?? null), result)
  const statement = (target) => {
    const wrapped = new Proxy(target, { get: (_, key) => {
      if (key === "bind") return (...values) => statement(target.bind(...values))
      if (key === "all" || key === "run") return async () => spent(await target[key]())
      if (key === "first") return async (column) => { const row = spent(await target.all()).results[0] ?? null; return column === undefined || row === null ? row : row[column] }
      return typeof target[key] === "function" ? target[key].bind(target) : target[key]
    } })
    real.set(wrapped, target)
    return wrapped
  }
  const counting = (env) => ({ ...env, DB: new Proxy(env.DB, { get: (target, key) => {
    if (key === "prepare") return (query) => (note("d1"), statement(target.prepare(query)))
    if (key === "batch") return async (list) => (await target.batch(list.map((item) => real.get(item) ?? item))).map(spent)
    return typeof target[key] === "function" ? target[key].bind(target) : target[key]
  } }) })
  export default {
    fetch(request, env, ctx) { note("worker", new URL(request.url).pathname); return app.fetch(request, counting(env), ctx) },
    scheduled(controller, env, ctx) { return app.scheduled(controller, env, ctx) },
  }
  const who = (socket) => { const found = JSON.stringify(socket.deserializeAttachment?.() ?? null, (key, value) => typeof value === "bigint" ? String(value) : value) ?? ""; return [found.match(/usr_[A-Za-z0-9_-]+/)?.[0] ?? "unknown", found.match(/"role":"(\\w+)"/)?.[1] ?? "unknown"] }
  const marked = (bytes) => { const found = String.fromCharCode(...new Uint8Array(bytes.buffer ?? bytes, bytes.byteOffset ?? 0, Math.min(bytes.byteLength, 60000))); return /alpha-only-7f3a|quota first|quota cut/.test(found) }
  const attribute = ${steps.some((step) => step.name === "isolation")}
  const original = Symbol.for("ycoding.quota.nativeSend")
  const send = WebSocket.prototype[original] ??= WebSocket.prototype.send
  WebSocket.prototype.send = function (data) {
    const result = send.call(this, data)
    if (typeof data !== "string") {
      let identity
      try { identity = this.deserializeAttachment?.()?.identity } catch { return result }
      if (identity?.role === "client" || identity?.role === "agent") {
        note("out", data.byteLength, identity.role)
        if (attribute) {
          note("sentTo", identity.ownerID, identity.role)
          if (marked(data)) note("marked", identity.ownerID, identity.role)
        }
      }
    }
    return result
  }
  export class DeviceRelay extends Relay {
    constructor(state, env) {
      const sql = state.storage.sql
      const exec = sql.exec.bind(sql)
      const open = []
      sql.exec = (...args) => { const cursor = exec(...args); open.push(cursor); return cursor }
      super(state, counting(env))
      this.flushRows = () => { if (open.length) note("rows", open.reduce((sum, c) => sum + c.rowsRead, 0), open.reduce((sum, c) => sum + c.rowsWritten, 0)); open.length = 0 }
    }
    async fetch(request) {
      const path = new URL(request.url).pathname
      note("fetch", path)
      try {
        const response = await super.fetch(request)
        if (path === "/moq/v5/agent") note("upgrade", "agent", response.status)
        return response
      } finally { this.flushRows() }
    }
    async alarm() { note("alarm"); try { return await super.alarm() } finally { this.flushRows() } }
    async webSocketMessage(socket, message) {
      const bytes = typeof message === "string" ? new TextEncoder().encode(message) : new Uint8Array(message)
      note("message", this.ctx.getTags(socket)[1], bytes.length)
      if (attribute && /beta (own session|during the drop)/.test(String.fromCharCode(...bytes.subarray(0, 60000)))) note("beta", who(socket)[0])
      try { return await super.webSocketMessage(socket, message) } finally { this.flushRows() }
    }
    async webSocketClose(socket, code, reason, clean) { note("close", this.ctx.getTags(socket)[1], code); return super.webSocketClose(socket, code, reason, clean) }
    async webSocketError(socket, error) { note("close", this.ctx.getTags(socket)[1], 1006, "error"); return super.webSocketError(socket, error) }
  }
  `
    const local = await localWorker.createLocalWorker({ name: "ycoding-quota", scratchRoot: root, publicDir: dist, vars: { ADMIN_API_KEY: admin }, entrypointSource: source })
    const viteConfig = join(local.root, "vite.config.ts")
    await writeFile(viteConfig, fixtureConfig(await readFile(viteConfig, "utf8"), local.root))
    await run([cf, "d1", "migrations", "apply", local.databaseID, "--local", "--dir", join(tree, "infra/cloudflare/migrations"), "--persist-to", local.persist], { cwd: local.root, env: local.environment })
    const port = await localWorker.reservePort()
    const worker = Bun.spawn([cf, "dev", "--host", "127.0.0.1", "--port", String(port)], { cwd: local.root, env: local.environment, stdout: "pipe", stderr: Bun.file(join(out, "worker.err")) })
    children.push(worker)
    const trace = join(out, "trace.jsonl")
    await writeFile(trace, "")
    const counted: [number, string, ...unknown[]][] = []
    void (async () => {
      let pending = ""
      const decoder = new TextDecoder()
      for await (const piece of worker.stdout) {
        pending += decoder.decode(piece, { stream: true })
        const lines = pending.split("\n")
        pending = lines.pop()!
        for (const line of lines) {
          const at = line.indexOf("QM [")
          if (at < 0) continue
          counted.push(JSON.parse(line.slice(at + 3)))
          await appendFile(trace, line.slice(at + 3) + "\n")
        }
      }
    })()
    const origin = `http://127.0.0.1:${port}`
    const legs = new Set<{ computer: Socket; relay: Socket }>()
    const wire = { down: false, origin }
    if (steps.some((step) => step.name === "break")) {
      const wirePort = await localWorker.reservePort()
      const forward = createServer((computer) => {
        if (wire.down) {
          computer.destroy()
          return
        }
        const relay = connect(port, "127.0.0.1")
        const leg = { computer, relay }
        legs.add(leg)
        computer.pipe(relay)
        relay.pipe(computer)
        computer.on("error", () => undefined)
        relay.on("error", () => undefined)
        computer.on("close", () => legs.has(leg) && (legs.delete(leg), relay.destroy()))
        relay.on("close", () => computer.destroy())
      })
      await new Promise<void>((done) => forward.listen(wirePort, "127.0.0.1", () => done()))
      forward.unref()
      wire.origin = `http://127.0.0.1:${wirePort}`
    }
    for (let tries = 0; ; tries++) {
      if (await fetch(`${origin}/health`, { signal: AbortSignal.timeout(1000) }).then((response) => response.ok, () => false)) break
      if (worker.exitCode !== null || worker.signalCode !== null) throw new Error("The local Worker exited before it was ready; see worker.err")
      if (tries > 1800) throw new Error("the local worker did not become ready")
      await Bun.sleep(100)
    }
    log("relay up")

    const launch = (directory: string) => Bun.spawn([chrome, "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${directory}`, "--password-store=basic", "--no-first-run", "--disable-background-networking", "--disable-component-update", "--disable-sync", "--window-size=1363,936", "about:blank"], { cwd: root, env: { HOME: directory, PATH: env.PATH, TMPDIR: env.TMPDIR }, stdout: "ignore", stderr: "ignore" })
    const browser = launch(profile)
    children.push(browser)
    let listening = ""
    for (let tries = 0; tries < 300 && !listening.includes("\n"); tries++) {
      await Bun.sleep(100)
      listening = await readFile(join(profile, "DevToolsActivePort"), "utf8").catch(() => "")
    }
    const debug = listening.split("\n")[0]
    socket = await pageSocket(debug!)
    const waiting = new Map<number, (value: CDPReply) => void>()
    const browsed: [number, string][] = []
    socket.addEventListener("message", (event) => {
      const value = JSON.parse(String(event.data))
      if (value.method === "Network.requestWillBeSent" && !value.params.request.url.startsWith("data:")) browsed.push([Date.now(), "http"])
      if (value.method === "Network.webSocketFrameSent") browsed.push([Date.now(), "sent"])
      if (value.method === "Network.webSocketFrameReceived") browsed.push([Date.now(), "received"])
      waiting.get(value.id)?.(value)
      waiting.delete(value.id)
    })
    await new Promise((done) => socket!.addEventListener("open", done, { once: true }))
    let sent = 0
    const cdp = (method: string, params: object = {}) => {
      const id = ++sent
      const answer = new Promise<CDPReply>((done, fail) => {
        waiting.set(id, done)
        setTimeout(() => fail(new Error(`CDP ${method} did not answer`)), 30_000)
      })
      socket!.send(JSON.stringify({ id, method, params }))
      return answer
    }
    const evaluate = async (expression: string) => (await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result?.result?.value
    const until = async (expression: string, seconds: number, what: string) => {
      const deadline = Date.now() + seconds * 1000
      while (!(await evaluate(expression))) {
        if (Date.now() > deadline) throw new Error(`${what} did not arrive within ${seconds} seconds`)
        await Bun.sleep(200)
      }
    }
    await cdp("Page.enable")
    await cdp("Network.enable")
    await cdp("Page.addScriptToEvaluateOnNewDocument", { source: `
      window.__hidden = sessionStorage.getItem("quota-hidden") === "1"
      Object.defineProperty(document, "hidden", { get: () => window.__hidden, configurable: true })
      Object.defineProperty(document, "visibilityState", { get: () => window.__hidden ? "hidden" : "visible", configurable: true })
      window.__setHidden = (value) => { window.__hidden = value; sessionStorage.setItem("quota-hidden", value ? "1" : "0"); document.dispatchEvent(new Event("visibilitychange")) }
    ` })

    const invitation = async (label: string) => {
      const response = await fetch(`${origin}/api/admin/invites`, { method: "POST", headers: { origin, "content-type": "application/json", authorization: `Bearer ${admin}` }, body: JSON.stringify({ label }) })
      if (!response.ok) throw new Error(`Local invitation failed with ${response.status}`)
      const value = JSON.parse(await response.text())
      return text(value.invite?.url ?? value.url).split("#")[1]
    }
    const token = await invitation("made-up owner")
    await cdp("Page.navigate", { url: origin })
    await Bun.sleep(2000)
    const post = (path: string, body: object) => evaluate(`fetch(${JSON.stringify(path)}, {method: "POST", headers: {"content-type": "application/json"}, body: ${JSON.stringify(JSON.stringify(body))}}).then((r) => r.text())`)
    await post("/api/auth/invite", { token })
    const ticket = JSON.parse(text(await post("/api/devices/enrollments", {})))
    await api("remote.enroll", undefined, { relayOrigin: wire.origin, enrollmentID: ticket.enrollmentID, code: ticket.code, name: "Made-up laptop", replace: true })

    const sessions: string[] = []
    for (const title of ["quota first", "quota second"]) {
      const session = text((await api("session.create", undefined, { title })).id)
      sessions.push(session)
      await api("session.prompt", session, { text: "hello" })
    }
    await api("remote.set", undefined, { enabled: true })
    await Bun.sleep(3000)

    const show = async (session: string) => {
      await cdp("Page.navigate", { url: `${origin}/remote/session?session_id=${session}` })
      await until(`document.body.innerText.includes("quota ") && Boolean(document.querySelector("textarea"))`, 120, "the Session page")
    }
    const type = async (text: string) => {
      await evaluate(`document.querySelector("textarea").focus()`)
      await cdp("Input.insertText", { text })
      await Bun.sleep(100)
      for (const kind of ["keyDown", "keyUp"])
        await cdp("Input.dispatchKeyEvent", { type: kind, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, ...(kind === "keyDown" ? { text: "\r" } : {}) })
    }
    const pick = async (session: string) => {
      await evaluate(`(() => { history.pushState({}, "", "/remote/session?session_id=${session}"); dispatchEvent(new PopStateEvent("popstate")) })()`)
      await Bun.sleep(500)
      return evaluate(`location.search.includes(${JSON.stringify(session)}) && document.body.innerText.includes(${JSON.stringify(session === sessions[0] ? "quota first" : "quota second")})`)
    }

    const orderedTurn = async (turn: number, expected: number) => {
      const seen = await evaluate(`(() => {
        const found = ((document.querySelector("main") ?? document.body).innerText.match(/\\ba${turn}w\\d+\\b/g) ?? [])
        return { shown: found.length, expected: ${expected}, exact: found.length === ${expected} && found.every((word, index) => word === "a${turn}w" + index) }
      })()`)
      if (!seen || typeof seen !== "object" || !("exact" in seen)) return undefined
      return seen
    }
    let open = false
    const windows: object[] = []
    for (const step of steps) {
      const facts: Record<string, unknown> = {}
      if (step.name !== "nobrowser" && !open) {
        await show(sessions[0]!)
        open = true
      }
      if (step.name === "nobrowser" && open) {
        await cdp("Page.navigate", { url: "about:blank" })
        open = false
      }
      if (step.name === "background") await evaluate("window.__setHidden(true)")
      if (step.name === "streaming" || step.name === "streamingbackground") {
        if (step.name === "streamingbackground") await evaluate("window.__setHidden(true)")
        else await evaluate("window.__setHidden(false)")
      }
      await Bun.sleep(5000)
      let started = Date.now()
      const ends = started + step.seconds * 1000
      log(`${step.name} for ${step.seconds} s`)
      if (step.name.startsWith("streaming")) {
        const turn = step.name === "streaming" ? 111 : 222
        await api("session.prompt", sessions[0], { text: `STREAM=${step.seconds} active ${turn}` })
        await Bun.sleep(Math.max(0, ends - Date.now()))
        facts.lastDeltaShown = await evaluate(`document.body.innerText.includes("a${turn}w${(step.seconds - 8) * rate} ")`)
        const expected = step.seconds * rate
        facts.onBoundary = await orderedTurn(turn, expected)
        if (step.name === "streamingbackground") await evaluate("window.__setHidden(false)")
        const back = Date.now()
        let result = await orderedTurn(turn, expected)
        while (!result?.exact && Date.now() - back < 45_000) {
          await Bun.sleep(250)
          result = await orderedTurn(turn, expected)
        }
        facts.streamFinal = { ...result, secondsAfterWindow: (Date.now() - back) / 1000 }
      } else if (step.name === "active") {
        let sends = 0
        let switches = 0
        const replyMs: number[] = []
        const missed: number[] = []
        const deliveries = []
        while (Date.now() < ends - 5000) {
          await pick(sessions[0]!)
          await Bun.sleep(3000)
          await type(`STREAM=15 active ${++sends}`)
          const sent = Date.now()
          const pause = Math.min(40_000, Math.max(0, ends - sent))
          if (pause >= 25_000) await until(`document.body.innerText.includes("a${sends}w${15 * rate - 1}")`, 25, "reply").then(() => replyMs.push(Date.now() - sent), () => missed.push(sends))
          await Bun.sleep(Math.max(0, sent + pause - Date.now()))
          deliveries.push(await orderedTurn(sends, 15 * rate))
          if (await pick(sessions[1]!)) switches++
          await Bun.sleep(Math.min(17_000, Math.max(0, ends - Date.now())))
        }
        facts.deliveries = deliveries
        facts.sends = sends
        facts.switches = switches
        facts.replyMs = replyMs
        facts.missed = missed
        await pick(sessions[0]!)
        await Bun.sleep(3000)
        facts.sendsShown = await evaluate(`(document.body.innerText.match(/STREAM=15 active \\d+/g) ?? []).length`)
      } else if (step.name === "cut") {
        const id = text((await api("session.create", undefined, { title: "quota cut" })).id)
        await api("session.prompt", id, { text: "hello" })
        await Bun.sleep(5000)
        await show(id)
        const expected = step.seconds * rate
        const reply = async () => numbers(await evaluate(`((document.querySelector("main") ?? document.body).innerText.match(/\\ba999w\\d+\\b/g) ?? []).map((word) => Number(word.slice(5)))`))
        const began = Date.now()
        const at = async (second: number) => Bun.sleep(Math.max(0, began + second * 1000 - Date.now()))
        await api("session.prompt", id, { text: `STREAM=${step.seconds} active 999` })
        await at(8)
        await api("remote.set", undefined, { enabled: false })
        await at(11)
        await api("remote.set", undefined, { enabled: true })
        await at(18)
        await show(id).catch(() => undefined)
        await at(28)
        await evaluate("window.__setHidden(true)")
        await at(33)
        await evaluate("window.__setHidden(false)")
        await at(step.seconds - 3)
        await api("remote.set", undefined, { enabled: false })
        await at(step.seconds + 5)
        await api("remote.set", undefined, { enabled: true })
        const back = Date.now()
        const samples: object[] = []
        const judge = (words: number[]) => {
          const distinct = new Set(words)
          const missing = Array.from({ length: expected }, (_, index) => index).filter((index) => !distinct.has(index))
          return { shown: words.length, distinct: distinct.size, missing: missing.length, firstMissing: missing[0], lastMissing: missing.at(-1), repeated: words.length - distinct.size, ordered: words.every((word, index) => index === 0 || word > words[index - 1]!) }
        }
        for (const wait of [5, 15, 30, 60]) {
          await Bun.sleep(Math.max(0, back + wait * 1000 - Date.now()))
          samples.push({ secondsAfterReconnect: wait, ...judge(await reply()) })
        }
        facts.expected = expected
        facts.samples = samples
        await show(id).catch(() => undefined)
        await Bun.sleep(5000)
        facts.afterReload = judge(await reply())
      } else if (step.name === "midcut" || step.name === "drops") {
        const id = text((await api("session.create", undefined, { title: `quota ${step.name}` })).id)
        await api("session.prompt", id, { text: "hello" })
        await Bun.sleep(5000)
        await show(id)
        const wordsExpression = `((document.querySelector("main") ?? document.body).innerText.match(/\\ba999w\\d+\\b/g) ?? []).map((word) => Number(word.slice(5)))`
        const words = async () => numbers((await evaluate(wordsExpression)) ?? [])
        const judge = (seen: number[]) => {
          const distinct = new Set(seen)
          const highest = seen.reduce((top, word) => Math.max(top, word), -1)
          return { shown: seen.length, highest, holes: highest + 1 - distinct.size, repeated: seen.length - distinct.size, ordered: seen.every((word, index) => index === 0 || word > seen[index - 1]!) }
        }
        const wordsNow = async () => judge((await words()) ?? [])
        const began = Date.now()
        const at = async (second: number) => Bun.sleep(Math.max(0, began + second * 1000 - Date.now()))
        const since = (from: number) => (Date.now() - from) / 1000
        if (step.name === "midcut") {
          const complete = async (read: () => Promise<ReturnType<typeof judge>>, from: number, beyond: number) => {
            let seen = await read()
            while (since(from) < 20 && !(seen.highest > beyond && seen.holes === 0 && seen.repeated === 0 && seen.ordered)) {
              await Bun.sleep(250)
              seen = await read()
            }
            return { secondsToAll: seen.highest > beyond && seen.holes === 0 && seen.repeated === 0 && seen.ordered ? since(from) : null, ...seen }
          }
          await api("session.prompt", id, { text: "STREAM=60 active 999" })
          await Bun.sleep(10_000)
          const before = (await wordsNow()).highest
          let from = Date.now()
          await show(id)
          facts.afterReload = await complete(wordsNow, from, before)
          await Bun.sleep(3000)
          const second = await fetch(`http://127.0.0.1:${debug}/json/new?about:blank`, { method: "PUT" }).then((response) => response.json())
          if (!second || typeof second !== "object" || !("id" in second) || typeof second.id !== "string" || !("webSocketDebuggerUrl" in second) || typeof second.webSocketDebuggerUrl !== "string" || !second.webSocketDebuggerUrl.startsWith(`ws://127.0.0.1:${debug}/`)) throw new Error("Missing local second tab")
          const other = new WebSocket(second.webSocketDebuggerUrl)
          await new Promise((done) => other.addEventListener("open", done, { once: true }))
          const answers = new Map<number, (value: CDPReply) => void>()
          other.addEventListener("message", (event) => {
            const value = JSON.parse(String(event.data))
            answers.get(value.id)?.(value)
          })
          let asked = 0
          const ask = (method: string, params: object) => new Promise<CDPReply>((done) => {
            answers.set(++asked, done)
            other.send(JSON.stringify({ id: asked, method, params }))
          })
          const earlier = (await wordsNow()).highest
          from = Date.now()
          await ask("Page.navigate", { url: `${origin}/remote/session?session_id=${id}` })
          facts.secondWindow = await complete(async () => judge(numbers((await ask("Runtime.evaluate", { expression: wordsExpression, returnByValue: true })).result?.result?.value ?? [])), from, earlier)
          other.close()
          await fetch(`http://127.0.0.1:${debug}/json/close/${second.id}`)
          await cdp("Page.bringToFront")
          await Bun.sleep(3000)
          await api("remote.set", undefined, { enabled: false })
          await Bun.sleep(3000)
          const held = (await wordsNow()).highest
          await api("remote.set", undefined, { enabled: true })
          facts.afterComputerReturn = await complete(wordsNow, Date.now(), held)
          await Bun.sleep(45_000)
          facts.atEnd = await wordsNow()
        } else {
          started = began
          const expected = step.seconds * rate
          const count = 19
          const gap = (step.seconds - 60) / count
          const drops: { drop: number; atSecond: number; secondsFromDrop: number | null; secondsFromReturn: number | null; missingThen: number; closed: boolean; reopened: boolean; socketError: boolean; completeSeconds: number | null }[] = []
          await api("session.prompt", id, { text: `STREAM=${step.seconds} active 999` })
          for (let index = 0; index < count; index++) {
            await at(10 + index * gap)
            const atSecond = since(began)
            const dropped = Date.now()
            await api("remote.set", undefined, { enabled: false })
            await Bun.sleep(2000)
            const held = (await wordsNow()).highest
            await api("remote.set", undefined, { enabled: true })
            const back = Date.now()
            let seen = await wordsNow()
            while (seen.highest <= held && since(dropped) < 45) {
              await Bun.sleep(200)
              seen = await wordsNow()
            }
            const recovered = seen.highest > held
            const secondsFromDrop = recovered ? since(dropped) : null
            const secondsFromReturn = recovered ? since(back) : null
            const missingThen = seen.holes
            const contiguous = () => seen.highest > held && seen.holes === 0 && seen.repeated === 0 && seen.ordered
            const nextDrop = index + 1 === count ? step.seconds + 5 : 10 + (index + 1) * gap
            if (recovered) {
              while (!contiguous() && since(began) < nextDrop - 0.3 && since(dropped) < 45) {
                await Bun.sleep(200)
                seen = await wordsNow()
              }
            }
            const completeSeconds = contiguous() ? since(dropped) : null
            const transport = reconnect(counted, dropped, Math.min(Date.now(), started + step.seconds * 1000 - 1))
            drops.push({ drop: index + 1, atSecond, secondsFromDrop, secondsFromReturn, missingThen, ...transport, completeSeconds })
            log(JSON.stringify(drops.at(-1)))
          }
          await at(step.seconds + 5)
          const ending = Date.now()
          const exact = (seen: ReturnType<typeof judge>) => seen.shown === expected && seen.highest === expected - 1 && seen.holes === 0 && seen.repeated === 0 && seen.ordered
          let final = await wordsNow()
          while (!exact(final) && since(ending) < 90) {
            await Bun.sleep(1000)
            final = await wordsNow()
          }
          facts.expected = expected
          facts.drops = drops
          facts.final = final
          facts.over5s = drops.filter((entry) => entry.secondsFromDrop === null || entry.secondsFromDrop > 5).map((entry) => entry.drop)
          facts.completeOver5s = drops.filter((entry) => entry.completeSeconds === null || entry.completeSeconds > 5).map((entry) => entry.drop)
          facts.gate = drops.length === count && drops.every((entry) => entry.atSecond < step.seconds && entry.closed && entry.reopened && entry.secondsFromDrop !== null && entry.secondsFromDrop <= 45 && entry.completeSeconds !== null && entry.completeSeconds <= 45) && exact(final) ? "pass" : "fail"
        }
      } else if (step.name === "delay") {
        const appears = async (needle: string, from: number) => {
          while (!(await evaluate(`document.body.innerText.includes(${JSON.stringify(needle)})`))) {
            if (Date.now() - from > 30_000) return null
            await Bun.sleep(5)
          }
          return Date.now() - from
        }
        const fresh = async (count: number) => {
          const made: { id: string; marker: string }[] = []
          for (let index = 0; index < count; index++) {
            const marker = `opened-${made.length}-${randomBytes(3).toString("hex")}`
            const id = text((await api("session.create", undefined, { title: "quota delay" })).id)
            await api("session.prompt", id, { text: marker })
            made.push({ id, marker })
          }
          return made
        }
        const click = async (target: { id: string; marker: string }) => {
          const from = Date.now()
          await evaluate(`(() => { history.pushState({}, "", "/remote/session?session_id=${target.id}"); dispatchEvent(new PopStateEvent("popstate")) })()`)
          return appears(target.marker, from)
        }
        const quietTargets = await fresh(10)
        const busyTargets = await fresh(10)
        await Bun.sleep(5000)
        const firstWordMs: (number | null)[] = []
        for (let turn = 7001; turn <= 7010; turn++) {
          await click({ id: sessions[0]!, marker: "quota first" })
          await Bun.sleep(4000)
          await type(`STREAM=2 active ${turn}`)
          firstWordMs.push(await appears(`a${turn}w0 `, Date.now()))
          await Bun.sleep(3000)
        }
        const quietClickMs: (number | null)[] = []
        for (const target of quietTargets) {
          await Bun.sleep(2000)
          quietClickMs.push(await click(target))
        }
        await api("session.prompt", sessions[0], { text: "STREAM=45 active 7100" })
        await Bun.sleep(3000)
        const busyClickMs: (number | null)[] = []
        for (const target of busyTargets) {
          await Bun.sleep(1500)
          busyClickMs.push(await click(target))
        }
        facts.firstWord = latency(firstWordMs)
        facts.clickWhileQuiet = latency(quietClickMs)
        facts.clickWhileStreaming = latency(busyClickMs)
        facts.raw = { firstWordMs, quietClickMs, busyClickMs }
      } else if (step.name === "break") {
        const id = text((await api("session.create", undefined, { title: "quota break" })).id)
        await api("session.prompt", id, { text: "hello" })
        await Bun.sleep(5000)
        await show(id)
        const expected = step.seconds * rate
        const reply = async () => numbers(await evaluate(`((document.querySelector("main") ?? document.body).innerText.match(/\\ba999w\\d+\\b/g) ?? []).map((word) => Number(word.slice(5)))`))
        const judge = (words: number[]) => {
          const distinct = new Set(words)
          const highest = words.length ? Math.max(...words) : -1
          return { shown: words.length, highest, holes: highest + 1 - distinct.size, repeated: words.length - distinct.size, ordered: words.every((word, index) => index === 0 || word > words[index - 1]!) }
        }
        const began = Date.now()
        const at = async (second: number) => Bun.sleep(Math.max(0, began + second * 1000 - Date.now()))
        await api("session.prompt", id, { text: `STREAM=${step.seconds} active 999` })
        const caughtUp = async (name: string, seconds: number) => {
          const back = Date.now()
          const written = Math.min(expected, Math.floor(((back - began) / 1000 - 1) * rate))
          const limit = back + seconds * 1000
          let seen = judge(await reply())
          while (Date.now() < limit && !(seen.highest + 1 >= written && seen.holes === 0)) {
            await Bun.sleep(250)
            seen = judge(await reply())
          }
          const done = seen.highest + 1 >= written && seen.holes === 0
          return { break: name, written, caughtUpMs: done ? Date.now() - back : null, ...seen }
        }
        const breaks: object[] = []
        await at(10)
        for (const leg of legs) (leg.computer.pause(), leg.relay.pause())
        await at(18)
        for (const leg of legs) (leg.computer.resume(), leg.relay.resume())
        breaks.push(await caughtUp("computer network stalls 8 s", 20))
        await at(45)
        wire.down = true
        for (const leg of legs) {
          legs.delete(leg)
          leg.computer.unpipe(leg.relay)
          leg.relay.unpipe(leg.computer)
          leg.computer.destroy()
          leg.relay.resume()
        }
        await at(55)
        wire.down = false
        breaks.push(await caughtUp("computer connection lost 10 s, relay not told", 60))
        await at(step.seconds + 5)
        facts.expected = expected
        facts.breaks = breaks
        await show(id).catch(() => undefined)
        await Bun.sleep(5000)
        facts.afterReload = judge(await reply())
      } else if (step.name === "isolation") {
        const second = join(root, "other")
        const secondHome = join(second, "home")
        const secondWork = join(second, "work")
        const secondProfile = join(second, "chrome")
        for (const folder of [join(secondHome, "tmp"), secondWork, secondProfile]) await mkdir(folder, { recursive: true })
        const secondEnv = { ...env, HOME: secondHome, TMPDIR: join(secondHome, "tmp") }
        const secondPaths = JSON.parse(await run([join(bin, "ycoding-runtime"), "--paths"], { cwd: secondWork, env: secondEnv }))
        for (const key of ["state", "config", "data", "cache"])
          if (!resolve(secondPaths[key]).startsWith(resolve(secondHome) + "/")) throw new Error(`${key} left the second made-up home`)
        await mkdir(secondPaths.config, { recursive: true })
        await writeFile(join(secondPaths.config, "ycoding.json"), await readFile(join(config, "ycoding.json"), "utf8"))
        const secondPort = await localWorker.reservePort()
        await writeFile(join(secondPaths.config, secondPaths.serviceFilename), JSON.stringify({ hostname: "127.0.0.1", port: secondPort, password }))
        const serveSecond = (name: string) => {
          const child = Bun.spawn([join(bin, "ycoding-runtime"), "serve", "--hostname", "127.0.0.1", "--port", String(secondPort)], { cwd: secondWork, env: secondEnv, stdout: Bun.file(join(out, `${name}.log`)), stderr: Bun.file(join(out, `${name}.err`)) })
          children.push(child)
          return child
        }
        serveSecond("service-other")
        const secondURL = `http://127.0.0.1:${secondPort}`
        for (let tries = 0; !(await fetch(`${secondURL}/health`, { headers: { authorization: auth }, signal: AbortSignal.timeout(2000) }).then((response) => response.ok, () => false)); tries++) {
          if (tries > 480) throw new Error("the second service did not become healthy")
          await Bun.sleep(250)
        }
        const other = async (operation: string, session?: string, body?: object) => {
          const args = [join(bin, "ycoding"), "api", operation, "--server", secondURL]
          args.push(...(session ? ["--param", `sessionID=${session}`] : ["-H", `x-ycoding-directory:${encodeURIComponent(secondWork)}`]))
          if (body) args.push("-d", JSON.stringify(body))
          return JSON.parse((await run(args, { cwd: secondWork, env: secondEnv })) || "{}").data
        }
        children.push(launch(secondProfile))
        let port = ""
        for (let tries = 0; tries < 300 && !port.includes("\n"); tries++) {
          await Bun.sleep(100)
          port = await readFile(join(secondProfile, "DevToolsActivePort"), "utf8").catch(() => "")
        }
        const otherSocket = await pageSocket(port.split("\n")[0]!)
        const pendingAnswers = new Map<number, (value: CDPReply) => void>()
        const heard: string[] = []
        otherSocket.addEventListener("message", (event) => {
          const value = JSON.parse(String(event.data))
          if (value.method === "Network.webSocketFrameReceived") heard.push(Buffer.from(value.params.response.payloadData, value.params.response.opcode === 2 ? "base64" : "utf8").toString("latin1"))
          pendingAnswers.get(value.id)?.(value)
          pendingAnswers.delete(value.id)
        })
        await new Promise((done) => otherSocket.addEventListener("open", done, { once: true }))
        let asked = 0
        const otherCDP = (method: string, params: object = {}) => {
          const request = ++asked
          const answer = new Promise<CDPReply>((done) => pendingAnswers.set(request, done))
          otherSocket.send(JSON.stringify({ id: request, method, params }))
          return answer
        }
        const otherEvaluate = async (expression: string) => (await otherCDP("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result?.result?.value
        await otherCDP("Page.enable")
        await otherCDP("Network.enable")
        const invite = await invitation("second made-up owner")
        await otherCDP("Page.navigate", { url: origin })
        await Bun.sleep(2000)
        const otherPost = (path: string, body: object) => otherEvaluate(`fetch(${JSON.stringify(path)}, {method: "POST", headers: {"content-type": "application/json"}, body: ${JSON.stringify(JSON.stringify(body))}}).then((r) => r.text())`)
        await otherPost("/api/auth/invite", { token: invite })
        const enrolment = JSON.parse(text(await otherPost("/api/devices/enrollments", {})))
        await other("remote.enroll", undefined, { relayOrigin: origin, enrollmentID: enrolment.enrollmentID, code: enrolment.code, name: "Second computer", replace: true })
        const own = text((await other("session.create", undefined, { title: "beta own session" })).id)
        await other("session.prompt", own, { text: "hello from beta" })
        await other("remote.set", undefined, { enabled: true })
        await Bun.sleep(3000)
        const markers = /alpha-only-7f3a|quota first|quota second|quota cut|Made-up laptop/
        const seen: string[] = []
        const look = async () => seen.push(String(await otherEvaluate("document.body.innerText")))
        await otherCDP("Page.navigate", { url: `${origin}/remote/session?session_id=${own}` })
        await Bun.sleep(5000)
        await look()
        const from = Date.now()
        await show(sessions[0]!)
        await api("session.prompt", sessions[0], { text: `STREAM=20 alpha-only-7f3a` })
        await Bun.sleep(8000)
        await look()
        await api("remote.set", undefined, { enabled: false })
        await other("session.prompt", own, { text: "beta during the drop" })
        await Bun.sleep(3000)
        await api("remote.set", undefined, { enabled: true })
        await Bun.sleep(12000)
        await look()
        await otherCDP("Page.navigate", { url: `${origin}/remote/session?session_id=${sessions[0]}` })
        await Bun.sleep(8000)
        await look()
        const devices = String(await otherEvaluate(`fetch("/api/devices").then((r) => r.text())`))
        const marks = counted.filter((row) => row[1] === "marked" && row[0] >= from)
        const sentTo = counted.filter((row) => row[1] === "sentTo" && row[0] >= from)
        const owner = String(counted.find((row) => row[1] === "beta" && row[2] !== "unknown")?.[2])
        const toSecond = (role: string) => ({ frames: sentTo.filter((row) => row[2] === owner && row[3] === role).length, ofTheFirstAccount: marks.filter((row) => row[2] === owner && row[3] === role).length })
        facts.otherPageReceivedFrames = heard.length
        facts.otherPageFramesWithFirstAccount = heard.filter((frame) => markers.test(frame)).length
        facts.otherPageTextWithFirstAccount = seen.filter((text) => markers.test(text)).length
        facts.otherPageSawItsOwn = seen.some((text) => text.includes("beta own session"))
        facts.otherDeviceListHasFirst = markers.test(devices)
        facts.otherComputerSessions = (await other("session.list"))?.filter((entry: { title?: string }) => markers.test(entry.title ?? "")).length ?? 0
        facts.secondAccountIdentified = owner !== "undefined"
        facts.relayToSecondComputer = toSecond("agent")
        facts.relayToSecondPage = toSecond("client")
        facts.relayMarkedFramesToOthers = marks.filter((row) => row[2] !== owner).length
        facts.relayMarkedFramesUnattributed = marks.filter((row) => row[2] === "unknown").length
        otherSocket.close()
      } else await Bun.sleep(step.seconds * 1000)
      const observedUntil = Date.now()
      const ended = ["nobrowser", "idle", "background", "active", "streaming", "streamingbackground", "drops"].includes(step.name) ? started + step.seconds * 1000 : observedUntil
      if (ended > observedUntil) await Bun.sleep(ended - observedUntil)
      await Bun.sleep(500)
      const inside = counted.filter((row) => row[0] >= started && row[0] < ended)
      const messages = inside.filter((row) => row[1] === "message")
      const by = (role: string) => messages.filter((row) => row[2] === role)
      const summary = {
        step: step.name,
        seconds: (ended - started) / 1000,
        started,
        ended,
        agentMessages: by("agent").length,
        clientMessages: by("client").length,
        fetches: inside.filter((row) => row[1] === "fetch").length,
        alarms: inside.filter((row) => row[1] === "alarm").length,
        closes: inside.filter((row) => row[1] === "close").length,
        billed: messages.length / 20 + inside.filter((row) => row[1] === "fetch" || row[1] === "alarm").length,
        worker: inside.filter((row) => row[1] === "worker").length,
        relaySent: inside.filter((row) => row[1] === "out").length,
        toPage: inside.filter((row) => row[1] === "out" && row[3] === "client").length,
        toComputer: inside.filter((row) => row[1] === "out" && row[3] === "agent").length,
        d1Results: inside.filter((row) => row[1] === "d1rows").length,
        rowsRead: inside.reduce((sum, row) => sum + (row[1] === "rows" ? Number(row[2]) : 0), 0),
        rowsWritten: inside.reduce((sum, row) => sum + (row[1] === "rows" ? Number(row[3]) : 0), 0),
        d1: inside.filter((row) => row[1] === "d1").length,
        d1RowsRead: inside.some((row) => row[1] === "d1rows" && row[2] === null) ? null : inside.reduce((sum, row) => sum + (row[1] === "d1rows" ? Number(row[2]) : 0), 0),
        d1RowsWritten: inside.some((row) => row[1] === "d1rows" && row[3] === null) ? null : inside.reduce((sum, row) => sum + (row[1] === "d1rows" ? Number(row[3]) : 0), 0),
        pageHttp: browsed.filter((row) => row[0] >= started && row[0] < ended && row[1] === "http").length,
        pageSent: browsed.filter((row) => row[0] >= started && row[0] < ended && row[1] === "sent").length,
        pageReceived: browsed.filter((row) => row[0] >= started && row[0] < ended && row[1] === "received").length,
        ...facts,
      }
      windows.push(summary)
      log(JSON.stringify(summary))
      await writeFile(join(out, "windows.json"), JSON.stringify(windows, null, 2))
      if (step.name === "background") await evaluate("window.__setHidden(false)")
    }
  } finally {
    socket?.close()
    for (const child of children) child.kill()
    await Promise.all(children.map(async (child) => {
      const timer = setTimeout(() => child.kill(9), 10_000)
      await child.exited
      clearTimeout(timer)
    }))
    await provider.stop(true)
  }
}

if (import.meta.main) {
  await measure(process.argv.slice(2))
  process.exit(0)
}
