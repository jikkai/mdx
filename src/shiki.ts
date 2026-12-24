import { availableParallelism } from 'node:os'
import { Worker } from 'node:worker_threads'
import type { HighlighterCore, ShikiTransformer } from 'shiki/core'
import {
  transformerMetaHighlight,
  transformerMetaWordHighlight,
  transformerNotationDiff,
  transformerNotationErrorLevel,
  transformerNotationFocus,
  transformerNotationHighlight,
  transformerNotationWordHighlight,
  transformerRemoveLineBreak,
  transformerRemoveNotationEscape,
} from '@shikijs/transformers'
import { createHighlighterCore } from 'shiki/core'
import { createJavaScriptRegexEngine } from 'shiki/engine/javascript'
import { createOnigurumaEngine } from 'shiki/engine/oniguruma'
import { bundledLanguages, bundledLanguagesAlias } from 'shiki/langs'
import { bundledThemes } from 'shiki/themes'
import type { INormalizedHighlightConfig, JsonValue } from './config.js'
import type { ICodeBlock, IHighlightedCodeBlock, IPackedHighlights } from './native.js'

export interface IShikiRenderer {
  dispose(): void
  highlight(blocks: ICodeBlock[]): Promise<IHighlightedCodeBlock[]>
  highlightPacked(blocks: ICodeBlock[]): Promise<IPackedHighlights>
}

