use super::*;
use gpui_kit::component::Selectable;

fn section_header(language: Language, title: TextKey, colors: &StudioColors) -> Div {
    div()
        .h(px(29.))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .px(px(12.))
        .border_b_1()
        .border_color(colors.border)
        .text_size(px(studio::FONT_SUPPORTING))
        .font_weight(FontWeight::BOLD)
        .text_color(colors.secondary_text)
        .child(crate::studio::selectable(language.text(title)))
}

pub(super) fn risk_section_header(
    language: Language,
    title: TextKey,
    colors: &StudioColors,
) -> Div {
    section_header(language, title, colors).text_color(colors.warning)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DetailTone {
    Normal,
    Info,
    Warning,
}

pub(super) struct DetailRow {
    pub(super) label: String,
    pub(super) value: String,
    pub(super) tone: DetailTone,
}

impl DetailRow {
    pub(super) fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tone: DetailTone::Normal,
        }
    }

    pub(super) fn toned(
        label: impl Into<String>,
        value: impl Into<String>,
        tone: DetailTone,
    ) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tone,
        }
    }
}

pub(super) struct DetailSection {
    pub(super) title: TextKey,
    pub(super) rows: Vec<DetailRow>,
}

impl DetailSection {
    pub(super) fn new(title: TextKey, rows: Vec<DetailRow>) -> Self {
        Self { title, rows }
    }
}

pub(super) fn blend_tint(base: Rgba, tint: Rgba, amount: f32) -> Rgba {
    Rgba {
        r: base.r + (tint.r - base.r) * amount,
        g: base.g + (tint.g - base.g) * amount,
        b: base.b + (tint.b - base.b) * amount,
        a: base.a,
    }
}

pub(super) fn detail_row(
    language: Language,
    title: TextKey,
    row: &DetailRow,
    index: usize,
    colors: &StudioColors,
) -> AnyElement {
    let color = match row.tone {
        DetailTone::Normal => colors.text,
        DetailTone::Info => colors.info,
        DetailTone::Warning => colors.warning,
    };
    // Compose DetailRowStripe: even rows use detailRowDeep, odd rows
    // detailRowLight; tone rows layer a 6% tone tint over the stripe.
    let stripe = if index.is_multiple_of(2) {
        colors.detail_row_deep
    } else {
        colors.detail_row_light
    };
    let background = if row.tone == DetailTone::Normal {
        stripe
    } else {
        blend_tint(stripe, color, 0.06)
    };
    let value = row.value.clone();
    let copy_label = language.text(TextKey::InspectorCopyValue).to_owned();
    div()
        .id(ElementId::Name(
            format!("inspector-detail-row-{title:?}-{index}").into(),
        ))
        .w_full()
        .flex()
        .items_start()
        .gap(px(8.))
        .px(px(12.))
        .py(px(4.))
        .bg(background)
        .context_menu(move |menu, _, _| {
            let value = value.clone();
            menu.item(
                PopupMenuItem::new(copy_label.clone()).on_click(move |_, window, cx| {
                    let selected = TextSelection::selected_text(window, cx);
                    let text = if selected.is_empty() {
                        value.clone()
                    } else {
                        selected
                    };
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }),
            )
        })
        .child(
            div()
                .w(px(DETAIL_LABEL_WIDTH))
                .flex_shrink_0()
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(colors.muted_text)
                .child(row.label.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family("monospace")
                .text_size(px(studio::FONT_SUPPORTING))
                .text_color(color)
                .child(crate::studio::selectable(row.value.clone())),
        )
        .into_any_element()
}

pub(super) fn detail_section(
    language: Language,
    colors: &StudioColors,
    section: &DetailSection,
    risk: bool,
) -> Div {
    let header = if risk {
        risk_section_header(language, section.title, colors)
    } else {
        section_header(language, section.title, colors)
    };
    let mut container = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .child(header);
    for (index, row) in section.rows.iter().enumerate() {
        container = container.child(detail_row(language, section.title, row, index, colors));
    }
    container
}

/// Kotlin \`Float.toString()\` equivalent for the protocol's float properties.
pub(super) fn format_f32(value: f32) -> String {
    format!("{value:?}")
}

pub(super) fn format_alpha(value: f64) -> String {
    format_f32(value as f32)
}

pub(super) fn format_bounds(bounds: &LayoutBounds) -> String {
    format!(
        "{}, {}, {}, {}",
        bounds.left, bounds.top, bounds.right, bounds.bottom
    )
}

pub(super) fn format_size(bounds: &LayoutBounds) -> String {
    format!(
        "{} × {}",
        (bounds.right - bounds.left).max(0),
        (bounds.bottom - bounds.top).max(0)
    )
}

pub(super) fn format_insets(insets: Option<EdgeInsets>) -> String {
    insets.map_or_else(
        || "—".to_owned(),
        |insets| {
            format!(
                "{}, {}, {}, {}",
                insets.left, insets.top, insets.right, insets.bottom
            )
        },
    )
}

pub(super) fn format_dimension(value: Option<i32>) -> String {
    match value {
        None => "—".to_owned(),
        Some(-1) => "MATCH_PARENT (-1)".to_owned(),
        Some(-2) => "WRAP_CONTENT (-2)".to_owned(),
        Some(value) => value.to_string(),
    }
}

pub(super) fn format_pair_size(first: Option<i32>, second: Option<i32>) -> String {
    match (first, second) {
        (Some(first), Some(second)) => format!("{first} × {second}"),
        _ => "—".to_owned(),
    }
}

pub(super) fn format_optional<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "—".to_owned(), |value| value.to_string())
}

