use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use mdxjs::hast::{Element, MdxExpression, Node as HastNode, PropertyValue};
use swc_core::common::{DUMMY_SP, SyntaxContext};
use swc_core::ecma::ast::{
    BindingIdent, CallExpr, Callee, Decl, Expr, ExprOrSpread, Ident, IdentName, ImportDecl,
    ImportNamedSpecifier, ImportPhase, ImportSpecifier, KeyValueProp, Lit, MemberExpr, MemberProp,
    ModuleDecl, ModuleExportName, ModuleItem, ObjectLit, Pat, Prop, PropName, PropOrSpread, Stmt,
    Str, VarDecl, VarDeclKind, VarDeclarator,
};

use crate::config::NativeMdxConfig;
use crate::document::react_style_name;

/// Pre-compiled JSX runtime expression (`_jsx`/`_jsxs`) for a pure static HAST subtree
/// (rendered `RaTeX` math SVG or highlighted Shiki `<pre>` block). Bypasses SWC AST construction,
/// visitor passes, and codegen for thousands of repetitive `<path>`/`<span>` nodes.
#[derive(Debug)]
pub(crate) struct CompiledStaticSubtree {
    pub(crate) js: String,
    packed: bool,
    pub(crate) tags: Vec<String>,
    pub(crate) uses_jsx: bool,
    pub(crate) uses_jsxs: bool,
}

const PROP_TO_REACT_PROP: [(&str, &str); 17] = [
    ("classId", "classID"),
    ("dataType", "datatype"),
    ("itemId", "itemID"),
    ("strokeDashArray", "strokeDasharray"),
    ("strokeDashOffset", "strokeDashoffset"),
    ("strokeLineCap", "strokeLinecap"),
    ("strokeLineJoin", "strokeLinejoin"),
    ("strokeMiterLimit", "strokeMiterlimit"),
    ("typeOf", "typeof"),
    ("xLinkActuate", "xlinkActuate"),
    ("xLinkArcRole", "xlinkArcrole"),
    ("xLinkHref", "xlinkHref"),
    ("xLinkRole", "xlinkRole"),
    ("xLinkShow", "xlinkShow"),
    ("xLinkTitle", "xlinkTitle"),
    ("xLinkType", "xlinkType"),
    ("xmlnsXLink", "xmlnsXlink"),
];

const PROP_TO_ATTR_EXCEPTIONS_SHARED: [(&str, &str); 48] = [
    ("ariaActiveDescendant", "aria-activedescendant"),
    ("ariaAtomic", "aria-atomic"),
    ("ariaAutoComplete", "aria-autocomplete"),
    ("ariaBusy", "aria-busy"),
    ("ariaChecked", "aria-checked"),
    ("ariaColCount", "aria-colcount"),
    ("ariaColIndex", "aria-colindex"),
    ("ariaColSpan", "aria-colspan"),
    ("ariaControls", "aria-controls"),
    ("ariaCurrent", "aria-current"),
    ("ariaDescribedBy", "aria-describedby"),
    ("ariaDetails", "aria-details"),
    ("ariaDisabled", "aria-disabled"),
    ("ariaDropEffect", "aria-dropeffect"),
    ("ariaErrorMessage", "aria-errormessage"),
    ("ariaExpanded", "aria-expanded"),
    ("ariaFlowTo", "aria-flowto"),
    ("ariaGrabbed", "aria-grabbed"),
    ("ariaHasPopup", "aria-haspopup"),
    ("ariaHidden", "aria-hidden"),
    ("ariaInvalid", "aria-invalid"),
    ("ariaKeyShortcuts", "aria-keyshortcuts"),
    ("ariaLabel", "aria-label"),
    ("ariaLabelledBy", "aria-labelledby"),
    ("ariaLevel", "aria-level"),
    ("ariaLive", "aria-live"),
    ("ariaModal", "aria-modal"),
    ("ariaMultiLine", "aria-multiline"),
    ("ariaMultiSelectable", "aria-multiselectable"),
    ("ariaOrientation", "aria-orientation"),
    ("ariaOwns", "aria-owns"),
    ("ariaPlaceholder", "aria-placeholder"),
    ("ariaPosInSet", "aria-posinset"),
    ("ariaPressed", "aria-pressed"),
    ("ariaReadOnly", "aria-readonly"),
    ("ariaRelevant", "aria-relevant"),
    ("ariaRequired", "aria-required"),
    ("ariaRoleDescription", "aria-roledescription"),
    ("ariaRowCount", "aria-rowcount"),
    ("ariaRowIndex", "aria-rowindex"),
    ("ariaRowSpan", "aria-rowspan"),
    ("ariaSelected", "aria-selected"),
    ("ariaSetSize", "aria-setsize"),
    ("ariaSort", "aria-sort"),
    ("ariaValueMax", "aria-valuemax"),
    ("ariaValueMin", "aria-valuemin"),
    ("ariaValueNow", "aria-valuenow"),
    ("ariaValueText", "aria-valuetext"),
];

