use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::sync::{Arc, OnceLock, RwLock};

use mdxjs::hast::{Element, MdxExpression, Node, PropertyValue};
use ratex_layout::{LayoutOptions, layout, to_display_list};
use ratex_parser::{ParseNode, Parser};
use ratex_svg::{SvgColorSyntax, SvgOptions, render_to_svg_with_color_syntax};
use ratex_types::color::Color;
use ratex_types::math_style::MathStyle;
use serde::ser::{
    self, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
    SerializeTuple, SerializeTupleStruct, SerializeTupleVariant, Serializer,
};

use crate::Diagnostic;
use crate::config::NativeMathConfig;
use crate::static_jsx::{CompiledStaticSubtree, compile_static_hast};

const MAX_CACHED_FORMULAS: usize = 4096;

#[derive(Clone, PartialEq, Eq, Hash)]
struct MathCacheKey {
    display: bool,
    macros_fingerprint: [u8; 32],
    tex: String,
}

struct CachedMath {
    compiled: OnceLock<Arc<CompiledStaticSubtree>>,
    node: Node,
}

impl CachedMath {
    fn new(node: Node) -> Self {
        Self {
            compiled: OnceLock::new(),
            node,
        }
    }

    fn compiled_subtree(&self) -> Arc<CompiledStaticSubtree> {
        Arc::clone(
            self.compiled
                .get_or_init(|| Arc::new(compile_static_hast(&self.node))),
        )
    }
}

fn math_cache() -> &'static RwLock<HashMap<MathCacheKey, Arc<CachedMath>>> {
    static CACHE: OnceLock<RwLock<HashMap<MathCacheKey, Arc<CachedMath>>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Shared per-batch math context that lazily validates configured macros at most once per batch
/// and computes a deterministic BLAKE3 fingerprint for the process-wide rendered SVG HAST cache.
#[derive(Default)]
pub(crate) struct MathBatchContext {
    validated: OnceLock<Result<[u8; 32], MathError>>,
}

impl MathBatchContext {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn macros_fingerprint(&self, macros: &HashMap<String, String>) -> Result<[u8; 32], MathError> {
        self.validated
            .get_or_init(|| {
                validate_macros(macros)?;
                Ok(compute_macros_fingerprint(macros))
            })
            .clone()
    }
}

fn compute_macros_fingerprint(macros: &HashMap<String, String>) -> [u8; 32] {
    if macros.is_empty() {
        return [0u8; 32];
    }
    let mut entries: Vec<(&str, &str)> = macros
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    entries.sort_unstable_by_key(|(k, _)| *k);
    let mut hasher = blake3::Hasher::new();
    for (name, expansion) in entries {
        hasher.update(name.as_bytes());
        hasher.update(&[0]);
        hasher.update(expansion.as_bytes());
        hasher.update(&[0]);
    }
    *hasher.finalize().as_bytes()
}

const MAX_TEX_BYTES: usize = 64 * 1024;
const MAX_MACRO_BYTES: usize = 1024;
const MAX_MACROS_BYTES: usize = 16 * 1024;
const MAX_EXPANDED_TOKENS: usize = 100_000;
const MAX_AST_BYTES: usize = 8 * 1024 * 1024;
const MAX_AST_NODES: usize = 100_000;
const MAX_ARRAY_CELLS: usize = 100_000;
const MAX_DISPLAY_ITEMS: usize = 10_000;
const MAX_DIMENSION_EM: f64 = 10_000.0;
const MAX_SVG_BYTES: usize = 16 * 1024 * 1024;
const MAX_SVG_NODES: usize = 100_000;
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

// RaTeX only accepts numeric colors. Its supported explicit alpha syntax uses n/255, so this
// opacity cannot collide with an authored color while still surviving six-decimal SVG output.
const INHERITED_COLOR: Color = Color::new(1.0 / 255.0, 2.0 / 255.0, 3.0 / 255.0, 0.123_456);
const INHERITED_PAINT: &str = "rgb(1,2,3)";
const INHERITED_OPACITY: &str = "0.123456";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MathError {
    Parse(String),
    InvalidSvg(String),
}

impl MathError {
    pub(crate) const fn code(&self) -> &'static str {
        match self {
            Self::Parse(_) => "AMAMO_MATH_PARSE",
            Self::InvalidSvg(_) => "AMAMO_MATH_RENDER",
        }
    }
}

impl fmt::Display for MathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(message) => write!(formatter, "Could not parse math expression: {message}"),
            Self::InvalidSvg(message) => {
                write!(
                    formatter,
                    "Could not produce self-contained math SVG: {message}"
                )
            }
        }
    }
}

impl Error for MathError {}

pub(crate) fn replace_math_with_context(
    tree: &mut Node,
    file: &str,
    config: &NativeMathConfig,
    context: &MathBatchContext,
    sentinel_prefix: &str,
    static_subtrees: &mut Vec<Arc<CompiledStaticSubtree>>,
) -> Result<(), Vec<Diagnostic>> {
    if !config.enabled {
        return Ok(());
    }
    replace_math_inner(
        tree,
        file,
        config,
        context,
        sentinel_prefix,
        static_subtrees,
        false,
    )
}

fn replace_math_inner(
    tree: &mut Node,
    file: &str,
    config: &NativeMathConfig,
    context: &MathBatchContext,
    sentinel_prefix: &str,
    static_subtrees: &mut Vec<Arc<CompiledStaticSubtree>>,
    inside_heading: bool,
) -> Result<(), Vec<Diagnostic>> {
    let source =
        math_source(tree).map(|(tex, display)| (tex.to_owned(), display, tree.position().cloned()));
    if let Some((tex, display, position)) = source {
        let cached =
            render_math_cached(&tex, display, &config.macros, context).map_err(|error| {
                vec![Diagnostic::error(
                    error.code(),
                    Some(file),
                    error.to_string(),
                )]
            })?;
        if inside_heading {
            let mut replacement = cached.node.clone();
            replacement.position_set(position);
            *tree = replacement;
        } else {
            let id = static_subtrees.len();
            static_subtrees.push(cached.compiled_subtree());
            *tree = Node::MdxExpression(MdxExpression {
                value: format!("{sentinel_prefix}{id}__"),
                position: None,
                stops: Vec::new(),
            });
        }
        return Ok(());
    }

    let child_inside_heading = inside_heading
        || matches!(
            tree,
            Node::Element(element)
                if matches!(
                    element.tag_name.as_str(),
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                )
        );
    if let Some(children) = tree.children_mut() {
        for child in children {
            replace_math_inner(
                child,
                file,
                config,
                context,
                sentinel_prefix,
                static_subtrees,
                child_inside_heading,
            )?;
        }
    }
    Ok(())
}

