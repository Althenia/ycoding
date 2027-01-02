import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import path from "node:path"

function source(file: string) {
  return readFileSync(path.join(import.meta.dir, file), "utf8")
}

test("runtime composition does not start a macOS helper", () => {
  const authority = source("../apps/core/src/platform/interaction/mod.rs")
  const mount = authority.split("pub async fn mount_platforms(")[1]?.split("pub fn bind_chrome(")[0]
  expect(mount).toBeDefined()
  expect(mount?.includes("adapter.available(")).toBe(false)
  const globals = source("../apps/runtime/src/production/globals.rs")
  expect(globals.includes("macos::login_agent(")).toBe(false)
})

test("only the ready managed service honors the explicit login item preference after verification", () => {
  const launch = source("../apps/runtime/src/launch.rs")
  const managed = launch.split("async fn serve(")[1]?.split("async fn close_http(")[0]
  expect(launch.split(".register_login_agent(")).toHaveLength(2)
  expect(managed).toContain("announce.send_replace(true)")
  expect(managed).toContain("global.live_control().login_agent")
  expect(managed?.indexOf(".register_login_agent(")).toBeGreaterThan(managed!.indexOf("announce.send_replace(true)"))
  const native = source("../apps/core/src/platform/interaction/macos.rs")
  const registration = native.split("pub async fn register_login_agent(")[1]?.split("pub fn update_pill(")[0]
  expect(registration).toContain("if !adapter.preflight(")
  expect(registration?.indexOf("login_agent(&")).toBeGreaterThan(registration!.indexOf("if !adapter.preflight("))
})

test("native Python launchers require isolation before accepting a helper path", () => {
  for (const file of ["computer-use/background.integration.py", "interaction-macos/live.integration.py"]) {
    const body = source(file).split('if __name__ == "__main__":')[1]?.trimStart()
    expect(body).toStartWith('if os.environ.get("YCODING_TEST_ISOLATED_MACOS") != "1":')
    expect(body?.split("\n")[1]?.trimStart()).toStartWith("raise SystemExit(")
  }
})

test("native Python launchers open apps hidden with -n -g -j", () => {
  for (const file of ["computer-use/background.integration.py", "interaction-macos/live.integration.py"]) {
    const calls = [...source(file).matchAll(/subprocess\.run\(\[(?:"open"|'open')[^\]]*\]/g)].map((m) => m[0])
    expect(calls.length).toBeGreaterThan(0)
    for (const call of calls) {
      expect(call).toContain('"-n", "-g", "-j"')
    }
  }
})

test("native control runners require isolation before starting work", () => {
  for (const file of ["e2e", "live-model-run", "live-control", "helper-stop"]) {
    const body = source(`live-control-e2e/${file}.ts`).split("if (import.meta.main) {")[1]?.trimStart()
    expect(body).toStartWith("requireIsolatedMac()")
  }
})

const fixtureSuites = ["InteractionWindows", "LiveControl", "Overlay", "PenReset", "PillMemory", "Pill", "WindowSafety", "ServiceWiring"]

test("window and capture programs fail closed at entry", () => {
  for (const file of [...fixtureSuites.map((name) => `interaction-macos/tests/${name}Tests.swift`), "live-control-e2e/record-window.swift"]) {
    expect(source(file).split(/static func main\(\)[^{]*\{/)[1]?.trimStart())
      .toStartWith('guard ProcessInfo.processInfo.environment["YCODING_TEST_ISOLATED_MACOS"] == "1" else')
  }
})

test("only the eight fixture suites accept the explicit local Mac argument before running the same assertions", () => {
  expect(source("interaction-macos/test-local.sh")).toContain(`suites='${fixtureSuites.join(" ")}'`)
  for (const name of fixtureSuites) {
    const body = source(`interaction-macos/tests/${name}Tests.swift`).split(/static func main\(\)[^{]*\{/)[1]?.split("private static func run")[0]
    expect(body).toMatch(/else \{\s+LocalMacTest.requireConsole\(\)\s+return ((?:try )?(?:await )?run\(\))\s+\}\s+\1\s+\}/)
  }
  const gate = source("interaction-macos/LocalMacTest.swift")
  expect(gate).toContain('CommandLine.arguments.dropFirst().elementsEqual(["--local-mac"])')
  for (const key of ["CI", "SSH_CONNECTION", "PILL_RENDER_DIR", "YCODING_OVERLAY_RENDER_DIR", "LIVE_CONTROL_EVENTS"]) {
    expect(gate).toContain(`environment["${key}"] == nil`)
  }
  expect(gate).toContain("WindowHost.awake()")
  expect(gate).toContain("exit(77)")
  expect(source("live-control-e2e/record-window.swift")).not.toContain("LocalMacTest")
  expect(source("build-interaction-macos.ts")).not.toContain("LocalMacTest.swift")
})

test("local Mac runner refuses implicit, ambiguous, CI and capture invocations before building", async () => {
  const runner = path.join(import.meta.dir, "interaction-macos/test-local.sh")
  const local = ["--local-mac"]
  const env = { PATH: "/usr/bin:/bin", TMPDIR: "/dev/null" }
  for (const args of [[], ["--other"], [...local, "--covered-ax"], [...local, ...local]]) {
    const result = Bun.spawn(["/bin/sh", runner, ...args], { env, stderr: "pipe" })
    expect(await result.exited).toBe(77)
  }
  for (const name of ["CI", "SSH_CONNECTION", "SSH_TTY", "YCODING_TEST_ISOLATED_MACOS", "PILL_RENDER_DIR", "YCODING_OVERLAY_RENDER_DIR", "LIVE_CONTROL_EVENTS"]) {
    const result = Bun.spawn(["/bin/sh", runner, ...local], { env: { ...env, [name]: "1" }, stderr: "pipe" })
    expect(await result.exited).toBe(77)
  }
})
