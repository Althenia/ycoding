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
  const fallback = existsSync(join(directory, "fallback"));
  const observed = existsSync(join(directory, "observed-version"))
    ? readFileSync(join(directory, "observed-version"), "utf8").trim()
    : existsSync(join(directory, "version"))
      ? readFileSync(join(directory, "version"), "utf8").trim()
      : "2.1.332";
  const messages = async function* () {
    const budget = options.model === "budget" && suffix === "one";
    assert.ok(budget || options.model === "fixture");
    assert.equal(options.effort, suffix === "one" ? "high" : "low");
    const reader = prompt.getReader();
    while (true) {
    const { value, done } = await reader.read();
    if (done) return;
    assert.equal(value.type, "user");
    assert.equal(value.message.role, "user");
    assert.equal(options.includePartialMessages, true);
    writeFileSync(join(directory, "prompt"), value.message.content);
    const served = fallback ? "fixture-fallback" : budget ? "claude-budget" : resolved;
    yield { type: "stream_event", event: { type: "message_start", message: { model: served } } };
    yield { type: "stream_event", event: { type: "content_block_delta", delta: { type: "text_delta", text: suffix } } };
    yield { type: "assistant", message: { model: served, content: [{ type: "text", text: suffix }] } };
    yield {
      type: "result", subtype: "success", is_error: false, result: suffix,
      num_turns: 1, stop_reason: "end_turn", modelUsage: { [served]: {} },
      usage: { input_tokens: 2, output_tokens: 1 },
    };
    }
  };
  return {
    initializationResult: async () => ({
      claude_code_version: observed,
      hooks_applied: true,
      account: options.env.CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST !== undefined
        ? { apiProvider: "firstParty", tokenSource: "none" }
        : existsSync(join(directory, "account-receipt"))
          ? JSON.parse(readFileSync(join(directory, "account-receipt"), "utf8"))
          : { apiProvider: "firstParty", subscriptionType: "Claude Pro" },
      models: [
        { value: "default", displayName: "Default" },
        { value: "fixture", displayName: suffix, resolvedModel: resolved,
          supportedEffortLevels: [suffix === "one" ? "high" : "low"] },
        { value: resolved, displayName: resolved },
        ...(suffix === "one" ? [{ value: "budget", displayName: "Budget",
          resolvedModel: "claude-budget", supportedEffortLevels: ["high"] }] : []),
      ],
    }),
    setModel: async () => {},
    getContextUsage: async () => ({ rawMaxTokens: 100000 }),
    close() {},
    [Symbol.asyncIterator]: messages,
  };
}
