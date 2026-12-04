use super::*;
use serde_json::{Value, json};

pub const FORMAT: &str = "aps-memory-diagnosis-evidence-v1";
const MAX_EVIDENCE_FIELDS: usize = 24;

fn digest(value: &Value) -> Result<String, String> {
    let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    let mut hasher = SourceDigestBuilder::default();
    hasher.update(&bytes);
    Ok(hasher.finish().to_hex())
}

fn envelope(kind: &str, observed: Value) -> Result<Value, String> {
    let mut result = json!({
        "schema": FORMAT,
        "kind": kind,
        "observed": observed,
        "limitations": [
            "Not proof of a leak, causal attribution, source location, or successful repair.",
            "Unavailable metrics remain null. Not reported is not proof of absence."
        ],
    });
    let id = digest(&result)?;
    result["evidenceId"] = json!(format!("memory-diagnosis:{id}"));
    Ok(result)
}

pub fn summary(run: &DiagnosisSession) -> Result<Value, String> {
    run.validate()?;
    let stages = run
        .markers
        .iter()
        .map(|marker| {
            let samples = run
                .samples
                .iter()
                .filter(|s| run.stage_for_interval(s.start_ms, s.end_ms) == Some(marker.stage));
            let mut count = 0;
            let mut successful = 0;
            let mut latest = None;
            for row in samples {
                count += 1;
                if row.error.is_none() {
                    successful += 1;
                    latest = Some(row);
                }
            }
            json!({
                "stage": marker.stage, "startMs": marker.at_ms, "sampleCount": count,
                "successfulSamples": successful, "latestPssKiB": latest.and_then(|s| s.pss_kib),
                "latestRssKiB": latest.and_then(|s| s.rss_kib),
            })
        })
        .collect::<Vec<_>>();
    let heaps = run.heaps.iter().map(|heap| {
        let observation = heap.observation.as_ref().map(|h| json!({
            "objects":h.object_count, "shallowBytes":h.shallow_bytes, "retainedBytes":h.retained_bytes,
            "leakCandidates":h.leak_suspects,"destroyedActivities":h.destroyed_activity_count,
            "holdingFieldCoverageComplete":h.holding_fields_complete,
            "holdingFieldCandidateGroups":h.holding_fields.len(),
        }));
        json!({"sha256":heap.sha256,"stage":heap.stage,"startMs":heap.start_ms,"endMs":heap.end_ms,
            "installedBuildObserved":heap.build_verified, "observation":observation})
    }).collect::<Vec<_>>();
    let mut observed = json!({
        "state":run.state,"endedMs":run.ended_ms,"samplingIntervalMs":run.sample_interval_ms,
        "installedBuildObserved":run.build.is_some(),"stages":stages,"heaps":heaps
    });
    if let Some(origin) = &run.origin {
        let metric_digest = origin
            .metric
            .as_ref()
            .map(|metric| {
                let bytes = serde_json::to_vec(metric).map_err(|error| error.to_string())?;
                Ok::<_, String>(SourceDigest::hash_reader(bytes.as_slice(), 4096)?.to_hex())
            })
            .transpose()?;
        observed["liveOrigin"] = json!({
                "recordingDigest":origin.recording_digest,"targetIndex":origin.target_index,
                "sourceStartMs":origin.source_start_ms,"sourceEndMs":origin.source_end_ms,
            "metricDigest":metric_digest,
                "baselineImported":false
        });
    }
    envelope("summary", observed)
}