pub(super) fn unavailable(language: Language) -> String {
    language.text(TextKey::InspectorValueUnavailable).to_owned()
}

#[derive(Default)]
pub(super) struct NodeStats {
    pub(super) child_count: usize,
    pub(super) descendants: usize,
    pub(super) subtree_depth: usize,
    pub(super) hidden_descendants: usize,
}

pub(super) fn node_stats(nodes: &[LayoutNode], index: usize) -> NodeStats {
    let Some(node) = nodes.get(index) else {
        return NodeStats::default();
    };
    let mut stats = NodeStats {
        child_count: nodes
            .iter()
            .filter(|candidate| candidate.parent_index == Some(index))
            .count(),
        subtree_depth: 1,
        ..NodeStats::default()
    };
    let mut cursor = index + 1;
    while let Some(candidate) = nodes.get(cursor) {
        if candidate.depth <= node.depth {
            break;
        }
        stats.descendants += 1;
        if !candidate.visible || candidate.alpha <= 0.0 {
            stats.hidden_descendants += 1;
        }
        stats.subtree_depth = stats.subtree_depth.max(candidate.depth - node.depth + 1);
        cursor += 1;
    }
    stats
}

pub(super) struct OverlapStats {
    pub(super) pairs: usize,
    pub(super) max_ratio: f32,
}

pub(super) fn overlap_ratio(first: &LayoutBounds, second: &LayoutBounds) -> f32 {
    let width = (first.right.min(second.right) - first.left.max(second.left)).max(0) as i64;
    let height = (first.bottom.min(second.bottom) - first.top.max(second.top)).max(0) as i64;
    let first_area =
        (first.right - first.left).max(0) as i64 * (first.bottom - first.top).max(0) as i64;
    let second_area =
        (second.right - second.left).max(0) as i64 * (second.bottom - second.top).max(0) as i64;
    let smaller = first_area.min(second_area);
    if smaller == 0 {
        0.0
    } else {
        (width * height) as f32 / smaller as f32
    }
}

pub(super) fn overlap_stats(nodes: &[LayoutNode], index: usize) -> OverlapStats {
    let children: Vec<&LayoutNode> = nodes
        .iter()
        .filter(|candidate| candidate.parent_index == Some(index))
        .collect();
    let mut stats = OverlapStats {
        pairs: 0,
        max_ratio: 0.0,
    };
    for first in 0..children.len() {
        for second in first + 1..children.len() {
            let ratio = overlap_ratio(&children[first].bounds, &children[second].bounds);
            if ratio >= 0.8 {
                stats.pairs += 1;
                stats.max_ratio = stats.max_ratio.max(ratio);
            }
        }
    }
    stats
}

pub(super) fn identity_section(language: Language, node: &LayoutNode) -> DetailSection {
    DetailSection::new(
        TextKey::InspectorDetailSectionIdentity,
        vec![
            DetailRow::new(
                language.text(TextKey::InspectorDetailClass),
                node.class_name.clone(),
            ),
            DetailRow::new(language.text(TextKey::InspectorDetailId), node.id.clone()),
            DetailRow::new(
                language.text(TextKey::InspectorDetailResource),
                format_optional(node.resource_name.clone()),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailText),
                format_optional(node.text.clone()),
            ),
        ],
    )
}

