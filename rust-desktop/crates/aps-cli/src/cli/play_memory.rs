//! Terminal-only, read-only Play Developer Reporting API transport.
use super::output;
use aps_memory::history::{
    MAX_PLAY_PAGE_BYTES, MAX_PLAY_ROWS, PlayQuery, parse_play_page, play_report,
};
use reqwest::{
    StatusCode, Url,
    blocking::Client,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
    redirect::Policy,
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    io::Read,
    path::PathBuf,
    time::{Duration, Instant},
};

const ENDPOINT: &str = "https://playdeveloperreporting.googleapis.com/v1beta1/apps/";
const TOKEN_ENV: &str = "APS_PLAY_REPORTING_TOKEN";
const MAX_PAGES: usize = 16;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const QUERY_TIMEOUT: Duration = Duration::from_secs(45);

const USAGE: &str = "aps memory play-history --package PACKAGE --start YYYY-MM-DD --end YYYY-MM-DD \
--metric lmk|anon-rss-swap|bitmap [--dimension versionCode|apiLevel|deviceModel|deviceRamBucket ...] [--out NEW_FILE]";

pub(super) fn run(args: impl Iterator<Item = String>) -> Result<i32, String> {
    let mut args = args.peekable();
    if matches!(args.peek().map(String::as_str), Some("--help" | "-h")) {
        args.next();
        if args.next().is_some() {
            return Err(usage());
        }
        println!(
            "{USAGE}\n             --start inclusive, --end exclusive; Los Angeles calendar days.\n             Default dimension: versionCode. An explicit list replaces the default.\n             Uses a short-lived access token from {TOKEN_ENV}."
        );
        return Ok(0);
    }
    let (selected, destination) = parse_options(args)?;
    let destination = destination
        .as_deref()
        .map(output::available_destination)
        .transpose()?;
    let url = query_url(&selected);
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|_| "E_PLAY_CLIENT: could not configure the HTTPS client")?;
    // Obtain credentials only for this explicitly initiated, validated host
    // request. Never include a token in the URL, error strings, or output JSON.
    let token = std::env::var(TOKEN_ENV).map_err(|_| auth_required())?;
    let auth = authorization(&token)?;
    drop(token);
    let report = collect(selected, |body, timeout, limit| {
        fetch_page(&client, &url, &auth, body, timeout, limit)
    })?;
    output::write_json(&report, destination.as_deref())?;
    Ok(0)
}

fn usage() -> String {
    format!("E_USAGE: {USAGE}")
}

fn parse_options(
    mut args: impl Iterator<Item = String>,
) -> Result<(PlayQuery, Option<PathBuf>), String> {
    let (mut package, mut start, mut end, mut metric, mut out) = (None, None, None, None, None);
    let mut dimensions = Vec::new();
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .filter(|value| !value.is_empty() && !value.starts_with('-'))
            .ok_or_else(usage)?;
        let destination = match flag.as_str() {
            "--package" => &mut package,
            "--start" => &mut start,
            "--end" => &mut end,
            "--metric" => &mut metric,
            "--out" => &mut out,
            "--dimension" if dimensions.len() < 4 => {
                dimensions.push(value);
                continue;
            }
            _ => return Err(usage()),
        };
        if destination.replace(value).is_some() {
            return Err(usage());
        }
    }
    if dimensions.is_empty() {
        dimensions.push("versionCode".into());
    }
    let query = PlayQuery {
        package: package.ok_or_else(usage)?,
        start: start.ok_or_else(usage)?,
        end: end.ok_or_else(usage)?,
        metric: metric.ok_or_else(usage)?.parse()?,
        dimensions,
    };
    query.validate()?;
    Ok((query, out.map(PathBuf::from)))
}

fn query_url(query: &PlayQuery) -> Url {
    let mut url = Url::parse(ENDPOINT).expect("constant API URL");
    let resource = format!("{}:query", query.metric.path_name());
    url.path_segments_mut()
        .expect("constant API URL supports path segments")
        .pop_if_empty()
        .push(&query.package)
        .push(&resource);
    url
}

fn auth_required() -> &'static str {
    "E_PLAY_AUTH: set APS_PLAY_REPORTING_TOKEN to a short-lived Play Developer Reporting OAuth access token"
}

fn authorization(token: &str) -> Result<HeaderValue, String> {
    // OAuth RFC 6750 b64token grammar. Reject surrounding whitespace, controls,
    // malformed/non-UTF-8 credentials and unbounded environment inputs.
    if token.is_empty()
        || token.len() > 8192
        || token.starts_with('=')
        || token
            .trim_end_matches('=')
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || b"-._~+/".contains(&byte)))
    {
        return Err(auth_required().into());
    }
    let mut header =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| auth_required())?;
    header.set_sensitive(true);
    Ok(header)
}

