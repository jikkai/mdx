# Contributing to `@amamo/mdx`

This repository ships one ESM package (`@amamo/mdx`), seven platform-specific native packages under `npm/`, a Next.js integration fixture, and a bilingual Doctrine documentation site. Changes frequently span both the TypeScript orchestration layer and the Rust native binding, so run the full verification gate before submitting work.

## Prerequisites

- **Node.js 24** for development and CI. Vitest 5 supports Node.js `^22.12.0 || ^24.0.0 || >=26.0.0`. The published package supports Node.js 20.19 and newer. Repository maintenance scripts are TypeScript and run directly through Node.js 24's built-in type stripping.
- **pnpm 12.26.0**.
- **Rust 1.97.1** with `rustfmt` and `clippy` (pinned in [rust-toolchain.toml](./rust-toolchain.toml)).
- A supported local target from [the native target list](./apps/docs/docs/native-targets.mdx).

## Setup and verification

```sh
pnpm install
pnpm run build
pnpm run check
```

`pnpm run build` compiles the Rust N-API addon for the current host (`index.<target>.node` + `native.d.ts`) and compiles TypeScript into `dist/`. Generated binaries, `dist/`, `target/`, `.amamo-mdx/`, and `.doctrine/` directories are gitignored.

## Repository map

| Path                  | Responsibility                                                                    |
| --------------------- | --------------------------------------------------------------------------------- |
| `src/config.ts`       | Public configuration types, validation, conflict checks, and path normalization.  |
| `src/compiler.ts`     | Discovery, serialized queue, watch mode, and shared registry/index emission.      |
| `src/shiki.ts`        | Shiki highlighter lifecycle, bundled transformers, and on-demand grammar loading. |
| `src/vite.ts`         | Vite 8 plugin lifecycle, media dependency invalidation, and dev watcher.          |
| `src/next.ts`         | Next 16 config wrapper, phase-aware scan/build, and recursive watcher.            |
| `src/next-loader.cts` | Read-only Turbopack/Webpack loader with `index.json` verification and fallback.   |
| `src/next-runtime.ts` | On-demand Next document compilation and shared Shiki renderer memoization.        |
| `native/src/`         | Rust frontmatter validation, MDAST/HAST extensions, RaTeX math, cache, manifests. |
| `src/__tests__/`      | Vitest integration tests exercising the real native binding and adapters.         |
| `fixtures/next/`      | Next 16 fixture built with both Turbopack and Webpack in CI.                      |
| `scripts/`            | TypeScript maintenance scripts, including release artifact validation.            |
| `apps/docs/docs/`     | English and `zh-CN` Doctrine documentation sources.                               |

See [the architecture codemap](./docs/CODEMAPS/architecture.md) for the complete compilation flow.

## Commands

The table below reflects the root `package.json` scripts.

<!-- AUTO-GENERATED:START package-scripts -->

| Command                   | Purpose                                                                           |
| ------------------------- | --------------------------------------------------------------------------------- |
| `pnpm run build:native`   | Build the native binding for the current platform and generate `native.d.ts`.     |
| `pnpm run build:ts`       | Compile TypeScript into `dist/`.                                                  |
| `pnpm run build`          | Build the native binding, then TypeScript.                                        |
| `pnpm run docs:dev`       | Start the local Doctrine documentation server.                                    |
| `pnpm run docs:build`     | Build the static documentation site.                                              |
| `pnpm run format`         | Format supported files with Oxfmt and Rustfmt.                                    |
| `pnpm run format:check`   | Check Oxfmt and Rustfmt without changing files.                                   |
| `pnpm run lint`           | Run Oxlint.                                                                       |
| `pnpm run lint:fix`       | Apply safe Oxlint fixes.                                                          |
| `pnpm test`               | Rebuild the package and run the Vitest suite.                                     |
| `pnpm run test:rust`      | Run the Rust unit tests.                                                          |
| `pnpm run typecheck`      | Type-check TypeScript without emitting files.                                     |
| `pnpm run check:docs`     | Type-check and build the documentation site.                                      |
| `pnpm run check:npm`      | Type-check, rebuild, and run the Vitest suite.                                    |
| `pnpm run check:rust`     | Run Clippy and the Rust unit tests.                                               |
| `pnpm run check`          | Run formatting, lint, Clippy, Rust tests, type-checking, Vitest, and docs checks. |
| `pnpm run prepublishOnly` | Stage npm native packages with napi-rs before publication.                        |
| `pnpm run release`        | Run the maintainer-owned Verso release workflow.                                  |
| `pnpm run prepare`        | Install the repository's Git hooks after dependency installation.                 |

<!-- AUTO-GENERATED:END package-scripts -->

`DOCS_SITE_URL` optionally sets the canonical site URL during `docs:build`; local builds default to `http://localhost/`.

## Tests and documentation rules

- Keep spec files in `src/__tests__/` paired with their source module; shared test utilities belong in `src/__tests__/fixture.ts`.
- Run integration tests against the real native addon. Mock only external boundaries not owned by the test.
- Always update both the English (`*.mdx`) and Chinese (`*.zh-CN.mdx`) documentation pages together, keeping frontmatter keys and reader-facing facts aligned.
- Notice that `apps/docs` compiles with the published `@amamo/doctrine` dependency, so documentation pages must use standard MDX and Doctrine components rather than un-published syntax additions.
- Run `pnpm run check:docs` after editing documentation, links, navigation metadata, or `doctrine.config.ts`.
- Never hand-edit generated files under `dist/`, `.amamo-mdx/`, `.doctrine/`, or `native.d.ts`.

## Pull request checklist

- Changes have a single, focused responsibility.
- Public types, defaults, and diagnostics match the runtime implementation.
- Non-trivial syntax or compiler changes include Rust unit tests and end-to-end Vitest coverage.
- Both English and `zh-CN` documentation are updated when public behavior changes.
- `pnpm run check` passes without warnings.
