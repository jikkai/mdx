# Architecture codemap

## Package surfaces

| Import            | Definition     | Runtime owner                 |
| ----------------- | -------------- | ----------------------------- |
| `@amamo/mdx`      | `src/index.ts` | Caller-created compiler       |
| `@amamo/mdx/vite` | `src/vite.ts`  | One compiler per Vite plugin  |
| `@amamo/mdx/next` | `src/next.ts`  | One compiler per Next wrapper |

The package is ESM and import-only (`next-loader.cts` is a CJS loader entry point). There is no CLI and no JavaScript/WASI fallback for MDX compilation.

## Compile flow

```text
IAmamoMdxConfig
  -> src/config.ts: normalizeConfig (Zod -> JSON Schema, plain-data + conflict validation)
  -> src/compiler.ts: discover + serialized operation queue
  -> src/native.ts: prepareNativeBatch or scanNativeDocuments
  -> native/src/lib.rs: read files in parallel or use supplied source, validate cache hits
  -> native/src/document.rs:
       YAML frontmatter -> jsonschema validation & defaults
       -> mdxjs::mdast_util_from_mdx (GFM constructs + math)
       -> MDAST: ruby -> abbreviations extraction -> headingIds/toc/structuredData -> readingTime -> code blocks -> hardBreaks
       -> HAST: alerts -> containers -> definitionLists -> figures -> wikiLinks -> inline_marks -> abbreviations -> smartypants
       -> footnote namespacing -> RaTeX math SVG -> table break cleanup -> relative media ESM imports -> autolinkHeadings -> externalLinks
  -> src/shiki.ts: deduplicate snippets, use shiki-worker.js for large batches, serialize each HAST
  -> native/src/hast.rs + document.rs: decode highlights in parallel -> inject highlights -> SWC JSX rewrite -> module exports -> BLAKE3/Zstd cache record
  -> src/compiler.ts: manifests + collections.mjs + collections.d.mts + index.json
```

Rust owns parsing, schema validation, Markdown/MDX AST transformations, RaTeX math SVG rendering, manifest projection, and persistent cache records. Shiki stays in JavaScript to use official bundled themes, grammars, transformers, and regex engines.

The static JSX emitter packs large highlighted blocks and fully static tables and lists into data with a per-subtree dictionary of tags and props. The generated renderer resolves component overrides at render time. MDX expressions and imports retain the normal SWC transform. Large structured data exports use a JSON literal decoded at module evaluation.

## Adapter paths

```text
Vite buildStart        -> compiler.build
Vite transform         -> compiler.transformSource -> returned JS module
Vite hotUpdate         -> media dependency lookup -> invalidate referencing MDX modules
Vite watcher           -> transform/remove -> collections.mjs invalidation -> full reload

Next production build  -> compiler.build -> index.json (v2) + cache records
Next dev server        -> compiler.scan -> release each tree after metadata extraction -> index.json (v2) + watcher
Other Next phases      -> loader rules only
Turbopack / Webpack    -> next-loader.cts -> reuse unchanged index.json -> verify fingerprint
                       -> next-cache.cts -> verify frame, source, config and media -> return cached JS
                       -> next-runtime.ts on miss -> native cache lookup or on-demand compile
```

Vite never reads `index.json`. Next requires persistent caching (`cache: true`) and binds built-in Turbopack/Webpack rules strictly to `*.mdx`.

## Persistence

- `generatedDirectory` (default `.amamo-mdx`): `collections.mjs`, `collections.d.mts`, `index.json`.
- `cache.directory` (default `.amamo-mdx/cache`): BLAKE3-addressed document records (`<prefix>/<key>.cache`). An AMMC v2 frame stores separate JSON metadata and JS module bytes, followed by a SHA-256 checksum bound to the configuration fingerprint and source. Modules between 4 KiB and 64 MiB use Zstd when compression saves space.
- `manifests.*.output`: pretty-printed JSON arrays or keyed objects resolved from `root`.
- Shared generated outputs and manifests compare file bytes before writing to preserve mtimes.
- Cache records and shared outputs write via same-directory temp files and atomic rename.

## Key files

| Path                             | Role                                                                        |
| -------------------------------- | --------------------------------------------------------------------------- |
| `src/config.ts`                  | Public config contract, extension normalization, and validation             |
| `src/compiler.ts`                | Discovery, serialized queue, git `lastModified`, output generation          |
| `src/native.ts`                  | N-API binding loader, config fingerprinting, diagnostic mapping             |
| `src/shiki.ts`                   | Shiki engine lifecycle and bundled `@shikijs/transformers`                  |
| `native/src/lib.rs`              | N-API batch orchestration and cache pruning                                 |
| `native/src/config.rs`           | Rust config deserialization and JSON Schema validation/defaults             |
| `native/src/document.rs`         | Frontmatter split, MDAST/HAST pipeline ordering, SWC module emit            |
| `native/src/content.rs`          | Heading IDs, `toc`, `autolinkHeadings`, and `structuredData`                |
| `native/src/escape.rs`           | `TextAlignment` escape/entity map and protected container checks            |
| `native/src/inline_marks.rs`     | `mark`, `inserted`, `spoiler`, `emphasisDots`, `superscripts`, `subscripts` |
| `native/src/abbreviations.rs`    | MDAST definition extraction and HAST `<abbr>` expansion                     |
| `native/src/smartypants.rs`      | Typographic quotes, dashes, and ellipses                                    |
| `native/src/alerts.rs`           | Case-sensitive GitHub Alerts and foldable `<details>` callouts              |
| `native/src/containers.rs`       | Fenced `:::name` and `:::details` block containers                          |
| `native/src/definition_lists.rs` | `<dl>/<div>/<dt>/<dd>` definition list rewriting                            |
| `native/src/figures.rs`          | Standalone image `<figure>` + `<figcaption>` wrapping                       |
| `native/src/wiki_links.rs`       | `[[slug\|alias#section]]` rewriting                                         |
| `native/src/links.rs`            | `externalLinks` `target`/`rel` injection                                    |
| `native/src/ruby.rs`             | Aozora inline `｜base《reading》` ruby annotation rewriting                 |
| `native/src/math.rs`             | Sandboxed RaTeX layout and self-contained SVG rendering                     |
| `native/src/hast.rs`             | Footnote namespacing, highlight injection, and media ESM rewriting          |
| `native/src/cache.rs`            | BLAKE3 keys, atomic Zstd records, corruption recovery, pruning              |
| `native/src/manifest.rs`         | Field projection, sorting, keyed objects, and `mediaUrl` resolution         |
| `src/__tests__/`                 | Native, config, compiler, Shiki, Vite, and Next integration tests           |

## Verification path

`pnpm run check` runs `format:check`, `lint`, `check:rust` (`clippy` + `cargo test`), `check:npm` (`tsc` + `build` + `vitest`), and `check:docs` (`@amamo/mdx-docs` typecheck + build). CI also builds `fixtures/next` with both Turbopack and Webpack and dry-runs `npm pack`.
