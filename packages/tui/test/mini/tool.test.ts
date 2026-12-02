import { describe, expect, test } from "bun:test"
import { normalizeTool, toolInlineInfo, toolOutputText, toolPath } from "../../src/mini/tool"

describe("Mini tool presentation", () => {
  test("uses shell output without the model-facing status", () => {
    expect(
      toolOutputText("shell", [
        { type: "text", text: "mini-output\n" },
        { type: "text", text: "Command exited with code 0." },
      ]),
    ).toBe("mini-output\n")

    expect(
      toolOutputText("shell", [
        { type: "text", text: "" },
        { type: "text", text: "Command exited with code 0." },
      ]),
    ).toBe("")
  })

  test("normalizes only persisted tool aliases into current fields", () => {
    expect(
      normalizeTool({
        type: "tool",
        id: "call-patch",
        name: "apply_patch",
        state: {
          status: "completed",
          input: { patchText: "*** Begin Patch\n*** End Patch" },
          structured: {
            files: [
              {
                type: "update",
                filePath: "/tmp/project/src/a.ts",
                relativePath: "src/a.ts",
                diff: "@@ -1 +1 @@\n-old\n+new",
              },
            ],
          },
          content: [{ type: "text", text: "patched" }],
        },
        time: { created: 1, ran: 1, completed: 2 },
      }),
    ).toMatchObject({
      name: "patch",
      state: {
        structured: {
          files: [
            {
              status: "modified",
              file: "src/a.ts",
              patch: "@@ -1 +1 @@\n-old\n+new",
            },
          ],
        },
        content: [{ type: "text", text: "patched" }],
      },
    })

    expect(
      normalizeTool({
        type: "tool",
        id: "call-subagent",
        name: "task",
        state: {
          status: "running",
          input: { subagent_type: "explore", description: "Inspect" },
          structured: {},
          content: [],
        },
        time: { created: 1, ran: 1 },
      }),
    ).toMatchObject({ name: "subagent", state: { input: { agent: "explore" } } })
  })

  test("keeps segment-safe contained tool paths relative", () => {
    expect(toolPath("..cache/result.txt", { directory: "/work/project" })).toBe("..cache/result.txt")
    expect(toolPath("../shared/result.txt", { directory: "/work/project" })).toBe("/work/shared/result.txt")
  })

  test("labels completed skills as loaded", () => {
    const skill = normalizeTool({
      type: "tool",
      id: "call-skill",
      name: "skill",
      state: {
        status: "completed",
        input: { id: "review" },
        structured: {},
        content: [{ type: "text", text: "Skill instructions" }],
      },
      time: { created: 1, ran: 1, completed: 2 },
    })

    expect(toolInlineInfo(skill).title).toBe('Skill "review"  Loaded')
    if (skill.state.status !== "completed") throw new Error("Expected completed test skill")
    const reused = { ...skill, state: { ...skill.state, structured: { alreadyActive: true } } }
    expect(toolInlineInfo(reused).title).toBe('Skill "review"  Already present')
    const resource = { ...reused, state: { ...reused.state, input: { id: "review", resource: "notes.md" } } }
    expect(toolInlineInfo(resource).title).toBe('Skill "review"  Resource read')
  })
})
