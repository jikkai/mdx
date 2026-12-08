use markdown::unist::{Point, Position};
use mdxjs::hast::{Element, Node, PropertyValue, Text};

#[derive(Debug)]
pub struct TextAlignment {
    pub escaped: Vec<bool>,
    pub raw_offsets: Vec<usize>,
}

impl TextAlignment {
    pub fn is_escaped(&self, byte_index: usize) -> bool {
        self.escaped.get(byte_index).copied().unwrap_or(false)
    }
}

pub fn is_escaped(alignment: Option<&TextAlignment>, byte_index: usize) -> bool {
    alignment.is_some_and(|alignment| alignment.is_escaped(byte_index))
}

pub fn align_text(value: &str, position: Option<&Position>, source: &str) -> Option<TextAlignment> {
    let position = position?;
    let mut start = position.start.offset;
    let end = position.end.offset;
    if start > end
        || end > source.len()
        || !source.is_char_boundary(start)
        || !source.is_char_boundary(end)
    {
        return None;
    }
    // `markdown-rs` starts a Text node's position at `CharacterEscapeValue`, one byte after a
    // leading backslash (`CharacterEscapeMarker`). Include that leading backslash when an odd run
    // of backslashes immediately precedes an ASCII punctuation byte at `start`.
    if start > 0
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_punctuation)
        && source.as_bytes()[start - 1] == b'\\'
    {
        let backslashes = source.as_bytes()[..start]
            .iter()
            .rev()
            .take_while(|&&byte| byte == b'\\')
            .count();
        if backslashes % 2 == 1 {
            start -= 1;
        }
    }
    let raw = &source[start..end];
    if raw == value {
        return None;
    }

    let raw_bytes = raw.as_bytes();
    let val_bytes = value.as_bytes();
    let mut escaped = vec![false; val_bytes.len()];
    let mut raw_offsets = vec![end; val_bytes.len() + 1];
    let mut ri = 0usize;
    let mut vi = 0usize;

    while vi < val_bytes.len() && ri < raw_bytes.len() {
        // CommonMark backslash escape for ASCII punctuation.
        if raw_bytes[ri] == b'\\'
            && ri + 1 < raw_bytes.len()
            && raw_bytes[ri + 1].is_ascii_punctuation()
            && val_bytes[vi] == raw_bytes[ri + 1]
        {
            escaped[vi] = true;
            raw_offsets[vi] = start + ri;
            ri += 2;
            vi += 1;
            continue;
        }

        // CommonMark HTML character reference (&name;, &#123;, &#x1f;).
        if raw_bytes[ri] == b'&'
            && let Some((decoded, consumed)) = decode_entity(&raw[ri..])
            && value[vi..].starts_with(&decoded)
        {
            for offset in 0..decoded.len() {
                escaped[vi + offset] = true;
                raw_offsets[vi + offset] = start + ri;
            }
            ri += consumed;
            vi += decoded.len();
            continue;
        }

        // Soft line breaks (including CRLF, trailing spaces, blockquote `>` markers, and indent).
        if val_bytes[vi] == b'\n' {
            let mut probe = ri;
            while probe < raw_bytes.len() && matches!(raw_bytes[probe], b' ' | b'\t') {
                probe += 1;
            }
            if probe < raw_bytes.len() && matches!(raw_bytes[probe], b'\r' | b'\n') {
                raw_offsets[vi] = start + ri;
                if raw_bytes[probe] == b'\r' {
                    probe += 1;
                    if probe < raw_bytes.len() && raw_bytes[probe] == b'\n' {
                        probe += 1;
                    }
                } else {
                    probe += 1;
                }
                probe = skip_continuation_prefix(raw_bytes, probe);
                ri = probe;
                vi += 1;
                continue;
            }
        }

        // Exact UTF-8 character match.
        if let (Some(rc), Some(vc)) = (raw[ri..].chars().next(), value[vi..].chars().next())
            && rc == vc
        {
            let len = vc.len_utf8();
            for offset in 0..len {
                raw_offsets[vi + offset] = start + ri + offset;
            }
            ri += len;
            vi += len;
            continue;
        }

        // Fallback: skip raw whitespace/CR that CommonMark trimmed before a line break.
        if matches!(raw_bytes[ri], b' ' | b'\t' | b'\r') {
            ri += 1;
            continue;
        }

        // Final resync safeguard so alignment always terminates cleanly.
        if let Some(rc) = raw[ri..].chars().next() {
            ri += rc.len_utf8();
        } else {
            break;
        }
    }

    if vi < val_bytes.len() {
        for slot in &mut raw_offsets[vi..val_bytes.len()] {
            *slot = start + ri.min(raw_bytes.len());
        }
    }
    raw_offsets[val_bytes.len()] = end;

    Some(TextAlignment {
        escaped,
        raw_offsets,
    })
}

