# Catalog guide

The provider and model catalog: models.dev snapshots, configured providers and models, account-derived models and connection state, composed into one `Catalog` per Location. It must never contain credentials or choose a route; it describes which providers and models exist and are runnable.

## Owns

- `Catalog`: provider records, defaults, policy (allowed, denied, disabled), connected integrations, variants and account models.
- The models.dev `Service`: normalization, an on-disk cache under the catalog write staging directory, a refresh worker, and the bundled fallback snapshot.
- Date and variant parsing that the catalog needs.

Not here: turning a model into a route (`../model/`), saving and refreshing credentials (`../auth/`, `../credential/`), and provider wire behavior (`apps/ai`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Catalog`, `ProviderRecord`, queries (`available`, `provider_runnable`, `default_selection`), `configure`, merge helpers |
| `models_dev.rs` | `normalize`, `Service` (`get`, `refresh`, `start`), cache path and write staging |
| `builtin.rs` | Built-in provider transforms and disabled-builtin handling |
| `discovery.rs` | `Composition`: compose the catalog from snapshots, configuration and accounts |
| `accounts.rs` | `AccountCatalog`: account-scoped models, eligibility and reconcile |
| `variants.rs` | Reasoning and option variants derived from package and model fields |
| `date.rs` | Release-date parsing used for default and small-model choice |

## Rules

- The catalog is a pure projection of its inputs: snapshots, configuration documents, saved credential metadata and policy. The same inputs produce the same provider and model lists and the same default. Do not read the clock or the network in `Catalog` methods; time is passed in.
- models.dev data is untrusted. `normalize` rejects an invalid source with `Error::InvalidSource`; a failed refresh keeps the previous snapshot, and the cache is replaced only after the new document validates. The refresh worker must stop on `shutdown`.
- Provider policy (`denied`, `disabled`, allow lists) filters what is runnable and available, and a retired provider ID is not returned by `provider()` and its routes are dropped when snapshots are loaded. See [provider policy](../../../../../specs/provider-policy.md).
- Account models are scoped by credential ID and account generation. A new generation replaces the old account's models; clearing an account removes them. Never key them by email or token.
- Configuration merges are field-wise through `merge_json` and `merge_headers`; a user definition overrides, never silently drops, a catalog field.
- Antigravity route is carried on the catalog (reporting the `antigravity-acp` package for the local `agy` route). `AccountCatalog::seed` and `reconcile` derive it from saved credentials: `OAuth` when an `antigravity` OAuth profile exists, otherwise `Acp`; configuration never sets it. The catalog only reports the route, and the runner acts on it.
- Anthropic route (`oauth` or `acp`, default `oauth`) is carried on the catalog for `uses_anthropic_acp`; `AccountCatalog` partitions cached Anthropic account inventories by route, discovers `@ycoding-ai/ai/providers/claude-agent` account models for managed Claude Code profiles under `acp` without overwriting `providers["anthropic"].models`, and keeps Anthropic API keys on direct native models under both routes.
- Dependencies: `../auth`, `../credential`, `../config`, `../staging`, `crate::tools::builtin` (built-in provider data), `crate::extension::plugin` (plugin disablement), `crate::event_feed`.

## Changing it

1. Write the failing test first in `apps/core/tests/`: `catalog_parity.rs` and `catalog_discovery.rs` for composition, `catalog_cache.rs` for models.dev cache and refresh, `catalog_dates.rs` for dates, `provider_catalog.rs` and `provider_scope.rs` for provider availability and policy, `model_resolution.rs` when resolution depends on it. Model fixtures live in `tests/fixtures/model-catalog`.
2. A new provider needs entries in `../model/mod.rs` (`family`) and `../model/route.rs` as well ([model guide](../model/AGENTS.md)).
3. Update [`docs/configuration.md`](../../../../../docs/configuration.md#providers-and-models) for configuration fields and `YCODING_MODELS_URL` behavior; `specs/provider-policy.md` for policy semantics.

## Checks

- `cargo test --locked -p ycoding-core --test catalog_parity --test catalog_discovery --test catalog_cache --test catalog_dates --test provider_catalog --test provider_scope --test provider_selection`
- `cargo test --locked -p ycoding-core --lib resources::catalog::`
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