fn fetch_page(
    client: &Client,
    url: &Url,
    auth: &HeaderValue,
    body: &Value,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let body = serde_json::to_vec(body).map_err(|_| "E_PLAY_REQUEST: cannot encode the query")?;
    let response = client
        .post(url.clone())
        .header(AUTHORIZATION, auth.clone())
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .timeout(timeout)
        .send()
        .map_err(|error| {
            if error.is_timeout() {
                "E_PLAY_TIMEOUT: the Play request exceeded its time budget"
            } else {
                "E_PLAY_NETWORK: could not reach the Play Developer Reporting API"
            }
        })?;
    status(response.status())?;
    if response
        .content_length()
        .is_some_and(|bytes| bytes > limit as u64)
    {
        return Err(limit_error());
    }
    read_body(response, limit)
}

fn status(status: StatusCode) -> Result<(), String> {
    match status {
        StatusCode::OK => Ok(()),
        StatusCode::UNAUTHORIZED => Err("E_PLAY_AUTH: HTTP 401; check token expiration and OAuth scope".into()),
        StatusCode::FORBIDDEN => Err("E_PLAY_PERMISSION: HTTP 403; check API access and Play Console read permission for the selected app".into()),
        StatusCode::NOT_FOUND => Err("E_PLAY_UNAVAILABLE: HTTP 404; app or metric set is unavailable to this caller".into()),
        StatusCode::TOO_MANY_REQUESTS => Err("E_PLAY_QUOTA: HTTP 429; retry later or narrow the selection".into()),
        other => Err(format!("E_PLAY_RESPONSE: HTTP {}", other.as_u16())),
    }
}

fn read_body(response: impl Read, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    response
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "E_PLAY_READ: response was incomplete or timed out")?;
    if bytes.len() > limit {
        return Err(limit_error());
    }
    Ok(bytes)
}

fn limit_error() -> String {
    "E_PLAY_LIMIT: query exceeds the page, byte, or row budget; narrow the dates or dimensions"
        .into()
}

