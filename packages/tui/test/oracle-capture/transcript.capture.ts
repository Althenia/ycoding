import { test } from "bun:test"
import { sessionSnapshot } from "../fixture/tui-client"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, stableRoute, route, sessionID } from "./common"

const model = { providerID: "test", id: "test-model" }
const session = { title: "Palette keyboard", model, projectID: "proj_palette_keyboard", location: { directory: "/tmp/ycoding/palette-keyboard" }, time: { created: 1, updated: 2 } }

async function capture(name: string, width: number, height: number, messages: unknown[], settle: string[], config?: Record<string, unknown>, before?: string, clicks: string[] = [], highlight = 0) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    config,
    settle: (s) => settle.every((text) => s.captureCharFrame().includes(text)),
    route: stableRoute((url) => url.pathname === `/api/session/${sessionID}/snapshot` ? sessionSnapshot(sessionID, messages, { session, ...(before && !url.searchParams.has("before") ? { before } : {}) }) : route(url)),
  })
  try {
    await idle(screen)
    await Bun.sleep(200 + highlight)
    await screen.renderOnce()
    for (const label of clicks) {
      await screen.mouse.click(12, screen.lines().findIndex((line) => line.includes(label)))
      await Bun.sleep(100)
      await screen.renderOnce()
    }
    await Bun.write(`${fixtures}/transcript-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
  }
}

const chat = [
  { id: "msg_user_1", type: "user", text: "Summarise the cache work in the provider layer", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [{ type: "text", text: "Cache accounting is now normalised across every provider adapter, so the usage report reads the same fields whether the response came from a streaming or a buffered call." }],
    finish: "stop", time: { created: 2_000, completed: 4_000 },
  },
  { id: "msg_user_2", type: "user", text: "Thanks", time: { created: 5_000, consumed: 5_001 } },
]

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript chat ${width}x${height}`, () => capture("chat", width, height, chat, ["Thanks", "buffered call"]), 40_000)
}

const tools = [
  { id: "msg_user_1", type: "user", text: "Run the provider audit", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model, content: [],
    error: { type: "provider.auth", message: "Invalid API key" }, finish: "error", time: { created: 1_000, completed: 2_000 },
  },
  { id: "msg_user_2", type: "user", text: "Try again", time: { created: 2_500, consumed: 2_501 } },
  {
    id: "msg_assistant_2", type: "assistant", agent: "build", model,
    content: [
      { type: "text", text: "Starting the provider audit." },
      { type: "tool", id: "call_audit", name: "project_audit", state: { status: "completed", input: { scope: "providers" }, content: [{ type: "text", text: "Audit finished." }], structured: {} }, time: { created: 3_000, ran: 3_000, completed: 4_000 } },
      { type: "tool", id: "call_lint", name: "lint", state: { status: "error", input: { path: "src" }, content: [], structured: {}, error: { type: "tool.failed", message: "Lint crashed" } }, time: { created: 4_000, ran: 4_000, completed: 4_500 } },
      { type: "tool", id: "call_stop", name: "deploy", state: { status: "error", input: {}, content: [], structured: {}, error: { type: "aborted", message: "Tool execution interrupted" } }, time: { created: 4_500, ran: 4_500, completed: 5_000 } },
    ],
    error: { type: "aborted", message: "Step interrupted" }, finish: "error", time: { created: 3_000, completed: 5_000 },
  },
]

const reasoning = [
  { id: "msg_user_1", type: "user", text: "Why is the cache cold?", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [
      { type: "reasoning", text: "**Checking the cache layer**\n\nThe adapters skip the warm path.", time: { created: 1_000, completed: 3_000 } },
      { type: "text", text: "The warm path is skipped by every adapter." },
    ],
    finish: "stop", time: { created: 1_000, completed: 4_000 },
  },
]

