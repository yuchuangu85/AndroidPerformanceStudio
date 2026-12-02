//! Bounded, separate projections of Play cohorts and application exit records.
//! Reports represent producer observations, not individual leak or source evidence.
use aps_contracts::SourceDigest;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::str::FromStr;

pub const PLAY_FORMAT: &str = "aps-memory-play-history";
pub const EXIT_FORMAT: &str = "aps-memory-exit-history";
pub const PLAY_TIME_ZONE: &str = "America/Los_Angeles";
pub const PLAY_COHORT: &str = "OS_PUBLIC";
pub const MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PLAY_PAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PLAY_ROWS: usize = 4_000;
pub const MAX_PLAY_DAYS: u32 = 31;
const PAGE_SIZE: usize = 250;
const MAX_TOKEN_BYTES: usize = 4096;
const MAX_EXIT_ROWS: usize = 32;
// Last representable millisecond in the conventional four-digit civil year.
const MAX_WALL_CLOCK_MS: u64 = 253_402_300_799_999;
const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlayMetric {
    Lmk,
    AnonRssSwap,
    Bitmap,
}

impl FromStr for PlayMetric {
    type Err = String;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        match input {
            "lmk" => Ok(Self::Lmk),
            "anon-rss-swap" => Ok(Self::AnonRssSwap),
            "bitmap" => Ok(Self::Bitmap),
            _ => Err("Select lmk, anon-rss-swap, or bitmap".into()),
        }
    }
}