pub(crate) fn choose_sentinel_prefix(body: &str) -> String {
    let mut prefix = String::from("__amamo_static_");
    while body.contains(&prefix) {
        prefix.push_str("x_");
    }
    prefix
}

// Only collapse Markdown containers made entirely of literal elements and
// text. Authored JSX, expressions, imported media and embedded placeholders
// must go through the normal MDX transform.
fn static_element_count(node: &HastNode) -> Option<usize> {
    match node {
        HastNode::Text(text) if !text.value.is_empty() => Some(0),
        HastNode::Element(element) => element
            .children
            .iter()
            .try_fold(1, |total, child| Some(total + static_element_count(child)?)),
        _ => None,
    }
}

// The compact representation pays for its helper sooner on deeply nested
// Markdown containers than on already compact inline token calls.
const MIN_CONTAINER_ELEMENTS: usize = 7;
const MIN_HIGHLIGHT_ELEMENTS: usize = 12;

pub(crate) fn pack_markdown_containers(
    node: &mut HastNode,
    prefix: &str,
    subtrees: &mut Vec<Arc<CompiledStaticSubtree>>,
) {
    if let HastNode::Element(element) = node
        && matches!(element.tag_name.as_str(), "dl" | "table" | "ul" | "ol")
        && static_element_count(node).is_some_and(|count| count >= MIN_CONTAINER_ELEMENTS)
    {
        let index = subtrees.len();
        subtrees.push(Arc::new(emit_static_hast(node, true)));
        *node = HastNode::MdxExpression(MdxExpression {
            value: format!("{prefix}{index}__"),
            position: None,
            stops: Vec::new(),
        });
    } else if let Some(children) = node.children_mut() {
        for child in children {
            pack_markdown_containers(child, prefix, subtrees);
        }
    }
}

// Render at the original call site so provider overrides and custom JSX runtimes
// see the same elements and fresh props (including style) on every render.
const RENDER_PACKED: &str = r#"(_components, data) {
    const [descriptors, root] = data;
    function render(node) {
        if (node === null || typeof node === "string") return node;
        const [tag, template] = descriptors[node[0]];
        const props = {...template};
        if (typeof props.style === "object") props.style = {...props.style};
        if (node.length === 2) props.children = render(node[1]);
        if (node.length > 2) props.children = node.slice(1).map(render);
        return (node.length > 2 ? _jsxs : _jsx)(_components[tag], props);
    }
    return render(root);
}
"#;

pub(crate) fn compile_static_hast(node: &HastNode) -> CompiledStaticSubtree {
    let packed = matches!(node, HastNode::Element(element) if element.tag_name == "pre")
        && static_element_count(node).is_some_and(|count| count >= MIN_HIGHLIGHT_ELEMENTS);
    emit_static_hast(node, packed)
}

// Encoded nodes are [descriptor index, ...children]. Identical [tag, props]
// descriptors, especially Shiki token styles, are stored once per subtree.
fn emit_static_hast(node: &HastNode, packed: bool) -> CompiledStaticSubtree {
    let mut emitter = StaticJsxEmitter {
        js: String::with_capacity(1024),
        packed,
        descriptors: HashMap::new(),
        seen_tags: HashSet::with_capacity(8),
        style_cache: HashMap::with_capacity(16),
        tags: Vec::with_capacity(8),
        uses_jsx: false,
        uses_jsxs: false,
    };
    emitter.emit_node(node);
    if packed {
        let mut descriptors = vec![""; emitter.descriptors.len()];
        for (props, index) in &emitter.descriptors {
            descriptors[*index] = props;
        }
        emitter.js = format!("[[{}],{}]", descriptors.join(","), emitter.js);
    }
    CompiledStaticSubtree {
        packed,
        js: emitter.js,
        tags: emitter.tags,
        uses_jsx: emitter.uses_jsx,
        uses_jsxs: emitter.uses_jsxs,
    }
}

