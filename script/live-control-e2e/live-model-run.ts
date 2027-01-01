import { requireIsolatedMac } from "./isolation"
import { mkdirSync, writeFileSync } from "node:fs"
import path from "node:path"
import { parseArgs } from "node:util"
import { grant, launchApp, ledgerLines, modelsUsed, record, run, say } from "./e2e"
import { cliApi, readStatus } from "./live-control"
import { serve } from "./local-models"
import { transcribe } from "./verify-routes"

const spoken = "Change the parallel jobs to seven."
const target = 7
const settled = ["verified", "unverified", "uncertain"]

export function modelRef(selector: string, profile: string | undefined) {
  const match = /^([^/\s]+)\/([^:\s]+)(?::(\S+))?$/.exec(selector)
  if (!match) throw new Error("--model must be provider/model[:variant]")
  return { providerID: match[1], id: match[2], ...(match[3] ? { variant: match[3] } : {}), ...(profile ? { profile } : {}) }
}

function events(log: string) {
  return log.split("\n").filter((line) => line.startsWith("data: {")).map((line): unknown => JSON.parse(line.slice(6)))
    .flatMap((event) => typeof event === "object" && event !== null && "type" in event ? [String(event.type)] : [])
}

export function providerRequests(log: string, messages: string) {
  return { steps: events(log).filter((type) => type === "session.step.started").length, models: modelsUsed(messages) }
}

export function toolTrace(log: string) {
  const events = log.split("\n").filter((line) => line.startsWith("data: {")).map((line) => JSON.parse(line.slice(6)))
  const called = new Map<string, string>(events.filter((event) => event.type === "session.tool.called").map((event) => {
    const input = event.data.input ?? {}
    const action = input.action ? ` ${input.action.type}${input.action.positionPercent === undefined ? "" : ` ${input.action.positionPercent}%`}` : ""
    return [event.data.callID, `${input.operation}${action}`]
  }))
  return events.filter((event) => event.type === "session.tool.success" || event.type === "session.tool.failed").map((event) => {
    const answer = event.type === "session.tool.failed"
      ? `error ${event.data.message ?? event.data.error?.message ?? event.data.type}`
      : event.data.structured?.result
        ? [event.data.structured.result.outcome, event.data.structured.result.reason].filter(Boolean).join(" ")
        : [event.data.structured?.type, event.data.structured?.status?.state, event.data.structured?.observation?.postcondition].filter(Boolean).join(" ")
    return `${called.get(event.data.callID)} -> ${answer}`
  })
}

export function verdict(expected: number, ledger: string[], outcome: string | undefined) {
  const jobs = ledger.filter((line) => line.startsWith("jobs "))
  const reached = jobs.includes(`jobs ${expected}`)
  const problems = [
    ...(reached ? [] : [`slider never reached ${expected} (last: ${jobs.at(-1) ?? "none"})`]),
    ...(outcome === "verified" ? [] : [`outcome ${outcome ?? "none"}, expected verified`]),
  ]
  return { pass: problems.length === 0, problems }
}

function executionsEnded(log: string) {
  return events(log).filter((type) => /^session\.execution\.(succeeded|failed|cancelled|interrupted)$/.test(type)).length
}

