// The official Agent SDK owns Claude Code's process and wire protocol.
import { readFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { randomUUID } from "node:crypto";

const reader = createInterface({ input: process.stdin });
const lines = reader[Symbol.asyncIterator]();
const send = value => process.stdout.write(JSON.stringify(value) + "\n");
const receive = async () => {
  const { done, value } = await lines.next();
  return done ? null : JSON.parse(value);
};
let phase = "sdk-load";
class AgentFault extends Error {}

function providerFault(message) {
  switch (message.error) {
    case "authentication_failed":
    case "cloud_credential_error": return "turn-auth";
    case "oauth_org_not_allowed":
    case "account_on_hold":
    case "verification_required":
    case "billing_error": return "turn-account";
    case "model_not_found": return "model-capability";
    case "rate_limit": return "turn-rate-limit";
    case "overloaded":
    case "server_error": return "turn-provider";
  }
  if (message.api_error === "effort_requires_thinking") return "turn-effort";
  if (message.api_error === "prompt_too_long" || message.terminal_reason === "prompt_too_long") return "turn-context";
  const status = message.api_error_status;
  if (status === 401) return "turn-auth";
  if (status === 402 || status === 403) return "turn-account";
  if (status === 404) return "model-capability";
  if (status === 429) return "turn-rate-limit";
  if (status >= 500 && status < 600) return "turn-provider";
  if (status === 400 || status === 413 || status === 422 || message.error === "invalid_request" ||
      message.api_error_type === "invalid_request_error") return "turn-request";
  if (message.terminal_reason === "turn_setup_failed") return "turn-setup";
  return "turn-result";
}

function canonical(value) {
  if (Array.isArray(value)) return "[" + value.map(canonical).join(",") + "]";
  if (value !== null && typeof value === "object") {
    return "{" + Object.keys(value).sort().map(key => JSON.stringify(key) + ":" + canonical(value[key])).join(",") + "}";
  }
  return JSON.stringify(value);
}

async function run(input) {
  const packageFile = join(input.sdk, "package.json");
  const sdk = JSON.parse(readFileSync(packageFile, "utf8"));
  const version = /^0\.(\d+)\.(\d+)$/.exec(sdk.version);
  if (sdk.name !== "@anthropic-ai/claude-agent-sdk" || !version ||
      (Number(version[1]) < 3 || (Number(version[1]) === 3 && Number(version[2]) < 280))) {
    throw new AgentFault("sdk-version");
  }
  const { query } = await import(pathToFileURL(join(input.sdk, sdk.exports["./core"].default)).href);

  let writer;
  const prompt = new ReadableStream({ start(controller) { writer = controller; } });
  const tools = new Map();
  const pending = new Map();
  const byName = new Map();
  const registrations = new Map();
  const prefix = "mcp__ycoding__";
  let server;
  let hooks;
  if (input.tools?.length) {
    phase = "sdk-mcp";
    const require = createRequire(packageFile);
    const { Server } = await import(pathToFileURL(require.resolve("@modelcontextprotocol/sdk/server/index.js")).href);
    const { ListToolsRequestSchema, CallToolRequestSchema } =
      await import(pathToFileURL(require.resolve("@modelcontextprotocol/sdk/types.js")).href);
    const instance = new Server({ name: "ycoding", version: "1" }, { capabilities: { tools: {} } });
    const definitions = input.tools.map((tool, index) => {
      const name = "tool_" + index;
      tools.set(prefix + name, tool.name);
      return {
        name, description: tool.name + ": " + tool.description,
        inputSchema: tool.inputSchema, annotations: { readOnlyHint: false },
        _meta: { "anthropic/alwaysLoad": true },
      };
    });
    instance.setRequestHandler(ListToolsRequestSchema, async () => ({ tools: definitions }));
    instance.setRequestHandler(CallToolRequestSchema, async ({ params }) => {
      const name = prefix + params.name;
      const waiting = byName.get(name) ?? [];
      const index = waiting.findIndex(id => canonical(pending.get(id).input) === canonical(params.arguments ?? {}));
      const call = index < 0 ? undefined : pending.get(waiting.splice(index, 1)[0]);
      if (!call || !tools.has(name) || call.name !== name) {
        return { content: [{ type: "text", text: "Unbound tool call" }], isError: true };
      }
      return call.result;
    });
    server = { type: "sdk", name: "ycoding", instance };
  }

  if (input.turn) {
    hooks = {
      PreModelSwitch: [{ onFailure: "block", hooks: [async () => ({
        hookSpecificOutput: { hookEventName: "PreModelSwitch", permissionDecision: "deny",
          permissionDecisionReason: "Model selection belongs to YCoding" },
      })] }],
      PreToolUse: [{ onFailure: "block", hooks: [async event => {
      if (!tools.has(event.tool_name)) {
        return { hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: "deny",
          permissionDecisionReason: "Only tools registered by YCoding are available" } };
      }
      if (!pending.has(event.tool_use_id)) {
        let complete;
        const result = new Promise(resolve => { complete = resolve; });
        pending.set(event.tool_use_id, { name: event.tool_name, input: event.tool_input, result, complete });
        const queue = byName.get(event.tool_name) ?? [];
        queue.push(event.tool_use_id);
        byName.set(event.tool_name, queue);
        registrations.get(event.tool_use_id)?.();
      }
      return {};
    }] }] };
  }

  phase = "cli-start";
  const session = query({
    prompt,
    options: {
      pathToClaudeCodeExecutable: input.claude,
      cwd: input.directory,
      env: {
        CLAUDE_CONFIG_DIR: input.directory,
        CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1",
        ...(input.outputTokens ? { CLAUDE_CODE_MAX_OUTPUT_TOKENS: input.outputTokens } : {}),
      },
      persistSession: false,
      settingSources: [],
      strictMcpConfig: true,
      tools: [],
      skills: [],
      ...(server ? {
        mcpServers: { ycoding: server }, allowedTools: [prefix + "*"],
      } : { disallowedTools: ["*"] }),
      permissionMode: "dontAsk",
      hooks,
      settings: { disableAllHooks: true, fallbackModel: [], disableClaudeAiConnectors: true },
      extraArgs: { print: null, "disable-slash-commands": null },
      verbatimPrompts: true,
      includePartialMessages: Boolean(input.turn),
      ...(input.model === undefined ? {} : { model: input.model }),
      ...(input.effort === undefined ? {} : { effort: input.effort }),
      ...(input.system === undefined ? {} : { systemPrompt: input.system }),
    },
  });

  try {
    const init = await session.initializationResult();
    if (init.claude_code_version !== input.version) throw new AgentFault("cli-version");
    if (hooks && (init.hooks_applied !== true || init.hook_on_failure_supported !== true)) {
      throw new AgentFault("cli-hooks");
    }
    phase = "session-account";
    const account = await session.accountInfo();
    const subscription = account?.tokenSource === "claude.ai" ||
      (account?.tokenSource === undefined && account?.apiProvider === "firstParty" &&
        typeof account.subscriptionType === "string" && /^Claude [\p{L}\p{N}](?:[\p{L}\p{N} .+-]{0,38}[\p{L}\p{N}+])?$/u.test(account.subscriptionType) &&
        account.subscriptionType !== "Claude API");
    if (!subscription || (account.apiProvider !== undefined && account.apiProvider !== "firstParty") ||
        account.apiKeySource !== undefined) {
      throw new AgentFault("session-account");
    }
    phase = "model-capability";
    const models = (await session.supportedModels()).filter(model => model.value !== "default").map(model => ({
      id: model.value, name: model.displayName, resolved: model.resolvedModel ?? model.value,
      efforts: model.supportsEffort === false ? [] : model.supportedEffortLevels ?? [],
    }));
    async function contextWindow(expected) {
      const { model, rawMaxTokens } = await session.getContextUsage({ detail: "summary" });
      return model === expected && Number.isSafeInteger(rawMaxTokens) && rawMaxTokens > 0
        ? rawMaxTokens : null;
    }
    if (input.model === undefined) {
      const available = [];
      for (const model of models) {
        try {
          await session.setModel(model.id);
        } catch { continue; }
        const context = await contextWindow(model.resolved).catch(() => null);
        if (context !== null) available.push({ ...model, context });
      }
      send({ models: available });
      return;
    }

    const matches = models.filter(model => model.id === input.model);
    if (matches.length !== 1 || matches[0].resolved !== input.resolved ||
        (input.effort !== undefined && !matches[0].efforts.includes(input.effort))) {
      throw new AgentFault("model-capability");
    }
    const expected = matches[0].resolved;
    if (!input.turn) {
      if (await contextWindow(expected) === null) throw new AgentFault("model-capability");
      send({ ready: true });
      return;
    }

    let turn = input.turn;
    let completeText = "";
    let streamedText = "";
    let active = false;
    let calls = [];
    let seenAssistant = false;
    let streamStopped = false;
    let streamStopReason;
    async function begin(promptText) {
      phase = "model-capability";
      if (await contextWindow(expected) === null) throw new AgentFault("model-capability");
      phase = "turn-stream";
      writer.enqueue({
        type: "user", uuid: randomUUID(), session_id: "", parent_tool_use_id: null,
        message: { role: "user", content: promptText },
      });
    }
    await begin(turn.prompt);
    for await (const message of session) {
      if (message.type === "system") {
        if (["model_refusal_fallback", "model_fallback", "model_consent_fallback", "model_changed"].includes(message.subtype)) {
          throw new AgentFault("model-changed");
        }
        if (message.subtype === "init") {
          if (message.claude_code_version !== input.version) throw new AgentFault("cli-version");
          if (message.model !== expected && message.model !== input.model) throw new AgentFault("model-changed");
          if (message.apiKeySource !== "none") throw new AgentFault("session-account");
          if (message.permissionMode !== "dontAsk") throw new AgentFault("cli-hooks");
        }
      }
      if (message.parent_tool_use_id) throw new AgentFault("turn-tool");
      if (message.type === "stream_event") {
        const event = message.event;
        if (event.type === "message_start") {
          if (event.message.model !== expected) throw new AgentFault("model-changed");
          active = true;
          streamStopped = false;
          streamStopReason = undefined;
        }
        if (event.type === "content_block_delta" && event.delta.type === "text_delta") {
          if (!active) throw new AgentFault("turn-stream");
          streamedText += event.delta.text;
          send({ delta: event.delta.text });
        }
        if (event.type === "message_delta" && typeof event.delta.stop_reason === "string") {
          streamStopReason = event.delta.stop_reason;
        }
        if (event.type === "message_stop") streamStopped = true;
      }
      if (message.type === "assistant") {
        if (message.error || message.is_api_error_message === true) throw new AgentFault(providerFault(message));
        if (message.aborted) throw new AgentFault("turn-stream");
        if (message.message.model !== expected) throw new AgentFault("model-changed");
        for (const part of message.message.content) {
          if (part.type === "text") completeText += part.text;
          else if (part.type === "tool_use" && tools.has(part.name)) {
            calls.push({ id: part.id, name: tools.get(part.name), input: part.input });
          } else if (!["thinking", "redacted_thinking"].includes(part.type)) {
            throw new AgentFault("turn-tool");
          }
        }
        seenAssistant = true;
      }
      if (streamStopped && calls.length > 0) {
        for (const call of calls) {
          if (!pending.has(call.id)) {
            await new Promise((resolve, reject) => {
              const timer = setTimeout(() => reject(new AgentFault("turn-tool")), 5000);
              registrations.set(call.id, () => { clearTimeout(timer); resolve(); });
            });
            registrations.delete(call.id);
          }
          const waiting = pending.get(call.id);
          if (tools.get(waiting.name) !== call.name ||
              canonical(waiting.input) !== canonical(call.input)) throw new AgentFault("turn-tool");
        }
        if (streamedText && streamedText !== completeText) throw new AgentFault("turn-stream");
        send({ stop: "tool_use", text: completeText, calls });
        turn = await receive();
        if (turn === null) return;
        const results = new Map(turn.results.map(result => [result.id, result]));
        if (results.size !== calls.length) throw new AgentFault("turn-tool");
        for (const call of calls) {
          const result = results.get(call.id);
          if (!result || result.name !== call.name) throw new AgentFault("turn-tool");
          pending.get(call.id).complete({ content: [{ type: "text", text: result.text }], isError: result.error });
        }
        calls = [];
        completeText = "";
        streamedText = "";
        active = false;
        seenAssistant = false;
        streamStopped = false;
        streamStopReason = undefined;
      }
      if (message.type !== "result") continue;
      if (message.is_error || message.subtype !== "success") throw new AgentFault(providerFault(message));
      if (message.deferred_tool_use || calls.length || message.permission_denials?.length) throw new AgentFault("turn-tool");
      let stop = message.stop_reason;
      if (stop === null && completeText.length > 0 &&
          (message.terminal_reason === "completed" || (message.terminal_reason === undefined && streamStopped))) {
        stop = streamStopReason ?? "end_turn";
      }
      if (!seenAssistant || !["end_turn", "stop_sequence", "max_tokens"].includes(stop)) throw new AgentFault("turn-result");
      if (streamedText && streamedText !== completeText) throw new AgentFault("turn-stream");
      send({ text: completeText, stop, usage: message.usage });
      if (!input.persistent) return;
      turn = await receive();
      if (turn === null) return;
      if (typeof turn.prompt !== "string") throw new AgentFault("turn-stream");
      completeText = "";
      streamedText = "";
      active = false;
      seenAssistant = false;
      streamStopped = false;
      streamStopReason = undefined;
      pending.clear();
      byName.clear();
      await begin(turn.prompt);
    }
    throw new AgentFault("turn-result");
  } finally {
    writer.close();
    session.close();
  }
}

try {
  const input = await receive();
  if (input === null) throw new AgentFault("turn-stream");
  await run(input);
} catch (error) {
  send({ error: error instanceof AgentFault ? error.message : phase });
  process.exitCode = 1;
} finally {
  reader.close();
  process.stdin.destroy();
}
