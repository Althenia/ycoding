---
description: Adversarially verify claims against a named target or local diff without edits.
---

# Challenge each claim against the named target

Stay read-only. Preserve files, settings, accounts, data and baselines. Prevent generated files and caches before running checks (`python3 -B` for Python). Verify the original tree, including nested and ignored files. Never repair defects.

1. Define concrete inputs and expected outputs that could disprove each claim. Check the version, inputs, environment and freshness at the consumer. Never credit a stale or unknown build. Use the actual module and call its public function directly, without adding a namespace. If the check itself fails before reaching it, correct the invocation; don’t grade the product on a setup error.
2. Trace affected consumers and exclusions. At the smallest safe boundary, check actual failure handling and forbidden effects. Verify delivery separately. Broaden only for a wider claim or required method. Distinguish simulation from observation.
3. Compare the required set with the verified set. Call out missing items, untested variants and duplicates even if all selected checks pass. Reconcile totals within one attempt and selection. Judge scenarios by the realistic failures they catch, not by count or coverage. Open delivered artifacts and compare actual renders for visual claims.

Lead with a verification matrix. Mark each claim **passed**, **failed** or **unverified** and cite evidence. Distinguish regressions, pre-existing defects, setup failures and missing proof. Give severity (`blocker`, `major` or `minor`), impact, location or reproduction, and the smallest remaining check.

$ARGUMENTS