const markdown = [
  { id: "msg_user_1", type: "user", text: "Explain the change", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [{ type: "text", text: "## Summary\n\nThe cache now uses **normalised** fields and the `usage` report.\n\n- First change\n- Second change with `code`\n\n1. Ordered one\n2. Ordered two\n\nDone." }],
    finish: "stop", time: { created: 2_000, completed: 4_000 },
  },
]

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript tools ${width}x${height}`, () => capture("tools", width, height, tools, ["deploy", "interrupted"]), 40_000)
  test(`transcript reasoning ${width}x${height}`, () => capture("reasoning", width, height, reasoning, ["warm path is skipped"]), 40_000)
  test(`transcript markdown ${width}x${height}`, () => capture("markdown", width, height, markdown, ["Done."]), 40_000)
}

const edges = [
  { id: "msg_user_1", type: "user", text: "Please review the provider adapters and explain why the warm cache path is skipped on every streaming call.\nAlso list the files.", time: { created: 1 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model: { providerID: "test", id: "other-model" },
    reroutes: [{ from: model, model: { providerID: "test", id: "other-model" }, error: { type: "provider.quota", message: "Quota exhausted for this billing period" } }],
    content: [
      { type: "reasoning", text: "First pass over adapters.", time: { created: 1_000, completed: 1_500 } },
      { type: "reasoning", text: "Second pass with *emphasis* and `code`.", time: { created: 1_500, completed: 2_500 } },
      { type: "tool", id: "call_ls", name: "bash", state: { status: "completed", input: { command: "ls -la src" }, content: [{ type: "text", text: "total 0" }], structured: {} }, time: { created: 2_500, ran: 2_500, completed: 2_700 } },
      { type: "text", text: "# Findings\n\nThe *warm* path is skipped; see [the adapter](https://example.com/adapter) for details.\n\n- A long list item that keeps going well past the edge of a narrow terminal so that it has to wrap onto another line\n- Short" },
    ],
    finish: "stop", time: { created: 1_000, completed: 65_000 },
  },
]

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript edges ${width}x${height}`, () => capture("edges", width, height, edges, ["Short"]), 40_000)
}

const blocks = [
  { id: "msg_user_1", type: "user", text: "Show blocks", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [{ type: "text", text: "Intro line\nsecond source line\n\n```\nplain code\n  indented\n```\n\n> quoted text\n\n---\n\n### Third\n\nEnd." }],
    finish: "stop", time: { created: 2_000, completed: 4_000 },
  },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript blocks ${width}x${height}`, () => capture("blocks", width, height, blocks, ["End."]), 40_000)
}

const fence = (lang: string, lines: string[]) => ["```" + lang, ...lines, "```"].join("\n")
const code = [
  { id: "msg_user_1", type: "user", text: "Show the loaders", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [{
      type: "text",
      text: [
        "TypeScript:",
        fence("ts", [
          'import { join } from "node:path"',
          "export async function load(dir: string): Promise<number> {",
          "  // read the cache",
          '  const file = Bun.file(join(dir, "cache.json"))',
          "  return (await file.json()).count ?? 0",
          "}",
        ]),
        "Rust:",
        fence("rust", [
          "use std::collections::HashMap;",
          "fn main() {",
          '    let mut map: HashMap<&str, u32> = HashMap::new();',
          '    map.insert("warm", 1); // count',
          '    println!("{}", map.len());',
          "}",
        ]),
        "Python:",
        fence("python", [
          "import os",
          "def load(path: str) -> int:",
          '    """Read the cache."""',
          "    if not os.path.exists(path):",
          "        return None",
          "    return len(open(path).read()) + 1",
        ]),
      ].join("\n\n"),
    }],
    finish: "stop", time: { created: 2_000, completed: 4_000 },
  },
]
const data = [
  { id: "msg_user_1", type: "user", text: "Show the data", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [{
      type: "text",
      text: [
        "JSON:",
        fence("json", ['{"name": "cache", "count": 3, "warm": true, "tags": [null, 1.5]}']),
        "Shell:",
        fence("bash", [
          "#!/usr/bin/env bash",
          "for file in src/*.ts; do",
          '  echo "checking $file" | grep -c cache',
          "done",
          "export MODE=warm",
        ]),
        "Patch:",
        fence("diff", ["--- a/src/a.ts", "+++ b/src/a.ts", "@@ -1,2 +1,2 @@", "-const stale = 1", "+const fresh = 2"]),
        "Plain:",
        fence("text", ["plain words 42"]),
      ].join("\n\n"),
    }],
    finish: "stop", time: { created: 2_000, completed: 4_000 },
  },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript code ${width}x${height}`, () => capture("code", width, height, code, ["Python:", "Build · Test Model"], undefined, undefined, [], 4_000), 60_000)
  test(`transcript data ${width}x${height}`, () => capture("data", width, height, data, ["Plain:", "Build · Test Model"], undefined, undefined, [], 4_000), 60_000)
}

