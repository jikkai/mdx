mod abbreviations;
mod alerts;
mod cache;
mod config;
mod containers;
mod content;
mod definition_lists;
mod document;
mod escape;
mod figures;
mod hast;
mod inline_marks;
mod links;
mod manifest;
mod math;
mod ruby;
mod smartypants;
mod static_jsx;
mod wiki_links;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use jsonschema::Validator;
use napi::bindgen_prelude::{Error, Result, Status};
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cache::{
    CacheKeyPrefix, prune as prune_cache_entries, read_document as read_cached_document,
    remove as remove_cache, write_document as write_cached_document,
};
use crate::config::{NativeCacheConfig, NativeConfig, NativeMdxConfig, compile_validator};
use crate::document::{
    ParsedFrontmatter, PreparedMdx, finish_mdx, parse_frontmatter_with_validator,
    prepare_mdx_with_context,
};
use crate::hast::{
    MediaBatchCache, decode_highlight_mappings, decode_highlights, decode_unique_hasts_compiled,
    inject_highlights_owned, inject_highlights_static,
};
use crate::manifest::{
    ManifestRecord, project_document, render_manifests as render_manifest_outputs,
};
use crate::math::MathBatchContext;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourcePoint {
    pub line: u32,
    pub column: u32,
    pub offset: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourceRange {
    pub start: SourcePoint,
    pub end: SourcePoint,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub file: Option<String>,
    pub range: Option<SourceRange>,
    pub message: String,
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn error(code: &str, file: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Error,
            file: file.map(str::to_owned),
            range: None,
            message: message.into(),
            hint: None,
        }
    }

    pub fn warning(code: &str, file: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Warning,
            file: file.map(str::to_owned),
            range: None,
            message: message.into(),
            hint: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentInput {
    collection: String,
    key: String,
    file: String,
    #[serde(default)]
    locale: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    source: String,
    modified_at: Option<String>,
}

struct PendingDocument {
    cache_key: String,
    cache_warning: Option<Diagnostic>,
    derived: Value,
    input: DocumentInput,
    parsed: ParsedFrontmatter,
    prepared: PreparedMdx,
    projections: Value,
}

enum PreparedDocument {
    Cached(Box<DocumentRecord>),
    Pending(Box<PendingDocument>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DocumentMetadata {
    pub(crate) cached: bool,
    pub(crate) collection: String,
    pub(crate) key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) locale: Option<String>,
    pub(crate) file: String,
    pub(crate) hash: String,
    pub(crate) cache_key: String,
    pub(crate) frontmatter: Value,
    pub(crate) derived: Value,
    pub(crate) dependencies: Vec<String>,
    pub(crate) missing_dependencies: Vec<PathBuf>,
    pub(crate) projections: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) slug: Option<String>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) modified_at: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DocumentMetadataRef<'a> {
    cached: bool,
    collection: &'a str,
    key: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    locale: Option<&'a str>,
    file: &'a str,
    hash: &'a str,
    cache_key: &'a str,
    frontmatter: &'a Value,
    derived: &'a Value,
    dependencies: &'a [String],
    missing_dependencies: &'a [PathBuf],
    projections: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    slug: Option<&'a str>,
    diagnostics: &'a [Diagnostic],
    #[serde(skip_serializing_if = "Option::is_none")]
    modified_at: Option<&'a str>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DocumentRecord {
    pub(crate) cached: bool,
    pub(crate) collection: String,
    pub(crate) key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) locale: Option<String>,
    pub(crate) file: String,
    pub(crate) hash: String,
    pub(crate) cache_key: String,
    pub(crate) frontmatter: Value,
    pub(crate) derived: Value,
    pub(crate) dependencies: Vec<String>,
    pub(crate) missing_dependencies: Vec<PathBuf>,
    pub(crate) projections: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) slug: Option<String>,
    pub(crate) module: String,
    pub(crate) diagnostics: Vec<Diagnostic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) modified_at: Option<String>,
}

impl DocumentRecord {
    pub(crate) fn from_parts(meta: DocumentMetadata, module: String) -> Self {
        Self {
            cached: meta.cached,
            collection: meta.collection,
            key: meta.key,
            locale: meta.locale,
            file: meta.file,
            hash: meta.hash,
            cache_key: meta.cache_key,
            frontmatter: meta.frontmatter,
            derived: meta.derived,
            dependencies: meta.dependencies,
            missing_dependencies: meta.missing_dependencies,
            projections: meta.projections,
            slug: meta.slug,
            module,
            diagnostics: meta.diagnostics,
            modified_at: meta.modified_at,
        }
    }

