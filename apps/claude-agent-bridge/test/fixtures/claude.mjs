#!/usr/bin/env node
import { createInterface } from "node:readline"

const model = "claude-haiku-5-5"
const args = process.argv.slice(2)
const flag = (name) => args.find((arg) => arg.startsWith(name + "="))?.slice(name.length + 1)
const id = flag("--session-id")
const mode = flag("--permission-mode")
const modelSelected = flag("--model") !== undefined
if (mode !== "dontAsk" || !args.includes("--strict-mcp-config") || (modelSelected && flag("--model") !== model))
  process.exit(2)
const send = (value) => process.stdout.write(JSON.stringify(value) + "\n")
const emit = (value) => send({ ...value, session_id: id })
const usage = { input_tokens: 7, cache_creation_input_tokens: 2, cache_read_input_tokens: 3, output_tokens: 4 }
for await (const line of createInterface({ input: process.stdin })) {
  const value = JSON.parse(line)
  if (value.type === "control_request") {
    const response = (() => {
      switch (value.request.subtype) {
        case "initialize":
          return {
            commands: [],
            agents: [],
            output_style: "default",
            available_output_styles: [],
            account: { apiProvider: "firstParty", subscriptionType: "Claude Team", email: "private@example.invalid" },
            models: [
              { value: "haiku", resolvedModel: model, displayName: "Claude Haiku 5.5", supportedEffortLevels: ["low"] },
            ],
            claude_code_version: "2.1.335",
            hooks_applied: true,
            hook_on_failure_supported: true,
          }
        case "get_context_usage":
          if (!modelSelected || value.request.detail !== "summary") process.exit(3)
          return { model }
        case "interrupt":
          return {}
        default:
          process.exit(4)
      }
    })()
    send({ type: "control_response", response: { subtype: "success", request_id: value.request_id, response } })
    continue
  }
  if (!modelSelected || value.type !== "user" || value.message.content !== "synthetic prompt") process.exit(5)
  emit({
    type: "system",
    subtype: "init",
    model,
    tools: [],
    permissionMode: mode,
    apiKeySource: "none",
    claude_code_version: "2.1.335",
  })
  emit({
    type: "assistant",
    parent_tool_use_id: null,
    message: {
      id: "msg_synthetic",
      model,
      content: [{ type: "text", text: "synthetic reply" }],
      usage,
      stop_reason: "end_turn",
    },
  })
  emit({ type: "result", subtype: "success", is_error: false, stop_reason: "end_turn", usage })
}
