use mdxjs::hast::{Element, Node, PropertyValue};

use crate::config::NativeMdxExtensionsConfig;
use crate::escape::{
    TextAlignment, align_text, is_escaped, is_inline_bridge_node, is_protected_hast_container,
    slice_hast_text,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SymmetricKind {
    Inserted,
    Mark,
    Spoiler,
    Subscript,
    Superscript,
}

impl SymmetricKind {
    const fn byte(self) -> u8 {
        match self {
            Self::Inserted => b'+',
            Self::Mark => b'=',
            Self::Spoiler => b'|',
            Self::Subscript => b'~',
            Self::Superscript => b'^',
        }
    }

    const fn width(self) -> usize {
        match self {
            Self::Inserted | Self::Mark | Self::Spoiler => 2,
            Self::Subscript | Self::Superscript => 1,
        }
    }

    const fn allow_whitespace(self) -> bool {
        matches!(self, Self::Inserted | Self::Mark | Self::Spoiler)
    }

    fn is_self_element(self, node: &Node) -> bool {
        let Node::Element(element) = node else {
            return false;
        };
        match self {
            Self::Inserted => element.tag_name == "ins",
            Self::Mark => element.tag_name == "mark",
            Self::Spoiler => element.tag_name == "span" && has_attr(element, "dataSpoiler"),
            Self::Subscript => element.tag_name == "sub",
            Self::Superscript => element.tag_name == "sup",
        }
    }

    fn wrap(self, children: Vec<Node>) -> Node {
        match self {
            Self::Inserted => Node::Element(Element {
                tag_name: "ins".into(),
                properties: Vec::new(),
                children,
                position: None,
            }),
            Self::Mark => Node::Element(Element {
                tag_name: "mark".into(),
                properties: Vec::new(),
                children,
                position: None,
            }),
            Self::Spoiler => Node::Element(Element {
                tag_name: "span".into(),
                properties: vec![
                    (
                        "className".into(),
                        PropertyValue::SpaceSeparated(vec!["amamo-spoiler".into()]),
                    ),
                    ("dataSpoiler".into(), PropertyValue::String(String::new())),
                    ("tabIndex".into(), PropertyValue::String("0".into())),
                ],
                children,
                position: None,
            }),
            Self::Subscript => Node::Element(Element {
                tag_name: "sub".into(),
                properties: Vec::new(),
                children,
                position: None,
            }),
            Self::Superscript => Node::Element(Element {
                tag_name: "sup".into(),
                properties: Vec::new(),
                children,
                position: None,
            }),
        }
    }
}

pub fn apply(tree: &mut Node, source: &str, config: &NativeMdxExtensionsConfig) {
    if config.spoiler && source.contains("||") {
        apply_symmetric(tree, source, SymmetricKind::Spoiler);
    }
    if config.mark && source.contains("==") {
        apply_symmetric(tree, source, SymmetricKind::Mark);
    }
    if config.inserted && source.contains("++") {
        apply_symmetric(tree, source, SymmetricKind::Inserted);
    }
    if config.emphasis_dots && (source.contains("《《") || source.contains('&')) {
        apply_emphasis_dots(tree, source);
    }
    if config.superscripts && source.as_bytes().contains(&b'^') {
        apply_symmetric(tree, source, SymmetricKind::Superscript);
    }
    if config.subscripts && source.as_bytes().contains(&b'~') {
        apply_symmetric(tree, source, SymmetricKind::Subscript);
    }
}

#[derive(Debug, Clone, Copy)]
struct DelimiterToken {
    can_close: bool,
    can_open: bool,
    end: usize,
    node_index: usize,
    start: usize,
}

fn apply_symmetric(node: &mut Node, source: &str, kind: SymmetricKind) {
    if is_protected_hast_container(node) || kind.is_self_element(node) {
        return;
    }
    let Some(children) = node.children_mut() else {
        return;
    };

    if has_byte_in_direct_text(children, kind.byte()) {
        let taken = std::mem::take(children);
        *children = transform_symmetric_siblings(taken, source, kind);
    }

    for child in children.iter_mut() {
        apply_symmetric(child, source, kind);
    }
}

fn has_byte_in_direct_text(children: &[Node], needle: u8) -> bool {
    children
        .iter()
        .any(|child| matches!(child, Node::Text(text) if text.value.as_bytes().contains(&needle)))
}

fn transform_symmetric_siblings(nodes: Vec<Node>, source: &str, kind: SymmetricKind) -> Vec<Node> {
    let alignments: Vec<Option<TextAlignment>> = nodes
        .iter()
        .map(|node| match node {
            Node::Text(text) => align_text(&text.value, text.position.as_ref(), source),
            _ => None,
        })
        .collect();

    let tokens = collect_symmetric_tokens(&nodes, &alignments, kind);
    if tokens.len() < 2 {
        return nodes;
    }

    let mut pairs: Vec<(DelimiterToken, DelimiterToken)> = Vec::new();
    let mut token_index = 0usize;
    while token_index < tokens.len() {
        let open = tokens[token_index];
        if !open.can_open {
            token_index += 1;
            continue;
        }
        let mut matched = None;
        for (candidate_offset, close) in tokens.iter().enumerate().skip(token_index + 1) {
            if !close.can_close {
                continue;
            }
            if is_valid_symmetric_span(&nodes, &alignments, open, *close, kind) {
                matched = Some((candidate_offset, *close));
                break;
            }
        }
        if let Some((close_index, close)) = matched {
            pairs.push((open, close));
            token_index = close_index + 1;
        } else {
            token_index += 1;
        }
    }

    if pairs.is_empty() {
        return nodes;
    }

    rebuild_with_pairs(&nodes, &alignments, &pairs, source, |mut inner| {
        if !kind.allow_whitespace() {
            unescape_spaces_in_nodes(&mut inner, source);
        }
        kind.wrap(inner)
    })
}

fn collect_symmetric_tokens(
    nodes: &[Node],
    alignments: &[Option<TextAlignment>],
    kind: SymmetricKind,
) -> Vec<DelimiterToken> {
    let target = kind.byte();
    let width = kind.width();
    let mut tokens = Vec::new();

    for (node_index, node) in nodes.iter().enumerate() {
        let Node::Text(text) = node else {
            continue;
        };
        let bytes = text.value.as_bytes();
        let alignment = alignments[node_index].as_ref();
        let mut index = 0usize;
        while index < bytes.len() {
            if bytes[index] != target {
                index += 1;
                continue;
            }
            let start = index;
            while index < bytes.len() && bytes[index] == target {
                index += 1;
            }
            let end = index;
            if end - start != width {
                continue;
            }
            if (start..end).any(|offset| is_escaped(alignment, offset)) {
                continue;
            }

            let prev = prev_char_across(nodes, node_index, start);
            let next = next_char_across(nodes, node_index, end);
            let (can_open, can_close) = match kind {
                SymmetricKind::Mark | SymmetricKind::Spoiler => (
                    next.is_some_and(|ch| !ch.is_whitespace()),
                    prev.is_some_and(|ch| !ch.is_whitespace()),
                ),
                SymmetricKind::Inserted => {
                    let intraword_ascii = prev.is_some_and(|ch| ch.is_ascii_alphanumeric())
                        && next.is_some_and(|ch| ch.is_ascii_alphanumeric());
                    (
                        !intraword_ascii && next.is_some_and(|ch| !ch.is_whitespace()),
                        !intraword_ascii && prev.is_some_and(|ch| !ch.is_whitespace()),
                    )
                }
                SymmetricKind::Subscript | SymmetricKind::Superscript => {
                    let prev_ok = if let Some(ch) = prev {
                        !ch.is_whitespace()
                            || (ch == ' '
                                && start >= 2
                                && is_unescaped_backslash_before_space(bytes, alignment, start - 1))
                    } else {
                        false
                    };
                    (next.is_some_and(|ch| !ch.is_whitespace()), prev_ok)
                }
            };
            if can_open || can_close {
                tokens.push(DelimiterToken {
                    can_close,
                    can_open,
                    end,
                    node_index,
                    start,
                });
            }
        }
    }

    tokens
}

fn is_unescaped_backslash_before_space(
    bytes: &[u8],
    alignment: Option<&TextAlignment>,
    space_index: usize,
) -> bool {
    space_index > 0
        && bytes[space_index] == b' '
        && bytes[space_index - 1] == b'\\'
        && !is_escaped(alignment, space_index - 1)
}

fn is_valid_symmetric_span(
    nodes: &[Node],
    alignments: &[Option<TextAlignment>],
    open: DelimiterToken,
    close: DelimiterToken,
    kind: SymmetricKind,
) -> bool {
    if open.node_index == close.node_index {
        if open.end >= close.start {
            return false;
        }
        if !kind.allow_whitespace() {
            let Node::Text(text) = &nodes[open.node_index] else {
                return false;
            };
            if slice_has_unescaped_whitespace(
                &text.value,
                alignments[open.node_index].as_ref(),
                open.end,
                close.start,
            ) {
                return false;
            }
        }
        return true;
    }

    let allow_breaks = kind.allow_whitespace();
    for node in &nodes[open.node_index + 1..close.node_index] {
        if !is_inline_bridge_node(node, allow_breaks) {
            return false;
        }
        if !kind.allow_whitespace() && node_has_unescaped_whitespace(node) {
            return false;
        }
    }

    if !kind.allow_whitespace() {
        if let Node::Text(text) = &nodes[open.node_index]
            && slice_has_unescaped_whitespace(
                &text.value,
                alignments[open.node_index].as_ref(),
                open.end,
                text.value.len(),
            )
        {
            return false;
        }
        if let Node::Text(text) = &nodes[close.node_index]
            && slice_has_unescaped_whitespace(
                &text.value,
                alignments[close.node_index].as_ref(),
                0,
                close.start,
            )
        {
            return false;
        }
    }

    true
}

fn slice_has_unescaped_whitespace(
    value: &str,
    alignment: Option<&TextAlignment>,
    start: usize,
    end: usize,
) -> bool {
    let bytes = value.as_bytes();
    for (rel_index, ch) in value[start..end].char_indices() {
        let abs = start + rel_index;
        if !ch.is_whitespace() {
            continue;
        }
        if ch == ' ' && abs > start && is_unescaped_backslash_before_space(bytes, alignment, abs) {
            continue;
        }
        return true;
    }
    false
}

fn node_has_unescaped_whitespace(node: &Node) -> bool {
    match node {
        Node::Text(text) => slice_has_unescaped_whitespace(&text.value, None, 0, text.value.len()),
        Node::Element(element) if element.tag_name == "br" => true,
        _ => node
            .children()
            .is_some_and(|children| children.iter().any(node_has_unescaped_whitespace)),
    }
}

fn unescape_spaces_in_nodes(nodes: &mut [Node], source: &str) {
    for node in nodes {
        if let Node::Text(text) = node {
            if !text.value.contains("\\ ") {
                continue;
            }
            let alignment = align_text(&text.value, text.position.as_ref(), source);
            let bytes = text.value.as_bytes();
            let mut result = String::with_capacity(text.value.len());
            let mut index = 0usize;
            let mut changed = false;
            while index < bytes.len() {
                if bytes[index] == b'\\'
                    && index + 1 < bytes.len()
                    && bytes[index + 1] == b' '
                    && !is_escaped(alignment.as_ref(), index)
                {
                    result.push(' ');
                    index += 2;
                    changed = true;
                } else if let Some(ch) = text.value[index..].chars().next() {
                    result.push(ch);
                    index += ch.len_utf8();
                } else {
                    break;
                }
            }
            if changed {
                text.value = result;
                text.position = None;
            }
        } else if let Some(children) = node.children_mut() {
            unescape_spaces_in_nodes(children, source);
        }
    }
}

fn apply_emphasis_dots(node: &mut Node, source: &str) {
    if is_protected_hast_container(node)
        || matches!(node, Node::Element(element) if element.tag_name == "span" && has_attr(element, "dataEmphasisDots"))
    {
        return;
    }
    let Some(children) = node.children_mut() else {
        return;
    };

    if children
        .iter()
        .any(|child| matches!(child, Node::Text(text) if text.value.contains("《《")))
    {
        let taken = std::mem::take(children);
        *children = transform_emphasis_dots_siblings(taken, source);
    }

    for child in children.iter_mut() {
        apply_emphasis_dots(child, source);
    }
}

fn transform_emphasis_dots_siblings(nodes: Vec<Node>, source: &str) -> Vec<Node> {
    let alignments: Vec<Option<TextAlignment>> = nodes
        .iter()
        .map(|node| match node {
            Node::Text(text) => align_text(&text.value, text.position.as_ref(), source),
            _ => None,
        })
        .collect();

    let mut openers = Vec::new();
    let mut closers = Vec::new();

    for (node_index, node) in nodes.iter().enumerate() {
        let Node::Text(text) = node else {
            continue;
        };
        let value = &text.value;
        let open_marker = "《《";
        let close_marker = "》》";
        let open_char = '《';
        let close_char = '》';

        let mut scan = 0usize;
        while let Some(rel) = value[scan..].find(open_marker) {
            let start = scan + rel;
            let end = start + open_marker.len();
            let prev_is_open = value[..start].ends_with(open_char);
            let next_is_open = value[end..].starts_with(open_char);
            if !prev_is_open && !next_is_open {
                openers.push(DelimiterToken {
                    can_close: false,
                    can_open: true,
                    end,
                    node_index,
                    start,
                });
            }
            scan = end;
        }

        scan = 0;
        while let Some(rel) = value[scan..].find(close_marker) {
            let start = scan + rel;
            let end = start + close_marker.len();
            let prev_is_close = value[..start].ends_with(close_char);
            let next_is_close = value[end..].starts_with(close_char);
            if !prev_is_close && !next_is_close {
                closers.push(DelimiterToken {
                    can_close: true,
                    can_open: false,
                    end,
                    node_index,
                    start,
                });
            }
            scan = end;
        }
    }

    if openers.is_empty() || closers.is_empty() {
        return nodes;
    }

    let mut pairs = Vec::new();
    let mut min_node = 0usize;
    let mut min_byte = 0usize;

    for open in openers {
        if open.node_index < min_node || (open.node_index == min_node && open.start < min_byte) {
            continue;
        }
        let matched = closers.iter().copied().find(|close| {
            (close.node_index > open.node_index
                || (close.node_index == open.node_index && close.start > open.end))
                && is_valid_emphasis_dots_span(&nodes, open, *close)
        });
        if let Some(close) = matched {
            pairs.push((open, close));
            min_node = close.node_index;
            min_byte = close.end;
        }
    }

    if pairs.is_empty() {
        return nodes;
    }

    rebuild_with_pairs(&nodes, &alignments, &pairs, source, |inner| {
        Node::Element(Element {
            tag_name: "span".into(),
            properties: vec![
                (
                    "className".into(),
                    PropertyValue::SpaceSeparated(vec!["amamo-emphasis-dots".into()]),
                ),
                (
                    "dataEmphasisDots".into(),
                    PropertyValue::String(String::new()),
                ),
            ],
            children: inner,
            position: None,
        })
    })
}

fn is_valid_emphasis_dots_span(
    nodes: &[Node],
    open: DelimiterToken,
    close: DelimiterToken,
) -> bool {
    if open.node_index == close.node_index {
        let Node::Text(text) = &nodes[open.node_index] else {
            return false;
        };
        let slice = &text.value[open.end..close.start];
        return !slice.is_empty() && !slice.contains(['《', '》', '\r', '\n']);
    }

    if let Node::Text(text) = &nodes[open.node_index]
        && text.value[open.end..].contains(['《', '》', '\r', '\n'])
    {
        return false;
    }
    for node in &nodes[open.node_index + 1..close.node_index] {
        if !is_inline_bridge_node(node, false) || node_contains_forbidden_dots_char(node) {
            return false;
        }
    }
    if let Node::Text(text) = &nodes[close.node_index]
        && text.value[..close.start].contains(['《', '》', '\r', '\n'])
    {
        return false;
    }
    true
}

fn node_contains_forbidden_dots_char(node: &Node) -> bool {
    match node {
        Node::Text(text) => text.value.contains(['《', '》', '\r', '\n']),
        Node::Element(element) if element.tag_name == "br" => true,
        _ => node
            .children()
            .is_some_and(|children| children.iter().any(node_contains_forbidden_dots_char)),
    }
}

fn rebuild_with_pairs(
    nodes: &[Node],
    alignments: &[Option<TextAlignment>],
    pairs: &[(DelimiterToken, DelimiterToken)],
    source: &str,
    mut wrap: impl FnMut(Vec<Node>) -> Node,
) -> Vec<Node> {
    let mut output = Vec::with_capacity(nodes.len() + pairs.len() * 2);
    let mut cursor_node = 0usize;
    let mut cursor_byte = 0usize;

    for &(open, close) in pairs {
        push_range(
            nodes,
            alignments,
            source,
            cursor_node,
            cursor_byte,
            open.node_index,
            open.start,
            &mut output,
        );
        let mut inner = Vec::new();
        push_range(
            nodes,
            alignments,
            source,
            open.node_index,
            open.end,
            close.node_index,
            close.start,
            &mut inner,
        );
        output.push(wrap(inner));
        cursor_node = close.node_index;
        cursor_byte = close.end;
    }

    push_tail(
        nodes,
        alignments,
        source,
        cursor_node,
        cursor_byte,
        &mut output,
    );
    output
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

fn prev_char_across(nodes: &[Node], node_index: usize, byte_index: usize) -> Option<char> {
    if let Node::Text(text) = &nodes[node_index]
        && byte_index > 0
    {
        return text.value[..byte_index].chars().next_back();
    }
    let prev_node = nodes.get(node_index.checked_sub(1)?)?;
    if !is_inline_bridge_node(prev_node, false) {
        return None;
    }
    last_char_in_node(prev_node).or(Some('\u{FFFC}'))
}

fn next_char_across(nodes: &[Node], node_index: usize, byte_index: usize) -> Option<char> {
    if let Node::Text(text) = &nodes[node_index]
        && byte_index < text.value.len()
    {
        return text.value[byte_index..].chars().next();
    }
    let next_node = nodes.get(node_index + 1)?;
    if !is_inline_bridge_node(next_node, false) {
        return None;
    }
    first_char_in_node(next_node).or(Some('\u{FFFC}'))
}

fn first_char_in_node(node: &Node) -> Option<char> {
    match node {
        Node::Text(text) => text.value.chars().next(),
        _ => node
            .children()
            .and_then(|children| children.iter().find_map(first_char_in_node)),
    }
}

fn last_char_in_node(node: &Node) -> Option<char> {
    match node {
        Node::Text(text) => text.value.chars().next_back(),
        _ => node
            .children()
            .and_then(|children| children.iter().rev().find_map(last_char_in_node)),
    }
}

fn has_attr(element: &Element, expected: &str) -> bool {
    element.properties.iter().any(|(name, _)| name == expected)
}
