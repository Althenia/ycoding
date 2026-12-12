# YCoding identity migration

## Canonical identity

Use these names for YCoding-owned surfaces:

| Surface | Canonical value |
| --- | --- |
| Product | `YCoding` |
| Executable and process | `ycoding` |
| Package scope | `@ycoding-ai/*` |
| Environment prefix | `YCODING_*` |
| Repository configuration directory | `.ycoding` |
| Configuration files | `ycoding.json`, `ycoding.jsonc` |
| HTTP location headers | `x-ycoding-directory`, `x-ycoding-workspace` |
| Terminal title prefix | `YC` |

Local OAuth callback pages show the YCoding name and canonical mark from `assets/brand/ycoding-mark.svg` in success, error, and pending states. The inline branding requires no external assets. Shared UI mark, splash, and wordmark exports use the maintained YCoding brand geometry with theme-aware foreground colors.

## Upstream attribution

Patch/vendor provenance must retain source attribution where required. Those references are not product identity.

## Compatibility policy

Legacy product identifiers are not active defaults. A compatibility alias may remain only when all of these conditions are true:

1. Removing it would prevent an existing YCoding user from loading durable local state or configuration.
2. The canonical YCoding identifier is tried first.
3. The fallback is isolated and tested.
4. The fallback is not shown in normal user-facing output.
5. The migration path and removal condition are documented here.

No compatibility alias is currently approved unless it is explicitly listed below.

### Approved compatibility aliases

None.

## Verification

Run:

```bash
bun run check:ycoding-brand
bun run check:ycoding-workspace
```

The brand check must report no unapproved old product identifiers. Upstream-attribution and legacy-product references are classified by `script/ycoding-rebrand.ts` and covered by policy tests.
