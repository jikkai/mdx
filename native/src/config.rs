use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use jsonschema::{Draft, Validator};
use serde::Deserialize;
use serde_json::Value;

use crate::Diagnostic;

const MAX_CACHED_VALIDATORS: usize = 256;

fn validator_cache() -> &'static RwLock<HashMap<[u8; 32], Arc<Validator>>> {
    static CACHE: OnceLock<RwLock<HashMap<[u8; 32], Arc<Validator>>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeCollectionConfig {
    pub schema: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeConfig {
    pub cache: NativeCacheConfig,
    pub collections: HashMap<String, NativeCollectionConfig>,
    pub derived: NativeDerivedConfig,
    pub highlight: NativeHighlightConfig,
    pub manifests: HashMap<String, NativeManifestConfig>,
    pub media: NativeMediaConfig,
    pub mdx: NativeMdxConfig,
    pub root: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NativeCacheConfig {
    pub directory: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeManifestConfig {
    pub collections: Vec<String>,
    pub fields: HashMap<String, ManifestField>,
    pub key: Option<String>,
    pub output: String,
    #[serde(default)]
    pub sort: Vec<ManifestSort>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ManifestField {
    Path(String),
    Projection(Projection),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Projection {
    pub default: Option<Value>,
    pub from: String,
    pub transform: Option<ProjectionTransform>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
pub enum ProjectionTransform {
    #[serde(rename = "exists")]
    Exists,
    #[serde(rename = "mediaUrl")]
    MediaUrl,
    #[serde(rename = "sha256")]
    Sha256,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestSort {
    pub direction: Option<SortDirection>,
    pub field: String,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMdxConfig {
    pub extensions: NativeMdxExtensionsConfig,
    pub gfm: bool,
    pub hard_breaks: bool,
    pub jsx_import_source: String,
    pub math: NativeMathConfig,
    pub provider_import_source: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeRubyConfig {
    pub enabled: bool,
    pub lang: Option<String>,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeMdxExtensionsConfig {
    pub abbreviations: NativeAbbreviationsConfig,
    pub alerts: NativeAlertsConfig,
    pub autolink_headings: NativeAutolinkHeadingsConfig,
    pub autolink_literals: Option<bool>,
    pub containers: NativeContainersConfig,
    pub definition_lists: bool,
    pub emphasis_dots: bool,
    pub external_links: NativeExternalLinksConfig,
    pub figures: NativeFiguresConfig,
    pub footnotes: bool,
    pub heading_ids: bool,
    pub inserted: bool,
    pub mark: bool,
    pub ruby: NativeRubyConfig,
    pub single_tilde_strikethrough: Option<bool>,
    pub smartypants: NativeSmartypantsConfig,
    pub spoiler: bool,
    pub strikethrough: Option<bool>,
    pub subscripts: bool,
    pub superscripts: bool,
    pub tables: Option<bool>,
    pub task_lists: bool,
    pub wiki_links: NativeWikiLinksConfig,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeAbbreviationsConfig {
    pub definitions: HashMap<String, String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeAlertsConfig {
    pub enabled: bool,
    pub foldable: bool,
    pub types: Vec<String>,
}

impl Default for NativeAlertsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            foldable: true,
            types: vec![
                "note".into(),
                "tip".into(),
                "important".into(),
                "warning".into(),
                "caution".into(),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AutolinkHeadingBehavior {
    #[default]
    Append,
    Prepend,
    Wrap,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeAutolinkHeadingsConfig {
    pub behavior: AutolinkHeadingBehavior,
    pub enabled: bool,
    pub label: String,
}

impl Default for NativeAutolinkHeadingsConfig {
    fn default() -> Self {
        Self {
            behavior: AutolinkHeadingBehavior::Append,
            enabled: false,
            label: "#".into(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeContainersConfig {
    pub enabled: bool,
    pub names: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeExternalLinksConfig {
    pub enabled: bool,
    pub protocols: Vec<String>,
    pub rel: Vec<String>,
    pub target: String,
}

impl Default for NativeExternalLinksConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            protocols: vec!["http".into(), "https".into()],
            rel: vec!["noopener".into(), "noreferrer".into()],
            target: "_blank".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum FigureCaption {
    Alt,
    Title,
    #[default]
    TitleOrAlt,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeFiguresConfig {
    pub caption: FigureCaption,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SmartypantsDashes {
    Inverted,
    None,
    #[default]
    Oldschool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeSmartypantsConfig {
    pub dashes: SmartypantsDashes,
    pub ellipses: bool,
    pub enabled: bool,
    pub quotes: bool,
}

impl Default for NativeSmartypantsConfig {
    fn default() -> Self {
        Self {
            dashes: SmartypantsDashes::Oldschool,
            ellipses: true,
            enabled: false,
            quotes: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WikiLinkSlugify {
    #[default]
    Github,
    Preserve,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NativeWikiLinksConfig {
    pub base_path: String,
    pub enabled: bool,
    pub slugify: WikiLinkSlugify,
    pub suffix: String,
}

impl Default for NativeWikiLinksConfig {
    fn default() -> Self {
        Self {
            base_path: "/".into(),
            enabled: false,
            slugify: WikiLinkSlugify::Github,
            suffix: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMathConfig {
    pub enabled: bool,
    #[serde(default)]
    pub macros: HashMap<String, String>,
    pub single_dollar: bool,
}

impl Default for NativeMathConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            macros: HashMap::new(),
            single_dollar: true,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDerivedConfig {
    pub last_modified: bool,
    pub reading_time: bool,
}

#[derive(Debug, Deserialize)]
pub struct NativeHighlightConfig {
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MediaMissing {
    Error,
    Warn,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NativeMediaConfig {
    pub attributes: HashMap<String, Vec<String>>,
    pub enabled: bool,
    pub missing: MediaMissing,
}

impl Default for NativeMediaConfig {
    fn default() -> Self {
        Self {
            attributes: HashMap::from([
                ("audio".into(), vec!["src".into()]),
                ("embed".into(), vec!["src".into()]),
                ("img".into(), vec!["src".into(), "srcset".into()]),
                ("object".into(), vec!["data".into()]),
                ("source".into(), vec!["src".into(), "srcset".into()]),
                ("track".into(), vec!["src".into()]),
                ("video".into(), vec!["src".into(), "poster".into()]),
            ]),
            enabled: true,
            missing: MediaMissing::Error,
        }
    }
}

pub fn compile_validator(
    file: Option<&str>,
    schema: &Value,
) -> Result<Arc<Validator>, Vec<Diagnostic>> {
    let key = schema_fingerprint(schema);
    if let Ok(cache) = validator_cache().read()
        && let Some(validator) = cache.get(&key)
    {
        return Ok(Arc::clone(validator));
    }

    let validator = Arc::new(
        jsonschema::options()
            .with_draft(Draft::Draft202012)
            .build(schema)
            .map_err(|error| {
                vec![Diagnostic::error(
                    "AMAMO_SCHEMA_INVALID",
                    file,
                    format!("Invalid JSON Schema: {error}"),
                )]
            })?,
    );

    if let Ok(mut cache) = validator_cache().write() {
        if cache.len() >= MAX_CACHED_VALIDATORS {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&validator));
    }

    Ok(validator)
}

fn schema_fingerprint(schema: &Value) -> [u8; 32] {
    let bytes = serde_json::to_vec(schema).unwrap_or_default();
    *blake3::hash(&bytes).as_bytes()
}

pub fn apply_schema_defaults_and_validate_with(
    file: &str,
    value: &mut Value,
    schema: &Value,
    validator: &Validator,
) -> Result<(), Vec<Diagnostic>> {
    apply_defaults(value, schema);
    let diagnostics = validator
        .iter_errors(value)
        .map(|error| {
            Diagnostic::error(
                "AMAMO_SCHEMA_INVALID",
                Some(file),
                format!("{} at {}", error, error.instance_path()),
            )
        })
        .collect::<Vec<_>>();

    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

pub fn apply_schema_defaults_and_validate(
    file: &str,
    value: &mut Value,
    config: &NativeCollectionConfig,
) -> Result<(), Vec<Diagnostic>> {
    let validator = compile_validator(Some(file), &config.schema)?;
    apply_schema_defaults_and_validate_with(file, value, &config.schema, &validator)
}

fn apply_defaults(instance: &mut Value, schema: &Value) {
    if let (Some(object), Some(properties)) = (
        instance.as_object_mut(),
        schema.get("properties").and_then(Value::as_object),
    ) {
        for (name, property_schema) in properties {
            if !object.contains_key(name)
                && let Some(default) = property_schema.get("default")
            {
                object.insert(name.clone(), default.clone());
            }
            if let Some(value) = object.get_mut(name) {
                apply_defaults(value, property_schema);
            }
        }
    }

    if let (Some(items), Some(item_schema)) = (instance.as_array_mut(), schema.get("items")) {
        for item in items {
            apply_defaults(item, item_schema);
        }
    }

    if let Some(all_of) = schema.get("allOf").and_then(Value::as_array) {
        for child_schema in all_of {
            apply_defaults(instance, child_schema);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{NativeCollectionConfig, NativeMdxConfig, apply_schema_defaults_and_validate};

    fn collection(schema: serde_json::Value) -> NativeCollectionConfig {
        NativeCollectionConfig { schema }
    }

    #[test]
    fn reads_math_and_extensions_from_mdx_configuration() {
        let config = serde_json::from_value::<NativeMdxConfig>(json!({
            "extensions": {
                "definitionLists": true,
                "footnotes": false,
                "headingIds": true,
                "ruby": { "enabled": true, "lang": "ja" },
                "taskLists": false
            },
            "gfm": true,
            "hardBreaks": false,
            "jsxImportSource": "react",
            "math": {
                "enabled": true,
                "macros": { "\\RR": "\\mathbb{R}" },
                "singleDollar": false
            },
            "providerImportSource": ""
        }))
        .unwrap();

        assert!(config.extensions.definition_lists);
        assert!(!config.extensions.footnotes);
        assert!(config.extensions.heading_ids);
        assert!(config.extensions.ruby.enabled);
        assert_eq!(config.extensions.ruby.lang.as_deref(), Some("ja"));
        assert!(!config.extensions.task_lists);
        assert!(config.math.enabled);
        assert_eq!(
            config.math.macros.get("\\RR").map(String::as_str),
            Some("\\mathbb{R}")
        );
        assert!(!config.math.single_dollar);
    }

    #[test]
    fn applies_declared_defaults_without_coercion() {
        let config = collection(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "draft": { "type": "boolean", "default": false }
            },
            "required": ["title"]
        }));
        let mut value = json!({ "title": "Hello" });

        apply_schema_defaults_and_validate("/project/post.mdx", &mut value, &config).unwrap();

        assert_eq!(value["draft"], false);
    }

    #[test]
    fn rejects_a_schema_type_mismatch() {
        let config = collection(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": { "draft": { "type": "boolean" } }
        }));
        let mut value = json!({ "draft": "false" });

        let diagnostics =
            apply_schema_defaults_and_validate("/project/post.mdx", &mut value, &config)
                .unwrap_err();

        assert_eq!(diagnostics[0].code, "AMAMO_SCHEMA_INVALID");
        assert_eq!(diagnostics[0].file.as_deref(), Some("/project/post.mdx"));
    }
}
