use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jsonschema::Validator;
use serde_json::{Map, Value};
use swc_core::common::{DUMMY_SP, SyntaxContext};
use swc_core::ecma::ast::{
    ArrayLit, BindingIdent, Decl, ExportDecl, Expr, ExprOrSpread, Ident, JSXAttr, JSXAttrName,
    JSXAttrValue, JSXExpr, JSXExprContainer, KeyValueProp, Lit, ModuleDecl, ModuleItem, Number,
    ObjectLit, Pat, Prop, PropName, PropOrSpread, Stmt, Str, VarDecl, VarDeclKind, VarDeclarator,
};
use swc_core::ecma::visit::{VisitMut, VisitMutWith};

use crate::Diagnostic;
use crate::config::{
    NativeCollectionConfig, NativeMdxConfig, NativeMediaConfig, apply_schema_defaults_and_validate,
    apply_schema_defaults_and_validate_with,
};
use crate::content::{TocItem, apply_heading_ids, prepare_content};
use crate::escape::{align_text, slice_mdast_text};
use crate::hast::{
    MediaBatchCache, remove_table_line_breaks, rewrite_document_anchors, rewrite_media,
    rewrite_media_with_cache,
};
use crate::math::{MathBatchContext, replace_math_with_context};
use crate::static_jsx::{
    CompiledStaticSubtree, choose_sentinel_prefix, pack_markdown_containers,
    patch_swc_for_static_subtrees, splice_static_subtrees,
};

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeBlock {
    pub block_id: usize,
    pub code: String,
    pub document_id: String,
    pub lang: Option<String>,
    pub meta: Option<String>,
}

#[derive(Debug)]
pub struct PreparedMdx {
    pub code_blocks: Vec<CodeBlock>,
    pub dependencies: Vec<PathBuf>,
    pub missing_dependencies: Vec<PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
    pub reading_words: usize,
    pub(crate) sentinel_prefix: String,
    pub(crate) static_subtrees: Vec<Arc<CompiledStaticSubtree>>,
    structured_data: crate::content::StructuredData,
    synthetic_jsx_spans: Vec<swc_core::common::Span>,
    toc: Vec<TocItem>,
    pub(crate) tree: mdxjs::hast::Node,
}

#[derive(Debug)]
pub struct ParsedFrontmatter {
    pub body: String,
    pub frontmatter: Value,
}

#[allow(dead_code)]
pub fn parse_frontmatter(
    file: &str,
    source: &str,
    collection: &NativeCollectionConfig,
) -> Result<ParsedFrontmatter, Vec<Diagnostic>> {
    let (body, mut frontmatter) = decode_frontmatter_yaml(file, source)?;
    apply_schema_defaults_and_validate(file, &mut frontmatter, collection)?;
    Ok(ParsedFrontmatter {
        body: body.to_owned(),
        frontmatter,
    })
}

pub fn parse_frontmatter_with_validator(
    file: &str,
    source: &str,
    collection: &NativeCollectionConfig,
    validator: &Validator,
) -> Result<ParsedFrontmatter, Vec<Diagnostic>> {
    let (body, mut frontmatter) = decode_frontmatter_yaml(file, source)?;
    apply_schema_defaults_and_validate_with(file, &mut frontmatter, &collection.schema, validator)?;
    Ok(ParsedFrontmatter {
        body: body.to_owned(),
        frontmatter,
    })
}

fn decode_frontmatter_yaml<'a>(
    file: &str,
    source: &'a str,
) -> Result<(&'a str, Value), Vec<Diagnostic>> {
    let (yaml, body) = split_frontmatter(file, source)?;
    let mut frontmatter = match yaml {
        Some(value) => yaml_serde::from_str::<Value>(value).map_err(|error| {
            vec![Diagnostic::error(
                "AMAMO_FRONTMATTER_INVALID",
                Some(file),
                format!("Could not parse YAML frontmatter: {error}"),
            )]
        })?,
        None => Value::Object(Map::new()),
    };
    if frontmatter.is_null() {
        frontmatter = Value::Object(Map::new());
    }
    if !frontmatter.is_object() {
        return Err(vec![Diagnostic::error(
            "AMAMO_FRONTMATTER_INVALID",
            Some(file),
            "YAML frontmatter must be an object",
        )]);
    }
    Ok((body, frontmatter))
}

