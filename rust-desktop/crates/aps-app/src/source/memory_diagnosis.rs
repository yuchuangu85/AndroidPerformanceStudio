//! Verified build-receipt handoff for a declaring HPROF field. Suggested
//! source edits are lexical candidates, never observed writes or releases.
use super::{SourceWorkspace, service::SourcePaths};
use aps_contracts::SourceDigest;
use aps_source::{
    ContentAddressedSourceCache, SourceLanguage, SourceLocation, SourceProviderKind, SourceRange,
    SourceRepository, SourceSnapshot, SourceSnapshotId, SourceSymbolKind, SourceWorkspacePhase,
};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

mod candidates;

const MAX_RECEIPT_BYTES: u64 = 16 * 1024;
const MAX_APKS: usize = 64;
const MAX_TYPE_FILES: usize = 32;
const MAX_AST_NODES: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FieldCandidateKind {
    Write,
    Cleanup,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FieldCandidate {
    pub kind: FieldCandidateKind,
    pub location: SourceLocation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerifiedMemoryField {
    pub declaration: SourceLocation,
    pub candidates: Vec<FieldCandidate>,
    pub truncated: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OpenVerifiedMemoryField {
    pub package_name: String,
    pub apk_digests: Vec<SourceDigest>,
    pub snapshot_digest: SourceDigest,
    pub mapping_digest: Option<SourceDigest>,
    pub declaring_class: String,
    pub field_name: String,
}

#[derive(Debug)]
pub(crate) struct BuildReceipt {
    package: String,
    apk_digests: BTreeSet<SourceDigest>,
    source_snapshot: SourceSnapshotId,
    source_manifest: SourceDigest,
    mapping_file: Option<SourceDigest>,
}

impl BuildReceipt {
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        Self::parse(&bounded_read(path, MAX_RECEIPT_BYTES)?)
    }

    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let value = aps_json::parse_slice(
            bytes,
            aps_json::Limits {
                max_bytes: MAX_RECEIPT_BYTES,
                max_depth: 4,
                max_nodes: 256,
                max_string_bytes: 512,
                max_collection_items: MAX_APKS,
            },
        )
        .map_err(|_| "Invalid or ambiguous build receipt JSON.")?;
        let obj = value
            .as_object()
            .ok_or("Build receipt must be an object.")?;
        let text = |key| {
            obj.get(key)
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("Build receipt requires {key}."))
        };
        if obj.len() != 6 || obj.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
            return Err("Expected Memory build receipt version 1 with six fields.".into());
        }
        let package = text("package")?.to_owned();
        if package.len() > 255 || !package.split('.').all(identifier) {
            return Err("Invalid build receipt package.".into());
        }
        let apks = obj
            .get("apkSha256")
            .and_then(serde_json::Value::as_array)
            .filter(|list| !list.is_empty() && list.len() <= MAX_APKS)
            .ok_or("Build receipt requires all installed APK digests.")?;
        let apk_digests = apks
            .iter()
            .map(|item| SourceDigest::from_hex(item.as_str().ok_or("Invalid APK digest.")?))
            .collect::<Result<BTreeSet<_>, _>>()?;
        if apk_digests.len() != apks.len() {
            return Err("Duplicate build receipt APK digests.".into());
        }
        let mapping_file = match obj.get("mappingFileSha256") {
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(digest)) => Some(SourceDigest::from_hex(digest)?),
            _ => return Err("Set mappingFileSha256 to the mapping.txt digest or null.".into()),
        };
        Ok(Self {
            package,
            apk_digests,
            source_snapshot: SourceSnapshotId::from_hex(text("sourceSnapshotId")?)?,
            source_manifest: SourceDigest::from_hex(text("sourceManifestSha256")?)?,
            mapping_file,
        })
    }

    pub(crate) fn verify_capture(&self, request: &OpenVerifiedMemoryField) -> Result<(), String> {
        let measured = request.apk_digests.iter().copied().collect::<BTreeSet<_>>();
        if request.package_name != self.package
            || request.apk_digests.len() != measured.len()
            || measured != self.apk_digests
        {
            return Err(
                "Installed package/APK bytes do not match the selected build receipt.".into(),
            );
        }
        if self.mapping_file.is_some() != request.mapping_digest.is_some() {
            return Err("The active heap mapping does not match the build receipt mode. Import the correct mapping in Memory first.".into());
        }
        Ok(())
    }

    pub(crate) fn needs_mapping(&self) -> bool {
        self.mapping_file.is_some()
    }

    pub(super) fn match_unmapped_build(
        &self,
        package: &str,
        measured: &[SourceDigest],
    ) -> Result<SourceSnapshotId, String> {
        let digests = measured.iter().copied().collect::<BTreeSet<_>>();
        if self.package != package || digests.len() != measured.len() || digests != self.apk_digests
        {
            return Err(
                "Installed package/APK bytes do not match the selected build receipt.".into(),
            );
        }
        if self.mapping_file.is_some() {
            return Err(
                "Minified ART method resolution is not supported; keep the recorded method.".into(),
            );
        }
        Ok(self.source_snapshot)
    }

    pub(super) fn matches_source(&self, source: &SourceSnapshot) -> bool {
        source.id == self.source_snapshot
            && source.manifest_hash == self.source_manifest
            && source.index_complete
    }

    fn field(
        &self,
        request: &OpenVerifiedMemoryField,
        mapping_path: Option<&Path>,
    ) -> Result<(String, String), String> {
        self.verify_capture(request)?;
        let class = request.declaring_class.replace('/', ".");
        if let Some(expected) = self.mapping_file {
            let path = mapping_path.ok_or("The matching mapping.txt was not selected.")?;
            let mapping = bounded_read(path, aps_memory::MAX_MAPPING_BYTES as u64)?;
            if aps_source::digest_bytes(&mapping) != expected {
                return Err(
                    "The selected mapping.txt bytes do not match the build receipt.".into(),
                );
            }
            let mapping = std::str::from_utf8(&mapping)
                .map_err(|_| "The selected mapping.txt is not UTF-8.")?;
            let pairs = aps_memory::parse_mapping(mapping)?;
            let canonical = aps_memory::class_mapping_digest(&pairs)
                .map_err(|_| "Could not validate the active heap class mapping.")?;
            if canonical != request.mapping_digest.map(SourceDigest::to_hex) {
                return Err(
                    "The selected mapping differs from the active heap class mapping.".into(),
                );
            }
            resolve_mapped_field(mapping, &class, &request.field_name)
        } else if mapping_path.is_none() {
            Ok((class, request.field_name.clone()))
        } else {
            Err("An unmapped build receipt cannot use a mapping file.".into())
        }
    }
}

fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| "Could not inspect the selected file.")?;
    if !metadata.file_type().is_file() || metadata.len() > limit {
        return Err("The selected input must be a bounded, regular file.".into());
    }
    let file = File::open(path).map_err(|_| "Could not open the selected file.")?;
    if !file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() <= limit)
    {
        return Err("The selected file is no longer a bounded, regular file.".into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the selected file.")?;
    if bytes.len() as u64 > limit {
        return Err("The selected file exceeds the input limit.".into());
    }
    Ok(bytes)
}

/// Ambiguous field/owner mapping is a hard stop. R8 methods, qualified moved
/// members, and synthetic fields are deliberately not resolved here.
fn resolve_mapped_field(
    mapping: &str,
    class: &str,
    field: &str,
) -> Result<(String, String), String> {
    let mut active_owner = None;
    let mut found_owner = false;
    let mut found_field = None;
    for line in mapping.lines() {
        let row = line.trim();
        if row.is_empty() || row.starts_with('#') {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            active_owner = match row
                .strip_suffix(':')
                .and_then(|row| row.rsplit_once(" -> "))
            {
                Some((owner, raw)) if raw == class => {
                    if found_owner {
                        return Err("Ambiguous declaring type in mapping.txt.".into());
                    }
                    found_owner = true;
                    Some(owner)
                }
                _ => None,
            };
        } else if let Some(owner) = active_owner
            && let Some((original, raw)) = row.rsplit_once(" -> ")
            && raw == field
            && !original.contains('(')
        {
            let mut words = original.split_whitespace();
            let _type = words.next();
            let name = words.next().filter(|name| identifier(name));
            if name.is_none() || words.next().is_some() || found_field.is_some() {
                return Err("Ambiguous or unsupported member mapping.".into());
            }
            found_field = name.map(|name| (owner.to_owned(), name.to_owned()));
        }
    }
    found_field.ok_or_else(|| "No unique field mapping proves the source declaration.".into())
}

#[derive(Clone)]
pub(crate) struct Resolver(SourcePaths);

impl SourceWorkspace {
    pub(crate) fn memory_field_resolver(&self) -> Resolver {
        Resolver(self.paths.clone())
    }
}

impl Resolver {
    pub(crate) fn resolve(
        &self,
        receipt: &BuildReceipt,
        request: &OpenVerifiedMemoryField,
        mapping_path: Option<&Path>,
    ) -> Result<VerifiedMemoryField, String> {
        let (class, field) = receipt.field(request, mapping_path)?;
        let (package, names) = class.rsplit_once('.').unwrap_or(("", &class));
        let names = names.split('$').collect::<Vec<_>>();
        if class.len() > 1024
            || !identifier(&field)
            || names.len() > 16
            || !names.iter().all(|name| identifier(name))
            || !(package.is_empty() || package.split('.').all(identifier))
        {
            return Err(
                "The captured field/type does not identify a supported source declaration.".into(),
            );
        }
        let index = aps_storage::Storage::open(
            self.0
                .database
                .as_ref()
                .ok_or("The source index is unavailable.")?,
        )?;
        let snapshot = index
            .snapshot(receipt.source_snapshot)?
            .filter(|source| receipt.matches_source(source))
            .ok_or("Import the complete immutable source snapshot named in the build receipt.")?;
        let workspace = index.workspace(snapshot.workspace_id)?
            .filter(|workspace| workspace.config.kind() == SourceProviderKind::Local
                && workspace.phase == SourceWorkspacePhase::Ready)
            .ok_or("The receipt does not refer to a ready, explicitly imported local source workspace.")?;
        let outer = if package.is_empty() {
            names[0].to_owned()
        } else {
            format!("{package}.{}", names[0])
        };
        let candidates = index.symbols_qualified(
            snapshot.id,
            SourceSymbolKind::Type,
            &outer,
            MAX_TYPE_FILES + 1,
        )?;
        if candidates.len() > MAX_TYPE_FILES {
            return Err("The declaring class is ambiguous in the source snapshot.".into());
        }
        let cache = ContentAddressedSourceCache::new(self.0.cache_root()?);
        let mut seen = BTreeSet::new();
        let mut matches = Vec::new();
        let mut owners = 0;
        for candidate in candidates {
            if !seen.insert(candidate.relative_path.clone()) {
                continue;
            }
            let file = index
                .file(snapshot.id, &candidate.relative_path)?
                .ok_or("A source index entry no longer has a file.")?;
            if file.size_bytes > aps_source::MAX_SOURCE_FILE_BYTES {
                continue;
            }
            let bytes = cache.read_bounded(file.content_hash, aps_source::MAX_SOURCE_FILE_BYTES)?;
            if bytes.len() as u64 != file.size_bytes {
                return Err(
                    "The indexed source size does not match the verified source content.".into(),
                );
            }
            let text =
                std::str::from_utf8(&bytes).map_err(|_| "A candidate source file is not UTF-8.")?;
            let (is_owner, evidence) =
                find_declaration(text, file.language, package, &names, &field)?;
            owners += usize::from(is_owner);
            if let Some((range, candidates, truncated)) = evidence {
                let declaration = SourceLocation {
                    workspace_id: workspace.id,
                    snapshot_id: snapshot.id,
                    relative_path: file.relative_path,
                    range: Some(range),
                    content_hash: file.content_hash,
                };
                let candidates = candidates
                    .into_iter()
                    .map(|(kind, line)| FieldCandidate {
                        kind,
                        location: SourceLocation {
                            range: Some(SourceRange {
                                start_line: line,
                                end_line: line,
                            }),
                            ..declaration.clone()
                        },
                    })
                    .collect();
                matches.push(VerifiedMemoryField {
                    declaration,
                    candidates,
                    truncated,
                });
            }
        }
        if owners != 1 || matches.len() != 1 {
            return Err(
                "No unique exact field declaration in the verified source snapshot.".into(),
            );
        }
        Ok(matches.pop().unwrap())
    }
}

fn identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

type Declaration = (SourceRange, Vec<(FieldCandidateKind, usize)>, bool);

fn find_declaration(
    text: &str,
    language: SourceLanguage,
    package: &str,
    names: &[&str],
    field: &str,
) -> Result<(bool, Option<Declaration>), String> {
    let grammar = match language {
        SourceLanguage::Java => tree_sitter_java::LANGUAGE.into(),
        SourceLanguage::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
        _ => return Ok((false, None)),
    };
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&grammar)
        .map_err(|_| "Source grammar unavailable.")?;
    let tree = parser
        .parse(text, None)
        .ok_or("Source parser returned no tree.")?;
    let root = tree.root_node();
    if root.has_error() {
        return Err("The source declaration could not be parsed reliably.".into());
    }
    let bytes = text.as_bytes();
    let node_text = |node: tree_sitter::Node<'_>| node.utf8_text(bytes).ok();
    let actual_package = root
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
        .and_then(node_text)
        .unwrap_or_default();
    if actual_package != package {
        return Ok((false, None));
    }

    let mut types = vec![(root, 0)];
    let mut examined = 0;
    let mut owner_found = false;
    let mut owner_body = None;
    let mut found = None;
    while let Some((container, level)) = types.pop() {
        let mut cursor = container.walk();
        for item in container.named_children(&mut cursor) {
            examined += 1;
            if examined > MAX_AST_NODES {
                return Err("The field declaration exceeded the source search budget.".into());
            }
            let node = if item.kind() == "class_member_declaration" {
                item.named_child(0).unwrap_or(item)
            } else {
                item
            };
            if node.kind() == "enum_body_declarations" {
                types.push((node, level));
            } else if level < names.len()
                && matches!(
                    node.kind(),
                    "class_declaration"
                        | "object_declaration"
                        | "enum_declaration"
                        | "interface_declaration"
                )
                && node.child_by_field_name("name").and_then(node_text) == Some(names[level])
            {
                if level + 1 == names.len() {
                    if owner_found {
                        return Err("The declaring type is ambiguous.".into());
                    }
                    owner_found = true;
                }
                let body = node.child_by_field_name("body").or_else(|| {
                    node.named_children(&mut node.walk())
                        .find(|child| matches!(child.kind(), "class_body" | "enum_class_body"))
                });
                if let Some(body) = body {
                    if level + 1 == names.len() {
                        owner_body = Some(body);
                    }
                    types.push((body, level + 1));
                }
                if level + 1 == names.len()
                    && language == SourceLanguage::Kotlin
                    && let Some(constructor) = node
                        .named_children(&mut node.walk())
                        .find(|child| child.kind() == "primary_constructor")
                    && let Some(params) = constructor
                        .named_children(&mut constructor.walk())
                        .find(|child| child.kind() == "class_parameters")
                {
                    types.push((params, level + 1));
                }
            } else if level == names.len() {
                let is_named = |name: tree_sitter::Node<'_>| node_text(name) == Some(field);
                let mut declarations = Vec::new();
                match node.kind() {
                    "field_declaration" | "constant_declaration" => {
                        let mut field_cursor = node.walk();
                        declarations.extend(
                            node.children_by_field_name("declarator", &mut field_cursor)
                                .filter_map(|declarator| declarator.child_by_field_name("name"))
                                .filter(|name| is_named(*name)),
                        );
                    }
                    "property_declaration"
                        if !node.named_children(&mut node.walk()).any(|child| {
                            matches!(child.kind(), "property_delegate" | "getter" | "setter")
                        }) =>
                    {
                        if let Some(name) = node
                            .named_children(&mut node.walk())
                            .find(|child| child.kind() == "variable_declaration")
                            .and_then(|var| {
                                var.named_children(&mut var.walk())
                                    .find(|child| child.kind() == "identifier")
                            })
                            .filter(|name| is_named(*name))
                        {
                            declarations.push(name);
                        }
                    }
                    "class_parameter"
                        if node
                            .children(&mut node.walk())
                            .any(|child| matches!(child.kind(), "val" | "var")) =>
                    {
                        if let Some(name) = node
                            .named_children(&mut node.walk())
                            .find(|child| child.kind() == "identifier")
                            .filter(|name| is_named(*name))
                        {
                            declarations.push(name);
                        }
                    }
                    _ => {}
                }
                for name in declarations {
                    if found.is_some() {
                        return Err("The field declaration is ambiguous.".into());
                    }
                    let line = name.start_position().row + 1;
                    found = Some(SourceRange {
                        start_line: line,
                        end_line: line,
                    });
                }
            }
        }
    }
    Ok((
        owner_found,
        found.map(|range| {
            let (sites, truncated) = owner_body
                .map(|body| candidates::scan(body, bytes, language, field))
                .unwrap_or_default();
            (range, sites, truncated)
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declaration(
        text: &str,
        language: SourceLanguage,
        package: &str,
        names: &[&str],
        field: &str,
    ) -> Result<(bool, Option<SourceRange>), String> {
        find_declaration(text, language, package, names, field)
            .map(|(owner, evidence)| (owner, evidence.map(|(range, _, _)| range)))
    }

    fn digest(value: u8) -> SourceDigest {
        SourceDigest::from_bytes([value; 32])
    }
    fn request() -> OpenVerifiedMemoryField {
        OpenVerifiedMemoryField {
            package_name: "com.example".into(),
            apk_digests: vec![digest(1), digest(2)],
            snapshot_digest: digest(3),
            mapping_digest: None,
            declaring_class: "com.example.Owner".into(),
            field_name: "held".into(),
        }
    }
    fn receipt(mapping: Option<SourceDigest>) -> String {
        serde_json::json!({
            "version": 1,
            "package": "com.example",
            "apkSha256": [digest(2).to_hex(), digest(1).to_hex()],
            "sourceSnapshotId": digest(4).to_hex(),
            "sourceManifestSha256": digest(5).to_hex(),
            "mappingFileSha256": mapping.map(SourceDigest::to_hex),
        })
        .to_string()
    }

    #[test]
    fn receipt_rejects_incomplete_actual_splits_duplicate_keys_and_wrong_mapping_mode() {
        let mut request = request();
        let body = receipt(None);
        let credential = BuildReceipt::parse(body.as_bytes()).unwrap();
        credential.verify_capture(&request).unwrap();
        request.apk_digests.pop();
        assert!(credential.verify_capture(&request).is_err());
        request.apk_digests.push(digest(9));
        assert!(credential.verify_capture(&request).is_err());
        request.apk_digests[1] = digest(2);
        request.mapping_digest = Some(digest(9));
        assert!(credential.verify_capture(&request).is_err());
        let duplicate = format!("{{\"version\":1,{}", &body[1..]);
        assert!(BuildReceipt::parse(duplicate.as_bytes()).is_err());
    }

    #[test]
    fn mapped_field_requires_exact_unique_owner_and_raw_member() {
        let mapping = "p.Owner -> a:\n    java.lang.Object held -> x\n    1:1:void method():1:1 -> x\np.Other -> b:\n    java.lang.Object notHeld -> x\n";
        assert_eq!(
            resolve_mapped_field(mapping, "a", "x").unwrap(),
            ("p.Owner".into(), "held".into())
        );
        assert!(resolve_mapped_field(mapping, "a", "held").is_err());
        assert!(resolve_mapped_field(mapping, "p.Owner", "x").is_err());
        assert!(resolve_mapped_field(&format!("{mapping}p.Duplicate -> a:\n"), "a", "x").is_err());
        assert!(
            resolve_mapped_field(
                "p.Owner -> a:\n    java.lang.Object p.Other.held -> x\n",
                "a",
                "x"
            )
            .is_err()
        );
    }

    #[test]
    fn java_declaration_rejects_wrong_package_and_inherited_or_method_local_name() {
        let text = r#"package com.example;
class Owner {
    Object ownerField, held;
    void method() { Object local; }
    class Nested {
        Object held;
    }
}
class Child extends Owner {}
"#;
        let d = |package, names: &[&str], field| {
            declaration(text, SourceLanguage::Java, package, names, field).unwrap()
        };
        assert_eq!(
            d("com.example", &["Owner"], "held").1.unwrap().start_line,
            3
        );
        assert_eq!(
            d("com.example", &["Owner", "Nested"], "held")
                .1
                .unwrap()
                .start_line,
            6
        );
        assert_eq!(d("com.example", &["Child"], "held"), (true, None));
        assert_eq!(d("com.example", &["Owner"], "local"), (true, None));
        assert_eq!(d("com.other", &["Owner"], "held"), (false, None));
    }

    #[test]
    fn kotlin_declaration_requires_direct_property_not_constructor_argument_or_delegate() {
        let text = r#"package com.example
class Owner(private val first: Any, argument: Any) {
    private var held: Any? = null
    private val delegate by lazy { Any() }
    fun f() { val local = Any() }
}
"#;
        let d = |field| {
            declaration(
                text,
                SourceLanguage::Kotlin,
                "com.example",
                &["Owner"],
                field,
            )
            .unwrap()
            .1
        };
        assert_eq!(d("first").unwrap().start_line, 2);
        assert_eq!(d("held").unwrap().start_line, 3);
        for missing in ["argument", "delegate", "local"] {
            assert!(d(missing).is_none(), "{missing}");
        }
    }

    #[test]
    fn candidates_distinguish_owner_writes_and_cleanup_from_shadowing() {
        use FieldCandidateKind::{Cleanup, Write};
        let java = r#"package com.example;
class Owner {
    Cache held = new Cache();
    void assign(Cache value) { held = value; }
    void clean() { this.held.clear(); }
    void reset() { held = null; }
    void unrelated(Cache held, Owner other) {
        held.clear();
        other.held = null;
        this.held = held;
    }
    void local() { Cache held = new Cache(); held.clear(); }
    void anonymously() {
        Object x = new Object() { Cache held; void reset() { this.held = null; } };
    }
    class Nested { Cache held; void reset() { this.held = null; } }
}
"#;
        let (_, verified) = find_declaration(
            java,
            SourceLanguage::Java,
            "com.example",
            &["Owner"],
            "held",
        )
        .unwrap();
        let (_, sites, truncated) = verified.unwrap();
        assert!(!truncated);
        assert_eq!(
            sites,
            vec![
                (Write, 3),
                (Write, 4),
                (Write, 10),
                (Cleanup, 5),
                (Cleanup, 6)
            ]
        );

        let kotlin = r#"package com.example
class Owner {
    private var held: MutableList<Int>? = mutableListOf()
    fun assign(value: MutableList<Int>) { held = value }
    fun clean() { this.held?.clear() }
    fun reset() { held = null }
    fun other(held: MutableList<Int>) { held.clear() }
    fun Other.noGuess() { this.held.clear() }
}
"#;
        let (_, verified) = find_declaration(
            kotlin,
            SourceLanguage::Kotlin,
            "com.example",
            &["Owner"],
            "held",
        )
        .unwrap();
        let (_, sites, truncated) = verified.unwrap();
        assert!(!truncated);
        assert_eq!(
            sites,
            vec![(Write, 3), (Write, 4), (Cleanup, 5), (Cleanup, 6)]
        );
    }

    #[test]
    fn candidate_budgets_preserve_both_directions() {
        use FieldCandidateKind::{Cleanup, Write};
        let body = "held = new Object();\n".repeat(30);
        let java = format!("class Owner {{ Object held; void set() {{\n{body}held = null;\n}} }}");
        let (_, verified) =
            find_declaration(&java, SourceLanguage::Java, "", &["Owner"], "held").unwrap();
        let (_, sites, truncated) = verified.unwrap();
        assert!(truncated);
        assert_eq!(sites.iter().filter(|(kind, _)| *kind == Write).count(), 12);
        assert!(sites.contains(&(Cleanup, 32)));
    }

    #[test]
    fn receipt_binds_complete_immutable_snapshot_and_manifest() {
        let credential = BuildReceipt::parse(receipt(None).as_bytes()).unwrap();
        let mut source = SourceSnapshot {
            id: SourceSnapshotId::from_digest(digest(4)),
            workspace_id: aps_source::SourceWorkspaceId::from_digest(digest(9)),
            immutable_revision: "local:fixture".into(),
            dirty_content_digest: None,
            manifest_hash: digest(5),
            created_unix_ms: 1,
            index_version: 1,
            index_complete: true,
        };
        assert!(credential.matches_source(&source));
        source.manifest_hash = digest(6);
        assert!(!credential.matches_source(&source));
        source.manifest_hash = digest(5);
        source.index_complete = false;
        assert!(!credential.matches_source(&source));
    }

    #[test]
    fn local_resolution_reads_verified_cached_field_and_rejects_wrong_mapping_bytes() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(std::env::temp_dir().join(format!(
            "aps-memory-build-source-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        let project = fixture.0.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join("Owner.java");
        std::fs::write(
            &file,
            "package com.example;\nclass Owner {\n    Object held;\n    void put(Object value) { this.held = value; }\n    void reset() { held = null; }\n}\n",
        )
        .unwrap();
        let paths = SourcePaths::from_metadata_path(Some(&fixture.0.join("aps-metadata.sqlite3")));
        let workspace =
            super::super::service::add_local(&paths, project, "Build fixture".into(), &mut |_| {})
                .unwrap();
        let snapshot =
            super::super::service::snapshot(&paths, workspace.active_snapshot_id.unwrap())
                .unwrap()
                .unwrap();
        let build_mapping = "com.example.Owner -> a:\n    java.lang.Object held -> x\n";
        let mapping_path = fixture.0.join("mapping.txt");
        std::fs::write(&mapping_path, build_mapping).unwrap();
        let mut request = request();
        request.declaring_class = "a".into();
        request.field_name = "x".into();
        request.mapping_digest =
            aps_memory::class_mapping_digest(&aps_memory::parse_mapping(build_mapping).unwrap())
                .unwrap()
                .map(|hex| SourceDigest::from_hex(&hex).unwrap());
        let mut receipt = BuildReceipt::parse(
            receipt(Some(aps_source::digest_bytes(build_mapping.as_bytes()))).as_bytes(),
        )
        .unwrap();
        receipt.source_snapshot = snapshot.id;
        receipt.source_manifest = snapshot.manifest_hash;
        let resolver = Resolver(paths);
        let location = resolver
            .resolve(&receipt, &request, Some(&mapping_path))
            .unwrap();
        assert_eq!(location.declaration.relative_path, "Owner.java");
        assert_eq!(location.declaration.range.unwrap().start_line, 3);
        assert_eq!(
            location
                .candidates
                .iter()
                .map(|site| (
                    site.kind,
                    site.location.range.unwrap().start_line,
                    site.location.content_hash
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    FieldCandidateKind::Write,
                    4,
                    location.declaration.content_hash
                ),
                (
                    FieldCandidateKind::Cleanup,
                    5,
                    location.declaration.content_hash
                )
            ]
        );
        // The same class map with altered member bytes cannot navigate.
        std::fs::write(&mapping_path, build_mapping.replace("held ->", "other ->")).unwrap();
        assert!(
            resolver
                .resolve(&receipt, &request, Some(&mapping_path))
                .is_err()
        );
        // An exact old location still uses immutable contents, not the working tree.
        std::fs::write(&mapping_path, build_mapping).unwrap();
        std::fs::write(file, "package com.example;\nclass Owner {}\n").unwrap();
        assert_eq!(
            resolver
                .resolve(&receipt, &request, Some(&mapping_path))
                .unwrap(),
            location
        );
        receipt.source_manifest = digest(10);
        assert!(
            resolver
                .resolve(&receipt, &request, Some(&mapping_path))
                .is_err()
        );
    }
}
