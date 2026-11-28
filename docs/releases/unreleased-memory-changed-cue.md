# Memory change cue

## Added

- A skill can declare the `memory.changed` event. The `memory` tool records it for the calling Session after a write, supersede, retire, delete or restore commits a content change, and the skill is selected once for the next request. An unchanged rewrite and a refused write record nothing.
