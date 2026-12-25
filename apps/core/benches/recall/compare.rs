use super::eligibility::{percentile, rate};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Records<'a> = BTreeMap<&'a str, &'a Value>;

pub fn compare(old: &Value, new: &Value) -> Result<Value, String> {
    ["short", "long"]
        .into_iter()
        .map(|length| {
            let shape = shape(&records(old, length)?, &records(new, length)?)
                .map_err(|error| format!("{length}: {error}"))?;
            Ok((length.to_owned(), shape))
        })
        .collect::<Result<serde_json::Map<_, _>, String>>()
        .map(Value::Object)
}

fn records<'a>(report: &'a Value, length: &str) -> Result<Records<'a>, String> {
    let list = report[length]["queries"]
        .as_array()
        .ok_or_else(|| format!("{length}: no queries"))?;
    list.iter().try_fold(Records::new(), |mut records, record| {
        let id = record["id"]
            .as_str()
            .ok_or_else(|| format!("{length}: a record has no ID"))?;
        match records.insert(id, record) {
            Some(_) => Err(format!("{length}: duplicate ID {id}")),
            None => Ok(records),
        }
    })
}

fn shape(old: &Records, new: &Records) -> Result<Value, String> {
    let ids = old.keys().chain(new.keys()).collect::<BTreeSet<_>>();
    let mut shared = Vec::new();
    for id in &ids {
        let (Some(before), Some(after)) = (old.get(*id), new.get(*id)) else {
            continue;
        };
        if before["positive"] != after["positive"] {
            return Err(format!("{id} is positive on one side only"));
        }
        if before["outcome"] == "searched" && after["outcome"] == "searched" {
            shared.push((*before, *after));
        }
    }
    let positives = shared
        .iter()
        .filter(|(record, _)| record["positive"] == true)
        .count();
    let negatives = shared.len() - positives;
    let side = |records: &Records, pick: fn(&(&Value, &Value)) -> Value| {
        let compared = shared.iter().map(pick).collect::<Vec<_>>();
        let hits = |positive: bool| {
            compared
                .iter()
                .filter(|record| record["positive"] == positive && record["hit"] == true)
                .count()
        };
        let apart = |outcome: &str| {
            records
                .iter()
                .filter(|(_, record)| record["outcome"] == outcome)
                .map(|(id, _)| *id)
                .collect::<Vec<_>>()
        };
        let mut samples = compared
            .iter()
            .filter_map(|record| record["latency_us"].as_u64().map(u128::from))
            .collect::<Vec<_>>();
        samples.sort_unstable();
        let latency = (!samples.is_empty()).then(|| {
            json!({
                "p50_us": percentile(&samples, 50),
                "p95_us": percentile(&samples, 95),
                "p99_us": percentile(&samples, 99),
            })
        });
        json!({
            "found": hits(true),
            "recall_at_5": rate(hits(true), positives),
            "false_hits": hits(false),
            "false_hit_rate": rate(hits(false), negatives),
            "denied": apart("denied"),
            "skipped": apart("skipped"),
            "budget": apart("budget"),
            "missing": ids.iter().filter(|id| !records.contains_key(**id)).collect::<Vec<_>>(),
            "latency": latency,
        })
    };
    Ok(json!({
        "questions": ids.len(),
        "compared": shared.len(),
        "positives": positives,
        "negatives": negatives,
        "old": side(old, |(before, _)| (*before).clone()),
        "new": side(new, |(_, after)| (*after).clone()),
    }))
}
