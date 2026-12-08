use markdown::unist::{Point, Position};
use mdxjs::hast::{Element, Node, PropertyValue, Text};

use crate::config::NativeContainersConfig;
use crate::escape::{align_text, is_escaped, is_protected_hast_container, slice_hast_text};

#[derive(Debug, Clone)]
struct ParagraphLine {
    nodes: Vec<Node>,
    source_paragraph_id: usize,
}

#[derive(Debug, Clone)]
enum StreamItem {
    Block(Node),
    ContentLine(ParagraphLine),
    FenceClose {
        colons: usize,
        raw_line: ParagraphLine,
    },
    FenceOpen {
        colons: usize,
        name: String,
        raw_line: ParagraphLine,
        title: Vec<Node>,
    },
}

pub fn apply(tree: &mut Node, source: &str, config: &NativeContainersConfig, hard_breaks: bool) {
    if !config.enabled {
        return;
    }
    apply_inner(tree, source, config, hard_breaks);
}

fn apply_inner(node: &mut Node, source: &str, config: &NativeContainersConfig, hard_breaks: bool) {
    if is_protected_hast_container(node) {
        return;
    }
    let Some(children) = node.children_mut() else {
        return;
    };

    if has_potential_fence(children) {
        let taken = std::mem::take(children);
        let items = unfold_stream(taken, source, config);
        *children = resolve_stream(&items, hard_breaks);
    }

    for child in children.iter_mut() {
        apply_inner(child, source, config, hard_breaks);
    }
}

fn has_potential_fence(children: &[Node]) -> bool {
    children.iter().any(|child| {
        matches!(child, Node::Element(element) if element.tag_name == "p" && paragraph_contains_triple_colon(element))
    })
}

fn paragraph_contains_triple_colon(paragraph: &Element) -> bool {
    paragraph
        .children
        .iter()
        .any(|child| matches!(child, Node::Text(text) if text.value.contains(":::")))
}

fn unfold_stream(
    children: Vec<Node>,
    source: &str,
    config: &NativeContainersConfig,
) -> Vec<StreamItem> {
    let mut items = Vec::with_capacity(children.len());
    for (paragraph_id, child) in children.into_iter().enumerate() {
        let Node::Element(paragraph) = child else {
            items.push(StreamItem::Block(child));
            continue;
        };
        if paragraph.tag_name != "p" || !paragraph_contains_triple_colon(&paragraph) {
            items.push(StreamItem::Block(Node::Element(paragraph)));
            continue;
        }

        let lines = split_paragraph_lines(&paragraph, source);
        let mut classified = Vec::with_capacity(lines.len());
        let mut any_fence = false;

        for line_nodes in lines {
            let raw_line = ParagraphLine {
                nodes: line_nodes.clone(),
                source_paragraph_id: paragraph_id,
            };
            if let Some(colons) = parse_closing_fence(&line_nodes, source) {
                any_fence = true;
                classified.push(StreamItem::FenceClose { colons, raw_line });
            } else if let Some((colons, name, title)) =
                parse_opening_fence(&line_nodes, source, config)
            {
                any_fence = true;
                classified.push(StreamItem::FenceOpen {
                    colons,
                    name,
                    raw_line,
                    title,
                });
            } else {
                classified.push(StreamItem::ContentLine(raw_line));
            }
        }

        if any_fence {
            items.extend(classified);
        } else {
            items.push(StreamItem::Block(Node::Element(paragraph)));
        }
    }
    items
}

fn resolve_stream(items: &[StreamItem], hard_breaks: bool) -> Vec<Node> {
    let mut output = Vec::new();
    let mut pending_lines: Vec<&ParagraphLine> = Vec::new();
    let mut index = 0usize;

    while index < items.len() {
        match &items[index] {
            StreamItem::FenceOpen {
                colons,
                name,
                raw_line,
                title,
            } => {
                if let Some(close_index) = find_matching_close(items, index, *colons) {
                    flush_pending_lines(&mut pending_lines, &mut output, hard_breaks);
                    let inner_nodes = resolve_stream(&items[index + 1..close_index], hard_breaks);
                    output.push(build_container_node(name, title, inner_nodes));
                    index = close_index + 1;
                } else {
                    pending_lines.push(raw_line);
                    index += 1;
                }
            }
            StreamItem::FenceClose { raw_line, .. } | StreamItem::ContentLine(raw_line) => {
                pending_lines.push(raw_line);
                index += 1;
            }
            StreamItem::Block(node) => {
                if !pending_lines.is_empty() && is_whitespace_text(node) {
                    index += 1;
                    continue;
                }
                flush_pending_lines(&mut pending_lines, &mut output, hard_breaks);
                output.push(node.clone());
                index += 1;
            }
        }
    }

    flush_pending_lines(&mut pending_lines, &mut output, hard_breaks);
    output
}

