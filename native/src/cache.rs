use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use serde_json::Value;

use crate::{Diagnostic, DocumentMetadata, DocumentRecord};

const COMPRESSION_THRESHOLD: usize = 4 * 1024;
// Cap allocations from compressed frame headers. Larger records are stored as plain JSON.
const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
const SPLIT_MAGIC: &[u8; 5] = b"AMMC\x01";
const SPLIT_HEADER_LEN: usize = 14;
const FLAG_MODULE_ZSTD: u8 = 1;

static TEMP_FILE_ID: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static ZSTD_COMPRESSOR: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
    static ZSTD_DECOMPRESSOR: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
}

fn zstd_compress(bytes: &[u8]) -> io::Result<Vec<u8>> {
    ZSTD_COMPRESSOR.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(zstd::bulk::Compressor::new(1)?);
        }
        slot.as_mut()
            .expect("compressor initialized")
            .compress(bytes)
    })
}

fn zstd_decompress(bytes: &[u8], capacity: usize) -> io::Result<Vec<u8>> {
    ZSTD_DECOMPRESSOR.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(zstd::bulk::Decompressor::new()?);
        }
        slot.as_mut()
            .expect("decompressor initialized")
            .decompress(bytes, capacity)
    })
}

#[allow(dead_code)]
#[derive(Debug, Default)]
pub struct CacheRead {
    pub diagnostic: Option<Diagnostic>,
    pub value: Option<Value>,
}

#[derive(Debug, Default)]
pub struct DocumentCacheRead {
    pub diagnostic: Option<Diagnostic>,
    pub record: Option<DocumentRecord>,
}

/// Pre-seeded BLAKE3 hasher holding the batch-invariant cache key prefix (version, OS, arch,
/// target mode, and config JSON) so each document only hashes its own file/source/modifiedAt.
#[derive(Clone)]
pub struct CacheKeyPrefix {
    hasher: blake3::Hasher,
}

impl CacheKeyPrefix {
    pub fn new(config_json: &str, target_mode: &str) -> Self {
        let mut hasher = blake3::Hasher::new();
        for value in [
            "amamo-mdx-cache-v3",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            target_mode,
            config_json,
        ] {
            hasher.update(value.as_bytes());
            hasher.update(&[0]);
        }
        Self { hasher }
    }

    pub fn key(&self, file: &str, source: &str, modified_at: Option<&str>) -> String {
        let mut hasher = self.hasher.clone();
        for value in [file, source, modified_at.unwrap_or("")] {
            hasher.update(value.as_bytes());
            hasher.update(&[0]);
        }
        hasher.finalize().to_hex().to_string()
    }
}

#[allow(dead_code)]
pub fn key(
    config_json: &str,
    file: &str,
    source: &str,
    modified_at: Option<&str>,
    target_mode: &str,
) -> String {
    CacheKeyPrefix::new(config_json, target_mode).key(file, source, modified_at)
}

#[allow(dead_code)]
pub fn read(directory: &Path, key: &str) -> Result<CacheRead, Vec<Diagnostic>> {
    let path = entry_path(directory, key)?;
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CacheRead::default());
        }
        Err(error) => {
            return Err(vec![Diagnostic::error(
                "AMAMO_CACHE_READ",
                path.to_str(),
                format!("Could not read cache entry: {error}"),
            )]);
        }
    };
    match decode(&bytes) {
        Ok(value) => Ok(CacheRead {
            diagnostic: None,
            value: Some(value),
        }),
        Err(error) => {
            remove_if_present(&path)
                .map_err(|error| io_diagnostic("AMAMO_CACHE_READ", &path, error))?;
            Ok(CacheRead {
                diagnostic: Some(Diagnostic::warning(
                    "AMAMO_CACHE_CORRUPT",
                    path.to_str(),
                    format!("Removed corrupt cache entry: {error}"),
                )),
                value: None,
            })
        }
    }
}

