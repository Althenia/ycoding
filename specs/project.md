# Repository Projects

A repository Project is the unit that places Sessions: a Location resolves to a Project ID, a directory and a worktree strategy. One runtime serves many repository Projects and many worktrees per Project. A repository Project ID is distinct from a coordination group ID (`cgrp_`), which names a local Project of one Master and its members; [Projects and coordination](./coordination.md) specifies those.

## Operations

The Protocol defines these Project operations in [`protocol/ycoding/v5/resources.proto`](../protocol/ycoding/v5/resources.proto):

| Operation | Job |
| --- | --- |
| `project.current` | Read the Project that contains the requested Location. |
| `project.list` | List known repository Projects. |
| `project.inventory` | Page Project inventory entries with Session counts and active time (`limit` 1 to 200). |
| `project.directories` | List the recorded directories of the Project at the requested Location. |
| `project.forget` | Forget a recorded directory (machine scope; the only mutation). |

All five operations list the `LOCAL_CLIENT` role only, so a remote caller cannot use them. `project.inventory` (ID 2048, `MACHINE` scope) includes optional `Project_InventoryEntry.branch` (field `9`) from the shared Core `DirectoryProbes` staged directory availability and branch observation; missing, stale, unobserved, detached, or unavailable branches are omitted, with no read-time VCS calls and no new roles. `project.directories.updated` is the live event that invalidates a directory list. Sessions, messages, permissions and files belong to the Session operations in [`session.md`](./session.md), not to Project routes.