pub fn comparison(report: &DiagnosisComparison) -> Result<Value, String> {
    let metric =
        |value: &Option<MetricComparison>| {
            value.as_ref().map(|m| json!({
        "beforeMedian":m.before_median.to_string(),"afterMedian":m.after_median.to_string(),
        "beforeMin":m.before_min.to_string(),"beforeMax":m.before_max.to_string(),
        "afterMin":m.after_min.to_string(),"afterMax":m.after_max.to_string(),
        "beforeRounds":m.before_samples,"afterRounds":m.after_samples,
    }))
        };
    // Field names and scenario text are intentionally omitted from the shared projection.
    let fields = report
        .holding_fields
        .iter()
        .take(MAX_EVIDENCE_FIELDS)
        .map(|h| {
            json!({
                "beforeReported": h.before_observed_runs,"beforeEligible":h.before_eligible_runs,
                "afterReported":h.after_observed_runs,"afterEligible":h.after_eligible_runs
            })
        })
        .collect::<Vec<_>>();
    envelope(
        "comparison",
        json!({
            "direction":"after_vs_before","withinRunDelta":"cooldown_minus_baseline",
            "beforeRounds":report.before_rounds,"afterRounds":report.after_rounds,
            "installedBuildsObserved":report.builds_observed,"metrics":{
                "pssKiB":metric(&report.pss_kib),"rssKiB":metric(&report.rss_kib),
                "heapObjects":metric(&report.object_count),"shallowBytes":metric(&report.shallow_bytes),
                "retainedBytes":metric(&report.retained_bytes),"leakCandidates":metric(&report.leak_suspects),
                "destroyedActivities":metric(&report.destroyed_activity_count),
            },
            "representativeHoldingFieldCounts":fields,
            "holdingFieldsTruncated":report.holding_fields_truncated || report.holding_fields.len()>fields.len()
        }),
    )
}

/// Offline volume evidence. Separate schema from the existing AI/MCP approval body.
pub fn usage_summary(run: &DiagnosisSession) -> Result<Value, String> {
    run.validate()?;
    let point = |value: Option<usage::UsagePoint>| {
        value.map(|point| json!({"kib": point.kib, "sampleEndMs": point.at_ms}))
    };
    let coverage = |stage: usage::StageUsage| json!({"attempted": stage.attempted, "observed": stage.observed, "continuous": stage.continuous});
    let categories = usage::summarize(run).iter().map(|row| json!({
        "category": row.category.key(),
        "baseline": point(row.baseline_endpoint),
        "reproductionPeak": point(row.reproduction_peak),
        "reproductionPlatform": point(row.reproduction_platform),
        "cooldown": point(row.cooldown_endpoint),
        "finding": row.finding().map(usage::UsageFinding::key),
        "coverage": {"baseline":coverage(row.baseline),"reproduction":coverage(row.reproduce),"cooldown":coverage(row.cooldown)}
    })).collect::<Vec<_>>();
    usage_envelope(
        "summary",
        json!({"categories":categories,"samplingIntervalMs":run.sample_interval_ms,"state":run.state}),
    )
}

pub fn usage_comparison(report: &DiagnosisComparison) -> Result<Value, String> {
    let metric =
        |value: &Option<MetricComparison>| {
            value.as_ref().map(|m| json!({
        "beforeMedian":m.before_median.to_string(),"afterMedian":m.after_median.to_string(),
        "beforeMin":m.before_min.to_string(),"beforeMax":m.before_max.to_string(),
        "afterMin":m.after_min.to_string(),"afterMax":m.after_max.to_string(),
        "beforeRounds":m.before_samples,"afterRounds":m.after_samples,
    }))
        };
    let categories = report
        .usage
        .iter()
        .map(|row| {
            json!({
                "category":row.category.key(),
                "peakMinusBaseline":metric(&row.peak_minus_baseline),
                "platformMinusBaseline":metric(&row.platform_minus_baseline),
                "cooldownMinusBaseline":metric(&row.cooldown_minus_baseline),
            })
        })
        .collect::<Vec<_>>();
    usage_envelope(
        "comparison",
        json!({"direction":"after_vs_before","categories":categories,
        "beforeRounds":report.before_rounds,"afterRounds":report.after_rounds,"installedBuildsObserved":report.builds_observed}),
    )
}

