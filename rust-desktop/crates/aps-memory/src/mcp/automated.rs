//! Frozen offline evidence. Tool calls do not reopen files or accept arguments.
use super::args::Mode;
use aps_memory::diagnosis::{DiagnosisSession, automation};
use aps_platform::CancellationToken;
use serde_json::{Value, json};

pub(super) struct FrozenEvidence(Vec<Tool>);

struct Tool {
    name: &'static str,
    description: &'static str,
    payload: Value,
}

impl FrozenEvidence {
    pub(super) fn open(mode: Mode, cancel: &CancellationToken) -> Result<Self, String> {
        let tools = match mode {
            Mode::Diagnosis { root, run } => {
                let run = DiagnosisSession::load(&root, &run)?;
                vec![
                    Tool {
                        name: "memory_diagnosis_summary",
                        description: "Frozen evidence for the diagnosis run selected at startup.",
                        payload: automation::summary(&run)?,
                    },
                    Tool {
                        name: "memory_diagnosis_verify",
                        description: "Digest verification of archived heaps performed at startup.",
                        payload: automation::verify(&root, &run, cancel)?,
                    },
                ]
            }
            Mode::Comparison {
                root,
                before,
                after,
            } => vec![Tool {
                name: "memory_diagnosis_compare",
                description: "Frozen before/after evidence for the run groups selected at startup.",
                payload: automation::comparison(&automation::recompare(&root, &before, &after)?)?,
            }],
            Mode::Shark(path) => vec![Tool {
                name: "memory_shark_summary",
                description: "Frozen summary of an external Shark/LeakCanary report selected at startup.",
                payload: automation::shark_summary(
                    &aps_memory::shark::load_report(&path).map_err(|error| error.to_string())?,
                )?,
            }],
            Mode::Hprof(_) => return Err("Invalid MCP evidence mode".into()),
        };
        Ok(Self(tools))
    }

    pub(super) fn tools(&self) -> Value {
        json!({"tools":self.0.iter().map(|tool| json!({
            "name":tool.name, "description":tool.description,
            "inputSchema":{"type":"object","additionalProperties":false}
        })).collect::<Vec<_>>()})
    }

    pub(super) fn call(&self, name: &str, args: &Value) -> Result<Value, (i64, String)> {
        if !args.as_object().is_some_and(serde_json::Map::is_empty) {
            return Err((-32602, "Frozen tools require empty arguments".into()));
        }
        self.0
            .iter()
            .find(|tool| tool.name == name)
            .map(|tool| tool.payload.clone())
            .ok_or((-32001, "unknown memory tool".into()))
    }
}
