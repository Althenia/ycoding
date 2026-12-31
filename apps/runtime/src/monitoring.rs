use crate::{
    convert,
    dispatch::{Failure, Invocation},
    ids, liveness, monitoring_provider,
};
use ycoding_core::{observability::memory, ycoding_store::analytics::operations};
use ycoding_protocol::v5;

const MAX_INTEGER: u64 = 9_007_199_254_740_991;
const STALE_MS: u64 = 120_000;

fn rpc_label(rpc: operations::Rpc) -> Option<&'static str> {
    static LABELS: std::sync::LazyLock<std::collections::BTreeMap<u32, [String; 2]>> =
        std::sync::LazyLock::new(|| {
            ycoding_protocol::OPERATIONS
                .iter()
                .map(|op| {
                    (
                        op.operation_id,
                        [
                            format!("local:{}", op.diagnostic_name),
                            format!("remote:{}", op.diagnostic_name),
                        ],
                    )
                })
                .collect()
        });
    Some(LABELS.get(&rpc.operation)?[usize::from(rpc.remote)].as_str())
}

fn number(value: u64) -> Result<u64, Failure> {
    if value <= MAX_INTEGER {
        Ok(value)
    } else {
        Err(invalid())
    }
}
fn finite(value: f64) -> Result<f64, Failure> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(invalid())
    }
}
fn text(value: &str) -> Result<v5::LosslessString, Failure> {
    if !value.is_empty() && value.encode_utf16().count() <= 128 {
        Ok(convert::text(value))
    } else {
        Err(invalid())
    }
}
fn invalid() -> Failure {
    Failure::Unavailable("Monitoring data cannot be encoded".into())
}
fn availability(now: u64, generated: u64) -> i32 {
    if now.saturating_sub(generated) > STALE_MS {
        v5::MonitoringAvailability::Stale as i32
    } else {
        v5::MonitoringAvailability::Fresh as i32
    }
}

