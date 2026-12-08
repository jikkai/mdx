use markdown::unist::{Point, Position};
use mdxjs::hast::{Element, Node, PropertyValue, Text};

use crate::config::NativeAlertsConfig;
use crate::escape::{align_text, is_escaped, is_protected_hast_container, slice_hast_text};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FoldState {
    Collapsed,
    Expanded,
    None,
}

struct ParsedAlertHeader {
    fold: FoldState,
    title: Vec<Node>,
    type_id: String,
}

pub fn apply(tree: &mut Node, source: &str, config: &NativeAlertsConfig) {
    if !config.enabled || config.types.is_empty() {
        return;
    }
    apply_inner(tree, source, config);
}

fn apply_inner(node: &mut Node, source: &str, config: &NativeAlertsConfig) {
    if is_protected_hast_container(node) {
        return;
    }

    if let Some(children) = node.children_mut() {
        for child in children {
            apply_inner(child, source, config);
        }
    }

    let Node::Element(blockquote) = node else {
        return;
    };
    if blockquote.tag_name != "blockquote" {
        return;
    }

    let Some(first_paragraph_index) = blockquote
        .children
        .iter()
        .position(|child| !is_whitespace_text(child))
    else {
        return;
    };
    let Some(Node::Element(first_paragraph)) = blockquote.children.get(first_paragraph_index)
    else {
        return;
    };
    if first_paragraph.tag_name != "p" {
        return;
    }

    let Some((header, remaining_paragraph)) =
        parse_alert_paragraph(first_paragraph, source, config)
    else {
        return;
    };

    let mut body_children = Vec::with_capacity(blockquote.children.len());
    if let Some(paragraph) = remaining_paragraph {
        body_children.push(Node::Element(paragraph));
    }
    for child in blockquote.children.drain(first_paragraph_index + 1..) {
        body_children.push(child);
    }
    while body_children.first().is_some_and(is_whitespace_text) {
        body_children.remove(0);
    }
    while body_children.last().is_some_and(is_whitespace_text) {
        body_children.pop();
    }

    let title_children = if header.title.is_empty() {
        vec![Node::Text(Text {
            value: default_title(&header.type_id),
            position: None,
        })]
    } else {
        header.title
    };

    let (container_tag, title_tag, extra_open) = match header.fold {
        FoldState::None => ("div", "p", false),
        FoldState::Collapsed => ("details", "summary", false),
        FoldState::Expanded => ("details", "summary", true),
    };

    let mut properties = vec![
        (
            "className".into(),
            PropertyValue::SpaceSeparated(vec![
                "amamo-alert".into(),
                format!("amamo-alert-{}", header.type_id),
            ]),
        ),
        (
            "dataAlert".into(),
            PropertyValue::String(header.type_id.clone()),
        ),
    ];
    if extra_open {
        properties.push(("open".into(), PropertyValue::Boolean(true)));
    }

    let title_element = Node::Element(Element {
        tag_name: title_tag.into(),
        properties: vec![
            (
                "className".into(),
                PropertyValue::SpaceSeparated(vec!["amamo-alert-title".into()]),
            ),
            (
                "dataAlertTitle".into(),
                PropertyValue::String(String::new()),
            ),
        ],
        children: title_children,
        position: None,
    });

    let mut final_children = Vec::with_capacity(1 + body_children.len());
    final_children.push(title_element);
    final_children.extend(body_children);

    *node = Node::Element(Element {
        tag_name: container_tag.into(),
        properties,
        children: final_children,
        position: None,
    });
}

fn parse_alert_paragraph(
    paragraph: &Element,
    source: &str,
    config: &NativeAlertsConfig,
) -> Option<(ParsedAlertHeader, Option<Element>)> {
    let (mut first_line, rest_lines) = split_first_line(&paragraph.children, source);
    let Some(Node::Text(first_text)) = first_line.first() else {
        return None;
    };

    let alignment = align_text(&first_text.value, first_text.position.as_ref(), source);
    let (type_id, fold, marker_end) =
        parse_alert_marker(&first_text.value, alignment.as_ref(), config)?;

    let after_marker = &first_text.value[marker_end..];
    if !after_marker.is_empty() && !after_marker.starts_with([' ', '\t']) {
        return None;
    }

    let trimmed_offset = after_marker.len() - after_marker.trim_start_matches([' ', '\t']).len();
    let title_start = marker_end + trimmed_offset;
    let first_line_has_more_nodes = first_line.len() > 1;

    if title_start < first_text.value.len() {
        let sliced = slice_hast_text(
            first_text,
            title_start,
            first_text.value.len(),
            source,
            alignment.as_ref(),
        );
        first_line[0] = Node::Text(sliced);
    } else if first_line_has_more_nodes {
        first_line.remove(0);
    } else {
        first_line.clear();
    }

    trim_trailing_whitespace_nodes(&mut first_line);

    let remaining_paragraph = if rest_lines.is_empty() {
        None
    } else {
        let rest_position = compute_rest_position(paragraph.position.as_ref(), &rest_lines);
        Some(Element {
            tag_name: "p".into(),
            properties: paragraph.properties.clone(),
            children: rest_lines,
            position: rest_position,
        })
    };

    Some((
        ParsedAlertHeader {
            fold,
            title: first_line,
            type_id,
        },
        remaining_paragraph,
    ))
}

