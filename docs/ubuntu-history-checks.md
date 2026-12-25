# Ubuntu checks for conversation history and decisions

Run these from the root of the alpha checkout, with the [development prerequisites](../CONTRIBUTING.md), `procps`, Python 3 and a writable temporary directory. Use a fresh, nonpersonal account or isolated test environment. No production service, account, model key, copied profile or prior store is a test input. The [decision contract](../specs/decisions.md) and [workflow table](./runtime.md#explicit-decision-judgments) describe what to verify. The commands below are checks to run, not reports of successful runs.

## Behavior before performance

```bash
cargo test --locked --no-fail-fast -p ycoding-core \
  --test message_count_bench --test session_history --test session_history_reads \
  --test session_history_pruning --test session_model_history --test session_snapshot \
  --test session_compaction_gate --test session_compaction_job --test session_compaction_list \
  --test session_compaction_manifest --test session_compaction_policy --test session_compaction_runner \
  --test resource_bounds --test config_validation --test config_ops --test builtin_agents \
  --test session_step_lifecycle --test session_react --test prompt_prefix_stability \
  --test session_runner_integration --test session_runner_fallback --test session_runner_auth_refresh \
  --test decision_engine --test decision_engine_workflows --test decision_feedback \
  --test decision_admission --test decision_agent --test decision_context --test graded_decision \
  --test approve_for_me --test permission_decision_modes --test guardrail_service_decisions \
  --test question_assessment --test form_assessment --test autonomy_decision_modes \
  --test goal_decisions --test provider_selection --test harness_lessons --test session_recall_boundary
cargo test --locked --no-fail-fast -p ycoding-runtime --test session_read_latency \
  --test remote_session_list --test usage_dashboard_staged --test recall_history
cargo test --locked -p ycoding-store --test storage_budget_recovery
cargo test --locked --release -p ycoding-core --test decision_engine_bench -- --nocapture
```

The [ranking examples](../apps/core/tests/fixtures/decision-ranking-evaluation.json) use synthetic replies and hold out entire tasks. Record outcomes on the held-out tasks separately. Compare cold and warm latency, attempts, token reporting, queue depth and cancellation. Missing usage is unknown. Check for at most two calls across both stages of one plain decision, no inference for a decisive rule, one call without retry for an optional ranking, and fresh authority and evidence at settlement. Exercise duplicate, cancelled and stale requests, replay and policy rollback. Child-model selection is shadow only. Memory and tool rankings have controls; neither a held-out score nor an unchanged cache key proves provider savings.

## History sizes and restart

Use Bash and the complete checkout, not the binary download. This block creates one new private directory and a separate **synthetic** store per size. The cleanup phase exercises the application's maintenance policy on that fixture only, not a filesystem cleanup. Preserve the directory on failure. A phase with no selected test is not a pass. Run on a host with space for the build and all retained outputs. Do not point these tests at an installed service.

```bash
(
  set -euo pipefail
  umask 077
  out=$(mktemp -d)
  printf 'Measurements: %s\n' "$out"
  if [[ -f .history-baseline ]]; then
    cat .history-baseline > "$out/revision"
  else
    git rev-parse HEAD > "$out/revision"
  fi
  cargo test --locked --release -p ycoding-core --test active_transcript_matrix_bench \
    --test active_transcript_concurrency_bench -- --ignored --nocapture --test-threads=1
  phase() {
    local test_name="message_count_$1" stage="${2:-}" log
    log="$out/$YCODING_BENCH_ROWS-$1${stage:+-$stage}.log"
    YCODING_BENCH_STAGE="$stage" cargo test --locked --release -p ycoding-core \
      --test message_count_bench -- --ignored --exact "$test_name" --nocapture --test-threads=1 2>&1 | tee "$log"
    grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
  }
  for rows in ${HISTORY_SIZES:-1000 10000 100000}; do
    case "$rows" in 1000|10000|100000) ;; *) exit 2 ;; esac
    export YCODING_BENCH_ROWS="$rows" YCODING_BENCH_STORE="$out/$rows.redb"
    phase seed
    phase verify seeded
    phase measure
    phase verify compacted
    phase cleanup
    phase verify cleaned
  done
)
```

The [message-count target](../apps/core/tests/message_count_bench.rs) seeds separately. It records one cold open, 64 warm opens, 16 jumps, six scroll cycles and two compactions with a fixed delta of 200 messages. For each size expect exactly the seeded count before measurement and 200 more after both compaction and maintenance, two ordered compactions, no checkpoints and no missing, truncated, changed, duplicate or reordered messages. A partial run or failed identity assertion is not a timing result for the missing phases. Report p50/p95 and sample counts, current and peak RSS in MiB, CPU seconds and logical versus physical storage separately. A Core cursor revisit is not forward paging in a client.

## Independent comparison

Use the pre-change source at `30453f135fc25c07d23c1c5b92eee71ffae8c652ce49ece8abefd646ab5d74f3`, not a moving `main` or a retired release tag. Keep toolchain, hardware, release profile, load, sample order and data sizes matched. The old source has its own active transcript tests but lacks the message-count target. In a full clone, this extracts a fresh base and adapts only the test to the old public API:

```bash
set -euo pipefail
baseline=$(mktemp -d)
base=30453f135fc25c07d23c1c5b92eee71ffae8c652ce49ece8abefd646ab5d74f3
git archive "$base" | tar -x -C "$baseline"
printf '%s\n' "$base" > "$baseline/.history-baseline"
python3 -B - "$baseline" <<'PY'
from pathlib import Path
import sys
path = Path('apps/core/tests/message_count_bench.rs')
text = path.read_text()
for old, new in [
    ('helper_input_tokens: None,\n                rank: None,', 'helper_context_window: None,\n                context_window: 200_000,'),
    ('.prune_settled(&owner(), 30 * DAY, Vec::new, |_| {\n            Ok(ycoding_core::resources::tool_output_store::MAX_BYTES)\n        })', '.prune_compacted(&owner(), 30 * DAY, Vec::new)'),
]:
    if text.count(old) != 1:
        raise SystemExit('benchmark interface changed; check the baseline adapter')
    text = text.replace(old, new)
with (Path(sys.argv[1]) / path).open('x') as target:
    target.write(text)
PY
printf 'Baseline: %s\n' "$baseline"
```

Run `cd "$baseline"` and repeat the history block there. Preserve baseline failures as failures. Never continue maintenance on an old store whose identity check failed. For the next size, set `HISTORY_SIZES=10000` or `HISTORY_SIZES=100000` and use the block’s fresh output directory. Use `unset HISTORY_SIZES` for a full run. A stale-schema compilation error gives no measurement. Do not transfer build caches between hosts.

## Real clients and recovery

For each size, start a test-only service with a loopback scripted provider. Create a long and short Session, record their IDs, then stop the service cleanly. Only for this new, stopped test instance, set `YCODING_BENCH_DATA` to its data directory containing `core.redb`, `YCODING_BENCH_SESSION` to its long Session ID, `YCODING_BENCH_IMAGES` to a folder of synthetic PNGs and `YCODING_BENCH_ROWS` to the size. Run `cargo test --locked --release -p ycoding-core --test message_count_bench -- --ignored --exact message_count_client_seed --nocapture` once. If interrupted, keep the incomplete fixture and start another; do not append twice.

Restart with the same isolated data. Open and close five times, page 20 times in each direction, traverse both ends six times, then keep the oldest page visible during two streaming replies and two compactions. Check anchor stability, no compaction text in chat, full search and copy, switching Sessions, a restart and 60 seconds idle. Compare resident memory, visible rows, browser heap, disk I/O, network bytes and foreground waits. Record scripted tokens separately from observed cache usage. Verify the old process, port and store lock are released and the next start retains ordered data. Use fresh test stores for rollback; do not open a newer store with an older binary. Native Desktop, AppKit and signed Mac recovery need macOS and cannot be inferred from Ubuntu results.