#[allow(dead_code)]
pub fn prepare_mdx(
    document_id: &str,
    file: &str,
    body: &str,
    config: &NativeMdxConfig,
    highlight: bool,
    root: &Path,
    media: &NativeMediaConfig,
) -> Result<PreparedMdx, Vec<Diagnostic>> {
    let math_context = MathBatchContext::new();
    let media_cache = MediaBatchCache::new(root);
    prepare_mdx_with_context(
        document_id,
        file,
        body,
        config,
        PrepareOptions {
            highlight,
            metadata_only: false,
            reading_time: true,
        },
        &media_cache,
        media,
        &math_context,
    )
}

pub(crate) struct PrepareOptions {
    pub highlight: bool,
    pub metadata_only: bool,
    pub reading_time: bool,
}

pub(crate) fn prepare_mdx_with_context(
    document_id: &str,
    file: &str,
    body: &str,
    config: &NativeMdxConfig,
    output: PrepareOptions,
    media_cache: &MediaBatchCache,
    media: &NativeMediaConfig,
    math_context: &MathBatchContext,
) -> Result<PreparedMdx, Vec<Diagnostic>> {
    let options = mdx_options(file, config);
    let mut mdast = mdxjs::mdast_util_from_mdx(body, &options)
        .map_err(|error| vec![mdx_diagnostic(file, error)])?;
    if config.extensions.ruby.enabled && (body.contains('｜') || body.contains('&')) {
        crate::ruby::apply(&mut mdast, config.extensions.ruby.lang.as_deref());
    }
    let abbreviations = if config.extensions.abbreviations.enabled && body.contains("*[") {
        crate::abbreviations::extract_definitions(
            &mut mdast,
            body,
            &config.extensions.abbreviations,
        )
    } else if config.extensions.abbreviations.enabled {
        config.extensions.abbreviations.definitions.clone()
    } else {
        HashMap::new()
    };
    // Heading extraction can strip custom IDs before counting reading units.
    // Scans without reading time only need the validation and media passes.
    let content = if output.metadata_only && !output.reading_time {
        crate::content::PreparedContent::default()
    } else {
        prepare_content(&mut mdast, &config.extensions)
    };
    let reading_words = if output.reading_time {
        reading_units(&mdast)
    } else {
        0
    };
    let mut code_blocks = Vec::new();
    if output.highlight && !output.metadata_only {
        collect_code_blocks(&mdast, document_id, &mut code_blocks);
    }
    if config.hard_breaks && body.contains(['\n', '\r']) {
        apply_hard_breaks(&mut mdast, body);
    }
    let mut tree = mdxjs::mdast_util_to_hast(&mdast);
    if config.extensions.alerts.enabled && body.contains("[!") {
        crate::alerts::apply(&mut tree, body, &config.extensions.alerts);
    }
    if config.extensions.containers.enabled && body.contains(":::") {
        crate::containers::apply(
            &mut tree,
            body,
            &config.extensions.containers,
            config.hard_breaks,
        );
    }
    if config.extensions.definition_lists && (body.contains(':') || body.contains('&')) {
        crate::definition_lists::apply(&mut tree, body, config.hard_breaks);
    }
    if config.extensions.figures.enabled
        && (body.contains('!') || body.contains("<img") || body.contains("<IMG"))
    {
        crate::figures::apply(&mut tree, &config.extensions.figures);
    }
    if config.extensions.wiki_links.enabled && body.contains("[[") {
        crate::wiki_links::apply(&mut tree, body, &config.extensions.wiki_links);
    }
    crate::inline_marks::apply(&mut tree, body, &config.extensions);
    if config.extensions.abbreviations.enabled && !abbreviations.is_empty() {
        crate::abbreviations::apply(&mut tree, &abbreviations, body);
    }
    if config.extensions.smartypants.enabled
        && (body.contains(['"', '\'']) || body.contains("--") || body.contains("..."))
    {
        crate::smartypants::apply(&mut tree, body, &config.extensions.smartypants);
    }
    if config.extensions.footnotes && body.contains("[^") {
        rewrite_document_anchors(&mut tree, document_id);
    }
    let sentinel_prefix = choose_sentinel_prefix(body);
    let mut static_subtrees = Vec::new();
    if config.math.enabled && body.contains('$') {
        replace_math_with_context(
            &mut tree,
            file,
            &config.math,
            math_context,
            &sentinel_prefix,
            &mut static_subtrees,
        )?;
    }
    if config.extensions.tables.unwrap_or(config.gfm) && body.contains('|') {
        remove_table_line_breaks(&mut tree);
    }
    let media = if media.enabled {
        rewrite_media_with_cache(&mut tree, media_cache, Path::new(file), media)?
    } else {
        rewrite_media(
            &mut tree,
            &media_cache.normalized_root,
            Path::new(file),
            media,
        )?
    };
    let toc = if output.metadata_only || content.headings.is_empty() {
        Vec::new()
    } else {
        apply_heading_ids(
            &mut tree,
            &content.headings,
            &config.extensions.autolink_headings,
        )
    };
    if config.extensions.external_links.enabled && (body.contains(':') || body.contains("//")) {
        crate::links::apply_external_links(&mut tree, &config.extensions.external_links);
    }

    Ok(PreparedMdx {
        code_blocks,
        dependencies: media.dependencies,
        missing_dependencies: media.missing_dependencies,
        diagnostics: media.diagnostics,
        reading_words,
        sentinel_prefix,
        static_subtrees,
        structured_data: content.structured_data,
        synthetic_jsx_spans: media.synthetic_jsx_spans,
        toc,
        tree,
    })
}