pub(super) fn layout_section(
    language: Language,
    nodes: &[LayoutNode],
    index: usize,
) -> DetailSection {
    let node = &nodes[index];
    let stats = node_stats(nodes, index);
    let attributes = &node.attributes;
    let visibility = attributes
        .visibility
        .clone()
        .unwrap_or_else(|| node.visible.to_string());
    DetailSection::new(
        TextKey::InspectorDetailSectionLayout,
        vec![
            DetailRow::new(
                language.text(TextKey::InspectorDetailBounds),
                format_bounds(&node.bounds),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailSize),
                format_size(&node.bounds),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailLocalLayoutBounds),
                attributes
                    .layout_bounds
                    .as_ref()
                    .map_or_else(|| "—".to_owned(), format_bounds),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailLocalLayoutSize),
                attributes
                    .layout_bounds
                    .as_ref()
                    .map_or_else(|| "—".to_owned(), format_size),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailVisibility),
                visibility,
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailTreeDepth),
                (node.depth + 1).to_string(),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailDirectChildren),
                stats.child_count.to_string(),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailDescendants),
                stats.descendants.to_string(),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailSubtreeDepth),
                stats.subtree_depth.to_string(),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailLayoutWidth),
                format_dimension(attributes.layout_width),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailLayoutHeight),
                format_dimension(attributes.layout_height),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailLayoutParamsClass),
                format_optional(attributes.layout_params_class.clone()),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailMeasuredSize),
                format_pair_size(attributes.measured_width, attributes.measured_height),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailMinimumSize),
                format_pair_size(attributes.min_width, attributes.min_height),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailPadding),
                format_insets(attributes.padding),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailMargin),
                format_insets(attributes.margin),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailScroll),
                match (attributes.scroll_x, attributes.scroll_y) {
                    (Some(x), Some(y)) => format!("{x}, {y}"),
                    _ => "—".to_owned(),
                },
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailLayoutRequested),
                format_optional(attributes.layout_requested),
            ),
        ],
    )
}

pub(super) fn drawing_section(language: Language, node: &LayoutNode) -> DetailSection {
    let attributes = &node.attributes;
    let translation = attributes.translation_x.map(|x| {
        format!(
            "{}, {}, {}",
            format_f32(x),
            format_f32(attributes.translation_y.unwrap_or(0.0)),
            format_f32(attributes.translation_z.unwrap_or(0.0))
        )
    });
    let rotation = attributes.rotation.map(|z| {
        format!(
            "{}, {}, {}",
            format_f32(attributes.rotation_x.unwrap_or(0.0)),
            format_f32(attributes.rotation_y.unwrap_or(0.0)),
            format_f32(z)
        )
    });
    let scale = attributes.scale_x.map(|x| {
        format!(
            "{}, {}",
            format_f32(x),
            format_f32(attributes.scale_y.unwrap_or(1.0))
        )
    });
    let pivot = attributes.pivot_x.map(|x| {
        format!(
            "{}, {}",
            format_f32(x),
            format_f32(attributes.pivot_y.unwrap_or(0.0))
        )
    });
    DetailSection::new(
        TextKey::InspectorDetailSectionDrawing,
        vec![
            DetailRow::new(
                language.text(TextKey::InspectorDetailAlpha),
                format_alpha(node.alpha),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailZ),
                format_optional(attributes.z.map(format_f32)),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailElevation),
                format_optional(attributes.elevation.map(format_f32)),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailTranslation),
                format_optional(translation),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailRotation),
                format_optional(rotation),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailScale),
                format_optional(scale),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailPivot),
                format_optional(pivot),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailBackground),
                format_optional(attributes.background.clone()),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailBackgroundColor),
                format_optional(attributes.background_color.clone()),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailForeground),
                format_optional(attributes.foreground.clone()),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailClipBounds),
                attributes
                    .clip_bounds
                    .as_ref()
                    .map_or_else(|| "—".to_owned(), format_bounds),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailClipChildren),
                format_optional(attributes.clip_children),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailClipToPadding),
                format_optional(attributes.clip_to_padding),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailOpaque),
                format_optional(attributes.opaque),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailWillNotDraw),
                format_optional(attributes.will_not_draw),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailHardwareAccelerated),
                format_optional(attributes.hardware_accelerated),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailLayerType),
                format_optional(attributes.layer_type.clone()),
            ),
        ],
    )
}