fn find_matching_close(
    items: &[StreamItem],
    open_index: usize,
    open_colons: usize,
) -> Option<usize> {
    let mut nested_stack: Vec<usize> = Vec::new();
    for (index, item) in items.iter().enumerate().skip(open_index + 1) {
        match item {
            StreamItem::FenceOpen { colons, .. } => {
                if *colons <= open_colons {
                    nested_stack.push(*colons);
                }
            }
            StreamItem::FenceClose { colons, .. } => {
                if *colons >= open_colons {
                    let closes_outer = nested_stack.last().is_none_or(|&inner| *colons > inner);
                    if closes_outer {
                        return Some(index);
                    }
                    nested_stack.pop();
                } else if nested_stack.last().is_some_and(|&inner| *colons >= inner) {
                    nested_stack.pop();
                }
            }
            StreamItem::Block(_) | StreamItem::ContentLine(_) => {}
        }
    }
    None
}

fn flush_pending_lines(
    pending: &mut Vec<&ParagraphLine>,
    output: &mut Vec<Node>,
    hard_breaks: bool,
) {
    if pending.is_empty() {
        return;
    }

    let mut group_start = 0usize;
    while group_start < pending.len() {
        let paragraph_id = pending[group_start].source_paragraph_id;
        let mut group_end = group_start + 1;
        while group_end < pending.len() && pending[group_end].source_paragraph_id == paragraph_id {
            group_end += 1;
        }
        let group = &pending[group_start..group_end];
        let mut children = Vec::new();
        for (line_idx, line) in group.iter().enumerate() {
            if line_idx > 0 {
                if hard_breaks {
                    children.push(Node::Element(Element {
                        tag_name: "br".into(),
                        properties: Vec::new(),
                        children: Vec::new(),
                        position: None,
                    }));
                } else {
                    children.push(Node::Text(Text {
                        value: "\n".into(),
                        position: None,
                    }));
                }
            }
            children.extend(line.nodes.iter().cloned());
        }
        let position = span_of_nodes(&children);
        output.push(Node::Element(Element {
            tag_name: "p".into(),
            properties: Vec::new(),
            children,
            position,
        }));
        group_start = group_end;
    }

    pending.clear();
}

fn span_of_nodes(nodes: &[Node]) -> Option<Position> {
    let start = nodes.iter().find_map(|node| node.position())?.start.clone();
    let end = nodes
        .iter()
        .rev()
        .find_map(|node| node.position())?
        .end
        .clone();
    Some(Position {
        start: Point {
            line: start.line,
            column: start.column,
            offset: start.offset,
        },
        end,
    })
}

fn build_container_node(name: &str, title: &[Node], mut body: Vec<Node>) -> Node {
    while body.first().is_some_and(is_whitespace_text) {
        body.remove(0);
    }
    while body.last().is_some_and(is_whitespace_text) {
        body.pop();
    }
    let mut children = Vec::with_capacity(body.len() + 1);
    let container_classes = vec!["amamo-container".into(), format!("amamo-container-{name}")];
    let properties = vec![
        (
            "className".into(),
            PropertyValue::SpaceSeparated(container_classes),
        ),
        (
            "dataContainer".into(),
            PropertyValue::String(name.to_owned()),
        ),
    ];

    if name == "details" {
        let summary_children = if title.is_empty() {
            vec![Node::Text(Text {
                value: "Details".into(),
                position: None,
            })]
        } else {
            title.to_vec()
        };
        children.push(Node::Element(Element {
            tag_name: "summary".into(),
            properties: vec![
                (
                    "className".into(),
                    PropertyValue::SpaceSeparated(vec!["amamo-container-title".into()]),
                ),
                (
                    "dataContainerTitle".into(),
                    PropertyValue::String(String::new()),
                ),
            ],
            children: summary_children,
            position: None,
        }));
        children.extend(body);
        return Node::Element(Element {
            tag_name: "details".into(),
            properties,
            children,
            position: None,
        });
    }

    if !title.is_empty() {
        children.push(Node::Element(Element {
            tag_name: "p".into(),
            properties: vec![
                (
                    "className".into(),
                    PropertyValue::SpaceSeparated(vec!["amamo-container-title".into()]),
                ),
                (
                    "dataContainerTitle".into(),
                    PropertyValue::String(String::new()),
                ),
            ],
            children: title.to_vec(),
            position: None,
        }));
    }
    children.extend(body);

    Node::Element(Element {
        tag_name: "div".into(),
        properties,
        children,
        position: None,
    })
}

fn parse_closing_fence(line_nodes: &[Node], source: &str) -> Option<usize> {
    let [Node::Text(text)] = line_nodes else {
        return None;
    };
    let alignment = align_text(&text.value, text.position.as_ref(), source);
    let bytes = text.value.as_bytes();
    let colons = bytes.iter().take_while(|&&byte| byte == b':').count();
    if colons < 3 {
        return None;
    }
    if (0..colons).any(|index| is_escaped(alignment.as_ref(), index)) {
        return None;
    }
    if !bytes[colons..]
        .iter()
        .all(|&byte| matches!(byte, b' ' | b'\t' | b'\r'))
    {
        return None;
    }
    Some(colons)
}