pub async fn get(
    _: Invocation,
    _: v5::MonitoringGetRequest,
) -> Result<v5::MonitoringGetResult, Failure> {
    let now = number(ids::now_millis().max(0) as u64)?;
    let live = v5::MonitoringLive {
        state: if liveness::stalled() {
            v5::MonitoringState::Stalled as i32
        } else {
            v5::MonitoringState::Healthy as i32
        },
        observed_at_ms: now,
        rss_bytes: memory::resident_bytes().map(number).transpose()?,
        cpu_pct: memory::cpu_percent_since_last_reading()
            .map(finite)
            .transpose()?,
    };
    let mut historical = v5::MonitoringHistorical {
        availability: v5::MonitoringAvailability::Unavailable as i32,
        generated_at_ms: None,
        window_start_ms: None,
        runtime_generation: None,
        version: None,
        build: None,
        dropped_samples: None,
        rows: vec![],
        incidents: vec![],
        regressions: vec![],
    };
    let prepared_history = (|| -> Result<(), Failure> {
        if let Some(report) = operations::latest() {
            historical.availability = availability(now, report.generated_at_ms);
            historical.generated_at_ms = Some(number(report.generated_at_ms)?);
            historical.window_start_ms = Some(number(report.window_start_ms)?);
            historical.runtime_generation = Some(number(report.runtime_generation)?);
            historical.version = Some(text(&report.version)?);
            historical.build = if report.build.is_empty() {
                None
            } else {
                Some(text(&report.build)?)
            };
            historical.dropped_samples = Some(number(report.dropped_samples)?);
            historical.rows = report
                .rows
                .iter()
                .map(|row| {
                    Ok(v5::MonitoringRow {
                        metric: text(row.metric.as_str())?,
                        unit: text(row.metric.unit())?,
                        samples: number(row.samples)?,
                        failures: number(row.failures)?,
                        mean: finite(row.mean)?,
                        p50: row.p50.map(finite).transpose()?,
                        p95: row.p95.map(finite).transpose()?,
                        p99: row.p99.map(finite).transpose()?,
                        generated_at_ms: None,
                        window_start_ms: None,
                        last_observed_at_ms: Some(number(row.last_observed_at_ms)?),
                        cohort: row
                            .rpc
                            .and_then(rpc_label)
                            .or(row.cohort)
                            .map(text)
                            .transpose()?,
                    })
                })
                .collect::<Result<_, Failure>>()?;
            historical.incidents = report
                .incidents
                .iter()
                .map(|row| {
                    Ok(v5::MonitoringIncident {
                        metric: text(row.metric.as_str())?,
                        outcome: text(row.outcome.as_str())?,
                        at_ms: number(row.at_ms)?,
                        preceding_samples: number(row.preceding_samples)?,
                        class: text(row.class.as_str())?,
                        key_matches: number(row.key_matches)?,
                        occurrences: number(row.occurrences)?,
                    })
                })
                .collect::<Result<_, Failure>>()?;
            historical.regressions = report
                .regressions
                .iter()
                .map(|row| {
                    Ok(v5::MonitoringRegression {
                        metric: text(row.metric.as_str())?,
                        baseline_version: text(&row.baseline_version)?,
                        baseline_build: if row.baseline_build.is_empty() {
                            None
                        } else {
                            Some(text(&row.baseline_build)?)
                        },
                        baseline_samples: number(row.baseline_samples)?,
                        current_samples: number(row.current_samples)?,
                        change_fraction: finite(row.change_fraction)?,
                        workload: row.workload.map(u64::from),
                        matched_hours: number(row.matched_hours)?,
                    })
                })
                .collect::<Result<_, Failure>>()?;
            if let Some(row) = monitoring_provider::terminal_render() {
                historical.rows.push(v5::MonitoringRow {
                    metric: text("tui_render")?,
                    unit: text("milliseconds")?,
                    samples: number(row.samples)?,
                    failures: 0,
                    mean: finite(row.mean_ms)?,
                    p50: Some(finite(row.p50_ms)?),
                    p95: Some(finite(row.p95_ms)?),
                    p99: None,
                    generated_at_ms: Some(number(row.generated_at_ms)?),
                    window_start_ms: Some(number(row.window_start_ms)?),
                    last_observed_at_ms: None,
                    cohort: None,
                });
            }
            if historical.rows.len() > 4096
                || historical.incidents.len() > 4096
                || historical.regressions.len() > 4096
            {
                return Err(invalid());
            }
        }
        Ok(())
    })();
    if prepared_history.is_err() {
        historical = v5::MonitoringHistorical {
            availability: v5::MonitoringAvailability::Unavailable as i32,
            generated_at_ms: None,
            window_start_ms: None,
            runtime_generation: None,
            version: None,
            build: None,
            dropped_samples: None,
            rows: vec![],
            incidents: vec![],
            regressions: vec![],
        };
    }
    let provider = (|| -> Result<_, Failure> {
        Ok(if let Some(report) = monitoring_provider::latest() {
            v5::MonitoringProvider {
                availability: availability(now, report.generated_at_ms),
                generated_at_ms: Some(number(report.generated_at_ms)?),
                window_start_ms: Some(number(report.window_start_ms)?),
                samples: Some(number(report.samples)?),
                completed: Some(number(report.completed)?),
                failed: Some(number(report.failed)?),
                cancelled: Some(number(report.cancelled)?),
                first_token_samples: Some(number(report.first_token_samples)?),
                first_token_p95_ms: report.first_token_p95_ms.map(finite).transpose()?,
                total_samples: Some(number(report.total_samples)?),
                total_p95_ms: report.total_p95_ms.map(finite).transpose()?,
                generation_samples: Some(number(report.generation_samples)?),
                generation_tokens_per_second: report
                    .generation_tokens_per_second
                    .map(finite)
                    .transpose()?,
            }
        } else {
            v5::MonitoringProvider {
                availability: v5::MonitoringAvailability::Unavailable as i32,
                generated_at_ms: None,
                window_start_ms: None,
                samples: None,
                completed: None,
                failed: None,
                cancelled: None,
                first_token_samples: None,
                first_token_p95_ms: None,
                total_samples: None,
                total_p95_ms: None,
                generation_samples: None,
                generation_tokens_per_second: None,
            }
        })
    })()
    .unwrap_or(v5::MonitoringProvider {
        availability: v5::MonitoringAvailability::Unavailable as i32,
        generated_at_ms: None,
        window_start_ms: None,
        samples: None,
        completed: None,
        failed: None,
        cancelled: None,
        first_token_samples: None,
        first_token_p95_ms: None,
        total_samples: None,
        total_p95_ms: None,
        generation_samples: None,
        generation_tokens_per_second: None,
    });
    let tasks = monitoring_provider::tasks()
        .map(|report| {
            Ok::<_, Failure>(v5::MonitoringTasks {
                availability: availability(now, report.generated_at_ms),
                generated_at_ms: Some(number(report.generated_at_ms)?),
                window_start_ms: Some(number(report.window_start_ms)?),
                samples: Some(number(report.samples)?),
                nonterminal: Some(number(report.nonterminal)?),
                completed: Some(number(report.completed)?),
                failed: Some(number(report.failed)?),
                cancelled: Some(number(report.cancelled)?),
                lost: Some(number(report.lost)?),
                unknown: Some(number(report.unknown)?),
            })
        })
        .transpose()
        .ok()
        .flatten()
        .unwrap_or_else(|| v5::MonitoringTasks {
            availability: v5::MonitoringAvailability::Unavailable as i32,
            ..Default::default()
        });
    Ok(v5::MonitoringGetResult {
        data: v5::MonitoringData {
            scope: v5::MonitoringScope::Machine as i32,
            live,
            historical,
            provider: Some(provider),
            tasks: Some(tasks),
        },
    })
}

#[test]
fn all_registered_rpc_labels_are_fixed_bounded_and_distinguish_transport() {
    let mut seen = std::collections::BTreeSet::new();
    for op in ycoding_protocol::OPERATIONS.iter() {
        for remote in [false, true] {
            let rpc = operations::Rpc {
                operation: op.operation_id,
                remote,
            };
            assert!(seen.insert(rpc.encode().unwrap()));
            let label = rpc_label(rpc).unwrap();
            assert!(label.encode_utf16().count() <= 128);
            assert_eq!(
                label.split_once(':'),
                Some((
                    if remote { "remote" } else { "local" },
                    op.diagnostic_name.as_str()
                ))
            );
        }
    }
}
