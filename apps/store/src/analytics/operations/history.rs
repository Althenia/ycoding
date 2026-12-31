use super::{
    BATCH_LIMIT, DAY_MS, Error, FILENAME, HOUR_MS, INCIDENT_LIMIT, Identity, Incident, MINUTE_MS,
    Metric, MetricSummary, Outcome, Regression, Report, StoredSample,
};
use crate::analytics::numeric;
use duckdb::{Row, params};
use std::path::Path;

const RAW_LIMIT: u64 = 500_000;
const HOURLY_LIMIT: u64 = 65_536;
const PRUNE_BATCH: u64 = 8192;
const ROLLUP_RETENTION_MS: u64 = 30 * DAY_MS;

const SCHEMA: &str = "
    CREATE SEQUENCE IF NOT EXISTS operations_boot;
    CREATE TABLE IF NOT EXISTS operations_raw (
        generation UBIGINT NOT NULL,
        at_ms UBIGINT NOT NULL,
        metric VARCHAR NOT NULL,
        value UBIGINT NOT NULL,
        outcome VARCHAR NOT NULL,
        workload USMALLINT NOT NULL,
        preceding_samples UBIGINT NOT NULL,
        key_matches UBIGINT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS operations_hourly (
        hour_ms UBIGINT NOT NULL,
        version VARCHAR NOT NULL,
        build VARCHAR NOT NULL,
        metric VARCHAR NOT NULL,
        workload USMALLINT NOT NULL,
        samples UBIGINT NOT NULL,
        failures UBIGINT NOT NULL,
        total HUGEINT NOT NULL,
        minimum UBIGINT NOT NULL,
        maximum UBIGINT NOT NULL,
        ok_total HUGEINT NOT NULL,
        PRIMARY KEY (hour_ms, version, build, metric, workload)
    );
    CREATE TEMP TABLE operations_ingest AS SELECT * FROM operations_raw LIMIT 0;
";

const ROLLUP: &str = "
    INSERT INTO operations_hourly
      SELECT (at_ms // $1) * $1 AS hour_ms, $2, $3, metric, workload,
             count(*), count(*) FILTER (WHERE outcome != 'ok'), sum(value::HUGEINT),
             min(value), max(value), sum(CASE WHEN outcome = 'ok' THEN value::HUGEINT ELSE 0 END)
        FROM operations_ingest GROUP BY hour_ms, metric, workload
    ON CONFLICT DO UPDATE SET
      samples = operations_hourly.samples + excluded.samples,
      failures = operations_hourly.failures + excluded.failures,
      total = operations_hourly.total + excluded.total,
      minimum = least(operations_hourly.minimum, excluded.minimum),
      maximum = greatest(operations_hourly.maximum, excluded.maximum),
      ok_total = operations_hourly.ok_total + excluded.ok_total
";

const SUMMARIES: &str = "
    SELECT metric, count(*), count(*) FILTER (WHERE outcome != 'ok'),
           sum(value::HUGEINT)::DOUBLE / count(*),
           CASE WHEN count(*) >= 5 THEN quantile_cont(value::DOUBLE, 0.5) END,
           CASE WHEN count(*) >= 20 THEN quantile_cont(value::DOUBLE, 0.95) END,
           CASE WHEN count(*) >= 100 THEN quantile_cont(value::DOUBLE, 0.99) END,
           max(at_ms), CASE WHEN starts_with(metric, 'media_') THEN workload WHEN metric IN ('rpc_read_micros', 'rpc_write_micros') THEN workload WHEN metric = 'cancel_latency_micros' AND workload IN (1, 2) THEN workload WHEN metric = 'transcript_cold_window' AND workload IN (1, 2, 3) THEN workload WHEN metric IN ('transcript_snapshot_read_micros', 'transcript_snapshot_serialize_micros', 'transcript_snapshot_bytes') AND workload IN (1, 2, 3, 4) THEN workload WHEN metric IN ('transcript_export_work_micros', 'transcript_export_serialize_micros', 'transcript_export_bytes') AND workload IN (1, 2) THEN workload WHEN (starts_with(metric, 'recall_') AND metric != 'recall_micros') OR metric = 'harness_evaluation' OR (starts_with(metric, 'provider_') AND metric != 'provider_quota_refresh') THEN workload ELSE 0 END AS cohort,
           CASE WHEN metric IN ('provider_quota_refresh','model_fallback','quota_model_fallback') THEN outcome END AS settlement
      FROM operations_raw WHERE generation = $1 AND at_ms BETWEEN $2 AND $3
      GROUP BY metric, cohort, settlement ORDER BY metric, cohort, settlement
";

const INCIDENTS: &str = "
    SELECT metric, outcome, at_ms, preceding_samples, key_matches, occurrences
      FROM (
        SELECT metric, outcome, at_ms, preceding_samples, key_matches,
               count(*) OVER batch AS occurrences,
               row_number() OVER (batch ORDER BY at_ms DESC, rowid DESC) AS rank
          FROM operations_raw
          WHERE generation = $1 AND at_ms BETWEEN $2 AND $3
            AND (outcome != 'ok' OR metric = $6)
          WINDOW batch AS (PARTITION BY metric, outcome, at_ms // $4)
      ) WHERE rank = 1 ORDER BY at_ms DESC, metric, outcome LIMIT $5
";

const REGRESSIONS: &str = "
    WITH baseline AS (
      SELECT version, build FROM operations_hourly
       WHERE hour_ms >= $1 AND hour_ms < $2
         AND (version != $3 OR (build != $4 AND build != '' AND $4 != ''))
       GROUP BY version, build ORDER BY max(hour_ms) DESC, version, build LIMIT 1
    ), current_hours AS (
      SELECT metric, workload, hour_ms // $5 % 24 AS utc_hour, samples - failures AS observed,
             ok_total::DOUBLE / (samples - failures) AS mean
        FROM operations_hourly
       WHERE version = $3 AND build = $4 AND workload > 0 AND samples - failures >= 5
         AND hour_ms >= greatest($8, $6) AND hour_ms < $7
    ), baseline_hours AS (
      SELECT metric, workload, hour_ms // $5 % 24 AS utc_hour, samples - failures AS observed,
             ok_total::DOUBLE / (samples - failures) AS mean
        FROM operations_hourly JOIN baseline USING (version, build)
       WHERE hour_ms >= $1 AND hour_ms < $2 AND workload > 0 AND samples - failures >= 5
       QUALIFY row_number() OVER (PARTITION BY metric, workload, utc_hour ORDER BY hour_ms DESC) = 1
    ), matched AS (
      SELECT current_hours.metric, current_hours.workload,
             sum(baseline_hours.observed)::UBIGINT AS baseline_samples,
             sum(current_hours.observed)::UBIGINT AS current_samples,
             count(*) AS matched_hours, avg(baseline_hours.mean) AS baseline_mean,
             avg(current_hours.mean) AS current_mean
        FROM current_hours JOIN baseline_hours USING (metric, workload, utc_hour)
       GROUP BY current_hours.metric, current_hours.workload
       HAVING matched_hours >= 2 AND baseline_samples >= 32 AND current_samples >= 32 AND baseline_mean > 0
    )
    SELECT metric, workload, version, build, baseline_samples, current_samples, matched_hours,
           current_mean / baseline_mean - 1 AS change_fraction
      FROM matched CROSS JOIN baseline
     WHERE metric IN ($9, $10, $11, $12) AND current_mean >= baseline_mean * 1.20
     ORDER BY change_fraction DESC, metric, workload LIMIT 32
";

pub(super) struct Group {
    pub(super) rpc: Option<super::Rpc>,
    pub(super) cohort: Option<&'static str>,
}

pub(super) fn group(
    metric: Metric,
    workload: u16,
    settlement: Option<String>,
) -> Result<Group, Error> {
    Ok(Group {
        rpc: matches!(metric, Metric::RpcReadMicros | Metric::RpcWriteMicros)
            .then(|| super::Rpc::decode(workload))
            .flatten(),
        cohort: match (metric, workload, settlement.as_deref()) {
            (Metric::TranscriptColdWindow, workload, _) => {
                super::TranscriptColdReason::label(workload)
            }
            (
                Metric::TranscriptSnapshotReadMicros
                | Metric::TranscriptSnapshotSerializeMicros
                | Metric::TranscriptSnapshotBytes,
                workload,
                _,
            ) => super::TranscriptSnapshotCohort::label(workload),
            (
                Metric::TranscriptExportWorkMicros
                | Metric::TranscriptExportSerializeMicros
                | Metric::TranscriptExportBytes
                | Metric::CancelLatencyMicros,
                workload,
                _,
            ) => super::TranscriptExportCohort::label(workload),
            (metric, workload, None) if metric.as_str().starts_with("media_") => {
                super::MediaCohort::label(workload)
            }
            (metric, workload, None) if metric.as_str().starts_with("provider_") => {
                super::ProviderRoute::label(workload)
            }
            (Metric::HarnessEvaluation, 1, _) => Some("native_dry_run"),
            (Metric::HarnessEvaluation, 2, _) => Some("fixture"),
            (Metric::HarnessEvaluation, 3, _) => Some("reflection"),
            (Metric::HarnessEvaluation, 4, _) => Some("skip_capacity"),
            (Metric::HarnessEvaluation, 5, _) => Some("skip_scope"),
            (Metric::HarnessEvaluation, 6, _) => Some("skip_evidence"),
            (Metric::HarnessEvaluation, 7, _) => Some("skip_trial"),
            (Metric::HarnessEvaluation, 8, _) => Some("abstained"),
            (Metric::HarnessEvaluation, 9, _) => Some("skip_limit"),
            (Metric::ModelFallback | Metric::QuotaModelFallback, _, Some("ok")) => {
                Some("completed")
            }
            (_, _, Some(outcome)) => Some(Outcome::parse(outcome)?.as_str()),
            _ => super::recall::workload_label(metric, workload)
                .or_else(|| super::ranking::workload_label(metric, workload)),
        },
    })
}

pub(super) struct History {
    pub(super) connection: numeric::Native,
    identity: Identity,
    generation: u64,
    boot_ms: u64,
    raw_rows: u64,
}

impl History {
    pub(super) fn open(
        root: &Path,
        bytes: u64,
        identity: &Identity,
        boot_ms: u64,
    ) -> Result<Self, Error> {
        let connection = numeric::open_operations(root, bytes)?;
        connection.execute_batch(SCHEMA)?;
        let generation =
            connection.query_row("SELECT nextval('operations_boot')::UBIGINT", [], |row| {
                row.get(0)
            })?;
        let raw_rows =
            connection.query_row("SELECT count(*) FROM operations_raw", [], |row| row.get(0))?;
        Ok(Self {
            connection,
            identity: identity.clone(),
            generation,
            boot_ms,
            raw_rows,
        })
    }

    pub(super) fn append(&mut self, batch: &[StoredSample]) -> Result<usize, Error> {
        let accepted = batch
            .len()
            .min(BATCH_LIMIT)
            .min(RAW_LIMIT.saturating_sub(self.raw_rows) as usize);
        if accepted == 0 {
            return Ok(0);
        }
        let transaction = self.connection.transaction()?;
        {
            let mut output =
                transaction.appender_to_catalog_and_db("operations_ingest", "temp", "main")?;
            for sample in &batch[..accepted] {
                output.append_row(params![
                    self.generation,
                    sample.at_ms,
                    sample.metric.as_str(),
                    sample.value,
                    sample.outcome.as_str(),
                    sample.workload,
                    sample.preceding_samples,
                    sample.key_matches
                ])?;
            }
            output.flush()?;
        }
        transaction.execute(
            ROLLUP,
            params![HOUR_MS, &self.identity.version, &self.identity.build],
        )?;
        transaction.execute_batch("INSERT INTO operations_raw SELECT * FROM operations_ingest; DELETE FROM operations_ingest;")?;
        transaction.commit()?;
        self.raw_rows += accepted as u64;
        Ok(accepted)
    }

    pub(super) fn prune(&mut self, now: u64) -> Result<bool, Error> {
        let transaction = self.connection.transaction()?;
        let raw = transaction.execute(
            "DELETE FROM operations_raw WHERE rowid IN (
                 SELECT rowid FROM operations_raw WHERE at_ms < $1 LIMIT $2
             )",
            params![now.saturating_sub(DAY_MS), PRUNE_BATCH],
        )? as u64;
        let hourly = transaction.execute(
            "DELETE FROM operations_hourly WHERE rowid IN (
                 SELECT rowid FROM operations_hourly WHERE hour_ms < $1 LIMIT $2
             )",
            params![
                (now / HOUR_MS * HOUR_MS).saturating_sub(ROLLUP_RETENTION_MS),
                PRUNE_BATCH
            ],
        )? as u64;
        let hourly_rows: u64 =
            transaction.query_row("SELECT count(*) FROM operations_hourly", [], |row| {
                row.get(0)
            })?;
        let overflow = hourly_rows.saturating_sub(HOURLY_LIMIT);
        if overflow > 0 {
            transaction.execute(
                "DELETE FROM operations_hourly WHERE rowid IN (
                     SELECT rowid FROM operations_hourly ORDER BY hour_ms, samples, rowid LIMIT $1
                 )",
                [overflow.min(PRUNE_BATCH)],
            )?;
        }
        transaction.commit()?;
        self.raw_rows = self.raw_rows.saturating_sub(raw);
        Ok(raw == PRUNE_BATCH || hourly == PRUNE_BATCH || overflow > PRUNE_BATCH)
    }

    pub(super) fn report(&self, now: u64, dropped_samples: u64) -> Result<Report, Error> {
        let window_start_ms = now.saturating_sub(DAY_MS).max(self.boot_ms.min(now));
        let mut summary = self.connection.prepare_cached(SUMMARIES)?;
        let rows = summary
            .query_map(params![self.generation, window_start_ms, now], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get::<_, Option<String>>(9)?,
                ))
            })?
            .map(|row| {
                let (
                    metric,
                    samples,
                    failures,
                    mean,
                    p50,
                    p95,
                    p99,
                    last_observed_at_ms,
                    workload,
                    settlement,
                ) = row?;
                let metric = Metric::parse(&metric)?;
                let Group { rpc, cohort } = group(metric, workload, settlement)?;
                Ok(MetricSummary {
                    metric,
                    rpc,
                    cohort,
                    last_observed_at_ms,
                    samples,
                    failures,
                    mean,
                    p50,
                    p95,
                    p99,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut incident_query = self.connection.prepare_cached(INCIDENTS)?;
        let incidents = incident_query
            .query_map(
                params![
                    self.generation,
                    window_start_ms,
                    now,
                    MINUTE_MS,
                    INCIDENT_LIMIT as u64,
                    Metric::MemoryTransition.as_str()
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )?
            .map(|row| {
                let (metric, outcome, at_ms, preceding_samples, key_matches, occurrences) = row?;
                let metric = Metric::parse(&metric)?;
                Ok(Incident {
                    metric,
                    outcome: Outcome::parse(&outcome)?,
                    class: metric.incident_class(),
                    at_ms,
                    preceding_samples,
                    key_matches,
                    occurrences,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;

        let hour = now / HOUR_MS * HOUR_MS;
        let mut regression_query = self.connection.prepare_cached(REGRESSIONS)?;
        let regressions = regression_query
            .query_map(
                params![
                    hour.saturating_sub(ROLLUP_RETENTION_MS),
                    self.boot_ms / HOUR_MS * HOUR_MS,
                    &self.identity.version,
                    &self.identity.build,
                    HOUR_MS,
                    hour.saturating_sub(DAY_MS),
                    hour,
                    self.boot_ms.div_ceil(HOUR_MS) * HOUR_MS,
                    Metric::RpcReadMicros.as_str(),
                    Metric::RpcWriteMicros.as_str(),
                    Metric::RuntimeRssBytes.as_str(),
                    Metric::RuntimeCpuMicros.as_str(),
                ],
                |row: &Row<'_>| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                },
            )?
            .map(|row| {
                let (
                    metric,
                    workload,
                    baseline_version,
                    baseline_build,
                    baseline_samples,
                    current_samples,
                    matched_hours,
                    change_fraction,
                ) = row?;
                Ok(Regression {
                    metric: Metric::parse(&metric)?,
                    workload: Some(workload),
                    baseline_version,
                    baseline_build,
                    baseline_samples,
                    current_samples,
                    matched_hours,
                    change_fraction,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Report {
            generated_at_ms: now,
            window_start_ms,
            runtime_generation: self.generation,
            version: self.identity.version.clone(),
            build: self.identity.build.clone(),
            dropped_samples,
            rows,
            incidents,
            regressions,
        })
    }

    pub(super) fn sizes(&self, root: &Path) -> Result<[(Metric, u64); 4], Error> {
        let length = |name: &str| match std::fs::symlink_metadata(root.join(name)) {
            Ok(metadata) if metadata.is_file() => Ok(metadata.len()),
            Ok(_) => Err(Error::Configuration),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error.into()),
        };
        let (memory, spill) = self.connection.query_row(
            "SELECT coalesce(sum(memory_usage_bytes), 0)::UBIGINT,
                    coalesce(sum(temporary_storage_bytes), 0)::UBIGINT FROM duckdb_memory()",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok([
            (Metric::AnalyticsDatabaseBytes, length(FILENAME)?),
            (
                Metric::AnalyticsWalBytes,
                length(&format!("{FILENAME}.wal"))?,
            ),
            (Metric::AnalyticsMemoryBytes, memory),
            (Metric::AnalyticsSpillBytes, spill),
        ])
    }
}

#[cfg(test)]
mod projection_contract {
    #[test]
    fn rpc_phase_and_route_survive_the_prepared_projection() {
        let rule = super::SUMMARIES.split_once("END AS cohort").unwrap().0;
        for metric in [
            super::Metric::RpcReadMicros,
            super::Metric::RpcWriteMicros,
            super::Metric::CancelLatencyMicros,
            super::Metric::TranscriptColdWindow,
        ] {
            assert!(
                rule.contains(&format!("'{}'", metric.as_str())),
                "{} loses the producer workload",
                metric.as_str()
            );
        }
    }
}