fn skip_continuation_prefix(raw_bytes: &[u8], mut index: usize) -> usize {
    loop {
        while index < raw_bytes.len() && matches!(raw_bytes[index], b' ' | b'\t') {
            index += 1;
        }
        if index < raw_bytes.len() && raw_bytes[index] == b'>' {
            index += 1;
            if index < raw_bytes.len() && matches!(raw_bytes[index], b' ' | b'\t') {
                index += 1;
            }
            continue;
        }
        break;
    }
    index
}

fn decode_entity(slice: &str) -> Option<(String, usize)> {
    let limit = slice.len().min(36);
    let semi = slice[..limit].find(';')?;
    if semi < 2 {
        return None;
    }
    let body = &slice[1..semi];
    let decoded = if let Some(rest) = body.strip_prefix('#') {
        if let Some(hex) = rest.strip_prefix(['x', 'X']) {
            if hex.is_empty() || hex.len() > 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            markdown::decode_numeric(hex, 16)
        } else {
            if rest.is_empty() || rest.len() > 7 || !rest.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            markdown::decode_numeric(rest, 10)
        }
    } else {
        if !body.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        markdown::decode_named(body, true)?
    };
    Some((decoded, semi + 1))
}

pub fn slice_position(
    position: Option<&Position>,
    value: &str,
    byte_start: usize,
    byte_end: usize,
    source: &str,
    alignment: Option<&TextAlignment>,
) -> Option<Position> {
    let position = position?;
    if byte_start > byte_end || byte_end > value.len() {
        return None;
    }
    let (raw_start, raw_end) = if let Some(alignment) = alignment {
        (
            alignment.raw_offsets.get(byte_start).copied()?,
            alignment.raw_offsets.get(byte_end).copied()?,
        )
    } else {
        let start = position.start.offset.checked_add(byte_start)?;
        let end = position.start.offset.checked_add(byte_end)?;
        if end > position.end.offset || end > source.len() {
            return None;
        }
        (start, end)
    };
    if raw_start > raw_end || raw_end > source.len() {
        return None;
    }
    Some(Position {
        start: Point {
            line: position.start.line,
            column: position.start.column,
            offset: raw_start,
        },
        end: Point {
            line: position.end.line,
            column: position.end.column,
            offset: raw_end,
        },
    })
}

pub fn slice_hast_text(
    text: &Text,
    byte_start: usize,
    byte_end: usize,
    source: &str,
    alignment: Option<&TextAlignment>,
) -> Text {
    Text {
        value: text.value[byte_start..byte_end].to_owned(),
        position: slice_position(
            text.position.as_ref(),
            &text.value,
            byte_start,
            byte_end,
            source,
            alignment,
        ),
    }
}

pub fn slice_mdast_text(
    text: &markdown::mdast::Text,
    byte_start: usize,
    byte_end: usize,
    source: &str,
    alignment: Option<&TextAlignment>,
) -> markdown::mdast::Text {
    markdown::mdast::Text {
        value: text.value[byte_start..byte_end].to_owned(),
        position: slice_position(
            text.position.as_ref(),
            &text.value,
            byte_start,
            byte_end,
            source,
            alignment,
        ),
    }
}

pub fn is_protected_hast_container(node: &Node) -> bool {
    match node {
        Node::Element(element) => {
            matches!(
                element.tag_name.as_str(),
                "code" | "pre" | "script" | "style" | "svg" | "rt"
            ) || has_class(element, "amamo-math")
                || is_autolink_element(element)
        }
        Node::MdxJsxElement(element) => matches!(
            element.name.as_deref(),
            Some("code" | "pre" | "script" | "style" | "svg" | "rt")
        ),
        _ => false,
    }
}

