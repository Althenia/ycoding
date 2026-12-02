import assert from "node:assert/strict";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export function query({ prompt, options }) {
  const directory = options.env.CLAUDE_CONFIG_DIR;
  assert.equal(process.env.ANTHROPIC_API_KEY, undefined);
  assert.equal(options.env.ANTHROPIC_API_KEY, undefined);
  assert.equal(options.env.CLAUDE_CODE_DISABLE_AUTO_MEMORY, "1");
  assert.equal(directory, options.cwd);
  assert.equal(options.persistSession, false);
  assert.ok(options.extraArgs.print === null && !("bare" in options.extraArgs));
  assert.equal(options.strictMcpConfig, true);
  assert.deepEqual(options.settingSources, []);
  assert.equal(options.permissionMode, "dontAsk");
  assert.equal(options.settings.disableAllHooks, true);
  assert.equal(options.settings.disableClaudeAiConnectors, true);
  assert.deepEqual(options.settings.fallbackModel, []);
  assert.deepEqual(options.skills, []);
  assert.deepEqual(options.tools, []);
  assert.equal(options.verbatimPrompts, true);
  const suffix = readFileSync(join(directory, "account-label"), "utf8");
  const resolved = "fixture-" + suffix;
  const resolve = value => value === "budget" ? "claude-budget"
    : value === "haiku" || value === "sonnet" ? `claude-${value}-5-5` : resolved;
  let activeModel = resolve(options.model);
  const fallback = existsSync(join(directory, "fallback"));
  const observed = existsSync(join(directory, "observed-version"))
    ? readFileSync(join(directory, "observed-version"), "utf8").trim()
    : existsSync(join(directory, "version"))
      ? readFileSync(join(directory, "version"), "utf8").trim()
      : "2.1.334";
  const account = options.env.CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST !== undefined
    ? { apiProvider: "firstParty", tokenSource: "none" }
    : existsSync(join(directory, "account-receipt"))
      ? JSON.parse(readFileSync(join(directory, "account-receipt"), "utf8"))
      : { apiProvider: "firstParty", subscriptionType: "Claude Max" };
  const models = [
    { value: "default", displayName: "Default" },
    { value: "fixture", displayName: suffix, resolvedModel: resolved,
      supportedEffortLevels: [suffix === "one" ? "high" : "low"] },
    { value: resolved, displayName: resolved },
    ...["haiku", "sonnet"].map(value => ({ value, displayName: value === "haiku" ? "Claude Haiku 5.5" : "Sonnet 5.5",
      resolvedModel: `claude-${value}-5-5`, supportsEffort: true,
      supportedEffortLevels: ["low", "medium", "high", "xhigh", "max"] })),
    ...(suffix === "one" ? [{ value: "budget", displayName: "Budget",
      resolvedModel: "claude-budget", supportedEffortLevels: ["high"] }] : []),
  ];
  const messages = async function* () {
    const budget = options.model === "budget" && suffix === "one";
    const named = options.model === "haiku" || options.model === "sonnet";
    assert.ok(budget || named || options.model === "fixture");
    assert.equal(options.effort,
      options.model === "haiku" ? "low" : options.model === "sonnet" || suffix === "one" ? "high" : "low");
    const reader = prompt.getReader();
    while (true) {
    const { value, done } = await reader.read();
    if (done) return;
    assert.equal(value.type, "user");
    assert.equal(value.message.role, "user");
    assert.equal(options.includePartialMessages, true);
    writeFileSync(join(directory, "prompt"), value.message.content);
    const model = resolve(options.model);
    yield { type: "system", subtype: "init", cwd: directory, model, claude_code_version: observed,
      apiKeySource: "none", permissionMode: "dontAsk", tools: [], mcp_servers: [] };
    const failurePath = join(directory, "assistant-error");
    if (existsSync(failurePath)) {
      yield { type: "assistant", ...JSON.parse(readFileSync(failurePath, "utf8")), message: { model: "<synthetic>",
        content: [{ type: "text", text: "fixture-private-provider-detail" }] } };
      return;
    }
    const resultPath = join(directory, "turn-result");
    const result = existsSync(resultPath) ? JSON.parse(readFileSync(resultPath, "utf8")) : {};
    const served = fallback ? "fixture-fallback" : model;
    yield { type: "stream_event", event: { type: "message_start", message: { model: served } } };
    yield { type: "stream_event", event: { type: "content_block_delta", delta: { type: "text_delta", text: suffix } } };
    yield { type: "assistant", message: { model: served, content: [{ type: "text", text: suffix }] } };
    if (result.streamStop) yield { type: "stream_event", event: { type: "message_delta", delta: { stop_reason: result.streamStop } } };
    yield { type: "stream_event", event: { type: "message_stop" } };
    yield {
      type: "result", subtype: "success", is_error: false, result: suffix,
      num_turns: 1, stop_reason: "end_turn",
      modelUsage: { [served]: {}, ...(named ? { "claude-haiku-4-5-20251001": {} } : {}) },
      usage: { input_tokens: 2, output_tokens: 1 }, ...result.receipt,
    };
    }
  };
  return {
    initializationResult: async () => ({
      claude_code_version: observed,
      hooks_applied: true,
      hook_on_failure_supported: true,
      account, models,
    }),
    accountInfo: async () => account,
    supportedModels: async () => models,
    setModel: async value => { activeModel = resolve(value); },
    getContextUsage: async () => ({
      rawMaxTokens: 100000,
      model: existsSync(join(directory, "context-model"))
        ? readFileSync(join(directory, "context-model"), "utf8")
        : activeModel,
    }),
    close() {},
    [Symbol.asyncIterator]: messages,
  };
}