/// Fast path for reading cached `DocumentRecord` entries directly without an intermediate
/// `serde_json::Value` tree. Supports both the split `AMMC\x01` binary frame (which avoids
/// JSON-escaping/unescaping the compiled JS module and skips module decompression completely
/// during metadata-only scans) and legacy JSON/zstd cache entries.
pub fn read_document(
    directory: &Path,
    key: &str,
    load_module: bool,
) -> Result<DocumentCacheRead, Vec<Diagnostic>> {
    let path = entry_path(directory, key)?;
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DocumentCacheRead::default());
        }
        Err(error) => {
            return Err(vec![Diagnostic::error(
                "AMAMO_CACHE_READ",
                path.to_str(),
                format!("Could not read cache entry: {error}"),
            )]);
        }
    };
    match decode_document(&bytes, load_module) {
        Ok(record) => Ok(DocumentCacheRead {
            diagnostic: None,
            record: Some(record),
        }),
        Err(error) => {
            remove_if_present(&path)
                .map_err(|error| io_diagnostic("AMAMO_CACHE_READ", &path, error))?;
            Ok(DocumentCacheRead {
                diagnostic: Some(Diagnostic::warning(
                    "AMAMO_CACHE_CORRUPT",
                    path.to_str(),
                    format!("Removed corrupt cache entry: {error}"),
                )),
                record: None,
            })
        }
    }
}

fn decode_document(bytes: &[u8], load_module: bool) -> io::Result<DocumentRecord> {
    if bytes.starts_with(SPLIT_MAGIC) {
        if bytes.len() < SPLIT_HEADER_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Truncated split cache header",
            ));
        }
        let flags = bytes[5];
        if flags & !FLAG_MODULE_ZSTD != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported split cache flags",
            ));
        }
        let meta_len = u32::from_le_bytes(bytes[6..10].try_into().expect("4 bytes")) as usize;
        let module_len = u32::from_le_bytes(bytes[10..14].try_into().expect("4 bytes")) as usize;
        let meta_end = SPLIT_HEADER_LEN
            .checked_add(meta_len)
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Invalid split cache metadata")
            })?;
        let meta: DocumentMetadata = serde_json::from_slice(&bytes[SPLIT_HEADER_LEN..meta_end])?;
        let module_payload = &bytes[meta_end..];
        let module = if !load_module {
            String::new()
        } else if flags & FLAG_MODULE_ZSTD != 0 {
            if module_len > MAX_DECOMPRESSED_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid cache frame size",
                ));
            }
            let frame_size = zstd::zstd_safe::get_frame_content_size(module_payload)
                .ok()
                .flatten()
                .and_then(|size| usize::try_from(size).ok())
                .filter(|&size| size == module_len && size <= MAX_DECOMPRESSED_BYTES)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "Invalid cache frame size")
                })?;
            let decoded = zstd_decompress(module_payload, frame_size)?;
            String::from_utf8(decoded)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
        } else {
            if module_payload.len() != module_len {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Truncated split cache module payload",
                ));
            }
            std::str::from_utf8(module_payload)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
                .to_owned()
        };
        return Ok(DocumentRecord::from_parts(meta, module));
    }

    // Legacy fallback: plain JSON or zstd-compressed JSON of DocumentRecord.
    let decoded;
    let json = if bytes.starts_with(&zstd::zstd_safe::MAGICNUMBER.to_le_bytes()) {
        let size = zstd::zstd_safe::get_frame_content_size(bytes)
            .ok()
            .flatten()
            .and_then(|size| usize::try_from(size).ok())
            .filter(|&size| size <= MAX_DECOMPRESSED_BYTES)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Invalid cache frame size")
            })?;
        decoded = zstd_decompress(bytes, size)?;
        decoded.as_slice()
    } else {
        bytes
    };
    Ok(serde_json::from_slice(json)?)
}

fn decode(bytes: &[u8]) -> io::Result<Value> {
    let decoded;
    let json = if bytes.starts_with(&zstd::zstd_safe::MAGICNUMBER.to_le_bytes()) {
        let size = zstd::zstd_safe::get_frame_content_size(bytes)
            .ok()
            .flatten()
            .and_then(|size| usize::try_from(size).ok())
            .filter(|&size| size <= MAX_DECOMPRESSED_BYTES)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Invalid cache frame size")
            })?;
        decoded = zstd_decompress(bytes, size)?;
        decoded.as_slice()
    } else {
        bytes
    };
    Ok(serde_json::from_slice(json)?)
}