impl PlayMetric {
    pub fn path_name(&self) -> &'static str {
        match self {
            Self::Lmk => "lmkRateMetricSet",
            Self::AnonRssSwap => "anonRssAndSwapMemoryUsageMetricSet",
            Self::Bitmap => "bitmapMemoryUsageMetricSet",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Lmk => "User-perceived LMK rate",
            Self::AnonRssSwap => "Anonymous RSS + swap percentiles",
            Self::Bitmap => "Bitmap memory percentiles",
        }
    }

    /// Display the provider's exact decimal values without unit conversion.
    pub fn unit_label(&self) -> &'static str {
        "Play-reported decimal (not converted)"
    }

    pub fn metric_names(&self) -> &'static [&'static str] {
        match self {
            Self::Lmk => &[
                "userPerceivedLmkRate",
                "userPerceivedLmkRate7dUserWeighted",
                "userPerceivedLmkRate28dUserWeighted",
                "distinctUsers",
            ],
            Self::AnonRssSwap => &[
                "anonRssAndSwapMemoryUsageP50",
                "anonRssAndSwapMemoryUsageP75",
                "anonRssAndSwapMemoryUsageP90",
                "anonRssAndSwapMemoryUsageP95",
                "anonRssAndSwapMemoryUsageP99",
                "distinctUsers",
            ],
            Self::Bitmap => &[
                "bitmapMemoryUsageP50",
                "bitmapMemoryUsageP75",
                "bitmapMemoryUsageP90",
                "bitmapMemoryUsageP95",
                "bitmapMemoryUsageP99",
                "distinctUsers",
            ],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlayQuery {
    pub package: String,
    /// Inclusive, in the Play daily aggregation time zone.
    pub start: String,
    /// Exclusive, in the Play daily aggregation time zone.
    pub end: String,
    pub metric: PlayMetric,
    pub dimensions: Vec<String>,
}

impl PlayQuery {
    pub fn validate(&self) -> Result<(), String> {
        if !package_name(&self.package) {
            return Err("Invalid Play application ID".into());
        }
        let start = Date::parse(&self.start)?;
        let end = Date::parse(&self.end)?;
        if !end
            .ordinal()
            .checked_sub(start.ordinal())
            .is_some_and(|days| (1..=MAX_PLAY_DAYS).contains(&days))
        {
            return Err(
                "Select a nonempty Play date range of at most 31 days (end exclusive)".into(),
            );
        }
        let mut distinct = BTreeSet::new();
        if self.dimensions.iter().any(|dimension| {
            !matches!(
                dimension.as_str(),
                "versionCode" | "apiLevel" | "deviceModel" | "deviceRamBucket"
            ) || !distinct.insert(dimension)
        }) {
            return Err("Invalid or duplicate Play dimension".into());
        }
        Ok(())
    }

    pub fn request(&self, page_token: Option<&str>) -> Result<Value, String> {
        self.validate()?;
        let date = |date: Date| {
            json!({
                "year": date.year, "month": date.month, "day": date.day,
                "timeZone": {"id": PLAY_TIME_ZONE},
            })
        };
        let mut request = json!({
            "timelineSpec": {
                "aggregationPeriod": "DAILY",
                "startTime": date(Date::parse(&self.start)?),
                "endTime": date(Date::parse(&self.end)?),
            },
            "metrics": self.metric.metric_names(),
            "dimensions": self.dimensions,
            "userCohort": PLAY_COHORT,
            "pageSize": PAGE_SIZE,
        });
        if let Some(token) = page_token {
            if !valid_token(token) {
                return Err("Invalid Play page token".into());
            }
            request["pageToken"] = json!(token);
        }
        Ok(request)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlayRow {
    pub date: String,
    pub dimensions: BTreeMap<String, String>,
    /// A missing key means Play did not supply a value. Decimal strings are
    /// preserved exactly, rather than rounded or multiplied by their cohort.
    pub metrics: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlayHistory {
    pub query: PlayQuery,
    pub rows: Vec<PlayRow>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExitHistory {
    pub package_name: String,
    /// Build doing the export, not necessarily the exited process's build.
    pub producer_version_code: u64,
    pub exported_at_ms: u64,
    pub android_api: u32,
    pub low_memory_kill_report_supported: bool,
    pub requested_records: usize,
    pub records: Vec<ExitRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExitRecord {
    pub process_name: String,
    pub pid: u32,
    pub timestamp_ms: u64,
    pub reason_code: u32,
    pub status: i32,
    /// Last OS memory sample, not a memory value from the instant of exit.
    #[serde(rename = "pssKiB")]
    pub pss_kib: Option<u64>,
    #[serde(rename = "rssKiB")]
    pub rss_kib: Option<u64>,
    pub observed_version_code: Option<u64>,
    pub scene: Option<String>,
    pub retained_candidate_count: Option<u64>,
}

impl ExitRecord {
    pub fn reason_label(&self) -> &'static str {
        match self.reason_code {
            1 => "Exit self",
            2 => "Signaled",
            3 => "System-reported low-memory kill",
            4 => "Crash",
            5 => "Native crash",
            6 => "ANR",
            7 => "Initialization failure",
            8 => "Permission change",
            9 => "Excessive resource usage",
            10 => "User requested",
            11 => "User stopped",
            12 => "Dependency died",
            13 => "Other",
            14 => "Freezer",
            15 => "Package state change",
            16 => "Package updated",
            _ => "Unknown exit reason",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HistoryData {
    Play(PlayHistory),
    Exits(ExitHistory),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryReport {
    pub source_digest: String,
    pub data: HistoryData,
}

#[derive(Debug)]
pub struct PlayPage {
    pub rows: Vec<PlayRow>,
    pub next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiPage {
    #[serde(default)]
    rows: Vec<ApiRow>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiRow {
    aggregation_period: String,
    start_time: ApiDate,
    #[serde(default)]
    dimensions: Vec<ApiDimension>,
    #[serde(default)]
    metrics: Vec<ApiMetric>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiDate {
    year: u32,
    month: u32,
    day: u32,
    hours: Option<u32>,
    minutes: Option<u32>,
    seconds: Option<u32>,
    nanos: Option<u32>,
    time_zone: Option<ApiTimeZone>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiTimeZone {
    id: String,
    #[serde(rename = "version")]
    _version: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiDimension {
    dimension: String,
    string_value: Option<String>,
    int64_value: Option<String>,
    // Labels are translated presentation text, not stable cohort identifiers.
    #[serde(rename = "valueLabel")]
    _value_label: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiMetric {
    metric: String,
    decimal_value: Option<ApiDecimal>,
    // Keep raw response metadata out of the normalized history interchange.
    #[serde(rename = "decimalValueConfidenceInterval")]
    _confidence_interval: Option<ApiConfidenceInterval>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiDecimal {
    // Protobuf may omit an empty string, which the Google type defines as zero.
    #[serde(default)]
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiConfidenceInterval {
    #[serde(rename = "lowerBound")]
    _lower_bound: Option<ApiDecimal>,
    #[serde(rename = "upperBound")]
    _upper_bound: Option<ApiDecimal>,
}

pub fn parse_play_page(query: &PlayQuery, bytes: &[u8]) -> Result<PlayPage, String> {
    query.validate()?;
    let page: ApiPage = decode(parse_json(bytes, MAX_PLAY_PAGE_BYTES, PAGE_SIZE)?)?;
    let invalid = || "Invalid or out-of-scope Play metric row".to_owned();
    let next_page_token = page.next_page_token.filter(|token| !token.is_empty());
    if next_page_token
        .as_ref()
        .is_some_and(|token| !valid_token(token))
    {
        return Err("Invalid Play next-page token".into());
    }
    let mut rows = Vec::with_capacity(page.rows.len());
    for row in page.rows {
        if row.aggregation_period != "DAILY"
            || [
                row.start_time.hours,
                row.start_time.minutes,
                row.start_time.seconds,
                row.start_time.nanos,
            ]
            .into_iter()
            .flatten()
            .any(|value| value != 0)
            || row
                .start_time
                .time_zone
                .is_some_and(|zone| zone.id != PLAY_TIME_ZONE)
        {
            return Err(invalid());
        }
        let date = format!(
            "{:04}-{:02}-{:02}",
            row.start_time.year, row.start_time.month, row.start_time.day
        );
        let mut dimensions = BTreeMap::new();
        for item in row.dimensions {
            let value = match (item.dimension.as_str(), item.string_value, item.int64_value) {
                ("versionCode" | "deviceRamBucket", None, Some(value))
                | ("apiLevel" | "deviceModel", Some(value), None) => value,
                _ => return Err(invalid()),
            };
            if dimensions.insert(item.dimension, value).is_some() {
                return Err(invalid());
            }
        }
        let mut metrics = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for item in row.metrics {
            if !query.metric.metric_names().contains(&item.metric.as_str())
                || !seen.insert(item.metric.clone())
            {
                return Err(invalid());
            }
            if let Some(decimal) = item.decimal_value {
                metrics.insert(
                    item.metric,
                    if decimal.value.is_empty() {
                        "0".into()
                    } else {
                        decimal.value
                    },
                );
            }
        }
        rows.push(PlayRow {
            date,
            dimensions,
            metrics,
        });
    }
    validate_play_rows(query, &rows)?;
    Ok(PlayPage {
        rows,
        next_page_token,
    })
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlayEnvelope {
    format: String,
    schema_version: u32,
    source: String,
    aggregation_period: String,
    time_zone: String,
    user_cohort: String,
    query: PlayQuery,
    rows: Vec<PlayRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExitEnvelope {
    format: String,
    schema_version: u32,
    package_name: String,
    producer_version_code: u64,
    exported_at_ms: u64,
    android_api: u32,
    low_memory_kill_report_supported: bool,
    requested_records: usize,
    records: Vec<ExitRecord>,
}

pub fn play_report(query: PlayQuery, mut rows: Vec<PlayRow>) -> Result<Value, String> {
    query.validate()?;
    validate_play_rows(&query, &rows)?;
    rows.sort_unstable_by(|a, b| (&a.date, &a.dimensions).cmp(&(&b.date, &b.dimensions)));
    let result = serde_json::to_value(PlayEnvelope {
        format: PLAY_FORMAT.into(),
        schema_version: SCHEMA_VERSION,
        source: "play-developer-reporting-v1beta1".into(),
        aggregation_period: "DAILY".into(),
        time_zone: PLAY_TIME_ZONE.into(),
        user_cohort: PLAY_COHORT.into(),
        query,
        rows,
    })
    .map_err(|_| "Cannot encode Play history")?;
    // CLI output must remain importable by the desktop in the same version.
    aps_json::to_vec(&result, limits(MAX_HISTORY_BYTES - 1, MAX_PLAY_ROWS))
        .map_err(|_| "Play history exceeds the local report budget")?;
    Ok(result)
}

pub fn load_history(path: &Path) -> Result<HistoryReport, String> {
    let unreadable = || "Cannot read the selected regular Memory history file".to_owned();
    let check = |metadata: std::fs::Metadata| {
        if !metadata.is_file() {
            Err(unreadable())
        } else if metadata.len() > MAX_HISTORY_BYTES as u64 {
            Err("Memory history exceeds the 4 MiB input limit".into())
        } else {
            Ok(())
        }
    };
    check(path.metadata().map_err(|_| unreadable())?)?;
    let file = File::open(path).map_err(|_| unreadable())?;
    check(file.metadata().map_err(|_| unreadable())?)?;
    let mut bytes = Vec::new();
    file.take((MAX_HISTORY_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    parse_history(&bytes)
}

pub fn parse_history(bytes: &[u8]) -> Result<HistoryReport, String> {
    let value = parse_json(bytes, MAX_HISTORY_BYTES, MAX_PLAY_ROWS)?;
    let data = match value["format"].as_str() {
        Some(PLAY_FORMAT) => {
            let play: PlayEnvelope = decode(value)?;
            if play.format != PLAY_FORMAT
                || play.schema_version != SCHEMA_VERSION
                || play.source != "play-developer-reporting-v1beta1"
                || play.aggregation_period != "DAILY"
                || play.time_zone != PLAY_TIME_ZONE
                || play.user_cohort != PLAY_COHORT
            {
                return Err("Unsupported Play history source, schema, timezone, or cohort".into());
            }
            play.query.validate()?;
            validate_play_rows(&play.query, &play.rows)?;
            HistoryData::Play(PlayHistory {
                query: play.query,
                rows: play.rows,
            })
        }
        Some(EXIT_FORMAT) => {
            let exit: ExitEnvelope = decode(value)?;
            if exit.format != EXIT_FORMAT || exit.schema_version != SCHEMA_VERSION {
                return Err("Unsupported application exit history version".into());
            }
            let exit = ExitHistory {
                package_name: exit.package_name,
                producer_version_code: exit.producer_version_code,
                exported_at_ms: exit.exported_at_ms,
                android_api: exit.android_api,
                low_memory_kill_report_supported: exit.low_memory_kill_report_supported,
                requested_records: exit.requested_records,
                records: exit.records,
            };
            validate_exit(&exit)?;
            HistoryData::Exits(exit)
        }
        _ => {
            return Err(
                "Select an APS Play history or application exit history JSON report".into(),
            );
        }
    };
    let source_digest = SourceDigest::hash_reader(bytes, MAX_HISTORY_BYTES as u64)?.to_hex();
    Ok(HistoryReport {
        source_digest,
        data,
    })
}

fn validate_play_rows(query: &PlayQuery, rows: &[PlayRow]) -> Result<(), String> {
    if rows.len() > MAX_PLAY_ROWS {
        return Err("Play history row limit exceeded".into());
    }
    let mut keys = BTreeSet::new();
    if rows.iter().any(|row| {
        Date::parse(&row.date).is_err()
            || row.date < query.start
            || row.date >= query.end
            || row.dimensions.len() != query.dimensions.len()
            || row
                .dimensions
                .iter()
                .any(|(key, value)| !query.dimensions.contains(key) || !dimension_value(key, value))
            || row.metrics.iter().any(|(key, value)| {
                !query.metric.metric_names().contains(&key.as_str())
                    || !is_nonnegative_decimal(value)
            })
            || !keys.insert((&row.date, &row.dimensions))
    }) {
        return Err("Invalid, duplicate, or out-of-scope Play history row".into());
    }
    Ok(())
}

fn validate_exit(report: &ExitHistory) -> Result<(), String> {
    if !package_name(&report.package_name)
        || report.android_api < 30
        || !(1..=MAX_WALL_CLOCK_MS).contains(&report.exported_at_ms)
        || !(1..=MAX_EXIT_ROWS).contains(&report.requested_records)
        || report.records.len() > report.requested_records
        || report.records.iter().any(|row| {
            row.process_name.len() > 255
                || !row.process_name.split(':').all(package_name)
                || row.pid == 0
                || row.pid > i32::MAX as u32
                || !(1..=MAX_WALL_CLOCK_MS).contains(&row.timestamp_ms)
                || row.pss_kib == Some(0)
                || row.rss_kib == Some(0)
                || row.scene.as_ref().is_some_and(|scene| {
                    scene.is_empty()
                        || scene.len() > 64
                        || !scene
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
        })
    {
        return Err("Invalid application exit records or coverage".into());
    }
    Ok(())
}

fn limits(max_bytes: usize, items: usize) -> aps_json::Limits {
    aps_json::Limits {
        max_bytes: max_bytes as u64,
        max_depth: 12,
        max_nodes: 100_000,
        max_string_bytes: MAX_TOKEN_BYTES,
        max_collection_items: items,
    }
}

fn parse_json(bytes: &[u8], max_bytes: usize, items: usize) -> Result<Value, String> {
    aps_json::parse_slice(bytes, limits(max_bytes, items)).map_err(|error| error.to_string())
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|_| "Invalid Memory history schema or fields".into())
}

fn valid_token(input: &str) -> bool {
    !input.is_empty()
        && input.len() <= MAX_TOKEN_BYTES
        && input.bytes().all(|b| b.is_ascii_graphic())
}

fn package_name(input: &str) -> bool {
    input.len() <= 255
        && input.split('.').all(|part| {
            part.as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn dimension_value(key: &str, value: &str) -> bool {
    if value.is_empty() || value.len() > 128 {
        return false;
    }
    if key == "deviceModel" {
        return value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b));
    }
    value.bytes().all(|b| b.is_ascii_digit()) && value.parse::<i64>().is_ok()
}

fn is_nonnegative_decimal(input: &str) -> bool {
    if input.is_empty()
        || input.len() > 128
        || !input
            .bytes()
            .all(|b| b.is_ascii_digit() || b".+-Ee".contains(&b))
    {
        return false;
    }
    input
        .parse::<f64>()
        .is_ok_and(|num| num.is_finite() && num >= 0.0)
        && !input.starts_with('-')
}

struct Date {
    year: u32,
    month: u32,
    day: u32,
}

impl Date {
    fn parse(input: &str) -> Result<Self, String> {
        let invalid = || "Invalid date; expected YYYY-MM-DD".to_owned();
        if input.len() != 10 {
            return Err(invalid());
        }
        let (year, rest) = input.split_once('-').ok_or_else(invalid)?;
        let (month, day) = rest.split_once('-').ok_or_else(invalid)?;
        let part = |text: &str, width| {
            (text.len() == width && text.bytes().all(|b| b.is_ascii_digit()))
                .then(|| text.parse().ok())
                .flatten()
        };
        let date = Self {
            year: part(year, 4).ok_or_else(invalid)?,
            month: part(month, 2).ok_or_else(invalid)?,
            day: part(day, 2).ok_or_else(invalid)?,
        };
        if date.year == 0
            || !(1..=12).contains(&date.month)
            || !(1..=date.days_in_month(date.month)).contains(&date.day)
        {
            return Err(invalid());
        }
        Ok(date)
    }

    fn days_in_month(&self, month: u32) -> u32 {
        match month {
            2 if self.year.is_multiple_of(4)
                && (!self.year.is_multiple_of(100) || self.year.is_multiple_of(400)) =>
            {
                29
            }
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    fn ordinal(&self) -> u32 {
        let y = self.year - 1;
        365 * y + y / 4 - y / 100
            + y / 400
            + (1..self.month)
                .map(|month| self.days_in_month(month))
                .sum::<u32>()
            + self.day
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query() -> PlayQuery {
        PlayQuery {
            package: "example.test.app".into(),
            start: "2024-02-28".into(),
            end: "2024-03-03".into(),
            metric: PlayMetric::Lmk,
            dimensions: vec![
                "versionCode".into(),
                "apiLevel".into(),
                "deviceModel".into(),
            ],
        }
    }

    fn api_page() -> Value {
        json!({
            "rows": [{
                "aggregationPeriod": "DAILY",
                "startTime": {"year": 2024, "month": 2, "day": 29, "hours": 0},
                "dimensions": [
                    {"dimension": "apiLevel", "stringValue": "35"},
                    {"dimension": "deviceModel", "stringValue": "google/coral", "valueLabel": "Pixel 4 XL"},
                    {"dimension": "versionCode", "int64Value": "9007199254740993"},
                ],
                "metrics": [
                    {"metric": "distinctUsers", "decimalValue": {"value": "3400"}},
                    {"metric": "userPerceivedLmkRate", "decimalValue": {}},
                    {"metric": "userPerceivedLmkRate7dUserWeighted"},
                ],
            }],
            "nextPageToken": "test-token==",
        })
    }

    fn parse_page(query: &PlayQuery, body: Value) -> Result<PlayPage, String> {
        parse_play_page(query, &serde_json::to_vec(&body).unwrap())
    }

    fn exit() -> Value {
        json!({
            "format": EXIT_FORMAT, "schemaVersion": 1,
            "packageName": "example.test.app", "producerVersionCode": 3,
            "exportedAtMs": 999, "androidApi": 35,
            "lowMemoryKillReportSupported": false, "requestedRecords": 32,
            "records": [{
                "processName": "example.test.app:worker", "pid": 100, "timestampMs": 1000,
                "reasonCode": 2, "status": 9, "pssKiB": null, "rssKiB": 2048,
                "observedVersionCode": null, "scene": "fixture_idle", "retainedCandidateCount": null,
            }],
        })
    }

    fn parse_value(value: Value) -> Result<HistoryReport, String> {
        parse_history(&serde_json::to_vec(&value).unwrap())
    }

    #[test]
    fn schema_fixes_range_zone_aggregation_and_cohort() {
        let mut query = query();
        let request = query.request(None).unwrap();
        assert_eq!(request["timelineSpec"]["aggregationPeriod"], "DAILY");
        assert_eq!(
            request["timelineSpec"]["endTime"]["timeZone"]["id"],
            PLAY_TIME_ZONE
        );
        assert!(
            !request["timelineSpec"]["startTime"]
                .as_object()
                .unwrap()
                .contains_key("hours")
        );
        assert_eq!(request["userCohort"], PLAY_COHORT);
        assert_eq!(request["pageSize"], PAGE_SIZE);
        assert!(request.get("pageToken").is_none());
        assert_eq!(query.request(Some("abc=")).unwrap()["pageToken"], "abc=");
        assert!(query.request(Some("a\nb")).is_err());
        assert!(query.request(Some("")).is_err());
        query.end = "2024-02-30".into();
        assert!(query.validate().is_err());
        query.end = "2024-04-01".into();
        assert!(query.validate().is_err());
        query.end = "2024-03-30".into();
        assert!(query.validate().is_ok());
        query.dimensions.push("versionCode".into());
        assert!(query.validate().is_err());
    }

    #[test]
    fn play_preserves_observed_zero_missing_metrics_and_exact_dimensions() {
        let query = query();
        let page = parse_page(&query, api_page()).unwrap();
        assert_eq!(page.next_page_token.as_deref(), Some("test-token=="));
        assert_eq!(page.rows[0].date, "2024-02-29");
        assert_eq!(page.rows[0].metrics["userPerceivedLmkRate"], "0");
        assert!(
            !page.rows[0]
                .metrics
                .contains_key("userPerceivedLmkRate7dUserWeighted")
        );
        assert_eq!(page.rows[0].dimensions["versionCode"], "9007199254740993");
        let report = play_report(query, page.rows).unwrap();
        let encoded = serde_json::to_vec(&report).unwrap();
        assert!(!String::from_utf8_lossy(&encoded).contains("test-token"));
        assert!(!String::from_utf8_lossy(&encoded).contains("Pixel 4 XL"));
        assert!(matches!(
            parse_history(&encoded).unwrap().data,
            HistoryData::Play(_)
        ));
    }

    #[test]
    fn play_response_rejects_duplicate_rows_and_wrong_scope() {
        let query = query();
        let mut body = api_page();
        body["rows"][0]["startTime"]["day"] = 27.into();
        assert!(parse_page(&query, body).is_err());
        let mut body = api_page();
        body["rows"][0]["startTime"]["hours"] = 1.into();
        assert!(parse_page(&query, body).is_err());
        let mut body = api_page();
        body["rows"][0]["aggregationPeriod"] = "HOURLY".into();
        assert!(parse_page(&query, body).is_err());
        let mut body = api_page();
        body["rows"][0]["dimensions"][0]["int64Value"] = "33".into();
        assert!(parse_page(&query, body).is_err());
        let mut body = api_page();
        body["rows"][0]["metrics"][0]["decimalValue"]["value"] = "NaN".into();
        assert!(parse_page(&query, body).is_err());
        let body = api_page();
        let row = parse_page(&query, body).unwrap().rows.remove(0);
        assert!(play_report(query, vec![row.clone(), row]).is_err());
    }

    #[test]
    fn all_three_metric_sets_produce_distinct_bounded_reports_and_empty_is_unknown() {
        for metric in [PlayMetric::Lmk, PlayMetric::Bitmap, PlayMetric::AnonRssSwap] {
            let query = PlayQuery {
                metric: metric.clone(),
                ..query()
            };
            let request = query.request(None).unwrap();
            assert_eq!(request["metrics"], json!(metric.metric_names()));
            let report =
                play_report(query.clone(), parse_play_page(&query, b"{}").unwrap().rows).unwrap();
            let HistoryData::Play(history) = parse_value(report).unwrap().data else {
                panic!("wrong source")
            };
            assert!(history.rows.is_empty());
            assert_eq!(history.query.metric, metric);
        }
    }

    #[test]
    fn exit_keeps_source_and_historical_build_separate_and_does_not_promote_sigkill() {
        let value = exit();
        let bytes = serde_json::to_vec(&value).unwrap();
        let report = parse_history(&bytes).unwrap();
        assert_eq!(
            report.source_digest,
            SourceDigest::hash_reader(bytes.as_slice(), 8192)
                .unwrap()
                .to_hex()
        );
        let HistoryData::Exits(exit) = report.data else {
            panic!("wrong source")
        };
        assert_eq!(exit.producer_version_code, 3);
        assert!(!exit.low_memory_kill_report_supported);
        assert_eq!(exit.records[0].status, 9);
        assert_eq!(exit.records[0].reason_label(), "Signaled");
        assert_eq!(exit.records[0].observed_version_code, None);
        assert_eq!(exit.records[0].pss_kib, None);
        assert_eq!(exit.records[0].rss_kib, Some(2048));
    }

    #[test]
    fn exit_refuses_raw_text_and_zero_sentinel_and_parser_rejects_ambiguous_json() {
        let mut input = exit();
        input["records"][0]["log"] = "private log".into();
        assert!(parse_value(input).is_err());
        let mut input = exit();
        input["records"][0]["pssKiB"] = 0.into();
        assert!(parse_value(input).is_err());
        let mut input = exit();
        input["records"][0]["scene"] = "private URL https://example.com/".into();
        assert!(parse_value(input).is_err());
        let mut input = exit();
        input["requestedRecords"] = 0.into();
        assert!(parse_value(input).is_err());
        let mut input = exit();
        input["records"][0]["timestampMs"] = u64::MAX.into();
        assert!(parse_value(input).is_err());
        assert!(parse_history(br#"{"format":"x","format":"aps-memory-exit-history"}"#).is_err());
        assert!(parse_history(&vec![b' '; MAX_HISTORY_BYTES + 1]).is_err());
    }
}
