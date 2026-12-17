import { spawn } from "node:child_process"
import { existsSync, openSync } from "node:fs"
import path from "node:path"

export const egressProfile = path.join(import.meta.dir, "egress-deny.sb")
const llamaServer = "/opt/homebrew/bin/llama-server"
const sherpaRelease = "sherpa-onnx-v2.0.3-osx-arm64-shared"
const sherpaModel = "sherpa-onnx-streaming-zipformer-en-2023-06-26"

const longContext = ["-c", "65536", "--cache-type-k", "q8_0", "--cache-type-v", "q8_0"]

export type Role = "text" | "vision" | "asr"

type Route = {
  port: number
  alias: string
  files: string[]
  capabilities: string[]
  args: (directory: string) => string[]
}

const routes: Record<Role, Route> = {
  text: {
    port: 18082,
    alias: "smollm2-1.7b-instruct",
    files: ["SmolLM2-1.7B-Instruct-Q4_K_M.gguf"],
    capabilities: ["json_schema", "streaming"],
    args: (directory) => [llamaServer, "-m", path.join(directory, "SmolLM2-1.7B-Instruct-Q4_K_M.gguf"), "-c", "4096"],
  },
  vision: {
    port: 18083,
    alias: "qwen3-vl-2b-instruct",
    files: ["Qwen3-VL-2B-Instruct-Q8_0.gguf", "mmproj-Qwen3-VL-2B-Instruct-Q8_0.gguf"],
    capabilities: ["images", "json_schema", "streaming"],
    args: (directory) => [llamaServer, "-m", path.join(directory, "Qwen3-VL-2B-Instruct-Q8_0.gguf"),
      "--mmproj", path.join(directory, "mmproj-Qwen3-VL-2B-Instruct-Q8_0.gguf"), ...longContext],
  },
  asr: {
    port: 18084,
    alias: sherpaModel,
    files: [`${sherpaRelease}/bin/sherpa-onnx-online-websocket-server`, `${sherpaModel}/tokens.txt`],
    capabilities: ["streaming_transcription"],
    args: (directory) => {
      const model = (name: string) => path.join(directory, sherpaModel, name)
      return [path.join(directory, sherpaRelease, "bin", "sherpa-onnx-online-websocket-server"),
        `--tokens=${model("tokens.txt")}`,
        `--encoder=${model("encoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx")}`,
        `--decoder=${model("decoder-epoch-99-avg-1-chunk-16-left-128.onnx")}`,
        `--joiner=${model("joiner-epoch-99-avg-1-chunk-16-left-128.int8.onnx")}`]
    },
  },
}

export function isRole(value: string): value is Role {
  return value in routes
}

export function route(role: Role) {
  return routes[role]
}

export function command(role: Role, directory: string) {
  const selected = routes[role]
  const missing = selected.files.filter((file) => !existsSync(path.join(directory, file)))
  if (missing.length > 0) {
    throw new Error(`${role} route is unavailable: missing ${missing.join(", ")} in ${directory}; provision it with fetch-models.sh`)
  }
  const network = role === "asr"
    ? [`--port=${selected.port}`]
    : ["--host", "127.0.0.1", "--port", String(selected.port), "--alias", selected.alias, "--offline", "--no-webui", "--jinja", "-np", "1"]
  return ["/usr/bin/sandbox-exec", "-f", egressProfile, ...selected.args(directory), ...network]
}

export function modelDirectory() {
  const directory = process.env.YCODING_LIVE_MODELS
  if (!directory || !path.isAbsolute(directory)) throw new Error("Set YCODING_LIVE_MODELS to the absolute model directory")
  return directory
}

async function ready(role: Role, deadline: number): Promise<boolean> {
  if (Date.now() > deadline) return false
  const url = role === "asr" ? null : `http://127.0.0.1:${routes[role].port}/health`
  const up = url
    ? await fetch(url).then((response) => response.ok, () => false)
    : Bun.spawnSync(["/usr/sbin/lsof", "-nP", `-iTCP:${routes[role].port}`, "-sTCP:LISTEN"]).exitCode === 0
  if (up) return true
  await Bun.sleep(250)
  return ready(role, deadline)
}

export async function serve(role: Role, directory: string, log: string) {
  const argv = command(role, directory)
  const output = openSync(log, "a")
  const child = spawn(argv[0], argv.slice(1), { detached: true, stdio: ["ignore", output, output] })
  child.unref()
  if (await ready(role, Date.now() + 120_000)) return child.pid
  child.kill()
  throw new Error(`${role} route did not become ready on 127.0.0.1:${routes[role].port}; see ${log}`)
}

if (import.meta.main) {
  const role = process.argv[3] ?? ""
  if (process.argv[2] !== "serve" || !isRole(role)) throw new Error("Usage: local-models.ts serve <text|vision|asr> [log]")
  const pid = await serve(role, modelDirectory(), process.argv[4] ?? `/tmp/ycoding-live-${role}.log`)
  console.log(JSON.stringify({ role, pid, port: routes[role].port, alias: routes[role].alias }))
}