fn parse_alert_marker(
    value: &str,
    alignment: Option<&crate::escape::TextAlignment>,
    config: &NativeAlertsConfig,
) -> Option<(String, FoldState, usize)> {
    if !value.starts_with("[!") {
        return None;
    }
    if is_escaped(alignment, 0) || is_escaped(alignment, 1) {
        return None;
    }
    let close = value[2..].find(']')? + 2;
    if is_escaped(alignment, close) {
        return None;
    }
    let raw_type = &value[2..close];
    if raw_type.is_empty() {
        return None;
    }

    // Strict case-sensitive uppercase matching (GitHub Alerts specification).
    let matched_type = config.types.iter().find(|configured| {
        configured.len() == raw_type.len()
            && configured
                .bytes()
                .zip(raw_type.bytes())
                .all(|(c, r)| c.to_ascii_uppercase() == r)
    })?;

    let mut end = close + 1;
    let mut fold = FoldState::None;
    if config.foldable
        && let Some(&next_byte) = value.as_bytes().get(end)
        && !is_escaped(alignment, end)
    {
        if next_byte == b'-' {
            fold = FoldState::Collapsed;
            end += 1;
        } else if next_byte == b'+' {
            fold = FoldState::Expanded;
            end += 1;
        }
    }

    Some((matched_type.clone(), fold, end))
}

fn split_first_line(children: &[Node], source: &str) -> (Vec<Node>, Vec<Node>) {
    let mut first = Vec::new();
    let mut rest = Vec::new();
    let mut in_rest = false;

    for child in children {
        if in_rest {
            if rest.is_empty()
                && let Node::Text(text) = child
                && let Some(stripped) = strip_leading_newline(text, source)
            {
                if !stripped.value.is_empty() {
                    rest.push(Node::Text(stripped));
                }
                continue;
            }
            rest.push(child.clone());
            continue;
        }

        if matches!(child, Node::Element(element) if element.tag_name == "br") {
            in_rest = true;
            continue;
        }

        if let Node::Text(text) = child
            && let Some(newline_index) = text.value.find(['\n', '\r'])
        {
            let alignment = align_text(&text.value, text.position.as_ref(), source);
            if newline_index > 0 {
                first.push(Node::Text(slice_hast_text(
                    text,
                    0,
                    newline_index,
                    source,
                    alignment.as_ref(),
                )));
            }
            let mut after = newline_index + 1;
            if text.value.as_bytes()[newline_index] == b'\r'
                && text.value.as_bytes().get(after) == Some(&b'\n')
            {
                after += 1;
            }
            if after < text.value.len() {
                rest.push(Node::Text(slice_hast_text(
                    text,
                    after,
                    text.value.len(),
                    source,
                    alignment.as_ref(),
                )));
            }
            in_rest = true;
            continue;
        }

        first.push(child.clone());
    }

    (first, rest)
}

fn strip_leading_newline(text: &Text, source: &str) -> Option<Text> {
    let skip = if text.value.starts_with("\r\n") {
        2
    } else if text.value.starts_with(['\n', '\r']) {
        1
    } else {
        return None;
    };
    let alignment = align_text(&text.value, text.position.as_ref(), source);
    Some(slice_hast_text(
        text,
        skip,
        text.value.len(),
        source,
        alignment.as_ref(),
    ))
}

fn compute_rest_position(original: Option<&Position>, rest: &[Node]) -> Option<Position> {
    let original = original?;
    let start_offset = rest
        .iter()
        .find_map(|node| node.position().map(|pos| pos.start.offset))?;
    Some(Position {
        start: Point {
            line: original.start.line,
            column: original.start.column,
            offset: start_offset,
        },
        end: original.end.clone(),
    })
}

fn trim_trailing_whitespace_nodes(nodes: &mut Vec<Node>) {
    while let Some(Node::Text(last)) = nodes.last_mut() {
        let trimmed_len = last.value.trim_end_matches([' ', '\t']).len();
        if trimmed_len == 0 {
            nodes.pop();
        } else {
            last.value.truncate(trimmed_len);
            break;
        }
    }
}

fn default_title(type_id: &str) -> String {
    let mut chars = type_id.chars();
    match chars.next() {
        Some(first) => {
            let mut result = String::with_capacity(type_id.len());
            result.extend(first.to_uppercase());
            result.push_str(chars.as_str());
            result
        }
        None => String::new(),
    }
}

fn is_whitespace_text(node: &Node) -> bool {
    matches!(node, Node::Text(text) if text.value.chars().all(char::is_whitespace))
}

pub fn is_alert_marker_line(line: &str, types: &[String], foldable: bool) -> bool {
    let trimmed = line.trim_end_matches('\r');
    let Some(rest) = trimmed.strip_prefix("[!") else {
        return false;
    };
    let Some(close) = rest.find(']') else {
        return false;
    };
    let raw_type = &rest[..close];
    if raw_type.is_empty() {
        return false;
    }
    let matched = types.iter().any(|configured| {
        configured.len() == raw_type.len()
            && configured
                .bytes()
                .zip(raw_type.bytes())
                .all(|(c, r)| c.to_ascii_uppercase() == r)
    });
    if !matched {
        return false;
    }
    let mut after = &rest[close + 1..];
    if foldable && let Some(stripped) = after.strip_prefix(['-', '+']) {
        after = stripped;
    }
    after.is_empty() || after.starts_with([' ', '\t'])
}
