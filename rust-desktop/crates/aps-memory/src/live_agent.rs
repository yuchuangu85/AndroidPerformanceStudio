//! Poll snapshots from an explicitly bound, app-owned debug producer. This
//! parser authorizes no device operation. The transport must verify the same
//! selected boot/process instance before and after reading a snapshot.

use crate::{
    diagnosis::DiagnosisProcess,
    shark::{MAX_REPORT_BYTES, SharkError, SharkReport, parse_report},
};
use aps_json::{JsonError, Limits, Value};
use std::{fmt, sync::Arc};

/// Bounds both the transport and parser. The report is a JSON string in the
/// envelope, and its UTF-8 bytes after unescaping have a separate 1 MiB cap.
pub const MAX_LIVE_AGENT_BYTES: usize = 2 * MAX_REPORT_BYTES + 4096;
const PROTOCOL_VERSION: u64 = 1;
const FIELD_COUNT: usize = 10;
const SNAPSHOT_LIMITS: Limits = Limits {
    max_bytes: MAX_LIVE_AGENT_BYTES as u64,
    max_depth: 1,
    max_nodes: FIELD_COUNT + 1,
    max_string_bytes: MAX_REPORT_BYTES,
    max_collection_items: FIELD_COUNT,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveAgentStatus {
    Watching,
    Retained,
    Analyzing,
    Completed,
    Failed,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LiveAgentReport {
    pub report: SharkReport,
    /// Exact producer JSON for explicit offline export without changing the SHA.
    pub json: String,
}

impl fmt::Debug for LiveAgentReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveAgentReport")
            .field("report_sha256", &self.report.report_sha256)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAgentObservation {
    pub sequence: u64,
    pub status: LiveAgentStatus,
    pub retained_count: Option<u64>,
    pub report: Option<Arc<LiveAgentReport>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveAgentError {
    InvalidTarget,
    SizeLimit,
    InvalidSnapshot,
    UnsupportedVersion,
    WrongTarget,
    SessionChanged,
    SequenceConflict,
    InvalidReport(SharkError),
}

impl fmt::Display for LiveAgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidTarget => "Live Agent requires one verified process instance",
            Self::SizeLimit => "Live Agent snapshot exceeds the input budget",
            Self::InvalidSnapshot => "Live Agent snapshot is malformed or incomplete",
            Self::UnsupportedVersion => "Unsupported live Agent protocol version",
            Self::WrongTarget => "Live Agent snapshot does not match the selected process",
            Self::SessionChanged => "Live Agent session changed; reconnect explicitly",
            Self::SequenceConflict => "Live Agent sequence changed unexpectedly",
            Self::InvalidReport(error) => return write!(f, "Invalid live Agent report: {error}"),
        })
    }
}

impl std::error::Error for LiveAgentError {}

/// Binds one desktop connection to an observed Android process instance and a
/// single producer session. A file can outlive the producer, so a valid first
/// read does not authorize publishing. Require a later increasing heartbeat.
pub struct LiveAgentSession {
    expected: DiagnosisProcess,
    last: Option<(String, LiveAgentObservation)>,
}

impl LiveAgentSession {
    pub fn new(expected: DiagnosisProcess) -> Result<Self, LiveAgentError> {
        expected
            .identity()
            .map_err(|_| LiveAgentError::InvalidTarget)?;
        Ok(Self {
            expected,
            last: None,
        })
    }

