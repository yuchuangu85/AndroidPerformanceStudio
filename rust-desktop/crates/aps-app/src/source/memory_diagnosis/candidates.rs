//! Restrict candidate discovery to syntax of the proven declaring owner.
//! This is deliberately not a compiler's resolver or a runtime event log.
use super::{FieldCandidateKind, MAX_AST_NODES};
use aps_source::SourceLanguage;
use std::collections::BTreeSet;
use tree_sitter::Node;

const MAX_LINES_PER_KIND: usize = 12;

pub(super) fn scan(
    body: Node<'_>,
    bytes: &[u8],
    language: SourceLanguage,
    field: &str,
) -> (Vec<(FieldCandidateKind, usize)>, bool) {
    let text = |node: Node<'_>| node.utf8_text(bytes).unwrap_or_default();
    let mut writes = BTreeSet::new();
    let mut cleanups = BTreeSet::new();
    let mut budget = MAX_AST_NODES;
    let mut truncated = false;
    let mut members = vec![body];
    while let Some(container) = members.pop() {
        for item in container.named_children(&mut container.walk()) {
            let member = if item.kind() == "class_member_declaration" {
                item.named_child(0).unwrap_or(item)
            } else {
                item
            };
            if member.kind() == "enum_body_declarations" {
                members.push(member);
                continue;
            }
            let initializer = matches!(
                member.kind(),
                "field_declaration" | "constant_declaration" | "property_declaration"
            );
            if !initializer
                && !matches!(
                    member.kind(),
                    "method_declaration"
                        | "constructor_declaration"
                        | "block"
                        | "static_initializer"
                        | "function_declaration"
                        | "secondary_constructor"
                        | "anonymous_initializer"
                )
            {
                continue;
            }
            // A Kotlin extension receiver changes what unqualified identifiers
            // and `this` mean. No type inference is attempted.
            if language == SourceLanguage::Kotlin
                && let Some(name) = member.child_by_field_name("name").or_else(|| {
                    member
                        .named_children(&mut member.walk())
                        .find(|child| child.kind() == "variable_declaration")
                })
                && member
                    .children(&mut member.walk())
                    .any(|child| child.kind() == "." && child.end_byte() <= name.start_byte())
            {
                continue;
            }
            let Some(nodes) = bounded_nodes(member, &mut budget) else {
                truncated = true;
                break;
            };
            // Kotlin primary-constructor arguments are in scope for init
            // blocks and may shadow a property declared in the class body.
            let allow_bare = !initializer
                && member.kind() != "anonymous_initializer"
                && !nodes.iter().any(|node| binds_name(*node, bytes, field));
            let same_field = |node: Node<'_>| {
                if node.kind() == "identifier" {
                    return allow_bare && text(node) == field;
                }
                let (receiver, name) = match node.kind() {
                    "field_access" => (
                        node.child_by_field_name("object"),
                        node.child_by_field_name("field"),
                    ),
                    "navigation_expression" => (node.named_child(0), node.named_child(1)),
                    _ => return false,
                };
                receiver.is_some_and(|node| text(node) == "this")
                    && name.is_some_and(|node| node.kind() == "identifier" && text(node) == field)
            };
            let mut record = |node: Node<'_>, kind| {
                let set = match kind {
                    FieldCandidateKind::Write => &mut writes,
                    FieldCandidateKind::Cleanup => &mut cleanups,
                };
                let line = node.start_position().row + 1;
                set.insert(line);
                if set.len() > MAX_LINES_PER_KIND {
                    truncated = true;
                    set.pop_last();
                }
            };
            if initializer {
                // Initialization is a candidate write even when the expression
                // is null. It is not evidence of a later cleanup.
                for decl in member.named_children(&mut member.walk()) {
                    let java = decl.kind() == "variable_declarator"
                        && decl
                            .child_by_field_name("name")
                            .is_some_and(|name| text(name) == field)
                        && decl.child_by_field_name("value").is_some();
                    let kotlin = decl.kind() == "variable_declaration"
                        && decl.named_child(0).is_some_and(|name| text(name) == field)
                        && member
                            .children(&mut member.walk())
                            .any(|child| child.kind() == "=");
                    if java || kotlin {
                        record(decl, FieldCandidateKind::Write);
                    }
                }
            }
            for node in nodes {
                match node.kind() {
                    "assignment_expression" | "assignment" => {
                        if let Some(left) = node
                            .child_by_field_name("left")
                            .filter(|node| same_field(*node))
                        {
                            let resets = node
                                .child_by_field_name("operator")
                                .is_some_and(|operator| operator.kind() == "=")
                                && node
                                    .child_by_field_name("right")
                                    .is_some_and(|right| text(right) == "null");
                            record(
                                left,
                                if resets {
                                    FieldCandidateKind::Cleanup
                                } else {
                                    FieldCandidateKind::Write
                                },
                            );
                        }
                    }
                    "update_expression" | "unary_expression" => {
                        let target = if node.kind() == "update_expression" {
                            node.named_child(0)
                        } else if node
                            .child_by_field_name("operator")
                            .is_some_and(|op| matches!(op.kind(), "++" | "--"))
                        {
                            node.child_by_field_name("argument")
                        } else {
                            None
                        };
                        if let Some(target) = target.filter(|node| same_field(*node)) {
                            record(target, FieldCandidateKind::Write);
                        }
                    }
                    "method_invocation" | "call_expression" => {
                        let (receiver, name) = if node.kind() == "method_invocation" {
                            (
                                node.child_by_field_name("object"),
                                node.child_by_field_name("name"),
                            )
                        } else if let Some(callee) = node
                            .named_child(0)
                            .filter(|callee| callee.kind() == "navigation_expression")
                        {
                            (callee.named_child(0), callee.named_child(1))
                        } else {
                            (None, None)
                        };
                        if receiver.is_some_and(same_field)
                            && name.is_some_and(|name| cleanup_method(text(name)))
                        {
                            record(node, FieldCandidateKind::Cleanup);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    (
        writes
            .into_iter()
            .map(|line| (FieldCandidateKind::Write, line))
            .chain(
                cleanups
                    .into_iter()
                    .map(|line| (FieldCandidateKind::Cleanup, line)),
            )
            .collect(),
        truncated,
    )
}

fn bounded_nodes<'tree>(root: Node<'tree>, budget: &mut usize) -> Option<Vec<Node<'tree>>> {
    let mut nodes = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        *budget = budget.checked_sub(1)?;
        // Nested types may rebind fields; a Kotlin lambda may also rebind this.
        if node != root
            && matches!(
                node.kind(),
                "class_declaration"
                    | "class_body"
                    | "interface_declaration"
                    | "annotation_type_declaration"
                    | "enum_declaration"
                    | "record_declaration"
                    | "object_declaration"
                    | "object_literal"
                    | "lambda_expression"
                    | "lambda_literal"
                    | "function_declaration"
            )
        {
            continue;
        }
        nodes.push(node);
        if node.named_child_count() > budget.saturating_sub(pending.len()) {
            *budget = 0;
            return None;
        }
        pending.extend(node.named_children(&mut node.walk()));
    }
    Some(nodes)
}

fn binds_name(node: Node<'_>, bytes: &[u8], field: &str) -> bool {
    let is_field = |name: Node<'_>| name.utf8_text(bytes).ok() == Some(field);
    match node.kind() {
        "variable_declarator"
        | "formal_parameter"
        | "catch_formal_parameter"
        | "enhanced_for_statement"
        | "resource" => node.child_by_field_name("name").is_some_and(is_field),
        "variable_declaration" | "parameter" | "catch_block" => node
            .named_children(&mut node.walk())
            .find(|child| child.kind() == "identifier")
            .is_some_and(is_field),
        "instanceof_expression"
        | "type_pattern"
        | "record_pattern_component"
        | "spread_parameter" => node
            .named_children(&mut node.walk())
            .any(|name| name.kind() == "identifier" && is_field(name)),
        _ => false,
    }
}

fn cleanup_method(name: &str) -> bool {
    matches!(
        name,
        "clear"
            | "close"
            | "dispose"
            | "evict"
            | "evictAll"
            | "recycle"
            | "release"
            | "remove"
            | "removeAll"
            | "reset"
            | "trimToSize"
    )
}