#[allow(dead_code)]
pub(crate) fn render_math(
    tex: &str,
    display: bool,
    macros: &HashMap<String, String>,
) -> Result<Node, MathError> {
    let context = MathBatchContext::new();
    render_math_cached(tex, display, macros, &context).map(|cached| cached.node.clone())
}

fn render_math_cached(
    tex: &str,
    display: bool,
    macros: &HashMap<String, String>,
    context: &MathBatchContext,
) -> Result<Arc<CachedMath>, MathError> {
    if tex.len() > MAX_TEX_BYTES {
        return Err(MathError::Parse(format!(
            "formula exceeds the {MAX_TEX_BYTES}-byte limit"
        )));
    }
    reject_mutating_commands(tex)?;
    let macros_fingerprint = context.macros_fingerprint(macros)?;

    let cache_key = MathCacheKey {
        display,
        macros_fingerprint,
        tex: tex.to_owned(),
    };
    if let Ok(cache) = math_cache().read()
        && let Some(cached) = cache.get(&cache_key)
    {
        return Ok(Arc::clone(cached));
    }

    validate_expanded_tokens(tex, macros)?;

    let mut parser = parser_with_macros(tex, macros);
    let parsed = parser
        .parse()
        .map_err(|error| MathError::Parse(error.to_string()))?;
    validate_ast_structure(&parsed)?;

    let style = if display {
        MathStyle::Display
    } else {
        MathStyle::Text
    };
    let options = LayoutOptions::default()
        .with_style(style)
        .with_color(INHERITED_COLOR);
    let layout_box = layout(&parsed, &options);
    let display_list = to_display_list(&layout_box);
    let total_height = display_list.height + display_list.depth;
    if !valid_dimension(display_list.width)
        || !valid_dimension(display_list.height)
        || !valid_dimension(display_list.depth)
        || !valid_dimension(total_height)
    {
        return Err(MathError::InvalidSvg(
            "RaTeX returned invalid layout dimensions".into(),
        ));
    }
    if display_list.items.len() > MAX_DISPLAY_ITEMS {
        return Err(MathError::InvalidSvg(format!(
            "formula exceeds the {MAX_DISPLAY_ITEMS}-item render limit"
        )));
    }

    let svg = render_to_svg_with_color_syntax(
        &display_list,
        &SvgOptions {
            font_size: 1.0,
            padding: 0.0,
            stroke_width: 0.04,
            embed_glyphs: true,
            font_dir: String::new(),
        },
        SvgColorSyntax::Rgb,
    );
    if svg.len() > MAX_SVG_BYTES {
        return Err(MathError::InvalidSvg(format!(
            "rendered SVG exceeds the {MAX_SVG_BYTES}-byte limit"
        )));
    }

    let svg = parse_svg(&svg, display_list.width, total_height)?;
    let depth = format_number(display_list.depth);
    let (tag_name, class_name, style) = if display {
        (
            "div",
            "amamo-math amamo-math-display",
            "overflow-x:auto;text-align:center;line-height:0".into(),
        )
    } else {
        (
            "span",
            "amamo-math amamo-math-inline",
            format!("display:inline-block;line-height:0;vertical-align:-{depth}em"),
        )
    };

    let rendered = Arc::new(CachedMath::new(Node::Element(Element {
        tag_name: tag_name.into(),
        properties: vec![
            (
                "className".into(),
                PropertyValue::SpaceSeparated(
                    class_name.split_whitespace().map(str::to_owned).collect(),
                ),
            ),
            ("role".into(), PropertyValue::String("math".into())),
            ("ariaLabel".into(), PropertyValue::String(tex.into())),
            ("style".into(), PropertyValue::String(style)),
        ],
        children: vec![Node::Element(svg)],
        position: None,
    })));

    if let Ok(mut cache) = math_cache().write() {
        if cache.len() >= MAX_CACHED_FORMULAS {
            cache.clear();
        }
        cache.insert(cache_key, Arc::clone(&rendered));
    }

    Ok(rendered)
}

fn validate_macros(macros: &HashMap<String, String>) -> Result<(), MathError> {
    let mut macro_bytes = 0usize;
    for (name, expansion) in macros {
        if !valid_macro_name(name) {
            return Err(MathError::Parse(format!(
                "macro name {name:?} must be one TeX control sequence"
            )));
        }
        if expansion.len() > MAX_MACRO_BYTES {
            return Err(MathError::Parse(format!(
                "macro {name:?} exceeds the {MAX_MACRO_BYTES}-byte limit"
            )));
        }
        macro_bytes = macro_bytes
            .checked_add(name.len())
            .and_then(|bytes| bytes.checked_add(expansion.len()))
            .ok_or_else(|| MathError::Parse("configured macros are too large".into()))?;
        if macro_bytes > MAX_MACROS_BYTES {
            return Err(MathError::Parse(format!(
                "configured macros exceed the {MAX_MACROS_BYTES}-byte total limit"
            )));
        }
        reject_mutating_commands(expansion)?;
        if contains_parameter_token(expansion) {
            return Err(MathError::Parse(format!(
                "parameterized macro {name:?} is not supported"
            )));
        }
    }
    validate_macro_dependencies(macros)
}

fn validate_macro_dependencies(macros: &HashMap<String, String>) -> Result<(), MathError> {
    let names: HashSet<&str> = macros.keys().map(String::as_str).collect();
    let mut dependencies: HashMap<&str, HashSet<&str>> = macros
        .iter()
        .map(|(name, expansion)| {
            (
                name.as_str(),
                TexTokens::new(expansion)
                    .filter(|token| names.contains(token))
                    .collect(),
            )
        })
        .collect();

    while !dependencies.is_empty() {
        let resolved: Vec<&str> = dependencies
            .iter()
            .filter_map(|(name, dependencies)| dependencies.is_empty().then_some(*name))
            .collect();
        if resolved.is_empty() {
            return Err(MathError::Parse(
                "configured macros contain a dependency cycle".into(),
            ));
        }
        for name in &resolved {
            dependencies.remove(name);
        }
        for remaining in dependencies.values_mut() {
            for name in &resolved {
                remaining.remove(name);
            }
        }
    }
    Ok(())
}