    pub(crate) fn into_parts(self) -> (DocumentMetadata, String) {
        let module = self.module;
        let meta = DocumentMetadata {
            cached: self.cached,
            collection: self.collection,
            key: self.key,
            locale: self.locale,
            file: self.file,
            hash: self.hash,
            cache_key: self.cache_key,
            frontmatter: self.frontmatter,
            derived: self.derived,
            dependencies: self.dependencies,
            missing_dependencies: self.missing_dependencies,
            projections: self.projections,
            slug: self.slug,
            diagnostics: self.diagnostics,
            modified_at: self.modified_at,
        };
        (meta, module)
    }

    pub(crate) fn metadata_view(&self) -> DocumentMetadataRef<'_> {
        DocumentMetadataRef {
            cached: self.cached,
            collection: &self.collection,
            key: &self.key,
            locale: self.locale.as_deref(),
            file: &self.file,
            hash: &self.hash,
            cache_key: &self.cache_key,
            frontmatter: &self.frontmatter,
            derived: &self.derived,
            dependencies: &self.dependencies,
            missing_dependencies: &self.missing_dependencies,
            projections: &self.projections,
            slug: self.slug.as_deref(),
            diagnostics: &self.diagnostics,
            modified_at: self.modified_at.as_deref(),
        }
    }
}

impl From<DocumentRecord> for DocumentMetadata {
    fn from(record: DocumentRecord) -> Self {
        record.into_parts().0
    }
}

impl PreparedDocument {
    fn into_metadata(self) -> DocumentMetadata {
        match self {
            Self::Cached(record) => (*record).into(),
            Self::Pending(document) => {
                let document = *document;
                let mut diagnostics = document.prepared.diagnostics;
                if let Some(warning) = document.cache_warning {
                    diagnostics.push(warning);
                }
                DocumentMetadata {
                    cached: false,
                    collection: document.input.collection,
                    key: document.input.key,
                    locale: document.input.locale,
                    file: document.input.file,
                    hash: blake3::hash(document.input.source.as_bytes())
                        .to_hex()
                        .to_string(),
                    cache_key: document.cache_key,
                    frontmatter: document.parsed.frontmatter,
                    derived: document.derived,
                    dependencies: document
                        .prepared
                        .dependencies
                        .into_iter()
                        .map(|path| path.to_string_lossy().into_owned())
                        .collect(),
                    missing_dependencies: document.prepared.missing_dependencies,
                    projections: document.projections,
                    slug: document.input.slug,
                    diagnostics,
                    modified_at: document.input.modified_at,
                }
            }
        }
    }
}

/// Packed N-API return payload separating compact metadata JSON from compiled JS module strings
/// so multi-megabyte JS modules cross the N-API boundary via direct UTF-8 string creation without
/// JSON escaping in Rust or `JSON.parse` in V8.
#[napi(object)]
pub struct FinishBatchResult {
    pub metadata_json: String,
    pub modules: Vec<String>,
}

#[napi]
pub struct PreparedBatch {
    cache: NativeCacheConfig,
    documents: Vec<PreparedDocument>,
    mdx: NativeMdxConfig,
}

#[napi]
impl PreparedBatch {
    #[napi(getter)]
    pub fn code_blocks_json(&self) -> String {
        let blocks = self
            .documents
            .iter()
            .filter_map(|document| match document {
                PreparedDocument::Cached(_) => None,
                PreparedDocument::Pending(document) => Some(&document.prepared.code_blocks),
            })
            .flatten()
            .collect::<Vec<_>>();
        serde_json::to_string(&blocks).unwrap_or_else(|_| "[]".into())
    }

    #[napi]
    pub fn take_metadata_json(&mut self) -> Result<String> {
        let metadata = std::mem::take(&mut self.documents)
            .into_iter()
            .map(PreparedDocument::into_metadata)
            .collect::<Vec<_>>();
        serde_json::to_string(&metadata).map_err(|error| {
            Error::new(
                Status::GenericFailure,
                format!("AMAMO_NATIVE_SERIALIZE: {error}"),
            )
        })
    }

