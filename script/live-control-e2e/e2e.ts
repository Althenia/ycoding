import { requireIsolatedMac } from "./isolation"
import { cpSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"
import path from "node:path"
import { featureOff } from "./feature-off"
import { cliApi, cycles, readStatus, retained, sustained, until, type Api, type Status } from "./live-control"
import { delayedCorrection, facts, offlinePlanner } from "./races"
import { snapshot, summarize, window } from "./resources"
import { transcribe } from "./verify-routes"

const here = import.meta.dir
const proxy = "http://127.0.0.1:18180"
const attended = { platform: "macos", control: "attended" }
const canned = "Noted."

type Inputs = { runtime: string, cli: string, helper: string, apps: string, models: string, recorder: string, cycles: number, sustainedSeconds: number, modelSeconds: number }

function inputs(): Inputs {
  const read = (name: string) => {
    const value = process.env[name]
    if (!value) throw new Error(`${name} is required`)
    return value
  }
  return {
    runtime: read("YCODING_LIVE_RUNTIME"), cli: read("YCODING_LIVE_CLI"), helper: read("YCODING_LIVE_HELPER"),
    apps: read("YCODING_LIVE_TESTAPPS"), models: read("YCODING_LIVE_MODELS"), recorder: read("YCODING_LIVE_RECORDER"),
    cycles: Number(process.env.YCODING_LIVE_CYCLES ?? 100), sustainedSeconds: Number(process.env.YCODING_LIVE_SUSTAINED ?? 120),
    modelSeconds: Number(process.env.YCODING_LIVE_MODEL_SECONDS ?? 420),
  }
}

export function run(argv: string[], env?: Record<string, string>) {
  const result = Bun.spawnSync(argv, { env: env ?? process.env, stderr: "pipe" })
  return { exit: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() }
}

export function detached(argv: string[], log: string, env: Record<string, string> = {}) {
  const child = Bun.spawn(["/usr/bin/python3", "-c", "import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])", ...argv],
    { env: { ...process.env, ...env }, stdin: "ignore", stdout: Bun.file(log), stderr: Bun.file(log) })
  return child.pid
}

function listener(port: number) {
  const owner = run(["/usr/sbin/lsof", "-nP", `-iTCP:${port}`, "-sTCP:LISTEN", "-F", "p"]).out
  return Number(/^p(\d+)$/m.exec(owner)?.[1] ?? 0)
}

function named(name: string) {
  return run(["/usr/bin/pgrep", "-x", name]).out.trim().split("\n").filter(Boolean).map(Number)
}

function stage(root: string, input: Inputs) {
  const directory = path.join(root, "stage")
  mkdirSync(directory, { recursive: true })
  cpSync(input.cli, path.join(directory, "ycoding"))
  run(["/usr/bin/ditto", input.helper, path.join(directory, "YCoding Interaction.app")])
  writeFileSync(path.join(directory, "YCoding Interaction.test-target"), "local.synthetic.BuildSettings\n")
  return path.join(directory, "ycoding")
}

export async function launchApp(root: string, apps: string, name: string, frontmost = false) {
  const ledger = path.join(root, `${name}.events`)
  writeFileSync(ledger, "")
  if (frontmost) run(["/usr/bin/open", "-n", "-a", path.join(apps, `${name}.app`), "--env", `LIVE_CONTROL_EVENTS=${ledger}`])
  if (!frontmost) detached([path.join(apps, `${name}.app/Contents/MacOS/${name}`)], path.join(root, `${name}.log`), { LIVE_CONTROL_EVENTS: ledger })
  const ready = async (deadline: number): Promise<number> => {
    const pid = Number(/^ready (\d+)/m.exec(readFileSync(ledger, "utf8"))?.[1] ?? 0)
    if (pid || Date.now() > deadline) return pid
    await Bun.sleep(100)
    return ready(deadline)
  }
  const pid = await ready(Date.now() + 15_000)
  if (!pid) throw new Error(`${name} never reported ready`)
  return { name, pid, ledger, bundle: `local.synthetic.${name}` }
}

export function frontmost() {
  const asn = run(["/usr/bin/lsappinfo", "front"]).out.trim()
  return /"([^"]+)"/.exec(run(["/usr/bin/lsappinfo", "info", "-only", "bundleid", asn]).out)?.[1] ?? asn
}

