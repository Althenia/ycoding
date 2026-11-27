# Usage fact pipeline

## Fixed

- Usage opens with retained accounting instead of staying on Preparing for large histories, and no longer waits for provider quota checks. A new report range is prepared on demand from incrementally maintained totals.
- After the Core store upgrade, older usage is indexed in the background. The dashboard reports `backfilling` and labels totals as partial until indexing finishes; indexing resumes after a restart.
