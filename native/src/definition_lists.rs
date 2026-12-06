use mdxjs::hast::{Element, Node, Text};

#[derive(Debug)]
struct LogicalLine {
    is_definition: bool,
    is_indented: bool,
    nodes: Vec<Node>,
}

#[derive(Debug)]
struct DefinitionGroup {
    definitions: Vec<Vec<Node>>,
    terms: Vec<Vec<Node>>,
}

pub fn apply(node: &mut Node, source: &str, hard_breaks: bool) {
    if is_ignored_container(node) {
        return;
    }

    let Some(children) = node.children_mut() else {
        return;
    };

    for child in &mut *children {
        apply(child, source, hard_breaks);
    }

    if !children.iter().any(is_paragraph) {
        return;
    }

    let old_children = std::mem::take(children);
    for child in old_children {
        let Node::Element(paragraph) = child else {
            children.push(child);
            continue;
        };
        if paragraph.tag_name != "p" {
            children.push(Node::Element(paragraph));
            continue;
        }

        let lines = split_paragraph_lines(&paragraph, source);
        let has_definition = lines.iter().any(|line| line.is_definition);
        if !has_definition {
            children.push(Node::Element(paragraph));
            continue;
        }

        if lines.first().is_some_and(|line| line.is_definition) {
            if attach_loose_definitions(children, lines, hard_breaks) {
                continue;
            }
            children.push(Node::Element(paragraph));
            continue;
        }

        let groups = group_tight_lines(lines, hard_breaks);
        if groups.is_empty() {
            children.push(Node::Element(paragraph));
            continue;
        }
        children.push(build_definition_list(groups));
    }
}

fn is_ignored_container(node: &Node) -> bool {
    let tag = match node {
        Node::Element(element) => Some(element.tag_name.as_str()),
        Node::MdxJsxElement(element) => element.name.as_deref(),
        _ => None,
    };
    matches!(tag, Some("code" | "pre" | "script" | "style"))
}

fn is_paragraph(node: &Node) -> bool {
    matches!(node, Node::Element(element) if element.tag_name == "p")
}

fn is_whitespace_text(node: &Node) -> bool {
    matches!(node, Node::Text(text) if text.value.chars().all(char::is_whitespace))
}

fn split_paragraph_lines(paragraph: &Element, source: &str) -> Vec<LogicalLine> {
    let mut raw_groups: Vec<Vec<Node>> = vec![Vec::new()];
    let mut just_saw_break = false;

    for child in &paragraph.children {
        if matches!(child, Node::Element(element) if element.tag_name == "br") {
            raw_groups.push(Vec::new());
            just_saw_break = true;
            continue;
        }

        if let Node::Text(text) = child {
            let mut value = text.value.as_str();
            if just_saw_break {
                value = value
                    .strip_prefix("\r\n")
                    .or_else(|| value.strip_prefix('\n'))
                    .or_else(|| value.strip_prefix('\r'))
                    .unwrap_or(value);
                just_saw_break = false;
            }
            if value.is_empty() {
                continue;
            }
            if value.contains(['\n', '\r']) {
                let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
                let mut parts = normalized.split('\n');
                if let Some(first) = parts.next()
                    && !first.is_empty()
                {
                    raw_groups
                        .last_mut()
                        .expect("at least one line")
                        .push(text_node(first));
                }
                for part in parts {
                    raw_groups.push(Vec::new());
                    if !part.is_empty() {
                        raw_groups
                            .last_mut()
                            .expect("at least one line")
                            .push(text_node(part));
                    }
                }
            } else {
                raw_groups
                    .last_mut()
                    .expect("at least one line")
                    .push(text_node(value));
            }
            continue;
        }

        just_saw_break = false;
        raw_groups
            .last_mut()
            .expect("at least one line")
            .push(child.clone());
    }

    let source_indents = paragraph_line_indents(paragraph, source);
    let base_indent = source_indents.first().copied().unwrap_or(0);
    let align_indents = source_indents.len() == raw_groups.len();

    raw_groups
        .into_iter()
        .enumerate()
        .map(|(index, mut nodes)| {
            let is_indented = align_indents
                && index > 0
                && source_indents.get(index).copied().unwrap_or(0) > base_indent;
            let is_definition = strip_definition_prefix(&mut nodes);
            LogicalLine {
                is_definition,
                is_indented,
                nodes,
            }
        })
        .collect()
}

fn paragraph_line_indents(paragraph: &Element, source: &str) -> Vec<usize> {
    let Some(position) = paragraph.position.as_ref() else {
        return Vec::new();
    };
    let start = position.start.offset.min(source.len());
    let end = position.end.offset.min(source.len());
    if start > end || !source.is_char_boundary(start) || !source.is_char_boundary(end) {
        return Vec::new();
    }
    let line_start = source[..start].rfind('\n').map_or(0, |index| index + 1);
    source[line_start..end]
        .split('\n')
        .map(measure_content_indent)
        .collect()
}

fn measure_content_indent(line: &str) -> usize {
    let mut rest = line.trim_end_matches('\r');
    while let Some(after_space) = rest.trim_start_matches([' ', '\t']).strip_prefix('>') {
        rest = after_space;
    }
    rest.bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .map(|byte| if byte == b'\t' { 4 } else { 1 })
        .sum()
}

fn strip_definition_prefix(nodes: &mut Vec<Node>) -> bool {
    let is_single = nodes.len() == 1;
    let Some(Node::Text(first)) = nodes.first_mut() else {
        return false;
    };
    let Some(after_colon) = first.value.strip_prefix(':') else {
        return false;
    };
    if !after_colon.starts_with([' ', '\t']) {
        return false;
    }
    let stripped = after_colon.trim_start_matches([' ', '\t']);
    if stripped.is_empty() && is_single {
        return false;
    }
    if stripped.is_empty() {
        nodes.remove(0);
    } else {
        first.value = stripped.to_owned();
    }
    true
}