fn parser_with_macros<'a>(tex: &'a str, macros: &HashMap<String, String>) -> Parser<'a> {
    let mut parser = Parser::new(tex);
    for (name, expansion) in macros {
        parser.gullet.set_text_macro(name, expansion);
    }
    parser
}

fn validate_expanded_tokens(tex: &str, macros: &HashMap<String, String>) -> Result<(), MathError> {
    let mut parser = parser_with_macros(tex, macros);
    let mut token_count = 0usize;
    loop {
        let token = parser
            .gullet
            .expand_next_token()
            .map_err(|error| MathError::Parse(error.to_string()))?;
        if token.is_eof() {
            return Ok(());
        }
        token_count += 1;
        if token_count > MAX_EXPANDED_TOKENS {
            return Err(MathError::Parse(format!(
                "formula exceeds the {MAX_EXPANDED_TOKENS}-expanded token limit"
            )));
        }
    }
}

const MUTATING_COMMANDS: &[&str] = &[
    "\\def",
    "\\edef",
    "\\futurelet",
    "\\gdef",
    "\\global",
    "\\let",
    "\\long",
    "\\newcommand",
    "\\providecommand",
    "\\renewcommand",
    "\\xdef",
];

fn reject_mutating_commands(source: &str) -> Result<(), MathError> {
    if let Some(command) = TexTokens::new(source).find(|token| MUTATING_COMMANDS.contains(token)) {
        return Err(MathError::Parse(format!(
            "dynamic macro command {command:?} is not supported"
        )));
    }
    Ok(())
}

fn contains_parameter_token(source: &str) -> bool {
    let mut tokens = TexTokens::new(source).peekable();
    while let Some(token) = tokens.next() {
        if token == "#"
            && tokens.peek().is_some_and(|token| {
                matches!(*token, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
            })
        {
            return true;
        }
    }
    false
}

struct TexTokens<'a> {
    offset: usize,
    source: &'a str,
}

impl<'a> TexTokens<'a> {
    const fn new(source: &'a str) -> Self {
        Self { offset: 0, source }
    }
}

impl<'a> Iterator for TexTokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let start = self.offset;
        let character = self.source.get(start..)?.chars().next()?;
        self.offset += character.len_utf8();
        if character == '\\' {
            let next = self.source.get(self.offset..)?.chars().next();
            if let Some(next) = next {
                self.offset += next.len_utf8();
                if next.is_ascii_alphabetic() || next == '@' {
                    while let Some(character) = self.source.get(self.offset..)?.chars().next() {
                        if !character.is_ascii_alphabetic() && character != '@' {
                            break;
                        }
                        self.offset += character.len_utf8();
                    }
                }
            }
        }
        self.source.get(start..self.offset)
    }
}

fn valid_macro_name(name: &str) -> bool {
    if name.len() < 2 || name.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return false;
    }
    let mut tokens = TexTokens::new(name);
    tokens.next() == Some(name) && name.starts_with('\\') && tokens.next().is_none()
}

/// Zero-allocation streaming `serde::Serializer` that enforces `MAX_AST_BYTES`, `MAX_AST_NODES`,
/// and `MAX_ARRAY_CELLS` in a single pass directly over `ratex_parser::ParseNode` without
/// serializing to a JSON byte buffer or building a `serde_json::Value` tree.
fn validate_ast_structure(parsed: &[ParseNode]) -> Result<(), MathError> {
    let mut state = AstBudgetState::default();
    parsed
        .serialize(AstBudgetSerializer {
            state: &mut state,
            capture: ValueCapture::None,
        })
        .map_err(AstSerError::into_math_error)
}

#[derive(Default)]
struct AstBudgetState {
    array_cells: usize,
    bytes: usize,
    node_count: usize,
}

impl AstBudgetState {
    fn add_bytes(&mut self, n: usize) -> Result<(), AstSerError> {
        self.bytes = self.bytes.saturating_add(n);
        if self.bytes > MAX_AST_BYTES {
            return Err(AstSerError::Math(MathError::Parse(format!(
                "expanded formula exceeds the {MAX_AST_BYTES}-byte AST limit"
            ))));
        }
        Ok(())
    }
}

#[derive(Debug)]
enum AstSerError {
    Custom(String),
    Math(MathError),
}

impl AstSerError {
    fn into_math_error(self) -> MathError {
        match self {
            Self::Math(error) => error,
            Self::Custom(_) => MathError::Parse("RaTeX returned an invalid math AST".into()),
        }
    }
}

impl fmt::Display for AstSerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Custom(message) => formatter.write_str(message),
            Self::Math(error) => fmt::Display::fmt(error, formatter),
        }
    }
}

impl Error for AstSerError {}

impl ser::Error for AstSerError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::Custom(msg.to_string())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldKey {
    Body,
    Mode,
    Other,
    Type,
}

#[derive(Default)]
struct BodyMeasure {
    is_array: bool,
    max_columns: usize,
    rows: usize,
}

