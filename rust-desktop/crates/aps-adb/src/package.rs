use crate::AdbError;

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_FIELD_BYTES: usize = 256;
const MAX_PACKAGE_NAME_BYTES: usize = 256;

/// Bounded installed-package observation, not process or APK-build identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AndroidPackageDetails {
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    pub min_sdk: Option<String>,
    pub target_sdk: Option<String>,
    pub debuggable: Option<bool>,
    pub first_install_time: Option<String>,
    pub last_update_time: Option<String>,
}

pub(crate) fn validate_package_name(name: &str) -> Result<(), AdbError> {
    if name.is_empty()
        || name.len() > MAX_PACKAGE_NAME_BYTES
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
    {
        return Err(AdbError::InvalidPackageName);
    }
    Ok(())
}

/// Reads only the exact package header in the installed `Packages:` section.
pub fn parse_package_details(
    output: &str,
    package_name: &str,
) -> Result<AndroidPackageDetails, AdbError> {
    validate_package_name(package_name)?;
    if output.len() > MAX_OUTPUT_BYTES || output.lines().take(65_537).count() > 65_536 {
        return Err(AdbError::MalformedOutput(
            "package output exceeds parser budget",
        ));
    }
    if output
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(AdbError::MalformedOutput(
            "package output contains control characters",
        ));
    }

    let mut in_packages = false;
    let mut found = false;
    let mut active = false;
    let mut details = AndroidPackageDetails::default();
    let mut seen = std::collections::HashSet::new();
    for line in output.lines() {
        if !line.is_empty() && !line.starts_with(' ') {
            in_packages = line.trim_end() == "Packages:";
            active = false;
            continue;
        }
        if !in_packages || line.trim().is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix("  Package [") {
            active = false;
            let Some((name, suffix)) = header.split_once(']') else {
                return Err(AdbError::MalformedOutput("malformed package header"));
            };
            if name == package_name {
                if found || !suffix.starts_with(" (") || !suffix.ends_with("):") {
                    return Err(AdbError::MalformedOutput("ambiguous package header"));
                }
                found = true;
                active = true;
            }
            continue;
        }
        // Any sibling ends the block; nested users and other sections cannot
        // contribute package-level metadata.
        if line.starts_with("  ") && !line.starts_with("    ") {
            active = false;
        }
        if !active || !line.starts_with("    ") || line.starts_with("     ") {
            continue;
        }
        let text = &line[4..];
        if text.starts_with("User ") {
            active = false;
            continue;
        }
        if let Some((key, _)) = text.split_once('=')
            && matches!(
                key,
                "versionName"
                    | "versionCode"
                    | "minSdk"
                    | "targetSdk"
                    | "firstInstallTime"
                    | "lastUpdateTime"
                    | "flags"
                    | "pkgFlags"
            )
            && !seen.insert(key)
        {
            return Err(AdbError::MalformedOutput("duplicate package field"));
        }
        parse_field(text, &mut details)?;
    }
    if !found {
        return Err(AdbError::MalformedOutput(
            "requested installed package not found",
        ));
    }
    Ok(details)
}

fn parse_field(text: &str, details: &mut AndroidPackageDetails) -> Result<(), AdbError> {
    // AOSP Settings.java dumpPackageLPr, pinned 1cdfff555f4a21f71ccc978290e2e212e2f8b168:
    // versionCode is a decimal long; firstInstallTime is user-scoped, while
    // lastUpdateTime is package-scoped. Never resolve realName/compat aliases.
    let Some((key, raw)) = text.split_once('=') else {
        return Ok(());
    };
    match key {
        "versionName" => {
            let value = bounded_value(raw)?;
            if value == "null" {
                return Ok(());
            }
            set_once(&mut details.version_name, value.to_owned())?;
        }
        "firstInstallTime" => set_once(
            &mut details.first_install_time,
            bounded_value(raw)?.to_owned(),
        )?,
        "lastUpdateTime" => set_once(
            &mut details.last_update_time,
            bounded_value(raw)?.to_owned(),
        )?,
        "versionCode" | "minSdk" | "targetSdk" => {
            for token in text.split(' ').filter(|token| !token.is_empty()) {
                let Some((key, raw)) = token.split_once('=') else {
                    return Err(AdbError::MalformedOutput("invalid package version row"));
                };
                let value = bounded_value(raw)?;
                match key {
                    "versionCode" => {
                        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                            return Err(AdbError::MalformedOutput("invalid package version code"));
                        }
                        let code = value
                            .parse::<u64>()
                            .ok()
                            .filter(|code| *code <= i64::MAX as u64)
                            .ok_or(AdbError::MalformedOutput(
                                "package version code exceeds long",
                            ))?;
                        set_once(&mut details.version_code, code)?;
                    }
                    "minSdk" => set_once(&mut details.min_sdk, value.to_owned())?,
                    "targetSdk" => set_once(&mut details.target_sdk, value.to_owned())?,
                    _ => {}
                }
            }
        }
        "flags" | "pkgFlags" => {
            let value = bounded_value(raw)?;
            let flags = value
                .strip_prefix('[')
                .and_then(|v| v.strip_suffix(']'))
                .ok_or(AdbError::MalformedOutput("invalid package flags"))?;
            let debuggable = flags.split_whitespace().any(|flag| flag == "DEBUGGABLE");
            if details
                .debuggable
                .is_some_and(|previous| previous != debuggable)
            {
                return Err(AdbError::MalformedOutput("conflicting package flags"));
            }
            details.debuggable = Some(debuggable);
        }
        _ => {}
    }
    Ok(())
}

