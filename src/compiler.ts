import type { FSWatcher } from 'node:fs'
import type { FileHandle } from 'node:fs/promises'
import { execFile } from 'node:child_process'
import { existsSync, realpathSync, watch } from 'node:fs'
import { mkdir, open, readFile, readdir, rename, rm, stat } from 'node:fs/promises'
import path from 'node:path'
import { promisify } from 'node:util'
import type { IAmamoMDXConfig, IAmamoMdxConfig, INormalizedCollectionConfig } from './config.js'
import { normalizeConfig } from './config.js'
import type {
  IDocumentMetadata,
  IDocumentRecord,
  INativeDocumentInput,
  IPackedHighlights,
} from './native.js'
import {
  configurationFingerprint,
  prepareNativeBatch,
  pruneNativeCache,
  removeNativeCacheEntry,
  renderNativeManifests,
  scanNativeDocuments,
} from './native.js'
import type { IShikiRenderer } from './shiki.js'

export interface IBuildResult {
  cached: number
  compiled: number
  discovered: number
  outputsWritten: number
}

export interface ITransformResult {
  cached: boolean
  code: string
  map: null
  outputsWritten: number
  record: IDocumentRecord
}

export interface ICompiler {
  build(): Promise<IBuildResult>
  dispose(): Promise<void>
  remove(file: string): Promise<number>
  transform(file: string): Promise<ITransformResult>
}

export interface IAdapterCompiler extends ICompiler {
  readonly generatedCollectionModule: string
  isContentFile(file: string): boolean
  filesReferencingMedia(file: string): string[]
  scan(): Promise<IBuildResult>
  startWatch(
    onGeneratedChange?: (paths: string[]) => Promise<void> | void,
    onError?: (error: Error) => void,
  ): () => void
  transformSource(file: string, source: string): Promise<ITransformResult>
}

interface IFileMetadata {
  collection: string
  file: string
  key: string
  locale?: string
  slug: string
}

interface IIncrementalOutputChange {
  next: IDocumentMetadata
  previous: IDocumentMetadata | undefined
}

let temporaryFileId = 0
const execFileAsync = promisify(execFile)
const EMPTY_PACKED_HIGHLIGHTS: IPackedHighlights = { mappings: [], uniqueHasts: [] }
const GENERATED_COLLECTION_TYPES = generateCollectionTypes()

class Compiler implements IAdapterCompiler {
  public readonly generatedCollectionModule: string

  private buildInFlight: Promise<IBuildResult> | undefined
  private disposed = false
  private generatedListener: ((paths: string[]) => Promise<void> | void) | undefined
  private readonly gitModifiedTimes = new Map<string, string>()
  private readonly lastWritten = new Map<string, string>()
  private readonly modules = new Map<string, string>()
  private outputsInitialized = false
  private readonly realpathCache = new Map<string, string>()
  private readonly records = new Map<string, IDocumentMetadata>()
  private outputCache:
    | {
        documents: Record<string, ReturnType<typeof indexEntry>>
        records: IDocumentMetadata[]
      }
    | undefined
  private readonly sources = new Map<string, string>()
  private shikiPromise: Promise<IShikiRenderer> | undefined
  private tail: Promise<void> = Promise.resolve()
  private watcher: FSWatcher | undefined

  public constructor(
    private readonly config: IAmamoMDXConfig,
    private readonly retainModules: boolean,
  ) {
    this.generatedCollectionModule = path.join(config.generatedDirectory, 'collections.mjs')
  }

  public build(): Promise<IBuildResult> {
    if (this.buildInFlight) return this.buildInFlight
    const operation = this.enqueue(() => this.buildNow())
    const tracked = operation.then(
      (result) => {
        this.buildInFlight = undefined
        return result
      },
      (error: unknown) => {
        this.buildInFlight = undefined
        throw error
      },
    )
    this.buildInFlight = tracked
    return tracked
  }

  public transform(file: string): Promise<ITransformResult> {
    return this.enqueue(() => this.transformNow(this.resolveFileId(file)))
  }