pub(super) fn interaction_section(language: Language, node: &LayoutNode) -> DetailSection {
    let attributes = &node.attributes;
    DetailSection::new(
        TextKey::InspectorDetailSectionInteraction,
        vec![
            DetailRow::new(
                language.text(TextKey::InspectorDetailContentDescription),
                format_optional(attributes.content_description.clone()),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailSemanticsRole),
                format_optional(node.semantics_role.clone()),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailEnabled),
                format_optional(attributes.enabled),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailClickable),
                format_optional(attributes.clickable),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailLongClickable),
                format_optional(attributes.long_clickable),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailFocusable),
                format_optional(attributes.focusable),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailFocused),
                format_optional(attributes.focused),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailSelected),
                format_optional(attributes.selected),
            ),
        ],
    )
}

pub(super) fn risk_section(
    language: Language,
    nodes: &[LayoutNode],
    index: usize,
) -> DetailSection {
    let node = &nodes[index];
    let stats = node_stats(nodes, index);
    let overlap = overlap_stats(nodes, index);
    let overdraw = if overlap.pairs == 0 {
        language
            .text(TextKey::InspectorNoHighOverlapPairs)
            .to_owned()
    } else {
        language.format(
            TextKey::InspectorOverlapPairs,
            &[
                ("pairs", &overlap.pairs),
                ("ratio", &((overlap.max_ratio * 100.0).round() as i32)),
            ],
        )
    };
    let complexity = language.format(
        TextKey::InspectorSubtreeComplexity,
        &[
            ("descendants", &stats.descendants),
            ("depth", &stats.subtree_depth),
        ],
    );
    let blending = if node.alpha < 1.0 {
        language.format(
            TextKey::InspectorBlendingAlpha,
            &[("alpha", &format_alpha(node.alpha))],
        )
    } else {
        language.text(TextKey::InspectorAlphaOne).to_owned()
    };
    let layer_cost = node
        .attributes
        .layer_type
        .clone()
        .unwrap_or_else(|| unavailable(language));
    DetailSection::new(
        TextKey::InspectorDetailSectionRenderRisks,
        vec![
            DetailRow::toned(
                language.text(TextKey::InspectorDetailOverdrawEstimate),
                overdraw,
                if overlap.pairs > 0 {
                    DetailTone::Warning
                } else {
                    DetailTone::Normal
                },
            ),
            DetailRow::toned(
                language.text(TextKey::InspectorDetailSubtreeComplexity),
                complexity,
                if stats.subtree_depth > 10 || stats.descendants > 50 {
                    DetailTone::Warning
                } else {
                    DetailTone::Normal
                },
            ),
            DetailRow::toned(
                language.text(TextKey::InspectorDetailHiddenDescendants),
                stats.hidden_descendants.to_string(),
                if stats.hidden_descendants > 0 {
                    DetailTone::Info
                } else {
                    DetailTone::Normal
                },
            ),
            DetailRow::toned(
                language.text(TextKey::InspectorDetailBlending),
                blending,
                if node.alpha < 1.0 {
                    DetailTone::Warning
                } else {
                    DetailTone::Normal
                },
            ),
            DetailRow::toned(
                language.text(TextKey::InspectorDetailLayerCost),
                layer_cost,
                if node.attributes.layer_type.as_deref() == Some("SOFTWARE") {
                    DetailTone::Warning
                } else {
                    DetailTone::Normal
                },
            ),
        ],
    )
}

pub(super) fn raw_properties_section(node: &LayoutNode) -> Option<DetailSection> {
    let mut properties = node.attributes.raw_properties.clone();
    properties.extend(node.attributes.semantic_properties.clone());
    if properties.is_empty() {
        return None;
    }
    Some(DetailSection {
        title: TextKey::InspectorDetailSectionRawProperties,
        rows: properties
            .into_iter()
            .map(|(label, value)| DetailRow::new(label, value))
            .collect(),
    })
}

pub(super) const COMPOSE_NODE_ID_PREFIX: &str = "compose-inspection:";
pub(super) const MAX_COMPOSE_VALUE_ROWS: usize = 512;
pub(super) const MAX_COMPOSE_LABEL_BYTES: usize = 512;