const provider = [
  { id: "msg_user_1", type: "user", text: "Run the provider audit", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model, content: [],
    error: { type: "provider.rate-limit", message: "" }, finish: "error", time: { created: 1_000, completed: 2_000 },
  },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript provider ${width}x${height}`, () => capture("provider", width, height, provider, ["provider error", "rate limit"]), 40_000)
}

const tool = (id: string, name: string, input: Record<string, unknown>, extra: Record<string, unknown> = {}, at = 2_000) => ({
  type: "tool", id, name,
  state: { status: "completed", input, content: [], structured: {}, ...extra },
  time: { created: at, ran: at, completed: at + 300 },
})
const exploring = [
  { id: "msg_user_1", type: "user", text: "Find the cache code", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [
      tool("call_read", "read", { path: "/tmp/ycoding/palette-keyboard/src/cache.ts" }),
      tool("call_glob", "glob", { pattern: "**/*.ts", path: "/tmp/ycoding/palette-keyboard/src" }, { structured: { count: 12 } }, 2_400),
      tool("call_grep", "grep", { pattern: "warmPath" }, { structured: { matches: 3 } }, 2_800),
      { type: "text", text: "Found it." },
      tool("call_grep_2", "grep", { pattern: "coldStart" }, { structured: { matches: 1 } }, 3_200),
      { type: "text", text: "One more." },
      tool("call_fetch", "webfetch", { url: "https://example.com/docs" }, { content: [{ type: "text", text: "line one\nline two" }] }, 3_600),
      tool("call_custom", "project_audit", { scope: "all" }, { content: [{ type: "text", text: "Audit output first\nsecond\nthird\nfourth\nfifth" }] }, 4_000),
      tool("call_fail", "read", { path: "/tmp/ycoding/palette-keyboard/missing.ts" }, { status: "error", error: { type: "tool.failed", message: "File not found" } }, 4_400),
    ],
    finish: "stop", time: { created: 2_000, completed: 5_000 },
  },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript exploring ${width}x${height}`, () => capture("exploring", width, height, exploring, ["Explored — 1 search", "Build · Test Model"]), 40_000)
}
test("transcript ungrouped 110x50", () => capture("ungrouped", 110, 50, exploring, ["Found it.", "Build · Test Model"], { session: { grouping: "none" } }), 40_000)

const usagePatch = ["--- a/src/usage.ts", "+++ b/src/usage.ts", "@@ -1,2 +1,3 @@", " const usage = normalize(raw)", "-const stale = usage.cached", "+const fresh = usage.cacheRead", "+const total = usage.input + fresh"].join("\n")
const editing = [
  { id: "msg_user_1", type: "user", text: "Change the files", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [
      tool("call_write", "write", { path: "/tmp/ycoding/palette-keyboard/src/new.ts", content: "export {}" }),
      tool("call_patch", "apply_patch", { patchText: "*** Begin Patch\n*** Update File: src/a.ts\n*** End Patch" }, { status: "error", error: { type: "tool.failed", message: "Patch did not apply" } }, 2_400),
      tool("call_diff", "edit", { path: "/tmp/ycoding/palette-keyboard/src/usage.ts" }, { content: [{ type: "text", text: usagePatch }] }, 2_800),
      tool("call_edit", "edit", { path: "/tmp/ycoding/palette-keyboard/src/plain.ts" }, {}, 3_200),
    ],
    finish: "stop", time: { created: 2_000, completed: 5_000 },
  },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript editing ${width}x${height}`, () => capture("editing", width, height, editing, ["Edit src/plain.ts", "Build · Test Model"]), 40_000)
}

const started = Date.now() - 9_020_000
const running = [
  { id: "msg_user_1", type: "user", text: "Fix the cache", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [
      { type: "reasoning", text: "**Planning the fix**\n\nLooking at the adapters.", time: { created: started } },
      { type: "tool", id: "call_audit", name: "project_audit", state: { status: "running", input: { scope: "all" }, content: [], structured: {} }, time: { created: started, ran: started } },
      { type: "tool", id: "call_read", name: "read", state: { status: "running", input: { path: "/tmp/ycoding/palette-keyboard/src/a.ts" }, content: [], structured: {} }, time: { created: started, ran: started } },
    ],
    time: { created: started },
  },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript running ${width}x${height}`, () => capture("running", width, height, running, ["Exploring", "2h 30m"], { animations: false }), 40_000)
}