// Each worker initializes a grammar registry and regex engine. Only amortize
// that cost over large batches of distinct snippets.
const BLOCKS_PER_WORKER = 1024
const MAX_WORKERS = 6
const BLOCK_SETUP_WEIGHT = 100
const MAX_CACHED_BLOCKS = 8192
const MAX_POOLED_JS_HIGHLIGHTERS = 8
const NOTATION_PATTERN = /\[\\?!code/i
const PLAIN_LANGUAGES = new Set(['text', 'plain', 'plaintext'])
const sharedJsRegexCache = new Map<string, RegExp | Error>()

interface IPooledJsHighlighter {
  highlighter: HighlighterCore
  loading: Map<string, Promise<string>>
}

const pooledJsHighlighters = new Map<string, Promise<IPooledJsHighlighter>>()

function acquireJsHighlighter(
  lightTheme: string,
  darkTheme: string,
): Promise<IPooledJsHighlighter> {
  const poolKey = `${lightTheme}\0${darkTheme}`
  const existing = pooledJsHighlighters.get(poolKey)
  if (existing) return existing
  if (pooledJsHighlighters.size >= MAX_POOLED_JS_HIGHLIGHTERS) {
    pooledJsHighlighters.clear()
  }
  const promise = createHighlighterCore({
    engine: createJavaScriptRegexEngine({ cache: sharedJsRegexCache }),
    langs: [],
    themes: [themeLoader(lightTheme), themeLoader(darkTheme)],
  }).then((highlighter) => ({
    highlighter,
    loading: new Map<string, Promise<string>>(),
  }))
  pooledJsHighlighters.set(poolKey, promise)
  return promise
}

function languageClassTransformer(language: string): ShikiTransformer {
  const className = `language-${language}`
  return {
    pre(node) {
      this.addClassToHast(node, className)
    },
  }
}

function metadataTransformer(metadata: string): ShikiTransformer {
  return {
    pre(node) {
      node.properties['data-meta'] = metadata
    },
  }
}

function themeLoader(name: string) {
  if (!Object.hasOwn(bundledThemes, name)) {
    throw new Error(`AMAMO_SHIKI_UNKNOWN_THEME: Unknown bundled Shiki theme \`${name}\``)
  }
  return bundledThemes[name as keyof typeof bundledThemes]
}

function languageLoader(name: string) {
  if (Object.hasOwn(bundledLanguages, name)) {
    return bundledLanguages[name as keyof typeof bundledLanguages]
  }
  if (Object.hasOwn(bundledLanguagesAlias, name)) {
    return bundledLanguagesAlias[name as keyof typeof bundledLanguagesAlias]
  }
  return undefined
}

async function highlightInWorkers(
  config: INormalizedHighlightConfig,
  blocks: ICodeBlock[],
  count: number,
): Promise<string[]> {
  const workers: Worker[] = []
  // Adjacent snippets often share grammars. Keep them together, balancing
  // source length and per-block setup without reordering the result.
  const chunks: ICodeBlock[][] = Array.from({ length: count }, () => [])
  const total = blocks.reduce((sum, block) => sum + block.code.length + BLOCK_SETUP_WEIGHT, 0)
  let offset = 0
  for (const block of blocks) {
    const index = Math.floor((offset * count) / total)
    chunks[index]?.push(block)
    offset += block.code.length + BLOCK_SETUP_WEIGHT
  }
  try {
    const results = await Promise.all(
      chunks
        .filter((chunk) => chunk.length > 0)
        .map(async (chunk) => {
          const worker = new Worker(new URL('../dist/shiki-worker.js', import.meta.url), {
            execArgv: [],
            workerData: { blocks: chunk, config },
          })
          workers.push(worker)
          return new Promise<string[]>((resolve, reject) => {
            let result: string[] | undefined
            worker.once('message', (hasts: string[]) => {
              result = hasts
            })
            worker.once('error', reject)
            worker.once('exit', (code) => {
              if (code === 0 && result) resolve(result)
              else
                reject(new Error(`AMAMO_SHIKI_WORKER_EXIT: Shiki worker exited with code ${code}`))
            })
          })
        }),
    )
    return results.flat()
  } finally {
    await Promise.all(workers.map((worker) => worker.terminate()))
  }
}

export async function createShikiRenderer(
  config: INormalizedHighlightConfig,
  options: { parallel?: boolean } = {},
): Promise<IShikiRenderer> {
  const pooled = config.engine === 'javascript'
  let highlighter: HighlighterCore
  let loading: Map<string, Promise<string>>
  if (pooled) {
    const shared = await acquireJsHighlighter(config.themes.light, config.themes.dark)
    highlighter = shared.highlighter
    loading = shared.loading
  } else {
    highlighter = await createHighlighterCore({
      engine: createOnigurumaEngine(import('shiki/wasm')),
      langs: [],
      themes: [themeLoader(config.themes.light), themeLoader(config.themes.dark)],
    })
    loading = new Map<string, Promise<string>>()
  }
  const blockCache = new Map<string, string>()
  const languageTransformers = new Map<string, ShikiTransformer>()
  const themes = {
    dark: config.themes.dark,
    light: config.themes.light,
  }
  // Hoist stateless transformers once per renderer so RegExp instances and closures are never
  // re-allocated per code block.
  const metaHighlight = transformerMetaHighlight({ className: 'line-highlighted' })
  const metaWordHighlight = transformerMetaWordHighlight({ className: 'word-highlighted' })
  const removeLineBreak = transformerRemoveLineBreak()
  const notationTransformers: ShikiTransformer[] = [
    transformerNotationHighlight({ classActiveLine: 'line-highlighted' }),
    transformerNotationDiff({
      classLineAdd: 'line-diff-add',
      classLineRemove: 'line-diff-remove',
    }),
    transformerNotationFocus({ classActiveLine: 'line-focused' }),
    transformerNotationErrorLevel({
      classMap: {
        error: ['line-highlighted', 'line-error'],
        warning: ['line-highlighted', 'line-warning'],
        info: ['line-highlighted', 'line-info'],
      },
    }),
    transformerNotationWordHighlight({
      classActiveWord: 'word-highlighted',
      classActivePre: 'has-word-highlighted',
    }),
    transformerRemoveNotationEscape(),
  ]
  let disposed = false

  function getLanguageTransformer(language: string): ShikiTransformer {
    let transformer = languageTransformers.get(language)
    if (!transformer) {
      transformer = languageClassTransformer(language)
      languageTransformers.set(language, transformer)
    }
    return transformer
  }

  async function loadLanguage(requested: string | null): Promise<string> {
    if (!requested || PLAIN_LANGUAGES.has(requested)) {
      return 'text'
    }
    const existing = loading.get(requested)
    if (existing) return existing

    const loader = languageLoader(requested)
    if (!loader) {
      if (config.unknownLanguage === 'plain') return 'text'
      throw new Error(
        `AMAMO_SHIKI_UNKNOWN_LANGUAGE: Unknown bundled Shiki language \`${requested}\``,
      )
    }
    const dependency = requested === 'mdx' ? loadLanguage('tsx') : Promise.resolve()
    const promise = dependency.then(() => highlighter.loadLanguage(loader)).then(() => requested)
    loading.set(requested, promise)
    return promise
  }

  if (config.languages !== 'auto') {
    await Promise.all(config.languages.map((language) => loadLanguage(language)))
  }

  async function highlightCore(blocks: ICodeBlock[]): Promise<IPackedHighlights> {
    if (disposed) throw new Error('AMAMO_SHIKI_DISPOSED: Shiki renderer is disposed')
    if (blocks.length === 0) {
      return { mappings: [], uniqueHasts: [] }
    }

    const uniqueHasts: string[] = []
    const batchKeyToIndex = new Map<string, number>()
    const misses: Array<{ block: ICodeBlock; key: string; uniqueIndex: number }> = []
    const mappings: IPackedHighlights['mappings'] = Array.from({ length: blocks.length })

    for (let index = 0; index < blocks.length; index++) {
      const block = blocks[index]
      if (!block) continue
      const key = `${block.lang ?? ''}\0${block.meta ?? ''}\0${block.code}`
      let uniqueIndex = batchKeyToIndex.get(key)
      if (uniqueIndex === undefined) {
        uniqueIndex = uniqueHasts.length
        batchKeyToIndex.set(key, uniqueIndex)
        const cached = blockCache.get(key)
        if (cached !== undefined) {
          uniqueHasts.push(cached)
        } else {
          uniqueHasts.push('')
          misses.push({ block, key, uniqueIndex })
        }
      }
      mappings[index] = {
        blockId: block.blockId,
        documentId: block.documentId,
        hastIndex: uniqueIndex,
      }
    }

    const workerCount =
      options.parallel !== false && misses.length >= BLOCKS_PER_WORKER * 2
        ? Math.min(
            MAX_WORKERS,
            availableParallelism(),
            Math.floor(misses.length / BLOCKS_PER_WORKER),
          )
        : 0
    if (workerCount > 1) {
      const rendered = await highlightInWorkers(
        config,
        misses.map(({ block }) => block),
        workerCount,
      )
      for (const [index, miss] of misses.entries()) {
        const hast = rendered[index]
        if (!hast) throw new Error('AMAMO_SHIKI_RESULT_MISSING: Highlighted code block is missing')
        uniqueHasts[miss.uniqueIndex] = hast
      }
    } else if (misses.length > 0) {
      const uniqueLangs = new Set<string | null>()
      for (const miss of misses) uniqueLangs.add(miss.block.lang)
      const resolvedLangs = new Map<string | null, string>()
      await Promise.all(
        [...uniqueLangs].map(async (lang) => {
          resolvedLangs.set(lang, await loadLanguage(lang))
        }),
      )

      for (const { block, uniqueIndex } of misses) {
        const language = block.lang
        const meta = block.meta
        const transformers: ShikiTransformer[] = []
        if (language && !PLAIN_LANGUAGES.has(language)) {
          transformers.push(getLanguageTransformer(language))
        }
        if (meta) {
          transformers.push(metadataTransformer(meta))
          if (meta.includes('{')) transformers.push(metaHighlight)
          if (meta.includes('/')) transformers.push(metaWordHighlight)
        }
        if (NOTATION_PATTERN.test(block.code)) {
          transformers.push(...notationTransformers)
        }
        transformers.push(removeLineBreak)

        const hast = JSON.stringify(
          highlighter.codeToHast(block.code, {
            colorReplacements: config.colorReplacements,
            lang: resolvedLangs.get(language) ?? 'text',
            meta: meta ? { __raw: meta } : undefined,
            themes,
            transformers,
          }),
        )

        uniqueHasts[uniqueIndex] = hast
      }
    }

    // Avoid pinning a partial corpus in long-lived build processes.
    if (misses.length <= MAX_CACHED_BLOCKS) {
      if (blockCache.size + misses.length > MAX_CACHED_BLOCKS) blockCache.clear()
      for (const { key, uniqueIndex } of misses) {
        const hast = uniqueHasts[uniqueIndex]
        if (hast) blockCache.set(key, hast)
      }
    }
    return { mappings, uniqueHasts }
  }

  return {
    dispose() {
      if (disposed) return
      disposed = true
      blockCache.clear()
      languageTransformers.clear()
      if (!pooled) highlighter.dispose()
    },
    async highlight(blocks) {
      const packed = await highlightCore(blocks)
      const hasts = packed.uniqueHasts.map((hast) => JSON.parse(hast) as JsonValue)
      return packed.mappings.map((mapping) => {
        const hast = hasts[mapping.hastIndex]
        if (hast === undefined || hast === null) {
          throw new Error('AMAMO_SHIKI_RESULT_MISSING: Highlighted code block is missing')
        }
        return {
          blockId: mapping.blockId,
          documentId: mapping.documentId,
          hast,
        }
      })
    },
    highlightPacked(blocks) {
      return highlightCore(blocks)
    },
  }
}
