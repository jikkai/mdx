# @amamo/mdx

A native Rust + TypeScript MDX content compiler for **Vite 8**, **Next 16**, and custom Node.js build scripts.

Define collections with Zod schemas, author documents with standard MDX plus 20+ optional Markdown syntax extensions, highlight fenced code with Shiki, render TeX math to static SVG with RaTeX, and emit typed collection registries alongside deterministic JSON manifests.

## Features

- **Native Rust compilation pipeline**: Powered by `markdown-rs`, `mdxjs`, `swc_core`, `jsonschema`, and `zstd` via `napi-rs` — no runtime MDX compiler shipped to browsers.
- **Typed collections & frontmatter**: Define collections with `z.object(...)`. JSON Schema Draft 2020-12 defaults and validation run in Rust before compilation.
- **Rich optional Markdown extensions**: All 23 options under `mdx.extensions` (plus `mdx.math`) are independently configurable, zero-conflict with MDX JSX/expressions, and emit clean semantic HTML without inline styles:
  - **GFM fine-grained controls**: `autolinkLiterals`, `footnotes` (per-document namespaced IDs), `strikethrough`, `singleTildeStrikethrough`, `tables`, `taskLists`
  - **Inline semantics**: `mark` (`==highlight==`), `inserted` (`++added++`), `superscripts` (`x^2^`), `subscripts` (`H~2~O`), `spoiler` (`||hidden||`), `emphasisDots` (`《《重点》》`), `ruby` (`｜漢字《かんじ》`), `abbreviations` (`*[HTML]: ...`), `smartypants`
  - **Block structures**: `alerts` (strict uppercase `> [!NOTE]` and foldable `> [!NOTE]-`/`+`), `containers` (`:::note` and `:::details`), `definitionLists` (`Term` / `: Definition`), `figures` (standalone images wrapped in `<figure>` + `<figcaption>`)
  - **Links & headings**: `headingIds` (`[#custom-id]`, `toc` & `structuredData`), `autolinkHeadings`, `externalLinks`, `wikiLinks` (`[[slug|alias#heading]]`)
  - **TeX math**: Build-time TeX math via `mdx.math` (self-contained inline SVG rendered in Rust via RaTeX)
- **Shiki syntax highlighting**: Runs in JavaScript using official Shiki themes, bundled grammars, and built-in line/diff/focus/word transformers (`@shikijs/transformers`).
- **Asset rewriting**: Relative media URLs in Markdown (including inside `<figure>`) become static ES imports verified against the project root.
- **Deterministic outputs & persistent cache**: Generates `collections.mjs`, `collections.d.mts`, `index.json`, and arbitrary JSON manifests (`array` or `key`-indexed) backed by BLAKE3-addressed, Zstd-compressed cache records.

## Requirements