fn apply_hard_breaks(node: &mut markdown::mdast::Node, source: &str) {
    let Some(children) = node.children_mut() else {
        return;
    };
    let old_children = std::mem::take(children);
    for mut child in old_children {
        if let markdown::mdast::Node::Text(text) = &child
            && (text.value.contains('\n') || text.value.contains('\r'))
        {
            let alignment = align_text(&text.value, text.position.as_ref(), source);
            let bytes = text.value.as_bytes();
            let mut start = 0usize;
            let mut index = 0usize;
            while index < bytes.len() {
                if matches!(bytes[index], b'\n' | b'\r') {
                    if index > start {
                        children.push(markdown::mdast::Node::Text(slice_mdast_text(
                            text,
                            start,
                            index,
                            source,
                            alignment.as_ref(),
                        )));
                    }
                    children.push(markdown::mdast::Node::Break(markdown::mdast::Break {
                        position: None,
                    }));
                    if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
                        index += 2;
                    } else {
                        index += 1;
                    }
                    start = index;
                } else {
                    index += 1;
                }
            }
            if start < bytes.len() {
                children.push(markdown::mdast::Node::Text(slice_mdast_text(
                    text,
                    start,
                    bytes.len(),
                    source,
                    alignment.as_ref(),
                )));
            }
            continue;
        }
        apply_hard_breaks(&mut child, source);
        children.push(child);
    }
}

fn reading_units(node: &markdown::mdast::Node) -> usize {
    match node {
        markdown::mdast::Node::Code(_) | markdown::mdast::Node::InlineCode(_) => 0,
        markdown::mdast::Node::Text(text) => count_reading_units(&text.value),
        _ => node
            .children()
            .map(|children| children.iter().map(reading_units).sum())
            .unwrap_or_default(),
    }
}

