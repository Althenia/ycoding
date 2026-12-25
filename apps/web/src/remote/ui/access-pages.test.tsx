import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RecoveryView, StartYCodingView } from "./access-pages"

const none = () => undefined
const mac = { id: "dev_1", name: "Studio Mac", online: true }

test("a paired browser starting YCoding names the real machine and runtime state and offers the workspace and sign-in", () => {
  const html = renderToString(() => <StartYCodingView machines={[mac]} activeID="dev_1" loading={false} connected onOpen={none} onSignIn={none} onSelect={none} onPair={none} />)
  for (const text of ["Where are you working?", "This device", "Remote", "Studio Mac", "Runtime", "Runtime not reported", "Open workspace", "Sign in"]) expect(html).toContain(text)
})

test("starting with no paired machine offers pairing and cannot open a workspace", () => {
  const html = renderToString(() => <StartYCodingView machines={[]} loading={false} connected={false} onOpen={none} onSignIn={none} onSelect={none} onPair={none} />)
  expect(html).toContain("No machine is paired yet.")
  expect(html).toContain("Pair a device")
  expect(html).toMatch(/<button[^>]*disabled[^>]*>(?:(?!<\/button>).)*Open workspace/s)
})

test("an interrupted connection with a draft offers Reconnect and says the draft is kept", () => {
  const html = renderToString(() => <RecoveryView state="interrupted" draft pending={1} canReconnect onReconnect={none} onClose={none} />)
  expect(html).toContain("Connection interrupted")
  expect(html).toContain("Your draft is kept in this tab")
  expect(html).toContain("Reconnect")
  expect(html).toContain("1 action is waiting for a receipt")
})

test("recovery without a draft or an interruption claims neither", () => {
  expect(renderToString(() => <RecoveryView state="interrupted" draft={false} pending={0} canReconnect onReconnect={none} onClose={none} />)).not.toContain("draft")
  const html = renderToString(() => <RecoveryView state="connected" draft={false} pending={0} canReconnect={false} onReconnect={none} onClose={none} />)
  expect(html).not.toContain("interrupted")
  expect(html).not.toContain("Reconnect")
})

test("the Runtime value takes only its own width beside its label", async () => {
  const css = await Bun.file(new URL("./access-pages.css", import.meta.url)).text()
  expect(css).toContain(".access-row > .input { flex: none; inline-size: auto; }")
})
