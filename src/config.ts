import { Buffer } from 'node:buffer'
import { existsSync, realpathSync } from 'node:fs'
import path from 'node:path'

import * as z from 'zod'

export { z }

export type JsonValue =
  | null
  | boolean
  | number
  | string
  | JsonValue[]
  | { [key: string]: JsonValue }

export type ManifestField =
  | string
  | {
      default?: JsonValue
      from: string
      transform?: 'exists' | 'mediaUrl' | 'sha256'
    }

export interface ILocaleConfig {
  default: string
  names: string[]
}

export interface ISlugConfig {
  indexNames?: string[]
}

export interface IFrontmatterSchema {
  readonly shape: Readonly<Record<string, unknown>>
  toJSONSchema(): unknown
}

export interface ICollectionConfig {
  directory: string
  extensions?: string[]
  locales?: ILocaleConfig
  schema: IFrontmatterSchema
  slug?: ISlugConfig
}

export interface IMathConfig {
  macros?: Record<string, string>
  singleDollar?: boolean
}

export interface IAbbreviationsConfig {
  definitions?: Record<string, string>
}

export interface IAlertsConfig {
  foldable?: boolean
  types?: string[]
}

export interface IAutolinkHeadingsConfig {
  behavior?: 'append' | 'prepend' | 'wrap'
  label?: string
}

export interface IContainersConfig {
  names?: string[]
}

export interface IExternalLinksConfig {
  protocols?: string[]
  rel?: string[]
  target?: string
}

export interface IFiguresConfig {
  caption?: 'alt' | 'title' | 'title-or-alt'
}

export interface IRubyConfig {
  lang?: string
}

export interface ISmartypantsConfig {
  dashes?: boolean | 'inverted' | 'oldschool'
  ellipses?: boolean
  quotes?: boolean
}

export interface IWikiLinksConfig {
  basePath?: string
  slugify?: 'github' | 'preserve'
  suffix?: string
}

export interface IMdxExtensionsConfig {
  abbreviations?: boolean | IAbbreviationsConfig
  alerts?: boolean | IAlertsConfig
  autolinkHeadings?: boolean | IAutolinkHeadingsConfig
  autolinkLiterals?: boolean
  containers?: boolean | IContainersConfig
  definitionLists?: boolean
  emphasisDots?: boolean
  externalLinks?: boolean | IExternalLinksConfig
  figures?: boolean | IFiguresConfig
  footnotes?: boolean
  headingIds?: boolean
  inserted?: boolean
  mark?: boolean
  ruby?: boolean | IRubyConfig
  singleTildeStrikethrough?: boolean
  smartypants?: boolean | ISmartypantsConfig
  spoiler?: boolean
  strikethrough?: boolean
  subscripts?: boolean
  superscripts?: boolean
  tables?: boolean
  taskLists?: boolean
  wikiLinks?: boolean | IWikiLinksConfig
}

export interface INormalizedMdxExtensionsConfig {
  abbreviations: {
    definitions: Record<string, string>
    enabled: boolean
  }
  alerts: {
    enabled: boolean
    foldable: boolean
    types: string[]
  }
  autolinkHeadings: {
    behavior: 'append' | 'prepend' | 'wrap'
    enabled: boolean
    label: string
  }
  autolinkLiterals: boolean
  containers: {
    enabled: boolean
    names: string[] | null
  }
  definitionLists: boolean
  emphasisDots: boolean
  externalLinks: {
    enabled: boolean
    protocols: string[]
    rel: string[]
    target: string
  }
  figures: {
    caption: 'alt' | 'title' | 'title-or-alt'
    enabled: boolean
  }
  footnotes: boolean
  headingIds: boolean
  inserted: boolean
  mark: boolean
  ruby: {
    enabled: boolean
    lang: string | null
  }
  singleTildeStrikethrough: boolean
  smartypants: {
    dashes: 'inverted' | 'none' | 'oldschool'
    ellipses: boolean
    enabled: boolean
    quotes: boolean
  }
  spoiler: boolean
  strikethrough: boolean
  subscripts: boolean
  superscripts: boolean
  tables: boolean
  taskLists: boolean
  wikiLinks: {
    basePath: string
    enabled: boolean
    slugify: 'github' | 'preserve'
    suffix: string
  }
}

