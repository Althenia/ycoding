# Managed memory writes follow OKF

## Changed

- The `memory` tool's `write` action refuses a new or meaningfully changed concept unless it has a body, at least one source with an id and a resource, an explicit `verified` field and at least one tag. Every source id must be cited by a `[^id]` footnote on a prose claim, and every footnote must match a declared source. The error names the missing piece and the source id. Concepts that arrive in an external bundle still load, are flagged by `review`, and are recalled.
- Templates and rendered experiences now carry `verified: []`, so they start unverified and the harness stamps their authorship and time.
- A formatting-only or link-only repair keeps `generated` exactly as it was and leaves `verified` untouched. Any other change stamps fresh authorship and time and keeps the earlier `verified` events.
