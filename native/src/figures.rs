use mdxjs::hast::{Element, Node, PropertyValue, Text};

use crate::config::{FigureCaption, NativeFiguresConfig};
use crate::escape::is_protected_hast_container;

pub fn apply(tree: &mut Node, config: &NativeFiguresConfig) {
    if !config.enabled {
        return;
    }
    apply_inner(tree, config.caption);
}

fn apply_inner(node: &mut Node, caption_mode: FigureCaption) {
    if is_protected_hast_container(node)
        || matches!(node, Node::Element(element) if element.tag_name == "figure")
    {
        return;
    }

    if let Node::Element(paragraph) = node
        && paragraph.tag_name == "p"
        && let Some(figure) = try_convert_paragraph(paragraph, caption_mode)
    {
        *node = figure;
        return;
    }

    if let Some(children) = node.children_mut() {
        for child in children {
            apply_inner(child, caption_mode);
        }
    }
}

fn try_convert_paragraph(paragraph: &Element, caption_mode: FigureCaption) -> Option<Node> {
    let mut non_ws = paragraph
        .children
        .iter()
        .filter(|child| !is_whitespace_text(child));
    let sole = non_ws.next()?;
    if non_ws.next().is_some() {
        return None;
    }

    let img = match sole {
        Node::Element(element) if element.tag_name == "img" => element,
        Node::Element(link) if link.tag_name == "a" => {
            let mut inner = link
                .children
                .iter()
                .filter(|child| !is_whitespace_text(child));
            let Node::Element(img) = inner.next()? else {
                return None;
            };
            if inner.next().is_some() || img.tag_name != "img" {
                return None;
            }
            img
        }
        _ => return None,
    };

    let title = string_property(img, "title")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let alt = string_property(img, "alt")
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let caption = match caption_mode {
        FigureCaption::TitleOrAlt => title.or(alt),
        FigureCaption::Title => title,
        FigureCaption::Alt => alt,
    }?;

    Some(Node::Element(Element {
        tag_name: "figure".into(),
        properties: Vec::new(),
        children: vec![
            sole.clone(),
            Node::Element(Element {
                tag_name: "figcaption".into(),
                properties: Vec::new(),
                children: vec![Node::Text(Text {
                    value: caption.to_owned(),
                    position: None,
                })],
                position: None,
            }),
        ],
        position: None,
    }))
}

fn string_property<'a>(element: &'a Element, expected: &str) -> Option<&'a str> {
    element.properties.iter().find_map(|(name, value)| {
        if name == expected
            && let PropertyValue::String(value) = value
        {
            Some(value.as_str())
        } else {
            None
        }
    })
}

fn is_whitespace_text(node: &Node) -> bool {
    matches!(node, Node::Text(text) if text.value.chars().all(char::is_whitespace))
}
