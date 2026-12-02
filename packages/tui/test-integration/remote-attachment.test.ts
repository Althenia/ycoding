import { test } from "bun:test"
import assert from "node:assert/strict"
import { readdir, readFile, unlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createHash } from "node:crypto"
import { InputRenderable } from "@opentui/core"
import { sessionSnapshot } from "../test/fixture/tui-client"
import { renderScreen } from "../test/screen/harness"

test.skipIf(!process.env.YCODING_MOQ_TEST_PROFILE)(
  "export the selected Remote file from the Session command palette",
  async () => {
    const {
      YCODING_MOQ_TEST_PROFILE: profile,
      YCODING_MOQ_TEST_SESSION: sessionID,
      YCODING_MOQ_TEST_DIGEST: digest,
    } = process.env
    assert(profile && sessionID && digest)
    process.env.YCODING_REMOTE_ATTACHMENT_PROFILE = profile
    const screen = await renderScreen({
      width: 160,
      height: 45,
      args: { sessionID },
      sessionReady: true,
      settle: "Managed file",
      route(url) {
        if (url.pathname === `/api/session/${sessionID}/snapshot`)
          return sessionSnapshot(sessionID, [
            {
              id: "msg_attachment",
              type: "user",
              text: "Managed file",
              agents: [],
              time: { created: 1 },
              files: [
                {
                  name: "test.png",
                  mime: "image/png",
                  content: {
                    type: "managed",
                    digest,
                    bytes: 65537,
                    path: `attachments/sha256/${digest.slice(0, 2)}/${digest}`,
                  },
                },
              ],
            },
          ])
      },
    })
    async function wait(check: () => boolean) {
      const until = Date.now() + 7000
      while (!check()) {
        assert(Date.now() < until, screen.frame())
        await Bun.sleep(15)
        await screen.renderOnce()
      }
    }
    try {
      await writeFile(profile, JSON.stringify({ ...(await Bun.file(profile).json()), backendURL: screen.backendURL }))
      screen.input.pressKey("p", { ctrl: true })
      await wait(
        () =>
          screen.frame().includes("Commands") && screen.renderer.currentFocusedRenderable instanceof InputRenderable,
      )
      await screen.input.typeText("Export Remote attachment")
      await wait(() => screen.frame().includes("Export Remote attachment"))
      screen.input.pressEnter()
      await wait(
        () =>
          screen.frame().includes("Export Remote attachment") &&
          !screen.frame().includes("Commands") &&
          screen.frame().includes("test.png"),
      )
      screen.input.pressEnter()
      await wait(() => /Export complete|Remote attachment read did not complete/.test(screen.frame()))
      assert(screen.frame().includes("Export complete"), "Remote attachment read did not complete")
      const names = (await readdir(tmpdir())).filter((name) => name.startsWith("attachment-"))
      assert.equal(names.length, 1)
      const file = join(tmpdir(), names[0]!)
      try {
        const bytes = await readFile(file)
        assert.equal(createHash("sha256").update(bytes).digest("hex"), digest)
        assert.equal(bytes.length, 65537)
      } finally {
        await unlink(file)
      }
    } finally {
      await screen.dispose()
    }
  },
  30_000,
)
