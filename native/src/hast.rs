use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};

use markdown::mdast::{
    AttributeContent, AttributeValue, AttributeValueExpression, MdxJsxAttribute,
};
use mdxjs::hast::{Element, MdxExpression, MdxJsxElement, MdxjsEsm, Node, PropertyValue, Text};
use serde::Deserialize;
use swc_core::common::{BytePos, DUMMY_SP, Span};

use crate::Diagnostic;
use crate::config::{MediaMissing, NativeMediaConfig};
use crate::static_jsx::{CompiledStaticSubtree, compile_static_hast};

#[derive(Debug, Default)]
pub struct MediaRewrite {
    pub dependencies: Vec<PathBuf>,
    pub missing_dependencies: Vec<PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
    pub synthetic_jsx_spans: Vec<Span>,
}

/// Batch-scoped shared state for media path resolution: pre-normalized and pre-canonicalized
/// project root plus a thread-safe canonicalization cache shared across worker threads.
pub struct MediaBatchCache {
    pub canonical_root: PathBuf,
    canonicalize_cache: RwLock<HashMap<PathBuf, Option<PathBuf>>>,
    pub normalized_root: PathBuf,
}

impl MediaBatchCache {
    pub fn new(root: &Path) -> Self {
        let normalized_root = normalize_path(root);
        let canonical_root =
            fs::canonicalize(&normalized_root).unwrap_or_else(|_| normalized_root.clone());
        Self {
            canonical_root,
            canonicalize_cache: RwLock::new(HashMap::new()),
            normalized_root,
        }
    }

    fn canonicalize(&self, target: &Path) -> Option<PathBuf> {
        if let Ok(cache) = self.canonicalize_cache.read()
            && let Some(entry) = cache.get(target)
        {
            return entry.clone();
        }
        let resolved = fs::canonicalize(target).ok();
        if let Ok(mut cache) = self.canonicalize_cache.write() {
            cache.insert(target.to_path_buf(), resolved.clone());
        }
        resolved
    }
}

struct MediaContext<'a> {
    bindings: HashMap<String, String>,
    cache: &'a MediaBatchCache,
    config: &'a NativeMediaConfig,
    dependencies: Vec<PathBuf>,
    missing_dependencies: Vec<PathBuf>,
    diagnostics: Vec<Diagnostic>,
    file: &'a Path,
    imports: Vec<(String, String)>,
    synthetic_jsx_spans: Vec<Span>,
}

