# Continuous decision watching over the native connection

## Fixed

+ `ycoding decision watch --follow` connects through the shared authenticated native connection used by one-shot watches, so it follows Sessions on a password-protected native server instead of failing with `observer-failed`.
+ Stopping a follow with Ctrl-C no longer prints an `observer-failed` error from the cancelled native subscription, and the state lock is released.