fn group_tight_lines(lines: Vec<LogicalLine>, hard_breaks: bool) -> Vec<DefinitionGroup> {
    let mut groups = Vec::new();
    let mut terms: Vec<Vec<Node>> = Vec::new();
    let mut definitions: Vec<Vec<Node>> = Vec::new();
    let mut in_definitions = false;

    for index in 0..lines.len() {
        let has_later_def = lines[index + 1..].iter().any(|line| line.is_definition);
        let line = &lines[index];
        if line.nodes.is_empty() {
            continue;
        }
        if line.is_definition {
            definitions.push(line.nodes.clone());
            in_definitions = true;
            continue;
        }
        if !in_definitions {
            terms.push(line.nodes.clone());
            continue;
        }
        if !line.is_indented && has_later_def {
            groups.push(DefinitionGroup {
                definitions: std::mem::take(&mut definitions),
                terms: std::mem::take(&mut terms),
            });
            terms.push(line.nodes.clone());
            in_definitions = false;
        } else if let Some(last_definition) = definitions.last_mut() {
            append_continuation(last_definition, &line.nodes, hard_breaks);
        }
    }

    if !terms.is_empty() && !definitions.is_empty() {
        groups.push(DefinitionGroup { definitions, terms });
    }

    groups
}

fn attach_loose_definitions(
    siblings: &mut Vec<Node>,
    lines: Vec<LogicalLine>,
    hard_breaks: bool,
) -> bool {
    let Some(previous_index) = siblings
        .iter()
        .rposition(|sibling| !is_whitespace_text(sibling))
    else {
        return false;
    };

    let (leading_defs, trailing_groups) = split_loose_lines(lines, hard_breaks);
    if leading_defs.is_empty() {
        return false;
    }

    match &siblings[previous_index] {
        Node::Element(element) if element.tag_name == "dl" => {
            siblings.truncate(previous_index + 1);
            let Some(Node::Element(dl)) = siblings.last_mut() else {
                return false;
            };
            if let Some(Node::Element(group_div)) = dl.children.last_mut()
                && group_div.tag_name == "div"
            {
                for definition in leading_defs {
                    group_div.children.push(element_node("dd", definition));
                }
            } else {
                for definition in leading_defs {
                    dl.children.push(element_node("dd", definition));
                }
            }
            for group in trailing_groups {
                dl.children.push(build_group_div(group));
            }
            true
        }
        Node::Element(element) if element.tag_name == "p" => {
            let previous = siblings.remove(previous_index);
            siblings.truncate(previous_index);
            let Node::Element(term_paragraph) = previous else {
                return false;
            };
            let terms = split_paragraph_lines(&term_paragraph, "")
                .into_iter()
                .filter(|line| !line.nodes.is_empty())
                .map(|line| line.nodes)
                .collect::<Vec<_>>();
            if terms.is_empty() {
                siblings.push(Node::Element(term_paragraph));
                return false;
            }
            let mut groups = Vec::with_capacity(1 + trailing_groups.len());
            groups.push(DefinitionGroup {
                definitions: leading_defs,
                terms,
            });
            groups.extend(trailing_groups);
            siblings.push(build_definition_list(groups));
            true
        }
        _ => false,
    }
}

fn split_loose_lines(
    lines: Vec<LogicalLine>,
    hard_breaks: bool,
) -> (Vec<Vec<Node>>, Vec<DefinitionGroup>) {
    let mut leading_defs: Vec<Vec<Node>> = Vec::new();
    let mut split_at = None;

    for index in 0..lines.len() {
        let has_later_def = lines[index + 1..].iter().any(|line| line.is_definition);
        let line = &lines[index];
        if line.nodes.is_empty() {
            continue;
        }
        if line.is_definition {
            leading_defs.push(line.nodes.clone());
            continue;
        }
        if !line.is_indented && has_later_def {
            split_at = Some(index);
            break;
        }
        if let Some(last_definition) = leading_defs.last_mut() {
            append_continuation(last_definition, &line.nodes, hard_breaks);
        }
    }

    let trailing_groups = split_at.map_or_else(Vec::new, |start| {
        group_tight_lines(lines.into_iter().skip(start).collect(), hard_breaks)
    });
    (leading_defs, trailing_groups)
}

fn append_continuation(target: &mut Vec<Node>, continuation: &[Node], hard_breaks: bool) {
    if hard_breaks {
        target.push(element_node("br", Vec::new()));
    } else {
        target.push(text_node("\n"));
    }
    target.extend(continuation.iter().cloned());
}

fn build_definition_list(groups: Vec<DefinitionGroup>) -> Node {
    let children = groups.into_iter().map(build_group_div).collect();
    element_node("dl", children)
}

fn build_group_div(group: DefinitionGroup) -> Node {
    let mut children = Vec::with_capacity(group.terms.len() + group.definitions.len());
    for term in group.terms {
        children.push(element_node("dt", term));
    }
    for definition in group.definitions {
        children.push(element_node("dd", definition));
    }
    element_node("div", children)
}

fn element_node(tag_name: &str, children: Vec<Node>) -> Node {
    Node::Element(Element {
        tag_name: tag_name.into(),
        properties: Vec::new(),
        children,
        position: None,
    })
}

fn text_node(value: &str) -> Node {
    Node::Text(Text {
        value: value.into(),
        position: None,
    })
}