#[derive(Debug)]
pub struct HighlightReplacement {
    pub block_id: usize,
    pub document_id: String,
    pub node: Node,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HighlightMapping {
    pub block_id: usize,
    pub document_id: String,
    pub hast_index: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HighlightWire {
    block_id: usize,
    document_id: String,
    hast: HastWire,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum WirePropValue {
    Bool(bool),
    String(String),
    Array(Vec<String>),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum HastWire {
    #[serde(rename = "root")]
    Root { children: Vec<HastWire> },
    #[serde(rename = "element", rename_all = "camelCase")]
    Element {
        children: Vec<HastWire>,
        properties: BTreeMap<String, WirePropValue>,
        tag_name: String,
    },
    #[serde(rename = "text")]
    Text { value: String },
}

fn decode_wire_root(hast: HastWire) -> Result<Node, Vec<Diagnostic>> {
    let HastWire::Root { mut children } = hast else {
        return Err(vec![Diagnostic::error(
            "AMAMO_SHIKI_INVALID_HAST",
            None,
            "Highlighted HAST must have a root node",
        )]);
    };
    if children.len() != 1 {
        return Err(vec![Diagnostic::error(
            "AMAMO_SHIKI_INVALID_HAST",
            None,
            "Highlighted HAST root must contain one pre element",
        )]);
    }
    let node = wire_node(children.pop().expect("length checked"))?;
    if !matches!(&node, Node::Element(element) if element.tag_name == "pre") {
        return Err(vec![Diagnostic::error(
            "AMAMO_SHIKI_INVALID_HAST",
            None,
            "Highlighted HAST root child must be a pre element",
        )]);
    }
    Ok(node)
}

pub(crate) fn decode_unique_hasts_compiled(
    json: &str,
) -> Result<Vec<Arc<CompiledStaticSubtree>>, Vec<Diagnostic>> {
    let wires = serde_json::from_str::<Vec<HastWire>>(json).map_err(|error| {
        vec![Diagnostic::error(
            "AMAMO_SHIKI_INVALID_HAST",
            None,
            format!("Could not decode highlighted HAST: {error}"),
        )]
    })?;
    wires
        .into_iter()
        .map(|wire| {
            let node = decode_wire_root(wire)?;
            Ok(Arc::new(compile_static_hast(&node)))
        })
        .collect()
}

pub fn decode_highlight_mappings(json: &str) -> Result<Vec<HighlightMapping>, Vec<Diagnostic>> {
    serde_json::from_str::<Vec<HighlightMapping>>(json).map_err(|error| {
        vec![Diagnostic::error(
            "AMAMO_SHIKI_INVALID_HAST",
            None,
            format!("Could not decode highlighted HAST mappings: {error}"),
        )]
    })
}

pub fn decode_highlights(json: &str) -> Result<Vec<HighlightReplacement>, Vec<Diagnostic>> {
    let wires = serde_json::from_str::<Vec<HighlightWire>>(json).map_err(|error| {
        vec![Diagnostic::error(
            "AMAMO_SHIKI_INVALID_HAST",
            None,
            format!("Could not decode highlighted HAST: {error}"),
        )]
    })?;
    wires
        .into_iter()
        .map(|wire| {
            let node = decode_wire_root(wire.hast)?;
            Ok(HighlightReplacement {
                block_id: wire.block_id,
                document_id: wire.document_id,
                node,
            })
        })
        .collect()
}

pub fn inject_highlights_owned(tree: &mut Node, replacements: &mut HashMap<usize, Node>) -> usize {
    let mut block_id = 0;
    replace_code_blocks_owned(tree, replacements, &mut block_id)
}

pub(crate) fn inject_highlights_static(
    tree: &mut Node,
    static_subtrees: &mut Vec<Arc<CompiledStaticSubtree>>,
    unique_subtrees: &[Arc<CompiledStaticSubtree>],
    block_indices: &HashMap<usize, usize>,
    sentinel_prefix: &str,
) -> usize {
    let mut block_id = 0;
    replace_code_blocks_static(
        tree,
        static_subtrees,
        unique_subtrees,
        block_indices,
        sentinel_prefix,
        &mut block_id,
    )
}

pub fn remove_table_line_breaks(node: &mut Node) {
    let remove_line_breaks = matches!(
        node,
        Node::Element(element)
            if matches!(
                element.tag_name.as_str(),
                "table" | "thead" | "tbody" | "tfoot" | "tr" | "th" | "td"
            )
    );
    let Some(children) = node.children_mut() else {
        return;
    };

    if remove_line_breaks {
        children.retain(|child| !matches!(child, Node::Text(text) if text.value == "\n"));
    }
    children.iter_mut().for_each(remove_table_line_breaks);
}

pub fn rewrite_document_anchors(tree: &mut Node, document_id: &str) {
    let mut namespace: Option<String> = None;
    rewrite_footnote_anchors(tree, document_id, &mut namespace, false);
}

fn resolve_namespace<'a>(document_id: &str, cache: &'a mut Option<String>) -> &'a str {
    cache.get_or_insert_with(|| blake3::hash(document_id.as_bytes()).to_hex().to_string())
}

fn rewrite_footnote_anchors(
    node: &mut Node,
    document_id: &str,
    namespace: &mut Option<String>,
    inside_footnotes: bool,
) {
    let mut child_is_inside_footnotes = inside_footnotes;
    if let Node::Element(element) = node {
        child_is_inside_footnotes |=
            element.tag_name == "section" && has_boolean_property(element, "dataFootnotes");

        if element.tag_name == "a" && has_boolean_property(element, "dataFootnoteRef") {
            let ns = resolve_namespace(document_id, namespace);
            namespace_property(element, "href", "#fn-", "#fn-", ns);
            namespace_property(element, "id", "fnref-", "fnref-", ns);
            if let Some(value) = string_property_mut(element, "ariaDescribedBy")
                && value == "footnote-label"
            {
                *value = format!("footnote-label-{ns}");
            }
        } else if element.tag_name == "a" && has_boolean_property(element, "dataFootnoteBackref") {
            let ns = resolve_namespace(document_id, namespace);
            namespace_property(element, "href", "#fnref-", "#fnref-", ns);
        } else if child_is_inside_footnotes && element.tag_name == "h2" {
            if let Some(value) = string_property_mut(element, "id")
                && value == "footnote-label"
            {
                let ns = resolve_namespace(document_id, namespace);
                *value = format!("footnote-label-{ns}");
            }
        } else if child_is_inside_footnotes && element.tag_name == "li" {
            let ns = resolve_namespace(document_id, namespace);
            namespace_property(element, "id", "#fn-", "fn-", ns);
        }
    }

    if let Some(children) = node.children_mut() {
        for child in children {
            rewrite_footnote_anchors(child, document_id, namespace, child_is_inside_footnotes);
        }
    }
}

fn namespace_property(
    element: &mut Element,
    property: &str,
    source_prefix: &str,
    target_prefix: &str,
    namespace: &str,
) {
    if let Some(value) = string_property_mut(element, property)
        && let Some(suffix) = value.strip_prefix(source_prefix)
    {
        *value = format!("{target_prefix}{namespace}-{suffix}");
    }
}

fn has_boolean_property(element: &Element, expected: &str) -> bool {
    element
        .properties
        .iter()
        .any(|(name, value)| name == expected && matches!(value, PropertyValue::Boolean(true)))
}

fn string_property_mut<'a>(element: &'a mut Element, expected: &str) -> Option<&'a mut String> {
    element
        .properties
        .iter_mut()
        .find_map(|(name, value)| match value {
            PropertyValue::String(value) if name == expected => Some(value),
            _ => None,
        })
}

