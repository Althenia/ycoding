# ACP session reuse

## Fixed

- Opening an existing Session by ID uses its saved Location even when the terminal is in a different directory.
- Antigravity follow-up turns send only the new input on the open ACP session. Edits, reverts, compaction, and changes to instructions or tools can open a new conversation on the same live connection without relaunching `agy` or asking for another launch approval.
- Antigravity can call available YCoding tools individually, including plugin and MCP tools available through Code Mode. Calls still run with the Session's permissions and guardrails.
- Claude Code can also call each eligible Code Mode tool individually through the private YCoding MCP server, with either the Agent SDK or ACP adapter.
- The private MCP relay remains available if Antigravity closes its tool subprocess between prompts. Reconnecting the relay does not restart the ACP conversation.
- A burst of streamed ACP updates no longer ends the turn when the runtime falls briefly behind. Undrained agent messages are bounded by size instead of count.
- An Antigravity turn no longer fails when the agent asks to use one of its own tools, such as its shell. YCoding declines that request and the agent continues with the tools YCoding provides.