async function main() {
  const options = parseArgs({ options: {
    server: { type: "string" }, cli: { type: "string", default: "ycoding" }, model: { type: "string" }, profile: { type: "string" },
    models: { type: "string", default: process.env.YCODING_LIVE_MODELS }, out: { type: "string" }, control: { type: "string", default: "attended" }, timeout: { type: "string", default: "300" },
  } }).values
  if (!options.out || !options.models) {
    throw new Error("Usage: live-model-run.ts --out <dir> --models <sherpa asset dir> [--server <url>] [--cli <ycoding>] [--model provider/model[:variant]] [--profile <name>] [--control attended|background] [--timeout <s>]")
  }
  const out = path.resolve(options.out)
  const work = path.join(out, "work")
  mkdirSync(work, { recursive: true })
  process.chdir(work)
  const write = (value: unknown) => writeFileSync(path.join(out, "evidence.json"), JSON.stringify(value, null, 2))
  const server = options.server ?? ""
  const cli = options.cli
  const api = cliApi(cli, server, Object.fromEntries(Object.entries(process.env).flatMap(([key, value]) => value === undefined ? [] : [[key, value]])))
  const call = (args: string[]) => run([cli, "api", ...(server ? ["--server", server] : []), ...args])

  const built = run(["/bin/sh", path.join(import.meta.dir, "../live-control-testapp/build.sh"), path.join(out, "apps")])
  const recorder = path.join(out, "record-window")
  const compiled = run(["/usr/bin/xcrun", "swiftc", "-O", "-parse-as-library", path.join(import.meta.dir, "record-window.swift"), "-o", recorder])
  if (built.exit !== 0 || compiled.exit !== 0) throw new Error(`setup failed: ${built.err}${compiled.err}`)
  const app = await launchApp(out, path.join(out, "apps"), "BuildSettings", options.control === "attended")
  await Bun.sleep(4_000)
  const asr = await serve("asr", options.models, path.join(out, "asr.log"))
  const cleanup = () => [asr, app.pid].filter(Boolean).forEach((pid) => process.kill(pid))

  const instruction = path.join(out, "instruction.wav")
  say(spoken, instruction)
  const heard = await transcribe(options.models, instruction)
  const model = options.model ? modelRef(options.model, options.profile) : undefined
  const creation = call(["-d", JSON.stringify({ title: "Live control test (synthetic)", location: { directory: work }, ...(model ? { model } : {}) }), "session.create"])
  const created: unknown = JSON.parse(creation.out || "null")
  const sessionID = typeof created === "object" && created !== null && "data" in created && typeof created.data === "object" && created.data !== null
    && "id" in created.data ? String(created.data.id) : ""
  if (!sessionID) {
    cleanup()
    throw new Error(`session.create returned no Session: ${creation.out}${creation.err}`)
  }
  const autonomy = await api("session.autonomy.set", sessionID, { permissions: "auto", guardrails: "auto" })
  console.log(`Session ${sessionID}: if a YCoding Window Control panel appears, choose the BuildSettings window.`)
  const granted = await grant(api, sessionID, { platform: "macos", control: options.control })
  const generation = granted.status.generation ?? ""
  const recording = record(recorder, app.pid, path.join(out, "speech-action-speech.mov"), Number(options.timeout) + 30)
  const log = () => call(["--param", `sessionID=${sessionID}`, "--param", "follow=false", "session.log"]).out
  const baseline = executionsEnded(log())
  const started = performance.now()
  const steer = await api("session.interaction.control", sessionID, { generation, action: "steer", text: heard.text.toLowerCase(), source: "spoken" })
  const wait = async (): Promise<{ state: string, outcome?: string, step?: string }> => {
    const status = await readStatus(api, sessionID)
    const done = settled.includes(status.task?.outcome ?? "") || status.state !== "active" || executionsEnded(log()) > baseline
    if (done || performance.now() - started > Number(options.timeout) * 1000) return { state: status.state, outcome: status.task?.outcome, step: status.task?.step }
    await Bun.sleep(1000)
    return wait()
  }
  const result = granted.status.state === "active" && steer.ok ? await wait() : { state: granted.status.state }
  const milliseconds = Math.round(performance.now() - started)
  const summary = `Parallel jobs ${ledgerLines(app.ledger).filter((line) => line.startsWith("jobs ")).at(-1)?.slice(5) ?? "unchanged"}, outcome ${result.outcome ?? "none"}.`
  const reply = path.join(out, "reply.wav")
  say(summary, reply)
  const replyHeard = await transcribe(options.models, reply)
  const stop = await api("session.interaction.stop", sessionID, { generation })
  const messages = call(["--param", `sessionID=${sessionID}`, "session.messages"]).out
  const finalLog = log()
  const requests = providerRequests(finalLog, messages)
  const ledger = ledgerLines(app.ledger)
  const archived = call(["--param", `sessionID=${sessionID}`, "session.archive"])
  write({
    sessionID, control: options.control, requestedModel: model ?? "Session default", modelsThatRan: requests.models, requestCount: requests.steps,
    speechIn: { phrase: spoken, transcript: heard }, autonomy: autonomy.ok ? "permissions auto, guardrails auto (this Session only)" : autonomy.value,
    grant: granted, steer: { ok: steer.ok, value: steer.value }, result, milliseconds, ledger,
    speechOut: { text: summary, file: reply, transcript: replyHeard }, stop: stop.value, recording: await recording.stop(),
    toolTrace: toolTrace(finalLog),
    archived: archived.exit === 0, ...verdict(target, ledger, result.outcome),
  })
  cleanup()
  console.log(path.join(out, "evidence.json"))
  process.exit(verdict(target, ledger, result.outcome).pass ? 0 : 1)
}

if (import.meta.main) {
  requireIsolatedMac()
  await main()
}
