# Event subscription overflow

## Fixed

- A native event subscription that falls behind and overflows its queue now ends alone. The runtime drops only that subscriber and sends a plain stream end for it; the connection and every other subscription, including others on the same scope, keep delivering. Previously one overflow closed the whole connection.
- The TypeScript client delivers the events it had already buffered and then rejects the ended `event.subscribe` iterator with a `resync` error, so the consumer resumes once from its last durable sequence through `session.log` without gaps or duplicates.
- A remote connector that connects while the derived views are still catching up now sends its ready inventory refresh when the first view progress commits, instead of waiting for a later Session or coordination event.