  public transformSource(file: string, source: string): Promise<ITransformResult> {
    return this.enqueue(() => this.transformNow(this.resolveFileId(file), source))
  }

  public scan(): Promise<IBuildResult> {
    return this.enqueue(() => this.scanNow())
  }

  public remove(file: string): Promise<number> {
    return this.enqueue(() => this.removeNow(this.resolveFileId(file)))
  }

  public async dispose(): Promise<void> {
    if (this.disposed) return
    await this.enqueue(async () => {
      this.watcher?.close()
      this.watcher = undefined
      const shiki = this.shikiPromise ? await this.shikiPromise : undefined
      shiki?.dispose()
      this.realpathCache.clear()
      this.disposed = true
    }, false)
  }

  public isContentFile(file: string): boolean {
    return this.metadataForFile(this.resolveFileId(file)) !== undefined
  }

  public filesReferencingMedia(file: string): string[] {
    const absolute = path.resolve(file)
    return [...this.records.values()]
      .filter(
        (record) =>
          record.dependencies.includes(absolute) || record.missingDependencies.includes(absolute),
      )
      .map((record) => record.file)
  }

  public startWatch(
    onGeneratedChange?: (paths: string[]) => Promise<void> | void,
    onError: (error: Error) => void = console.error,
  ): () => void {
    if (this.watcher) return () => this.stopWatch()
    this.generatedListener = onGeneratedChange
    const extensions = [
      ...new Set(
        Object.values(this.config.collections).flatMap((collection) => collection.extensions),
      ),
    ]
    const queued = new Set<string>()
    this.watcher = watch(this.config.root, { recursive: true }, (_event, filename) => {
      if (!filename || !extensions.some((extension) => filename.endsWith(extension))) return
      const file = path.resolve(this.config.root, filename)
      if (queued.has(file) || (!this.isContentFile(file) && !this.records.has(file))) return
      queued.add(file)
      return this.enqueue(async () => {
        queued.delete(file)
        this.realpathCache.delete(file)
        const absolute = this.resolveFileId(file)
        try {
          await this.transformNow(absolute)
        } catch (error) {
          if (!isMissingFile(error) || existsSync(absolute)) throw error
          await this.removeNow(absolute)
        }
      }).catch((error: unknown) => onError(asError(error)))
    })
    this.watcher.on('error', onError)
    return () => this.stopWatch()
  }

  private stopWatch(): void {
    this.watcher?.close()
    this.watcher = undefined
    this.generatedListener = undefined
  }

  private resolveFileId(file: string): string {
    const stripped = file.split('?')[0] ?? file
    const cached = this.realpathCache.get(stripped)
    if (cached !== undefined) return cached
    const resolved = cleanFileId(stripped)
    if (this.realpathCache.size >= 4096) this.realpathCache.clear()
    this.realpathCache.set(stripped, resolved)
    return resolved
  }

  private enqueue<T>(operation: () => Promise<T>, requireOpen = true): Promise<T> {
    const run = async () => {
      if (requireOpen && this.disposed)
        throw new Error('AMAMO_COMPILER_DISPOSED: Compiler is disposed')
      return operation()
    }
    const result = this.tail.then(run, run)
    this.tail = result.then(
      () => undefined,
      () => undefined,
    )
    return result
  }

  private async buildNow(): Promise<IBuildResult> {
    if (!this.config.cache.enabled && this.config.highlight.enabled) {
      this.shikiPromise ??= this.loadShiki()
    }
    const discovered = await this.discover()
    const records = await this.compile(discovered, this.retainModules)
    this.replaceRecords(records.map(documentMetadata), discovered)
    this.modules.clear()
    if (this.retainModules) {
      for (const record of records) this.modules.set(path.resolve(record.file), record.module)
    }
    const changed = await this.writeOutputs()
    if (this.config.cache.enabled) {
      pruneNativeCache(
        this.config.cache.directory,
        records.map((record) => record.cacheKey),
      )
    }
    await this.notifyGeneratedChange(changed)
    return {
      cached: records.filter((record) => record.cached).length,
      compiled: records.filter((record) => !record.cached).length,
      discovered: discovered.length,
      outputsWritten: changed.length,
    }
  }

