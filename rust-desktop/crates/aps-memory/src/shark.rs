//! Validated offline LeakCanary/Shark interchange. Producer claims are not APS
//! HPROF findings, and a matching digest establishes byte identity, not trust.

use aps_contracts::{SourceDigest, SourceDigestBuilder};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const FORMAT: &str = "aps-shark-report";
pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_REPORT_BYTES: usize = 1024 * 1024;
pub const MAX_FINDINGS: usize = 200;
pub const MAX_CHAIN_NODES: usize = 16;
const MAX_TEXT_BYTES: usize = 512;
const MAX_VERSION_BYTES: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum SharkProducer {
    LeakCanary,
    Shark,
}

impl SharkProducer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LeakCanary => "LeakCanary",
            Self::Shark => "Shark",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharkCoverage {
    /// Findings known to the producer, not a count of all leaks in the heap.
    pub findings_total: u64,
    pub findings_included: u64,
    /// True if any trace omitted nodes, independently of findings coverage.
    pub chains_truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharkChainNode {
    pub class_name: String,
    pub field_name: Option<String>,
    pub node_kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharkFinding {
    pub signature: String,
    pub class_name: String,
    pub retained_bytes: Option<u64>,
    /// Unsigned 64-bit HPROF ID; serialized as hex to avoid JSON number rounding.
    #[serde(default, with = "hex_object_id")]
    pub object_id: Option<u64>,
    /// Producer-provided path in reporting order (root to leak when complete).
    pub chain: Vec<SharkChainNode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharkReport {
    pub report_sha256: String,
    pub hprof_sha256: Option<String>,
    pub producer: SharkProducer,
    pub producer_version: String,
    pub coverage: SharkCoverage,
    pub findings: Vec<SharkFinding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HprofBinding {
    Unbound,
    NoActiveSnapshot,
    Mismatch,
    ExactMatch,
}

impl SharkReport {
    /// Callers must supply a digest of the active, HPROF-worker-verified bytes.
    pub fn hprof_binding(&self, active_sha256: Option<&str>) -> HprofBinding {
        match (self.hprof_sha256.as_deref(), active_sha256) {
            (None, _) => HprofBinding::Unbound,
            (Some(_), None) => HprofBinding::NoActiveSnapshot,
            (Some(bound), Some(active)) if bound == active => HprofBinding::ExactMatch,
            (Some(_), Some(_)) => HprofBinding::Mismatch,
        }
    }

    pub fn linked_object(&self, finding_index: usize, active_sha256: Option<&str>) -> Option<u64> {
        if self.hprof_binding(active_sha256) != HprofBinding::ExactMatch {
            return None;
        }
        self.findings.get(finding_index)?.object_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharkError {
    Unreadable,
    SizeLimit,
    UnsupportedFormat,
    InvalidReport,
}

impl std::fmt::Display for SharkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unreadable => "Cannot read a regular offline Shark report file",
            Self::SizeLimit => "Offline Shark report exceeds the 1 MiB input limit",
            Self::UnsupportedFormat => "Only aps-shark-report schema version 1 is supported",
            Self::InvalidReport => "Invalid offline Shark report fields or coverage",
        })
    }
}

impl std::error::Error for SharkError {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header {
    format: String,
    schema_version: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireReport {
    format: String,
    schema_version: u32,
    producer: SharkProducer,
    producer_version: String,
    hprof_sha256: Option<String>,
    coverage: SharkCoverage,
    findings: Vec<SharkFinding>,
}

pub fn load_report(path: &Path) -> Result<SharkReport, SharkError> {
    let metadata = path.metadata().map_err(|_| SharkError::Unreadable)?;
    check_file(&metadata)?;
    let file = File::open(path).map_err(|_| SharkError::Unreadable)?;
    check_file(&file.metadata().map_err(|_| SharkError::Unreadable)?)?;
    let mut bytes = Vec::new();
    file.take((MAX_REPORT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| SharkError::Unreadable)?;
    parse_report(&bytes)
}

fn check_file(metadata: &std::fs::Metadata) -> Result<(), SharkError> {
    if !metadata.is_file() {
        return Err(SharkError::Unreadable);
    }
    if metadata.len() > MAX_REPORT_BYTES as u64 {
        return Err(SharkError::SizeLimit);
    }
    Ok(())
}

pub fn parse_report(bytes: &[u8]) -> Result<SharkReport, SharkError> {
    if bytes.len() > MAX_REPORT_BYTES {
        return Err(SharkError::SizeLimit);
    }
    let Header {
        format,
        schema_version,
    } = serde_json::from_slice(bytes).map_err(|_| SharkError::InvalidReport)?;
    if format != FORMAT || schema_version != SCHEMA_VERSION {
        return Err(SharkError::UnsupportedFormat);
    }
    let WireReport {
        format: _format,
        schema_version: _schema_version,
        producer,
        producer_version,
        hprof_sha256,
        coverage,
        findings,
    } = serde_json::from_slice(bytes).map_err(|_| SharkError::InvalidReport)?;

    if !valid_text(&producer_version, MAX_VERSION_BYTES)
        || findings.len() > MAX_FINDINGS
        || coverage.findings_included != findings.len() as u64
        || coverage.findings_total < coverage.findings_included
        || coverage.chains_truncated && findings.is_empty()
        || findings.iter().any(|finding| {
            !valid_text(&finding.signature, MAX_TEXT_BYTES)
                || !valid_text(&finding.class_name, MAX_TEXT_BYTES)
                || finding.chain.len() > MAX_CHAIN_NODES
                || finding.chain.iter().any(|node| {
                    !valid_text(&node.class_name, MAX_TEXT_BYTES)
                        || !valid_text(&node.node_kind, MAX_TEXT_BYTES)
                        || node
                            .field_name
                            .as_deref()
                            .is_some_and(|field| !valid_text(field, MAX_TEXT_BYTES))
                })
        })
    {
        return Err(SharkError::InvalidReport);
    }
    let hprof_sha256 = hprof_sha256
        .map(|digest| SourceDigest::from_hex(&digest).map(SourceDigest::to_hex))
        .transpose()
        .map_err(|_| SharkError::InvalidReport)?;
    let mut digest = SourceDigestBuilder::default();
    digest.update(bytes);

    Ok(SharkReport {
        report_sha256: digest.finish().to_hex(),
        hprof_sha256,
        producer,
        producer_version,
        coverage,
        findings,
    })
}

fn valid_text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= limit
        && !value.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

mod hex_object_id {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u64>, D::Error> {
        let Some(text) = Option::<String>::deserialize(deserializer)? else {
            return Ok(None);
        };
        text.strip_prefix("0x")
            .filter(|hex| {
                !hex.is_empty()
                    && hex.len() <= 16
                    && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            .filter(|id| *id != 0)
            .map(Some)
            .ok_or_else(|| D::Error::custom("invalid HPROF object ID"))
    }

    pub(super) fn serialize<S: Serializer>(
        value: &Option<u64>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(id) => serializer.serialize_str(&format!("0x{id:x}")),
            None => serializer.serialize_none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn fixture() -> Value {
        json!({
            "format": "aps-shark-report",
            "schemaVersion": 1,
            "producer": "Shark",
            "producerVersion": "2.14",
            "hprofSha256": "A".repeat(64),
            "coverage": { "findingsTotal": 2, "findingsIncluded": 1, "chainsTruncated": false },
            "findings": [{
                "signature": "abc.def",
                "className": "app.Screen",
                "objectId": "0xffffffffffffffff",
                "retainedBytes": 123,
                "chain": [{ "className": "app.Ref", "fieldName": "screen", "nodeKind": "GC root" }]
            }]
        })
    }

    fn parse(value: Value) -> Result<SharkReport, SharkError> {
        parse_report(&serde_json::to_vec(&value).unwrap())
    }

    #[test]
    fn preserves_external_claims_and_digests_exact_report_bytes() {
        let value = fixture();
        let report = parse(value.clone()).unwrap();
        assert_eq!(report.producer, SharkProducer::Shark);
        assert_eq!(report.producer_version, "2.14");
        assert_eq!(report.coverage.findings_total, 2);
        assert_eq!(report.coverage.findings_included, 1);
        assert_eq!(report.findings[0].retained_bytes, Some(123));
        assert_eq!(
            report.findings[0].chain[0].field_name.as_deref(),
            Some("screen")
        );
        let pretty = serde_json::to_vec_pretty(&value).unwrap();
        let other = parse_report(&pretty).unwrap();
        assert_ne!(report.report_sha256, other.report_sha256);
        assert_eq!(report.findings, other.findings);
    }

    #[test]
    fn object_links_require_the_active_verified_heap_digest() {
        let value = fixture();
        let report = parse(value.clone()).unwrap();
        assert_eq!(report.hprof_binding(None), HprofBinding::NoActiveSnapshot);
        assert_eq!(
            report.hprof_binding(Some(&"b".repeat(64))),
            HprofBinding::Mismatch
        );
        assert_eq!(report.linked_object(0, None), None);
        assert_eq!(report.linked_object(0, Some(&"b".repeat(64))), None);
        assert_eq!(
            report.linked_object(0, Some(&"a".repeat(64))),
            Some(u64::MAX)
        );
        assert_eq!(report.linked_object(1, Some(&"a".repeat(64))), None);

        let mut unbound = value;
        unbound["hprofSha256"] = Value::Null;
        let unbound = parse(unbound).unwrap();
        assert_eq!(unbound.findings[0].object_id, Some(u64::MAX));
        assert_eq!(
            unbound.hprof_binding(Some(&"a".repeat(64))),
            HprofBinding::Unbound
        );
        assert_eq!(unbound.linked_object(0, Some(&"a".repeat(64))), None);
    }

    #[test]
    fn rejects_bad_versions_fields_coverage_and_untrusted_display_text() {
        let mut value = fixture();
        value["schemaVersion"] = json!(2);
        assert_eq!(parse(value), Err(SharkError::UnsupportedFormat));
        for (pointer, bad) in [
            ("/producer", json!("unknown")),
            ("/producerVersion", json!("x".repeat(MAX_VERSION_BYTES + 1))),
            ("/hprofSha256", json!("a".repeat(63))),
            ("/coverage/findingsIncluded", json!(0)),
            ("/coverage/findingsTotal", json!(0)),
            ("/findings/0/signature", json!("\u{202e}disguised")),
            ("/findings/0/objectId", json!(15)),
            ("/findings/0/objectId", json!("0x0")),
            ("/findings/0/chain/0/fieldName", json!("line\nbreak")),
        ] {
            let mut value = fixture();
            *value.pointer_mut(pointer).unwrap() = bad;
            assert_eq!(parse(value), Err(SharkError::InvalidReport), "{pointer}");
        }
        let mut value = fixture();
        value["typo"] = json!("not accepted");
        assert_eq!(parse(value), Err(SharkError::InvalidReport));
        assert_eq!(parse_report(b"{"), Err(SharkError::InvalidReport));
    }

    #[test]
    fn documented_fixture_is_a_standalone_report() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tools/memory-shark-fixture/report-v1.json");
        let report = load_report(&path).unwrap();
        assert_eq!(report.hprof_binding(None), HprofBinding::Unbound);
        assert_eq!(report.coverage.findings_included, 1);
        assert_eq!(report.findings[0].chain.len(), 2);
        assert_eq!(
            load_report(path.parent().unwrap()),
            Err(SharkError::Unreadable)
        );
    }

    #[test]
    fn rejects_arrays_and_inputs_beyond_presentation_limits() {
        assert_eq!(
            parse_report(&vec![b' '; MAX_REPORT_BYTES + 1]),
            Err(SharkError::SizeLimit)
        );
        let mut value = fixture();
        value["findings"][0]["chain"] = json!(vec![
            value["findings"][0]["chain"][0].clone();
            MAX_CHAIN_NODES + 1
        ]);
        assert_eq!(parse(value), Err(SharkError::InvalidReport));
        let mut value = fixture();
        value["findings"] = json!(vec![value["findings"][0].clone(); MAX_FINDINGS + 1]);
        value["coverage"]["findingsTotal"] = json!(MAX_FINDINGS + 1);
        value["coverage"]["findingsIncluded"] = json!(MAX_FINDINGS + 1);
        assert_eq!(parse(value), Err(SharkError::InvalidReport));
    }
}
