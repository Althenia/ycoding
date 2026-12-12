# Event loss recovery in consumers

## Fixed

- `ycoding decision watch --follow` no longer stops when the server ends its event subscription after an overflow. It reconnects without counting a failure and restarts each session reader once from its saved cursor, so no event is skipped or repeated.
- The Desktop app no longer reconnects the whole native connection when its event subscription is ended by the server. It resubscribes on the same connection, which leaves other streams on that connection running, and asks the renderer to refresh its views once.