enum ValueCapture<'a> {
    Body(&'a mut BodyMeasure),
    BodyRow(&'a mut usize),
    None,
    TypeField(&'a mut TypeFieldState),
}

#[derive(Default)]
struct TypeFieldState {
    is_array: bool,
    is_string: bool,
}

struct AstBudgetSerializer<'a, 'b> {
    capture: ValueCapture<'b>,
    state: &'a mut AstBudgetState,
}

struct AstKeySerializer<'a> {
    field: FieldKey,
    state: &'a mut AstBudgetState,
}

impl Serializer for AstKeySerializer<'_> {
    type Ok = FieldKey;
    type Error = AstSerError;
    type SerializeSeq = ser::Impossible<FieldKey, AstSerError>;
    type SerializeTuple = ser::Impossible<FieldKey, AstSerError>;
    type SerializeTupleStruct = ser::Impossible<FieldKey, AstSerError>;
    type SerializeTupleVariant = ser::Impossible<FieldKey, AstSerError>;
    type SerializeMap = ser::Impossible<FieldKey, AstSerError>;
    type SerializeStruct = ser::Impossible<FieldKey, AstSerError>;
    type SerializeStructVariant = ser::Impossible<FieldKey, AstSerError>;

    fn serialize_bool(self, _: bool) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_i8(self, _: i8) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_i16(self, _: i16) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_i32(self, _: i32) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_i64(self, _: i64) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_u8(self, _: u8) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_u16(self, _: u16) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_u32(self, _: u32) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_u64(self, _: u64) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_f32(self, _: f32) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_f64(self, _: f64) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_char(self, v: char) -> Result<FieldKey, AstSerError> {
        self.state.add_bytes(v.len_utf8() + 2)?;
        Ok(FieldKey::Other)
    }
    fn serialize_str(mut self, v: &str) -> Result<FieldKey, AstSerError> {
        self.state.add_bytes(v.len() + 2)?;
        self.field = match v {
            "mode" => FieldKey::Mode,
            "type" => FieldKey::Type,
            "body" => FieldKey::Body,
            _ => FieldKey::Other,
        };
        Ok(self.field)
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<FieldKey, AstSerError> {
        self.state.add_bytes(v.len())?;
        Ok(FieldKey::Other)
    }
    fn serialize_none(self) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<FieldKey, AstSerError> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<FieldKey, AstSerError> {
        self.serialize_str(variant)
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<FieldKey, AstSerError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<FieldKey, AstSerError> {
        Ok(FieldKey::Other)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, AstSerError> {
        Err(AstSerError::Custom("non-string map key".into()))
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, AstSerError> {
        Err(AstSerError::Custom("non-string map key".into()))
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, AstSerError> {
        Err(AstSerError::Custom("non-string map key".into()))
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, AstSerError> {
        Err(AstSerError::Custom("non-string map key".into()))
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, AstSerError> {
        Err(AstSerError::Custom("non-string map key".into()))
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, AstSerError> {
        Err(AstSerError::Custom("non-string map key".into()))
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, AstSerError> {
        Err(AstSerError::Custom("non-string map key".into()))
    }
}

struct AstSeqValidator<'a, 'b> {
    capture: ValueCapture<'b>,
    count: usize,
    state: &'a mut AstBudgetState,
}

impl AstSeqValidator<'_, '_> {
    fn serialize_item<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), AstSerError> {
        if self.count > 0 {
            self.state.add_bytes(1)?;
        }
        self.count += 1;
        match &mut self.capture {
            ValueCapture::Body(measure) => {
                let mut row_len = 0usize;
                value.serialize(AstBudgetSerializer {
                    state: self.state,
                    capture: ValueCapture::BodyRow(&mut row_len),
                })?;
                measure.rows += 1;
                measure.max_columns = measure.max_columns.max(row_len);
                Ok(())
            }
            ValueCapture::BodyRow(row_len) => {
                **row_len += 1;
                value.serialize(AstBudgetSerializer {
                    state: self.state,
                    capture: ValueCapture::None,
                })
            }
            ValueCapture::None | ValueCapture::TypeField(_) => {
                value.serialize(AstBudgetSerializer {
                    state: self.state,
                    capture: ValueCapture::None,
                })
            }
        }
    }

    fn finish(self) -> Result<(), AstSerError> {
        self.state.add_bytes(1)
    }
}

impl SerializeSeq for AstSeqValidator<'_, '_> {
    type Ok = ();
    type Error = AstSerError;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), AstSerError> {
        self.serialize_item(value)
    }
    fn end(self) -> Result<(), AstSerError> {
        self.finish()
    }
}

impl SerializeTuple for AstSeqValidator<'_, '_> {
    type Ok = ();
    type Error = AstSerError;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), AstSerError> {
        self.serialize_item(value)
    }
    fn end(self) -> Result<(), AstSerError> {
        self.finish()
    }
}

impl SerializeTupleStruct for AstSeqValidator<'_, '_> {
    type Ok = ();
    type Error = AstSerError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), AstSerError> {
        self.serialize_item(value)
    }
    fn end(self) -> Result<(), AstSerError> {
        self.finish()
    }
}

impl SerializeTupleVariant for AstSeqValidator<'_, '_> {
    type Ok = ();
    type Error = AstSerError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), AstSerError> {
        self.serialize_item(value)
    }
    fn end(self) -> Result<(), AstSerError> {
        self.state.add_bytes(2)
    }
}

struct AstMapValidator<'a> {
    body: Option<BodyMeasure>,
    count: usize,
    current_key: FieldKey,
    extra_close_brace: bool,
    has_mode: bool,
    state: &'a mut AstBudgetState,
    type_field: TypeFieldState,
}

impl AstMapValidator<'_> {
    fn serialize_field_value<T: ?Sized + Serialize>(
        &mut self,
        key: FieldKey,
        value: &T,
    ) -> Result<(), AstSerError> {
        self.state.add_bytes(1)?; // `:`
        match key {
            FieldKey::Mode => {
                self.has_mode = true;
                value.serialize(AstBudgetSerializer {
                    state: self.state,
                    capture: ValueCapture::None,
                })
            }
            FieldKey::Type => value.serialize(AstBudgetSerializer {
                state: self.state,
                capture: ValueCapture::TypeField(&mut self.type_field),
            }),
            FieldKey::Body => {
                let mut measure = BodyMeasure::default();
                value.serialize(AstBudgetSerializer {
                    state: self.state,
                    capture: ValueCapture::Body(&mut measure),
                })?;
                self.body = Some(measure);
                Ok(())
            }
            FieldKey::Other => value.serialize(AstBudgetSerializer {
                state: self.state,
                capture: ValueCapture::None,
            }),
        }
    }

    fn finish(self) -> Result<(), AstSerError> {
        self.state
            .add_bytes(if self.extra_close_brace { 2 } else { 1 })?;
        if self.has_mode && self.type_field.is_string {
            self.state.node_count += 1;
            if self.state.node_count > MAX_AST_NODES {
                return Err(AstSerError::Math(MathError::Parse(format!(
                    "expanded formula exceeds the {MAX_AST_NODES}-node AST limit"
                ))));
            }
        }
        if self.type_field.is_array {
            let Some(measure) = self.body.filter(|measure| measure.is_array) else {
                return Err(AstSerError::Math(MathError::Parse(
                    "RaTeX returned an invalid array AST".into(),
                )));
            };
            let cells = measure.rows.saturating_mul(measure.max_columns);
            self.state.array_cells = self.state.array_cells.saturating_add(cells);
            if self.state.array_cells > MAX_ARRAY_CELLS {
                return Err(AstSerError::Math(MathError::Parse(format!(
                    "arrays exceed the {MAX_ARRAY_CELLS}-cell layout limit"
                ))));
            }
        }
        Ok(())
    }
}

impl SerializeMap for AstMapValidator<'_> {
    type Ok = ();
    type Error = AstSerError;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), AstSerError> {
        if self.count > 0 {
            self.state.add_bytes(1)?;
        }
        self.count += 1;
        self.current_key = key.serialize(AstKeySerializer {
            state: self.state,
            field: FieldKey::Other,
        })?;
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), AstSerError> {
        self.serialize_field_value(self.current_key, value)
    }

    fn end(self) -> Result<(), AstSerError> {
        self.finish()
    }
}

