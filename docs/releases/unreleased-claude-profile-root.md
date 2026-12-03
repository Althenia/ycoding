# Claude Code profile location

## Changed

- Claude Code account profiles live in the runtime data directory under `claude-profiles/` (for example `~/.local/share/ycoding/claude-profiles/`) instead of `~/.claude/`. Each profile keeps its own `CLAUDE_CONFIG_DIR`, so several Claude subscriptions can be signed in and used at the same time.
- Reconnect each existing Claude Code profile once from `/connect`. Claude Code stores each login under a Keychain entry derived from the profile directory, so earlier logins are not found at the new location.