export interface IMdxConfig {
  extensions?: IMdxExtensionsConfig
  gfm?: boolean
  hardBreaks?: boolean
  jsxImportSource?: string
  math?: false | IMathConfig
  providerImportSource?: string
}

export interface IHighlightConfig {
  colorReplacements?: Record<string, string>
  engine?: 'javascript' | 'oniguruma'
  languages?: 'auto' | string[]
  provider: 'shiki'
  themes: {
    dark: string
    light: string
  }
  unknownLanguage?: 'error' | 'plain'
}

export interface IMediaConfig {
  attributes?: Record<string, string[]>
  missing?: 'error' | 'warn'
}

export interface IDerivedConfig {
  lastModified?: boolean
  readingTime?: boolean
}

export interface IManifestConfig {
  collections?: string[]
  fields: Record<string, ManifestField>
  key?: string
  output: string
  sort?: Array<{
    direction?: 'asc' | 'desc'
    field: string
  }>
}

export interface ICacheConfig {
  directory?: string
}

export interface IAmamoMdxConfig {
  cache?: false | ICacheConfig
  collections: Record<string, ICollectionConfig>
  derived?: IDerivedConfig
  generatedDirectory?: string
  highlight?: false | IHighlightConfig
  manifests?: Record<string, IManifestConfig>
  mdx?: IMdxConfig
  media?: false | IMediaConfig
  root?: string
}

export interface INormalizedCollectionConfig {
  directory: string
  extensions: string[]
  locales?: ILocaleConfig
  schema: { [key: string]: JsonValue }
  slug: {
    indexNames: string[]
  }
}

export interface INormalizedHighlightConfig {
  colorReplacements: Record<string, string>
  enabled: boolean
  engine: 'javascript' | 'oniguruma'
  languages: 'auto' | string[]
  provider: 'shiki'
  themes: {
    dark: string
    light: string
  }
  unknownLanguage: 'error' | 'plain'
}

export interface INormalizedMediaConfig {
  attributes: Record<string, string[]>
  enabled: boolean
  missing: 'error' | 'warn'
}

export interface INormalizedManifestConfig extends Omit<IManifestConfig, 'collections' | 'output'> {
  collections: string[]
  output: string
}

export interface IAmamoMDXConfig {
  cache: {
    directory: string
    enabled: boolean
  }
  collections: Record<string, INormalizedCollectionConfig>
  derived: Required<IDerivedConfig>
  generatedDirectory: string
  highlight: INormalizedHighlightConfig
  manifests: Record<string, INormalizedManifestConfig>
  mdx: {
    extensions: INormalizedMdxExtensionsConfig
    gfm: boolean
    hardBreaks: boolean
    jsxImportSource: string
    math: {
      enabled: boolean
      macros: Record<string, string>
      singleDollar: boolean
    }
    providerImportSource: string
  }
  media: INormalizedMediaConfig
  root: string
}

const DEFAULT_MEDIA_ATTRIBUTES: Record<string, string[]> = {
  audio: ['src'],
  embed: ['src'],
  img: ['src', 'srcset'],
  object: ['data'],
  source: ['src', 'srcset'],
  track: ['src'],
  video: ['src', 'poster'],
}
const MATH_MACRO_NAME = /^\\(?:[A-Za-z@]+|[^\s])$/u
const MAX_MATH_MACRO_BYTES = 1024
const MAX_MATH_MACROS_BYTES = 16 * 1024
const MAX_ABBR_TERM_BYTES = 128
const MAX_ABBR_TITLE_BYTES = 1024
const MAX_ABBR_TOTAL_BYTES = 64 * 1024
const MAX_ALERT_TYPES = 32
const MAX_CONTAINER_NAMES = 64
const ALERT_TYPE_NAME = /^[a-z][a-z0-9-]*$/iu
const CONTAINER_NAME = /^[a-z][a-z0-9_-]*$/iu
const PROTOCOL_NAME = /^[a-z][a-z0-9+.-]*$/iu
const DANGEROUS_SCHEME = /^\s*(?:javascript|data|vbscript):/iu
const DEFAULT_ALERT_TYPES = ['note', 'tip', 'important', 'warning', 'caution']
const DEFAULT_EXTERNAL_PROTOCOLS = ['http', 'https']
const DEFAULT_EXTERNAL_REL = ['noopener', 'noreferrer']