pub(super) fn compose_node_id(id: &str) -> Option<i64> {
    id.strip_prefix(COMPOSE_NODE_ID_PREFIX)
        .unwrap_or(id)
        .parse()
        .ok()
}

pub(super) fn clipped_compose_label(text: &str) -> String {
    if text.len() <= MAX_COMPOSE_LABEL_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_COMPOSE_LABEL_BYTES - 1;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

pub(super) fn compose_value_rows(
    values: &[ComposeValueEvidence],
    rows: &mut Vec<DetailRow>,
    prefix: Option<&str>,
    depth: usize,
    remaining: &mut usize,
) {
    if depth > 8 || *remaining == 0 {
        return;
    }
    for (index, value) in values.iter().enumerate() {
        if *remaining == 0 {
            return;
        }
        let segment = if value.name.is_empty() {
            index.to_string()
        } else {
            value.name.clone()
        };
        let full_label = match prefix {
            None => segment,
            Some(prefix) => format!("{prefix}.{segment}"),
        };
        let label = clipped_compose_label(&full_label);
        let mut text = value.type_name.clone();
        if let Some(value_text) = &value.value {
            text.push_str(" · ");
            text.push_str(value_text);
        }
        if value.truncated {
            text.push_str(" · <truncated>");
        }
        rows.push(DetailRow::toned(
            label,
            text,
            if value.truncated {
                DetailTone::Info
            } else {
                DetailTone::Normal
            },
        ));
        *remaining -= 1;
        if !value.elements.is_empty() {
            compose_value_rows(
                &value.elements,
                rows,
                Some(&full_label),
                depth + 1,
                remaining,
            );
        }
    }
}

pub(super) fn push_compose_values_section(
    sections: &mut Vec<DetailSection>,
    title: TextKey,
    values: &[ComposeValueEvidence],
) {
    if values.is_empty() {
        return;
    }
    let mut rows = Vec::new();
    let mut remaining = MAX_COMPOSE_VALUE_ROWS;
    compose_value_rows(values, &mut rows, None, 0, &mut remaining);
    if !rows.is_empty() {
        sections.push(DetailSection::new(title, rows));
    }
}

pub(super) fn compose_summary_section(
    language: Language,
    evidence: Option<&ComposeEvidence>,
    node: &LayoutNode,
) -> Option<DetailSection> {
    let evidence = evidence?;
    let node_id = compose_node_id(&node.id)?;
    let metadata = evidence.nodes.get(&node_id)?;
    let detail = evidence.details.get(&node_id);
    let mut rows = Vec::new();
    if let Some(source) = &metadata.source {
        rows.push(DetailRow::new(
            language.text(TextKey::InspectorDetailComposeSummarySource),
            format!("{}:{}", source.file_name, source.line_number),
        ));
    }
    rows.push(DetailRow::new(
        language.text(TextKey::InspectorDetailComposeSummaryParameters),
        detail
            .map_or(0, |detail| detail.parameters.len())
            .to_string(),
    ));
    rows.push(DetailRow::new(
        language.text(TextKey::InspectorDetailComposeSummaryModifiers),
        detail
            .map_or(0, |detail| detail.modifiers.len())
            .to_string(),
    ));
    rows.push(DetailRow::new(
        language.text(TextKey::InspectorDetailComposeSummarySemantics),
        format!(
            "{} / {}",
            detail.map_or(0, |detail| detail.merged_semantics.len()),
            detail.map_or(0, |detail| detail.unmerged_semantics.len())
        ),
    ));
    Some(DetailSection::new(
        TextKey::InspectorDetailSectionComposeSummary,
        rows,
    ))
}

pub(super) fn compose_sections(
    language: Language,
    evidence: &ComposeEvidence,
    node: &LayoutNode,
) -> Vec<DetailSection> {
    let mut sections = vec![DetailSection::new(
        TextKey::InspectorDetailSectionComposeInspection,
        vec![
            DetailRow::new(
                language.text(TextKey::InspectorDetailComposeMode),
                evidence.mode.clone(),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailComposeGeneration),
                evidence.generation.to_string(),
            ),
            DetailRow::new(
                language.text(TextKey::InspectorDetailComposeCompleteness),
                evidence.declared_completeness.clone(),
            ),
        ],
    )];
    let Some(node_id) = compose_node_id(&node.id) else {
        return sections;
    };
    let Some(metadata) = evidence.nodes.get(&node_id) else {
        return sections;
    };
    if let Some(source) = &metadata.source {
        sections.push(DetailSection::new(
            TextKey::InspectorDetailSectionComposeSource,
            vec![
                DetailRow::new(
                    language.text(TextKey::InspectorDetailComposeFile),
                    source.file_name.clone(),
                ),
                DetailRow::new(
                    language.text(TextKey::InspectorDetailComposeLine),
                    source.line_number.to_string(),
                ),
                DetailRow::new(
                    language.text(TextKey::InspectorDetailComposeOffset),
                    source.offset.to_string(),
                ),
                DetailRow::new(
                    language.text(TextKey::InspectorDetailComposePackageHash),
                    source.package_hash.to_string(),
                ),
            ],
        ));
    }
    if metadata.recompose_count.is_some() || metadata.skip_count.is_some() {
        sections.push(DetailSection::new(
            TextKey::InspectorDetailSectionRecomposition,
            vec![
                DetailRow::new(
                    language.text(TextKey::InspectorDetailRecomposeCount),
                    format_optional(metadata.recompose_count),
                ),
                DetailRow::new(
                    language.text(TextKey::InspectorDetailSkipCount),
                    format_optional(metadata.skip_count),
                ),
            ],
        ));
    }
    if let Some(reads) = evidence.state_reads.get(&metadata.anchor_hash) {
        let mut rows = Vec::new();
        for read in reads.iter().take(MAX_COMPOSE_VALUE_ROWS) {
            let mut value = match (&read.value_name, &read.value_text) {
                (Some(name), Some(text)) => format!("{name} = {text}"),
                (Some(name), None) => name.clone(),
                (None, Some(text)) => text.clone(),
                (None, None) => unavailable(language),
            };
            if read.invalidated {
                value.push_str(" · invalidated");
            }
            if let Some(frame) = &read.top_frame {
                value.push_str(" · ");
                value.push_str(frame);
            }
            rows.push(DetailRow::new(
                language.format(
                    TextKey::InspectorRecompositionLabel,
                    &[("number", &read.recomposition_number)],
                ),
                value,
            ));
        }
        if !rows.is_empty() {
            sections.push(DetailSection::new(
                TextKey::InspectorDetailSectionStateReads,
                rows,
            ));
        }
    }
    if let Some(detail) = evidence.details.get(&node_id) {
        push_compose_values_section(
            &mut sections,
            TextKey::InspectorDetailSectionComposeParameters,
            &detail.parameters,
        );
        push_compose_values_section(
            &mut sections,
            TextKey::InspectorDetailSectionComposeModifiers,
            &detail.modifiers,
        );
        push_compose_values_section(
            &mut sections,
            TextKey::InspectorDetailSectionMergedSemantics,
            &detail.merged_semantics,
        );
        push_compose_values_section(
            &mut sections,
            TextKey::InspectorDetailSectionUnmergedSemantics,
            &detail.unmerged_semantics,
        );
    }
    let mut coverage_rows = Vec::new();
    for coverage in evidence
        .coverage
        .iter()
        .filter(|coverage| coverage.node_id == node_id)
        .take(MAX_COMPOSE_VALUE_ROWS)
    {
        let mut text = format!(
            "{} · depth {} · {}",
            coverage.state, coverage.recursion_depth, coverage.loaded_elements
        );
        if let Some(total) = coverage.total_elements {
            text.push('/');
            text.push_str(&total.to_string());
        }
        coverage_rows.push(DetailRow::new(coverage.field.clone(), text));
    }
    if !coverage_rows.is_empty() {
        sections.push(DetailSection::new(
            TextKey::InspectorDetailSectionDetailCoverage,
            coverage_rows,
        ));
    }
    sections
}