export function executionsEnded(log: string) {
  return log.split("\n").filter((line) => /"type":"session\.execution\.(succeeded|failed|cancelled|interrupted)"/.test(line)).length
}

export function ledgerLines(file: string) {
  return readFileSync(file, "utf8").trim().split("\n").filter(Boolean)
}

export function record(recorder: string, pid: number, file: string, seconds: number) {
  const child = Bun.spawn([recorder, String(pid), String(seconds), file], { stdout: "pipe", stderr: "pipe" })
  return {
    stop: async () => {
      child.kill("SIGTERM")
      await child.exited
      return { file, exit: child.exitCode, log: (await new Response(child.stdout).text()) + (await new Response(child.stderr).text()) }
    },
  }
}

export function say(text: string, file: string) {
  return run(["/usr/bin/say", "-o", file, "--file-format=WAVE", "--data-format=LEI16@16000", text]).exit
}

async function proxyMode(mode: object) {
  await fetch(`${proxy}/__proxy/mode`, { method: "POST", body: JSON.stringify(mode) })
}

async function proxyStats() {
  return await (await fetch(`${proxy}/__proxy/stats`)).json()
}

export async function grant(api: Api, sessionID: string, selection: object = attended) {
  const requested = performance.now()
  await api("session.interaction.request", sessionID, selection)
  const status = await until(() => readStatus(api, sessionID), (current) => !["pending", "invalid"].includes(current.state), 20_000)
  return { status, milliseconds: Math.round(performance.now() - requested) }
}

export async function timeline(api: Api, sessionID: string, done: (status: Status) => boolean, seconds: number) {
  const started = performance.now()
  const seen: { at: number, state: string, intent?: number, step?: string, outcome?: string }[] = []
  const poll = async (): Promise<Status> => {
    const status = await readStatus(api, sessionID)
    const at = Math.round(performance.now() - started)
    const last = seen.at(-1)
    const entry = { at, state: status.state, intent: status.task?.intent, step: status.task?.step, outcome: status.task?.outcome }
    if (!last || last.state !== entry.state || last.step !== entry.step || last.outcome !== entry.outcome || last.intent !== entry.intent) seen.push(entry)
    if (done(status) || at > seconds * 1000) return status
    await Bun.sleep(250)
    return poll()
  }
  return { final: await poll(), seen }
}

export function modelsUsed(messages: string) {
  const parsed: unknown = messages.trim() ? JSON.parse(messages) : null
  const data = typeof parsed === "object" && parsed !== null && "data" in parsed ? parsed.data : null
  const items: unknown[] = Array.isArray(data) ? data : typeof data === "object" && data !== null && "items" in data && Array.isArray(data.items) ? data.items : []
  return items.flatMap((item) => typeof item === "object" && item !== null && "type" in item && item.type === "assistant"
    && "model" in item && typeof item.model === "object" && item.model !== null && "id" in item.model && "providerID" in item.model
    ? [`${String(item.model.providerID)}/${String(item.model.id)}`] : [])
    .reduce<Record<string, number>>((counts, model) => ({ ...counts, [model]: (counts[model] ?? 0) + 1 }), {})
}

function sample(processes: number[]) {
  return processes.map(snapshot).filter((item) => item !== null)
}