pub fn has_class(element: &Element, expected: &str) -> bool {
    element.properties.iter().any(|(name, value)| {
        name == "className"
            && match value {
                PropertyValue::SpaceSeparated(classes) => {
                    classes.iter().any(|class| class == expected)
                }
                PropertyValue::String(classes) => {
                    classes.split_whitespace().any(|class| class == expected)
                }
                _ => false,
            }
    })
}

pub fn is_autolink_element(element: &Element) -> bool {
    if element.tag_name != "a" {
        return false;
    }
    let [Node::Text(label)] = element.children.as_slice() else {
        return false;
    };
    let Some(href) = element.properties.iter().find_map(|(name, value)| {
        if name == "href"
            && let PropertyValue::String(href) = value
        {
            Some(href.as_str())
        } else {
            None
        }
    }) else {
        return false;
    };
    matches!(
        href.strip_suffix(&label.value),
        Some("" | "http://" | "https://" | "mailto:")
    )
}

pub fn is_inline_bridge_node(node: &Node, allow_breaks: bool) -> bool {
    match node {
        Node::Text(_) | Node::MdxExpression(_) => true,
        Node::Element(element) => {
            if element.tag_name == "br" {
                return allow_breaks;
            }
            matches!(
                element.tag_name.as_str(),
                "a" | "abbr"
                    | "b"
                    | "bdi"
                    | "bdo"
                    | "cite"
                    | "code"
                    | "data"
                    | "del"
                    | "dfn"
                    | "em"
                    | "i"
                    | "img"
                    | "ins"
                    | "kbd"
                    | "mark"
                    | "q"
                    | "rp"
                    | "rt"
                    | "ruby"
                    | "s"
                    | "samp"
                    | "small"
                    | "span"
                    | "strong"
                    | "sub"
                    | "sup"
                    | "time"
                    | "u"
                    | "var"
                    | "wbr"
            )
        }
        Node::MdxJsxElement(element) => !contains_block_element(&element.children),
        _ => false,
    }
}

fn contains_block_element(children: &[Node]) -> bool {
    children.iter().any(|child| match child {
        Node::Element(element) => matches!(
            element.tag_name.as_str(),
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "details"
                | "div"
                | "dl"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "hr"
                | "li"
                | "main"
                | "nav"
                | "ol"
                | "p"
                | "pre"
                | "section"
                | "table"
                | "ul"
        ),
        Node::MdxJsxElement(element) => contains_block_element(&element.children),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use markdown::unist::{Point, Position};

    use super::{align_text, is_escaped, slice_position};

    fn pos(start: usize, end: usize) -> Position {
        Position {
            start: Point {
                line: 1,
                column: 1,
                offset: start,
            },
            end: Point {
                line: 1,
                column: end + 1,
                offset: end,
            },
        }
    }

    #[test]
    fn detects_backslash_and_entity_escapes_and_preserves_sub_slices() {
        let source = r"a \==b== and &#61;=c==";
        let value = "a ==b== and ==c==";
        let p = pos(0, source.len());
        let alignment = align_text(value, Some(&p), source).unwrap();

        assert!(is_escaped(Some(&alignment), 2));
        assert!(!is_escaped(Some(&alignment), 3));
        assert!(is_escaped(Some(&alignment), 12));
        assert!(!is_escaped(Some(&alignment), 13));

        let sub = slice_position(Some(&p), value, 2, 7, source, Some(&alignment)).unwrap();
        assert_eq!(&source[sub.start.offset..sub.end.offset], r"\==b==");

        let sub2 = slice_position(Some(&p), value, 12, 17, source, Some(&alignment)).unwrap();
        assert_eq!(&source[sub2.start.offset..sub2.end.offset], "&#61;=c==");
    }

    #[test]
    fn fast_path_returns_none_when_raw_equals_value() {
        let source = "hello ==world==";
        let p = pos(0, source.len());
        assert!(align_text(source, Some(&p), source).is_none());
    }

    #[test]
    fn detects_leading_backslash_escape_when_position_starts_at_escaped_value() {
        let source = r"\:::note";
        // Simulates markdown-rs setting Text.position.start after the leading `\`.
        let p = pos(1, source.len());
        let alignment = align_text(":::note", Some(&p), source).unwrap();
        assert!(is_escaped(Some(&alignment), 0));
        assert!(!is_escaped(Some(&alignment), 1));
    }
}
