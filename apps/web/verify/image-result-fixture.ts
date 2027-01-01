export async function imageFixture(mode: "direct" | "edit" | "running" | "invalid" | "failed" | "dimensions" = "direct") {
  const data = new Uint8Array(await Bun.file(new URL("../public/icons/icon-512.png", import.meta.url)).arrayBuffer())
  const digest = new Bun.CryptoHasher("sha256").update(data).digest("hex")
  const uri = `ycoding-attachment://sha256/${digest}`
  const name = "paper-study.png"
  const image = {
    uri: mode === "invalid" ? "https://invalid.example/private-link" : uri,
    file: { name, mime: "image/png", content: { type: "managed", bytes: data.length, digest, path: `attachments/sha256/${digest.slice(0, 2)}/${digest}` } },
    width: mode === "dimensions" ? 256 : 512, height: 512, transparent: true,
    operation: mode === "edit" ? "edit" : "generate", provider: mode === "edit" ? "nano_banana" : "gpt_image",
  }
  const running = mode === "running"
  const nested = mode === "edit"
  const input = { prompt: "private-brief", provider: image.provider, operation: image.operation }
  const structured = nested ? { toolCalls: [{ name: "image_gen", tool: "image_gen", status: "completed", id: "private-leaf", index: 0, input, structured: { image, export: "saved" } }] } : { image, export: "failed" }
  const time = { created: 3, ...(running ? {} : { completed: 5 }) }
  const tool = {
    type: "tool", id: "private-call", name: nested ? "execute" : "image_gen", executed: false, time: { ...time, ran: 4 },
    state: { input: nested ? { code: "private-script" } : input, structured, content: [{ type: "text", text: "private-receipt" }],
      status: running ? "running" : mode === "failed" ? "error" : "completed",
      ...(mode === "failed" ? { error: { type: "tool.execution", message: "Cancelled" } } : {}),
    },
  }
  const save = { operation: "save", references: [{ role: "target", attachmentURI: uri }], savePath: "private-path/file.png" }
  const saved = { export: "saved" }
  const saveTool = { ...tool, id: "save", state: { ...tool.state, input: nested ? { code: "private-script" } : save,
    structured: nested ? { toolCalls: [{ name: "image_gen", tool: "image_gen", status: "completed", id: "private-save", index: 0, input: save, structured: saved }] } : saved } }
  const quotaTool = { ...tool, id: "quota", name: "image_gen", state: { status: "error", input: { ...input, provider: "nano_banana" }, content: [], structured: {},
    error: { type: "tool", message: "Nano Banana via Antigravity CLI: rate_limit. No verified image. Do not repeat an uncertain dispatch." } } }
  const saves = [{ id: "msg_save", type: "assistant", agent: "god", model: { providerID: "openai", id: "gpt-5" }, time, content: [saveTool, quotaTool] }]
  return { data, digest, name, uri, saves, messages: [
    { id: "msg_request", type: "user", text: "Make an icon study.", time: { created: 1, consumed: 2 } },
    { id: "msg_result", type: "assistant", agent: "god", model: { providerID: "openai", id: "gpt-5" }, time, content: [tool] },
  ] }
}