const notices = [
  { id: "msg_user_1", type: "user", text: "Show notices", time: { created: 1, consumed: 2 } },
  { id: "msg_system_1", type: "system", text: "Step limit reached for **build**.", time: { created: 10 } },
  { id: "msg_synthetic_1", type: "synthetic", text: "internal", description: "Shell sh_1 completed with exit 0", metadata: { source: "shell", state: "completed" }, time: { created: 20 } },
  { id: "msg_skill_1", type: "skill", skill: "release", name: "release", text: "Skill body", time: { created: 30 } },
  { id: "msg_agent_1", type: "agent-switched", agent: "plan", time: { created: 40 } },
  { id: "msg_model_1", type: "model-switched", model: { providerID: "test", id: "test-model" }, time: { created: 50 } },
  { id: "msg_shell_1", type: "shell", shellID: "sh_1", command: "bun test", status: "exited", exit: 1, output: { output: "1 fail\nsee log", cursor: 14, size: 14, truncated: false }, time: { created: 60, completed: 1_060 } },
  { id: "msg_user_2", type: "user", text: "Done", time: { created: 90, consumed: 91 } },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript notices ${width}x${height}`, () => capture("notices", width, height, notices, ["Done", "$ bun test"]), 40_000)
}

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript history ${width}x${height}`, () => capture("history", width, height, chat, ["Thanks", "buffered call"], undefined, "cursor_older"), 40_000)
}

const renderers = [
  { id: "msg_user_1", type: "user", text: "Ask and run", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [
      tool("call_question", "question", { questions: [{ question: "Which cache layer?", header: "Cache", options: [{ label: "Warm" }, { label: "Cold" }] }, { question: "Run the suite?", header: "Tests", options: [{ label: "Yes" }] }] }, { structured: { answers: [["Warm"], []] } }),
      tool("call_ask", "question", { questions: [{ question: "Retry?" }] }, {}, 2_200),
      tool("call_todo", "todowrite", { todos: [{ content: "Normalise cache", status: "completed" }] }, {}, 2_400),
      tool("call_exec", "execute", { code: "await read()" }, { structured: { toolCalls: [{ tool: "read", status: "completed", input: { path: "src/a.ts" } }, { tool: "grep", status: "error", input: { pattern: "warm" } }] }, content: [{ type: "text", text: "Read 1 file" }] }, 2_600),
      tool("call_test", "bash", { command: "bun test" }, { content: [{ type: "text", text: "12 pass 1 fail\nRan 13 tests" }] }, 2_800),
      tool("call_types", "bash", { command: "bun typecheck" }, { content: [{ type: "text", text: "Found 2 errors" }] }, 3_000),
      tool("call_clean", "bash", { command: "bun lint" }, { content: [{ type: "text", text: "0 errors" }] }, 3_200),
    ],
    finish: "stop", time: { created: 2_000, completed: 5_000 },
  },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript renderers ${width}x${height}`, () => capture("renderers", width, height, renderers, ["bun lint", "Build · Test Model"]), 40_000)
}

const expanding = [
  { id: "msg_user_1", type: "user", text: "Change usage", time: { created: 1, consumed: 2 } },
  {
    id: "msg_assistant_1", type: "assistant", agent: "build", model,
    content: [
      tool("call_diff", "edit", { path: "/tmp/ycoding/palette-keyboard/src/usage.ts" }, { content: [{ type: "text", text: usagePatch }] }),
      tool("call_fetch", "webfetch", { url: "https://example.com/docs" }, { content: [{ type: "text", text: "Fetched first\nsecond\nthird\nfourth\nfifth" }] }, 2_400),
    ],
    finish: "stop", time: { created: 2_000, completed: 5_000 },
  },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript expanded ${width}x${height}`, () => capture("expanded", width, height, expanding, ["src/usage.ts", "Build · Test Model"], undefined, undefined, ["+ src/usage.ts", "+ Fetched first"]), 40_000)
  test(`transcript collapsed ${width}x${height}`, () => capture("collapsed", width, height, expanding, ["src/usage.ts", "Build · Test Model"], undefined, undefined, ["- Edited 1 file"]), 40_000)
}

