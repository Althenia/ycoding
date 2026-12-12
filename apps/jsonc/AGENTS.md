# JSONC guide

`ycoding-jsonc` parses JSON with comments and trailing commas and edits a JSONC document in place without disturbing its comments or unrelated keys. It must never learn what any configuration key means.

## Owns

- `parse(text) -> JsonValue`: a JSONC reader that returns `ycoding_schema::JsonValue`.
- `modify(text, path, value) -> String`: set one value at a key path and return the updated text.
- `edit_file(file, edits) -> JsonValue`: apply several edits to a file, validate the result, and replace the file atomically.

Key validation, defaults, precedence and diagnostics belong to `apps/core/src/resources/config`. Terminal and Desktop preference handling belongs to `apps/tui` and `apps/desktop`. Behavior visible to users is specified in [JSON and JSONC behavior](../../docs/configuration.md#json-and-jsonc-behavior).

## Layout

The crate is one file, `src/lib.rs`, in four parts.

| Part | Responsibility |
| --- | --- |
| Tokenizer (`Kind`, `Token`) | Comment-aware tokens with byte offsets |
| `parse` | Builds a `JsonValue` and rejects invalid documents |
| `modify` | Locates the target path and rewrites only that span, keeping surrounding text, comments and indentation |
| `edit_file`, `write` | Reads the file (a missing file starts as `{}`), applies edits, appends a final newline, re-parses, then writes a private temporary file (mode `0600` on Unix), syncs it and renames it over the target |

`tests/edit_file.rs` is the only test file.

## Rules

- The only workspace dependency is `ycoding-schema`. Do not add a dependency on `core`, `client` or any crate that would form a cycle; `core`, `tui` and `desktop` depend on this crate.
- `edit_file` writes only after every edit applies and the result parses. An invalid file is rejected and left as it was; a failed write removes its temporary file.
- Callers strip a leading byte-order mark before `parse`. `edit_file` does the same for validation.
- Errors are plain `String` values; callers such as `operations.rs` map them to their own typed errors.
- Do not add schema, default or key-name logic here, and do not reformat untouched text.

## Changing it

1. Add a failing case to `tests/edit_file.rs` first. Existing cases show the shape: a fixture file in a temporary directory, an `edit_file` call, then an exact-text assertion plus a `parse` comparison.
2. Change `src/lib.rs`.
3. Update the JSON and JSONC section of `docs/configuration.md` when accepted syntax or edit behavior changes.
4. Check the callers that depend on exact edit output: `apps/core/src/resources/config/operations.rs`, `apps/core/src/resources/config/autonomy.rs`, `apps/tui/src/settings.rs` and `apps/desktop/src/settings.rs` (both call `edit_file`).

## Checks

```sh
cargo test --locked -p ycoding-jsonc --test edit_file
cargo test --locked -p ycoding-runtime --test config_ops
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-jsonc --all-targets -- -D warnings
```

Run `python3 script/rust-workspace-check.py` when the dependencies change.
