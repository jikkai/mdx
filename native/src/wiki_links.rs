use std::fmt::Write as _;

use mdxjs::hast::{Element, Node, PropertyValue, Text};

use crate::config::{NativeWikiLinksConfig, WikiLinkSlugify};
use crate::content::github_slug;
use crate::escape::{
    TextAlignment, align_text, is_escaped, is_inline_bridge_node, is_protected_hast_container,
    slice_hast_text,
};

pub fn apply(tree: &mut Node, source: &str, config: &NativeWikiLinksConfig) {
    if !config.enabled {
        return;
    }
    apply_inner(tree, source, config, false);
}

fn apply_inner(
    node: &mut Node,
    source: &str,
    config: &NativeWikiLinksConfig,
    inside_table_cell: bool,
) {
    if is_protected_hast_container(node)
        || matches!(node, Node::Element(element) if element.tag_name == "a")
    {
        return;
    }
    let in_cell = inside_table_cell
        || matches!(node, Node::Element(element) if matches!(element.tag_name.as_str(), "td" | "th"));
    let Some(children) = node.children_mut() else {
        return;
    };

    if children
        .iter()
        .any(|child| matches!(child, Node::Text(text) if text.value.contains("[[")))
    {
        let taken = std::mem::take(children);
        *children = transform_siblings(taken, source, config, in_cell);
    }

    for child in children.iter_mut() {
        apply_inner(child, source, config, in_cell);
    }
}

struct MatchedWikiLink {
    alias: Vec<Node>,
    close_byte: usize,
    close_node: usize,
    href: String,
    open_byte: usize,
    open_node: usize,
    raw_target: String,
}

fn transform_siblings(
    nodes: Vec<Node>,
    source: &str,
    config: &NativeWikiLinksConfig,
    inside_table_cell: bool,
) -> Vec<Node> {
    let alignments: Vec<Option<TextAlignment>> = nodes
        .iter()
        .map(|node| match node {
            Node::Text(text) => align_text(&text.value, text.position.as_ref(), source),
            _ => None,
        })
        .collect();

    let mut matches: Vec<MatchedWikiLink> = Vec::new();
    let mut node_idx = 0usize;
    let mut byte_idx = 0usize;

    while node_idx < nodes.len() {
        let Node::Text(text) = &nodes[node_idx] else {
            node_idx += 1;
            byte_idx = 0;
            continue;
        };
        let alignment = alignments[node_idx].as_ref();
        let Some(open_byte) = find_unescaped_open(&text.value, alignment, byte_idx) else {
            node_idx += 1;
            byte_idx = 0;
            continue;
        };

        // Skip Obsidian embed syntax `![[...]]`.
        let preceded_by_bang = if open_byte > 0 {
            text.value.as_bytes()[open_byte - 1] == b'!' && !is_escaped(alignment, open_byte - 1)
        } else {
            false
        };
        if preceded_by_bang {
            byte_idx = open_byte + 2;
            continue;
        }

        if let Some(matched) = try_match_wiki_link(
            &nodes,
            &alignments,
            node_idx,
            open_byte,
            source,
            config,
            inside_table_cell,
        ) {
            node_idx = matched.close_node;
            byte_idx = matched.close_byte;
            matches.push(matched);
        } else {
            byte_idx = open_byte + 2;
        }
    }

    if matches.is_empty() {
        return nodes;
    }

    let mut output = Vec::with_capacity(nodes.len() + matches.len() * 2);
    let mut cursor_node = 0usize;
    let mut cursor_byte = 0usize;

    for matched in matches {
        push_range(
            &nodes,
            &alignments,
            source,
            cursor_node,
            cursor_byte,
            matched.open_node,
            matched.open_byte,
            &mut output,
        );
        output.push(Node::Element(Element {
            tag_name: "a".into(),
            properties: vec![
                ("href".into(), PropertyValue::String(matched.href)),
                (
                    "dataWikilink".into(),
                    PropertyValue::String(matched.raw_target),
                ),
            ],
            children: matched.alias,
            position: None,
        }));
        cursor_node = matched.close_node;
        cursor_byte = matched.close_byte;
    }

    push_tail(
        &nodes,
        &alignments,
        source,
        cursor_node,
        cursor_byte,
        &mut output,
    );
    output
}