fn count_reading_units(text: &str) -> usize {
    let mut count = 0;
    let mut in_english_word = false;
    for character in text.chars() {
        if matches!(
            character,
            '\u{4e00}'..='\u{9fff}'
                | '\u{3040}'..='\u{309f}'
                | '\u{30a0}'..='\u{30ff}'
                | '\u{ac00}'..='\u{d7af}'
        ) {
            count += 1;
            in_english_word = false;
        } else if character.is_ascii_alphabetic() {
            if !in_english_word {
                count += 1;
                in_english_word = true;
            }
        } else {
            in_english_word = false;
        }
    }
    count
}

pub fn finish_mdx(
    mut prepared: PreparedMdx,
    file: &str,
    body: &str,
    config: &NativeMdxConfig,
    frontmatter: &Value,
    derived: &Value,
) -> Result<String, Vec<Diagnostic>> {
    let options = mdx_options(file, config);
    let location = markdown::Location::new(body.as_bytes());
    pack_markdown_containers(
        &mut prepared.tree,
        &prepared.sentinel_prefix,
        &mut prepared.static_subtrees,
    );
    let mut explicit_jsxs = Default::default();
    let mut program = mdxjs::hast_util_to_swc(
        &prepared.tree,
        &options,
        Some(&location),
        &mut explicit_jsxs,
    )
    .map_err(|error| vec![mdx_diagnostic(file, error)])?;
    for span in &prepared.synthetic_jsx_spans {
        explicit_jsxs.remove(span);
    }
    append_toc_export(
        &mut program.module.body,
        &mut program.comments,
        &prepared.toc,
        file,
        &options,
        &location,
    )?;
    program
        .module
        .visit_mut_with(&mut ReactStyleProperties::default());
    mdxjs::mdx_plugin_recma_document(&mut program, &options, Some(&location))
        .map_err(|error| vec![mdx_diagnostic(file, error)])?;
    mdxjs::mdx_plugin_recma_jsx_rewrite(&mut program, &options, Some(&location), &explicit_jsxs)
        .map_err(|error| vec![mdx_diagnostic(file, error)])?;
    patch_swc_for_static_subtrees(&mut program.module.body, &prepared.static_subtrees, config);

    let serialized = program.serialize();
    // MDX can bind globalThis itself. Keep literals in that case, so generated
    // code never invokes a user-provided JSON parser.
    let parse_data = !serialized.contains("globalThis");
    let mut module = splice_static_subtrees(
        serialized,
        &prepared.sentinel_prefix,
        &prepared.static_subtrees,
        parse_data,
    );
    module.push_str("export const frontmatter = ");
    module.push_str(&serde_json::to_string(frontmatter).expect("JSON values serialize"));
    module.push_str(";\n");
    module.push_str("export const structuredData = ");
    let data =
        serde_json::to_string(&prepared.structured_data).expect("structured data serializes");
    // Large search indexes can contain thousands of literal objects per document.
    if data.len() >= 2048 && parse_data {
        module.push_str("/*#__PURE__*/globalThis.JSON.parse(");
        module.push_str(&serde_json::to_string(&data).expect("JSON strings serialize"));
        module.push(')');
    } else {
        module.push_str(&data);
    }
    module.push_str(";\n");
    if let Some(values) = derived.as_object() {
        for (name, value) in values {
            module.push_str("export const ");
            module.push_str(name);
            module.push_str(" = ");
            module.push_str(&serde_json::to_string(value).expect("JSON values serialize"));
            module.push_str(";\n");
        }
    }
    Ok(module)
}

