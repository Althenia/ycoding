import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import path from "node:path"
import { command, egressProfile } from "./local-models"

function provisioned(files: string[]) {
  const directory = mkdtempSync(path.join(tmpdir(), "live-models-"))
  files.forEach((file) => {
    mkdirSync(path.dirname(path.join(directory, file)), { recursive: true })
    writeFileSync(path.join(directory, file), "")
  })
  return directory
}

test("a provisioned vision route serves its projector on loopback only, offline, under the egress-deny profile", () => {
  const directory = provisioned(["Qwen3-VL-2B-Instruct-Q8_0.gguf", "mmproj-Qwen3-VL-2B-Instruct-Q8_0.gguf"])
  const argv = command("vision", directory)
  expect(argv.slice(0, 3)).toEqual(["/usr/bin/sandbox-exec", "-f", egressProfile])
  expect(argv).toContain(path.join(directory, "mmproj-Qwen3-VL-2B-Instruct-Q8_0.gguf"))
  expect(argv.join(" ")).toContain("--host 127.0.0.1 --port 18083")
  expect(argv).toContain("--offline")
})

test("a missing asset names the route, the file and the remedy instead of starting", () => {
  const directory = provisioned(["Qwen3-VL-2B-Instruct-Q8_0.gguf"])
  expect(() => command("vision", directory))
    .toThrow("vision route is unavailable: missing mmproj-Qwen3-VL-2B-Instruct-Q8_0.gguf")
})

test("the egress profile refuses an external connection and admits loopback", async () => {
  const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => new Response("local") })
  const run = async (url: string) => {
    const child = Bun.spawn(["/usr/bin/sandbox-exec", "-f", egressProfile, "/usr/bin/curl", "-sS", "-m", "3", url], { stderr: "ignore" })
    return { output: await new Response(child.stdout).text(), exit: await child.exited }
  }
  const local = await run(`http://127.0.0.1:${server.port}/`)
  const external = await run("http://192.0.2.1/")
  await server.stop(true)
  expect(local.output).toBe("local")
  expect(external.exit).toBe(7)
})

test("the egress profile lets the runtime listen on the Unix socket the Interaction helper connects to", async () => {
  const socket = path.join(mkdtempSync(path.join("/tmp", "live-egress-")), "interaction.sock")
  const script = `import socket, threading
s = socket.socket(socket.AF_UNIX); s.bind("${socket}"); s.listen(1)
threading.Thread(target=lambda: socket.socket(socket.AF_UNIX).connect("${socket}")).start()
s.settimeout(3); s.accept(); print("accepted")`
  const child = Bun.spawn(["/usr/bin/sandbox-exec", "-f", egressProfile, "/usr/bin/python3", "-c", script], { stderr: "ignore" })
  expect(await new Response(child.stdout).text()).toBe("accepted\n")
  expect(await child.exited).toBe(0)
})