- **Node.js 20.19** or newer.
- **A [supported native target](https://jikkai.github.io/mdx/native-targets/)**: macOS (`arm64`, `x64`), Linux glibc/musl (`arm64`, `x64`), or Windows (`x64`). There is no JavaScript or WASI fallback.
- **React 19** when using the default `'react'` `jsxImportSource`.
- **Trusted content**: MDX modules can contain imports, expressions, and JSX; schema validation is not a sandbox.

## Install

```sh
pnpm add @amamo/mdx
```

Package managers automatically select the matching `@amamo/mdx-*` native package for your OS, CPU, and libc. Always reinstall dependencies on the target platform instead of copying `node_modules` across machines.

## Define collections

Create `amamo.config.mjs`:

```js
import { defineConfig, z } from '@amamo/mdx'

export default defineConfig({
  root: import.meta.dirname,
  collections: {
    posts: {
      directory: 'content/posts',
      schema: z.object({
        title: z.string(),
        publishedAt: z.string().optional(),
        draft: z.boolean().default(false),
      }),
    },
  },
  derived: {
    readingTime: true,
    lastModified: true,
  },
  mdx: {
    extensions: {
      alerts: true,
      autolinkHeadings: true,
      figures: true,
      footnotes: true,
      headingIds: true,
      mark: true,
      singleTildeStrikethrough: false,
      subscripts: true,
      superscripts: true,
      taskLists: true,
    },
    math: {
      macros: { '\\RR': '\\mathbb{R}' },
    },
  },
})
```

Add `content/posts/hello.mdx`:

```mdx
---
title: Hello
publishedAt: 2026-08-15
---

# Hello

Water is H~2~O, Euler's identity is $e^{i\pi} + 1 = 0$, and ==important notes== stand out.

> [!TIP]
> All optional extensions emit clean semantic elements ready for CSS or MDX `components`.
```

All relative collection, cache, generated, and manifest paths resolve from `root`. Collection directories must exist before a full `build()`.

## Choose an integration

### Vite 8

```ts
// vite.config.ts
import { amamoMdx } from '@amamo/mdx/vite'
import { defineConfig } from 'vite'

import amamo from './amamo.config.mjs'

export default defineConfig({
  plugins: [amamoMdx(amamo)],
})
```

### Next 16

```ts
// next.config.ts
import { withAmamoMdx } from '@amamo/mdx/next'

import amamo from './amamo.config.mjs'

export default withAmamoMdx(amamo)({
  reactStrictMode: true,
})
```

### Direct Compiler API

```js
// build-content.mjs
import { createCompiler } from '@amamo/mdx'

import amamo from './amamo.config.mjs'

const compiler = await createCompiler(amamo)

try {
  const result = await compiler.build()
  console.log(result)
} finally {
  await compiler.dispose()
}
```

Run it with `node build-content.mjs`.

## Consume compiled modules

Import an MDX document directly to render its component and read its compile-time exports:

```tsx
import Post, { frontmatter, readingTime, structuredData, toc } from './content/posts/hello.mdx'

export function Page() {
  return (
    <main>
      <h1>{frontmatter.title}</h1>
      <p>{readingTime.minutes} min read</p>
      <Post />
    </main>
  )
}
```

Or query the generated registry and lazy-load documents on demand:

```ts
import { collections } from './.amamo-mdx/collections.mjs'

const hello = collections.posts.find((document) => document.slug === 'hello')
const module = await hello?.load()
```

`load()` imports the original `.mdx` path, so it must execute inside a host configured with the Vite plugin or Next loader.

## Module exports & generated files

Every compiled MDX module exports:

| Export           | Presence         | Contents                                                   |
| ---------------- | ---------------- | ---------------------------------------------------------- |
| `default`        | Always           | Compiled MDX component accepting `{ components? }`         |
| `frontmatter`    | Always           | Validated frontmatter with JSON Schema defaults applied    |
| `toc`            | Always           | `{ depth, url, title }[]` (`[]` unless `headingIds` is on) |
| `structuredData` | Always           | Extracted `{ headings, contents }` for search indexing     |
| `readingTime`    | `derived` opt-in | `{ words, minutes }` (ASCII & CJK, excluding code)         |
| `lastModified`   | `derived` opt-in | Latest Git commit timestamp or filesystem mtime (ISO 8601) |

Shared outputs under `generatedDirectory` (default `.amamo-mdx/`):

- `collections.mjs` — sorted collection entries with metadata and lazy `load()` imports.
- `collections.d.mts` — companion TypeScript declarations referencing `@amamo/mdx`.
- `index.json` — source-to-cache index used by the Next loader.

Add `.amamo-mdx/` to `.gitignore` unless generated artifacts are deliberately committed. Cache directories (`cache.directory`) and `manifests.*.output` paths are configured independently.

## Package entry points

| Import            | Purpose                                                      |
| ----------------- | ------------------------------------------------------------ |
| `@amamo/mdx`      | `defineConfig`, `normalizeConfig`, `z`, `createCompiler`, TS |
| `@amamo/mdx/vite` | Vite 8 plugin with startup build, transforms, and HMR/watch  |
| `@amamo/mdx/next` | Next 16 config wrapper and Turbopack / Webpack MDX loader    |

## Documentation

- [Overview](https://jikkai.github.io/mdx/)
- [Getting started](https://jikkai.github.io/mdx/getting-started/)
- [Configuration reference](https://jikkai.github.io/mdx/configuration/)
- [Markdown extensions](https://jikkai.github.io/mdx/markdown-extensions/)
- [Compiler API](https://jikkai.github.io/mdx/compiler-api/)
- [Vite 8 integration](https://jikkai.github.io/mdx/vite/)
- [Next 16 integration](https://jikkai.github.io/mdx/next/)
- [Native targets](https://jikkai.github.io/mdx/native-targets/)

See [CONTRIBUTING.md](./CONTRIBUTING.md) to build, test, and verify changes locally.

## License

MIT
