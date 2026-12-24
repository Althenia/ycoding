# Command guide

Slash commands for a Location: built-in, configured, Markdown and MCP-prompt commands, and the command files shipped into the global config folder.

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | The command `Service`, the built-in `init` and `review`, and `SHIPPED` |
| `initialize.txt`, `review.txt` | Templates of the built-in commands |
| `commands/` | Shipped command files. `dev/analyze.md` is installed as `dev:analyze.md`; source names carry no colon |

## Rules

- Shipped commands are written on the first setup and by `ycoding config update` (`../config/shipped.rs`), never restored at a later startup. Windows skips names with a colon.
- Adding, renaming or removing a shipped command changes its file and `SHIPPED` together.

## Checks

- `cargo test --locked -p ycoding-core --test command_parity`
- `cargo test --locked -p ycoding-runtime --test launcher`