pub(super) fn details_pane(
    language: Language,
    colors: &StudioColors,
    archive: Option<&Arc<InspectorArchive>>,
    window_index: usize,
    width: f32,
    selected_index: Option<usize>,
    tab: DetailsTab,
    selected_id: &Option<String>,
    compose_agent: bool,
    compiler_report: Option<&aps_layout_inspector::CompilerReport>,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    let nodes = archive
        .and_then(|archive| archive.windows.get(window_index))
        .map(|window| window.nodes.as_slice());
    let compose_evidence = archive.and_then(|archive| archive.compose.as_ref());
    let compose_enabled = compose_agent
        && compose_evidence.is_some()
        && selected_index
            .and_then(|index| nodes.and_then(|nodes| nodes.get(index)))
            .is_some_and(|node| node.kind == NodeKind::Compose);
    let compiler_enabled = compiler_report.is_some()
        && selected_index
            .and_then(|index| nodes.and_then(|nodes| nodes.get(index)))
            .is_some_and(|node| node.kind == NodeKind::Compose);
    let visible_tabs: Vec<DetailsTab> = DetailsTab::ALL
        .into_iter()
        .filter(|candidate| {
            *candidate != DetailsTab::Compose || compose_enabled || compiler_enabled
        })
        .collect();
    let active_tab = if visible_tabs.contains(&tab) {
        tab
    } else {
        DetailsTab::Overview
    };
    let trailing = div()
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(colors.muted_text)
        .whitespace_nowrap()
        .child(selected_id.clone().unwrap_or_else(|| "-".to_owned()));
    let header = panel_header(
        language,
        TextKey::InspectorPropertiesTitle,
        TextKey::InspectorPropertiesLabel,
        trailing,
        colors,
    );

    // Compose uses the same COMPACT_OUTLINED segmented selector as the toolbar
    // scan control, stretched to equal-width items across the properties pane.
    let mut tab_track = segmented_track("inspector-details-tabs", colors).w_full();
    for (tab_index, candidate) in visible_tabs.into_iter().enumerate() {
        if tab_index > 0 {
            tab_track = tab_track.child(segmented_divider(colors));
        }
        tab_track = tab_track.child(
            segmented_item(
                ("inspector-details-tab", tab_index),
                candidate.label(language),
                candidate == active_tab,
                true,
                colors,
            )
            .flex_1()
            .min_w_0()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.details_tab = candidate;
                cx.notify();
            })),
        );
    }
    let tabs = div()
        .h(px(30.))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .border_b_1()
        .border_color(colors.border)
        .child(tab_track);

    let mut content = div()
        .id("inspector-properties-rows")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .flex()
        .flex_col();
    match (nodes, selected_index) {
        (Some(nodes), Some(index)) if index < nodes.len() => {
            let node = &nodes[index];
            match active_tab {
                DetailsTab::Overview => {
                    content = content.child(detail_section(
                        language,
                        colors,
                        &identity_section(language, node),
                        false,
                    ));
                    if compose_enabled
                        && let Some(section) =
                            compose_summary_section(language, compose_evidence, node)
                    {
                        content = content.child(detail_section(language, colors, &section, false));
                    }
                    if let Some(section) = compiler_reports::compiler_section(
                        language,
                        compiler_report,
                        compose_evidence,
                        node,
                    ) {
                        content = content.child(detail_section(language, colors, &section, false));
                    }
                }
                DetailsTab::Layout => {
                    content = content.child(detail_section(
                        language,
                        colors,
                        &layout_section(language, nodes, index),
                        false,
                    ));
                }
                DetailsTab::Drawing => {
                    content = content.child(detail_section(
                        language,
                        colors,
                        &drawing_section(language, node),
                        false,
                    ));
                }
                DetailsTab::Accessibility => {
                    content = content.child(detail_section(
                        language,
                        colors,
                        &interaction_section(language, node),
                        false,
                    ));
                }
                DetailsTab::Compose => {
                    if let Some(evidence) = compose_evidence.filter(|_| compose_enabled) {
                        for section in compose_sections(language, evidence, node) {
                            content =
                                content.child(detail_section(language, colors, &section, false));
                        }
                    }
                    if let Some(section) = compiler_reports::compiler_section(
                        language,
                        compiler_report,
                        compose_evidence,
                        node,
                    ) {
                        content = content.child(detail_section(language, colors, &section, false));
                    }
                }
                DetailsTab::Evidence => {
                    content = content.child(detail_section(
                        language,
                        colors,
                        &risk_section(language, nodes, index),
                        true,
                    ));
                    if let Some(section) = raw_properties_section(node) {
                        content = content.child(detail_section(language, colors, &section, false));
                    }
                }
            }
        }
        _ => {
            content = content.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(12.))
                    .text_size(px(studio::FONT_SUPPORTING))
                    .text_color(colors.muted_text)
                    .child(crate::studio::selectable(
                        language.text(TextKey::InspectorNoNodeSelected),
                    )),
            );
        }
    }

    div()
        .id("inspector-properties-pane")
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .min_h_0()
        .overflow_hidden()
        .bg(colors.panel)
        .child(header)
        .child(tabs)
        .child(content)
        .into_any_element()
}