struct StaticJsxEmitter {
    js: String,
    packed: bool,
    descriptors: HashMap<String, usize>,
    seen_tags: HashSet<String>,
    style_cache: HashMap<String, Option<String>>,
    tags: Vec<String>,
    uses_jsx: bool,
    uses_jsxs: bool,
}

impl StaticJsxEmitter {
    fn emit_node(&mut self, node: &HastNode) {
        match node {
            HastNode::Element(element) => self.emit_element(element),
            HastNode::Text(text) => push_js_string(&mut self.js, &text.value),
            _ => self.js.push_str("null"),
        }
    }

    fn emit_element(&mut self, element: &Element) {
        if self.seen_tags.insert(element.tag_name.clone()) {
            self.tags.push(element.tag_name.clone());
        }

        if self.packed {
            self.uses_jsx = true;
            self.uses_jsxs = true;
            let start = self.js.len();
            self.js.push('[');
            push_js_string(&mut self.js, &element.tag_name);
            self.js.push_str(",{");
            self.emit_props(element);
            self.js.push_str("}]");
            let next = self.descriptors.len();
            let index = self
                .descriptors
                .entry(self.js.split_off(start))
                .or_insert(next);
            let _ = write!(self.js, "[{index}");
            for child in &element.children {
                self.js.push(',');
                self.emit_node(child);
            }
            self.js.push(']');
            return;
        }
        let is_multi = element.children.len() > 1;
        if is_multi {
            self.uses_jsxs = true;
            self.js.push_str("_jsxs(_components.");
        } else {
            self.uses_jsx = true;
            self.js.push_str("_jsx(_components.");
        }
        if is_simple_js_ident(&element.tag_name) {
            self.js.push_str(&element.tag_name);
        } else {
            // Strip the trailing `.` and use bracket notation for non-identifier tag names.
            self.js.pop();
            self.js.push('[');
            push_js_string(&mut self.js, &element.tag_name);
            self.js.push(']');
        }
        self.js.push_str(", {");

        let need_comma = self.emit_props(element);
        if !element.children.is_empty() {
            if need_comma {
                self.js.push_str(", ");
            }
            self.js.push_str("children: ");
            if element.children.len() == 1 {
                self.emit_node(&element.children[0]);
            } else {
                self.js.push('[');
                for (index, child) in element.children.iter().enumerate() {
                    if index > 0 {
                        self.js.push_str(", ");
                    }
                    self.emit_node(child);
                }
                self.js.push(']');
            }
        }

        self.js.push_str("})");
    }

    fn emit_props(&mut self, element: &Element) -> bool {
        let mut need_comma = false;
        for (raw_name, value) in &element.properties {
            if matches!(value, PropertyValue::Boolean(false)) {
                continue;
            }
            if need_comma {
                self.js.push_str(", ");
            }
            need_comma = true;

            let attr_name = prop_to_attr_name(raw_name);
            if !self.packed && is_simple_js_ident(&attr_name) {
                self.js.push_str(&attr_name);
            } else {
                push_js_string(&mut self.js, &attr_name);
            }
            self.js.push_str(": ");

            match value {
                PropertyValue::Boolean(true) => self.js.push_str("true"),
                PropertyValue::Boolean(false) => {}
                PropertyValue::String(s) if attr_name == "style" => {
                    if let Some(style_js) = self.format_style_cached(s) {
                        self.js.push_str(&style_js);
                    } else {
                        push_js_string(&mut self.js, s);
                    }
                }
                PropertyValue::String(s) => push_js_string(&mut self.js, s),
                PropertyValue::SpaceSeparated(values) => {
                    push_js_joined_string(&mut self.js, values, " ");
                }
                PropertyValue::CommaSeparated(values) => {
                    push_js_joined_string(&mut self.js, values, ", ");
                }
            }
        }

        need_comma
    }

    fn format_style_cached(&mut self, style: &str) -> Option<String> {
        if let Some(cached) = self.style_cache.get(style) {
            return cached.clone();
        }
        let formatted = format_react_style_js(style);
        self.style_cache.insert(style.to_owned(), formatted.clone());
        formatted
    }
}