fn wire_node(wire: HastWire) -> Result<Node, Vec<Diagnostic>> {
    match wire {
        HastWire::Root { .. } => Err(vec![Diagnostic::error(
            "AMAMO_SHIKI_INVALID_HAST",
            None,
            "Nested highlighted HAST roots are not supported",
        )]),
        HastWire::Text { value } => Ok(Node::Text(Text {
            value,
            position: None,
        })),
        HastWire::Element {
            children,
            properties,
            tag_name,
        } => {
            let mut converted_props = Vec::with_capacity(properties.len());
            for (name, value) in properties {
                converted_props.push(wire_property(name, value));
            }
            let mut converted_children = Vec::with_capacity(children.len());
            for child in children {
                converted_children.push(wire_node(child)?);
            }
            Ok(Node::Element(Element {
                tag_name,
                properties: converted_props,
                children: converted_children,
                position: None,
            }))
        }
    }
}

fn wire_property(name: String, value: WirePropValue) -> (String, PropertyValue) {
    let name = match name.as_str() {
        "class" => "className".into(),
        "tabindex" => "tabIndex".into(),
        _ => name,
    };
    let value = match value {
        WirePropValue::Bool(value) => PropertyValue::Boolean(value),
        WirePropValue::String(value) if name == "className" => {
            PropertyValue::SpaceSeparated(value.split_whitespace().map(str::to_owned).collect())
        }
        WirePropValue::String(value) => PropertyValue::String(value),
        WirePropValue::Array(values) => PropertyValue::SpaceSeparated(values),
    };
    (name, value)
}

fn replace_code_blocks_owned(
    node: &mut Node,
    replacements: &mut HashMap<usize, Node>,
    block_id: &mut usize,
) -> usize {
    if is_code_block(node) {
        let current = *block_id;
        *block_id += 1;
        if let Some(replacement) = replacements.remove(&current) {
            *node = replacement;
            return 1;
        }
        return 0;
    }
    node.children_mut().map_or(0, |children| {
        children
            .iter_mut()
            .map(|child| replace_code_blocks_owned(child, replacements, block_id))
            .sum()
    })
}

fn replace_code_blocks_static(
    node: &mut Node,
    static_subtrees: &mut Vec<Arc<CompiledStaticSubtree>>,
    unique_subtrees: &[Arc<CompiledStaticSubtree>],
    block_indices: &HashMap<usize, usize>,
    sentinel_prefix: &str,
    block_id: &mut usize,
) -> usize {
    if is_code_block(node) {
        let current = *block_id;
        *block_id += 1;
        if let Some(&hast_index) = block_indices.get(&current)
            && let Some(compiled) = unique_subtrees.get(hast_index)
        {
            let id = static_subtrees.len();
            static_subtrees.push(Arc::clone(compiled));
            *node = Node::MdxExpression(MdxExpression {
                value: format!("{sentinel_prefix}{id}__"),
                position: None,
                stops: Vec::new(),
            });
            return 1;
        }
        return 0;
    }
    node.children_mut().map_or(0, |children| {
        children
            .iter_mut()
            .map(|child| {
                replace_code_blocks_static(
                    child,
                    static_subtrees,
                    unique_subtrees,
                    block_indices,
                    sentinel_prefix,
                    block_id,
                )
            })
            .sum()
    })
}

