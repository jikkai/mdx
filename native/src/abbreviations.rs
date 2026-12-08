use std::cmp::Reverse;
use std::collections::HashMap;

use markdown::mdast::{Node as MdastNode, Text as MdastText};
use markdown::unist::{Point, Position};
use mdxjs::hast::{Element, Node as HastNode, PropertyValue, Text as HastText};

use crate::config::NativeAbbreviationsConfig;
use crate::escape::{
    align_text, is_inline_bridge_node, is_protected_hast_container, slice_hast_text,
    slice_mdast_text,
};

pub fn extract_definitions(
    tree: &mut MdastNode,
    source: &str,
    config: &NativeAbbreviationsConfig,
) -> HashMap<String, String> {
    let mut definitions = config.definitions.clone();
    if !config.enabled {
        return definitions;
    }

    let MdastNode::Root(root) = tree else {
        return definitions;
    };

    let old_children = std::mem::take(&mut root.children);
    for child in old_children {
        let MdastNode::Paragraph(mut paragraph) = child else {
            root.children.push(child);
            continue;
        };
        let Some(position) = paragraph.position.as_ref() else {
            root.children.push(MdastNode::Paragraph(paragraph));
            continue;
        };
        let Some(raw) = source.get(position.start.offset..position.end.offset) else {
            root.children.push(MdastNode::Paragraph(paragraph));
            continue;
        };
        let raw_lines: Vec<&str> = raw.split('\n').collect();
        let parsed: Vec<Option<(String, String)>> = raw_lines
            .iter()
            .map(|line| parse_abbr_def_line(line))
            .collect();

        if !parsed.iter().any(Option::is_some) {
            root.children.push(MdastNode::Paragraph(paragraph));
            continue;
        }

        if parsed.iter().all(Option::is_some) {
            for (term, title) in parsed.into_iter().flatten() {
                definitions.insert(term, title);
            }
            continue;
        }

        let logical_lines = split_mdast_lines(&paragraph.children, source);
        if logical_lines.len() != raw_lines.len() {
            root.children.push(MdastNode::Paragraph(paragraph));
            continue;
        }

        let mut kept_lines: Vec<Vec<MdastNode>> = Vec::new();
        let mut first_kept_offset: Option<usize> = None;
        let mut last_kept_end: usize = position.end.offset;
        let mut line_offset = position.start.offset;

        for (index, (raw_line, line_nodes)) in raw_lines.iter().zip(logical_lines).enumerate() {
            let line_end = line_offset + raw_line.len();
            if let Some((term, title)) = parsed[index].clone() {
                definitions.insert(term, title);
            } else {
                if first_kept_offset.is_none() {
                    first_kept_offset = Some(line_offset);
                }
                last_kept_end = line_end;
                kept_lines.push(line_nodes);
            }
            line_offset = line_end + 1;
        }

        if kept_lines.is_empty() {
            continue;
        }

        let mut rebuilt = Vec::new();
        for (index, line) in kept_lines.into_iter().enumerate() {
            if index > 0 {
                rebuilt.push(MdastNode::Text(MdastText {
                    value: "\n".into(),
                    position: None,
                }));
            }
            rebuilt.extend(line);
        }
        paragraph.children = rebuilt;
        if let Some(start_offset) = first_kept_offset {
            paragraph.position = Some(Position {
                start: Point {
                    line: position.start.line,
                    column: position.start.column,
                    offset: start_offset,
                },
                end: Point {
                    line: position.end.line,
                    column: position.end.column,
                    offset: last_kept_end.min(position.end.offset),
                },
            });
        }
        root.children.push(MdastNode::Paragraph(paragraph));
    }

    definitions
}

