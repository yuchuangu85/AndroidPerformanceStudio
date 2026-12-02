//! ART method handoff is scoped to an observed APK and a trusted local build
//! receipt. Method membership is not an allocation position.
use super::{SourceWorkspace, memory_diagnosis::BuildReceipt, service::SourcePaths};
use aps_contracts::SourceDigest;
use aps_perfetto::heap_profile::ManagedFramePosition;
use aps_source::{
    ContentAddressedSourceCache, MAX_SOURCE_FILE_BYTES, SourceLanguage, SourceLocation,
    SourceProviderKind, SourceRange, SourceRepository, SourceSymbolKind, SourceWorkspacePhase,
};
use std::{collections::BTreeSet, path::Path};

const MAX_CLASS_FILES: usize = 32;
const MAX_AST_NODES: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArtMethodEvidence {
    pub(crate) package: String,
    pub(crate) apk_digests: Vec<SourceDigest>,
    pub(crate) method: String,
    pub(crate) position: Option<ManagedFramePosition>,
}

#[derive(Clone)]
pub(crate) struct ArtSourceResolver(SourcePaths);

impl SourceWorkspace {
    pub(crate) fn art_source_resolver(&self) -> ArtSourceResolver {
        ArtSourceResolver(self.paths.clone())
    }
}

impl ArtSourceResolver {
    pub(crate) fn resolve(
        &self,
        receipt_path: &Path,
        evidence: &ArtMethodEvidence,
    ) -> Result<SourceLocation, String> {
        let receipt = BuildReceipt::read(receipt_path)?;
        let snapshot_id = receipt.match_unmapped_build(&evidence.package, &evidence.apk_digests)?;
        let (package, owners, method) = split_method(&evidence.method)
            .ok_or("The ART frame names no supported source method.")?;
        let outer = format!("{package}.{}", owners[0]);
        let index = aps_storage::Storage::open(
            self.0
                .database
                .as_ref()
                .ok_or("The source index is unavailable.")?,
        )?;
        let snapshot = index
            .snapshot(snapshot_id)?
            .filter(|source| receipt.matches_source(source))
            .ok_or("Import the complete immutable source snapshot named in the build receipt.")?;
        let workspace = index
            .workspace(snapshot.workspace_id)?
            .filter(|workspace| {
                workspace.config.kind() == SourceProviderKind::Local
                    && workspace.phase == SourceWorkspacePhase::Ready
            })
            .ok_or("The ART build receipt must refer to a ready local source workspace.")?;
        let candidates = index.symbols_qualified(
            snapshot.id,
            SourceSymbolKind::Type,
            &outer,
            MAX_CLASS_FILES + 1,
        )?;
        if candidates.len() > MAX_CLASS_FILES {
            return Err("The ART declaring type is ambiguous in this snapshot.".into());
        }
        let cache = ContentAddressedSourceCache::new(self.0.cache_root()?);
        let mut searched = BTreeSet::new();
        let mut matched = None;
        let mut matched_owner = false;
        for candidate in candidates {
            if !searched.insert(candidate.relative_path.clone()) {
                continue;
            }
            let file = index
                .file(snapshot.id, &candidate.relative_path)?
                .filter(|file| {
                    matches!(file.language, SourceLanguage::Java | SourceLanguage::Kotlin)
                        && file.size_bytes <= MAX_SOURCE_FILE_BYTES
                })
                .ok_or("The ART source candidate is missing or exceeds its source budget.")?;
            let bytes = cache.read_bounded(file.content_hash, MAX_SOURCE_FILE_BYTES)?;
            if bytes.len() as u64 != file.size_bytes {
                return Err("The indexed ART source does not match its stored file size.".into());
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| "ART source must be UTF-8.")?;
            let (is_owner, body) = method_body(text, file.language, package, &owners, method)?;
            if is_owner && std::mem::replace(&mut matched_owner, true) {
                return Err("The ART declaring type is not unique in the matched build.".into());
            }
            if let Some(body) = body {
                let range = evidence.position.as_ref().and_then(|position| {
                    let line = usize::try_from(position.line).ok()?;
                    ((position.file == file.relative_path
                        || position.file == file.relative_path.rsplit('/').next()?)
                        && (body.start_line..=body.end_line).contains(&line))
                    .then_some(SourceRange {
                        start_line: line,
                        end_line: line,
                    })
                });
                matched = Some(SourceLocation {
                    workspace_id: workspace.id,
                    snapshot_id: snapshot.id,
                    relative_path: file.relative_path,
                    range,
                    content_hash: file.content_hash,
                });
            }
        }
        matched.ok_or_else(|| "No unique ART method in the verified source snapshot.".into())
    }
}