fn find_unescaped_open(
    value: &str,
    alignment: Option<&TextAlignment>,
    from: usize,
) -> Option<usize> {
    let bytes = value.as_bytes();
    let mut index = from;
    while index + 1 < bytes.len() {
        if bytes[index] == b'['
            && bytes[index + 1] == b'['
            && !is_escaped(alignment, index)
            && !is_escaped(alignment, index + 1)
        {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn try_match_wiki_link(
    nodes: &[Node],
    alignments: &[Option<TextAlignment>],
    open_node: usize,
    open_byte: usize,
    source: &str,
    config: &NativeWikiLinksConfig,
    inside_table_cell: bool,
) -> Option<MatchedWikiLink> {
    let mut scan_node = open_node;
    let mut scan_byte = open_byte + 2;
    let mut pipe_pos: Option<(usize, usize)> = None;
    let mut close_pos: Option<(usize, usize)> = None;

    while scan_node < nodes.len() {
        match &nodes[scan_node] {
            Node::Text(text) => {
                let bytes = text.value.as_bytes();
                let alignment = alignments[scan_node].as_ref();
                let mut i = scan_byte;
                while i < bytes.len() {
                    if matches!(bytes[i], b'\r' | b'\n') {
                        return None;
                    }
                    if bytes[i] == b'['
                        && i + 1 < bytes.len()
                        && bytes[i + 1] == b'['
                        && !is_escaped(alignment, i)
                        && !is_escaped(alignment, i + 1)
                    {
                        return None;
                    }
                    if bytes[i] == b'|'
                        && pipe_pos.is_none()
                        && (inside_table_cell || !is_escaped(alignment, i))
                    {
                        pipe_pos = Some((scan_node, i));
                        i += 1;
                        continue;
                    }
                    if bytes[i] == b']'
                        && i + 1 < bytes.len()
                        && bytes[i + 1] == b']'
                        && !is_escaped(alignment, i)
                        && !is_escaped(alignment, i + 1)
                    {
                        close_pos = Some((scan_node, i));
                        break;
                    }
                    i += 1;
                }
                if close_pos.is_some() {
                    break;
                }
                scan_node += 1;
                scan_byte = 0;
            }
            other => {
                // Rich inline elements are only allowed inside the alias part (after `|`).
                if pipe_pos.is_none()
                    || !is_inline_bridge_node(other, false)
                    || contains_newline_or_anchor(other)
                {
                    return None;
                }
                scan_node += 1;
                scan_byte = 0;
            }
        }
    }

    let (close_node, close_start) = close_pos?;
    let (target_end_node, target_end_byte) = pipe_pos.unwrap_or((close_node, close_start));

    let raw_target = collect_plain_text(
        nodes,
        open_node,
        open_byte + 2,
        target_end_node,
        target_end_byte,
    )?;
    let trimmed_target = raw_target.trim();
    let (href, default_label) = resolve_wiki_href(trimmed_target, config)?;

    let alias = if let Some((pipe_node, pipe_byte)) = pipe_pos {
        let mut collected = Vec::new();
        push_range(
            nodes,
            alignments,
            source,
            pipe_node,
            pipe_byte + 1,
            close_node,
            close_start,
            &mut collected,
        );
        trim_edge_whitespace(&mut collected);
        if collected.is_empty() {
            return None;
        }
        collected
    } else {
        vec![Node::Text(Text {
            value: default_label,
            position: None,
        })]
    };

    Some(MatchedWikiLink {
        alias,
        close_byte: close_start + 2,
        close_node,
        href,
        open_byte,
        open_node,
        raw_target: trimmed_target.to_owned(),
    })
}

fn collect_plain_text(
    nodes: &[Node],
    start_node: usize,
    start_byte: usize,
    end_node: usize,
    end_byte: usize,
) -> Option<String> {
    if start_node == end_node {
        let Node::Text(text) = &nodes[start_node] else {
            return None;
        };
        return Some(text.value[start_byte..end_byte].to_owned());
    }
    let mut result = String::new();
    let Node::Text(first) = &nodes[start_node] else {
        return None;
    };
    result.push_str(&first.value[start_byte..]);
    for node in &nodes[start_node + 1..end_node] {
        let Node::Text(text) = node else {
            return None;
        };
        result.push_str(&text.value);
    }
    let Node::Text(last) = &nodes[end_node] else {
        return None;
    };
    result.push_str(&last.value[..end_byte]);
    Some(result)
}

fn resolve_wiki_href(target: &str, config: &NativeWikiLinksConfig) -> Option<(String, String)> {
    if target.is_empty() || target.contains(['\r', '\n']) {
        return None;
    }

    let (raw_path, raw_fragment) = match target.split_once('#') {
        Some((path, fragment)) => (path.trim(), Some(fragment.trim())),
        None => (target, None),
    };

    if raw_path.is_empty() {
        let fragment = raw_fragment.filter(|f| !f.is_empty())?;
        let slug = github_slug(fragment);
        if slug.is_empty() {
            return None;
        }
        return Some((format!("#{slug}"), fragment.to_owned()));
    }

    // Reject URL schemes (`javascript:`, `http:`, `data:`, etc.).
    if raw_path
        .split('/')
        .next()
        .is_some_and(|first| first.contains(':'))
    {
        return None;
    }

    let mut encoded_segments = Vec::new();
    for segment in raw_path.split('/') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "." || trimmed == ".." {
            return None;
        }
        let formatted = match config.slugify {
            WikiLinkSlugify::Github => github_slug(trimmed),
            WikiLinkSlugify::Preserve => trimmed.to_owned(),
        };
        if formatted.is_empty() {
            return None;
        }
        encoded_segments.push(percent_encode_segment(&formatted));
    }
    if encoded_segments.is_empty() {
        return None;
    }

    let joined_path = encoded_segments.join("/");
    let mut href = join_base_path(&config.base_path, &joined_path);
    href.push_str(&config.suffix);

    if let Some(fragment) = raw_fragment.filter(|f| !f.is_empty()) {
        let slug = github_slug(fragment);
        if !slug.is_empty() {
            href.push('#');
            href.push_str(&slug);
        }
    }

    Some((href, target.to_owned()))
}

fn join_base_path(base_path: &str, path: &str) -> String {
    if base_path.is_empty() {
        return path.to_owned();
    }
    if base_path.ends_with('/') {
        format!("{base_path}{path}")
    } else {
        format!("{base_path}/{path}")
    }
}

fn percent_encode_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for ch in segment.chars() {
        if ch.is_ascii() {
            let byte = ch as u8;
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                encoded.push(ch);
            } else {
                let _ = write!(encoded, "%{byte:02X}");
            }
        } else if ch.is_whitespace() || ch.is_control() {
            let mut buf = [0u8; 4];
            for byte in ch.encode_utf8(&mut buf).bytes() {
                let _ = write!(encoded, "%{byte:02X}");
            }
        } else {
            encoded.push(ch);
        }
    }
    encoded
}

