# Interrupted reads and reconnect waits

## Fixed

- An interrupted read such as `session.outstanding` or `location.get` no longer fails with `Request ... was cancelled before it was sent` when the reconnect wait is aborted internally while the caller never cancelled it. The read keeps waiting for the next connection change and is sent again once the connection is admitted.
- Only an aborted caller signal cancels a waiting read. A read whose signal is already aborted still rejects immediately and sends nothing.
