//! Installed-package metadata frozen once per recording, not APK build proof.

use super::{Series, Target, civil_from_days};
use aps_adb::{AdbClient, AdbLocation, AdbLocationSource};
use aps_memory::live_recording::ApplicationInfo;
use aps_platform::CancellationToken;
use aps_ui_foundation::{Language, TextKey};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn observe(executable: &Path, target: &Target) -> ApplicationInfo {
    let observed_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    let client = AdbClient::new(AdbLocation {
        executable: executable.to_owned(),
        source: AdbLocationSource::ExplicitExecutable,
    })
    .with_timeout(super::COMMAND_TIMEOUT);
    match client.package_details(
        &target.serial,
        &target.package_name,
        &CancellationToken::new(),
    ) {
        Ok(details) => ApplicationInfo {
            observed_unix_ms,
            version_name: details.version_name,
            version_code: details.version_code,
            min_sdk: details.min_sdk,
            target_sdk: details.target_sdk,
            debuggable: details.debuggable,
            first_install_time: details.first_install_time,
            last_update_time: details.last_update_time,
            error: None,
        },
        Err(error) => ApplicationInfo {
            observed_unix_ms,
            // AdbError contains bounded error categories, never raw stderr or argv.
            error: Some(error.to_string()),
            ..ApplicationInfo::default()
        },
    }
}

pub(super) fn comparison_rows(
    series: &[Series],
    language: Language,
) -> Vec<(TextKey, Vec<String>)> {
    [
        TextKey::MemoryCompareAppPackage,
        TextKey::MemoryCompareAppVersionName,
        TextKey::MemoryCompareAppVersionCode,
        TextKey::MemoryCompareAppMinSdk,
        TextKey::MemoryCompareAppTargetSdk,
        TextKey::MemoryCompareAppDebuggable,
        TextKey::MemoryCompareAppUpdated,
        TextKey::MemoryCompareAppProcess,
        TextKey::MemoryCompareAppPid,
        TextKey::MemoryCompareAppDevice,
        TextKey::MemoryCompareAppObserved,
        TextKey::MemoryCompareAppStatus,
    ]
    .into_iter()
    .map(|key| {
        let values = series
            .iter()
            .map(|series| value(series, key, language))
            .collect();
        (key, values)
    })
    .collect()
}

fn value(series: &Series, key: TextKey, language: Language) -> String {
    let info = series.app_info.as_ref();
    let value = match key {
        TextKey::MemoryCompareAppPackage => Some(series.target.package_name.clone()),
        TextKey::MemoryCompareAppProcess => Some(series.target.process_name.clone()),
        TextKey::MemoryCompareAppPid => Some(series.target.pid.to_string()),
        TextKey::MemoryCompareAppDevice => Some(series.target.serial.clone()),
        TextKey::MemoryCompareAppVersionName => info.and_then(|info| info.version_name.clone()),
        TextKey::MemoryCompareAppVersionCode => {
            info.and_then(|info| info.version_code.map(|code| code.to_string()))
        }
        TextKey::MemoryCompareAppMinSdk => info.and_then(|info| info.min_sdk.clone()),
        TextKey::MemoryCompareAppTargetSdk => info.and_then(|info| info.target_sdk.clone()),
        TextKey::MemoryCompareAppDebuggable => info.and_then(|info| {
            info.debuggable.map(|value| {
                language
                    .text(if value {
                        TextKey::MemoryCompareAppYes
                    } else {
                        TextKey::MemoryCompareAppNo
                    })
                    .to_owned()
            })
        }),
        TextKey::MemoryCompareAppUpdated => info.and_then(|info| info.last_update_time.clone()),
        TextKey::MemoryCompareAppObserved => info
            .filter(|info| info.observed_unix_ms != 0)
            .map(|info| observed_at(info.observed_unix_ms)),
        TextKey::MemoryCompareAppStatus => info.map(|info| match &info.error {
            Some(error) => language.format(TextKey::MemoryCompareAppFailed, &[("error", error)]),
            None => language.text(TextKey::MemoryCompareAppRecorded).to_owned(),
        }),
        _ => None,
    };
    value.unwrap_or_else(|| language.text(TextKey::MemoryCompareUnavailable).to_owned())
}

fn observed_at(millis: u64) -> String {
    let seconds = millis / 1_000;
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        seconds / 3_600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_adb_query_returns_recordable_error_metadata() {
        let target = Target {
            serial: "test".into(),
            device_name: "test".into(),
            pid: 42,
            package_name: "com.example".into(),
            process_name: "com.example".into(),
        };
        let info = observe(Path::new("/nonexistent/aps-app-info-adb"), &target);
        assert!(info.observed_unix_ms > 0);
        assert!(info.error.as_deref().unwrap().contains("failed"));
        assert!(!info.error.as_deref().unwrap().contains("/nonexistent"));
        assert!(info.version_name.is_none());
        assert!(info.version_code.is_none());
    }

    #[test]
    fn rows_keep_device_order_original_versions_and_explicit_missing_values() {
        let make = |serial: &str| {
            Series::new(Target {
                serial: serial.into(),
                device_name: serial.into(),
                pid: 42,
                package_name: "com.example".into(),
                process_name: "com.example:worker".into(),
            })
        };
        let mut first = make("first");
        first.app_info = Some(ApplicationInfo {
            observed_unix_ms: 1_000,
            version_name: Some("2.0 beta <test>".into()),
            version_code: Some(4_294_967_300),
            debuggable: Some(false),
            ..ApplicationInfo::default()
        });
        let second = make("second");
        for language in [Language::English, Language::SimplifiedChinese] {
            let rows = comparison_rows(&[first.clone(), second.clone()], language);
            let row = |key| &rows.iter().find(|(label, _)| *label == key).unwrap().1;
            assert_eq!(
                row(TextKey::MemoryCompareAppVersionName),
                &[
                    "2.0 beta <test>",
                    language.text(TextKey::MemoryCompareUnavailable)
                ]
            );
            assert_eq!(row(TextKey::MemoryCompareAppVersionCode)[0], "4294967300");
            assert_eq!(
                row(TextKey::MemoryCompareAppDebuggable)[0],
                language.text(TextKey::MemoryCompareAppNo)
            );
            assert_eq!(row(TextKey::MemoryCompareAppDevice), &["first", "second"]);
            assert_eq!(
                row(TextKey::MemoryCompareAppObserved)[0],
                "1970-01-01 00:00:01 UTC"
            );
        }
    }

    #[test]
    fn failed_capture_never_looks_like_success_or_borrows_old_metadata() {
        let mut series = Series::new(Target {
            serial: "test".into(),
            device_name: "test".into(),
            pid: 42,
            package_name: "com.example".into(),
            process_name: "com.example".into(),
        });
        series.app_info = Some(ApplicationInfo {
            observed_unix_ms: 1,
            error: Some("Query failed".into()),
            ..ApplicationInfo::default()
        });
        assert_eq!(
            value(&series, TextKey::MemoryCompareAppStatus, Language::English),
            "Unavailable: Query failed"
        );
        assert_eq!(
            value(
                &series,
                TextKey::MemoryCompareAppVersionName,
                Language::English
            ),
            Language::English.text(TextKey::MemoryCompareUnavailable)
        );
    }
}
