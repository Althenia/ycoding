// Local stand-in for the CLI wire used by an installed official Agent SDK.
import assert from "node:assert/strict";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";

const args = process.argv.slice(2);
const directory = process.env.CLAUDE_CONFIG_DIR;
assert.equal(process.env.ANTHROPIC_API_KEY, undefined);
assert.equal(process.cwd(), directory);
const send = value => process.stdout.write(JSON.stringify(value) + "\n");
const localValue = (name, defaults) => existsSync(join(directory, name))
  ? readFileSync(join(directory, name), "utf8").trim() : defaults;
const version = localValue("version", "2.1.334");
if (args[0] === "--version") {
  console.log(version + " (Claude Code)");
} else if (args[2] === "auth" && args[3] === "login") {
  assert.deepEqual(args, ["--setting-sources", "", "auth", "login", "--claudeai"]);
  assert.equal(process.env.CLAUDE_CODE_FULL_SIGN_IN_LINK, "1");
  console.log("Sign in at:\nhttps://claude.com/cai/oauth/authorize?state=fixture");
  for await (const code of createInterface({ input: process.stdin })) {
    assert.ok(code === "one#fixture" || code === "two#fixture");
    writeFileSync(join(directory, "account-label"), code.split("#")[0]);
    process.exit(0);
  }
} else if (args[0] === "--setting-sources") {
  assert.deepEqual(args, ["--setting-sources", "", "auth", "status"]);
  const loggedIn = process.env.CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST === undefined &&
    existsSync(join(directory, "account-label")) && !existsSync(join(directory, "signed-out"));
  send({
    configDirectory: directory.normalize("NFC"),
    authMethod: localValue("auth-method", loggedIn ? "claude.ai" : "none"),
    apiProvider: localValue("api-provider", "firstParty"),
    loggedIn,
  });
  process.exitCode = loggedIn ? 0 : 1;
} else {
  assert.ok(args.includes("--print"));
  assert.ok(!args.includes("--bare"));
  assert.ok(args.includes("--no-session-persistence"));
  assert.ok(args.includes("--strict-mcp-config"));
  assert.ok(args.includes("--disable-slash-commands"));
  assert.equal(process.env.ANTHROPIC_API_KEY, undefined);
  const suffix = readFileSync(join(directory, "account-label"), "utf8");
  const resolved = "fixture-" + suffix;
  const budget = args.includes("--model=budget") && suffix === "one";
  const selected = args.find(arg => arg.startsWith("--model="))?.slice(8);
  const named = selected === "haiku" || selected === "sonnet";
  const resolve = value => value === "budget" ? "claude-budget"
    : value === "haiku" || value === "sonnet" ? `claude-${value}-5-5` : resolved;
  const model = resolve(selected);
  let activeModel = model;
  let toolHook;
  let echo;
  let toolsRequested = false;
  let nextMessage = 0;
  let messageId;
  const usage = { input_tokens: 2, output_tokens: 1, cache_creation_input_tokens: 3, cache_read_input_tokens: 5 };
  const toolIds = ["fixture-tool-0", "fixture-tool-1"];
  const toolInput = { value: "fixture-value" };
  const toolResult = [];
  const request = (id, request) => send({ type: "control_request", request_id: id, request });
  const mcp = (id, method, params) => request(id, {
    subtype: "mcp_message", server_name: "ycoding", message: { jsonrpc: "2.0", id, method, params },
  });
  const event = event => send({ type: "stream_event", uuid: "stream", session_id: "session", parent_tool_use_id: null, event });
  const start = served => {
    messageId = `message-${nextMessage++}`;
    event({ type: "message_start", message: { id: messageId, model: served, usage } });
  };
  const assistant = (served, content, index) => send({
    type: "assistant", uuid: `${messageId}-${index}`, session_id: "session", parent_tool_use_id: null,
    message: { id: messageId, model: served, role: "assistant", content, usage },
  });
  const stop = reason => {
    event({ type: "message_delta", delta: { stop_reason: reason }, usage: { output_tokens: 4 } });
    event({ type: "message_stop" });
  };
  const hook = i => request(`fixture-hook-${i}`, { subtype: "hook_callback", callback_id: toolHook,
    tool_use_id: toolIds[i], input: { hook_event_name: "PreToolUse",
      tool_name: "mcp__ycoding__" + echo.name, tool_use_id: toolIds[i], tool_input: toolInput } });
  const finish = (served, text) => {
    const result = JSON.parse(localValue("turn-result", "{}"));
    start(served);
    event({ type: "content_block_start", index: 0, content_block: { type: "thinking", thinking: "" } });
    event({ type: "content_block_delta", index: 0, delta: { type: "thinking_delta", thinking: "fixture reasoning" } });
    assistant(served, [{ type: "thinking", thinking: "fixture reasoning" }], 0);
    event({ type: "content_block_stop", index: 0 });
    event({ type: "content_block_start", index: 1, content_block: { type: "text", text: "" } });
    event({ type: "content_block_delta", index: 1, delta: { type: "text_delta", text } });
    assistant(served, [{ type: "text", text }], 1);
    event({ type: "content_block_stop", index: 1 });
    stop(result.streamStop ?? "end_turn");
    send({ type: "result", uuid: "result", session_id: "session", subtype: "success", is_error: false,
      num_turns: 1, result: text, stop_reason: "end_turn",
      modelUsage: { [served]: {}, ...(named ? { "claude-haiku-4-5-20251001": {} } : {}) },
      usage: { input_tokens: 90, output_tokens: 80 }, ...result.receipt });
  };
  for await (const input of createInterface({ input: process.stdin })) {
    const message = JSON.parse(input);
    if (message.type === "control_response") {
      const { request_id, subtype, response } = message.response;
      assert.equal(subtype, "success");
      if (request_id === "fixture-mcp-init") {
        assert.ok(response.mcp_response.result.protocolVersion);
        request("fixture-mcp-ack", { subtype: "mcp_message", server_name: "ycoding",
          message: { jsonrpc: "2.0", method: "notifications/initialized" } });
        mcp("fixture-mcp-list", "tools/list", {});
      } else if (request_id === "fixture-mcp-list") {
        const tools = response.mcp_response.result.tools;
        echo = tools.find(tool => tool.description === "echo: Fixture echo");
        assert.ok(echo);
        assert.deepEqual(echo.inputSchema, { type: "object", properties: { value: { type: "string" } } });
        for (const [name, keyword] of [["browser", "anyOf"], ["memory", "oneOf"]]) {
          const tool = tools.find(tool => tool.description.startsWith(name + ": "));
          assert.ok(tool, name);
          const schema = tool.inputSchema;
          assert.equal(schema.type, "object", name);
          for (const root of ["anyOf", "oneOf", "allOf"]) assert.ok(!(root in schema), name);
          const definition = schema.$ref?.replace("#/$defs/", "");
          assert.ok(schema.$defs?.[definition]?.[keyword]?.length > 1, name);
        }
        start(model);
        const parts = toolIds.map(id => ({ type: "tool_use", id, name: "mcp__ycoding__" + echo.name, input: toolInput }));
        for (const [index, part] of parts.entries()) {
          event({ type: "content_block_start", index, content_block: { ...part, input: {} } });
          event({ type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: '{"value":' } });
        }
        for (const [index, part] of parts.entries()) {
          event({ type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: '"fixture-value"}' } });
          assistant(model, [part], index);
          if (index === 0) assistant(model, [part], index);
          event({ type: "content_block_stop", index });
        }
        stop("tool_use");
        hook(1);
      } else if (request_id.startsWith("fixture-hook-")) {
        const index = Number(request_id.at(-1));
        mcp(`fixture-tool-call-${index}`, "tools/call", { name: echo.name, arguments: toolInput,
          _meta: { "claudecode/toolUseId": toolIds[index] } });
      } else if (request_id.startsWith("fixture-tool-call-")) {
        const result = response.mcp_response.result;
        toolResult.push(result);
        if (request_id.endsWith("1")) hook(0);
        else {
          writeFileSync(join(directory, "tool-result"), JSON.stringify(toolResult));
          finish(model, "tool result received");
        }
      } else {
        assert.equal(request_id, "fixture-mcp-ack");
      }
    } else if (message.type === "control_request") {
      if (message.request.subtype !== "initialize") {
        assert.ok(["set_model", "get_context_usage", "interrupt"].includes(message.request.subtype));
        if (message.request.subtype === "set_model") activeModel = resolve(message.request.model);
        send({ type: "control_response", response: {
          subtype: "success", request_id: message.request_id,
          response: message.request.subtype === "get_context_usage"
            ? { rawMaxTokens: 100000, model: localValue("context-model", activeModel) } : {},
        } });
        continue;
      }
      toolHook = message.request.hooks?.PreToolUse?.[0]?.hookCallbackIds?.[0];
      send({ type: "control_response", response: {
        subtype: "success", request_id: message.request_id, response: {
          commands: [], agents: [], output_style: "default", available_output_styles: [],
          claude_code_version: localValue("observed-version", version), hooks_applied: true, hook_on_failure_supported: true,
          account: process.env.CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST !== undefined
            ? { apiProvider: "firstParty", tokenSource: "none" }
            : JSON.parse(localValue("account-receipt", '{"apiProvider":"firstParty","subscriptionType":"Claude Max"}')),
          models: [
            { value: "default", displayName: "Default" },
            { value: "fixture", displayName: suffix, resolvedModel: resolved,
              supportedEffortLevels: [suffix === "one" ? "high" : "low"] },
            { value: resolved, displayName: resolved },
            ...["haiku", "sonnet"].map(value => ({ value, displayName: value === "haiku" ? "Claude Haiku 5.5" : "Sonnet 5.5",
              resolvedModel: `claude-${value}-5-5`, supportsEffort: true,
              supportedEffortLevels: ["low", "medium", "high", "xhigh", "max"] })),
            ...(suffix === "one" ? [{ value: "budget", displayName: "Budget",
              resolvedModel: "claude-budget", supportedEffortLevels: ["high"] }] : []),
          ],
        },
      } });
    } else {
      assert.equal(message.type, "user");
      assert.equal(message.client_composed, true);
      assert.ok(budget || named || selected === "fixture");
      assert.equal(args.find(arg => arg.startsWith("--effort=")),
        "--effort=" + (selected === "haiku" ? "low" : selected === "sonnet" || suffix === "one" ? "high" : "low"));
      send({ type: "system", subtype: "init", uuid: "init", session_id: "session", cwd: directory,
        claude_code_version: version, model, apiKeySource: "none", permissionMode: "dontAsk",
        tools: toolHook ? ["mcp__ycoding__tool_0"] : [], mcp_servers: [] });
      writeFileSync(join(directory, "prompt"), message.message.content);
      writeFileSync(join(directory, "pid"), String(process.pid));
      const failure = JSON.parse(localValue("assistant-error", "null"));
      if (failure) {
        const { text = "fixture-private-provider-detail", ...fields } = failure;
        send({ type: "assistant", uuid: "assistant", session_id: "session", parent_tool_use_id: null,
          ...fields, message: { model: "<synthetic>", role: "assistant",
            content: [{ type: "text", text }] } });
        continue;
      }
      if (existsSync(join(directory, "hold"))) {
        start(model);
        event({ type: "content_block_start", index: 0, content_block: { type: "text", text: "" } });
        event({ type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "partial" } });
        continue;
      }
      if (existsSync(join(directory, "use-tool")) && !toolsRequested) {
        assert.ok(toolHook);
        toolsRequested = true;
        mcp("fixture-mcp-init", "initialize", {
          protocolVersion: "2024-11-05", capabilities: {}, clientInfo: { name: "fixture-cli", version: "1" },
        });
        continue;
      }
      const served = existsSync(join(directory, "fallback")) ? "fixture-fallback" : model;
      finish(served, suffix);
    }
  }
}
