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
  let toolsRequested = false;
  const toolId = "fixture-tool";
  const toolInput = { value: "fixture-value" };
  const request = (id, request) => send({ type: "control_request", request_id: id, request });
  const mcp = (id, method, params) => request(id, {
    subtype: "mcp_message", server_name: "ycoding", message: { jsonrpc: "2.0", id, method, params },
  });
  const event = event => send({ type: "stream_event", uuid: "stream", session_id: "session", parent_tool_use_id: null, event });
  const assistant = (served, content) => send({
    type: "assistant", uuid: "assistant", session_id: "session", parent_tool_use_id: null,
    message: { model: served, role: "assistant", content },
  });
  const finish = (served, text) => {
    const result = JSON.parse(localValue("turn-result", "{}"));
    event({ type: "message_start", message: { model: served } });
    event({ type: "content_block_delta", index: 0, delta: { type: "text_delta", text } });
    assistant(served, [{ type: "text", text }]);
    if (result.streamStop) event({ type: "message_delta", delta: { stop_reason: result.streamStop } });
    event({ type: "message_stop" });
    send({ type: "result", uuid: "result", session_id: "session", subtype: "success", is_error: false,
      num_turns: 1, result: text, stop_reason: "end_turn",
      modelUsage: { [served]: {}, ...(named ? { "claude-haiku-4-5-20251001": {} } : {}) },
      usage: { input_tokens: 2, output_tokens: 1 }, ...result.receipt });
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
        assert.equal(response.mcp_response.result.tools[0].name, "tool_0");
        event({ type: "message_start", message: { model } });
        event({ type: "message_stop" });
        assistant(model, [{ type: "tool_use", id: toolId, name: "mcp__ycoding__tool_0", input: toolInput }]);
        request("fixture-hook", { subtype: "hook_callback", callback_id: toolHook,
          tool_use_id: toolId, input: { hook_event_name: "PreToolUse",
            tool_name: "mcp__ycoding__tool_0", tool_use_id: toolId, tool_input: toolInput } });
      } else if (request_id === "fixture-hook") {
        mcp("fixture-tool-call", "tools/call", { name: "tool_0", arguments: toolInput });
      } else if (request_id === "fixture-tool-call") {
        const result = response.mcp_response.result;
        writeFileSync(join(directory, "tool-result"), JSON.stringify(result));
        finish(model, "tool result received");
      } else {
        assert.equal(request_id, "fixture-mcp-ack");
      }
    } else if (message.type === "control_request") {
      if (message.request.subtype !== "initialize") {
        assert.ok(["set_model", "get_context_usage"].includes(message.request.subtype));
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
        send({ type: "assistant", uuid: "assistant", session_id: "session", parent_tool_use_id: null,
          ...failure, message: { model: "<synthetic>", role: "assistant",
            content: [{ type: "text", text: "fixture-private-provider-detail" }] } });
        continue;
      }
      if (existsSync(join(directory, "hold"))) {
        event({ type: "message_start", message: { model } });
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
