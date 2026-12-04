use markdown::mdast::{
    AttributeContent, AttributeValue, MdxJsxAttribute, MdxJsxTextElement, Node, Text,
};
use markdown::unist::Position;

pub fn apply(node: &mut Node, lang: Option<&str>) {
    let tag = match node {
        Node::Link(link)
            if matches!(link.children.as_slice(), [Node::Text(label)]
            if matches!(link.url.strip_suffix(&label.value), Some("" | "http://" | "mailto:"))) =>
        {
            return;
        }
        Node::MdxJsxTextElement(element) => element.name.as_deref(),
        Node::MdxJsxFlowElement(element) => element.name.as_deref(),
        _ => None,
    };
    if matches!(
        tag,
        Some("code" | "pre" | "ruby" | "rt" | "script" | "style")
    ) {
        return;
    }
    let Some(children) = node.children_mut() else {
        return;
    };
    for child in &mut *children {
        apply(child, lang);
    }
    if !children
        .iter()
        .any(|child| matches!(child, Node::Text(text) if text.value.contains('｜')))
    {
        return;
    }
    for child in std::mem::take(children) {
        let Node::Text(text) = &child else {
            children.push(child);
            continue;
        };
        let value = &text.value;
        let mut consumed = 0;
        let mut markers = value.match_indices('｜').peekable();
        while let Some((start, bar)) = markers.next() {
            let end = markers.peek().map_or(value.len(), |(index, _)| *index);
            let candidate = &value[start + bar.len()..end];
            let Some((base, after_base)) = candidate.split_once('《') else {
                continue;
            };
            let Some((reading, tail)) = after_base.split_once('》') else {
                continue;
            };
            if base.is_empty()
                || reading.is_empty()
                || base.contains(['》', '\r', '\n'])
                || reading.contains(['《', '\r', '\n'])
            {
                continue;
            }
            if start > consumed {
                children.push(text_node(&value[consumed..start]));
            }
            // A zero-width source span keeps generated JSX distinct from its Markdown parent and unpositioned footnote links.
            let position = text.position.as_ref().map(|pos| Position {
                start: pos.start.clone(),
                end: pos.start.clone(),
            });
            let rt = element("rt", vec![text_node(reading)], vec![], position.clone());
            let attributes = lang
                .map(|lang| {
                    AttributeContent::Property(MdxJsxAttribute {
                        name: "lang".into(),
                        value: Some(AttributeValue::Literal(lang.into())),
                    })
                })
                .into_iter()
                .collect();
            children.push(element(
                "ruby",
                vec![text_node(base), rt],
                attributes,
                position,
            ));
            consumed = end - tail.len();
        }
        if consumed == 0 {
            children.push(child);
        } else if consumed < value.len() {
            children.push(text_node(&value[consumed..]));
        }
    }
}

fn text_node(value: &str) -> Node {
    Node::Text(Text {
        value: value.into(),
        position: None,
    })
}

fn element(
    name: &str,
    children: Vec<Node>,
    attributes: Vec<AttributeContent>,
    position: Option<Position>,
) -> Node {
    Node::MdxJsxTextElement(MdxJsxTextElement {
        name: Some(name.into()),
        children,
        attributes,
        position,
    })
}