fn format_react_style_js(style: &str) -> Option<String> {
    let mut out = String::with_capacity(style.len() + 16);
    out.push('{');
    let mut count = 0usize;
    for declaration in style.split(';') {
        if declaration.trim().is_empty() {
            continue;
        }
        let (name, value) = declaration.split_once(':')?;
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            return None;
        }
        if count > 0 {
            out.push_str(", ");
        }
        count += 1;
        let react_name = react_style_name(name);
        push_js_string(&mut out, &react_name);
        out.push_str(": ");
        push_js_string(&mut out, value);
    }
    if count == 0 {
        return None;
    }
    out.push('}');
    Some(out)
}

fn prop_to_attr_name(prop: &str) -> String {
    if prop.len() > 4 && prop.starts_with("data") {
        let mut result = String::with_capacity(prop.len() + 2);
        let bytes = prop.as_bytes();
        let mut index = 4;
        let mut start = index;
        let mut valid = true;

        result.push_str("data");

        while index < bytes.len() {
            let byte = bytes[index];
            let mut dash = index == 4;

            match byte {
                b'A'..=b'Z' => dash = true,
                b'-' | b'.' | b':' | b'0'..=b'9' | b'a'..=b'z' => {}
                _ => {
                    valid = false;
                    break;
                }
            }

            if dash {
                result.push_str(&prop[start..index]);
                if byte != b'-' {
                    result.push('-');
                }
                result.push(char::from(byte.to_ascii_lowercase()));
                start = index + 1;
            }

            index += 1;
        }

        if valid {
            result.push_str(&prop[start..]);
            return result;
        }
    }

    PROP_TO_REACT_PROP
        .iter()
        .find(|(k, _)| *k == prop)
        .or_else(|| {
            PROP_TO_ATTR_EXCEPTIONS_SHARED
                .iter()
                .find(|(k, _)| *k == prop)
        })
        .map_or_else(|| prop.to_owned(), |(_, v)| (*v).to_owned())
}

fn is_simple_js_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
}

fn push_js_joined_string(out: &mut String, parts: &[String], sep: &str) {
    out.push('"');
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push_str(sep);
        }
        push_js_escaped_body(out, part);
    }
    out.push('"');
}

fn push_js_string(out: &mut String, value: &str) {
    out.push('"');
    push_js_escaped_body(out, value);
    out.push('"');
}

fn push_js_escaped_body(out: &mut String, value: &str) {
    let bytes = value.as_bytes();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        let escape = match byte {
            b'"' => Some("\\\""),
            b'\\' => Some("\\\\"),
            b'\n' => Some("\\n"),
            b'\r' => Some("\\r"),
            b'\t' => Some("\\t"),
            0x00..=0x1f => None, // handled below
            // UTF-8 lead byte 0xE2 may start U+2028 (E2 80 A8) or U+2029 (E2 80 A9)
            0xE2 if index + 2 < bytes.len()
                && bytes[index + 1] == 0x80
                && matches!(bytes[index + 2], 0xA8 | 0xA9) =>
            {
                if index > start {
                    out.push_str(&value[start..index]);
                }
                if bytes[index + 2] == 0xA8 {
                    out.push_str("\\u2028");
                } else {
                    out.push_str("\\u2029");
                }
                index += 3;
                start = index;
                continue;
            }
            _ => {
                index += 1;
                continue;
            }
        };
        if index > start {
            out.push_str(&value[start..index]);
        }
        if let Some(esc) = escape {
            out.push_str(esc);
        } else {
            let _ = write!(out, "\\u{byte:04x}");
        }
        index += 1;
        start = index;
    }
    if start < bytes.len() {
        out.push_str(&value[start..]);
    }
}