    /// `None` is either the first heartbeat or an unchanged polling result.
    /// Errors are terminal for the transport. Gaps are allowed: polling is not
    /// a lossless event history and may skip intermediate producer states.
    pub fn observe(
        &mut self,
        bytes: &[u8],
    ) -> Result<Option<LiveAgentObservation>, LiveAgentError> {
        let value = aps_json::parse_slice(bytes, SNAPSHOT_LIMITS).map_err(|error| match error {
            JsonError::TooLarge => LiveAgentError::SizeLimit,
            _ => LiveAgentError::InvalidSnapshot,
        })?;
        let fields = value
            .as_object()
            .filter(|fields| fields.len() == FIELD_COUNT)
            .ok_or(LiveAgentError::InvalidSnapshot)?;
        let get = |name: &str| fields.get(name).ok_or(LiveAgentError::InvalidSnapshot);
        let number = |name: &str| get(name)?.as_u64().ok_or(LiveAgentError::InvalidSnapshot);
        let text = |name: &str| get(name)?.as_str().ok_or(LiveAgentError::InvalidSnapshot);
        if number("protocolVersion")? != PROTOCOL_VERSION {
            return Err(LiveAgentError::UnsupportedVersion);
        }
        if number("pid")? != u64::from(self.expected.pid)
            || number("startTicks")? != self.expected.start_ticks
            || text("packageName")? != self.expected.package_name
            || text("processName")? != self.expected.process_name
        {
            return Err(LiveAgentError::WrongTarget);
        }
        let session_id = text("sessionId")?;
        let sequence = number("sequence")?;
        if session_id.len() != 32
            || !session_id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            || sequence == 0
        {
            return Err(LiveAgentError::InvalidSnapshot);
        }
        let status = match text("status")? {
            "watching" => LiveAgentStatus::Watching,
            "retained" => LiveAgentStatus::Retained,
            "analyzing" => LiveAgentStatus::Analyzing,
            "completed" => LiveAgentStatus::Completed,
            "failed" => LiveAgentStatus::Failed,
            _ => return Err(LiveAgentError::InvalidSnapshot),
        };
        let retained_count = match get("retainedCount")? {
            Value::Null => None,
            number => Some(number.as_u64().ok_or(LiveAgentError::InvalidSnapshot)?),
        };
        let report_json = match (status, get("report")?) {
            (LiveAgentStatus::Completed, Value::String(json)) => Some(json.as_str()),
            (LiveAgentStatus::Completed, _) | (_, Value::String(_)) => {
                return Err(LiveAgentError::InvalidSnapshot);
            }
            (_, Value::Null) => None,
            _ => return Err(LiveAgentError::InvalidSnapshot),
        };

        let previous_report = if let Some((previous_session, previous)) = &self.last {
            if session_id != previous_session {
                return Err(LiveAgentError::SessionChanged);
            }
            let old_report = previous.report.as_ref();
            if sequence < previous.sequence {
                return Err(LiveAgentError::SequenceConflict);
            }
            if sequence == previous.sequence {
                return if status == previous.status
                    && retained_count == previous.retained_count
                    && report_json == old_report.map(|report| report.json.as_str())
                {
                    Ok(None)
                } else {
                    Err(LiveAgentError::SequenceConflict)
                };
            }
            old_report
        } else {
            None
        };
        let report = match report_json {
            Some(json) => {
                if let Some(existing) = previous_report.filter(|old| old.json == json) {
                    Some(Arc::clone(existing))
                } else {
                    let report =
                        parse_report(json.as_bytes()).map_err(LiveAgentError::InvalidReport)?;
                    Some(Arc::new(LiveAgentReport {
                        report,
                        json: json.to_owned(),
                    }))
                }
            }
            None => None,
        };
        let observation = LiveAgentObservation {
            sequence,
            status,
            retained_count,
            report,
        };
        let already_seen = self.last.is_some();
        self.last = Some((session_id.to_owned(), observation.clone()));
        Ok(already_seen.then_some(observation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SESSION: &str = "e38af1bf0c004971af18c46b538ff444";
    const REPORT: &str = include_str!("../../../../tools/memory-shark-fixture/report-v1.json");

    fn agent() -> LiveAgentSession {
        LiveAgentSession::new(DiagnosisProcess {
            serial: "local-test".into(),
            pid: 321,
            process_name: "com.aps.agent:worker".into(),
            package_name: "com.aps.agent".into(),
            boot_id: "01234567-89ab-cdef-0123-456789abcdef".into(),
            start_ticks: 3972,
        })
        .unwrap()
    }

    fn snapshot(sequence: u64, status: &str, count: Option<u64>, report: Option<&str>) -> Value {
        json!({
            "protocolVersion":1,
            "packageName":"com.aps.agent",
            "processName":"com.aps.agent:worker",
            "pid":321,
            "startTicks":3972,
            "sessionId":SESSION,
            "sequence":sequence,
            "status":status,
            "retainedCount":count,
            "report":report,
        })
    }

    fn observe(
        session: &mut LiveAgentSession,
        snapshot: &Value,
    ) -> Result<Option<LiveAgentObservation>, LiveAgentError> {
        session.observe(&serde_json::to_vec(snapshot).unwrap())
    }

    #[test]
    fn first_snapshot_and_repeated_reads_cannot_publish_stale_report() {
        let mut session = agent();
        let first = snapshot(17, "completed", Some(2), Some(REPORT));
        assert_eq!(observe(&mut session, &first), Ok(None));
        assert_eq!(observe(&mut session, &first), Ok(None));
        let next = snapshot(19, "completed", Some(2), Some(REPORT));
        let observation = observe(&mut session, &next).unwrap().unwrap();
        assert_eq!(observation.sequence, 19);
        assert_eq!(observation.status, LiveAgentStatus::Completed);
        let report = observation.report.unwrap();
        assert_eq!(report.json, REPORT);
        assert_eq!(report.report, parse_report(REPORT.as_bytes()).unwrap());
        assert_eq!(observe(&mut session, &next), Ok(None));
        let later = snapshot(22, "completed", Some(2), Some(REPORT));
        let later_report = observe(&mut session, &later)
            .unwrap()
            .unwrap()
            .report
            .unwrap();
        assert!(Arc::ptr_eq(&report, &later_report));
    }

    #[test]
    fn newer_heartbeat_can_skip_intermediate_states_but_not_replace_session() {
        let mut session = agent();
        assert_eq!(
            observe(&mut session, &snapshot(4, "watching", None, None)),
            Ok(None)
        );
        let result = observe(&mut session, &snapshot(8, "failed", Some(0), None))
            .unwrap()
            .unwrap();
        assert_eq!(result.status, LiveAgentStatus::Failed);
        assert_eq!(result.retained_count, Some(0));
        for conflict in [
            snapshot(7, "failed", Some(0), None),
            snapshot(8, "failed", None, None),
            snapshot(8, "retained", Some(0), None),
        ] {
            assert_eq!(
                observe(&mut session, &conflict),
                Err(LiveAgentError::SequenceConflict)
            );
        }
        let mut replacement = snapshot(9, "watching", None, None);
        replacement["sessionId"] = json!("00000000000000000000000000000001");
        assert_eq!(
            observe(&mut session, &replacement),
            Err(LiveAgentError::SessionChanged)
        );
    }

    #[test]
    fn snapshot_cannot_substitute_another_target() {
        for (field, other) in [
            ("pid", json!(322)),
            ("startTicks", json!(3973)),
            ("packageName", json!("com.aps.other")),
            ("processName", json!("com.aps.agent")),
        ] {
            let mut changed = snapshot(1, "watching", None, None);
            changed[field] = other;
            assert_eq!(
                observe(&mut agent(), &changed),
                Err(LiveAgentError::WrongTarget)
            );
        }
    }

    #[test]
    fn malformed_or_ambiguous_envelopes_fail_without_implicitly_accepting_fields() {
        let good = snapshot(1, "watching", None, None);
        let mut extra = good.clone();
        extra["unknown"] = json!(true);
        let mut missing = good.clone();
        missing.as_object_mut().unwrap().remove("retainedCount");
        let mut substituted = missing.clone();
        substituted["unknown"] = Value::Null;
        for invalid in [extra, missing, substituted] {
            assert_eq!(
                observe(&mut agent(), &invalid),
                Err(LiveAgentError::InvalidSnapshot)
            );
        }
        for (field, invalid) in [
            ("retainedCount", json!(-1)),
            ("retainedCount", json!(1.0)),
            ("startTicks", json!("3972")),
            ("sessionId", json!(SESSION.to_uppercase())),
            ("sequence", json!(0)),
            ("status", json!("unknown")),
            ("report", json!({})),
        ] {
            let mut snapshot = good.clone();
            snapshot[field] = invalid;
            assert_eq!(
                observe(&mut agent(), &snapshot),
                Err(LiveAgentError::InvalidSnapshot)
            );
        }
        let duplicate = format!(
            "{{\"sequence\":1,{}",
            good.to_string().trim_start_matches('{')
        );
        assert_eq!(
            agent().observe(duplicate.as_bytes()),
            Err(LiveAgentError::InvalidSnapshot)
        );
        assert_eq!(
            agent().observe(&[0xff]),
            Err(LiveAgentError::InvalidSnapshot)
        );
        let mut newer = good;
        newer["protocolVersion"] = json!(2);
        assert_eq!(
            observe(&mut agent(), &newer),
            Err(LiveAgentError::UnsupportedVersion)
        );
    }

    #[test]
    fn report_validation_requires_completed_and_enforces_both_budgets() {
        for invalid in [
            snapshot(1, "failed", None, Some(REPORT)),
            snapshot(1, "completed", None, None),
        ] {
            assert_eq!(
                observe(&mut agent(), &invalid),
                Err(LiveAgentError::InvalidSnapshot)
            );
        }
        let malformed = snapshot(1, "completed", None, Some("{}"));
        assert_eq!(
            observe(&mut agent(), &malformed),
            Err(LiveAgentError::InvalidReport(SharkError::InvalidReport))
        );
        assert_eq!(
            agent().observe(&vec![b' '; MAX_LIVE_AGENT_BYTES + 1]),
            Err(LiveAgentError::SizeLimit)
        );
        let huge = " ".repeat(MAX_REPORT_BYTES + 1);
        let malicious = snapshot(1, "completed", None, Some(&huge));
        assert_eq!(
            observe(&mut agent(), &malicious),
            Err(LiveAgentError::InvalidSnapshot)
        );
    }
}