  private async scanNow(): Promise<IBuildResult> {
    const discovered = await this.discover()
    const records = scanNativeDocuments(this.config, discovered)
    this.replaceRecords(records, discovered)
    this.modules.clear()
    const changed = await this.writeOutputs()
    if (this.config.cache.enabled) {
      pruneNativeCache(
        this.config.cache.directory,
        records.map((record) => record.cacheKey),
      )
    }
    await this.notifyGeneratedChange(changed)
    return {
      cached: records.filter((record) => record.cached).length,
      compiled: 0,
      discovered: discovered.length,
      outputsWritten: changed.length,
    }
  }

  private async removeNow(file: string): Promise<number> {
    this.realpathCache.delete(file)
    const current = this.records.get(file)
    if (!current) return 0
    this.records.delete(file)
    this.outputCache = undefined
    this.modules.delete(file)
    this.sources.delete(file)
    const changed = await this.writeOutputs()
    if (this.config.cache.enabled)
      removeNativeCacheEntry(this.config.cache.directory, current.cacheKey)
    await this.notifyGeneratedChange(changed)
    return changed.length
  }

  private async transformNow(file: string, source?: string): Promise<ITransformResult> {
    const current = this.records.get(file)
    const currentModule = this.modules.get(file)
    if (
      source !== undefined &&
      source === this.sources.get(file) &&
      current &&
      currentModule !== undefined &&
      current.dependencies.every(existsSync) &&
      !current.missingDependencies.some(existsSync)
    ) {
      return {
        cached: true,
        code: currentModule,
        map: null,
        outputsWritten: 0,
        record: { ...current, cached: true, module: currentModule },
      }
    }
    const metadata = this.metadataForFile(file)
    if (!metadata) {
      throw new Error(`AMAMO_FILE_OUTSIDE_COLLECTION: ${file}`)
    }
    if (current?.collection !== metadata.collection || current.key !== metadata.key) {
      for (const record of this.records.values()) {
        if (record.collection === metadata.collection && record.key === metadata.key) {
          throw new Error(`AMAMO_DOCUMENT_DUPLICATE_KEY: ${metadata.collection}/${metadata.key}`)
        }
      }
    }
    const [content, modifiedAt] = await Promise.all([
      source ?? readFile(file, 'utf8'),
      this.modifiedAt(file),
    ])
    const records = await this.compile([{ ...metadata, source: content, modifiedAt }], true)
    const record = records[0]
    if (!record) throw new Error(`AMAMO_NATIVE_RESULT_MISSING: ${file}`)
    const nextMeta = documentMetadata(record)
    this.records.set(file, nextMeta)
    if (
      this.outputCache &&
      current &&
      current.collection === nextMeta.collection &&
      current.key === nextMeta.key
    ) {
      const index = this.outputCache.records.indexOf(current)
      if (index === -1) {
        this.outputCache = undefined
      } else {
        this.outputCache.records[index] = nextMeta
        this.outputCache.documents[file] = indexEntry(nextMeta)
      }
    } else {
      this.outputCache = undefined
    }
    if (this.retainModules) {
      this.modules.set(file, record.module)
      this.sources.set(file, content)
    }
    const changed = await this.writeOutputs({ next: nextMeta, previous: current })
    if (this.config.cache.enabled && current && current.cacheKey !== record.cacheKey) {
      removeNativeCacheEntry(this.config.cache.directory, current.cacheKey)
    }
    await this.notifyGeneratedChange(changed)
    return {
      cached: record.cached,
      code: record.module,
      map: null,
      outputsWritten: changed.length,
      record,
    }
  }

  private async loadShiki(): Promise<IShikiRenderer> {
    const { createShikiRenderer } = await import('./shiki.js')
    return createShikiRenderer(this.config.highlight)
  }

