# ACP session reuse

## Fixed

- Antigravity follow-up turns reuse the open ACP session and agent process, like the Claude Code route. They send only the new message, no longer relaunch `agy`, and no longer ask to review the launch again for every message. Edits, reverts, compaction, instruction or tool changes, a different model selection, or an exited agent open a new session with the conversation supplied as history.
- A burst of streamed ACP updates no longer ends the turn when the runtime falls briefly behind. Undrained agent messages are bounded by size instead of count.
- An Antigravity turn no longer fails when the agent asks to use one of its own tools, such as its shell. YCoding declines that request and the agent continues with the tools YCoding provides.