fn contains_newline_or_anchor(node: &Node) -> bool {
    match node {
        Node::Text(text) => text.value.contains(['\r', '\n']),
        Node::Element(element) if matches!(element.tag_name.as_str(), "a" | "br") => true,
        _ => node
            .children()
            .is_some_and(|children| children.iter().any(contains_newline_or_anchor)),
    }
}

fn trim_edge_whitespace(nodes: &mut Vec<Node>) {
    while let Some(Node::Text(first)) = nodes.first_mut() {
        let trimmed = first.value.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() {
            nodes.remove(0);
        } else {
            if trimmed.len() != first.value.len() {
                first.value = trimmed.to_owned();
                first.position = None;
            }
            break;
        }
    }
    while let Some(Node::Text(last)) = nodes.last_mut() {
        let trimmed_len = last.value.trim_end_matches([' ', '\t']).len();
        if trimmed_len == 0 {
            nodes.pop();
        } else {
            if trimmed_len != last.value.len() {
                last.value.truncate(trimmed_len);
                last.position = None;
            }
            break;
        }
    }
}

fn push_range(
    nodes: &[Node],
    alignments: &[Option<TextAlignment>],
    source: &str,
    start_node: usize,
    start_byte: usize,
    end_node: usize,
    end_byte: usize,
    target: &mut Vec<Node>,
) {
    if start_node == end_node {
        if start_byte < end_byte
            && let Node::Text(text) = &nodes[start_node]
        {
            target.push(Node::Text(slice_hast_text(
                text,
                start_byte,
                end_byte,
                source,
                alignments[start_node].as_ref(),
            )));
        }
        return;
    }

    if let Node::Text(text) = &nodes[start_node] {
        if start_byte < text.value.len() {
            target.push(Node::Text(slice_hast_text(
                text,
                start_byte,
                text.value.len(),
                source,
                alignments[start_node].as_ref(),
            )));
        }
    } else if start_byte == 0 {
        target.push(nodes[start_node].clone());
    }

    for node in &nodes[start_node + 1..end_node] {
        target.push(node.clone());
    }

    if end_byte > 0
        && let Node::Text(text) = &nodes[end_node]
    {
        target.push(Node::Text(slice_hast_text(
            text,
            0,
            end_byte,
            source,
            alignments[end_node].as_ref(),
        )));
    }
}

fn push_tail(
    nodes: &[Node],
    alignments: &[Option<TextAlignment>],
    source: &str,
    start_node: usize,
    start_byte: usize,
    target: &mut Vec<Node>,
) {
    if start_node >= nodes.len() {
        return;
    }
    if let Node::Text(text) = &nodes[start_node] {
        if start_byte < text.value.len() {
            target.push(Node::Text(slice_hast_text(
                text,
                start_byte,
                text.value.len(),
                source,
                alignments[start_node].as_ref(),
            )));
        }
    } else if start_byte == 0 {
        target.push(nodes[start_node].clone());
    }
    for node in &nodes[start_node + 1..] {
        target.push(node.clone());
    }
}
