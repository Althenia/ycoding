import { describe, expect, test } from "bun:test"

describe("The compact 3D part bar with a part selected", () => {
  test("offers Isolate as a quiet button, so the block keeps one More row", async () => {
    const source = await Bun.file(new URL("./intelligent/scene-view.tsx", import.meta.url)).text()
    const compact = source.split('<div class="scene-view__detail-actions">')[1]?.split("</div>}</Show>")[0] ?? ""
    expect(compact).toContain(">Isolate</button>")
    expect(compact).not.toContain("<summary>More</summary>")
  })
})
