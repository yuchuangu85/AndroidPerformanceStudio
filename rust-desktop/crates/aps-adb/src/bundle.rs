//! Checksum- and manifest-verified application-managed ADB bundle (`resources/adb-tools`).
//!
//! Mirrors the strict bundle format produced by `scripts/prepare-adb-tools.py`
//! without launching candidate binaries during discovery. Any malformed manifest,
//! symlink, unlisted file, wrong host, or SHA-256 mismatch fails closed.

use aps_primitives::sha256::Sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const MANIFEST_NAME: &str = "manifest.properties";
const MAX_BUNDLE_FILES: usize = 64;
const MAX_MANIFEST_BYTES: u64 = 128 * 1024;
const MAX_PAYLOAD_FILE_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) fn current_host_key() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-arm64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("macos-x64")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("windows-x64")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("linux-arm64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x64")
    } else {
        None
    }
}

/// Verifies an `adb-tools` bundle for the current host and returns the canonical
/// `adb` / `adb.exe` executable path on success.
pub fn verify_adb_bundle(root: &Path) -> Option<PathBuf> {
    let host = current_host_key()?;
    verify_adb_bundle_for_host(root, host, macos_compile_time_adb_pin())
}

fn macos_compile_time_adb_pin() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        option_env!("APS_MACOS_PACKAGED_ADB_SHA256")
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

pub(crate) fn verify_adb_bundle_for_host(
    root: &Path,
    expected_host: &str,
    pinned_adb_sha256: Option<&str>,
) -> Option<PathBuf> {
    let root_meta = fs::symlink_metadata(root).ok()?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return None;
    }

    let present = inventory(root)?;
    if !present.contains(MANIFEST_NAME) {
        return None;
    }

    let manifest = parse_manifest(&root.join(MANIFEST_NAME))?;
    if manifest.get("schemaVersion").map(String::as_str) != Some("1") {
        return None;
    }
    if manifest.get("host").map(String::as_str) != Some(expected_host) {
        return None;
    }
    let version = manifest.get("version")?;
    if !valid_version(version) {
        return None;
    }

    let count_text = manifest.get("file.count")?;
    if count_text.is_empty()
        || count_text.len() > 2
        || count_text.starts_with('0')
        || !count_text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let count: usize = count_text.parse().ok()?;
    if count == 0 || count > MAX_BUNDLE_FILES {
        return None;
    }

    let mut expected_keys: BTreeSet<String> = ["schemaVersion", "version", "host", "file.count"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    for optional in ["binaryArchitectures", "source"] {
        if manifest.contains_key(optional) {
            expected_keys.insert(optional.to_owned());
        }
    }

    let executable_rel = if expected_host.starts_with("windows-") {
        "adb.exe"
    } else {
        "adb"
    };

    let mut listed_files = BTreeSet::new();
    let mut verified_adb_hash = None;
    for index in 0..count {
        let path_key = format!("file.{index}.path");
        let hash_key = format!("file.{index}.sha256");
        let relative = manifest.get(&path_key)?;
        let expected_hash = manifest.get(&hash_key)?;
        expected_keys.insert(path_key);
        expected_keys.insert(hash_key);

        if !allowed_path(relative, expected_host)
            || !valid_sha256_hex(expected_hash)
            || !listed_files.insert(relative.clone())
        {
            return None;
        }

        let target = regular_contained_file(root, relative)?;
        let actual_hash = sha256_file(&target)?;
        if actual_hash != *expected_hash {
            return None;
        }
        if relative == executable_rel {
            verified_adb_hash = Some(actual_hash);
        }
    }

    if manifest.keys().cloned().collect::<BTreeSet<_>>() != expected_keys {
        return None;
    }

    for required in required_paths(expected_host) {
        if !listed_files.contains(*required) {
            return None;
        }
    }

    let mut expected_inventory = listed_files;
    expected_inventory.insert(MANIFEST_NAME.to_owned());
    if present != expected_inventory {
        return None;
    }

    if let Some(pin) = pinned_adb_sha256
        && (!valid_sha256_hex(pin) || verified_adb_hash.as_deref() != Some(pin))
    {
        return None;
    }

    let executable = regular_contained_file(root, executable_rel)?;
    #[cfg(unix)]
    if !expected_host.starts_with("windows-") {
        use std::os::unix::fs::PermissionsExt;
        let mode = executable.metadata().ok()?.permissions().mode();
        if mode & 0o111 == 0 {
            return None;
        }
    }
    executable.canonicalize().ok()
}

fn inventory(root: &Path) -> Option<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(root).ok()? {
        let entry = entry.ok()?;
        let file_type = entry.file_type().ok()?;
        if file_type.is_symlink() {
            return None;
        }
        let name = entry.file_name().into_string().ok()?;
        if name == "lib64" && file_type.is_dir() {
            let mut has_libraries = false;
            for lib_entry in fs::read_dir(entry.path()).ok()? {
                let lib_entry = lib_entry.ok()?;
                let lib_type = lib_entry.file_type().ok()?;
                if lib_type.is_symlink() || !lib_type.is_file() {
                    return None;
                }
                let lib_name = lib_entry.file_name().into_string().ok()?;
                has_libraries = true;
                found.insert(format!("lib64/{lib_name}"));
                if found.len() > MAX_BUNDLE_FILES + 1 {
                    return None;
                }
            }
            if !has_libraries {
                return None;
            }
        } else if file_type.is_file() {
            found.insert(name);
            if found.len() > MAX_BUNDLE_FILES + 1 {
                return None;
            }
        } else {
            return None;
        }
    }
    Some(found)
}