fn usage_envelope(kind: &str, observed: Value) -> Result<Value, String> {
    let mut body = json!({
        "schema":"aps-memory-classified-pss-v1","source":"android-meminfo-app-summary",
        "unit":"KiB","kind":kind,"observed":observed,
        "limitations":[
            "Unobserved values are null. Observed peaks may miss between-sample spikes.",
            "Category PSS is not object size, sampled allocation bytes, or GPU residency; not a source attribution or fix verdict."
        ],
    });
    let id = digest(&body)?;
    body["evidenceId"] = json!(format!("classified-pss:{id}"));
    Ok(body)
}

pub fn verify(
    root: &Path,
    run: &DiagnosisSession,
    cancel: &aps_platform::CancellationToken,
) -> Result<Value, String> {
    run.validate()?;
    for heap in &run.heaps {
        if cancel.is_cancelled() {
            return Err("Diagnosis verification cancelled".into());
        }
        run.open_heap(root, heap)?;
    }
    if cancel.is_cancelled() {
        return Err("Diagnosis verification cancelled".into());
    }
    let summary = summary(run)?;
    envelope(
        "verification",
        json!({"summaryEvidenceId":summary["evidenceId"],"checkedHeapDigests":run.heaps.len()}),
    )
}

pub fn recompare(
    root: &Path,
    before: &[String],
    after: &[String],
) -> Result<DiagnosisComparison, String> {
    check_comparison_size(before.len(), after.len())?;
    let load = |ids: &[String]| {
        ids.iter()
            .map(|id| {
                let mut run = DiagnosisSession::load(root, id)?;
                // A/B never uses raw meminfo; do not retain up to 64 raw receipts.
                for sample in &mut run.samples {
                    sample.raw = None;
                }
                Ok(run)
            })
            .collect::<Result<Vec<_>, String>>()
    };
    compare_validated_runs(&load(before)?, &load(after)?)
}

/// Summarize external producer claims without exporting imported strings, object
/// IDs, paths or chains. The desktop can inspect those locally.
pub fn shark_summary(report: &crate::shark::SharkReport) -> Result<Value, String> {
    envelope(
        "externalShark",
        json!({
            "producer": report.producer.as_str(),
            "reportSha256": report.report_sha256,
            "declaresHprofDigest": report.hprof_sha256.is_some(),
            "findingsTotal": report.coverage.findings_total,
            "findingsIncluded": report.coverage.findings_included,
            "chainsTruncated": report.coverage.chains_truncated,
        }),
    )
}

#[test]
fn evidence_is_stable_bounded_and_omits_local_identity() {
    let run = DiagnosisSession::new(
        "unit".into(),
        "private scene".into(),
        DiagnosisProcess {
            serial: "secret-device".into(),
            pid: 7,
            process_name: "example".into(),
            package_name: "example".into(),
            boot_id: "00000000-0000-0000-0000-000000000001".into(),
            start_ticks: 1,
        },
        2000,
        1,
    );
    let mut run = run.unwrap();
    run.record_sample(DiagnosisSample {
        start_ms: 1,
        end_ms: 2,
        raw: Some("private meminfo".into()),
        pss_kib: Some(13),
        rss_kib: None,
        swap_pss_kib: None,
        breakdown: Default::default(),
        error: None,
    })
    .unwrap();
    let out = summary(&run).unwrap();
    assert_eq!(out, summary(&run).unwrap());
    assert_eq!(out["observed"]["stages"][0]["latestPssKiB"], 13);
    for token in [
        "private scene",
        "secret-device",
        "private meminfo",
        "example",
    ] {
        assert!(!out.to_string().contains(token));
    }
    let ab = comparison(&DiagnosisComparison::default()).unwrap();
    assert_eq!(ab["observed"]["direction"], "after_vs_before");
    assert!(ab["observed"]["metrics"]["retainedBytes"].is_null());
    assert_ne!(ab["evidenceId"], out["evidenceId"]);
}