fn split_method(symbol: &str) -> Option<(&str, Vec<&str>, &str)> {
    let prefix = symbol.split_once('(').map_or(symbol, |(prefix, _)| prefix);
    let qualified = prefix.split_whitespace().last()?;
    let (owner, method) = qualified.rsplit_once('.')?;
    let (package, name) = owner.rsplit_once('.')?;
    let owners = name.split('$').collect::<Vec<_>>();
    let identifier = |part: &str| {
        let mut bytes = part.bytes();
        bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    (owners.len() <= 16
        && owners.iter().all(|n| identifier(n))
        && package.split('.').all(identifier)
        && identifier(method))
    .then_some((package, owners, method))
}

fn member(node: tree_sitter::Node<'_>) -> tree_sitter::Node<'_> {
    if node.kind() == "class_member_declaration" {
        node.named_child(0).unwrap_or(node)
    } else {
        node
    }
}

/// AST-based direct owner/member lookup. We refuse overloaded names rather
/// than reversing erasure/synthetic bridge methods or guessing from a frame.
fn method_body(
    text: &str,
    language: SourceLanguage,
    package: &str,
    owners: &[&str],
    method: &str,
) -> Result<(bool, Option<SourceRange>), String> {
    let grammar = match language {
        SourceLanguage::Java => tree_sitter_java::LANGUAGE.into(),
        SourceLanguage::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
        _ => return Ok((false, None)),
    };
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&grammar)
        .map_err(|_| "ART source grammar unavailable.")?;
    let tree = parser
        .parse(text, None)
        .ok_or("ART source parser returned no tree.")?;
    let root = tree.root_node();
    if root.has_error() || root.descendant_count() > MAX_AST_NODES {
        return Err("Cannot verify this ART source method within the source search budget.".into());
    }
    let text = |node: tree_sitter::Node<'_>| node.utf8_text(text.as_bytes()).ok();
    let actual = root
        .named_children(&mut root.walk())
        .find(|node| matches!(node.kind(), "package_declaration" | "package_header"))
        .and_then(|node| {
            node.named_children(&mut node.walk()).find(|child| {
                matches!(
                    child.kind(),
                    "identifier" | "scoped_identifier" | "qualified_identifier"
                )
            })
        })
        .and_then(text);
    if actual != Some(package) {
        return Ok((false, None));
    }
    let mut container = root;
    for (depth, owner) in owners.iter().enumerate() {
        let mut cursor = container.walk();
        let mut candidates = container
            .named_children(&mut cursor)
            .map(member)
            .filter(|node| {
                matches!(
                    node.kind(),
                    "class_declaration"
                        | "object_declaration"
                        | "interface_declaration"
                        | "enum_declaration"
                        | "record_declaration"
                ) && node.child_by_field_name("name").and_then(text) == Some(*owner)
            });
        let Some(node) = candidates.next() else {
            return Ok((false, None));
        };
        if candidates.next().is_some() {
            return Err("Ambiguous ART declaring type.".into());
        }
        let Some(body) = node.child_by_field_name("body").or_else(|| {
            node.named_children(&mut node.walk())
                .find(|node| matches!(node.kind(), "class_body" | "enum_class_body"))
        }) else {
            return Ok((depth + 1 == owners.len(), None));
        };
        // Java enum declarations wrap methods in enum_body_declarations.
        container = if body.kind() == "enum_body" {
            let Some(nodes) = body
                .named_children(&mut body.walk())
                .find(|node| node.kind() == "enum_body_declarations")
            else {
                return Ok((depth + 1 == owners.len(), None));
            };
            nodes
        } else {
            body
        };
    }
    let mut cursor = container.walk();
    let mut candidates = container
        .named_children(&mut cursor)
        .map(member)
        .filter(|node| {
            matches!(node.kind(), "method_declaration" | "function_declaration")
                && node.child_by_field_name("name").and_then(text) == Some(method)
        });
    let Some(found) = candidates.next() else {
        return Ok((true, None));
    };
    if candidates.next().is_some() {
        return Err("ART method name is overloaded; refusing an ambiguous source jump.".into());
    }
    let body = found.child_by_field_name("body").or_else(|| {
        found
            .named_children(&mut found.walk())
            .find(|node| node.kind() == "function_body")
    });
    Ok((
        true,
        body.map(|body| SourceRange {
            start_line: body.start_position().row + 1,
            end_line: body.end_position().row + usize::from(body.end_position().column > 0),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::service;
    use aps_platform::TempWorkspace;

    #[test]
    fn verified_build_resolves_method_only_until_trace_position_is_verified() {
        let temp = TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("Activity.java"),
            "package example.app;\nclass Activity {\n  void allocate() {\n    new Object();\n  }\n}\n",
        ).unwrap();
        let paths =
            SourcePaths::from_metadata_path(Some(&temp.path().join("aps-metadata.sqlite3")));
        let workspace =
            service::add_local(&paths, project.clone(), "ART".into(), &mut |_| {}).unwrap();
        let snapshot = service::snapshot(&paths, workspace.active_snapshot_id.unwrap())
            .unwrap()
            .unwrap();
        let apk = aps_source::digest_text("apk");
        let receipt_path = temp.path().join("receipt.json");
        let receipt = |mapping| {
            serde_json::json!({
                "version":1, "package":"example.app", "apkSha256":[apk.to_hex()],
                "sourceSnapshotId":snapshot.id.to_hex(), "sourceManifestSha256":snapshot.manifest_hash.to_hex(),
                "mappingFileSha256":mapping,
            })
        };
        std::fs::write(&receipt_path, receipt(serde_json::Value::Null).to_string()).unwrap();
        // Current working file modifications cannot alter a verified jump.
        std::fs::write(project.join("Activity.java"), "changed").unwrap();
        let mut evidence = ArtMethodEvidence {
            package: "example.app".into(),
            apk_digests: vec![apk],
            method: "void example.app.Activity.allocate()".into(),
            position: None,
        };
        let resolver = ArtSourceResolver(paths);
        let method = resolver.resolve(&receipt_path, &evidence).unwrap();
        assert_eq!(method.relative_path, "Activity.java");
        assert_eq!(method.snapshot_id, snapshot.id);
        assert_eq!(method.range, None);
        evidence.position = Some(ManagedFramePosition {
            file: "Activity.java".into(),
            line: 4,
        });
        assert_eq!(
            resolver.resolve(&receipt_path, &evidence).unwrap().range,
            Some(SourceRange {
                start_line: 4,
                end_line: 4
            })
        );
        for (file, line) in [
            ("/unverified/Activity.java", 4),
            ("Elsewhere.java", 4),
            ("Activity.java", 1),
        ] {
            evidence.position = Some(ManagedFramePosition {
                file: file.into(),
                line,
            });
            assert!(
                resolver
                    .resolve(&receipt_path, &evidence)
                    .unwrap()
                    .range
                    .is_none()
            );
        }
        evidence.apk_digests[0] = aps_source::digest_text("wrong");
        assert!(resolver.resolve(&receipt_path, &evidence).is_err());
        evidence.apk_digests[0] = apk;
        std::fs::write(
            &receipt_path,
            receipt(serde_json::json!(apk.to_hex())).to_string(),
        )
        .unwrap();
        assert!(resolver.resolve(&receipt_path, &evidence).is_err());
    }

    #[test]
    fn exact_owner_prevents_near_name_and_overload_fallback() {
        let source = "package test.app\nclass Owner {\n  fun allocate() { println(1) }\n}\nclass Other {\n  fun allocate() { println(2) }\n}\n";
        assert_eq!(
            method_body(
                source,
                SourceLanguage::Kotlin,
                "test.app",
                &["Owner"],
                "allocate"
            )
            .unwrap(),
            (
                true,
                Some(SourceRange {
                    start_line: 3,
                    end_line: 3
                })
            )
        );
        assert_eq!(
            method_body(
                source,
                SourceLanguage::Kotlin,
                "test.apps",
                &["Owner"],
                "allocate"
            )
            .unwrap(),
            (false, None)
        );
        let ambiguous =
            "package test.app; class Owner {void allocate() {} void allocate(int n) {}}";
        assert!(
            method_body(
                ambiguous,
                SourceLanguage::Java,
                "test.app",
                &["Owner"],
                "allocate"
            )
            .is_err()
        );
        assert!(split_method("test.app.Owner.allocate$default").is_none());
    }
}