pub(super) fn findings_chip(
    id: impl Into<ElementId>,
    label: String,
    tone: Rgba,
    selected: bool,
    colors: &StudioColors,
) -> Button {
    let _ = colors;
    Button::new(id)
        .ghost()
        .h(px(18.))
        .px(px(8.))
        .rounded_full()
        .bg(tone.alpha(if selected { 0.28 } else { 0.10 }))
        .border_1()
        .border_color(tone.alpha(if selected { 0.9 } else { 0.35 }))
        .text_color(tone)
        .selected(selected)
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING - 1.0))
                .whitespace_nowrap()
                .child(crate::studio::selectable(label)),
        )
}

pub(super) fn findings_table_header(language: Language, colors: &StudioColors) -> Div {
    div()
        .h(px(28.))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(16.))
        .border_b_1()
        .border_color(colors.border)
        .text_size(px(studio::FONT_SUPPORTING))
        .text_color(colors.secondary_text)
        .child(
            div()
                .w(px(76.))
                .flex_shrink_0()
                .child(crate::studio::selectable(
                    language.text(TextKey::InspectorFindingsSeverity),
                )),
        )
        .child(
            div()
                .w(px(findings::PROBLEM_COLUMN_WIDTH))
                .flex_shrink_0()
                .child(crate::studio::selectable(
                    language.text(TextKey::InspectorFindingsProblem),
                )),
        )
        .child(div().flex_1().min_w_0().child(crate::studio::selectable(
            language.text(TextKey::InspectorFindingsDescription),
        )))
        .child(
            div()
                .w(px(96.))
                .flex_shrink_0()
                .child(crate::studio::selectable(
                    language.text(TextKey::InspectorFindingsNode),
                )),
        )
}