impl SerializeStruct for AstMapValidator<'_> {
    type Ok = ();
    type Error = AstSerError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), AstSerError> {
        if self.count > 0 {
            self.state.add_bytes(1)?;
        }
        self.count += 1;
        self.state.add_bytes(key.len() + 2)?;
        let field_key = match key {
            "mode" => FieldKey::Mode,
            "type" => FieldKey::Type,
            "body" => FieldKey::Body,
            _ => FieldKey::Other,
        };
        self.serialize_field_value(field_key, value)
    }

    fn end(self) -> Result<(), AstSerError> {
        self.finish()
    }
}

impl SerializeStructVariant for AstMapValidator<'_> {
    type Ok = ();
    type Error = AstSerError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), AstSerError> {
        SerializeStruct::serialize_field(self, key, value)
    }

    fn end(self) -> Result<(), AstSerError> {
        self.finish()
    }
}

impl<'a, 'b> Serializer for AstBudgetSerializer<'a, 'b> {
    type Ok = ();
    type Error = AstSerError;
    type SerializeSeq = AstSeqValidator<'a, 'b>;
    type SerializeTuple = AstSeqValidator<'a, 'b>;
    type SerializeTupleStruct = AstSeqValidator<'a, 'b>;
    type SerializeTupleVariant = AstSeqValidator<'a, 'b>;
    type SerializeMap = AstMapValidator<'a>;
    type SerializeStruct = AstMapValidator<'a>;
    type SerializeStructVariant = AstMapValidator<'a>;

