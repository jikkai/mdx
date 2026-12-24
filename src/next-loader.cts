import { readFile, realpath, stat } from 'node:fs/promises'
import path from 'node:path'
import type { IAmamoMDXConfig } from './config.js'
import type { INativeDocumentInput } from './native.js'
import { readNextCache } from './next-cache.cjs'

interface INextLoaderOptions {
  configFingerprint: string
  indexFile: string
}

interface INextLoaderContext {
  addDependency(file: string): void
  getOptions(): INextLoaderOptions
  resourcePath: string
}

interface INextLoaderDocument {
  cacheKey: string
  collection: string
  key: string
  locale?: string
  modifiedAt?: string
  slug?: string
}

interface INextLoaderIndex {
  cacheDirectory: string
  config: IAmamoMDXConfig
  configFingerprint: string
  documents: Record<string, INextLoaderDocument>
  version: number
}

// The compiler publishes the index by atomic rename. Share the read across concurrent
// loaders, but check the file identity on every request, including in watch mode.
let currentIndex: { file: string; revision: string; value: Promise<INextLoaderIndex> } | undefined

async function readIndex(file: string): Promise<INextLoaderIndex> {
  const info = await stat(file, { bigint: true })
  const revision = `${info.dev}:${info.ino}:${info.size}:${info.mtimeNs}:${info.ctimeNs}`
  if (currentIndex?.file === file && currentIndex.revision === revision) return currentIndex.value

  const value = readFile(file, 'utf8').then((contents) => JSON.parse(contents) as INextLoaderIndex)
  currentIndex = { file, revision, value }
  try {
    return await value
  } catch (error) {
    if (currentIndex?.value === value) currentIndex = undefined
    throw error
  }
}

function nextLoader(this: INextLoaderContext, source: string): Promise<string> {
  return compileModule(this, source)
}

async function compileModule(context: INextLoaderContext, source: string): Promise<string> {
  const options = context.getOptions()
  context.addDependency(options.indexFile)
  let config: IAmamoMDXConfig
  let cacheKey: string
  let input: INativeDocumentInput
  try {
    const [index, resource] = await Promise.all([
      readIndex(options.indexFile),
      realpath(path.resolve(context.resourcePath)),
    ])
    const document = index.documents?.[resource]
    if (
      index.version !== 2 ||
      index.configFingerprint !== options.configFingerprint ||
      typeof index.cacheDirectory !== 'string' ||
      typeof index.config !== 'object' ||
      index.config === null ||
      index.config.cache.directory !== index.cacheDirectory ||
      typeof document?.cacheKey !== 'string' ||
      !/^[a-f0-9]{64}$/.test(document.cacheKey) ||
      typeof document.collection !== 'string' ||
      typeof document.key !== 'string'
    ) {
      throw new Error('index entry does not match this build')
    }
    cacheKey = document.cacheKey
    config = index.config
    input = {
      collection: document.collection,
      file: resource,
      key: document.key,
      locale: document.locale,
      modifiedAt: document.modifiedAt,
      slug: document.slug,
      source,
    }
  } catch (error) {
    throw new Error(
      `AMAMO_NEXT_CACHE_MISS: ${context.resourcePath}; rerun the coordinated amamo-mdx build`,
      { cause: error },
    )
  }
  let record = await readNextCache(
    config.cache.directory,
    options.configFingerprint,
    cacheKey,
    input,
  )
  if (!record) {
    const { compileNextDocument } = await import('./next-runtime.js')
    record = await compileNextDocument(config, input)
  }
  for (const dependency of [...record.dependencies, ...record.missingDependencies]) {
    context.addDependency(dependency)
  }
  return record.module
}

export = nextLoader