/// One conversation is a fixed query; only Google's opaque page token changes.
/// Never emit a report unless the final page has arrived and passed validation.
fn collect(
    query: PlayQuery,
    mut fetch: impl FnMut(&Value, Duration, usize) -> Result<Vec<u8>, String>,
) -> Result<Value, String> {
    let start = Instant::now();
    let mut seen = BTreeSet::new();
    let mut page_token = None;
    let mut rows = Vec::new();
    let mut remaining_bytes = MAX_TOTAL_BYTES;
    for _ in 0..MAX_PAGES {
        let body = query.request(page_token.as_deref())?;
        let timeout = QUERY_TIMEOUT
            .checked_sub(start.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or("E_PLAY_TIMEOUT: query exceeded its total time budget")?;
        let limit = remaining_bytes.min(MAX_PLAY_PAGE_BYTES);
        if limit == 0 {
            return Err(limit_error());
        }
        let bytes = fetch(&body, timeout.min(REQUEST_TIMEOUT), limit)?;
        if start.elapsed() >= QUERY_TIMEOUT {
            return Err("E_PLAY_TIMEOUT: query exceeded its total time budget".into());
        }
        if bytes.len() > limit {
            return Err(limit_error());
        }
        remaining_bytes -= bytes.len();
        let page = parse_play_page(&query, &bytes)?;
        if page.rows.len() > MAX_PLAY_ROWS.saturating_sub(rows.len()) {
            return Err(limit_error());
        }
        rows.extend(page.rows);
        let Some(next) = page.next_page_token else {
            return play_report(query, rows);
        };
        if !seen.insert(next.clone()) {
            return Err("E_PLAY_PAGINATION: service repeated a page token".into());
        }
        page_token = Some(next);
    }
    Err(limit_error())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn options(extra: &[&str]) -> Result<(PlayQuery, Option<PathBuf>), String> {
        parse_options(
            [
                "--package",
                "com.example.app",
                "--start",
                "2026-01-02",
                "--end",
                "2026-01-04",
                "--metric",
                "lmk",
            ]
            .into_iter()
            .chain(extra.iter().copied())
            .map(str::to_owned),
        )
    }

    #[test]
    fn validates_selection_and_pins_the_endpoint() {
        let (query, _) = options(&[]).unwrap();
        assert_eq!(query.dimensions, ["versionCode"]);
        assert_eq!(
            query_url(&query).as_str(),
            "https://playdeveloperreporting.googleapis.com/v1beta1/apps/com.example.app/lmkRateMetricSet:query"
        );
        for unsupported in [
            &["--url", "https://example.org"][..],
            &["--token", "secret"],
            &["--package", "com.other.app"],
            &["--dimension", "countryCode"],
        ] {
            assert!(options(unsupported).is_err());
        }
        let (query, _) =
            options(&["--dimension", "apiLevel", "--dimension", "deviceModel"]).unwrap();
        assert_eq!(query.dimensions, ["apiLevel", "deviceModel"]);
    }

    #[test]
    fn paginates_only_the_fixed_query_and_returns_an_empty_report_without_implying_zero() {
        let (query, _) = options(&[]).unwrap();
        let initial = query.request(None).unwrap();
        let mut count = 0;
        let report = collect(query, |body, timeout, limit| {
            assert!(timeout <= REQUEST_TIMEOUT);
            assert_eq!(limit, MAX_PLAY_PAGE_BYTES);
            count += 1;
            let mut expected = initial.clone();
            if count == 2 {
                expected["pageToken"] = json!("opaque-test-token");
            }
            assert_eq!(*body, expected);
            if count == 1 {
                Ok(br#"{"nextPageToken":"opaque-test-token","rows":[]}"#.to_vec())
            } else {
                Ok(br#"{"rows":[]}"#.to_vec())
            }
        })
        .unwrap();
        assert_eq!(count, 2);
        assert!(!report.to_string().contains("opaque-test-token"));
    }

    #[test]
    fn multi_page_rows_round_trip_as_a_desktop_importable_report() {
        let (query, _) = options(&[]).unwrap();
        let report = collect(query, |body, _, _| {
            let first = body.get("pageToken").is_none();
            let row = json!({
                "aggregationPeriod": "DAILY",
                "startTime": {"year":2026, "month":1, "day": if first { 3 } else { 2 }},
                "dimensions": [{"dimension":"versionCode","int64Value":"100002"}],
                "metrics": [{"metric":"userPerceivedLmkRate","decimalValue":{"value":"0.00003"}}]
            });
            let mut page = json!({"rows":[row]});
            if first {
                page["nextPageToken"] = json!("opaque-next-page");
            }
            Ok(serde_json::to_vec(&page).unwrap())
        })
        .unwrap();
        assert_eq!(report["rows"][0]["date"], "2026-01-02");
        assert_eq!(report["rows"][1]["date"], "2026-01-03");
        assert_eq!(
            report["rows"][0]["metrics"]["userPerceivedLmkRate"],
            "0.00003"
        );
        assert!(report["rows"][0]["metrics"].get("distinctUsers").is_none());
        let data = serde_json::to_vec(&report).unwrap();
        assert!(aps_memory::history::parse_history(&data).is_ok());
    }

    #[test]
    fn rejects_failed_later_page_cycles_and_excess_pages_instead_of_publishing_a_partial_report() {
        let (query, _) = options(&[]).unwrap();
        let page = || Ok(br#"{"nextPageToken":"same","rows":[]}"#.to_vec());
        let err = collect(query, |body, _, _| {
            if body.get("pageToken").is_none() {
                page()
            } else {
                Err("failed subsequent page".into())
            }
        })
        .unwrap_err();
        assert_eq!(err, "failed subsequent page");
        assert!(
            collect(options(&[]).unwrap().0, |_, _, _| page())
                .unwrap_err()
                .starts_with("E_PLAY_PAGINATION")
        );
        let mut pages = 0;
        let err = collect(options(&[]).unwrap().0, |_, _, _| {
            pages += 1;
            serde_json::to_vec(&json!({"nextPageToken":format!("page-{pages}")}))
                .map_err(|_| "unreachable".into())
        })
        .unwrap_err();
        assert_eq!(pages, MAX_PAGES);
        assert_eq!(err, limit_error());
    }

    #[test]
    fn bounds_chunked_body_and_never_expands_credential_or_response_errors() {
        assert_eq!(read_body(&b"abc"[..], 3).unwrap(), b"abc");
        assert_eq!(read_body(&b"abcd"[..], 3).unwrap_err(), limit_error());
        let token = authorization("private.Test+token-_/=").unwrap();
        assert!(token.is_sensitive());
        assert!(!format!("{token:?}").contains("private"));
        for input in ["", " leading", "a\r\nother", "a=b", "=a"] {
            assert!(authorization(input).is_err());
        }
        assert!(status(StatusCode::FOUND).unwrap_err().ends_with("302"));
        assert!(
            status(StatusCode::FORBIDDEN)
                .unwrap_err()
                .starts_with("E_PLAY_PERMISSION")
        );
    }

    #[test]
    fn output_selection_uses_no_clobber_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("report.json");
        std::fs::write(&existing, "preserve").unwrap();
        assert!(output::available_destination(&existing).is_err());
        assert_eq!(std::fs::read_to_string(existing).unwrap(), "preserve");
    }
}
