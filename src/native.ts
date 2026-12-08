import { createHash } from 'node:crypto'
import { createRequire } from 'node:module'
import type { IAmamoMDXConfig, JsonValue } from './config.js'

export interface ISourcePoint {
  column: number
  line: number
  offset: number
}

export interface ISourceRange {
  end: ISourcePoint
  start: ISourcePoint
}

export interface IDiagnostic {
  code: string
  file?: string
  hint?: string
  message: string
  range?: ISourceRange
  severity: 'error' | 'warning'
}

export interface INativeDocumentInput {
  collection: string
  file: string
  key: string
  locale?: string
  modifiedAt?: string
  slug?: string
  source: string
}

export interface ICodeBlock {
  blockId: number
  code: string
  documentId: string
  lang: string | null
  meta: string | null
}

export interface IHighlightedCodeBlock {
  blockId: number
  documentId: string
  hast: JsonValue
}

export interface IHighlightMapping {
  blockId: number
  documentId: string
  hastIndex: number
}

export interface IPackedHighlights {
  mappings: IHighlightMapping[]
  uniqueHasts: JsonValue[]
}

export interface IDocumentMetadata {
  cacheKey: string
  cached: boolean
  collection: string
  dependencies: string[]
  missingDependencies: string[]
  derived: Record<string, JsonValue>
  diagnostics: IDiagnostic[]
  file: string
  frontmatter: Record<string, JsonValue>
  hash: string
  key: string
  locale?: string
  modifiedAt?: string
  projections: Record<string, JsonValue>
  slug?: string
}

export interface IDocumentRecord extends IDocumentMetadata {
  module: string
}

export interface IRenderedManifest {
  contents: string
  path: string
}

interface INativeFinishBatchResult {
  metadataJson: string
  modules: string[]
}

interface INativePreparedBatch {
  readonly codeBlocksJson: string
  finish(highlightsJson: string): string
  finishPacked(
    uniqueHastsJson: string,
    mappingsJson: string,
    includeModules: boolean,
  ): INativeFinishBatchResult
  takeMetadataJson(): string
}

interface INativeBinding {
  prepareBatch(configJson: string, inputsJson: string): INativePreparedBatch
  prepareMetadataBatch(configJson: string, inputsJson: string): INativePreparedBatch
  pruneCache(cacheDirectory: string, keepKeysJson: string): number
  removeCacheEntry(cacheDirectory: string, key: string): void
  renderManifests(configJson: string, recordsJson: string): string
}

export interface IPreparedNativeBatch {
  codeBlocks: ICodeBlock[]
  finish(highlights: IHighlightedCodeBlock[]): IDocumentRecord[]
  finishPacked(
    highlights: IPackedHighlights,
    options?: { includeModules?: boolean },
  ): IDocumentRecord[]
  takeMetadata(): IDocumentMetadata[]
}

export class AmamoMdxError extends Error {
  public readonly diagnostics: IDiagnostic[]

  public constructor(diagnostics: IDiagnostic[]) {
    super(diagnostics.map((diagnostic) => diagnostic.message).join('\n'))
    this.name = 'AmamoMdxError'
    this.diagnostics = diagnostics
  }
}

interface IProcessReport {
  header?: {
    glibcVersionRuntime?: string
  }
}

const require = createRequire(import.meta.url)
const packageVersion = (require('../package.json') as { version: string }).version
const shikiVersion = (require('shiki/package.json') as { version: string }).version

let nativeBinding: INativeBinding | undefined
const configSerializationCache = new WeakMap<
  IAmamoMDXConfig,
  { fingerprint?: string; json: string }
>()

function nativeConfigEntry(config: IAmamoMDXConfig): { fingerprint?: string; json: string } {
  let entry = configSerializationCache.get(config)
  if (!entry) {
    entry = {
      json: JSON.stringify({
        ...config,
        _runtime: { packageVersion, shikiTransformers: true, shikiVersion },
      }),
    }
    configSerializationCache.set(config, entry)
  }
  return entry
}

function nativeConfigJson(config: IAmamoMDXConfig): string {
  return nativeConfigEntry(config).json
}

export function configurationFingerprint(config: IAmamoMDXConfig): string {
  const entry = nativeConfigEntry(config)
  entry.fingerprint ??= createHash('sha256').update(entry.json).digest('hex')
  return entry.fingerprint
}

function loadBinding(): INativeBinding {
  nativeBinding ??= requireNativeBinding()
  return nativeBinding
}

function requireNativeBinding(): INativeBinding {
  const target = nativeTarget()
  const localBinding = `../index.${target}.node`
  const packageName = `@amamo/mdx-${target}`
  let localError: unknown
  try {
    return require(localBinding) as INativeBinding
  } catch (error) {
    localError = error
  }
  try {
    const binding = require(packageName) as INativeBinding
    const bindingVersion = (require(`${packageName}/package.json`) as { version: string }).version
    if (bindingVersion !== packageVersion) {
      throw new Error(
        `AMAMO_NATIVE_VERSION_MISMATCH: expected ${packageVersion}, received ${bindingVersion}`,
      )
    }
    return binding
  } catch (packageError) {
    localError = new AggregateError([localError, packageError])
  }
  throw new Error(
    `AMAMO_NATIVE_UNAVAILABLE: No native binding for ${target}; reinstall @amamo/mdx on a supported platform`,
    { cause: localError },
  )
}

