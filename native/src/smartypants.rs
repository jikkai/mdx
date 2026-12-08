use mdxjs::hast::Node;

use crate::config::{NativeSmartypantsConfig, SmartypantsDashes};
use crate::escape::{align_text, is_escaped, is_inline_bridge_node, is_protected_hast_container};

pub fn apply(tree: &mut Node, source: &str, config: &NativeSmartypantsConfig) {
    if !config.enabled
        || (!config.quotes && config.dashes == SmartypantsDashes::None && !config.ellipses)
    {
        return;
    }
    apply_inner(tree, source, config);
}

fn apply_inner(node: &mut Node, source: &str, config: &NativeSmartypantsConfig) {
    if is_protected_hast_container(node) {
        return;
    }
    let Some(children) = node.children_mut() else {
        return;
    };

    let len = children.len();
    for index in 0..len {
        if let Node::Text(_) = &children[index] {
            let prev_char = prev_sibling_char(children, index);
            let next_char = next_sibling_char(children, index);
            if let Node::Text(text) = &mut children[index] {
                transform_text(text, source, config, prev_char, next_char);
            }
        } else {
            apply_inner(&mut children[index], source, config);
        }
    }
}

fn transform_text(
    text: &mut mdxjs::hast::Text,
    source: &str,
    config: &NativeSmartypantsConfig,
    prev_sibling: Option<char>,
    next_sibling: Option<char>,
) {
    let value = &text.value;
    let has_target = (config.quotes && value.contains(['"', '\'']))
        || (config.dashes != SmartypantsDashes::None && value.contains("--"))
        || (config.ellipses && value.contains("..."));
    if !has_target {
        return;
    }

    let alignment = align_text(value, text.position.as_ref(), source);
    let bytes = value.as_bytes();
    let mut output = String::with_capacity(value.len() + 8);
    let mut index = 0usize;
    let mut prev_char = prev_sibling;
    let mut changed = false;

    while index < bytes.len() {
        let byte = bytes[index];

        // Ellipses: `...` -> `…`
        if config.ellipses
            && byte == b'.'
            && index + 2 < bytes.len()
            && bytes[index + 1] == b'.'
            && bytes[index + 2] == b'.'
            && !is_escaped(alignment.as_ref(), index)
            && !is_escaped(alignment.as_ref(), index + 1)
            && !is_escaped(alignment.as_ref(), index + 2)
        {
            output.push('\u{2026}');
            prev_char = Some('\u{2026}');
            index += 3;
            changed = true;
            continue;
        }

        // Dashes: `---` / `--`
        if config.dashes != SmartypantsDashes::None
            && byte == b'-'
            && index + 1 < bytes.len()
            && bytes[index + 1] == b'-'
            && !is_escaped(alignment.as_ref(), index)
            && !is_escaped(alignment.as_ref(), index + 1)
        {
            let is_triple = index + 2 < bytes.len()
                && bytes[index + 2] == b'-'
                && !is_escaped(alignment.as_ref(), index + 2);
            let replacement = match (config.dashes, is_triple) {
                (SmartypantsDashes::Oldschool, true) | (SmartypantsDashes::Inverted, false) => {
                    '\u{2014}' // em-dash —
                }
                (SmartypantsDashes::Oldschool, false) | (SmartypantsDashes::Inverted, true) => {
                    '\u{2013}' // en-dash –
                }
                (SmartypantsDashes::None, _) => '-',
            };
            output.push(replacement);
            prev_char = Some(replacement);
            index += if is_triple { 3 } else { 2 };
            changed = true;
            continue;
        }

        // Quotes: `"` and `'`
        if config.quotes
            && (byte == b'"' || byte == b'\'')
            && !is_escaped(alignment.as_ref(), index)
        {
            let rest = &value[index + 1..];
            let next_char = rest.chars().next().or(next_sibling);
            let replacement = if byte == b'"' {
                if is_opening_quote_context(prev_char, next_char) {
                    '\u{201c}' // “
                } else {
                    '\u{201d}' // ”
                }
            } else if is_decade_apostrophe(prev_char, rest) {
                '\u{2019}' // ’90s
            } else if is_opening_quote_context(prev_char, next_char) {
                '\u{2018}' // ‘
            } else {
                '\u{2019}' // ’
            };
            output.push(replacement);
            prev_char = Some(replacement);
            index += 1;
            changed = true;
            continue;
        }

        if let Some(ch) = value[index..].chars().next() {
            output.push(ch);
            prev_char = Some(ch);
            index += ch.len_utf8();
        } else {
            break;
        }
    }

    if changed {
        text.value = output;
        text.position = None;
    }
}

fn is_opening_quote_context(prev_char: Option<char>, next_char: Option<char>) -> bool {
    let prev_allows_open = prev_char.is_none_or(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                '(' | '['
                    | '{'
                    | '<'
                    | '\u{2013}'
                    | '\u{2014}'
                    | '\u{2018}'
                    | '\u{201c}'
                    | '「'
                    | '『'
                    | '（'
                    | '【'
                    | '《'
                    | '〈'
            )
    });
    prev_allows_open && next_char.is_some_and(|ch| !ch.is_whitespace())
}

fn is_decade_apostrophe(prev_char: Option<char>, after_quote: &str) -> bool {
    let prev_allows_open =
        prev_char.is_none_or(|ch| ch.is_whitespace() || matches!(ch, '(' | '[' | '{'));
    if !prev_allows_open {
        return false;
    }
    let bytes = after_quote.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes
            .get(2)
            .is_none_or(|b| *b == b's' || !b.is_ascii_alphanumeric())
}

fn prev_sibling_char(nodes: &[Node], index: usize) -> Option<char> {
    let prev = nodes.get(index.checked_sub(1)?)?;
    if !is_inline_bridge_node(prev, false) {
        return None;
    }
    last_char(prev).or(Some('a'))
}

fn next_sibling_char(nodes: &[Node], index: usize) -> Option<char> {
    let next = nodes.get(index + 1)?;
    if !is_inline_bridge_node(next, false) {
        return None;
    }
    first_char(next).or(Some('a'))
}

fn first_char(node: &Node) -> Option<char> {
    match node {
        Node::Text(text) => text.value.chars().next(),
        _ => node
            .children()
            .and_then(|children| children.iter().find_map(first_char)),
    }
}

fn last_char(node: &Node) -> Option<char> {
    match node {
        Node::Text(text) => text.value.chars().next_back(),
        _ => node
            .children()
            .and_then(|children| children.iter().rev().find_map(last_char)),
    }
}