fn regular_contained_file(root: &Path, relative: &str) -> Option<PathBuf> {
    let mut current = root.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        current.push(part);
        let meta = fs::symlink_metadata(&current).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
    }
    let meta = fs::symlink_metadata(&current).ok()?;
    if !meta.is_file() || meta.len() > MAX_PAYLOAD_FILE_BYTES {
        return None;
    }
    let canonical_root = root.canonicalize().ok()?;
    let canonical_file = current.canonicalize().ok()?;
    canonical_file
        .starts_with(&canonical_root)
        .then_some(current)
}

fn parse_manifest(path: &Path) -> Option<BTreeMap<String, String>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES || !bytes.is_ascii() {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let mut map = BTreeMap::new();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        if trimmed.starts_with('[') {
            return None;
        }
        let sep_pos = raw_line.find(['=', ':'])?;
        let key = raw_line[..sep_pos].trim_matches([' ', '\t']);
        let value = raw_line[sep_pos + 1..].trim_matches([' ', '\t']);
        if key.is_empty() || value.chars().any(char::is_control) {
            return None;
        }
        if map
            .insert(key.to_owned(), unescape_property(value)?)
            .is_some()
        {
            return None;
        }
    }
    Some(map)
}

fn unescape_property(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            '\\' => out.push('\\'),
            ' ' => out.push(' '),
            ':' => out.push(':'),
            '=' => out.push('='),
            'u' => {
                let mut hex = String::with_capacity(4);
                for _ in 0..4 {
                    hex.push(chars.next()?);
                }
                let code = u32::from_str_radix(&hex, 16).ok()?;
                let decoded = char::from_u32(code)?;
                if decoded.is_control() {
                    return None;
                }
                out.push(decoded);
            }
            other => out.push(other),
        }
    }
    Some(out)
}

fn valid_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 || !bytes[0].is_ascii_digit() {
        return false;
    }
    version.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-' | b'+' | b'~' | b'_' | b' ')
    })
}

fn required_paths(host: &str) -> &'static [&'static str] {
    if host == "windows-x64" {
        &["adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll", "NOTICE.txt"]
    } else {
        &["adb", "NOTICE.txt"]
    }
}

fn allowed_path(relative: &str, host: &str) -> bool {
    if relative.is_empty()
        || relative == MANIFEST_NAME
        || relative.contains('\\')
        || relative.contains(':')
        || relative.starts_with('/')
    {
        return false;
    }
    if required_paths(host).contains(&relative) {
        return true;
    }
    let Some(name) = relative.strip_prefix("lib64/") else {
        return false;
    };
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return false;
    }
    let valid_chars = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'.' | b'-'));
    if !valid_chars {
        return false;
    }
    if host.starts_with("linux-") {
        name.ends_with(".so") || name.contains(".so.")
    } else {
        name.starts_with("libc++.")
    }
}

fn valid_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn sha256_file(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        total = total.checked_add(read as u64)?;
        if total > MAX_PAYLOAD_FILE_BYTES {
            return None;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finish();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Some(hex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aps_platform::TempWorkspace;

    fn sha256_bytes(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        let mut out = String::with_capacity(64);
        for b in h.finish() {
            use std::fmt::Write;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }

    fn write_unix_bundle(dir: &Path, host: &str) -> String {
        fs::create_dir_all(dir).unwrap();
        let adb_bytes = b"#!/bin/sh\necho fake-adb\n";
        let notice_bytes = b"Apache-2.0 NOTICE\n";
        let adb_path = dir.join("adb");
        fs::write(&adb_path, adb_bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&adb_path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(dir.join("NOTICE.txt"), notice_bytes).unwrap();
        let adb_hash = sha256_bytes(adb_bytes);
        let notice_hash = sha256_bytes(notice_bytes);
        let manifest = format!(
            "schemaVersion=1\nversion=37.0.1\nhost={host}\nbinaryArchitectures=arm64,x64\nfile.count=2\nfile.0.path=NOTICE.txt\nfile.0.sha256={notice_hash}\nfile.1.path=adb\nfile.1.sha256={adb_hash}\n"
        );
        fs::write(dir.join("manifest.properties"), manifest).unwrap();
        adb_hash
    }

    #[test]
    fn verifies_matching_manifest_and_rejects_tampering_or_unlisted_files() {
        let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let bundle = temp.path().join("adb-tools");
        let adb_hash = write_unix_bundle(&bundle, "macos-arm64");

        let verified = verify_adb_bundle_for_host(&bundle, "macos-arm64", Some(&adb_hash));
        assert_eq!(verified, Some(bundle.join("adb").canonicalize().unwrap()));

        // Wrong host fails closed.
        assert!(verify_adb_bundle_for_host(&bundle, "linux-x64", None).is_none());

        // Wrong compile-time pin fails closed even when manifest matches.
        let wrong_pin = "0".repeat(64);
        assert!(verify_adb_bundle_for_host(&bundle, "macos-arm64", Some(&wrong_pin)).is_none());

        // Unlisted file fails closed.
        let extra = bundle.join("extra.txt");
        fs::write(&extra, b"unlisted").unwrap();
        assert!(verify_adb_bundle_for_host(&bundle, "macos-arm64", None).is_none());
        fs::remove_file(&extra).unwrap();
        assert!(verify_adb_bundle_for_host(&bundle, "macos-arm64", None).is_some());

        // Modified payload bytes fail closed.
        fs::write(bundle.join("NOTICE.txt"), b"tampered").unwrap();
        assert!(verify_adb_bundle_for_host(&bundle, "macos-arm64", None).is_none());
    }
}