#[allow(dead_code)]
pub fn write(
    directory: &Path,
    key: &str,
    value: &impl serde::Serialize,
) -> Result<bool, Vec<Diagnostic>> {
    let path = entry_path(directory, key)?;
    let mut bytes = serde_json::to_vec(value).map_err(|error| {
        vec![Diagnostic::error(
            "AMAMO_CACHE_WRITE",
            path.to_str(),
            format!("Could not encode cache entry: {error}"),
        )]
    })?;
    if (COMPRESSION_THRESHOLD..=MAX_DECOMPRESSED_BYTES).contains(&bytes.len()) {
        let compressed = zstd_compress(&bytes)
            .map_err(|error| io_diagnostic("AMAMO_CACHE_WRITE", &path, error))?;
        if compressed.len() < bytes.len() {
            bytes = compressed;
        }
    }
    if fs::read(&path).is_ok_and(|existing| existing == bytes) {
        return Ok(false);
    }
    write_atomic(&path, key, &bytes)?;
    Ok(true)
}

/// Writes a `DocumentRecord` in the split `AMMC\x01` frame format:
/// `[MAGIC 5B][FLAGS 1B][META_LEN 4B][MODULE_LEN 4B][META_JSON][MODULE_RAW_OR_ZSTD]`
/// eliminating JSON escaping of the compiled JS module and avoiding pre-write disk reads.
pub fn write_document(
    directory: &Path,
    key: &str,
    record: &DocumentRecord,
) -> Result<bool, Vec<Diagnostic>> {
    let path = entry_path(directory, key)?;
    let meta = record.metadata_view();
    let meta_bytes = serde_json::to_vec(&meta).map_err(|error| {
        vec![Diagnostic::error(
            "AMAMO_CACHE_WRITE",
            path.to_str(),
            format!("Could not encode cache entry: {error}"),
        )]
    })?;
    let module_bytes = record.module.as_bytes();
    let (Ok(meta_len), Ok(module_len)) = (
        u32::try_from(meta_bytes.len()),
        u32::try_from(module_bytes.len()),
    ) else {
        return write(directory, key, record);
    };

    let mut flags = 0u8;
    let compressed_module;
    let payload: &[u8] =
        if (COMPRESSION_THRESHOLD..=MAX_DECOMPRESSED_BYTES).contains(&module_bytes.len()) {
            compressed_module = zstd_compress(module_bytes)
                .map_err(|error| io_diagnostic("AMAMO_CACHE_WRITE", &path, error))?;
            if compressed_module.len() < module_bytes.len() {
                flags |= FLAG_MODULE_ZSTD;
                &compressed_module
            } else {
                module_bytes
            }
        } else {
            module_bytes
        };

    let mut frame = Vec::with_capacity(SPLIT_HEADER_LEN + meta_bytes.len() + payload.len());
    frame.extend_from_slice(SPLIT_MAGIC);
    frame.push(flags);
    frame.extend_from_slice(&meta_len.to_le_bytes());
    frame.extend_from_slice(&module_len.to_le_bytes());
    frame.extend_from_slice(&meta_bytes);
    frame.extend_from_slice(payload);

    write_atomic(&path, key, &frame)?;
    Ok(true)
}

fn write_atomic(path: &Path, key: &str, bytes: &[u8]) -> Result<(), Vec<Diagnostic>> {
    let parent = path.parent().expect("cache entry has a parent");
    let id = TEMP_FILE_ID.fetch_add(1, Ordering::Relaxed);
    let temporary = parent.join(format!(".{key}.{}.{}.tmp", std::process::id(), id));
    let mut file = match OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(parent)
                .map_err(|dir_error| io_diagnostic("AMAMO_CACHE_WRITE", parent, dir_error))?;
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temporary)
                .map_err(|open_error| io_diagnostic("AMAMO_CACHE_WRITE", &temporary, open_error))?
        }
        Err(error) => return Err(io_diagnostic("AMAMO_CACHE_WRITE", &temporary, error)),
    };
    file.write_all(bytes)
        .map_err(|error| io_diagnostic("AMAMO_CACHE_WRITE", &temporary, error))?;
    drop(file);
    if let Err(error) = fs::rename(&temporary, path) {
        if path.exists() {
            fs::remove_file(&temporary).map_err(|remove_error| {
                io_diagnostic("AMAMO_CACHE_WRITE", &temporary, remove_error)
            })?;
        } else {
            return Err(io_diagnostic("AMAMO_CACHE_WRITE", path, error));
        }
    }
    Ok(())
}

