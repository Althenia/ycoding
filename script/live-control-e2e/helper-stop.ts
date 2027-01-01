import { requireIsolatedMac } from "./isolation"
import { dlopen, FFIType } from "bun:ffi"
import { spawn } from "node:child_process"
import { rmSync } from "node:fs"
import net from "node:net"
import { summarize, window } from "./resources"

type Reply = {
  id?: number
  state: string
  code?: string
  version?: number
  lease?: string
  capabilities?: { permissions?: Record<string, string> }
  targets?: { target: { bundleID: string }, label: string }[]
  stoppedAt?: number
  blockedAt?: number
}

const CLOCK_UPTIME_RAW = 8
const system = dlopen("/usr/lib/libSystem.B.dylib", { clock_gettime_nsec_np: { args: [FFIType.u32], returns: FFIType.u64 } })

function uptimeNanos() {
  return Number(system.symbols.clock_gettime_nsec_np(CLOCK_UPTIME_RAW))
}

function isReply(value: unknown): value is Reply {
  return typeof value === "object" && value !== null && "state" in value && typeof value.state === "string"
}

async function open(helper: string[]) {
  const path = `/tmp/ycle-${process.pid}-${crypto.randomUUID().slice(0, 8)}.sock`
  const server = net.createServer()
  const accepted = new Promise<net.Socket>((resolve) => server.once("connection", resolve))
  await new Promise<void>((resolve) => server.listen(path, resolve))
  const child = spawn(helper[0], [...helper.slice(1), "--interaction", path, String(process.pid)], { stdio: "ignore" })
  const socket = await accepted
  const waiting = new Map<number, (reply: Reply) => void>()
  const unsolicited: ((reply: Reply) => void)[] = []
  let buffer = ""
  socket.on("data", (chunk) => {
    buffer += chunk.toString()
    const lines = buffer.split("\n")
    buffer = lines.pop() ?? ""
    lines.map((line): unknown => JSON.parse(line)).filter(isReply).forEach((reply) => {
      if (reply.id === undefined) return unsolicited.splice(0).forEach((listener) => listener(reply))
      waiting.get(reply.id)?.(reply)
      waiting.delete(reply.id)
    })
  })
  const generation = crypto.randomUUID()
  const state = { id: 0 }
  const send = (frame: object) => {
    state.id += 1
    socket.write(`${JSON.stringify({ id: state.id, generation, ...frame })}\n`)
    return state.id
  }
  return {
    child,
    request: (frame: object) => new Promise<{ reply: Reply, milliseconds: number }>((resolve) => {
      const sent = performance.now()
      waiting.set(send(frame), (reply) => resolve({ reply, milliseconds: performance.now() - sent }))
    }),
    notify: (frame: object) => new Promise<Reply>((resolve) => {
      unsolicited.push(resolve)
      send(frame)
    }),
    close: () => {
      child.kill()
      server.close()
      rmSync(path, { force: true })
    },
  }
}

export async function probeStop(helper: string[], rounds: number, idleSeconds = 0) {
  const connection = await open(helper)
  const hello = await connection.request({ operation: "hello", ownerPID: process.pid, version: 3 })
  const idle = idleSeconds > 0 && connection.child.pid ? await window(connection.child.pid, idleSeconds) : null
  const replies = []
  for (const _ of Array.from({ length: rounds })) {
    replies.push(await connection.request({ operation: "detach", lease: crypto.randomUUID() }))
    await Bun.sleep(20)
  }
  connection.close()
  return {
    hello: { state: hello.reply.state, milliseconds: Math.round(hello.milliseconds * 1000) / 1000 },
    stop: summarize(replies.map((reply) => Math.round(reply.milliseconds * 1000) / 1000)),
    refused: replies.filter((reply) => reply.reply.state !== "ok").length,
    idle,
  }
}

export async function probeBlock(helper: string[], bundleID: string, timeoutSeconds = 30) {
  const connection = await open(helper)
  const hello = (await connection.request({ operation: "hello", ownerPID: process.pid, version: 3, maxVersion: 4 })).reply
  const inventory = (await connection.request({ operation: "inventory" })).reply
  const target = inventory.targets?.find((entry) => entry.target.bundleID === bundleID)?.target
  const attach = target ? await Promise.race([
    connection.request({ operation: "attach", target, control: "attended" }).then((result) => result.reply),
    Bun.sleep(timeoutSeconds * 1000).then((): Reply => ({ state: "timeout" })),
  ]) : { state: "no target", code: undefined }
  const blocked = attach.lease ? await connection.notify({ operation: "block", lease: attach.lease, stoppedAt: uptimeNanos() }) : null
  connection.close()
  return {
    version: hello.version,
    accessibility: hello.capabilities?.permissions?.accessibility,
    attached: attach.state === "ok",
    attach: { state: attach.state, code: attach.code },
    blockMilliseconds: blocked?.blockedAt && blocked.stoppedAt ? (blocked.blockedAt - blocked.stoppedAt) / 1e6 : null,
  }
}

if (import.meta.main) {
  requireIsolatedMac()
  const [mode, executable, argument, extra] = process.argv.slice(2)
  if (!executable) throw new Error("Usage: helper-stop.ts detach <helper> [rounds] [idle seconds] | block <helper> <bundle ID> [rounds]")
  if (mode === "block") {
    const rounds = Number(extra ?? 1)
    const results = []
    for (const _ of Array.from({ length: rounds })) results.push(await probeBlock([executable], argument ?? ""))
    const measured = results.flatMap((result) => result.blockMilliseconds === null ? [] : [result.blockMilliseconds])
    console.log(JSON.stringify({ first: results[0], rounds, blocked: measured.length, block: measured.length ? summarize(measured) : null }))
  }
  if (mode === "detach") console.log(JSON.stringify(await probeStop([executable], Number(argument ?? 200), Number(extra ?? 0))))
}