  private async compile(
    inputs: INativeDocumentInput[],
    includeModules: boolean,
  ): Promise<IDocumentRecord[]> {
    const batch = prepareNativeBatch(this.config, inputs, { includeModules })
    let highlights: IPackedHighlights = EMPTY_PACKED_HIGHLIGHTS
    if (this.config.highlight.enabled && batch.codeBlocks.length > 0) {
      this.shikiPromise ??= this.loadShiki()
      highlights = await (await this.shikiPromise).highlightPacked(batch.codeBlocks)
    }
    return batch.finishPacked(highlights)
  }

  private async discover(): Promise<INativeDocumentInput[]> {
    const sortedCollections = Object.entries(this.config.collections).toSorted(([left], [right]) =>
      left.localeCompare(right),
    )
    const history = this.config.derived.lastModified
      ? readGitHistory(
          this.config.root,
          sortedCollections.map(([, config]) => config.directory),
        )
      : undefined
    const walkedByCollection = await Promise.all(
      sortedCollections.map(async ([collection, config]) => ({
        collection,
        files: await walkFiles(config.directory),
      })),
    )
    const documentsMetadata: INativeDocumentInput[] = []
    const keys = new Map<string, string>()
    for (const { collection, files } of walkedByCollection) {
      for (const file of files) {
        const metadata = this.metadataForFile(file, collection)
        if (!metadata) continue
        const duplicateKey = `${metadata.collection}\0${metadata.key}`
        const duplicate = keys.get(duplicateKey)
        if (duplicate) {
          throw new Error(
            `AMAMO_DOCUMENT_DUPLICATE_KEY: ${metadata.collection}/${metadata.key} is shared by ${duplicate} and ${file}`,
          )
        }
        keys.set(duplicateKey, file)
        documentsMetadata.push(metadata)
      }
    }
    this.gitModifiedTimes.clear()
    if (history) {
      const log = await history
      if (log) {
        const wanted = new Map(
          documentsMetadata.map(({ file }) => [
            path.relative(this.config.root, file).split(path.sep).join('/'),
            file,
          ]),
        )
        let commitTime: string | undefined
        for (const line of log.split(/\r?\n/u)) {
          if (line.startsWith('AMAMO_COMMIT:')) {
            commitTime = line.slice('AMAMO_COMMIT:'.length)
          } else if (line && commitTime) {
            const file = wanted.get(line)
            if (file) {
              this.gitModifiedTimes.set(file, commitTime)
              wanted.delete(line)
              if (wanted.size === 0) break
            }
          }
        }
      }
    }
    documentsMetadata.sort((left, right) => left.file.localeCompare(right.file))
    if (!this.retainModules && !this.config.derived.lastModified) return documentsMetadata
    await Promise.all(
      documentsMetadata.map(async (metadata) => {
        const [source, modifiedAt] = await Promise.all([
          this.retainModules ? readFile(metadata.file, 'utf8') : undefined,
          this.modifiedAt(metadata.file),
        ])
        metadata.modifiedAt = modifiedAt
        metadata.source = source
      }),
    )
    return documentsMetadata
  }

  private async modifiedAt(file: string): Promise<string | undefined> {
    if (!this.config.derived.lastModified) return undefined
    return this.gitModifiedTimes.get(file) ?? (await stat(file)).mtime.toISOString()
  }

  private metadataForFile(file: string, expectedCollection?: string): IFileMetadata | undefined {
    const absolute = path.resolve(file)
    for (const [collection, config] of Object.entries(this.config.collections)) {
      if (expectedCollection && collection !== expectedCollection) continue
      const relative = path.relative(config.directory, absolute)
      if (relative.startsWith('..') || path.isAbsolute(relative)) continue
      const extension = config.extensions.find((value) => relative.endsWith(value))
      if (!extension) continue
      return deriveMetadata(collection, config, absolute, relative.slice(0, -extension.length))
    }
    return undefined
  }