    #[napi]
    pub fn finish(&mut self, highlights_json: String) -> Result<String> {
        let highlights = decode_highlights(&highlights_json).map_err(diagnostic_error)?;
        let expected = self.expected_code_blocks();
        let mut per_doc: HashMap<String, HashMap<usize, mdxjs::hast::Node>> = HashMap::new();
        let mut seen_count = 0usize;
        for highlight in highlights {
            let key = (highlight.document_id.clone(), highlight.block_id);
            if !expected.contains(&key)
                || per_doc
                    .entry(highlight.document_id)
                    .or_default()
                    .insert(highlight.block_id, highlight.node)
                    .is_some()
            {
                return Err(diagnostic_error(vec![Diagnostic::error(
                    "AMAMO_SHIKI_INVALID_HAST",
                    None,
                    "Highlighted HAST contains an unknown or duplicate code block",
                )]));
            }
            seen_count += 1;
        }
        if seen_count != expected.len() {
            return Err(diagnostic_error(vec![Diagnostic::error(
                "AMAMO_SHIKI_INVALID_HAST",
                None,
                "Highlighted HAST is missing one or more code blocks",
            )]));
        }

        let mdx = self.mdx.clone();
        let cache = self.cache.clone();
        let documents = std::mem::take(&mut self.documents);
        let work_items: Vec<(PreparedDocument, HashMap<usize, mdxjs::hast::Node>)> = documents
            .into_iter()
            .map(|doc| {
                let local = match &doc {
                    PreparedDocument::Cached(_) => HashMap::new(),
                    PreparedDocument::Pending(pending) => {
                        let document_id =
                            format!("{}/{}", pending.input.collection, pending.input.key);
                        per_doc.remove(&document_id).unwrap_or_default()
                    }
                };
                (doc, local)
            })
            .collect();

        let records = parallel_map_owned(work_items, |(document, mut local_replacements)| {
            finish_single_document(document, &mdx, &cache, |prepared| {
                let expected_len = local_replacements.len();
                let injected = inject_highlights_owned(&mut prepared.tree, &mut local_replacements);
                injected == expected_len
            })
        })
        .map_err(diagnostic_error)?;

        serde_json::to_string(&records).map_err(|error| {
            Error::new(
                Status::GenericFailure,
                format!("AMAMO_NATIVE_SERIALIZE: {error}"),
            )
        })
    }

    #[napi]
    pub fn finish_packed(
        &mut self,
        unique_hasts_json: String,
        mappings_json: String,
        include_modules: bool,
    ) -> Result<FinishBatchResult> {
        let unique_subtrees = if unique_hasts_json.is_empty() || unique_hasts_json == "[]" {
            Vec::new()
        } else {
            decode_unique_hasts_compiled(&unique_hasts_json).map_err(diagnostic_error)?
        };
        let mappings = if mappings_json.is_empty() || mappings_json == "[]" {
            Vec::new()
        } else {
            decode_highlight_mappings(&mappings_json).map_err(diagnostic_error)?
        };

        let expected = self.expected_code_blocks();
        let mut per_doc: HashMap<String, HashMap<usize, usize>> = HashMap::new();
        let mut seen_count = 0usize;
        for mapping in mappings {
            if mapping.hast_index >= unique_subtrees.len() {
                return Err(diagnostic_error(vec![Diagnostic::error(
                    "AMAMO_SHIKI_INVALID_HAST",
                    None,
                    "Highlighted HAST index is out of bounds",
                )]));
            }
            let key = (mapping.document_id.clone(), mapping.block_id);
            if !expected.contains(&key)
                || per_doc
                    .entry(mapping.document_id)
                    .or_default()
                    .insert(mapping.block_id, mapping.hast_index)
                    .is_some()
            {
                return Err(diagnostic_error(vec![Diagnostic::error(
                    "AMAMO_SHIKI_INVALID_HAST",
                    None,
                    "Highlighted HAST contains an unknown or duplicate code block",
                )]));
            }
            seen_count += 1;
        }
        if seen_count != expected.len() {
            return Err(diagnostic_error(vec![Diagnostic::error(
                "AMAMO_SHIKI_INVALID_HAST",
                None,
                "Highlighted HAST is missing one or more code blocks",
            )]));
        }

        let mdx = self.mdx.clone();
        let cache = self.cache.clone();
        let documents = std::mem::take(&mut self.documents);
        let work_items: Vec<(PreparedDocument, HashMap<usize, usize>)> = documents
            .into_iter()
            .map(|doc| {
                let local = match &doc {
                    PreparedDocument::Cached(_) => HashMap::new(),
                    PreparedDocument::Pending(pending) => {
                        let document_id =
                            format!("{}/{}", pending.input.collection, pending.input.key);
                        per_doc.remove(&document_id).unwrap_or_default()
                    }
                };
                (doc, local)
            })
            .collect();

        let records = parallel_map_owned(work_items, |(document, block_indices)| {
            finish_single_document(document, &mdx, &cache, |prepared| {
                let injected = inject_highlights_static(
                    &mut prepared.tree,
                    &mut prepared.static_subtrees,
                    &unique_subtrees,
                    &block_indices,
                    &prepared.sentinel_prefix,
                );
                injected == block_indices.len()
            })
        })
        .map_err(diagnostic_error)?;

        let mut metadata = Vec::with_capacity(records.len());
        let mut modules = if include_modules {
            Vec::with_capacity(records.len())
        } else {
            Vec::new()
        };
        for record in records {
            let (meta, module) = record.into_parts();
            metadata.push(meta);
            if include_modules {
                modules.push(module);
            }
        }
        let metadata_json = serde_json::to_string(&metadata).map_err(|error| {
            Error::new(
                Status::GenericFailure,
                format!("AMAMO_NATIVE_SERIALIZE: {error}"),
            )
        })?;
        Ok(FinishBatchResult {
            metadata_json,
            modules,
        })
    }
}