function nativeTarget(): string {
  if (process.platform === 'darwin' && ['arm64', 'x64'].includes(process.arch)) {
    return `darwin-${process.arch}`
  }
  if (process.platform === 'win32' && process.arch === 'x64') return 'win32-x64-msvc'
  if (process.platform === 'linux' && ['arm64', 'x64'].includes(process.arch)) {
    const report = process.report?.getReport() as IProcessReport | undefined
    const libc = report?.header?.glibcVersionRuntime ? 'gnu' : 'musl'
    return `linux-${process.arch}-${libc}`
  }
  throw new Error(`AMAMO_NATIVE_UNSUPPORTED: ${process.platform}-${process.arch}`)
}

function mapNativeError(error: unknown): never {
  const message = error instanceof Error ? error.message : String(error)
  const marker = 'AMAMO_MDX_DIAGNOSTICS:'
  const index = message.indexOf(marker)
  if (index === -1) throw error

  throw new AmamoMdxError(JSON.parse(message.slice(index + marker.length)) as IDiagnostic[])
}

function combineFinishResult(result: INativeFinishBatchResult): IDocumentRecord[] {
  const records = JSON.parse(result.metadataJson) as IDocumentRecord[]
  const modules = result.modules
  for (let index = 0; index < records.length; index++) {
    const record = records[index]
    if (record) record.module = modules[index] ?? ''
  }
  return records
}

export function prepareNativeBatch(
  config: IAmamoMDXConfig,
  inputs: INativeDocumentInput[],
  options: { metadataOnly?: boolean } = {},
): IPreparedNativeBatch {
  try {
    const binding = loadBinding()
    const configJson = nativeConfigJson(config)
    const inputsJson = JSON.stringify(inputs)
    const batch = options.metadataOnly
      ? binding.prepareMetadataBatch(configJson, inputsJson)
      : binding.prepareBatch(configJson, inputsJson)
    let parsedCodeBlocks: ICodeBlock[] | undefined
    return {
      get codeBlocks(): ICodeBlock[] {
        parsedCodeBlocks ??= JSON.parse(batch.codeBlocksJson) as ICodeBlock[]
        return parsedCodeBlocks
      },
      finish(highlights) {
        try {
          if (highlights.length === 0) {
            return combineFinishResult(batch.finishPacked('[]', '[]', true))
          }
          const uniqueHasts: JsonValue[] = []
          const seen = new Map<JsonValue, number>()
          const mappings: IHighlightMapping[] = Array.from({ length: highlights.length })
          for (let index = 0; index < highlights.length; index++) {
            const item = highlights[index]
            if (!item) continue
            let hastIndex = seen.get(item.hast)
            if (hastIndex === undefined) {
              hastIndex = uniqueHasts.length
              seen.set(item.hast, hastIndex)
              uniqueHasts.push(item.hast)
            }
            mappings[index] = {
              blockId: item.blockId,
              documentId: item.documentId,
              hastIndex,
            }
          }
          return combineFinishResult(
            batch.finishPacked(JSON.stringify(uniqueHasts), JSON.stringify(mappings), true),
          )
        } catch (error) {
          return mapNativeError(error)
        }
      },
      finishPacked(highlights, finishOptions = {}) {
        try {
          const includeModules = finishOptions.includeModules ?? true
          const uniqueJson =
            highlights.uniqueHasts.length === 0 ? '[]' : JSON.stringify(highlights.uniqueHasts)
          const mappingsJson =
            highlights.mappings.length === 0 ? '[]' : JSON.stringify(highlights.mappings)
          return combineFinishResult(batch.finishPacked(uniqueJson, mappingsJson, includeModules))
        } catch (error) {
          return mapNativeError(error)
        }
      },
      takeMetadata() {
        try {
          return JSON.parse(batch.takeMetadataJson()) as IDocumentMetadata[]
        } catch (error) {
          return mapNativeError(error)
        }
      },
    }
  } catch (error) {
    return mapNativeError(error)
  }
}

export function removeNativeCacheEntry(cacheDirectory: string, key: string): void {
  try {
    loadBinding().removeCacheEntry(cacheDirectory, key)
  } catch (error) {
    mapNativeError(error)
  }
}

export function pruneNativeCache(cacheDirectory: string, keepKeys: string[]): number {
  try {
    return loadBinding().pruneCache(cacheDirectory, JSON.stringify(keepKeys))
  } catch (error) {
    return mapNativeError(error)
  }
}

export function renderNativeManifests(
  config: IAmamoMDXConfig,
  records: IDocumentMetadata[],
): IRenderedManifest[] {
  try {
    const manifestRecords = records.map(({ key, projections }) => ({
      key,
      projections,
    }))
    return JSON.parse(
      loadBinding().renderManifests(nativeConfigJson(config), JSON.stringify(manifestRecords)),
    ) as IRenderedManifest[]
  } catch (error) {
    return mapNativeError(error)
  }
}
