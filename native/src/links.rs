use mdxjs::hast::{Element, Node, PropertyValue};

use crate::config::NativeExternalLinksConfig;

pub fn apply_external_links(tree: &mut Node, config: &NativeExternalLinksConfig) {
    if !config.enabled {
        return;
    }
    apply_inner(tree, config);
}

fn apply_inner(node: &mut Node, config: &NativeExternalLinksConfig) {
    if let Node::Element(element) = node
        && element.tag_name == "a"
        && is_external_link(element, &config.protocols)
    {
        if !config.target.is_empty() && !element.properties.iter().any(|(name, _)| name == "target")
        {
            element.properties.push((
                "target".into(),
                PropertyValue::String(config.target.clone()),
            ));
        }
        if !config.rel.is_empty() {
            merge_rel_property(element, &config.rel);
        }
    }

    if let Some(children) = node.children_mut() {
        for child in children {
            apply_inner(child, config);
        }
    }
}

fn is_external_link(element: &Element, protocols: &[String]) -> bool {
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

    if href.starts_with("//") {
        return true;
    }
    let Some((scheme, _)) = href.split_once(':') else {
        return false;
    };
    if scheme.is_empty() || scheme.contains(['/', '?', '#']) {
        return false;
    }
    protocols
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(scheme))
}

fn merge_rel_property(element: &mut Element, additions: &[String]) {
    if let Some((_, existing)) = element
        .properties
        .iter_mut()
        .find(|(name, _)| name == "rel")
    {
        let mut tokens: Vec<String> = match existing {
            PropertyValue::SpaceSeparated(values) | PropertyValue::CommaSeparated(values) => {
                values.clone()
            }
            PropertyValue::String(value) => value.split_whitespace().map(str::to_owned).collect(),
            PropertyValue::Boolean(_) => Vec::new(),
        };
        for addition in additions {
            if !tokens
                .iter()
                .any(|token| token.eq_ignore_ascii_case(addition))
            {
                tokens.push(addition.clone());
            }
        }
        *existing = PropertyValue::SpaceSeparated(tokens);
    } else {
        element.properties.push((
            "rel".into(),
            PropertyValue::SpaceSeparated(additions.to_vec()),
        ));
    }
}
