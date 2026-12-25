import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import type { RemoteRequestOutcome } from "../transport"
import { accessCapabilities } from "./access-capabilities"

const reported = { accessibility: "unknown", screenRecording: "unknown", extensionAttended: "unknown" }

async function panel(capabilities: Readonly<Record<string, string>>, report: "checking" | "ready" | "failed" | "idle") {
  const { MacSetupPanel } = await import("./interaction-control-mac")
  const features = { macControl: capabilities.accessibility !== undefined, chrome: capabilities.extensionAttended !== undefined }
  return renderToString(() => <MacSetupPanel capabilities={capabilities} features={features} report={report} onRefresh={() => {}} />)
    .replace(/<!--[^>]*-->/g, "").replace(/<details[\s\S]*<\/details>/, "")
}

test("a finished read with unknown access says Unknown, why, and offers Recheck access outside More", async () => {
  const html = await panel(reported, "ready")
  expect(html.split(">Unknown<").length - 1).toBe(3)
  expect(html).not.toContain("Checking")
  expect(html).toContain("This machine did not report its access.")
  expect(html.split("Recheck access").length - 1).toBe(1)
})

test("a read in flight says Checking and shows no problem or retry", async () => {
  const html = await panel(reported, "checking")
  expect(html).toContain("Checking…")
  expect(html).not.toContain(">Unknown<")
  expect(html).not.toContain("Recheck access")
  expect(await panel({}, "checking")).toContain("Checking this machine’s access…")
})

test("a failed read gives its reason with Recheck access instead of claiming nothing is needed", async () => {
  const html = await panel({}, "failed")
  expect(html).toContain("This machine’s access could not be read.")
  expect(html).toContain("Recheck access")
  expect(html).not.toContain("No extra device permissions are needed")
})

test("with no open Session the panel says so instead of claiming nothing is needed", async () => {
  const html = await panel({}, "idle")
  expect(html).toContain("Open a Session on this machine to read its access.")
  expect(html).not.toContain("No extra device permissions are needed")
})

test("granted access keeps Recheck access inside More only", async () => {
  const html = await panel({ accessibility: "granted", screenRecording: "granted" }, "ready")
  expect(html).toContain("Available")
  expect(html).not.toContain("Recheck access")
})

test("reading access reports checking then ready or failed, and idle once cleared", async () => {
  const origin = { owner: "o", deviceID: "d", sessionID: "s", generation: 1 }
  const states: string[] = []
  const reads = accessCapabilities(() => origin, () => {}, state => states.push(state))
  const ok: RemoteRequestOutcome = { status: "ok", value: { data: { capabilities: {} } } }
  await reads.refresh(async () => ok)
  await reads.refresh(() => Promise.reject(new Error("Disconnected")))
  reads.clear()
  expect(states).toEqual(["checking", "ready", "checking", "failed", "idle"])
})