fn append_toc_export(
    body: &mut Vec<ModuleItem>,
    comments: &mut Vec<swc_core::common::comments::Comment>,
    toc: &[TocItem],
    file: &str,
    options: &mdxjs::Options,
    location: &markdown::Location,
) -> Result<(), Vec<Diagnostic>> {
    let items = toc
        .iter()
        .map(|item| {
            let title = if let [mdxjs::hast::Node::Text(text)] = item.title.as_slice() {
                Box::new(Expr::Lit(Lit::Str(Str {
                    raw: None,
                    span: DUMMY_SP,
                    value: text.value.clone().into(),
                })))
            } else {
                let root = mdxjs::hast::Node::Root(mdxjs::hast::Root {
                    children: item.title.clone(),
                    position: None,
                });
                let mut title_explicit_jsxs = Default::default();
                let mut title = mdxjs::hast_util_to_swc(
                    &root,
                    options,
                    Some(location),
                    &mut title_explicit_jsxs,
                )
                .map_err(|error| vec![mdx_diagnostic(file, error)])?;
                comments.append(&mut title.comments);
                match title.module.body.pop() {
                    Some(ModuleItem::Stmt(Stmt::Expr(expression))) => expression.expr,
                    _ => Box::new(Expr::Lit(Lit::Str(Str {
                        raw: None,
                        span: DUMMY_SP,
                        value: String::new().into(),
                    }))),
                }
            };
            Ok(Some(ExprOrSpread {
                expr: Box::new(Expr::Object(ObjectLit {
                    props: vec![
                        object_property(
                            "depth",
                            Expr::Lit(Lit::Num(Number {
                                raw: None,
                                span: DUMMY_SP,
                                value: f64::from(item.depth),
                            })),
                        ),
                        object_property(
                            "url",
                            Expr::Lit(Lit::Str(Str {
                                raw: None,
                                span: DUMMY_SP,
                                value: item.url.clone().into(),
                            })),
                        ),
                        object_property("title", *title),
                    ],
                    span: DUMMY_SP,
                })),
                spread: None,
            }))
        })
        .collect::<Result<Vec<_>, Vec<Diagnostic>>>()?;
    body.push(export_const(
        "toc",
        Expr::Array(ArrayLit {
            elems: items,
            span: DUMMY_SP,
        }),
    ));
    Ok(())
}

fn object_property(name: &str, value: Expr) -> PropOrSpread {
    PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp {
        key: PropName::Str(Str {
            raw: None,
            span: DUMMY_SP,
            value: name.into(),
        }),
        value: Box::new(value),
    })))
}

fn export_const(name: &str, value: Expr) -> ModuleItem {
    ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(ExportDecl {
        decl: Decl::Var(Box::new(VarDecl {
            ctxt: SyntaxContext::empty(),
            declare: false,
            decls: vec![VarDeclarator {
                definite: false,
                init: Some(Box::new(value)),
                name: Pat::Ident(BindingIdent {
                    id: Ident::new_no_ctxt(name.into(), DUMMY_SP),
                    type_ann: None,
                }),
                span: DUMMY_SP,
            }],
            kind: VarDeclKind::Const,
            span: DUMMY_SP,
        })),
        span: DUMMY_SP,
    }))
}

#[derive(Default)]
struct ReactStyleProperties {
    cache: HashMap<String, Option<Expr>>,
}

impl VisitMut for ReactStyleProperties {
    fn visit_mut_jsx_attr(&mut self, attribute: &mut JSXAttr) {
        let JSXAttrName::Ident(name) = &attribute.name else {
            return;
        };
        let Some(JSXAttrValue::Lit(Lit::Str(style))) = &attribute.value else {
            return;
        };
        if name.sym != *"style" {
            return;
        }
        let raw = style.value.as_ref();
        let parsed = if let Some(cached) = self.cache.get(raw) {
            cached.clone()
        } else {
            let computed = react_style_object(raw);
            self.cache.insert(raw.to_owned(), computed.clone());
            computed
        };
        let Some(style) = parsed else {
            return;
        };
        attribute.value = Some(JSXAttrValue::JSXExprContainer(JSXExprContainer {
            expr: JSXExpr::Expr(Box::new(style)),
            span: DUMMY_SP,
        }));
    }
}