pub fn prune(directory: &Path, keep: &HashSet<String>) -> Result<usize, Vec<Diagnostic>> {
    let directories = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(io_diagnostic("AMAMO_CACHE_PRUNE", directory, error)),
    };
    let mut shard_dirs = Vec::new();
    for entry in directories {
        let entry = entry.map_err(|error| io_diagnostic("AMAMO_CACHE_PRUNE", directory, error))?;
        if !entry
            .file_type()
            .map_err(|error| io_diagnostic("AMAMO_CACHE_PRUNE", &entry.path(), error))?
            .is_dir()
        {
            continue;
        }
        shard_dirs.push(entry.path());
    }

    if shard_dirs.len() <= 4 {
        let mut removed = 0;
        for dir in &shard_dirs {
            removed += prune_shard_dir(dir, keep)?;
        }
        return Ok(removed);
    }

    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(shard_dirs.len());
    let next = AtomicUsize::new(0);
    let results: Vec<Result<usize, Vec<Diagnostic>>> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(|| {
                let mut local_removed = 0usize;
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= shard_dirs.len() {
                        break;
                    }
                    local_removed += prune_shard_dir(&shard_dirs[index], keep)?;
                }
                Ok(local_removed)
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("cache prune worker panicked"))
            .collect()
    });

    let mut total = 0usize;
    for result in results {
        total += result?;
    }
    Ok(total)
}

fn prune_shard_dir(
    child_directory: &Path,
    keep: &HashSet<String>,
) -> Result<usize, Vec<Diagnostic>> {
    let children = match fs::read_dir(child_directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(io_diagnostic("AMAMO_CACHE_PRUNE", child_directory, error)),
    };
    let mut removed = 0usize;
    let mut remaining = 0usize;
    for child in children {
        let child =
            child.map_err(|error| io_diagnostic("AMAMO_CACHE_PRUNE", child_directory, error))?;
        let name = child.file_name();
        let name = name.to_string_lossy();
        let Some(key) = name
            .strip_suffix(".cache")
            .or_else(|| name.strip_suffix(".json").filter(|key| key.len() == 64))
        else {
            remaining += 1;
            continue;
        };
        if valid_key(key) && !keep.contains(key) {
            let path = child.path();
            let deleted = remove_if_present(&path)
                .map_err(|error| io_diagnostic("AMAMO_CACHE_PRUNE", &path, error))?;
            removed += usize::from(deleted);
        } else {
            remaining += 1;
        }
    }
    if remaining == 0
        && let Err(error) = fs::remove_dir(child_directory)
        && !matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
        )
    {
        return Err(io_diagnostic("AMAMO_CACHE_PRUNE", child_directory, error));
    }
    Ok(removed)
}

pub fn remove(directory: &Path, key: &str) -> Result<(), Vec<Diagnostic>> {
    let path = entry_path(directory, key)?;
    remove_if_present(&path)
        .map(|_| ())
        .map_err(|error| io_diagnostic("AMAMO_CACHE_WRITE", &path, error))
}

