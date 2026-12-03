//! Bounded, local metric-display preferences. No device identities or samples.

use super::meminfo::{MetricKey, MetricSection, MetricUnit};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    path::Path,
};

const MAX_BYTES: usize = 256 * 1024;
const MAX_METRICS: usize = 256;
const MAX_LABEL_BYTES: usize = 256;

pub(super) fn load(path: &Path) -> Result<BTreeSet<MetricKey>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() || metadata.file_type().is_symlink() => {
            return Err("Metric favorites must be a regular application-owned file".into());
        }
        Ok(metadata) if metadata.len() > MAX_BYTES as u64 => {
            return Err("Metric favorites exceed the byte limit".into());
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error.to_string()),
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|error| error.to_string())?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("Metric favorites exceed the byte limit".into());
    }
    decode(&bytes)
}

pub(super) fn save(path: &Path, keys: &BTreeSet<MetricKey>) -> Result<(), String> {
    // An invalid pre-existing preference is evidence, not permission to replace
    // it with an empty/default list. Surface the error and preserve its bytes.
    load(path)?;
    if keys.len() > MAX_METRICS {
        return Err("Too many favorite metrics".into());
    }
    let metrics = keys
        .iter()
        .map(|key| {
            validate_key(key)?;
            Ok(json!({
                "section": section_name(key.section),
                "category": key.category,
                "measure": key.measure,
                "unit": unit_name(key.unit),
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let bytes = serde_json::to_vec(&json!({"version": 1, "metrics": metrics}))
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("Metric favorites exceed the byte limit".into());
    }
    aps_platform::atomic_write(path, &bytes).map_err(|error| error.to_string())
}

fn decode(bytes: &[u8]) -> Result<BTreeSet<MetricKey>, String> {
    let invalid = || "Invalid or unsupported metric favorites; original file preserved".to_owned();
    let value: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let object = value.as_object().ok_or_else(invalid)?;
    if object.len() != 2 || object.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(invalid());
    }
    let entries = object
        .get("metrics")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if entries.len() > MAX_METRICS {
        return Err("Too many favorite metrics".into());
    }
    let mut keys = BTreeSet::new();
    for entry in entries {
        let object = entry.as_object().ok_or_else(invalid)?;
        if object.len() != 4 {
            return Err(invalid());
        }
        let text = |field| {
            object
                .get(field)
                .and_then(Value::as_str)
                .ok_or_else(invalid)
        };
        let section = match text("section")? {
            "summary" => MetricSection::Summary,
            "detail" => MetricSection::Detail,
            "objects" => MetricSection::Objects,
            "sql" => MetricSection::Sql,
            "budget" => MetricSection::Budget,
            _ => return Err(invalid()),
        };
        let unit = match text("unit")? {
            "kib" => MetricUnit::Kib,
            "count" => MetricUnit::Count,
            _ => return Err(invalid()),
        };
        let key = MetricKey {
            section,
            category: text("category")?.to_owned(),
            measure: text("measure")?.to_owned(),
            unit,
        };
        validate_key(&key)?;
        if !keys.insert(key) {
            return Err("Duplicate favorite metric; original file preserved".into());
        }
    }
    Ok(keys)
}

fn validate_key(key: &MetricKey) -> Result<(), String> {
    for text in [&key.category, &key.measure] {
        if text.trim().is_empty()
            || text.len() > MAX_LABEL_BYTES
            || text.chars().any(char::is_control)
        {
            return Err("Favorite metric labels must be bounded, nonempty text".into());
        }
    }
    Ok(())
}

fn section_name(section: MetricSection) -> &'static str {
    match section {
        MetricSection::Summary => "summary",
        MetricSection::Detail => "detail",
        MetricSection::Objects => "objects",
        MetricSection::Sql => "sql",
        MetricSection::Budget => "budget",
    }
}

fn unit_name(unit: MetricUnit) -> &'static str {
    match unit {
        MetricUnit::Kib => "kib",
        MetricUnit::Count => "count",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(section: MetricSection, unit: MetricUnit) -> MetricKey {
        MetricKey {
            section,
            category: "Vendor memory".into(),
            measure: "PSS".into(),
            unit,
        }
    }

    #[test]
    fn preferences_roundtrip_exact_metric_semantics_without_process_data() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let path = temp.path().join("settings").join("favorites.json");
        assert!(load(&path).unwrap().is_empty());
        let keys = BTreeSet::from([
            key(MetricSection::Summary, MetricUnit::Kib),
            key(MetricSection::Detail, MetricUnit::Kib),
            key(MetricSection::Summary, MetricUnit::Count),
        ]);
        save(&path, &keys).unwrap();
        assert_eq!(load(&path).unwrap(), keys);
        let bytes = fs::read(&path).unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(!text.contains("serial"));
        assert!(!text.contains("pid"));
        save(&path, &BTreeSet::new()).unwrap();
        assert!(load(&path).unwrap().is_empty());
    }

    #[test]
    fn invalid_versions_unknown_fields_and_duplicate_metrics_are_rejected() {
        let row = json!({"section":"summary", "category":"Vendor", "measure":"PSS", "unit":"kib"});
        for value in [
            json!({"version":2,"metrics":[]}),
            json!({"version":1,"metrics":[],"extra":true}),
            json!({"version":1,"metrics":[row.clone(),row.clone()]}),
            json!({"version":1,"metrics":[{"section":"summary","category":"X","measure":"PSS","unit":"kib","extra":0}]}),
            json!({"version":1,"metrics":[{"section":"unknown","category":"X","measure":"PSS","unit":"kib"}]}),
            json!({"version":1,"metrics":[{"section":"summary","category":"X","measure":"PSS","unit":"bytes"}]}),
        ] {
            assert!(
                decode(&serde_json::to_vec(&value).unwrap()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn corrupt_or_oversize_preferences_are_never_overwritten_by_save() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let path = temp.path().join("favorites.json");
        for bytes in [b"broken JSON".to_vec(), vec![b' '; MAX_BYTES + 1]] {
            fs::write(&path, &bytes).unwrap();
            assert!(load(&path).is_err());
            assert!(save(&path, &BTreeSet::new()).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn entry_limits_and_control_characters_are_not_persisted() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let path = temp.path().join("favorites.json");
        let many = (0..=MAX_METRICS)
            .map(|index| MetricKey {
                category: format!("Vendor {index}"),
                ..key(MetricSection::Summary, MetricUnit::Kib)
            })
            .collect();
        assert!(save(&path, &many).is_err());
        assert!(!path.exists());
        for label in [
            "".to_owned(),
            "bad\nlabel".to_owned(),
            "x".repeat(MAX_LABEL_BYTES + 1),
        ] {
            let mut metric = key(MetricSection::Summary, MetricUnit::Kib);
            metric.category = label;
            assert!(save(&path, &BTreeSet::from([metric])).is_err());
            assert!(!path.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn preferences_refuse_symlinks_instead_of_replacing_user_links() {
        let temp = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let target = temp.path().join("target.json");
        let path = temp.path().join("favorites.json");
        save(&target, &BTreeSet::new()).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(load(&path).is_err());
        assert!(save(&path, &BTreeSet::new()).is_err());
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}