impl PreparedBatch {
    fn expected_code_blocks(&self) -> HashSet<(String, usize)> {
        self.documents
            .iter()
            .filter_map(|document| match document {
                PreparedDocument::Cached(_) => None,
                PreparedDocument::Pending(document) => Some(&document.prepared.code_blocks),
            })
            .flatten()
            .map(|block| (block.document_id.clone(), block.block_id))
            .collect()
    }
}

fn finish_single_document(
    document: PreparedDocument,
    mdx: &NativeMdxConfig,
    cache: &NativeCacheConfig,
    inject: impl FnOnce(&mut PreparedMdx) -> bool,
) -> std::result::Result<DocumentRecord, Vec<Diagnostic>> {
    let mut document = match document {
        PreparedDocument::Cached(record) => return Ok(*record),
        PreparedDocument::Pending(document) => document,
    };
    if !inject(&mut document.prepared) {
        return Err(vec![Diagnostic::error(
            "AMAMO_SHIKI_INVALID_HAST",
            Some(&document.input.file),
            "Highlighted HAST does not match the document code blocks",
        )]);
    }
    let hash = blake3::hash(document.input.source.as_bytes())
        .to_hex()
        .to_string();
    let dependencies = document
        .prepared
        .dependencies
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let missing_dependencies = std::mem::take(&mut document.prepared.missing_dependencies);
    let diagnostics = std::mem::take(&mut document.prepared.diagnostics);
    let module = finish_mdx(
        document.prepared,
        &document.input.file,
        &document.parsed.body,
        mdx,
        &document.parsed.frontmatter,
        &document.derived,
    )?;
    let mut record = DocumentRecord {
        cached: false,
        collection: document.input.collection,
        key: document.input.key,
        locale: document.input.locale,
        file: document.input.file,
        cache_key: document.cache_key.clone(),
        hash,
        frontmatter: document.parsed.frontmatter,
        derived: document.derived,
        dependencies,
        missing_dependencies,
        projections: document.projections,
        slug: document.input.slug,
        module,
        diagnostics,
        modified_at: document.input.modified_at,
    };
    if cache.enabled {
        write_cached_document(Path::new(&cache.directory), &document.cache_key, &record)?;
    }
    if let Some(warning) = document.cache_warning {
        record.diagnostics.push(warning);
    }
    Ok(record)
}

#[derive(Default)]
struct PathExistsCache {
    entries: RwLock<HashMap<PathBuf, bool>>,
}

impl PathExistsCache {
    fn exists(&self, path: &Path) -> bool {
        if let Ok(cache) = self.entries.read()
            && let Some(&exists) = cache.get(path)
        {
            return exists;
        }
        let exists = path.exists();
        if let Ok(mut cache) = self.entries.write() {
            cache.insert(path.to_path_buf(), exists);
        }
        exists
    }
}

