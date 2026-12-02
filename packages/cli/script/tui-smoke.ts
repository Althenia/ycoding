#!/usr/bin/env bun

import { mkdtemp, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { BUN_BINARY } from "../src/binary"
import { smokeArtifact, verifyNativeArtifact } from "./smoke-artifact"
import { verifyMacOSInteractionPackage } from "./package-macos-interaction"

const artifact = smokeArtifact(process.argv.slice(2), path.resolve(import.meta.dirname, ".."))
const binary = artifact.frontend
const metadataPath = path.join(artifact.directory, "..", "package.json")
if (!(await Bun.file(binary).exists())) throw new Error(`TUI artifact not found: ${binary}`)
const metadata: unknown = await Bun.file(metadataPath).json()
if (typeof metadata !== "object" || metadata === null || !("version" in metadata) || typeof metadata.version !== "string" || !metadata.version)
  throw new Error("TUI artifact version is missing from build metadata")
const version = Bun.spawnSync([binary, "--version"], { env: { ...process.env, YCODING_VERSION: undefined }, stdout: "pipe", stderr: "pipe" })
if (version.exitCode !== 0 || version.stdout.toString().trim() !== (artifact.kind === "native" ? `ycoding-tui ${metadata.version}` : `${BUN_BINARY} v${metadata.version}`))
  throw new Error(`TUI artifact version mismatch: expected ${metadata.version}, received ${version.stdout.toString().trim()} (exit ${version.exitCode})`)
if (artifact.kind === "native") {
  await verifyNativeArtifact(artifact)
  const help = Bun.spawnSync([binary, "--help"], { stdout: "pipe", stderr: "pipe" })
  if (help.exitCode !== 0 || !help.stdout.toString().includes("--standalone")) throw new Error("Native TUI help is invalid")
  await nativeSmoke(binary)
  console.log(`Native TUI artifact smoke passed: ${binary}`)
  process.exit(0)
}
if (process.platform === "darwin") verifyMacOSInteractionPackage(binary)

const help = Bun.spawnSync([binary, "--help"], { stdout: "pipe", stderr: "pipe" })
const helpText = help.stdout.toString()
const helpError = help.stderr.toString()
if (help.exitCode !== 0) throw new Error(`TUI help failed (${help.exitCode}): ${helpError || helpText}`)
if (!helpText.includes("YCoding TUI")) throw new Error("TUI help is missing the product description")
for (const command of ["run", "update", "remote", "service", "api", "decision", "dots"]) {
  if (!new RegExp(`^  ${command}(?:\\s|$)`, "m").test(helpText))
    throw new Error(`TUI help is missing command: ${command}`)
}
for (const command of ["auth", "debug", "mcp", "mini"]) {
  if (new RegExp(`^  ${command}(?:\\s|$)`, "m").test(helpText))
    throw new Error(`TUI help exposes excluded command: ${command}`)
}
for (const expected of [
  { command: "run", text: "Run YCoding with a message", flag: "--model" },
  { command: "update", text: "Update ycoding to a release", flag: "--version" },
  { command: "remote", text: "Control this machine's YCoding agent", flag: "enroll" },
  { command: "service", text: "Manage the background server", flag: "restart" },
  { command: "api", text: "Make a request to the running server", flag: "--param" },
  { command: "decision", text: "Inspect pending decisions across all Sessions and Locations", flag: "list" },
  { command: "dots", text: "Manage this computer's Dots connection", flag: "attach" },
]) {
  const result = Bun.spawnSync([binary, expected.command, "--help"], { stdout: "pipe", stderr: "pipe" })
  const text = result.stdout.toString()
  if (result.exitCode !== 0)
    throw new Error(`${expected.command} help failed (${result.exitCode}): ${result.stderr.toString() || text}`)
  if (!text.includes(expected.text) || !text.includes(expected.flag))
    throw new Error(`${expected.command} help is missing its description or ${expected.flag}`)
}

const smokeHome = await mkdtemp(path.join(os.tmpdir(), "ycoding-tui-smoke-"))
try {
  const env = {
    ...process.env,
    HOME: smokeHome,
    YCODING_TEST_HOME: smokeHome,
    XDG_CACHE_HOME: path.join(smokeHome, "cache"),
    XDG_CONFIG_HOME: path.join(smokeHome, "config"),
    XDG_DATA_HOME: path.join(smokeHome, "data"),
    XDG_STATE_HOME: path.join(smokeHome, "state"),
    TMPDIR: smokeHome,
    TMP: smokeHome,
    TEMP: smokeHome,
    YCODING_DB: undefined,
    YCODING_PASSWORD: undefined,
    YCODING_CONFIG_DIR: undefined,
    YCODING_CONFIG: undefined,
    YCODING_REMOTE_URL: undefined,
  }
  const result = Bun.spawnSync([binary, "remote", "status"], {
    stdout: "pipe",
    stderr: "pipe",
    env,
  })
  const text = result.stdout.toString()
  if (result.exitCode !== 0)
    throw new Error(`remote status failed (${result.exitCode}): ${result.stderr.toString() || text}`)
  if (!text.includes("Not enrolled")) throw new Error("remote status did not dispatch the remote handler")
  const server = Bun.spawn([binary, "serve", "--stdio", "--port", "0"], {
    // The stdio server owns its lifetime through EOF. Do not inherit a CI runner's stdin:
    // it can remain open after the smoke parent is ready and make the timeout kill a healthy server.
    stdin: "pipe",
    stdout: "pipe",
    stderr: "pipe",
    env: { ...env, YCODING_PASSWORD: "tui-artifact-smoke" },
  })
  server.stdin.end()
  const stdout = new Response(server.stdout).text()
  const stderr = new Response(server.stderr).text()
  const timeout = setTimeout(() => server.kill(), 5_000)
  const exitCode = await server.exited
  clearTimeout(timeout)
  const [serverText, serverError] = await Promise.all([stdout, stderr])
  const readiness = serverText
    .split("\n")
    .map((line) => line.trim())
    .find(Boolean)
  if (!readiness) throw new Error(`Hidden server produced no readiness line: ${serverError}`)
  const ready: unknown = JSON.parse(readiness)
  const url = typeof ready === "object" && ready !== null ? Reflect.get(ready, "url") : undefined
  if (typeof url !== "string" || !url.startsWith("http://127.0.0.1:"))
    throw new Error(`Invalid hidden server readiness: ${readiness}`)
  if (exitCode !== 0) throw new Error(`Hidden server exited with ${exitCode}: ${serverError}`)
} finally {
  await rm(smokeHome, { recursive: true, force: true })
}

console.log(`TUI artifact smoke passed: ${binary}`)

async function nativeSmoke(frontend: string) {
  const home = await mkdtemp(path.join(os.tmpdir(), "ycoding-native-smoke-"))
  let child: ReturnType<typeof Bun.spawn> | undefined
  try {
    let output = ""
    let ready: () => void = () => {}
    const screen = new Promise<void>((resolve) => { ready = resolve })
    child = Bun.spawn([frontend, "--standalone", home], {
      env: { ...process.env, HOME: home, XDG_CONFIG_HOME: path.join(home, "config"), XDG_DATA_HOME: path.join(home, "data"), XDG_CACHE_HOME: path.join(home, "cache"), XDG_STATE_HOME: path.join(home, "state"), YCODING_DB: undefined, YCODING_CONFIG: undefined, YCODING_CONFIG_DIR: undefined, YCODING_PASSWORD: undefined, YCODING_VERSION: undefined, TERM: "xterm-256color" },
      terminal: { cols: 120, rows: 30, data(_terminal, data) { output += new TextDecoder().decode(data); if (output.includes("Ctrl+C quit")) ready() } },
      stderr: "pipe",
    })
    const started = await Promise.race([screen.then(() => true), child.exited.then(() => false), Bun.sleep(30_000).then(() => false)])
    if (!started) throw new Error(`Native TUI did not reach its Session screen: ${output.slice(-2000)}`)
    const children = Bun.spawnSync(["pgrep", "-P", String(child.pid)], { stdout: "pipe", stderr: "pipe" })
    const runtimePID = Number(children.stdout.toString().trim())
    if (children.exitCode !== 0 || !Number.isInteger(runtimePID) || runtimePID <= 1) throw new Error("Native TUI did not own a private runtime")
    child.terminal!.write("\x03")
    const exit = await Promise.race([child.exited, Bun.sleep(10_000).then(() => -1)])
    if (exit !== 0) throw new Error(`Native TUI did not exit cleanly: ${exit}`)
    try { process.kill(runtimePID, 0); throw new Error("Private runtime survived TUI exit") }
    catch (error) { if (!(error instanceof Error) || !("code" in error) || error.code !== "ESRCH") throw error }
  } finally {
    if (child && child.exitCode === null) { child.kill(); await child.exited }
    child?.terminal?.close()
    await rm(home, { recursive: true, force: true })
  }
}
