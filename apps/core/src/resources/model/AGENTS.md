# Model guide

Model resolution and provider quota: turning a catalog model, a package and a credential into an executable `ycoding-ai` route, and publishing normalized provider usage snapshots. It must never encode provider wire requests (that is `apps/ai`), choose a model for a Session, or let a usage read block model execution.

## Owns

- `Resolver`: catalog selection to `Resolved` (model, route, account identity), including variants.
- `ProviderFamily` and the package-to-family map in `mod.rs`.
- Route construction per family: HTTP, language-plugin and standalone routes.
- The provider quota service: refresh, forecast, pace and spend alerts, snapshot publication.

Not here: the catalog data (`../catalog/`), credentials and sign-in (`../auth/`, `../credential/`), the ACP provider hosts (`../acp/`), request lowering and cache controls (`apps/ai`), and fallback and incident handling at run time (`apps/core/src/session/runner`, `apps/core/src/model_incident`).

## Layout

| Path | Responsibility |
| --- | --- |
| `mod.rs` | `Resolver`, `Resolved`, `ProviderFamily`, `family()`, `account_identity`, `with_variant`, `Error` |
| `route.rs` | `from_catalog_model`, `from_catalog_model_with_claude` and `from_catalog_model_with_claude_context`: the family to `Route` mapping, Claude Code host |
| `providers.rs` | `ProviderContext` and per-provider auth, endpoint and header assembly |
| `language.rs` | Routes for models served by a language plugin (`from_language`) |
| `standalone.rs` | Routes for standalone Sessions (explicit model and profile only) |
| `quota.rs` | Quota `Error`, the snapshot `Cache`, OpenRouter normalizer |
| `quota/service.rs` | `Service`: preparation, publication, refresh worker, store-backed history |
| `quota/normalize.rs` | Provider payloads to `provider_usage::Snapshot` |
| `quota/forecast.rs`, `pace.rs`, `pace_alerts.rs`, `alert_queue.rs`, `spend.rs` | Forecasts, pace windows and local alerts, balances |
| `quota/app_server.rs` | The optional Codex app-server source |
| `quota/antigravity.rs` | The Antigravity CLI `agy usage --json` source, enabled per Location by `Service::for_catalog` on the `acp` route |

## Rules

- `account_identity` hashes integration ID, credential ID and account generation. It is the only account key used for cache namespaces and usage cache keys; never use a credential secret, ID or email for that purpose.
- Adding a provider package means one entry in `family()`, one arm in `route.rs`, and a catalog entry; an unknown package is `Error::UnsupportedPackage`, never a default route.
- The built-in provider list (`BUILTIN_PROVIDER_IDS`) is a fixed identity set. Do not reintroduce a runnable route for a retired provider.
- Route selection is by package and credential here. The Antigravity CLI route (`acp`) is chosen earlier by the runner; do not add ACP CLI routing to this folder ([Architecture § who performs inference](../../../../../docs/architecture.md#who-performs-inference-and-who-runs-tools)).
- Quota reads are best effort. A failed refresh keeps the last valid snapshot as `stale`; a missing field is unreported, never zero. Snapshots never carry credentials, credential IDs, account emails or raw response bodies ([provider usage spec](../../../../../specs/provider-usage.md)).
- Refreshes are independent per provider with bounded concurrency; one failing provider must not discard another's snapshot. Publication must be fenced by Location generation so a retired Location cannot publish.
- Dependencies: `ycoding-ai` routes and auth types, `../catalog`, `../credential`, `../auth`, `crate::event_feed`, `crate::usage_view`, `crate::tools::builtin::antigravity` (CLI executable lookup and bounded `agy usage` run), and read-only `crate::session` stores for usage history. Do not import `crate::session::runner`.

## Changing it

1. Resolution or routes: edit `mod.rs` or `route.rs` and add the case to `apps/core/tests/model_resolution.rs` or `provider_packages.rs`; language routes in `model_language.rs`; selection with profiles in `provider_selection.rs`; account behavior in `model_accounts.rs` and `credential_profiles.rs`.
2. Quota: write the test in the matching `quota_*.rs` file (for example `quota_normalization.rs`, `quota_refresh.rs`, `quota_forecast.rs`, `quota_pace_alerts.rs`, `quota_spend.rs`, `quota_app_server.rs`, `usage_quota_context.rs`).
3. A new snapshot field or window is a public-contract change: update `apps/schema`, [`specs/provider-usage.md`](../../../../../specs/provider-usage.md), the protocol bindings and the Usage screen tests.
4. Update [`docs/guardrails-and-provider-usage.md`](../../../../../docs/guardrails-and-provider-usage.md#provider-usage) and, for new provider settings, [`docs/configuration.md`](../../../../../docs/configuration.md#providers-and-models).

## Checks

- `cargo test --locked -p ycoding-core --test model_resolution --test provider_packages --test provider_selection --test model_accounts --test model_language --test quota_normalization --test quota_refresh --test quota_forecast --test usage_quota_context`
- Add the other `quota_*` files you touched, and `--lib resources::model::` for the in-file tests.
- `cargo fmt --all -- --check` and `cargo clippy --locked -p ycoding-core --all-targets -- -D warnings`.