const compactions = [
  { id: "msg_user_1", type: "user", text: "Compact it", time: { created: 1, consumed: 2 } },
  { id: "msg_compaction_1", type: "compaction", reason: "manual", status: "completed", summary: "Summary", recent: "", messages: 12, tokens: { input: 1_200, output: 300, reasoning: 0, cache: { read: 40, write: 0 } }, time: { created: 10, completed: 20 } },
  { id: "msg_compaction_2", type: "compaction", reason: "auto", status: "failed", error: { type: "aborted", message: "Compaction interrupted" }, time: { created: 30, completed: 40 } },
  { id: "msg_compaction_3", type: "compaction", reason: "auto", status: "failed", error: { type: "provider.internal", message: "boom" }, time: { created: 50, completed: 60 } },
  { id: "msg_compaction_4", type: "compaction", reason: "auto", status: "running", summary: "", recent: "", time: { created: 70 } },
  { id: "msg_user_2", type: "user", text: "After", time: { created: 90, consumed: 91 } },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript compaction ${width}x${height}`, () => capture("compaction", width, height, compactions, ["After", "Compaction"], { animations: false }), 40_000)
}

const settled = [
  { id: "msg_user_0", type: "user", text: "Earlier work", time: { created: 1, consumed: 2 } },
  { id: "msg_compaction_1", type: "compaction", jobID: "cmp_1", trigger: "manual", status: "completed", revision: 1, boundary: { messageID: "msg_user_0", seq: 1 }, metrics: { excludedMessages: 12, excludedParts: 30, inputTokens: 48_000, retainedTokens: 12_000 }, time: { created: 1_700_000_000_000 } },
  { id: "msg_user_1", type: "user", text: "After compaction", time: { created: 1_700_000_100_000, consumed: 1_700_000_100_001 } },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript compacted ${width}x${height}`, () => capture("compacted", width, height, settled, ["After compaction", "reduction"]), 40_000)
}

const compacting = [
  { id: "msg_user_1", type: "user", text: "Long work", time: { created: 1, consumed: 2 } },
  { id: "msg_compaction_1", type: "compaction", jobID: "cmp_2", trigger: "advised", status: "running", time: { created: 10 } },
  { id: "msg_user_2", type: "user", text: "Queued after", time: { created: 20, consumed: 21 } },
]
for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript compacting ${width}x${height}`, () => capture("compacting", width, height, compacting, ["Queued after", "compacting"], { animations: false }), 40_000)
}

for (const [width, height] of [[110, 50], [80, 24]]) {
  test(`transcript reasoning hidden ${width}x${height}`, () => capture("reasoning-hidden", width, height, reasoning, ["warm path is skipped"], { session: { thinking: "hide" } }), 40_000)
  test(`transcript edges hidden ${width}x${height}`, () => capture("edges-hidden", width, height, edges, ["Short"], { session: { thinking: "hide" } }), 40_000)
}