fn remove_if_present(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn entry_path(directory: &Path, key: &str) -> Result<PathBuf, Vec<Diagnostic>> {
    if !valid_key(key) {
        return Err(vec![Diagnostic::error(
            "AMAMO_CACHE_KEY_INVALID",
            None,
            "Cache keys must contain at least two hexadecimal characters",
        )]);
    }
    Ok(directory.join(&key[..2]).join(format!("{key}.cache")))
}

fn valid_key(key: &str) -> bool {
    key.len() >= 2 && key.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn io_diagnostic(code: &str, path: &Path, error: std::io::Error) -> Vec<Diagnostic> {
    vec![Diagnostic::error(code, path.to_str(), error.to_string())]
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;

    use super::{entry_path, prune, read, write};

    #[test]
    fn compact_records_round_trip_and_truncated_frames_become_cache_misses() {
        let directory =
            std::env::temp_dir().join(format!("amamo-mdx-cache-roundtrip-{}", std::process::id()));
        let entry = entry_path(&directory, "abcdef").unwrap();
        let small = serde_json::json!({"module": "hello"});
        let large = serde_json::json!({"module": "highlighted code ".repeat(1024)});
        write(&directory, "abcdef", &small).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&entry).unwrap()).unwrap(),
            small
        );

        write(&directory, "abcdef", &large).unwrap();
        let compressed = fs::read(&entry).unwrap();
        assert!(compressed.len() < 4096);
        assert_eq!(read(&directory, "abcdef").unwrap().value, Some(large));
        fs::write(&entry, &compressed[..compressed.len() - 1]).unwrap();
        let result = read(&directory, "abcdef").unwrap();
        assert!(result.value.is_none());
        assert_eq!(result.diagnostic.unwrap().code, "AMAMO_CACHE_CORRUPT");
        assert!(!entry.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn full_prune_collects_previous_format_records() {
        let directory =
            std::env::temp_dir().join(format!("amamo-mdx-cache-upgrade-{}", std::process::id()));
        let key = "ab".repeat(32);
        let legacy = directory.join("ab").join(format!("{key}.json"));
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, b"{}").unwrap();
        assert_eq!(prune(&directory, &HashSet::new()).unwrap(), 1);
        assert!(!legacy.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn corrupt_cache_is_removed_and_becomes_a_miss() {
        let directory =
            std::env::temp_dir().join(format!("amamo-mdx-cache-{}", std::process::id()));
        let entry_directory = directory.join("ab");
        let entry = entry_directory.join("abcdef.cache");
        fs::create_dir_all(&entry_directory).unwrap();
        fs::write(&entry, b"{truncated").unwrap();

        let result = read(&directory, "abcdef").unwrap();

        assert!(result.value.is_none());
        assert_eq!(result.diagnostic.unwrap().code, "AMAMO_CACHE_CORRUPT");
        assert!(!entry.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn split_document_cache_round_trips_and_skips_module_on_metadata_read() {
        let directory =
            std::env::temp_dir().join(format!("amamo-mdx-split-cache-{}", std::process::id()));
        let key = "1234567890abcdef";
        let record = crate::DocumentRecord {
            cached: false,
            collection: "posts".into(),
            key: "hello".into(),
            locale: None,
            file: "/project/hello.mdx".into(),
            hash: "deadbeef".into(),
            cache_key: key.into(),
            frontmatter: serde_json::json!({ "title": "Hello" }),
            derived: serde_json::json!({}),
            dependencies: vec![],
            missing_dependencies: vec![],
            projections: serde_json::json!({}),
            slug: Some("hello".into()),
            module: "export default function() { return 'hello'; }\n".repeat(256),
            diagnostics: vec![],
            modified_at: None,
        };

        super::write_document(&directory, key, &record).unwrap();

        let meta_only = super::read_document(&directory, key, false)
            .unwrap()
            .record
            .unwrap();
        assert_eq!(meta_only.key, "hello");
        assert!(meta_only.module.is_empty());

        let full = super::read_document(&directory, key, true)
            .unwrap()
            .record
            .unwrap();
        assert_eq!(full.module, record.module);
        assert_eq!(full.frontmatter, record.frontmatter);

        // Truncated split frame becomes a corrupt-cache miss and is cleaned up.
        let entry = entry_path(&directory, key).unwrap();
        let raw = fs::read(&entry).unwrap();
        fs::write(&entry, &raw[..raw.len() - 4]).unwrap();
        let corrupt = super::read_document(&directory, key, true).unwrap();
        assert!(corrupt.record.is_none());
        assert_eq!(corrupt.diagnostic.unwrap().code, "AMAMO_CACHE_CORRUPT");
        assert!(!entry.exists());

        fs::remove_dir_all(directory).unwrap();
    }
}