pub(super) fn findings_pane(
    language: Language,
    colors: &StudioColors,
    tone: FindingsTone,
    height: f32,
    archive: &Option<Arc<InspectorArchive>>,
    window_index: usize,
    _window: Option<&LayoutWindow>,
    report: &Arc<LayoutAnalysis>,
    hide_invisible: bool,
    selected_finding: Option<usize>,
    findings_ui: &mut findings::UiState,
    cx: &mut Context<InspectorWorkspace>,
) -> AnyElement {
    let snapshot = findings_ui.prepare(
        archive.as_ref(),
        window_index,
        report,
        language,
        hide_invisible,
        tone,
    );
    let mut header = div()
        .h(px(PANEL_HEADER_HEIGHT))
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(16.))
        .border_b_1()
        .border_color(colors.border)
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING))
                .font_weight(FontWeight::BOLD)
                .text_color(colors.secondary_text)
                .child(crate::studio::selectable(
                    language.text(TextKey::InspectorFindings),
                )),
        )
        .child(
            div()
                .text_size(px(studio::FONT_SUPPORTING - 1.0))
                .text_color(colors.muted_text)
                .child(crate::studio::selectable(
                    language.text(TextKey::InspectorFindingsLabel),
                )),
        );
    for (tone_index, candidate) in FindingsTone::ALL.into_iter().enumerate() {
        let selected = candidate == tone;
        header = header.child(
            findings_chip(
                ("inspector-findings-chip", tone_index),
                candidate.label(language, snapshot.count(candidate)),
                candidate.color(colors),
                selected,
                colors,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.findings_tone = candidate;
                cx.notify();
            })),
        );
    }
    header = header.child(div().flex_1()).child(
        div()
            .text_size(px(studio::FONT_SUPPORTING))
            .text_color(colors.muted_text)
            .whitespace_nowrap()
            .child(crate::studio::selectable(
                language.text(TextKey::InspectorTimelineLive),
            )),
    );

    div()
        .id("inspector-findings-pane")
        .h(px(height))
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(colors.panel)
        .child(header)
        .child(findings_table_header(language, colors))
        .child(findings::body(
            language,
            colors,
            snapshot,
            findings_ui.scroll.clone(),
            tone,
            selected_finding,
            cx,
        ))
        .into_any_element()
}