function normalizeIdentifierList(
  values: string[],
  pattern: RegExp,
  maxItems: number,
  location: string,
  allowEmpty: boolean,
): string[] {
  if (!allowEmpty && values.length === 0) {
    throw new TypeError(`AMAMO_CONFIG_INVALID: ${location} must not be empty`)
  }
  if (values.length > maxItems) {
    throw new TypeError(`AMAMO_CONFIG_INVALID: ${location} exceeds the ${maxItems}-item limit`)
  }
  const seen = new Set<string>()
  const normalized: string[] = []
  for (const raw of values) {
    if (!pattern.test(raw)) {
      throw new TypeError(`AMAMO_CONFIG_INVALID: ${location} contains invalid entry ${raw}`)
    }
    const lower = raw.toLowerCase()
    if (!seen.has(lower)) {
      seen.add(lower)
      normalized.push(lower)
    }
  }
  return normalized
}

function normalizeAbbreviations(
  input: boolean | IAbbreviationsConfig | undefined,
): INormalizedMdxExtensionsConfig['abbreviations'] {
  if (!input) {
    return { definitions: {}, enabled: false }
  }
  const definitionsInput = input === true ? undefined : input.definitions
  const definitions: Record<string, string> = {}
  let totalBytes = 0
  for (const [term, title] of Object.entries(definitionsInput ?? {})) {
    if (term.length === 0 || /[\r\n\]]/u.test(term)) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.extensions.abbreviations.definitions.${term} must be a non-empty single-line term without "]"`,
      )
    }
    const termBytes = Buffer.byteLength(term)
    if (termBytes > MAX_ABBR_TERM_BYTES) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.extensions.abbreviations.definitions.${term} exceeds the ${MAX_ABBR_TERM_BYTES}-byte term limit`,
      )
    }
    const trimmedTitle = title.trim()
    if (trimmedTitle.length === 0 || /[\r\n]/u.test(trimmedTitle)) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.extensions.abbreviations.definitions.${term} must have a non-empty single-line title`,
      )
    }
    const titleBytes = Buffer.byteLength(trimmedTitle)
    if (titleBytes > MAX_ABBR_TITLE_BYTES) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.extensions.abbreviations.definitions.${term} exceeds the ${MAX_ABBR_TITLE_BYTES}-byte limit`,
      )
    }
    totalBytes += termBytes + titleBytes
    if (totalBytes > MAX_ABBR_TOTAL_BYTES) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.extensions.abbreviations.definitions exceeds the ${MAX_ABBR_TOTAL_BYTES}-byte total limit`,
      )
    }
    definitions[term] = trimmedTitle
  }
  return { definitions, enabled: true }
}

function normalizeAlerts(
  input: boolean | IAlertsConfig | undefined,
): INormalizedMdxExtensionsConfig['alerts'] {
  if (!input) {
    return { enabled: false, foldable: true, types: [...DEFAULT_ALERT_TYPES] }
  }
  const options = input === true ? {} : input
  const types =
    options.types === undefined
      ? [...DEFAULT_ALERT_TYPES]
      : normalizeIdentifierList(
          options.types,
          ALERT_TYPE_NAME,
          MAX_ALERT_TYPES,
          'mdx.extensions.alerts.types',
          false,
        )
  return {
    enabled: true,
    foldable: options.foldable ?? true,
    types,
  }
}

function normalizeAutolinkHeadings(
  input: boolean | IAutolinkHeadingsConfig | undefined,
): INormalizedMdxExtensionsConfig['autolinkHeadings'] {
  if (!input) {
    return { behavior: 'append', enabled: false, label: '#' }
  }
  const options = input === true ? {} : input
  const behavior = options.behavior ?? 'append'
  if (behavior !== 'append' && behavior !== 'prepend' && behavior !== 'wrap') {
    throw new TypeError(
      `AMAMO_CONFIG_INVALID: mdx.extensions.autolinkHeadings.behavior must be "append", "prepend", or "wrap"`,
    )
  }
  const label = options.label ?? '#'
  if (behavior !== 'wrap' && label.length === 0) {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.autolinkHeadings.label must not be empty',
    )
  }
  return { behavior, enabled: true, label }
}

function normalizeContainers(
  input: boolean | IContainersConfig | undefined,
): INormalizedMdxExtensionsConfig['containers'] {
  if (!input) {
    return { enabled: false, names: null }
  }
  const options = input === true ? {} : input
  const names =
    options.names === undefined
      ? null
      : normalizeIdentifierList(
          options.names,
          CONTAINER_NAME,
          MAX_CONTAINER_NAMES,
          'mdx.extensions.containers.names',
          false,
        )
  return { enabled: true, names }
}

function normalizeExternalLinks(
  input: boolean | IExternalLinksConfig | undefined,
): INormalizedMdxExtensionsConfig['externalLinks'] {
  if (!input) {
    return {
      enabled: false,
      protocols: [...DEFAULT_EXTERNAL_PROTOCOLS],
      rel: [...DEFAULT_EXTERNAL_REL],
      target: '_blank',
    }
  }
  const options = input === true ? {} : input
  const protocols =
    options.protocols === undefined
      ? [...DEFAULT_EXTERNAL_PROTOCOLS]
      : normalizeIdentifierList(
          options.protocols,
          PROTOCOL_NAME,
          MAX_ALERT_TYPES,
          'mdx.extensions.externalLinks.protocols',
          false,
        )
  const relInput = options.rel ?? DEFAULT_EXTERNAL_REL
  const relSeen = new Set<string>()
  const rel: string[] = []
  for (const token of relInput) {
    if (token.length === 0 || /\s/u.test(token)) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.extensions.externalLinks.rel tokens must be non-empty without whitespace`,
      )
    }
    const lower = token.toLowerCase()
    if (!relSeen.has(lower)) {
      relSeen.add(lower)
      rel.push(token)
    }
  }
  const target = options.target ?? '_blank'
  if (/[\r\n]/u.test(target)) {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.externalLinks.target must not contain line breaks',
    )
  }
  return { enabled: true, protocols, rel, target }
}