  private async writeOutputs(incremental?: IIncrementalOutputChange): Promise<string[]> {
    const canSkipUnchanged = incremental !== undefined && this.outputsInitialized
    const prev = incremental?.previous
    const next = incremental?.next

    const manifestsChanged =
      !canSkipUnchanged ||
      !prev ||
      !next ||
      prev.key !== next.key ||
      !jsonValuesEqual(prev.projections, next.projections)

    const collectionsChanged =
      !canSkipUnchanged ||
      !prev ||
      !next ||
      prev.file !== next.file ||
      prev.collection !== next.collection ||
      prev.key !== next.key ||
      prev.locale !== next.locale ||
      prev.slug !== next.slug ||
      !jsonValuesEqual(prev.frontmatter, next.frontmatter) ||
      !jsonValuesEqual(prev.derived, next.derived)

    const indexChanged =
      !canSkipUnchanged ||
      !prev ||
      !next ||
      prev.cacheKey !== next.cacheKey ||
      prev.collection !== next.collection ||
      prev.key !== next.key ||
      prev.locale !== next.locale ||
      prev.modifiedAt !== next.modifiedAt ||
      prev.slug !== next.slug

    if (!manifestsChanged && !collectionsChanged && !indexChanged) {
      return []
    }

    if (!this.outputCache) {
      const records = [...this.records.values()].toSorted(compareRecords)
      const documents: Record<string, ReturnType<typeof indexEntry>> = {}
      for (const record of records) documents[record.file] = indexEntry(record)
      this.outputCache = { documents, records }
    }
    const { documents, records } = this.outputCache
    const outputs: Array<{ contents: string; path: string }> = []
    if (manifestsChanged) {
      outputs.push(...renderNativeManifests(this.config, records))
    }
    if (collectionsChanged) {
      outputs.push({
        contents: generateCollectionModule(this.config, records),
        path: this.generatedCollectionModule,
      })
    }
    if (!canSkipUnchanged) {
      outputs.push({
        contents: GENERATED_COLLECTION_TYPES,
        path: path.join(this.config.generatedDirectory, 'collections.d.mts'),
      })
    }
    if (indexChanged) {
      outputs.push({
        contents: `${JSON.stringify(
          {
            cacheDirectory: this.config.cache.directory,
            config: this.config,
            configFingerprint: configurationFingerprint(this.config),
            documents,
            version: 2,
          },
          null,
          2,
        )}\n`,
        path: path.join(this.config.generatedDirectory, 'index.json'),
      })
    }

    const sortedOutputs = outputs.toSorted((left, right) => left.path.localeCompare(right.path))
    const writtenFlags = await Promise.all(
      sortedOutputs.map(async (output) => {
        if (canSkipUnchanged) {
          const previous = this.lastWritten.get(output.path)
          if (previous !== undefined && previous !== output.contents) {
            await writeAtomicFile(output.path, output.contents)
            this.lastWritten.set(output.path, output.contents)
            return true
          }
        }
        const written = await writeIfChanged(output.path, output.contents)
        this.lastWritten.set(output.path, output.contents)
        return written
      }),
    )
    if (!canSkipUnchanged) {
      this.outputsInitialized = true
    }
    const changed: string[] = []
    for (let index = 0; index < sortedOutputs.length; index++) {
      const output = sortedOutputs[index]
      if (writtenFlags[index] && output) changed.push(output.path)
    }
    return changed
  }

  private replaceRecords(records: IDocumentMetadata[], inputs: INativeDocumentInput[]): void {
    this.records.clear()
    this.outputCache = undefined
    for (const record of records) this.records.set(path.resolve(record.file), record)
    this.sources.clear()
    if (this.retainModules) {
      for (const input of inputs) {
        if (input.source !== undefined) this.sources.set(input.file, input.source)
      }
    }
  }

  private async notifyGeneratedChange(paths: string[]): Promise<void> {
    if (paths.length === 0 || !this.generatedListener) return
    await this.generatedListener(paths)
  }
}

export async function createCompiler(config: IAmamoMdxConfig): Promise<ICompiler> {
  return createAdapterCompiler(config, { retainModules: false })
}

export async function createAdapterCompiler(
  config: IAmamoMdxConfig,
  options: { retainModules?: boolean } = {},
): Promise<IAdapterCompiler> {
  const normalized = normalizeConfig(config)
  return new Compiler(normalized, options.retainModules ?? true)
}