/// Ensures the compiled SWC `Module` imports `_jsx`/`_jsxs` and declares every HTML/SVG tag
/// referenced by `static_subtrees` inside `_createMdxContent`'s `_components` object.
pub(crate) fn patch_swc_for_static_subtrees(
    body: &mut Vec<ModuleItem>,
    subtrees: &[Arc<CompiledStaticSubtree>],
    config: &NativeMdxConfig,
) {
    if subtrees.is_empty() {
        return;
    }

    let mut needed_tags: Vec<&str> = Vec::new();
    let mut seen_tags: HashSet<&str> = HashSet::new();
    let mut need_jsx = false;
    let mut need_jsxs = false;

    for subtree in subtrees {
        need_jsx |= subtree.uses_jsx;
        need_jsxs |= subtree.uses_jsxs;
        for tag in &subtree.tags {
            if seen_tags.insert(tag.as_str()) {
                needed_tags.push(tag.as_str());
            }
        }
    }

    ensure_jsx_runtime_imports(body, &config.jsx_import_source, need_jsx, need_jsxs);
    ensure_components_in_create_mdx_content(body, &needed_tags, &config.provider_import_source);
}

fn ensure_jsx_runtime_imports(
    body: &mut Vec<ModuleItem>,
    jsx_import_source: &str,
    need_jsx: bool,
    need_jsxs: bool,
) {
    let runtime_source = format!("{jsx_import_source}/jsx-runtime");
    for item in body.iter_mut() {
        if let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item
            && import.src.value.as_ref() == runtime_source.as_str()
        {
            let mut has_jsx = false;
            let mut has_jsxs = false;
            for spec in &import.specifiers {
                if let ImportSpecifier::Named(named) = spec {
                    if named.local.sym.as_ref() == "_jsx" {
                        has_jsx = true;
                    } else if named.local.sym.as_ref() == "_jsxs" {
                        has_jsxs = true;
                    }
                }
            }
            if need_jsx && !has_jsx {
                import.specifiers.push(named_import("jsx", "_jsx"));
            }
            if need_jsxs && !has_jsxs {
                import.specifiers.push(named_import("jsxs", "_jsxs"));
            }
            return;
        }
    }

    let mut specifiers = Vec::new();
    if need_jsx {
        specifiers.push(named_import("jsx", "_jsx"));
    }
    if need_jsxs {
        specifiers.push(named_import("jsxs", "_jsxs"));
    }
    if !specifiers.is_empty() {
        body.insert(
            0,
            ModuleItem::ModuleDecl(ModuleDecl::Import(ImportDecl {
                span: DUMMY_SP,
                specifiers,
                src: Box::new(Str {
                    span: DUMMY_SP,
                    value: runtime_source.into(),
                    raw: None,
                }),
                type_only: false,
                with: None,
                phase: ImportPhase::Evaluation,
            })),
        );
    }
}

fn named_import(imported: &str, local: &str) -> ImportSpecifier {
    ImportSpecifier::Named(ImportNamedSpecifier {
        span: DUMMY_SP,
        local: Ident::new_no_ctxt(local.into(), DUMMY_SP),
        imported: Some(ModuleExportName::Ident(Ident::new_no_ctxt(
            imported.into(),
            DUMMY_SP,
        ))),
        is_type_only: false,
    })
}