async function main() {
  const root = process.argv[2]
  if (!root) throw new Error("Usage: e2e.ts <run directory>")
  const input = inputs()
  const evidence = path.join(root, "evidence")
  const home = path.join(root, "home")
  mkdirSync(evidence, { recursive: true })
  const write = (name: string, value: unknown) => writeFileSync(path.join(evidence, `${name}.json`), JSON.stringify(value, null, 2))
  const frontend = stage(root, input)
  run([path.join(here, "stop-stack.sh")])
  const notes = await launchApp(root, input.apps, "ReleaseNotes")
  const started = run([path.join(here, "start-stack.sh"), input.runtime, home, input.models, "asr"], { ...process.env, STACK_FRONTEND: frontend })
  if (started.exit !== 0) throw new Error(`stack failed: ${started.err}`)
  const runtimePid = listener(18190)
  const env = { PATH: "/usr/bin:/bin", HOME: home, XDG_CONFIG_HOME: `${home}/.config`, XDG_STATE_HOME: `${home}/.state`,
    XDG_DATA_HOME: `${home}/.data`, XDG_CACHE_HOME: `${home}/.cache`, YCODING_CONFIG_DIR: `${home}/config`,
    YCODING_PASSWORD: readFileSync(path.join(home, "password"), "utf8").trim(), YCODING_DISABLE_AUTOUPDATE: "1" }
  const api = cliApi(frontend, "http://127.0.0.1:18190", env)
  const created: unknown = JSON.parse(run([frontend, "api", "--server", "http://127.0.0.1:18190", "-d",
    JSON.stringify({ model: { providerID: "local", id: "canned-planner" } }), "session.create"], env).out)
  const sessionID = typeof created === "object" && created !== null && "data" in created && typeof created.data === "object" && created.data !== null
    && "id" in created.data ? String(created.data.id) : ""
  const autonomy = await api("session.autonomy.set", sessionID, { permissions: "auto", guardrails: "auto" })
  const assistantSteps = (id: string) => modelsUsed(run([frontend, "api", "--server", "http://127.0.0.1:18190", "--param", `sessionID=${id}`, "session.messages"], env).out)
  const log = async (id: string) => run([frontend, "api", "--server", "http://127.0.0.1:18190", "--param", `sessionID=${id}`, "--param", "follow=false", "session.log"], env).out
  await proxyMode({ kind: "reply", text: canned })
  const helpers = () => named("ycoding-interaction")
  write("setup", { sessionID, runtimePid, apps: [notes], autonomy: autonomy.ok ? "auto" : autonomy.value })

  write("feature-off-before", await featureOff(runtimePid, proxy, 30))
  write("capabilities", (await api("session.interaction.capabilities", sessionID)).value)
  const idle = await window(runtimePid, 10)

  const speechIn = path.join(root, "speech-in.wav")
  say("Change the parallel jobs to seven.", speechIn)
  const heard = await transcribe(input.models, speechIn)
  const script = { kind: "script", label: "Parallel jobs", value: "7", percent: 40 }
  const modeRun = async (control: string, name: string) => {
    const app = await launchApp(root, input.apps, "BuildSettings", control === "attended")
    await Bun.sleep(4_000)
    await proxyMode(script)
    const before = await proxyStats()
    const frontBefore = frontmost()
    const granted = await grant(api, sessionID, { platform: "macos", control })
    const recording = record(input.recorder, app.pid, path.join(evidence, `${name}.mov`), input.modelSeconds + 30)
    const baseline = executionsEnded(await log(sessionID))
    const steer = await api("session.interaction.control", sessionID,
      { generation: granted.status.generation, action: "steer", text: heard.text.toLowerCase(), source: "spoken" })
    const fronts = new Set<string>()
    const watched = await timeline(api, sessionID, (status) => {
      fronts.add(frontmost())
      return status.state !== "active" || executionsEnded(readLog()) > baseline
    }, input.modelSeconds)
    await Bun.sleep(1_000)
    const after = await readStatus(api, sessionID)
    const ledger = ledgerLines(app.ledger)
    const reached = ledger.includes("jobs 7")
    const summary = `Parallel jobs ${ledger.filter((line) => line.startsWith("jobs ")).at(-1)?.slice(5) ?? "unchanged"}, outcome ${after.task?.outcome ?? "none"}.`
    const reply = path.join(evidence, `${name}-reply.wav`)
    say(`Live control result. ${summary}`, reply)
    const replyHeard = await transcribe(input.models, reply)
    const stop = await api("session.interaction.stop", sessionID, { generation: granted.status.generation })
    await Bun.sleep(2_000)
    const stopped = await readStatus(api, sessionID)
    const frontAfter = frontmost()
    const problems = [
      ...(granted.status.state === "active" ? [] : [`grant ${granted.status.state} ${granted.status.reason ?? ""}`.trim()]),
      ...(reached ? [] : [`slider never reached 7 (ledger: ${ledger.join(" | ")})`]),
      ...(after.task?.outcome === "verified" ? [] : [`outcome ${after.task?.outcome ?? "none"}, expected verified`]),
      ...(control === "background" && fronts.has(app.bundle) ? ["BuildSettings became frontmost in background mode"] : []),
      ...(control === "background" && frontAfter !== frontBefore ? [`frontmost changed ${frontBefore} -> ${frontAfter}`] : []),
      ...(control === "attended" && !fronts.has(app.bundle) ? [`BuildSettings never frontmost in attended mode (${[...fronts].join(", ")})`] : []),
      ...(stopped.state === "stopped" ? [] : [`Stop left ${stopped.state}`]),
    ]
    const proxyDelta = await proxyStats()
    process.kill(app.pid)
    return { control, transcript: heard, grant: granted, steer: { ok: steer.ok, value: steer.value }, timeline: watched.seen, final: after,
      frontmost: { before: frontBefore, during: [...fronts], after: frontAfter }, ledger, reached, modelSteps: assistantSteps(sessionID),
      plannerRequests: proxyDelta.requests - before.requests, spokenReply: { file: reply, text: summary, heard: replyHeard },
      stop: { ok: stop.ok, milliseconds: Math.round(stop.milliseconds), status: stop.value }, afterStop: stopped,
      recording: await recording.stop(), problems }
  }
  const readLog = () => run([frontend, "api", "--server", "http://127.0.0.1:18190", "--param", `sessionID=${sessionID}`, "--param", "follow=false", "session.log"], env).out
  write("mode-background", await modeRun("background", "speech-action-speech-background"))
  write("mode-attended", await modeRun("attended", "speech-action-speech-attended"))
  const activeWindow = await window(runtimePid, 5)

  const interruptedApp = await launchApp(root, input.apps, "BuildSettings")
  await proxyMode({ ...script, milliseconds: 3_000 })
  const interrupted = await grant(api, sessionID)
  const interruptedRecording = record(input.recorder, interruptedApp.pid, path.join(evidence, "interrupted-command.mov"), 120)
  await api("session.interaction.control", sessionID, { generation: interrupted.status.generation, action: "steer", text: heard.text.toLowerCase(), source: "spoken" })
  await until(async () => ({ state: (await proxyStats()).requests >= 2 ? "planning" : "waiting" }), (status) => status.state === "planning", 30_000)
  const stopAt = Date.now()
  const stop = await api("session.interaction.stop", sessionID, { generation: interrupted.status.generation })
  await Bun.sleep(15_000)
  await proxyMode({ kind: "reply", text: canned })
  const afterStop = ledgerLines(interruptedApp.ledger).filter((line) => line.startsWith("jobs "))
  const lateFacts = facts(await log(sessionID)).filter((fact) => fact.generation === interrupted.status.generation && fact.time > stopAt && fact.kind === "outcome")
  write("interrupted-command", { grant: interrupted, stop: { ok: stop.ok, milliseconds: Math.round(stop.milliseconds), status: stop.value },
    afterStopStatus: await readStatus(api, sessionID), sliderChanges: afterStop, outcomesAfterStop: lateFacts, recording: await interruptedRecording.stop(),
    problems: [...lateFacts.map((fact) => `outcome ${fact.outcome} after Stop`), ...afterStop.map((line) => `slider changed after Stop: ${line}`)] })
  process.kill(interruptedApp.pid)
  const build = await launchApp(root, input.apps, "BuildSettings")

  const harness = { api, log, proxy, canned }
  const correctionGrant = await grant(api, sessionID)
  write("race-delayed-correction", await delayedCorrection(harness, sessionID, correctionGrant.status.generation ?? ""))
  await api("session.interaction.stop", sessionID, { generation: correctionGrant.status.generation })
  const offlineGrant = await grant(api, sessionID)
  write("race-planner-offline", await offlinePlanner(harness, sessionID, offlineGrant.status.generation ?? ""))

  const statusRtt: number[] = []
  for (const _ of Array.from({ length: 30 })) statusRtt.push(Math.round((await api("session.interaction.status", sessionID)).milliseconds))
  const preCycles = sample([runtimePid])
  const cycled = await cycles(api, sessionID, input.cycles, attended)
  await Bun.sleep(5_000)
  const postCycles = sample([runtimePid])
  write("endurance-cycles", { ...cycled, statusRoundTrip: summarize(statusRtt), preCycles, postCycles, helpersAfter: helpers().map((pid) => snapshot(pid)),
    retained: postCycles[0] && preCycles[0] ? retained(preCycles[0], postCycles[0]) : ["runtime sample missing"] })

  const loadGrant = await grant(api, sessionID)
  const helperDuring = helpers()
  const load = sustained(api, sessionID, loadGrant.status.generation ?? "", input.sustainedSeconds)
  const during = await Promise.all([runtimePid, ...helperDuring].map((pid) => window(pid, Math.max(10, input.sustainedSeconds - 10))))
  const loaded = await load
  const loadStop = await api("session.interaction.stop", sessionID, { generation: loadGrant.status.generation })
  await Bun.sleep(10_000)
  const after = await window(runtimePid, 10)
  write("sustained-load", { ...loaded, grant: loadGrant, stop: loadStop.value, during, helpersDuring: helperDuring,
    problems: loadGrant.status.state === "active" ? loaded.violations : [`grant ${loadGrant.status.state} ${loadGrant.status.reason ?? ""}`.trim()] })
  write("resources", { idle, activeAfterModelRun: activeWindow, during, postStop: after, helpersAfterStop: helpers().map((pid) => snapshot(pid)),
    retained: idle && after ? retained(idle, after) : ["runtime sample missing"] })
  const sidecar = path.join(root, "stage", "YCoding Interaction.test-target")
  writeFileSync(sidecar, "local.synthetic.ReleaseNotes\n")
  const second = await grant(api, sessionID)
  const secondHelpers = helpers()
  const secondStop = await api("session.interaction.stop", sessionID, { generation: second.status.generation })
  writeFileSync(sidecar, "local.synthetic.BuildSettings\n")
  const back = await grant(api, sessionID)
  const backStop = await api("session.interaction.stop", sessionID, { generation: back.status.generation })
  write("second-app-handoff", { second, secondHelpers, secondStop: secondStop.value, back, backStop: backStop.value,
    problems: [second, back].filter((item) => item.status.state !== "active").map((item) => `grant ${item.status.state}`)
      .concat(second.status.generation === back.status.generation ? ["generation reused across apps"] : []) })
  write("feature-off-after", await featureOff(runtimePid, proxy, 30))
  write("timeline-facts", facts(await log(sessionID)))
  write("proxy-final", await proxyStats())
  write("model-steps", assistantSteps(sessionID))

  run([path.join(here, "stop-stack.sh")])
  ;[build.pid, notes.pid].filter(Boolean).forEach((pid) => process.kill(pid))
  console.log(JSON.stringify({ evidence, recordings: ["complete-non-openai-path.mov", "interrupted-command.mov"].map((name) => ({ name, present: existsSync(path.join(evidence, name)) })) }))
}

if (import.meta.main) {
  requireIsolatedMac()
  await main()
}