function normalizeFigures(
  input: boolean | IFiguresConfig | undefined,
): INormalizedMdxExtensionsConfig['figures'] {
  if (!input) {
    return { caption: 'title-or-alt', enabled: false }
  }
  const options = input === true ? {} : input
  const caption = options.caption ?? 'title-or-alt'
  if (caption !== 'alt' && caption !== 'title' && caption !== 'title-or-alt') {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.figures.caption must be "alt", "title", or "title-or-alt"',
    )
  }
  return { caption, enabled: true }
}

function normalizeRuby(
  input: boolean | IRubyConfig | undefined,
): INormalizedMdxExtensionsConfig['ruby'] {
  if (!input) {
    return { enabled: false, lang: null }
  }
  const lang = input === true ? undefined : input.lang
  if (lang !== undefined && (lang.length === 0 || /\s/u.test(lang))) {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.ruby.lang must be a non-empty language tag without whitespace',
    )
  }
  return { enabled: true, lang: lang ?? null }
}

function normalizeSmartypants(
  input: boolean | ISmartypantsConfig | undefined,
): INormalizedMdxExtensionsConfig['smartypants'] {
  if (!input) {
    return { dashes: 'oldschool', ellipses: true, enabled: false, quotes: true }
  }
  const options = input === true ? {} : input
  let dashes: 'inverted' | 'none' | 'oldschool'
  if (options.dashes === undefined || options.dashes === true || options.dashes === 'oldschool') {
    dashes = 'oldschool'
  } else if (options.dashes === false) {
    dashes = 'none'
  } else if (options.dashes === 'inverted') {
    dashes = 'inverted'
  } else {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.smartypants.dashes must be a boolean, "oldschool", or "inverted"',
    )
  }
  return {
    dashes,
    ellipses: options.ellipses ?? true,
    enabled: true,
    quotes: options.quotes ?? true,
  }
}