fn react_style_object(style: &str) -> Option<Expr> {
    let properties = style
        .split(';')
        .filter(|declaration| !declaration.trim().is_empty())
        .map(|declaration| {
            let (name, value) = declaration.split_once(':')?;
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() || value.is_empty() {
                return None;
            }
            Some(PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp {
                key: PropName::Str(Str {
                    span: DUMMY_SP,
                    value: react_style_name(name).into(),
                    raw: None,
                }),
                value: Box::new(Expr::Lit(Lit::Str(Str {
                    span: DUMMY_SP,
                    value: value.into(),
                    raw: None,
                }))),
            }))))
        })
        .collect::<Option<Vec<_>>>()?;
    (!properties.is_empty()).then_some(Expr::Object(ObjectLit {
        span: DUMMY_SP,
        props: properties,
    }))
}

pub(crate) fn react_style_name(name: &str) -> String {
    if name.starts_with("--") {
        return name.into();
    }
    let mut result = String::with_capacity(name.len());
    let mut uppercase_next = false;
    for character in name.chars() {
        if character == '-' {
            uppercase_next = true;
        } else if uppercase_next {
            result.extend(character.to_uppercase());
            uppercase_next = false;
        } else {
            result.push(character);
        }
    }
    if name.starts_with("-ms-") {
        result.replace_range(..1, "m");
    }
    result
}

fn mdx_options(file: &str, config: &NativeMdxConfig) -> mdxjs::Options {
    let mut options = if config.gfm {
        mdxjs::Options::gfm()
    } else {
        mdxjs::Options::default()
    };
    options.filepath = Some(file.into());
    options.jsx_import_source = Some(config.jsx_import_source.clone());
    options.provider_import_source = if config.provider_import_source.is_empty() {
        None
    } else {
        Some(config.provider_import_source.clone())
    };
    options.parse.constructs.gfm_autolink_literal =
        config.extensions.autolink_literals.unwrap_or(config.gfm);
    options.parse.constructs.gfm_footnote_definition = config.extensions.footnotes;
    options.parse.constructs.gfm_label_start_footnote = config.extensions.footnotes;
    options.parse.constructs.gfm_strikethrough =
        config.extensions.strikethrough.unwrap_or(config.gfm);
    options.parse.constructs.gfm_table = config.extensions.tables.unwrap_or(config.gfm);
    options.parse.constructs.gfm_task_list_item = config.extensions.task_lists;
    options.parse.gfm_strikethrough_single_tilde = config
        .extensions
        .single_tilde_strikethrough
        .unwrap_or(!config.extensions.subscripts);
    options.parse.constructs.math_flow = config.math.enabled;
    options.parse.constructs.math_text = config.math.enabled;
    options.parse.math_text_single_dollar = config.math.single_dollar;
    options
}

fn collect_code_blocks(
    node: &markdown::mdast::Node,
    document_id: &str,
    blocks: &mut Vec<CodeBlock>,
) {
    if let markdown::mdast::Node::Code(code) = node {
        blocks.push(CodeBlock {
            block_id: blocks.len(),
            code: code.value.clone(),
            document_id: document_id.into(),
            lang: code.lang.clone(),
            meta: code.meta.clone(),
        });
    }
    if let Some(children) = node.children() {
        for child in children {
            collect_code_blocks(child, document_id, blocks);
        }
    }
}

fn mdx_diagnostic(file: &str, error: markdown::message::Message) -> Diagnostic {
    Diagnostic::error("AMAMO_MDX_SYNTAX", Some(file), error.to_string())
}