fn is_code_block(node: &Node) -> bool {
    matches!(
        node,
        Node::Element(element)
            if element.tag_name == "pre"
                && matches!(
                    element.children.first(),
                    Some(Node::Element(code))
                        if code.tag_name == "code" && !has_class(code, "math-display")
                )
    )
}

fn has_class(element: &Element, expected: &str) -> bool {
    element.properties.iter().any(|(name, value)| {
        name == "className"
            && matches!(
                value,
                PropertyValue::SpaceSeparated(classes) if classes.iter().any(|class| class == expected)
            )
    })
}

pub fn rewrite_media(
    tree: &mut Node,
    root: &Path,
    file: &Path,
    config: &NativeMediaConfig,
) -> Result<MediaRewrite, Vec<Diagnostic>> {
    if !config.enabled {
        return Ok(MediaRewrite::default());
    }
    let cache = MediaBatchCache::new(root);
    rewrite_media_with_cache(tree, &cache, file, config)
}

pub fn rewrite_media_with_cache(
    tree: &mut Node,
    cache: &MediaBatchCache,
    file: &Path,
    config: &NativeMediaConfig,
) -> Result<MediaRewrite, Vec<Diagnostic>> {
    if !config.enabled {
        return Ok(MediaRewrite::default());
    }

    let mut context = MediaContext {
        bindings: HashMap::new(),
        cache,
        config,
        dependencies: vec![],
        missing_dependencies: vec![],
        diagnostics: vec![],
        file,
        imports: vec![],
        synthetic_jsx_spans: vec![],
    };
    rewrite_node(tree, &mut context)?;
    if !context.imports.is_empty()
        && let Node::Root(root) = tree
    {
        let value = context
            .imports
            .iter()
            .map(|(specifier, binding)| {
                format!(
                    "import {binding} from {};",
                    serde_json::to_string(specifier).expect("string serializes")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        root.children.insert(
            0,
            Node::MdxjsEsm(MdxjsEsm {
                value,
                position: None,
                stops: vec![],
            }),
        );
    }

    Ok(MediaRewrite {
        dependencies: context.dependencies,
        missing_dependencies: context.missing_dependencies,
        diagnostics: context.diagnostics,
        synthetic_jsx_spans: context.synthetic_jsx_spans,
    })
}

fn rewrite_node(node: &mut Node, context: &mut MediaContext<'_>) -> Result<(), Vec<Diagnostic>> {
    if let Some(children) = node.children_mut() {
        for child in children {
            rewrite_node(child, context)?;
        }
    }

    let Node::Element(element) = node else {
        return Ok(());
    };
    let Some(media_attributes) = context.config.attributes.get(&element.tag_name) else {
        return Ok(());
    };

    let mut changed = false;
    let mut attributes = Vec::with_capacity(element.properties.len());
    for (name, value) in &element.properties {
        let lower_name = name.to_ascii_lowercase();
        if media_attributes.iter().any(|attr| attr == &lower_name)
            && let PropertyValue::String(url) = value
        {
            let expression = if lower_name == "srcset" {
                rewrite_srcset(url, context)?
            } else {
                rewrite_url(url, context)?
            };
            if let Some(value) = expression {
                changed = true;
                attributes.push(expression_attribute(name, value));
                continue;
            }
        }
        if let Some(attribute) = literal_attribute(name, value) {
            attributes.push(attribute);
        }
    }

    if changed {
        context
            .synthetic_jsx_spans
            .push(position_to_span(element.position.as_ref()));
        *node = Node::MdxJsxElement(MdxJsxElement {
            name: Some(element.tag_name.clone()),
            attributes,
            children: std::mem::take(&mut element.children),
            position: element.position.clone(),
        });
    }
    Ok(())
}

fn position_to_span(position: Option<&markdown::unist::Position>) -> Span {
    position.map_or(DUMMY_SP, |position| Span {
        lo: offset_to_byte_pos(position.start.offset),
        hi: offset_to_byte_pos(position.end.offset),
    })
}

fn offset_to_byte_pos(offset: usize) -> BytePos {
    let offset = u32::try_from(offset)
        .ok()
        .and_then(|offset| offset.checked_add(1))
        .expect("MDX source exceeds SWC's span limit");
    BytePos(offset)
}

fn rewrite_url(
    url: &str,
    context: &mut MediaContext<'_>,
) -> Result<Option<String>, Vec<Diagnostic>> {
    if !is_relative_url(url) {
        return Ok(None);
    }
    if let Some(binding) = context.bindings.get(url) {
        return Ok(Some(binding.clone()));
    }

    let file_part = url.split(['?', '#']).next().unwrap_or(url);
    let parent = context.file.parent().unwrap_or_else(|| Path::new("."));
    let target = normalize_path(&parent.join(file_part));
    if !target.starts_with(&context.cache.normalized_root) {
        return Err(vec![Diagnostic::error(
            "AMAMO_MEDIA_OUTSIDE_ROOT",
            context.file.to_str(),
            format!("Media path `{url}` escapes the configured project root"),
        )]);
    }

    let dependency = match context.cache.canonicalize(&target) {
        Some(canonical_target) => {
            if !canonical_target.starts_with(&context.cache.canonical_root) {
                return Err(vec![Diagnostic::error(
                    "AMAMO_MEDIA_OUTSIDE_ROOT",
                    context.file.to_str(),
                    format!("Media path `{url}` resolves outside the configured project root"),
                )]);
            }
            canonical_target
        }
        None if context.config.missing == MediaMissing::Warn => {
            if !context.missing_dependencies.contains(&target) {
                context.missing_dependencies.push(target);
            }
            context.diagnostics.push(Diagnostic::warning(
                "AMAMO_MEDIA_MISSING",
                context.file.to_str(),
                format!("Media file `{url}` does not exist"),
            ));
            return Ok(None);
        }
        None => {
            return Err(vec![Diagnostic::error(
                "AMAMO_MEDIA_MISSING",
                context.file.to_str(),
                format!("Media file `{url}` does not exist"),
            )]);
        }
    };

    let binding = format!("_amamoMedia{}", context.imports.len());
    context.bindings.insert(url.into(), binding.clone());
    context.imports.push((url.into(), binding.clone()));
    if !context.dependencies.contains(&dependency) {
        context.dependencies.push(dependency);
    }
    Ok(Some(binding))
}

fn rewrite_srcset(
    value: &str,
    context: &mut MediaContext<'_>,
) -> Result<Option<String>, Vec<Diagnostic>> {
    let mut imported = false;
    let mut entries = Vec::new();
    for raw_entry in value.split(',') {
        let entry = raw_entry.trim();
        let split = entry.find(char::is_whitespace).unwrap_or(entry.len());
        let (url, descriptor) = entry.split_at(split);
        if let Some(binding) = rewrite_url(url, context)? {
            imported = true;
            entries.push(format!(
                "{binding} + {}",
                serde_json::to_string(descriptor).expect("string serializes")
            ));
        } else {
            entries.push(serde_json::to_string(entry).expect("string serializes"));
        }
    }
    if imported {
        Ok(Some(entries.join(" + \", \" + ")))
    } else {
        Ok(None)
    }
}

fn is_relative_url(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with(['/', '#'])
        && !value.starts_with("//")
        && !value.starts_with("data:")
        && !value
            .split('/')
            .next()
            .is_some_and(|prefix| prefix.contains(':'))
}

fn expression_attribute(name: &str, value: String) -> AttributeContent {
    AttributeContent::Property(MdxJsxAttribute {
        name: name.into(),
        value: Some(AttributeValue::Expression(AttributeValueExpression {
            value,
            stops: vec![],
        })),
    })
}

fn literal_attribute(name: &str, value: &PropertyValue) -> Option<AttributeContent> {
    let value = match value {
        PropertyValue::Boolean(true) => None,
        PropertyValue::Boolean(false) => return None,
        PropertyValue::String(value) => Some(AttributeValue::Literal(value.clone())),
        PropertyValue::CommaSeparated(values) => Some(AttributeValue::Literal(values.join(", "))),
        PropertyValue::SpaceSeparated(values) => Some(AttributeValue::Literal(values.join(" "))),
    };
    Some(AttributeContent::Property(MdxJsxAttribute {
        name: name.into(),
        value,
    }))
}

pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(value) => normalized.push(value),
            Component::Prefix(value) => normalized.push(value.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
        }
    }
    normalized
}