function jsonValuesEqual(left: unknown, right: unknown): boolean {
  if (left === right) return true
  if (typeof left !== 'object' || typeof right !== 'object' || left === null || right === null) {
    return false
  }
  if (Array.isArray(left)) {
    if (!Array.isArray(right) || left.length !== right.length) return false
    for (let index = 0; index < left.length; index++) {
      if (!jsonValuesEqual(left[index], right[index])) return false
    }
    return true
  }
  if (Array.isArray(right)) return false
  const leftObj = left as Record<string, unknown>
  const rightObj = right as Record<string, unknown>
  const leftKeys = Object.keys(leftObj)
  const rightKeys = Object.keys(rightObj)
  if (leftKeys.length !== rightKeys.length) return false
  for (const key of leftKeys) {
    if (!Object.hasOwn(rightObj, key) || !jsonValuesEqual(leftObj[key], rightObj[key])) {
      return false
    }
  }
  return true
}

function deriveMetadata(
  collection: string,
  config: INormalizedCollectionConfig,
  file: string,
  extensionless: string,
): IFileMetadata {
  const segments = extensionless.split(path.sep)
  let name = segments.pop() ?? ''
  let locale: string | undefined
  if (config.locales) {
    locale = config.locales.default
    for (const candidate of config.locales.names.toSorted(
      (left, right) => right.length - left.length,
    )) {
      const suffix = `.${candidate}`
      if (name.endsWith(suffix)) {
        name = name.slice(0, -suffix.length)
        locale = candidate
        break
      }
    }
  }
  if (!config.slug.indexNames.includes(name)) segments.push(name)
  const slug = segments.filter(Boolean).join('/') || '/'
  return {
    collection,
    file,
    key: locale ? `${locale}:${slug}` : slug,
    locale,
    slug,
  }
}

async function walkFiles(directory: string): Promise<string[]> {
  const entries = (await readdir(directory, { withFileTypes: true })).toSorted((left, right) =>
    left.name.localeCompare(right.name),
  )
  const subdirs: Array<{ index: number; promise: Promise<string[]> }> = []
  const items: Array<string | null> = Array.from({ length: entries.length }, () => null)

  for (let index = 0; index < entries.length; index++) {
    const entry = entries[index]
    if (!entry) continue
    const file = path.join(directory, entry.name)
    if (entry.isDirectory()) {
      subdirs.push({ index, promise: walkFiles(file) })
    } else if (entry.isFile()) {
      items[index] = file
    }
  }

  const nested = await Promise.all(subdirs.map((sub) => sub.promise))
  const nestedByIndex = new Map<number, string[]>()
  for (let index = 0; index < subdirs.length; index++) {
    const sub = subdirs[index]
    const list = nested[index]
    if (sub && list) nestedByIndex.set(sub.index, list)
  }

  const files: string[] = []
  for (let index = 0; index < entries.length; index++) {
    const file = items[index]
    if (file !== null && file !== undefined) {
      files.push(file)
    } else {
      const nestedFiles = nestedByIndex.get(index)
      if (nestedFiles) files.push(...nestedFiles)
    }
  }
  return files
}

function generateCollectionModule(config: IAmamoMDXConfig, records: IDocumentMetadata[]): string {
  const collections = Object.keys(config.collections).toSorted()
  const byCollection = new Map<string, IDocumentMetadata[]>()
  for (const record of records) {
    let list = byCollection.get(record.collection)
    if (!list) {
      list = []
      byCollection.set(record.collection, list)
    }
    list.push(record)
  }
  const lines = ['export const collections = {']
  for (const collection of collections) {
    lines.push(`  ${JSON.stringify(collection)}: [`)
    for (const record of byCollection.get(collection) ?? []) {
      const specifier = importSpecifier(config.generatedDirectory, record.file)
      const metadata = JSON.stringify({
        derived: record.derived,
        frontmatter: record.frontmatter,
        key: record.key,
        locale: record.locale,
        slug: record.slug,
      })
      lines.push(`    { ...${metadata}, load: () => import(${JSON.stringify(specifier)}) },`)
    }
    lines.push('  ],')
  }
  lines.push('};', 'export default collections;', '')
  return lines.join('\n')
}

