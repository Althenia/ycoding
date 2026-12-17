import path from "node:path"
import { isRole, modelDirectory, route, serve, type Role } from "./local-models"

const task = "Find the build settings and show me where to change the parallel jobs."
const observation = [
  "Target: window \"Build Settings\" (revision r1).",
  "[c1] slider \"Parallel jobs\" value 4 range 1-16 actions: highlight, set_value",
  "[c2] popup \"Optimization level\" value \"Release\" actions: highlight, press",
  "[c3] button \"Save\" actions: highlight, press",
].join("\n")

const proposal = {
  type: "object",
  additionalProperties: false,
  required: ["operation", "control_id", "expected"],
  properties: {
    operation: { enum: ["highlight", "set_value", "press", "guidance"] },
    control_id: { enum: ["c1", "c2", "c3"] },
    expected: { type: "string", maxLength: 120 },
  },
}

const point = {
  type: "object",
  additionalProperties: false,
  required: ["label", "x", "y"],
  properties: { label: { type: "string", maxLength: 60 }, x: { type: "integer" }, y: { type: "integer" } },
}

type Chat = { choices: { message: { content: string | null, tool_calls?: { function: { name: string, arguments: string } }[] } }[], timings?: { predicted_per_second?: number } }

async function chat(role: Role, body: object) {
  const started = performance.now()
  const response = await fetch(`http://127.0.0.1:${route(role).port}/v1/chat/completions`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ model: route(role).alias, temperature: 0, max_tokens: 200, ...body }),
  })
  const reply: Chat = await response.json()
  return { reply, milliseconds: Math.round(performance.now() - started) }
}

const system = "You control one approved window through validated operations. Propose exactly one next step with its expected observable result."

const probes: Record<Exclude<Role, "asr">, () => Promise<object>> = {
  text: async () => {
    const result = await chat("text", {
      messages: [{ role: "system", content: system }, { role: "user", content: `${task}\n\n${observation}` }],
      response_format: { type: "json_schema", json_schema: { name: "proposal", strict: true, schema: proposal } },
    })
    const proposed = JSON.parse(result.reply.choices[0].message.content ?? "null")
    return { milliseconds: result.milliseconds, proposed, pass: proposed?.control_id === "c1" }
  },
  vision: async () => {
    const image = await Bun.file(process.env.YCODING_LIVE_FIXTURE_IMAGE ?? "").bytes()
    const result = await chat("vision", {
      messages: [{ role: "user", content: [
        { type: "image_url", image_url: { url: `data:image/png;base64,${Buffer.from(image).toString("base64")}` } },
        { type: "text", text: "Where is the control that changes the number of parallel jobs? Give its visible label and the centre point of the control." },
      ] }],
      response_format: { type: "json_schema", json_schema: { name: "point", strict: true, schema: point } },
    })
    const located = JSON.parse(result.reply.choices[0].message.content ?? "null")
    return { milliseconds: result.milliseconds, located, pass: /parallel/i.test(located?.label ?? "") }
  },
}

export async function transcribe(directory: string, audio: string) {
  const client = path.join(directory, "sherpa-onnx-v2.0.3-osx-arm64-shared", "bin", "sherpa-onnx-online-websocket-client")
  const started = performance.now()
  const run = Bun.spawn([client, "--server-ip=127.0.0.1", `--server-port=${route("asr").port}`, audio], { stdout: "pipe", stderr: "pipe" })
  const output = (await new Response(run.stdout).text()) + (await new Response(run.stderr).text())
  await run.exited
  const texts = [...output.matchAll(/"text": "([^"]*)"/g)].map((match) => match[1])
  const text = texts.at(-1) ?? ""
  return { milliseconds: Math.round(performance.now() - started), text, pass: text === "FIND THE BUILD SETTINGS AND SHOW ME WHERE TO CHANGE THE PARALLEL JOBS" }
}

export async function verify(role: Role, directory: string, logs: string) {
  const started = performance.now()
  const pid = await serve(role, directory, path.join(logs, `${role}.log`))
  const ready = Math.round(performance.now() - started)
  const result = role === "asr" ? await transcribe(directory, process.env.YCODING_LIVE_FIXTURE_AUDIO ?? "") : await probes[role]()
  process.kill(pid)
  return { role, alias: route(role).alias, capabilities: route(role).capabilities, ready, ...result }
}

if (import.meta.main) {
  const roles = process.argv.slice(3).filter(isRole)
  const logs = process.argv[2]
  if (!logs || roles.length === 0) throw new Error("Usage: verify-routes.ts <log directory> <text|vision|asr>...")
  for (const role of roles) console.log(JSON.stringify(await verify(role, modelDirectory(), logs)))
}
