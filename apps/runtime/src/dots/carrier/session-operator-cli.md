# CLI fallback

Use this reference only after native MCP discovery fails and the user explicitly authorizes local diagnostics. It does not grant authority to run commands, answer decisions, or replace native event delivery.

```sh
ycoding service status
ycoding --help
ycoding api session.list
ycoding api session.get --param sessionID=<session-id>
ycoding api session.snapshot --param sessionID=<session-id>
ycoding api session.messages --param sessionID=<session-id>
ycoding api session.log --param sessionID=<session-id>
```

Keep a Session ID from `session.list` or a native tool result. Do not infer a target from a title alone. For a native-MCP failure, report the exact discovery error, selected Session ID, and whether a native authority or connection is available. Do not use repeated status calls as a replacement for event subscriptions.