fn ensure_components_in_create_mdx_content(
    body: &mut Vec<ModuleItem>,
    needed_tags: &[&str],
    provider_import_source: &str,
) {
    if needed_tags.is_empty() {
        return;
    }

    let mut inserted_new_components = false;
    for item in body.iter_mut() {
        let ModuleItem::Stmt(Stmt::Decl(Decl::Fn(fn_decl))) = item else {
            continue;
        };
        if fn_decl.ident.sym.as_ref() != "_createMdxContent" {
            continue;
        }
        let Some(fn_body) = fn_decl.function.body.as_mut() else {
            return;
        };

        // Check if `const _components = Object.assign({ ... }, ...)` already exists.
        for stmt in &mut fn_body.stmts {
            let Stmt::Decl(Decl::Var(var_decl)) = stmt else {
                continue;
            };
            for declarator in &mut var_decl.decls {
                let Pat::Ident(binding) = &declarator.name else {
                    continue;
                };
                if binding.id.sym.as_ref() != "_components" {
                    continue;
                }
                if let Some(init) = declarator.init.as_mut()
                    && let Expr::Call(call) = init.as_mut()
                    && let Some(first_arg) = call.args.first_mut()
                    && let Expr::Object(object_lit) = first_arg.expr.as_mut()
                {
                    append_missing_component_props(object_lit, needed_tags);
                    return;
                }
            }
        }

        // Otherwise synthesize `const _components = Object.assign({ ... }, [_provideComponents(),] props.components);`
        let mut object_lit = ObjectLit {
            span: DUMMY_SP,
            props: Vec::with_capacity(needed_tags.len()),
        };
        append_missing_component_props(&mut object_lit, needed_tags);

        let mut args = vec![ExprOrSpread {
            spread: None,
            expr: Box::new(Expr::Object(object_lit)),
        }];
        if !provider_import_source.is_empty() {
            args.push(ExprOrSpread {
                spread: None,
                expr: Box::new(Expr::Call(CallExpr {
                    span: DUMMY_SP,
                    ctxt: SyntaxContext::empty(),
                    callee: Callee::Expr(Box::new(Expr::Ident(Ident::new_no_ctxt(
                        "_provideComponents".into(),
                        DUMMY_SP,
                    )))),
                    args: Vec::new(),
                    type_args: None,
                })),
            });
        }
        args.push(ExprOrSpread {
            spread: None,
            expr: Box::new(Expr::Member(MemberExpr {
                span: DUMMY_SP,
                obj: Box::new(Expr::Ident(Ident::new_no_ctxt("props".into(), DUMMY_SP))),
                prop: MemberProp::Ident(IdentName::new("components".into(), DUMMY_SP)),
            })),
        });

        let assign_call = Expr::Call(CallExpr {
            span: DUMMY_SP,
            ctxt: SyntaxContext::empty(),
            callee: Callee::Expr(Box::new(Expr::Member(MemberExpr {
                span: DUMMY_SP,
                obj: Box::new(Expr::Ident(Ident::new_no_ctxt("Object".into(), DUMMY_SP))),
                prop: MemberProp::Ident(IdentName::new("assign".into(), DUMMY_SP)),
            }))),
            args,
            type_args: None,
        });

        fn_body.stmts.insert(
            0,
            Stmt::Decl(Decl::Var(Box::new(VarDecl {
                span: DUMMY_SP,
                ctxt: SyntaxContext::empty(),
                kind: VarDeclKind::Const,
                declare: false,
                decls: vec![VarDeclarator {
                    span: DUMMY_SP,
                    name: Pat::Ident(BindingIdent {
                        id: Ident::new_no_ctxt("_components".into(), DUMMY_SP),
                        type_ann: None,
                    }),
                    init: Some(Box::new(assign_call)),
                    definite: false,
                }],
            }))),
        );
        inserted_new_components = true;
        break;
    }

    if inserted_new_components && !provider_import_source.is_empty() {
        let has_provider_import = body.iter().any(|item| {
            matches!(
                item,
                ModuleItem::ModuleDecl(ModuleDecl::Import(import))
                    if import.src.value.as_ref() == provider_import_source
            )
        });
        if !has_provider_import {
            body.insert(
                1.min(body.len()),
                ModuleItem::ModuleDecl(ModuleDecl::Import(ImportDecl {
                    span: DUMMY_SP,
                    specifiers: vec![named_import("useMDXComponents", "_provideComponents")],
                    src: Box::new(Str {
                        span: DUMMY_SP,
                        value: provider_import_source.into(),
                        raw: None,
                    }),
                    type_only: false,
                    with: None,
                    phase: ImportPhase::Evaluation,
                })),
            );
        }
    }
}

fn append_missing_component_props(object_lit: &mut ObjectLit, needed_tags: &[&str]) {
    let mut existing: HashSet<String> = HashSet::with_capacity(object_lit.props.len());
    for prop in &object_lit.props {
        if let PropOrSpread::Prop(prop) = prop
            && let Prop::KeyValue(kv) = prop.as_ref()
        {
            match &kv.key {
                PropName::Ident(ident) => {
                    existing.insert(ident.sym.to_string());
                }
                PropName::Str(s) => {
                    existing.insert(s.value.to_string());
                }
                _ => {}
            }
        }
    }

    for &tag in needed_tags {
        if !existing.insert(tag.to_owned()) {
            continue;
        }
        let key = if is_simple_js_ident(tag) {
            PropName::Ident(IdentName::new(tag.into(), DUMMY_SP))
        } else {
            PropName::Str(Str {
                span: DUMMY_SP,
                value: tag.into(),
                raw: None,
            })
        };
        object_lit
            .props
            .push(PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp {
                key,
                value: Box::new(Expr::Lit(Lit::Str(Str {
                    span: DUMMY_SP,
                    value: tag.into(),
                    raw: None,
                }))),
            }))));
    }
}