fn split_frontmatter<'a>(
    file: &str,
    source: &'a str,
) -> Result<(Option<&'a str>, &'a str), Vec<Diagnostic>> {
    let first_line_end = source.find('\n').map_or(source.len(), |index| index + 1);
    if source[..first_line_end].trim_end_matches(['\r', '\n']) != "---" {
        return Ok((None, source));
    }

    let mut offset = first_line_end;
    for line in source[first_line_end..].split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            let yaml = &source[first_line_end..offset];
            let body_start = offset + line.len();
            return Ok((Some(yaml), &source[body_start..]));
        }
        offset += line.len();
    }

    Err(vec![Diagnostic::error(
        "AMAMO_FRONTMATTER_INVALID",
        Some(file),
        "Frontmatter opening delimiter has no closing delimiter",
    )])
}

#[cfg(test)]
mod tests {
    use std::fs;

    use mdxjs::hast::Node;
    use serde_json::json;

    use crate::config::{
        MediaMissing, NativeCollectionConfig, NativeMathConfig, NativeMdxConfig, NativeMediaConfig,
    };

    use super::{finish_mdx, parse_frontmatter, prepare_mdx};

    #[test]
    fn validates_frontmatter_and_applies_defaults() {
        let collection = NativeCollectionConfig {
            schema: json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "draft": { "type": "boolean", "default": false },
                    "category": { "type": "string" }
                },
                "required": ["title"]
            }),
        };
        let source = "---\ntitle: Hello\ncategory: article\n---\n# Hello\n";

        let parsed = parse_frontmatter("/project/post.mdx", source, &collection).unwrap();

        assert_eq!(parsed.frontmatter["draft"], false);
        assert_eq!(parsed.frontmatter["category"], "article");
        assert_eq!(parsed.body, "# Hello\n");
    }

    #[test]
    fn rejects_missing_required_frontmatter() {
        let collection = NativeCollectionConfig {
            schema: json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": { "title": { "type": "string" } },
                "required": ["title"]
            }),
        };

        let diagnostics =
            parse_frontmatter("/project/post.mdx", "---\ndraft: true\n---\n", &collection)
                .unwrap_err();

        assert_eq!(diagnostics[0].code, "AMAMO_SCHEMA_INVALID");
    }

    #[test]
    fn compiles_mdx_and_exports_safe_metadata() {
        let source = "import Badge from './badge.js'\n\n# Hello\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\nfirst\nsecond\n\n<Badge />\n";
        let options = NativeMdxConfig {
            extensions: Default::default(),
            gfm: true,
            hard_breaks: true,
            jsx_import_source: "react".into(),
            math: NativeMathConfig::default(),
            provider_import_source: String::new(),
        };
        let prepared = prepare_mdx(
            "posts/hello",
            "/project/hello.mdx",
            source,
            &options,
            false,
            std::path::Path::new("/project"),
            &NativeMediaConfig::default(),
        )
        .unwrap();
        let module = finish_mdx(
            prepared,
            "/project/hello.mdx",
            source,
            &options,
            &json!({ "title": "Hello" }),
            &json!({ "readingTime": { "words": 6, "minutes": 1 } }),
        )
        .unwrap();

        assert!(module.contains("react/jsx-runtime"));
        assert!(module.contains("import Badge from './badge.js'"));
        assert!(module.contains("_components.br"));
        assert!(module.contains("export const frontmatter"));
        assert!(module.contains("export const readingTime"));
    }

    #[test]
    fn gfm_tables_do_not_keep_structure_line_breaks() {
        let source = "| a | b |\n| - | - |\n| 1 | 2 |\n";
        let options = NativeMdxConfig {
            extensions: Default::default(),
            gfm: true,
            hard_breaks: true,
            jsx_import_source: "react".into(),
            math: NativeMathConfig::default(),
            provider_import_source: String::new(),
        };
        let prepared = prepare_mdx(
            "posts/table",
            "/project/table.mdx",
            source,
            &options,
            false,
            std::path::Path::new("/project"),
            &NativeMediaConfig::default(),
        )
        .unwrap();

        assert!(prepared.tree.children().is_some_and(|children| children.iter().any(
            |node| matches!(node, mdxjs::hast::Node::Element(element) if element.tag_name == "table")
        )));
        assert!(!has_table_structure_line_break(&prepared.tree));
    }

    #[test]
    fn hard_breaks_only_replace_newlines_inside_text_nodes() {
        let source = "first\nsecond\n\n# Heading\n\n| a | b |\n| - | - |\n| 1 | 2 |\n";
        let options = NativeMdxConfig {
            extensions: Default::default(),
            gfm: true,
            hard_breaks: true,
            jsx_import_source: "react".into(),
            math: NativeMathConfig::default(),
            provider_import_source: String::new(),
        };
        let prepared = prepare_mdx(
            "posts/hello",
            "/project/hello.mdx",
            source,
            &options,
            false,
            std::path::Path::new("/project"),
            &NativeMediaConfig::default(),
        )
        .unwrap();
        let module = finish_mdx(
            prepared,
            "/project/hello.mdx",
            source,
            &options,
            &json!({}),
            &json!({}),
        )
        .unwrap();

        assert_eq!(module.matches("_components.br").count(), 1);
    }

    #[test]
    fn rewrites_markdown_media_but_not_authored_jsx() {
        let root = std::env::temp_dir().join(format!("amamo-mdx-media-{}", std::process::id()));
        let content = root.join("content");
        fs::create_dir_all(&content).unwrap();
        fs::write(content.join("image.png"), b"image").unwrap();
        let file = content.join("post.mdx");
        let source = "![alt](./image.png)\n\n<img src=\"./authored.png\" />\n";
        let options = NativeMdxConfig {
            extensions: Default::default(),
            gfm: true,
            hard_breaks: false,
            jsx_import_source: "react".into(),
            math: NativeMathConfig::default(),
            provider_import_source: String::new(),
        };
        let media = NativeMediaConfig::default();

        let prepared = prepare_mdx(
            "posts/post",
            file.to_str().unwrap(),
            source,
            &options,
            false,
            &root,
            &media,
        )
        .unwrap();
        assert_eq!(
            prepared.dependencies,
            vec![fs::canonicalize(content.join("image.png")).unwrap()]
        );
        let module = finish_mdx(
            prepared,
            file.to_str().unwrap(),
            source,
            &options,
            &json!({}),
            &json!({}),
        )
        .unwrap();

        assert!(module.contains("_amamoMedia0"));
        assert!(module.contains("./image.png"));
        assert!(module.contains("./authored.png"));
        assert!(module.contains("img: \"img\""));
        assert_eq!(module.matches("_jsx(_components.img,").count(), 1);
        assert_eq!(module.matches("_jsx(\"img\",").count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_media_that_escapes_the_project_root() {
        let options = NativeMdxConfig {
            extensions: Default::default(),
            gfm: true,
            hard_breaks: false,
            jsx_import_source: "react".into(),
            math: NativeMathConfig::default(),
            provider_import_source: String::new(),
        };
        let media = NativeMediaConfig {
            missing: MediaMissing::Error,
            ..NativeMediaConfig::default()
        };
        let diagnostics = prepare_mdx(
            "posts/post",
            "/project/content/post.mdx",
            "![](../../outside.png)",
            &options,
            false,
            std::path::Path::new("/project"),
            &media,
        )
        .unwrap_err();

        assert_eq!(diagnostics[0].code, "AMAMO_MEDIA_OUTSIDE_ROOT");
    }

    fn has_table_structure_line_break(node: &Node) -> bool {
        let is_table_structure = matches!(
            node,
            Node::Element(element)
                if matches!(
                    element.tag_name.as_str(),
                    "table" | "thead" | "tbody" | "tfoot" | "tr" | "th" | "td"
                )
        );
        let Some(children) = node.children() else {
            return false;
        };

        (is_table_structure
            && children
                .iter()
                .any(|child| matches!(child, Node::Text(text) if text.value == "\n")))
            || children.iter().any(has_table_structure_line_break)
    }
}