    fn serialize_bool(self, v: bool) -> Result<(), AstSerError> {
        self.state.add_bytes(if v { 4 } else { 5 })
    }
    fn serialize_i8(self, _: i8) -> Result<(), AstSerError> {
        self.state.add_bytes(2)
    }
    fn serialize_i16(self, _: i16) -> Result<(), AstSerError> {
        self.state.add_bytes(3)
    }
    fn serialize_i32(self, _: i32) -> Result<(), AstSerError> {
        self.state.add_bytes(4)
    }
    fn serialize_i64(self, _: i64) -> Result<(), AstSerError> {
        self.state.add_bytes(4)
    }
    fn serialize_u8(self, _: u8) -> Result<(), AstSerError> {
        self.state.add_bytes(2)
    }
    fn serialize_u16(self, _: u16) -> Result<(), AstSerError> {
        self.state.add_bytes(3)
    }
    fn serialize_u32(self, _: u32) -> Result<(), AstSerError> {
        self.state.add_bytes(4)
    }
    fn serialize_u64(self, _: u64) -> Result<(), AstSerError> {
        self.state.add_bytes(4)
    }
    fn serialize_f32(self, _: f32) -> Result<(), AstSerError> {
        self.state.add_bytes(5)
    }
    fn serialize_f64(self, _: f64) -> Result<(), AstSerError> {
        self.state.add_bytes(5)
    }
    fn serialize_char(self, v: char) -> Result<(), AstSerError> {
        self.state.add_bytes(v.len_utf8() + 2)
    }
    fn serialize_str(self, v: &str) -> Result<(), AstSerError> {
        self.state.add_bytes(v.len() + 2)?;
        if let ValueCapture::TypeField(type_field) = self.capture {
            type_field.is_string = true;
            type_field.is_array = v == "array";
        }
        Ok(())
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<(), AstSerError> {
        self.state.add_bytes(v.len() * 2 + 2)
    }
    fn serialize_none(self) -> Result<(), AstSerError> {
        self.state.add_bytes(4)
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), AstSerError> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), AstSerError> {
        self.state.add_bytes(4)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), AstSerError> {
        self.state.add_bytes(4)
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<(), AstSerError> {
        self.serialize_str(variant)
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), AstSerError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), AstSerError> {
        self.state.add_bytes(variant.len() + 5)?;
        value.serialize(AstBudgetSerializer {
            state: self.state,
            capture: ValueCapture::None,
        })
    }
    fn serialize_seq(mut self, _: Option<usize>) -> Result<Self::SerializeSeq, AstSerError> {
        self.state.add_bytes(1)?;
        if let ValueCapture::Body(measure) = &mut self.capture {
            measure.is_array = true;
        }
        Ok(AstSeqValidator {
            capture: self.capture,
            count: 0,
            state: self.state,
        })
    }
    fn serialize_tuple(mut self, _: usize) -> Result<Self::SerializeTuple, AstSerError> {
        self.state.add_bytes(1)?;
        if let ValueCapture::Body(measure) = &mut self.capture {
            measure.is_array = true;
        }
        Ok(AstSeqValidator {
            capture: self.capture,
            count: 0,
            state: self.state,
        })
    }
    fn serialize_tuple_struct(
        mut self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, AstSerError> {
        self.state.add_bytes(1)?;
        if let ValueCapture::Body(measure) = &mut self.capture {
            measure.is_array = true;
        }
        Ok(AstSeqValidator {
            capture: self.capture,
            count: 0,
            state: self.state,
        })
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, AstSerError> {
        self.state.add_bytes(variant.len() + 5)?;
        Ok(AstSeqValidator {
            capture: ValueCapture::None,
            count: 0,
            state: self.state,
        })
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, AstSerError> {
        self.state.add_bytes(1)?;
        Ok(AstMapValidator {
            body: None,
            count: 0,
            current_key: FieldKey::Other,
            extra_close_brace: false,
            has_mode: false,
            state: self.state,
            type_field: TypeFieldState::default(),
        })
    }
    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, AstSerError> {
        self.state.add_bytes(1)?;
        Ok(AstMapValidator {
            body: None,
            count: 0,
            current_key: FieldKey::Other,
            extra_close_brace: false,
            has_mode: false,
            state: self.state,
            type_field: TypeFieldState::default(),
        })
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, AstSerError> {
        self.state.add_bytes(variant.len() + 5)?;
        Ok(AstMapValidator {
            body: None,
            count: 0,
            current_key: FieldKey::Other,
            extra_close_brace: true,
            has_mode: false,
            state: self.state,
            type_field: TypeFieldState::default(),
        })
    }
}

fn math_source(node: &Node) -> Option<(&str, bool)> {
    let Node::Element(element) = node else {
        return None;
    };
    if element.tag_name == "code" && has_math_classes(element, "math-inline") {
        return only_text(element).map(|tex| (tex, false));
    }
    if element.tag_name != "pre" || !element.properties.is_empty() {
        return None;
    }
    let [Node::Element(code)] = element.children.as_slice() else {
        return None;
    };
    if code.tag_name != "code" || !has_math_classes(code, "math-display") {
        return None;
    }
    only_text(code)
        .and_then(|tex| tex.strip_suffix('\n'))
        .map(|tex| (tex, true))
}

fn has_math_classes(element: &Element, marker: &str) -> bool {
    matches!(
        element.properties.as_slice(),
        [(name, PropertyValue::SpaceSeparated(classes))]
            if name == "className"
                && classes.as_slice() == ["language-math", marker]
    )
}

fn only_text(element: &Element) -> Option<&str> {
    let [Node::Text(text)] = element.children.as_slice() else {
        return None;
    };
    Some(&text.value)
}

fn parse_svg(source: &str, width: f64, height: f64) -> Result<Element, MathError> {
    let document = roxmltree::Document::parse(source)
        .map_err(|error| MathError::InvalidSvg(format!("invalid XML: {error}")))?;
    let root = document.root_element();
    if root.tag_name().name() != "svg" || root.tag_name().namespace() != Some(SVG_NAMESPACE) {
        return Err(MathError::InvalidSvg(
            "rendered document must have an SVG root".into(),
        ));
    }
    for attribute in root.attributes() {
        if attribute.namespace().is_some()
            || !matches!(attribute.name(), "viewBox" | "width" | "height")
        {
            return Err(unsafe_attribute("svg", attribute.name()));
        }
    }
    let view_box = root
        .attribute("viewBox")
        .filter(|value| valid_number_list(value, 4))
        .ok_or_else(|| MathError::InvalidSvg("SVG root has an invalid viewBox".into()))?;

    let mut node_count = 1;
    let mut children = Vec::new();
    for child in root.children() {
        if let Some(converted) = convert_svg_child(child, &mut node_count)? {
            children.push(converted);
        }
    }

    Ok(Element {
        tag_name: "svg".into(),
        properties: vec![
            ("xmlns".into(), PropertyValue::String(SVG_NAMESPACE.into())),
            ("viewBox".into(), PropertyValue::String(view_box.into())),
            (
                "width".into(),
                PropertyValue::String(format!("{}em", format_number(width))),
            ),
            (
                "height".into(),
                PropertyValue::String(format!("{}em", format_number(height))),
            ),
            ("ariaHidden".into(), PropertyValue::String("true".into())),
            ("focusable".into(), PropertyValue::String("false".into())),
        ],
        children,
        position: None,
    })
}

fn convert_svg_child(
    node: roxmltree::Node<'_, '_>,
    node_count: &mut usize,
) -> Result<Option<Node>, MathError> {
    if node.is_text() {
        return if node.text().is_none_or(|text| text.trim().is_empty()) {
            Ok(None)
        } else {
            Err(MathError::InvalidSvg(
                "SVG contains text instead of embedded glyph paths".into(),
            ))
        };
    }
    if !node.is_element() {
        return Err(MathError::InvalidSvg(
            "SVG contains comments or processing instructions".into(),
        ));
    }
    *node_count += 1;
    if *node_count > MAX_SVG_NODES {
        return Err(MathError::InvalidSvg(format!(
            "SVG exceeds the {MAX_SVG_NODES}-node limit"
        )));
    }
    if node.tag_name().namespace() != Some(SVG_NAMESPACE) {
        return Err(MathError::InvalidSvg(
            "SVG contains an element from another namespace".into(),
        ));
    }

    let tag_name = node.tag_name().name();
    if !matches!(tag_name, "path" | "line" | "rect" | "image") {
        return Err(MathError::InvalidSvg(format!(
            "SVG element <{tag_name}> is not allowed"
        )));
    }
    let inherited_fill = inherited_paint(&node, "fill", "fill-opacity");
    let inherited_stroke = inherited_paint(&node, "stroke", "stroke-opacity");
    let inherited_opacity =
        tag_name == "image" && node.attribute("opacity") == Some(INHERITED_OPACITY);
    let mut properties = Vec::with_capacity(node.attributes().len());
    for attribute in node.attributes() {
        if let Some(converted) = convert_svg_attribute(
            tag_name,
            attribute,
            inherited_fill,
            inherited_stroke,
            inherited_opacity,
        )? {
            properties.push(converted);
        }
    }
    let mut children = Vec::new();
    for child in node.children() {
        if let Some(converted) = convert_svg_child(child, node_count)? {
            children.push(converted);
        }
    }

    Ok(Some(Node::Element(Element {
        tag_name: tag_name.into(),
        properties,
        children,
        position: None,
    })))
}

fn convert_svg_attribute(
    tag_name: &str,
    attribute: roxmltree::Attribute<'_, '_>,
    inherited_fill: bool,
    inherited_stroke: bool,
    inherited_opacity: bool,
) -> Result<Option<(String, PropertyValue)>, MathError> {
    let name = attribute.name();
    let value = attribute.value();
    if attribute.namespace().is_some()
        || (name.len() >= 2 && name.as_bytes()[..2].eq_ignore_ascii_case(b"on"))
        || !allowed_attribute(tag_name, name)
    {
        return Err(unsafe_attribute(tag_name, name));
    }
    if name == "href" && !valid_embedded_png(value) {
        return Err(MathError::InvalidSvg(
            "SVG image must use an embedded PNG data URL".into(),
        ));
    }
    validate_attribute_value(name, value)?;

    if (name == "fill-opacity" && inherited_fill)
        || (name == "stroke-opacity" && inherited_stroke)
        || (name == "opacity" && inherited_opacity)
    {
        return Ok(None);
    }
    let value = if (name == "fill" && inherited_fill) || (name == "stroke" && inherited_stroke) {
        "currentColor"
    } else {
        value
    };
    Ok(Some((
        hast_attribute_name(name).into(),
        PropertyValue::String(value.into()),
    )))
}

fn inherited_paint(node: &roxmltree::Node<'_, '_>, paint: &str, opacity: &str) -> bool {
    node.attribute(paint) == Some(INHERITED_PAINT)
        && node.attribute(opacity) == Some(INHERITED_OPACITY)
}

fn allowed_attribute(tag_name: &str, name: &str) -> bool {
    match tag_name {
        "path" => matches!(
            name,
            "d" | "fill"
                | "fill-opacity"
                | "fill-rule"
                | "stroke"
                | "stroke-opacity"
                | "stroke-width"
                | "stroke-linecap"
                | "stroke-linejoin"
        ),
        "line" => matches!(
            name,
            "x1" | "y1"
                | "x2"
                | "y2"
                | "stroke"
                | "stroke-opacity"
                | "stroke-width"
                | "stroke-dasharray"
        ),
        "rect" => matches!(
            name,
            "x" | "y" | "width" | "height" | "fill" | "fill-opacity"
        ),
        "image" => matches!(
            name,
            "href" | "x" | "y" | "width" | "height" | "opacity" | "preserveAspectRatio"
        ),
        _ => false,
    }
}

fn validate_attribute_value(name: &str, value: &str) -> Result<(), MathError> {
    let valid = match name {
        "fill" | "stroke" => value == "none" || valid_rgb(value),
        "fill-opacity" | "stroke-opacity" | "opacity" => value
            .parse::<f64>()
            .is_ok_and(|number| number.is_finite() && (0.0..=1.0).contains(&number)),
        "d" => valid_path(value),
        "fill-rule" => value == "nonzero",
        "stroke-linecap" | "stroke-linejoin" => value == "round",
        "preserveAspectRatio" => value == "none",
        "stroke-dasharray" => valid_size_list(value, 2),
        "href" => true,
        "height" | "stroke-width" | "width" => value.parse::<f64>().is_ok_and(valid_dimension),
        _ => valid_coordinate(value),
    };
    if valid {
        Ok(())
    } else {
        Err(MathError::InvalidSvg(format!(
            "SVG attribute {name:?} has an invalid value"
        )))
    }
}

fn valid_rgb(value: &str) -> bool {
    value
        .strip_prefix("rgb(")
        .and_then(|value| value.strip_suffix(')'))
        .is_some_and(|channels| {
            let mut count = 0;
            let valid = channels.split(',').all(|channel| {
                count += 1;
                channel.parse::<u8>().is_ok()
            });
            valid && count == 3
        })
}

fn valid_number_list(value: &str, expected: usize) -> bool {
    let mut count = 0;
    let valid = value.split_ascii_whitespace().all(|number| {
        count += 1;
        valid_coordinate(number)
    });
    valid && count == expected
}

fn valid_size_list(value: &str, expected: usize) -> bool {
    let mut count = 0;
    let valid = value.split_ascii_whitespace().all(|number| {
        count += 1;
        number.parse::<f64>().is_ok_and(valid_dimension)
    });
    valid && count == expected
}

fn valid_path(value: &str) -> bool {
    let mut remaining = 0;
    for token in value.split_ascii_whitespace() {
        if token == "Z" {
            if remaining != 0 {
                return false;
            }
            continue;
        }

        let bytes = token.as_bytes();
        let number = if let Some(command) = bytes.first() {
            let coordinates = match command {
                b'M' | b'L' => 2,
                b'Q' => 4,
                b'C' => 6,
                _ => 0,
            };
            if coordinates > 0 {
                if remaining != 0 {
                    return false;
                }
                remaining = coordinates;
                &token[1..]
            } else {
                token
            }
        } else {
            return false;
        };
        if remaining == 0 || !valid_coordinate(number) {
            return false;
        }
        remaining -= 1;
    }
    remaining == 0
}

fn valid_coordinate(value: &str) -> bool {
    value
        .parse::<f64>()
        .is_ok_and(|number| number.is_finite() && number.abs() <= MAX_DIMENSION_EM)
}

fn valid_embedded_png(value: &str) -> bool {
    value
        .strip_prefix("data:image/png;base64,")
        .is_some_and(|payload| {
            !payload.is_empty()
                && payload
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        })
}

fn hast_attribute_name(name: &str) -> &str {
    match name {
        "fill-opacity" => "fillOpacity",
        "fill-rule" => "fillRule",
        "stroke-dasharray" => "strokeDashArray",
        "stroke-linecap" => "strokeLineCap",
        "stroke-linejoin" => "strokeLineJoin",
        "stroke-opacity" => "strokeOpacity",
        "stroke-width" => "strokeWidth",
        name => name,
    }
}

fn unsafe_attribute(tag_name: &str, attribute: &str) -> MathError {
    MathError::InvalidSvg(format!(
        "SVG attribute {attribute:?} is not allowed on <{tag_name}>"
    ))
}

fn valid_dimension(value: f64) -> bool {
    value.is_finite() && (0.0..=MAX_DIMENSION_EM).contains(&value)
}

fn format_number(value: f64) -> String {
    let value = format!("{value:.6}");
    let value = value.trim_end_matches('0').trim_end_matches('.');
    if value.is_empty() || value == "-0" {
        "0".into()
    } else {
        value.into()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use mdxjs::hast::{Node, PropertyValue};

    use super::{
        MAX_DIMENSION_EM, MAX_MACRO_BYTES, MAX_TEX_BYTES, MathError, parse_svg, render_math,
        valid_dimension, valid_number_list, valid_rgb,
    };

    #[test]
    fn renders_inline_math_as_accessible_self_contained_svg() {
        let node = render_math("x_2", false, &HashMap::new()).unwrap();
        let Node::Element(wrapper) = node else {
            panic!("math must render as an element");
        };
        assert_eq!(wrapper.tag_name, "span");
        assert!(has_property(&wrapper, "role", "math"));
        assert!(has_property(&wrapper, "ariaLabel", "x_2"));
        assert!(
            property(&wrapper, "style").is_some_and(|style| style.contains("vertical-align:-"))
        );

        let Some(Node::Element(svg)) = wrapper.children.first() else {
            panic!("math wrapper must contain an SVG");
        };
        assert_eq!(svg.tag_name, "svg");
        assert!(has_property(svg, "ariaHidden", "true"));
        assert!(has_property(svg, "focusable", "false"));
        assert!(contains_property_value(
            &Node::Element(svg.clone()),
            "currentColor"
        ));
        assert!(!contains_tag(&Node::Element(svg.clone()), "text"));
    }

    #[test]
    fn preserves_explicit_tex_color_that_matches_the_inherited_rgb() {
        let node = render_math(r"\color{#01020301}x", true, &HashMap::new()).unwrap();

        assert!(contains_property_value(&node, "rgb(1,2,3)"));
        assert!(contains_property_value(&node, "0.003922"));
        assert!(!contains_property_value(&node, "currentColor"));
    }

    #[test]
    fn restores_inherited_opacity_for_embedded_images() {
        let svg = parse_svg(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><image href="data:image/png;base64,AA==" x="0" y="0" width="1" height="1" opacity="0.123456" preserveAspectRatio="none"/></svg>"#,
            1.0,
            1.0,
        )
        .unwrap();
        let Some(Node::Element(image)) = svg.children.first() else {
            panic!("SVG must contain an image");
        };

        assert!(property(image, "opacity").is_none());
    }

    #[test]
    fn configured_macros_are_local_to_one_render() {
        let macros = HashMap::from([(r"\RR".into(), r"\mathbb{R}".into())]);
        render_math(r"\RR", false, &macros).unwrap();

        assert!(matches!(
            render_math(r"\RR", false, &HashMap::new()),
            Err(MathError::Parse(_))
        ));
    }

    #[test]
    fn rejects_dynamic_oversized_or_amplified_macros_before_layout() {
        for source in [r"\def\A{x}\A", r"\newcommand{\A}{x}\A", r"\let\A\alpha\A"] {
            assert!(matches!(
                render_math(source, false, &HashMap::new()),
                Err(MathError::Parse(_))
            ));
        }
        assert!(render_math(r"\\def", false, &HashMap::new()).is_ok());
        assert!(matches!(
            render_math(r"\url{x%y}\def\A{x}\A", false, &HashMap::new()),
            Err(MathError::Parse(_))
        ));

        let oversized = HashMap::from([(r"\A".into(), "x".repeat(MAX_MACRO_BYTES + 1))]);
        assert!(matches!(
            render_math(r"\A", false, &oversized),
            Err(MathError::Parse(_))
        ));
        let parameterized = HashMap::from([(r"\dup".into(), "#1#1".into())]);
        assert!(matches!(
            render_math(r"\dup{x}", false, &parameterized),
            Err(MathError::Parse(_))
        ));
        let color = HashMap::from([(r"\red".into(), r"\color{#f00}".into())]);
        assert!(render_math(r"\red x", false, &color).is_ok());

        let amplified = HashMap::from([(r"\many".into(), "x".repeat(MAX_MACRO_BYTES))]);
        let error = render_math(&r"\many".repeat(101), false, &amplified).unwrap_err();
        assert!(matches!(
            error,
            MathError::Parse(message) if message.contains("expanded token")
                || message.contains("Macro expansion resource limit exceeded")
        ));

        let cyclic = HashMap::from([(r"\cycle".into(), r"\cycle\cycle".into())]);
        let error = render_math(r"\cycle", false, &cyclic).unwrap_err();
        assert!(matches!(
            error,
            MathError::Parse(message) if message.contains("dependency cycle")
        ));
    }

    #[test]
    fn rejects_ragged_arrays_that_cumulatively_exceed_the_layout_cell_budget() {
        let columns = 501;
        let rows = 101;
        let alignment = "c".repeat(columns);
        let first_row = std::iter::repeat_n("x", columns)
            .collect::<Vec<_>>()
            .join("&");
        let empty_rows = r"\\".repeat(rows - 1);
        let array = format!(r"\begin{{array}}{{{alignment}}}{first_row}{empty_rows}\end{{array}}");
        let source = format!("{array}{array}");

        assert!(matches!(
            render_math(&source, true, &HashMap::new()),
            Err(MathError::Parse(_))
        ));
    }

    #[test]
    fn rejects_active_or_external_svg_content() {
        for source in [
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><script/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><text>x</text></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><image href="https://example.com/x.png" x="0" y="0" width="1" height="1" preserveAspectRatio="none"/></svg>"#,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><path d="M0 0Z" fill="rgb(0,0,0)" onload="alert(1)"/></svg>"#,
        ] {
            assert!(matches!(
                parse_svg(source, 1.0, 1.0),
                Err(MathError::InvalidSvg(_))
            ));
        }
    }

    #[test]
    fn rejects_oversized_formulas_and_malformed_numeric_attributes() {
        let oversized = "x".repeat(MAX_TEX_BYTES + 1);

        assert!(matches!(
            render_math(&oversized, false, &HashMap::new()),
            Err(MathError::Parse(_))
        ));
        assert!(!valid_rgb("rgb(1,2)"));
        assert!(!valid_number_list("0 0 1", 4));
        assert!(!valid_dimension(MAX_DIMENSION_EM + 1.0));
        assert!(matches!(
            render_math(r"\kern100000em x", false, &HashMap::new()),
            Err(MathError::InvalidSvg(_))
        ));
        assert!(matches!(
            render_math(r"\mathrlap{\rule{100000em}{1em}}x", false, &HashMap::new()),
            Err(MathError::InvalidSvg(_))
        ));
        assert!(matches!(
            parse_svg(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><path d="M10001 0 Z" fill="rgb(0,0,0)"/></svg>"#,
                1.0,
                1.0,
            ),
            Err(MathError::InvalidSvg(_))
        ));
    }

    fn property<'a>(element: &'a mdxjs::hast::Element, name: &str) -> Option<&'a str> {
        element
            .properties
            .iter()
            .find(|(property, _)| property == name)
            .and_then(|(_, value)| match value {
                PropertyValue::String(value) => Some(value.as_str()),
                _ => None,
            })
    }

    fn has_property(element: &mdxjs::hast::Element, name: &str, expected: &str) -> bool {
        property(element, name) == Some(expected)
    }

    fn contains_tag(node: &Node, expected: &str) -> bool {
        match node {
            Node::Element(element) => {
                element.tag_name == expected
                    || element
                        .children
                        .iter()
                        .any(|child| contains_tag(child, expected))
            }
            _ => false,
        }
    }

    fn contains_property_value(node: &Node, expected: &str) -> bool {
        match node {
            Node::Element(element) => {
                element.properties.iter().any(
                    |(_, value)| matches!(value, PropertyValue::String(value) if value == expected),
                ) || element
                    .children
                    .iter()
                    .any(|child| contains_property_value(child, expected))
            }
            _ => false,
        }
    }
}
