//! Deferred filesystem-only lookup fixtures, not actual ADB or device probes.
use aps_adb::{AdbError, AdbLocationSource, AdbLocator};
use aps_platform::TempWorkspace;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

fn fake_adb(root: &Path, name: &str) -> PathBuf {
    let path = root.join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.into()
    });
    fs::write(&path, "not invoked").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    path
}

#[test]
fn invalid_explicit_path_does_not_silently_use_environment() {
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let executable = fake_adb(temp.path(), "adb");
    let environment = BTreeMap::from([(OsString::from("ADB_PATH"), executable.into_os_string())]);
    let locator = AdbLocator::with_environment(environment, None);
    assert!(matches!(
        locator.locate(Some(&temp.path().join("missing"))),
        Err(AdbError::ExplicitExecutableInvalid)
    ));
}

#[test]
fn explicit_and_adb_path_precedence_are_deterministic() {
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let first = fake_adb(temp.path(), "first");
    let second = fake_adb(temp.path(), "second");
    let environment = BTreeMap::from([
        (OsString::from("ADB_PATH"), first.clone().into_os_string()),
        (OsString::from("ADB"), second.clone().into_os_string()),
    ]);
    let locator = AdbLocator::with_environment(environment, None);
    let found = locator.locate(None).unwrap();
    assert_eq!(found.executable, first.canonicalize().unwrap());
    assert_eq!(found.source, AdbLocationSource::AdbEnvironment);
    assert_eq!(
        locator.locate(Some(&second)).unwrap().source,
        AdbLocationSource::ExplicitExecutable
    );
}

#[test]
fn empty_environment_does_not_probe_current_directory() {
    let locator = AdbLocator::with_environment(BTreeMap::new(), None);
    assert!(matches!(locator.locate(None), Err(AdbError::NotFound)));
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = aps_primitives::sha256::Sha256::new();
    hasher.update(bytes);
    let mut hex = String::with_capacity(64);
    for byte in hasher.finish() {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn current_host() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "macos-x64"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-arm64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x64"
    } else {
        panic!("unsupported host in test")
    }
}

fn write_valid_bundle(bundle: &Path) -> PathBuf {
    fs::create_dir_all(bundle).unwrap();
    let adb = fake_adb(bundle, "adb");
    let adb_name = adb.file_name().unwrap().to_str().unwrap().to_owned();
    let notice = bundle.join("NOTICE.txt");
    fs::write(&notice, b"Apache-2.0\n").unwrap();

    let mut files = vec![
        ("NOTICE.txt".to_owned(), sha256_hex(b"Apache-2.0\n")),
        (adb_name, sha256_hex(&fs::read(&adb).unwrap())),
    ];
    if cfg!(windows) {
        for dll in ["AdbWinApi.dll", "AdbWinUsbApi.dll"] {
            fs::write(bundle.join(dll), b"stub-dll").unwrap();
            files.push((dll.to_owned(), sha256_hex(b"stub-dll")));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut manifest = format!(
        "schemaVersion=1\nversion=37.0.1\nhost={}\nbinaryArchitectures=x64\nfile.count={}\n",
        current_host(),
        files.len()
    );
    for (idx, (rel, hash)) in files.iter().enumerate() {
        use std::fmt::Write;
        let _ = writeln!(
            &mut manifest,
            "file.{idx}.path={rel}\nfile.{idx}.sha256={hash}"
        );
    }
    fs::write(bundle.join("manifest.properties"), manifest).unwrap();
    adb
}

#[test]
fn verified_bundle_is_used_before_path_but_yields_to_explicit_env_and_fails_closed_on_tamper() {
    let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
    let bundle_dir = temp.path().join("resources/adb-tools");
    let bundled_adb = write_valid_bundle(&bundle_dir);

    let path_dir = temp.path().join("path-bin");
    fs::create_dir_all(&path_dir).unwrap();
    let path_adb = fake_adb(&path_dir, "adb");

    // Bundled beats ambient PATH when no explicit SDK/ADB env override is set.
    let env_with_path =
        BTreeMap::from([(OsString::from("PATH"), path_dir.clone().into_os_string())]);
    let locator =
        AdbLocator::with_environment(env_with_path.clone(), None).with_bundle_dir(&bundle_dir);
    let resolved = locator.locate(None).unwrap();
    assert_eq!(resolved.source, AdbLocationSource::Bundled);
    assert_eq!(resolved.executable, bundled_adb.canonicalize().unwrap());

    // Explicit ADB_PATH override still takes precedence over Bundled.
    let explicit_adb = fake_adb(temp.path(), "explicit-adb");
    let mut env_with_override = env_with_path.clone();
    env_with_override.insert(
        OsString::from("ADB_PATH"),
        explicit_adb.clone().into_os_string(),
    );
    let overridden = AdbLocator::with_environment(env_with_override, None)
        .with_bundle_dir(&bundle_dir)
        .locate(None)
        .unwrap();
    assert_eq!(overridden.source, AdbLocationSource::AdbEnvironment);
    assert_eq!(overridden.executable, explicit_adb.canonicalize().unwrap());

    // Tampering with the bundled binary rejects the bundle and falls through to PATH.
    fs::write(&bundled_adb, b"tampered-bytes").unwrap();
    let fallback = locator.locate(None).unwrap();
    assert_eq!(fallback.source, AdbLocationSource::Path);
    assert_eq!(fallback.executable, path_adb.canonicalize().unwrap());
}

#[test]
fn packaged_adb_resources_verify_when_requested_by_packaging_harness() {
    let Some(resources) = std::env::var_os("APS_TEST_PACKAGED_ADB_RESOURCES") else {
        return;
    };
    let bundle = PathBuf::from(resources).join("adb-tools");
    let verified = aps_adb::verify_adb_bundle(&bundle)
        .expect("packaged adb-tools bundle must pass manifest and SHA-256 verification");
    let locator = AdbLocator::with_environment(BTreeMap::new(), None).with_bundle_dir(&bundle);
    let located = locator.locate(None).expect("packaged adb must resolve");
    assert_eq!(located.source, AdbLocationSource::Bundled);
    assert_eq!(located.executable, verified);
}