fn bounded_value(raw: &str) -> Result<&str, AdbError> {
    if raw.trim().is_empty() || raw.len() > MAX_FIELD_BYTES || raw.chars().any(char::is_control) {
        return Err(AdbError::MalformedOutput(
            "invalid or oversized package field",
        ));
    }
    Ok(raw.trim())
}

fn set_once<T>(slot: &mut Option<T>, value: T) -> Result<(), AdbError> {
    if slot.replace(value).is_some() {
        return Err(AdbError::MalformedOutput("duplicate package field"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const NAME: &str = "com.example.app";

    fn dump(fields: &str) -> String {
        format!("Packages:\n  Package [{NAME}] (123):\n{fields}")
    }

    #[test]
    fn parses_android_version_row_preserving_name_and_timestamp() {
        let details = parse_package_details(&dump(
            "    versionCode=4294967296 minSdk=26 targetSdk=VanillaIceCream\n    versionName=1.2 beta + suffix\n    pkgFlags=[ HAS_CODE DEBUGGABLE ]\n    lastUpdateTime=2026-12-04 12:00:00\n"
        ), NAME).unwrap();
        assert_eq!(
            details,
            AndroidPackageDetails {
                version_name: Some("1.2 beta + suffix".into()),
                version_code: Some(4294967296),
                min_sdk: Some("26".into()),
                target_sdk: Some("VanillaIceCream".into()),
                debuggable: Some(true),
                first_install_time: None,
                last_update_time: Some("2026-12-04 12:00:00".into()),
            }
        );
    }

    #[test]
    fn isolates_installed_package_and_users_from_other_sections() {
        let output = format!(
            "Shared users:\n  Package [{NAME}] (0):\n    versionCode=1\nPackages:\n  Package [{NAME}.other] (2):\n    versionCode=2\n  Package [{NAME}] (3):\n    versionCode=3\n    User 0: installed=true\n      firstInstallTime=user0\n    User 10: installed=true\n      firstInstallTime=user10\n  Package [other] (4):\n    versionCode=4\nHidden system packages:\n  Package [{NAME}] (5):\n    versionCode=5\nShared users:\n  Package [{NAME}] (6):\n    versionCode=6\n"
        );
        let details = parse_package_details(&output, NAME).unwrap();
        assert_eq!(details.version_code, Some(3));
        assert_eq!(details.first_install_time, None);
        assert_eq!(details.version_name, None);
        assert!(parse_package_details("Hidden system packages:\n", NAME).is_err());
        assert!(parse_package_details(&dump("").replace(NAME, "real.name"), NAME).is_err());
    }

    #[test]
    fn missing_fields_and_exact_flag_tokens() {
        assert_eq!(
            parse_package_details(&dump(""), NAME).unwrap(),
            AndroidPackageDetails::default()
        );
        let details = parse_package_details(
            &dump("    versionName=null\n    flags=[ NOT_DEBUGGABLE DEBUGGABLE_SUFFIX ]\n"),
            NAME,
        )
        .unwrap();
        assert_eq!(details.version_name, None);
        assert_eq!(details.debuggable, Some(false));
        assert_eq!(
            parse_package_details(&dump("    firstInstallTime=top-level\n"), NAME)
                .unwrap()
                .first_install_time
                .as_deref(),
            Some("top-level")
        );
    }

    #[test]
    fn rejects_ambiguity_controls_and_numeric_overflow() {
        assert!(parse_package_details(&(dump("") + &dump("")), NAME).is_err());
        for fields in [
            "    versionCode=1\n    versionCode=2\n",
            "    versionName=a\n    versionName=b\n",
            "    versionName=null\n    versionName=a\n",
            "    versionCode=18446744073709551616\n",
            "    versionCode=9223372036854775808\n",
            "    versionCode=-1\n",
            "    versionCode=1 minSdk=26 minSdk=27\n",
            "    flags=[DEBUGGABLE]\n    pkgFlags=[]\n",
            "    flags=DEBUGGABLE\n",
            "    versionName=hello\tworld\n",
            "    versionName=hello\u{1b}world\n",
        ] {
            assert!(
                parse_package_details(&dump(fields), NAME).is_err(),
                "{fields:?}"
            );
        }
    }

    #[test]
    fn bounds_output_fields_and_arguments() {
        assert!(parse_package_details(&" ".repeat(MAX_OUTPUT_BYTES + 1), NAME).is_err());
        assert!(
            parse_package_details(
                &dump(&format!(
                    "    versionName={}\n",
                    "a".repeat(MAX_FIELD_BYTES + 1)
                )),
                NAME
            )
            .is_err()
        );
        for name in [
            "",
            "-option",
            "com.app;id",
            "com.app\n",
            "$(id)",
            "com app",
            "包名",
        ] {
            assert!(validate_package_name(name).is_err());
        }
        assert!(validate_package_name(&"a".repeat(MAX_PACKAGE_NAME_BYTES + 1)).is_err());
        assert!(validate_package_name("com.example_1.App").is_ok());
    }
}