#[napi]
pub fn prepare_batch(config_json: String, inputs_json: String) -> Result<PreparedBatch> {
    prepare_batch_inner(&config_json, &inputs_json, true)
}

#[napi]
pub fn prepare_metadata_batch(config_json: String, inputs_json: String) -> Result<PreparedBatch> {
    prepare_batch_inner(&config_json, &inputs_json, false)
}

fn prepare_batch_inner(
    config_json: &str,
    inputs_json: &str,
    load_cached_modules: bool,
) -> Result<PreparedBatch> {
    let config: NativeConfig = decode_json(config_json, "configuration")?;
    let inputs: Vec<DocumentInput> = decode_json(inputs_json, "document inputs")?;

    let key_prefix = CacheKeyPrefix::new(config_json, "module");
    let media_cache = MediaBatchCache::new(Path::new(&config.root));
    let math_context = MathBatchContext::new();
    let exists_cache = PathExistsCache::default();
    let validators: RwLock<HashMap<String, Arc<Validator>>> = RwLock::new(HashMap::new());
    let cache_dir = Path::new(&config.cache.directory);

    let documents = parallel_map_owned(inputs, |input| {
        let entry_key = key_prefix.key(&input.file, &input.source, input.modified_at.as_deref());
        let mut cache_warning = None;
        if config.cache.enabled {
            let cache_read = read_cached_document(cache_dir, &entry_key, load_cached_modules)?;
            cache_warning = cache_read.diagnostic;
            if let Some(mut record) = cache_read.record {
                if record.cache_key == entry_key
                    && record.file == input.file
                    && record
                        .dependencies
                        .iter()
                        .all(|path| exists_cache.exists(Path::new(path)))
                    && !record
                        .missing_dependencies
                        .iter()
                        .any(|path| exists_cache.exists(path))
                {
                    record.cached = true;
                    record.modified_at = input.modified_at;
                    return Ok(PreparedDocument::Cached(Box::new(record)));
                }
                remove_cache(cache_dir, &entry_key)?;
            }
        }

        let collection = config.collections.get(&input.collection).ok_or_else(|| {
            vec![Diagnostic::error(
                "AMAMO_CONFIG_INVALID",
                Some(&input.file),
                format!("Unknown collection `{}`", input.collection),
            )]
        })?;
        let validator = get_or_compile_validator(
            &validators,
            &input.collection,
            &input.file,
            &collection.schema,
        )?;
        let parsed =
            parse_frontmatter_with_validator(&input.file, &input.source, collection, &validator)?;
        let document_id = format!("{}/{}", input.collection, input.key);
        let prepared = prepare_mdx_with_context(
            &document_id,
            &input.file,
            &parsed.body,
            &config.mdx,
            config.highlight.enabled,
            &media_cache,
            &config.media,
            &math_context,
        )?;
        let mut derived = serde_json::Map::new();
        if config.derived.reading_time {
            let words = prepared.reading_words;
            derived.insert(
                "readingTime".into(),
                serde_json::json!({
                    "words": words,
                    "minutes": words.div_ceil(300).max(1),
                }),
            );
        }
        if config.derived.last_modified
            && let Some(modified_at) = &input.modified_at
        {
            derived.insert("lastModified".into(), Value::String(modified_at.clone()));
        }
        let derived = Value::Object(derived);
        let projections = project_document(
            &config,
            &input.collection,
            &input.key,
            input.locale.as_deref(),
            input.slug.as_deref(),
            &input.file,
            &parsed.frontmatter,
            &derived,
        )?;
        Ok(PreparedDocument::Pending(Box::new(PendingDocument {
            cache_key: entry_key,
            cache_warning,
            derived,
            input,
            parsed,
            prepared,
            projections,
        })))
    })
    .map_err(diagnostic_error)?;

    Ok(PreparedBatch {
        cache: config.cache,
        documents,
        mdx: config.mdx,
    })
}