/// Replaces every `{prefix}{index}__` placeholder emitted by SWC with the pre-compiled static
/// JSX expression in a single linear pass.
pub(crate) fn splice_static_subtrees(
    module: String,
    prefix: &str,
    subtrees: &[Arc<CompiledStaticSubtree>],
    parse_data: bool,
) -> String {
    if subtrees.is_empty() {
        return module;
    }
    let extra: usize = subtrees.iter().map(|s| s.js.len()).sum();
    let mut output = String::with_capacity(module.len() + extra);
    let mut cursor = 0usize;
    while let Some(rel) = module[cursor..].find(prefix) {
        let start = cursor + rel;
        let digits_start = start + prefix.len();
        if let Some(end_rel) = module[digits_start..].find("__")
            && let Ok(index) = module[digits_start..digits_start + end_rel].parse::<usize>()
            && let Some(subtree) = subtrees.get(index)
        {
            output.push_str(&module[cursor..start]);
            if subtree.packed {
                output.push_str(prefix);
                output.push_str("render(_components,");
                if parse_data {
                    output.push_str("globalThis.JSON.parse(");
                    push_js_string(&mut output, &subtree.js);
                    output.push(')');
                } else {
                    output.push_str(&subtree.js);
                }
                output.push(')');
            } else {
                output.push_str(&subtree.js);
            }
            cursor = digits_start + end_rel + 2;
            continue;
        }
        output.push_str(&module[cursor..digits_start]);
        cursor = digits_start;
    }
    output.push_str(&module[cursor..]);
    if subtrees.iter().any(|tree| tree.packed) {
        output.push_str("\nfunction ");
        output.push_str(prefix);
        output.push_str("render");
        output.push_str(RENDER_PACKED);
    }
    output
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mdxjs::hast::{Element, Node, PropertyValue, Text};

    use super::{choose_sentinel_prefix, compile_static_hast, splice_static_subtrees};

    #[test]
    fn compiles_static_hast_with_react_svg_and_style_props() {
        let tree = Node::Element(Element {
            tag_name: "span".into(),
            properties: vec![
                (
                    "className".into(),
                    PropertyValue::SpaceSeparated(vec!["amamo-math".into()]),
                ),
                (
                    "ariaLabel".into(),
                    PropertyValue::String("x + \"y\"".into()),
                ),
                ("dataMeta".into(), PropertyValue::String("k=v".into())),
                (
                    "style".into(),
                    PropertyValue::String("line-height:0;--shiki-dark:#fff".into()),
                ),
            ],
            children: vec![
                Node::Element(Element {
                    tag_name: "path".into(),
                    properties: vec![
                        (
                            "strokeLineCap".into(),
                            PropertyValue::String("round".into()),
                        ),
                        (
                            "strokeDashArray".into(),
                            PropertyValue::String("2 2".into()),
                        ),
                    ],
                    children: vec![],
                    position: None,
                }),
                Node::Text(Text {
                    value: "a\nb\u{2028}c".into(),
                    position: None,
                }),
            ],
            position: None,
        });

        let compiled = compile_static_hast(&tree);
        assert!(compiled.uses_jsx);
        assert!(compiled.uses_jsxs);
        assert_eq!(compiled.tags, vec!["span", "path"]);
        assert!(compiled.js.contains("\"aria-label\": \"x + \\\"y\\\"\""));
        assert!(compiled.js.contains("\"data-meta\": \"k=v\""));
        assert!(compiled.js.contains("strokeLinecap: \"round\""));
        assert!(compiled.js.contains("strokeDasharray: \"2 2\""));
        assert!(
            compiled
                .js
                .contains("style: {\"lineHeight\": \"0\", \"--shiki-dark\": \"#fff\"}")
        );
        assert!(compiled.js.contains("\"a\\nb\\u2028c\""));

        let prefix = choose_sentinel_prefix("contains __amamo_static_ already");
        assert_ne!(prefix, "__amamo_static_");
        let spliced = splice_static_subtrees(
            format!("return {prefix}0__;"),
            &prefix,
            &[Arc::new(compiled)],
            true,
        );
        assert!(spliced.starts_with("return _jsxs(_components.span,"));
    }
}