function normalizeWikiLinks(
  input: boolean | IWikiLinksConfig | undefined,
): INormalizedMdxExtensionsConfig['wikiLinks'] {
  if (!input) {
    return { basePath: '/', enabled: false, slugify: 'github', suffix: '' }
  }
  const options = input === true ? {} : input
  const basePath = options.basePath ?? '/'
  if (/[\r\n]/u.test(basePath) || DANGEROUS_SCHEME.test(basePath)) {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.wikiLinks.basePath must not use a dangerous URL scheme or line breaks',
    )
  }
  const suffix = options.suffix ?? ''
  if (/[\r\n#?]/u.test(suffix)) {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.wikiLinks.suffix must not contain line breaks, "#", or "?"',
    )
  }
  const slugify = options.slugify ?? 'github'
  if (slugify !== 'github' && slugify !== 'preserve') {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.wikiLinks.slugify must be "github" or "preserve"',
    )
  }
  return { basePath, enabled: true, slugify, suffix }
}

function normalizeExtensions(
  extensions: IMdxExtensionsConfig | undefined,
  gfm: boolean,
): INormalizedMdxExtensionsConfig {
  const subscripts = extensions?.subscripts ?? false
  if (extensions?.singleTildeStrikethrough === true && subscripts) {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.singleTildeStrikethrough cannot be enabled together with mdx.extensions.subscripts',
    )
  }
  const autolinkHeadings = normalizeAutolinkHeadings(extensions?.autolinkHeadings)
  if (autolinkHeadings.enabled && extensions?.headingIds === false) {
    throw new TypeError(
      'AMAMO_CONFIG_INVALID: mdx.extensions.autolinkHeadings requires mdx.extensions.headingIds',
    )
  }

  return {
    abbreviations: normalizeAbbreviations(extensions?.abbreviations),
    alerts: normalizeAlerts(extensions?.alerts),
    autolinkHeadings,
    autolinkLiterals: extensions?.autolinkLiterals ?? gfm,
    containers: normalizeContainers(extensions?.containers),
    definitionLists: extensions?.definitionLists ?? false,
    emphasisDots: extensions?.emphasisDots ?? false,
    externalLinks: normalizeExternalLinks(extensions?.externalLinks),
    figures: normalizeFigures(extensions?.figures),
    footnotes: extensions?.footnotes ?? gfm,
    headingIds: extensions?.headingIds ?? autolinkHeadings.enabled,
    inserted: extensions?.inserted ?? false,
    mark: extensions?.mark ?? false,
    ruby: normalizeRuby(extensions?.ruby),
    singleTildeStrikethrough: extensions?.singleTildeStrikethrough ?? !subscripts,
    smartypants: normalizeSmartypants(extensions?.smartypants),
    spoiler: extensions?.spoiler ?? false,
    strikethrough: extensions?.strikethrough ?? gfm,
    subscripts,
    superscripts: extensions?.superscripts ?? false,
    tables: extensions?.tables ?? gfm,
    taskLists: extensions?.taskLists ?? gfm,
    wikiLinks: normalizeWikiLinks(extensions?.wikiLinks),
  }
}

function notSerializable(location: string, reason: string): never {
  throw new TypeError(`AMAMO_CONFIG_NOT_SERIALIZABLE: ${location} ${reason}`)
}

