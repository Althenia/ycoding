import { expect, test } from "bun:test"
import { chmod, mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { launchBrowser } from "./cdp"
import { withRecoveryChrome } from "./recovery-chrome"

test("both launchers reject a non-browser before even the version probe", async () => {
  await expect(launchBrowser(process.execPath, 950, 816)).rejects.toThrow("chrome-headless-shell")
  await expect(withRecoveryChrome(process.execPath, new URL("http://127.0.0.1:1"), Promise.resolve(), 1000)).rejects.toThrow("chrome-headless-shell")
})

test("both launchers reject desktop Chrome app bundles and versions below 152", async () => {
  const desktopChrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
  const cftApp = "/tmp/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
  for (const executable of [desktopChrome, cftApp]) {
    await expect(launchBrowser(executable, 950, 816)).rejects.toThrow("chrome-headless-shell")
    await expect(withRecoveryChrome(executable, new URL("http://127.0.0.1:1"), Promise.resolve(), 1000)).rejects.toThrow("chrome-headless-shell")
  }
  const root = await mkdtemp(join(tmpdir(), "ycoding-isolation-old-"))
  const old = join(root, "chrome-headless-shell")
  try {
    await Bun.write(old, "#!/bin/sh\n[ \"$1\" = --version ] && { echo \"Google Chrome for Testing 151.0.0.0\"; exit 0; }\nexit 9\n")
    await chmod(old, 0o755)
    await expect(launchBrowser(old, 950, 816)).rejects.toThrow("Expected Chrome >= 152")
    await expect(withRecoveryChrome(old, new URL("http://127.0.0.1:1"), Promise.resolve(), 1000)).rejects.toThrow("Expected Chrome >= 152")
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