fn get_or_compile_validator(
    validators: &RwLock<HashMap<String, Arc<Validator>>>,
    collection_name: &str,
    file: &str,
    schema: &Value,
) -> std::result::Result<Arc<Validator>, Vec<Diagnostic>> {
    if let Ok(map) = validators.read()
        && let Some(validator) = map.get(collection_name)
    {
        return Ok(Arc::clone(validator));
    }
    let compiled = compile_validator(Some(file), schema)?;
    if let Ok(mut map) = validators.write() {
        map.insert(collection_name.to_owned(), Arc::clone(&compiled));
    }
    Ok(compiled)
}

/// Lock-free work-stealing parallel map over owned items using `std::thread::scope`.
/// Runs inline on the calling thread for 0 or 1 items (zero thread overhead for HMR) and preserves
/// exact input order and deterministic first-index error semantics across all CPU cores.
fn parallel_map_owned<T, R, E, F>(items: Vec<T>, f: F) -> std::result::Result<Vec<R>, E>
where
    T: Send,
    R: Send,
    E: Send,
    F: Fn(T) -> std::result::Result<R, E> + Sync,
{
    let len = items.len();
    if len <= 1 {
        return items.into_iter().map(f).collect();
    }

    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(len);
    if workers <= 1 {
        return items.into_iter().map(f).collect();
    }

    let slots: Vec<Mutex<Option<T>>> = items
        .into_iter()
        .map(|item| Mutex::new(Some(item)))
        .collect();
    let next_index = AtomicUsize::new(0);
    let has_error = AtomicBool::new(false);

    let per_worker: Vec<Vec<(usize, std::result::Result<R, E>)>> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(|| {
                let mut local = Vec::new();
                loop {
                    if has_error.load(Ordering::Relaxed) {
                        break;
                    }
                    let index = next_index.fetch_add(1, Ordering::Relaxed);
                    if index >= len {
                        break;
                    }
                    let Some(item) = slots[index].lock().expect("slot poisoned").take() else {
                        continue;
                    };
                    let result = f(item);
                    if result.is_err() {
                        has_error.store(true, Ordering::Relaxed);
                    }
                    local.push((index, result));
                }
                local
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("worker thread panicked"))
            .collect()
    });

    let mut ordered: Vec<Option<std::result::Result<R, E>>> = (0..len).map(|_| None).collect();
    for chunk in per_worker {
        for (index, result) in chunk {
            ordered[index] = Some(result);
        }
    }

    let mut outputs = Vec::with_capacity(len);
    for slot in ordered {
        match slot {
            Some(Ok(value)) => outputs.push(value),
            Some(Err(error)) => return Err(error),
            None => {}
        }
    }
    Ok(outputs)
}

#[napi]
pub fn render_manifests(config_json: String, records_json: String) -> Result<String> {
    let config: NativeConfig = decode_json(&config_json, "configuration")?;
    let records: Vec<ManifestRecord> = decode_json(&records_json, "document records")?;
    let outputs = render_manifest_outputs(&config, &records).map_err(diagnostic_error)?;
    serde_json::to_string(&outputs).map_err(|error| {
        Error::new(
            Status::GenericFailure,
            format!("AMAMO_NATIVE_SERIALIZE: {error}"),
        )
    })
}

#[napi]
pub fn remove_cache_entry(cache_directory: String, key: String) -> Result<()> {
    remove_cache(Path::new(&cache_directory), &key).map_err(diagnostic_error)
}

#[napi]
pub fn prune_cache(cache_directory: String, keep_keys_json: String) -> Result<u32> {
    let keep: HashSet<String> = decode_json(&keep_keys_json, "cache keys")?;
    let removed =
        prune_cache_entries(Path::new(&cache_directory), &keep).map_err(diagnostic_error)?;
    u32::try_from(removed).map_err(|error| {
        Error::new(
            Status::GenericFailure,
            format!("AMAMO_CACHE_PRUNE: {error}"),
        )
    })
}

fn decode_json<T: for<'de> Deserialize<'de>>(json: &str, label: &str) -> Result<T> {
    serde_json::from_str(json).map_err(|error| {
        diagnostic_error(vec![Diagnostic::error(
            "AMAMO_CONFIG_INVALID",
            None,
            format!("Could not decode {label}: {error}"),
        )])
    })
}

fn diagnostic_error(diagnostics: Vec<Diagnostic>) -> Error {
    let json = serde_json::to_string(&diagnostics).unwrap_or_else(|_| "[]".into());
    Error::new(
        Status::GenericFailure,
        format!("AMAMO_MDX_DIAGNOSTICS:{json}"),
    )
}
