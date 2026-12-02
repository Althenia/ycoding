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
    throw new Error("SDK version");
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
      PreModelSwitch: [{ hooks: [async () => ({ decision: "block", reason: "Model selection belongs to YCoding" })] }],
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

  const session = query({
    prompt,
    options: {
      pathToClaudeCodeExecutable: input.claude,
      cwd: input.directory,
      env: {
        CLAUDE_CONFIG_DIR: input.directory,
        CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST: "1",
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
    const account = init.account;
    const subscription = account?.tokenSource === "claude.ai" ||
      (account?.tokenSource === undefined && account?.apiProvider === "firstParty" &&
        typeof account.subscriptionType === "string" && /^Claude [\p{L}\p{N}](?:[\p{L}\p{N} .+-]{0,38}[\p{L}\p{N}+])?$/u.test(account.subscriptionType) &&
        account.subscriptionType !== "Claude API");
    if (init.claude_code_version !== input.version ||
        (hooks && init.hooks_applied !== true) ||
        !subscription || (account.apiProvider !== undefined && account.apiProvider !== "firstParty") ||
        account.apiKeySource !== undefined) {
      throw new Error("Unverified CLI session");
    }
    const models = init.models.filter(model => model.value !== "default").map(model => ({
      id: model.value, name: model.displayName, resolved: model.resolvedModel ?? model.value,
      efforts: model.supportsEffort === false ? [] : model.supportedEffortLevels ?? [],
    }));
    if (input.model === undefined) {
      for (const model of models) {
        try {
          await session.setModel(model.id);
          const summary = await session.getContextUsage({ detail: "summary" });
          if (Number.isSafeInteger(summary.rawMaxTokens) && summary.rawMaxTokens > 0) model.context = summary.rawMaxTokens;
        } catch {
          // This CLI did not expose a context window for the model.
        }
      }
      send({ models });
      return;
    }

    const matches = models.filter(model => model.id === input.model);
    if (matches.length !== 1 || matches[0].resolved !== input.resolved ||
        (input.effort !== undefined && !matches[0].efforts.includes(input.effort))) {
      throw new Error("Selected model capability changed");
    }
    if (!input.turn) {
      const summary = await session.getContextUsage({ detail: "summary" });
      send({ ready: Number.isSafeInteger(summary.rawMaxTokens) && summary.rawMaxTokens > 0 });
      return;
    }

    const expected = matches[0].resolved;
    let turn = input.turn;
    let completeText = "";
    let streamedText = "";
    let active = false;
    let calls = [];
    let seenAssistant = false;
    let streamStopped = false;
    function begin(promptText) {
      writer.enqueue({
        type: "user", uuid: randomUUID(), session_id: "", parent_tool_use_id: null,
        message: { role: "user", content: promptText },
      });
    }
    begin(turn.prompt);
    for await (const message of session) {
      if (message.type === "system" &&
          (message.subtype === "model_refusal_fallback" || message.subtype === "model_changed")) {
        throw new Error("Claude Code changed the selected model");
      }
      if (message.parent_tool_use_id) throw new Error("Unexpected CLI subagent");
      if (message.type === "stream_event") {
        const event = message.event;
        if (event.type === "message_start") {
          if (event.message.model !== expected) throw new Error("Different CLI model");
          active = true;
        }
        if (event.type === "content_block_delta" && event.delta.type === "text_delta") {
          if (!active) throw new Error("Unverified CLI stream");
          streamedText += event.delta.text;
          send({ delta: event.delta.text });
        }
        if (event.type === "message_stop") streamStopped = true;
      }
      if (message.type === "assistant") {
        if (message.error || message.aborted || message.message.model !== expected) throw new Error("Unexpected CLI assistant message");
        for (const part of message.message.content) {
          if (part.type === "text") completeText += part.text;
          else if (part.type === "tool_use" && tools.has(part.name)) {
            calls.push({ id: part.id, name: tools.get(part.name), input: part.input });
          } else if (!["thinking", "redacted_thinking"].includes(part.type)) {
            throw new Error("Unexpected CLI content");
          }
        }
        seenAssistant = true;
      }
      if (streamStopped && calls.length > 0) {
        for (const call of calls) {
          if (!pending.has(call.id)) {
            await new Promise((resolve, reject) => {
              const timer = setTimeout(() => reject(new Error("Missing tool registration")), 5000);
              registrations.set(call.id, () => { clearTimeout(timer); resolve(); });
            });
            registrations.delete(call.id);
          }
          const waiting = pending.get(call.id);
          if (tools.get(waiting.name) !== call.name ||
              canonical(waiting.input) !== canonical(call.input)) throw new Error("Unbound tool input");
        }
        if (streamedText && streamedText !== completeText) throw new Error("Inconsistent CLI text");
        send({ stop: "tool_use", text: completeText, calls });
        turn = await receive();
        if (turn === null) return;
        const results = new Map(turn.results.map(result => [result.id, result]));
        if (results.size !== calls.length) throw new Error("Incomplete host tool results");
        for (const call of calls) {
          const result = results.get(call.id);
          if (!result || result.name !== call.name) throw new Error("Unbound tool result");
          pending.get(call.id).complete({ content: [{ type: "text", text: result.text }], isError: result.error });
        }
        calls = [];
        completeText = "";
        streamedText = "";
        active = false;
        seenAssistant = false;
        streamStopped = false;
      }
      if (message.type !== "result") continue;
      if (!seenAssistant || message.subtype !== "success" || message.is_error ||
          message.deferred_tool_use || calls.length ||
          message.permission_denials?.length || Object.keys(message.modelUsage).some(model => model !== expected) ||
          !["end_turn", "stop_sequence", "max_tokens"].includes(message.stop_reason) ||
          (streamedText && streamedText !== completeText)) {
        throw new Error("Claude Code did not complete the selected turn");
      }
      send({ text: completeText, stop: message.stop_reason, usage: message.usage });
      if (!input.persistent) return;
      turn = await receive();
      if (turn === null) return;
      if (typeof turn.prompt !== "string") throw new Error("Missing follow-up prompt");
      completeText = "";
      streamedText = "";
      active = false;
      seenAssistant = false;
      streamStopped = false;
      pending.clear();
      byName.clear();
      begin(turn.prompt);
    }
    throw new Error("Missing CLI result");
  } finally {
    writer.close();
    session.close();
  }
}

try {
  const input = await receive();
  if (input === null) throw new Error("Missing request");
  await run(input);
} catch {
  process.exitCode = 1;
} finally {
  reader.close();
  process.stdin.destroy();
}