function assertPlainData(
  value: unknown,
  location: string,
  active: WeakSet<object>,
  segments: string[] = [],
): void {
  if (segments.length === 3 && segments[0] === 'collections' && segments[2] === 'schema') return
  if (value === null || typeof value === 'string' || typeof value === 'boolean') return
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) notSerializable(location, 'must be a finite number')
    return
  }
  if (typeof value !== 'object') notSerializable(location, `contains ${typeof value}`)
  if (active.has(value)) notSerializable(location, 'contains a cycle')

  const prototype = Object.getPrototypeOf(value)
  if (!Array.isArray(value) && prototype !== Object.prototype && prototype !== null) {
    notSerializable(location, 'must be a plain object')
  }

  active.add(value)
  for (const key of Reflect.ownKeys(value)) {
    if (typeof key === 'symbol') notSerializable(location, 'contains a symbol key')
    const descriptor = Object.getOwnPropertyDescriptor(value, key)
    if (!descriptor || !('value' in descriptor))
      notSerializable(`${location}.${key}`, 'contains an accessor')
    assertPlainData(descriptor.value, `${location}.${key}`, active, [...segments, key])
  }
  active.delete(value)
}

function requireNonEmpty(value: string, location: string): string {
  if (value.length === 0) throw new TypeError(`AMAMO_CONFIG_INVALID: ${location} must not be empty`)
  return value
}

function normalizeCollection(
  root: string,
  name: string,
  config: ICollectionConfig,
): INormalizedCollectionConfig {
  const extensions = config.extensions ?? ['.mdx']
  if (extensions.length === 0 || extensions.some((extension) => !extension.startsWith('.'))) {
    throw new TypeError(
      `AMAMO_CONFIG_INVALID: collections.${name}.extensions must contain dotted extensions`,
    )
  }
  if (config.locales && !config.locales.names.includes(config.locales.default)) {
    throw new TypeError(
      `AMAMO_CONFIG_INVALID: collections.${name}.locales.default must be listed in names`,
    )
  }

  const directory = path.resolve(
    root,
    requireNonEmpty(config.directory, `collections.${name}.directory`),
  )
  if (
    typeof config.schema?.shape !== 'object' ||
    config.schema.shape === null ||
    typeof config.schema.toJSONSchema !== 'function'
  ) {
    throw new TypeError(
      `AMAMO_CONFIG_INVALID: collections.${name}.schema must be a compatible object schema`,
    )
  }
  let schema: { [key: string]: JsonValue }
  try {
    schema = JSON.parse(JSON.stringify(config.schema.toJSONSchema())) as {
      [key: string]: JsonValue
    }
  } catch (error) {
    const reason = error instanceof Error ? error.message : 'could not be converted to JSON Schema'
    throw new TypeError(`AMAMO_CONFIG_INVALID: collections.${name}.schema ${reason}`, {
      cause: error,
    })
  }
  if (schema.type !== 'object') {
    throw new TypeError(
      `AMAMO_CONFIG_INVALID: collections.${name}.schema must convert to an object schema`,
    )
  }
  assertPlainData(schema, `collections.${name}.schema`, new WeakSet())

  return {
    directory: existsSync(directory) ? realpathSync.native(directory) : directory,
    extensions: [...extensions],
    locales: config.locales
      ? { default: config.locales.default, names: [...config.locales.names] }
      : undefined,
    schema,
    slug: { indexNames: [...(config.slug?.indexNames ?? ['index', 'page'])] },
  }
}

export function defineConfig<T extends IAmamoMdxConfig>(config: T): T {
  return config
}