fn parse_abbr_def_line(line: &str) -> Option<(String, String)> {
    let trimmed_cr = line.trim_end_matches('\r');
    let leading_spaces = trimmed_cr.bytes().take_while(|byte| *byte == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = trimmed_cr[leading_spaces..].strip_prefix("*[")?;
    let close = rest.find("]:")?;
    let term = &rest[..close];
    if term.is_empty() || term.contains(['\r', '\n', ']']) {
        return None;
    }
    let after_colon = &rest[close + 2..];
    if !after_colon.is_empty() && !after_colon.starts_with([' ', '\t']) {
        return None;
    }
    let title = after_colon.trim();
    if title.is_empty() {
        return None;
    }
    Some((term.to_owned(), title.to_owned()))
}

fn split_mdast_lines(children: &[MdastNode], source: &str) -> Vec<Vec<MdastNode>> {
    let mut lines: Vec<Vec<MdastNode>> = vec![Vec::new()];
    for child in children {
        if let MdastNode::Text(text) = child
            && text.value.contains('\n')
        {
            let alignment = align_text(&text.value, text.position.as_ref(), source);
            let mut start = 0usize;
            for (index, _) in text.value.match_indices('\n') {
                if index > start {
                    lines
                        .last_mut()
                        .expect("at least one line")
                        .push(MdastNode::Text(slice_mdast_text(
                            text,
                            start,
                            index,
                            source,
                            alignment.as_ref(),
                        )));
                }
                lines.push(Vec::new());
                start = index + 1;
            }
            if start < text.value.len() {
                lines
                    .last_mut()
                    .expect("at least one line")
                    .push(MdastNode::Text(slice_mdast_text(
                        text,
                        start,
                        text.value.len(),
                        source,
                        alignment.as_ref(),
                    )));
            }
        } else {
            lines
                .last_mut()
                .expect("at least one line")
                .push(child.clone());
        }
    }
    lines
}

pub fn apply(tree: &mut HastNode, definitions: &HashMap<String, String>, source: &str) {
    if definitions.is_empty() {
        return;
    }
    let mut entries: Vec<(&str, &str)> = definitions
        .iter()
        .map(|(term, title)| (term.as_str(), title.as_str()))
        .collect();
    entries.sort_by(|a, b| {
        Reverse(a.0.len())
            .cmp(&Reverse(b.0.len()))
            .then_with(|| a.0.cmp(b.0))
    });
    let mut first_bytes = [false; 256];
    for &(term, _) in &entries {
        if let Some(&first) = term.as_bytes().first() {
            first_bytes[usize::from(first)] = true;
        }
    }

    apply_inner(tree, &entries, &first_bytes, source);
}

fn apply_inner(
    node: &mut HastNode,
    entries: &[(&str, &str)],
    first_bytes: &[bool; 256],
    source: &str,
) {
    if is_protected_hast_container(node)
        || matches!(node, HastNode::Element(element) if element.tag_name == "abbr")
    {
        return;
    }
    let Some(children) = node.children_mut() else {
        return;
    };

    // Fast path: check if any direct text child even contains a candidate first byte.
    let has_candidate = children.iter().any(|child| {
        matches!(
            child,
            HastNode::Text(text)
                if text
                    .value
                    .as_bytes()
                    .iter()
                    .any(|&b| first_bytes[usize::from(b)])
        )
    });

    if !has_candidate {
        for child in children.iter_mut() {
            apply_inner(child, entries, first_bytes, source);
        }
        return;
    }

    // Precompute sibling boundary characters for text children before moving children out,
    // eliminating expensive deep clones of non-text sibling subtrees.
    let sibling_bounds: Vec<(Option<char>, Option<char>)> = children
        .iter()
        .enumerate()
        .map(|(index, child)| {
            if matches!(child, HastNode::Text(_)) {
                (
                    prev_sibling_last_char(children, index),
                    next_sibling_first_char(children, index),
                )
            } else {
                (None, None)
            }
        })
        .collect();

    let taken = std::mem::take(children);
    let mut rebuilt = Vec::with_capacity(taken.len());

    for (mut child, (prev_sibling_char, next_sibling_char)) in taken.into_iter().zip(sibling_bounds)
    {
        if let HastNode::Text(text) = child {
            replace_in_text(
                text,
                prev_sibling_char,
                next_sibling_char,
                entries,
                first_bytes,
                source,
                &mut rebuilt,
            );
        } else {
            apply_inner(&mut child, entries, first_bytes, source);
            rebuilt.push(child);
        }
    }

    *children = rebuilt;
}

fn replace_in_text(
    text: HastText,
    prev_sibling_char: Option<char>,
    next_sibling_char: Option<char>,
    entries: &[(&str, &str)],
    first_bytes: &[bool; 256],
    source: &str,
    out: &mut Vec<HastNode>,
) {
    let value = text.value.as_str();
    let bytes = value.as_bytes();
    if bytes.is_empty() || !bytes.iter().any(|&b| first_bytes[usize::from(b)]) {
        out.push(HastNode::Text(text));
        return;
    }

    let mut alignment: Option<Option<crate::escape::TextAlignment>> = None;
    let mut cursor = 0usize;
    let mut scan = 0usize;
    let mut matched_any = false;

    while scan < bytes.len() {
        let mut found: Option<(&str, &str)> = None;
        if first_bytes[usize::from(bytes[scan])] {
            for &(term, title) in entries {
                if !value[scan..].starts_with(term) {
                    continue;
                }
                if !boundaries_ok(
                    value,
                    scan,
                    scan + term.len(),
                    term,
                    prev_sibling_char,
                    next_sibling_char,
                ) {
                    continue;
                }
                found = Some((term, title));
                break;
            }
        }

        if let Some((term, title)) = found {
            matched_any = true;
            let align_ref = alignment
                .get_or_insert_with(|| align_text(value, text.position.as_ref(), source))
                .as_ref();
            if scan > cursor {
                out.push(HastNode::Text(slice_hast_text(
                    &text, cursor, scan, source, align_ref,
                )));
            }
            out.push(HastNode::Element(Element {
                tag_name: "abbr".into(),
                properties: vec![("title".into(), PropertyValue::String(title.to_owned()))],
                children: vec![HastNode::Text(HastText {
                    value: term.to_owned(),
                    position: None,
                })],
                position: None,
            }));
            scan += term.len();
            cursor = scan;
        } else if bytes[scan] < 0x80 {
            scan += 1;
        } else if let Some(ch) = value[scan..].chars().next() {
            scan += ch.len_utf8();
        } else {
            break;
        }
    }

    if !matched_any {
        out.push(HastNode::Text(text));
    } else if cursor < value.len() {
        let align_ref = alignment
            .get_or_insert_with(|| align_text(value, text.position.as_ref(), source))
            .as_ref();
        out.push(HastNode::Text(slice_hast_text(
            &text,
            cursor,
            value.len(),
            source,
            align_ref,
        )));
    }
}

fn boundaries_ok(
    value: &str,
    start: usize,
    end: usize,
    term: &str,
    prev_sibling_char: Option<char>,
    next_sibling_char: Option<char>,
) -> bool {
    if term.chars().next().is_some_and(is_ascii_word_char) {
        let prev = if start > 0 {
            value[..start].chars().next_back()
        } else {
            prev_sibling_char
        };
        if prev.is_some_and(is_ascii_word_char) {
            return false;
        }
    }
    if term.chars().next_back().is_some_and(is_ascii_word_char) {
        let next = if end < value.len() {
            value[end..].chars().next()
        } else {
            next_sibling_char
        };
        if next.is_some_and(is_ascii_word_char) {
            return false;
        }
    }
    true
}

const fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn prev_sibling_last_char(nodes: &[HastNode], index: usize) -> Option<char> {
    let prev = nodes.get(index.checked_sub(1)?)?;
    if !is_inline_bridge_node(prev, false) {
        return None;
    }
    last_char(prev)
}

fn next_sibling_first_char(nodes: &[HastNode], index: usize) -> Option<char> {
    let next = nodes.get(index + 1)?;
    if !is_inline_bridge_node(next, false) {
        return None;
    }
    first_char(next)
}

fn first_char(node: &HastNode) -> Option<char> {
    match node {
        HastNode::Text(text) => text.value.chars().next(),
        _ => node
            .children()
            .and_then(|children| children.iter().find_map(first_char)),
    }
}

fn last_char(node: &HastNode) -> Option<char> {
    match node {
        HastNode::Text(text) => text.value.chars().next_back(),
        _ => node
            .children()
            .and_then(|children| children.iter().rev().find_map(last_char)),
    }
}
