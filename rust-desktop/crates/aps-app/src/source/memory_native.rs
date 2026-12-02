//! Resolve a trace-backed ELF line only inside an explicitly imported local
//! source snapshot. Compiler paths are exact receipt keys, never read paths.
use super::{SourceWorkspace, service::SourcePaths};
use aps_contracts::SourceDigest;
use aps_perfetto::native_symbols::NativeSourceHint;
use aps_source::{
    ContentAddressedSourceCache, MAX_SOURCE_FILE_BYTES, SourceLanguage, SourceLocation,
    SourceProviderKind, SourceRange, SourceRepository, SourceSnapshotId, SourceWorkspacePhase,
    validate_relative_source_path,
};
use std::{collections::BTreeMap, path::Path};

const SCHEMA: &str = "aps-native-source-receipt-v1";
const LIMITS: aps_json::Limits = aps_json::Limits {
    max_bytes: 128 * 1024,
    max_depth: 4,
    max_nodes: 1024,
    max_string_bytes: 4096,
    max_collection_items: 256,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeLineEvidence {
    pub(crate) elf_digest: SourceDigest,
    pub(crate) hint: NativeSourceHint,
}

struct FileBinding {
    path: String,
    digest: SourceDigest,
}

struct Receipt {
    elf_digest: SourceDigest,
    snapshot_id: SourceSnapshotId,
    manifest_digest: SourceDigest,
    files: BTreeMap<String, FileBinding>,
}

impl Receipt {
    fn parse(value: &aps_json::Value) -> Result<Self, String> {
        let root = value
            .as_object()
            .ok_or("Expected a Native source receipt object.")?;
        let text = |key| {
            root.get(key)
                .and_then(aps_json::Value::as_str)
                .ok_or_else(|| format!("Native source receipt requires {key}."))
        };
        if root.len() != 5 || text("schema")? != SCHEMA {
            return Err("Unsupported Native source receipt schema.".into());
        }
        let files = root
            .get("files")
            .and_then(aps_json::Value::as_object)
            .filter(|files| !files.is_empty())
            .ok_or("Native source receipt requires explicit file bindings.")?;
        let mut bindings = BTreeMap::new();
        for (compiler_path, file) in files {
            if compiler_path.is_empty()
                || compiler_path.len() > 1024
                || compiler_path.chars().any(char::is_control)
            {
                return Err("Invalid compiler path key in Native source receipt.".into());
            }
            let file = file
                .as_object()
                .filter(|file| file.len() == 2)
                .ok_or("Expected path and sha256 for each Native source file.")?;
            let path = file
                .get("path")
                .and_then(aps_json::Value::as_str)
                .ok_or("Missing Native snapshot-relative path.")?;
            validate_relative_source_path(path)?;
            if !is_native(SourceLanguage::from_path(path)) {
                return Err("A Native receipt file must identify C/C++ source.".into());
            }
            let digest = file
                .get("sha256")
                .and_then(aps_json::Value::as_str)
                .ok_or("Missing Native source file digest.")?;
            bindings.insert(
                compiler_path.clone(),
                FileBinding {
                    path: path.to_owned(),
                    digest: SourceDigest::from_hex(digest)?,
                },
            );
        }
        Ok(Self {
            elf_digest: SourceDigest::from_hex(text("elfSha256")?)?,
            snapshot_id: SourceSnapshotId::from_hex(text("sourceSnapshotId")?)?,
            manifest_digest: SourceDigest::from_hex(text("sourceManifestSha256")?)?,
            files: bindings,
        })
    }
}

fn is_native(language: SourceLanguage) -> bool {
    matches!(language, SourceLanguage::C | SourceLanguage::Cpp)
}

#[derive(Clone)]
pub(crate) struct NativeSourceResolver(SourcePaths);

impl SourceWorkspace {
    pub(crate) fn native_source_resolver(&self) -> NativeSourceResolver {
        NativeSourceResolver(self.paths.clone())
    }
}

impl NativeSourceResolver {
    pub(crate) fn resolve(
        &self,
        path: &Path,
        evidence: &NativeLineEvidence,
    ) -> Result<SourceLocation, String> {
        if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
            return Err("Select a regular Native source receipt file.".into());
        }
        let value = aps_json::read(path, LIMITS).map_err(|err| err.to_string())?;
        self.resolve_receipt(&Receipt::parse(&value)?, evidence)
    }

    fn resolve_receipt(
        &self,
        receipt: &Receipt,
        evidence: &NativeLineEvidence,
    ) -> Result<SourceLocation, String> {
        if receipt.elf_digest != evidence.elf_digest {
            return Err("Native source receipt does not match the loaded ELF bytes.".into());
        }
        if !evidence.hint.unique_file_key {
            return Err("The DWARF file key is ambiguous in this ELF.".into());
        }
        let binding = receipt
            .files
            .get(evidence.hint.compiler_path.as_ref())
            .ok_or("The receipt has no exact binding for this DWARF file.")?;
        let index = aps_storage::Storage::open(
            self.0
                .database
                .as_ref()
                .ok_or("The source index is unavailable.")?,
        )?;
        let snapshot = index
            .snapshot(receipt.snapshot_id)?
            .filter(|source| {
                source.index_complete && source.manifest_hash == receipt.manifest_digest
            })
            .ok_or("Import the complete immutable source snapshot named in the Native receipt.")?;
        let workspace = index
            .workspace(snapshot.workspace_id)?
            .filter(|workspace| {
                workspace.config.kind() == SourceProviderKind::Local
                    && workspace.phase == SourceWorkspacePhase::Ready
            })
            .ok_or("The Native receipt does not refer to a ready local source workspace.")?;
        let file = index
            .file(snapshot.id, &binding.path)?
            .filter(|file| {
                is_native(file.language)
                    && file.content_hash == binding.digest
                    && file.size_bytes <= MAX_SOURCE_FILE_BYTES
            })
            .ok_or("The source file is missing or differs from the Native receipt.")?;
        let bytes = ContentAddressedSourceCache::new(self.0.cache_root()?)
            .read_bounded(file.content_hash, MAX_SOURCE_FILE_BYTES)?;
        if bytes.len() as u64 != file.size_bytes {
            return Err("The Native snapshot file size differs from the index.".into());
        }
        let text =
            std::str::from_utf8(&bytes).map_err(|_| "Native snapshot source is not UTF-8.")?;
        let line = evidence.hint.line as usize;
        if line == 0 || text.lines().nth(line - 1).is_none() {
            return Err("The DWARF line is outside the verified source file.".into());
        }
        Ok(SourceLocation {
            workspace_id: workspace.id,
            snapshot_id: snapshot.id,
            relative_path: file.relative_path,
            range: Some(SourceRange {
                start_line: line,
                end_line: line,
            }),
            content_hash: file.content_hash,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::source::service;
    use aps_platform::TempWorkspace;
    use aps_source::{SourceContentState, digest_text};

    const PATH: &str = "native/usage.c";

    struct Fixture {
        root: TempWorkspace,
        paths: SourcePaths,
        snapshot: aps_source::SourceSnapshot,
    }

    impl Fixture {
        fn new(source: &str) -> Self {
            let root = TempWorkspace::create(&std::env::temp_dir()).unwrap();
            let project = root.path().join("project");
            std::fs::create_dir_all(project.join("native")).unwrap();
            std::fs::write(project.join(PATH), source).unwrap();
            let paths =
                SourcePaths::from_metadata_path(Some(&root.path().join("aps-metadata.sqlite3")));
            let workspace =
                service::add_local(&paths, project, "Native fixture".into(), &mut |_| {}).unwrap();
            let snapshot = service::snapshot(&paths, workspace.active_snapshot_id.unwrap())
                .unwrap()
                .unwrap();
            Self {
                root,
                paths,
                snapshot,
            }
        }

        fn receipt(&self, evidence: &NativeLineEvidence, source: &str) -> aps_json::Value {
            serde_json::json!({
                "schema": SCHEMA,
                "elfSha256": evidence.elf_digest.to_hex(),
                "sourceSnapshotId": self.snapshot.id.to_hex(),
                "sourceManifestSha256": self.snapshot.manifest_hash.to_hex(),
                "files": { (evidence.hint.compiler_path.as_ref()): {
                    "path": PATH, "sha256": digest_text(source).to_hex()
                } }
            })
        }

        fn resolve(
            &self,
            receipt: &aps_json::Value,
            evidence: &NativeLineEvidence,
        ) -> Result<SourceLocation, String> {
            let path = self.root.path().join("receipt.json");
            std::fs::write(&path, receipt.to_string()).unwrap();
            NativeSourceResolver(self.paths.clone()).resolve(&path, evidence)
        }
    }

    pub(crate) fn assert_immutable_handoff(
        evidence: &NativeLineEvidence,
        source: &str,
        line: &str,
    ) {
        let fixture = Fixture::new(source);
        let receipt = fixture.receipt(evidence, source);
        // A moved working-file line cannot change the preserved jump location.
        std::fs::write(fixture.root.path().join("project").join(PATH), "changed\n").unwrap();
        let location = fixture.resolve(&receipt, evidence).unwrap();
        assert_eq!(location.relative_path, PATH);
        assert_eq!(location.snapshot_id, fixture.snapshot.id);
        let displayed = service::read(&fixture.paths, &location).unwrap();
        assert_eq!(displayed.state, SourceContentState::Stale);
        let range = displayed.location.range.unwrap();
        assert_eq!(range.start_line, evidence.hint.line as usize);
        assert_eq!(range.start_line, range.end_line);
        assert_eq!(
            displayed
                .text
                .lines()
                .nth(range.start_line - 1)
                .unwrap()
                .trim(),
            line
        );
    }

    fn evidence() -> NativeLineEvidence {
        NativeLineEvidence {
            elf_digest: digest_text("matching ELF bytes"),
            // An absolute compiler path is only an exact key, not a read path.
            hint: NativeSourceHint {
                compiler_path: "/build/output/native/usage.c".into(),
                line: 2,
                unique_file_key: true,
            },
        }
    }

    #[test]
    fn opens_the_verified_cached_native_line_not_the_working_file() {
        assert_immutable_handoff(&evidence(), "int f() {\n    return 1;\n}\n", "return 1;");
    }

    #[test]
    fn rejects_wrong_elf_snapshot_manifest_file_and_line() {
        let evidence = evidence();
        let source = "int f() {\n    return 1;\n}\n";
        let fixture = Fixture::new(source);
        let good = fixture.receipt(&evidence, source);
        assert!(fixture.resolve(&good, &evidence).is_ok());
        for field in ["elfSha256", "sourceSnapshotId", "sourceManifestSha256"] {
            let mut wrong = good.clone();
            wrong[field] = digest_text("wrong").to_hex().into();
            assert!(fixture.resolve(&wrong, &evidence).is_err(), "{field}");
        }
        let key = evidence.hint.compiler_path.as_ref();
        let mut wrong_file = good.clone();
        wrong_file["files"][key]["sha256"] = digest_text("wrong").to_hex().into();
        assert!(fixture.resolve(&wrong_file, &evidence).is_err());
        for line in [0, 4] {
            let mut wrong_line = evidence.clone();
            wrong_line.hint.line = line;
            assert!(fixture.resolve(&good, &wrong_line).is_err());
        }
        let mut same_basename = evidence.clone();
        same_basename.hint.compiler_path = "/another/build/native/usage.c".into();
        assert!(fixture.resolve(&good, &same_basename).is_err());
        let mut ambiguous = evidence.clone();
        ambiguous.hint.unique_file_key = false;
        assert!(fixture.resolve(&good, &ambiguous).is_err());
    }

    #[test]
    fn rejects_traversal_duplicate_keys_and_tampered_cache() {
        let evidence = evidence();
        let source = "int f() {\n    return 1;\n}\n";
        let fixture = Fixture::new(source);
        let good = fixture.receipt(&evidence, source);
        let mut traversal = good.clone();
        traversal["files"][evidence.hint.compiler_path.as_ref()]["path"] = "../outside.c".into();
        assert!(fixture.resolve(&traversal, &evidence).is_err());

        let encoded = good.to_string();
        let duplicate = format!(r#"{{"schema":"{SCHEMA}",{}"#, &encoded[1..]);
        let path = fixture.root.path().join("duplicate.json");
        std::fs::write(&path, duplicate).unwrap();
        let resolver = NativeSourceResolver(fixture.paths.clone());
        assert!(resolver.resolve(&path, &evidence).is_err());

        let digest = digest_text(source).to_hex();
        let cached = fixture
            .paths
            .cache_root()
            .unwrap()
            .join(&digest[..2])
            .join(&digest[2..]);
        std::fs::write(cached, source.replace('1', "2")).unwrap();
        assert!(fixture.resolve(&good, &evidence).is_err());
    }
}