fn parse_opening_fence(
    line_nodes: &[Node],
    source: &str,
    config: &NativeContainersConfig,
) -> Option<(usize, String, Vec<Node>)> {
    let Some(Node::Text(first_text)) = line_nodes.first() else {
        return None;
    };
    let alignment = align_text(&first_text.value, first_text.position.as_ref(), source);
    let bytes = first_text.value.as_bytes();
    let colons = bytes.iter().take_while(|&&byte| byte == b':').count();
    if colons < 3 {
        return None;
    }
    if (0..colons).any(|index| is_escaped(alignment.as_ref(), index)) {
        return None;
    }

    let mut pos = colons;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    let name_start = pos;
    if name_start >= bytes.len() || !bytes[name_start].is_ascii_alphabetic() {
        return None;
    }
    while pos < bytes.len()
        && (bytes[pos].is_ascii_alphanumeric() || matches!(bytes[pos], b'-' | b'_'))
    {
        pos += 1;
    }
    let raw_name = &first_text.value[name_start..pos];
    let name = raw_name.to_ascii_lowercase();
    if let Some(allowed) = &config.names
        && !allowed.iter().any(|entry| entry == &name)
    {
        return None;
    }

    let after_name = &first_text.value[pos..];
    if !after_name.is_empty() && !after_name.starts_with([' ', '\t']) {
        return None;
    }
    if after_name.is_empty() && line_nodes.len() > 1 {
        return None;
    }

    let ws_len = after_name.len() - after_name.trim_start_matches([' ', '\t']).len();
    let title_start = pos + ws_len;
    let mut title_nodes = Vec::new();
    if title_start < first_text.value.len() {
        title_nodes.push(Node::Text(slice_hast_text(
            first_text,
            title_start,
            first_text.value.len(),
            source,
            alignment.as_ref(),
        )));
    }
    title_nodes.extend(line_nodes[1..].iter().cloned());
    trim_trailing_whitespace_nodes(&mut title_nodes);

    Some((colons, name, title_nodes))
}

fn split_paragraph_lines(paragraph: &Element, source: &str) -> Vec<Vec<Node>> {
    let mut lines: Vec<Vec<Node>> = vec![Vec::new()];
    let mut just_saw_break = false;

    for child in &paragraph.children {
        if matches!(child, Node::Element(element) if element.tag_name == "br") {
            lines.push(Vec::new());
            just_saw_break = true;
            continue;
        }
        if let Node::Text(text) = child {
            let alignment = align_text(&text.value, text.position.as_ref(), source);
            let mut start = 0usize;
            if just_saw_break {
                if text.value.starts_with("\r\n") {
                    start = 2;
                } else if text.value.starts_with(['\n', '\r']) {
                    start = 1;
                }
                just_saw_break = false;
            }
            if start >= text.value.len() {
                continue;
            }
            let mut scan = start;
            let bytes = text.value.as_bytes();
            while scan < bytes.len() {
                if matches!(bytes[scan], b'\n' | b'\r') {
                    if scan > start {
                        lines
                            .last_mut()
                            .expect("at least one line")
                            .push(Node::Text(slice_hast_text(
                                text,
                                start,
                                scan,
                                source,
                                alignment.as_ref(),
                            )));
                    }
                    if bytes[scan] == b'\r' && bytes.get(scan + 1) == Some(&b'\n') {
                        scan += 2;
                    } else {
                        scan += 1;
                    }
                    start = scan;
                    lines.push(Vec::new());
                } else {
                    scan += 1;
                }
            }
            if start < text.value.len() {
                lines
                    .last_mut()
                    .expect("at least one line")
                    .push(Node::Text(slice_hast_text(
                        text,
                        start,
                        text.value.len(),
                        source,
                        alignment.as_ref(),
                    )));
            }
            continue;
        }
        just_saw_break = false;
        lines
            .last_mut()
            .expect("at least one line")
            .push(child.clone());
    }

    lines
}

fn trim_trailing_whitespace_nodes(nodes: &mut Vec<Node>) {
    while let Some(Node::Text(last)) = nodes.last_mut() {
        let trimmed_len = last.value.trim_end_matches([' ', '\t', '\r']).len();
        if trimmed_len == 0 {
            nodes.pop();
        } else {
            last.value.truncate(trimmed_len);
            break;
        }
    }
}

fn is_whitespace_text(node: &Node) -> bool {
    matches!(node, Node::Text(text) if text.value.chars().all(char::is_whitespace))
}

pub fn is_container_fence_line(line: &str, allowed_names: Option<&[String]>) -> bool {
    let trimmed = line.trim_end_matches('\r');
    let colons = trimmed.bytes().take_while(|&byte| byte == b':').count();
    if colons < 3 {
        return false;
    }
    let rest = &trimmed[colons..];
    if rest.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
        return true;
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    let bytes = rest.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let name_len = bytes
        .iter()
        .take_while(|&&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        .count();
    let after = &rest[name_len..];
    if !after.is_empty() && !after.starts_with([' ', '\t']) {
        return false;
    }
    if let Some(allowed) = allowed_names {
        let name = rest[..name_len].to_ascii_lowercase();
        return allowed.iter().any(|entry| entry == &name);
    }
    true
}