function generateCollectionTypes(): string {
  return `import type { IStructuredData, ITocItem } from '@amamo/mdx'

export interface IGeneratedDocument {
  readonly derived: Readonly<Record<string, unknown>>
  readonly frontmatter: Readonly<Record<string, unknown>>
  readonly key: string
  readonly locale?: string
  readonly slug?: string
  readonly load: () => Promise<{
    readonly default: unknown
    readonly frontmatter: Readonly<Record<string, unknown>>
    readonly structuredData: IStructuredData
    readonly toc: readonly ITocItem[]
  }>
}

export declare const collections: Readonly<Record<string, readonly IGeneratedDocument[]>>
export default collections
`
}

function importSpecifier(from: string, file: string): string {
  const relative = path.relative(from, file).split(path.sep).join('/')
  return relative.startsWith('.') ? relative : `./${relative}`
}

async function writeIfChanged(file: string, contents: string): Promise<boolean> {
  try {
    if ((await readFile(file, 'utf8')) === contents) return false
  } catch (error) {
    if (!isMissingFile(error)) throw error
  }
  await writeAtomicFile(file, contents)
  return true
}

async function writeAtomicFile(file: string, contents: string): Promise<void> {
  const directory = path.dirname(file)
  const temporary = path.join(
    directory,
    `.${path.basename(file)}.${process.pid}.${temporaryFileId++}.tmp`,
  )
  let handle: FileHandle | undefined
  try {
    try {
      handle = await open(temporary, 'wx')
    } catch (error) {
      if (!isMissingFile(error)) throw error
      await mkdir(directory, { recursive: true })
      handle = await open(temporary, 'wx')
    }
    await handle.writeFile(contents)
    await handle.close()
    handle = undefined
    await rename(temporary, file)
  } catch (error) {
    await handle?.close()
    await rm(temporary, { force: true })
    throw error
  }
}

function compareRecords(left: IDocumentMetadata, right: IDocumentMetadata): number {
  return left.collection.localeCompare(right.collection) || left.key.localeCompare(right.key)
}

function indexEntry({ cacheKey, collection, key, locale, modifiedAt, slug }: IDocumentMetadata) {
  return { cacheKey, collection, key, locale, modifiedAt, slug }
}

function documentMetadata(record: IDocumentRecord): IDocumentMetadata {
  return {
    cacheKey: record.cacheKey,
    cached: record.cached,
    collection: record.collection,
    dependencies: record.dependencies,
    missingDependencies: record.missingDependencies,
    derived: record.derived,
    diagnostics: record.diagnostics,
    file: record.file,
    frontmatter: record.frontmatter,
    hash: record.hash,
    key: record.key,
    locale: record.locale,
    modifiedAt: record.modifiedAt,
    projections: record.projections,
    slug: record.slug,
  }
}

function cleanFileId(file: string): string {
  const absolute = path.resolve(file.split('?')[0] ?? file)
  const missing: string[] = []
  let existing = absolute
  while (true) {
    try {
      return path.join(realpathSync.native(existing), ...missing)
    } catch (error) {
      if (!isMissingFile(error)) return absolute
      const parent = path.dirname(existing)
      if (parent === existing) return absolute
      missing.unshift(path.basename(existing))
      existing = parent
    }
  }
}

async function readGitHistory(root: string, pathspecs: string[]): Promise<string> {
  const relativePathspecs = pathspecs
    .map((value) => path.relative(root, value))
    .filter((value) => !value.startsWith('..') && !path.isAbsolute(value))
  if (relativePathspecs.length === 0) return ''
  try {
    const { stdout } = await execFileAsync(
      'git',
      [
        '-c',
        'core.quotepath=false',
        'log',
        '--format=AMAMO_COMMIT:%cI',
        '--name-only',
        '--relative',
        '--',
        ...relativePathspecs,
      ],
      { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 },
    )
    return stdout
  } catch {
    return ''
  }
}

function isMissingFile(error: unknown): boolean {
  return error instanceof Error && 'code' in error && error.code === 'ENOENT'
}

function asError(error: unknown): Error {
  return error instanceof Error ? error : new Error(String(error))
}