export function normalizeConfig(config: IAmamoMdxConfig): IAmamoMDXConfig {
  assertPlainData(config, 'config', new WeakSet())
  if (Object.hasOwn(config, 'math')) {
    throw new TypeError('AMAMO_CONFIG_INVALID: math moved to mdx.math')
  }
  if (config.mdx && Object.hasOwn(config.mdx, 'ruby')) {
    throw new TypeError('AMAMO_CONFIG_INVALID: mdx.ruby moved to mdx.extensions.ruby')
  }
  if (!config.collections || Object.keys(config.collections).length === 0) {
    throw new TypeError('AMAMO_CONFIG_INVALID: collections must not be empty')
  }

  const resolvedRoot = path.resolve(config.root ?? process.cwd())
  const root = existsSync(resolvedRoot) ? realpathSync.native(resolvedRoot) : resolvedRoot
  const generatedDirectory = path.resolve(root, config.generatedDirectory ?? '.amamo-mdx')
  const collectionNames = Object.keys(config.collections)
  const collections = Object.fromEntries(
    Object.entries(config.collections).map(([name, collection]) => [
      requireNonEmpty(name, 'collection name'),
      normalizeCollection(root, name, collection),
    ]),
  )
  const manifests = Object.fromEntries(
    Object.entries(config.manifests ?? {}).map(([name, manifest]) => [
      requireNonEmpty(name, 'manifest name'),
      {
        ...manifest,
        collections: [...(manifest.collections ?? collectionNames)],
        output: path.resolve(root, manifest.output),
      },
    ]),
  )

  const highlight = config.highlight === false ? undefined : config.highlight
  const math = config.mdx?.math === false ? undefined : config.mdx?.math
  const media = config.media === false ? undefined : config.media
  const gfm = config.mdx?.gfm ?? true

  let macroBytes = 0
  for (const [name, expansion] of Object.entries(math?.macros ?? {})) {
    if (!name.startsWith('\\')) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.math.macros.${name} must start with a backslash`,
      )
    }
    if (!MATH_MACRO_NAME.test(name)) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.math.macros.${name} must be one TeX control sequence`,
      )
    }
    const expansionBytes = Buffer.byteLength(expansion)
    if (expansionBytes > MAX_MATH_MACRO_BYTES) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.math.macros.${name} exceeds the ${MAX_MATH_MACRO_BYTES}-byte limit`,
      )
    }
    macroBytes += Buffer.byteLength(name) + expansionBytes
    if (macroBytes > MAX_MATH_MACROS_BYTES) {
      throw new TypeError(
        `AMAMO_CONFIG_INVALID: mdx.math.macros exceeds the ${MAX_MATH_MACROS_BYTES}-byte total limit`,
      )
    }
  }

  return {
    cache: {
      directory: path.resolve(
        root,
        config.cache === false
          ? '.amamo-mdx/cache'
          : (config.cache?.directory ?? '.amamo-mdx/cache'),
      ),
      enabled: config.cache !== false,
    },
    collections,
    derived: {
      lastModified: config.derived?.lastModified ?? false,
      readingTime: config.derived?.readingTime ?? false,
    },
    generatedDirectory,
    highlight: {
      colorReplacements: { ...highlight?.colorReplacements },
      enabled: config.highlight !== false,
      engine: highlight?.engine ?? 'oniguruma',
      languages:
        highlight?.languages === 'auto' || highlight?.languages === undefined
          ? 'auto'
          : [...highlight.languages],
      provider: 'shiki',
      themes: highlight?.themes ?? { light: 'vitesse-light', dark: 'vitesse-dark' },
      unknownLanguage: highlight?.unknownLanguage ?? 'error',
    },
    manifests,
    mdx: {
      extensions: normalizeExtensions(config.mdx?.extensions, gfm),
      gfm,
      hardBreaks: config.mdx?.hardBreaks ?? false,
      jsxImportSource: config.mdx?.jsxImportSource ?? 'react',
      math: {
        enabled: config.mdx?.math !== undefined && config.mdx.math !== false,
        macros: { ...math?.macros },
        singleDollar: math?.singleDollar ?? true,
      },
      providerImportSource: config.mdx?.providerImportSource ?? '',
    },
    media: {
      attributes: Object.fromEntries(
        Object.entries(media?.attributes ?? DEFAULT_MEDIA_ATTRIBUTES).map(([tag, attributes]) => [
          tag,
          [...attributes],
        ]),
      ),
      enabled: config.media !== false,
      missing: media?.missing ?? 'error',
    },
    root,
  }
}
