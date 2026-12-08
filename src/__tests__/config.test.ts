import assert from 'node:assert/strict'

import { test } from 'vitest'

import type { IFrontmatterSchema } from '../config.js'
import { defineConfig, normalizeConfig, z } from '../config.js'

const emptySchema = z.object({})

test('normalizes Zod configuration and rejects executable values', () => {
  const config = defineConfig({
    root: '/project',
    collections: {
      posts: {
        directory: 'content/posts',
        schema: z.object({ title: z.string() }),
      },
    },
  })

  const normalized = normalizeConfig(config)
  const posts = normalized.collections.posts
  assert.ok(posts)
  assert.deepEqual(posts.schema, {
    $schema: 'https://json-schema.org/draft/2020-12/schema',
    type: 'object',
    properties: { title: { type: 'string' } },
    required: ['title'],
    additionalProperties: false,
  })
  assert.equal(posts.directory, '/project/content/posts')
  assert.equal(normalized.generatedDirectory, '/project/.amamo-mdx')
  assert.equal(normalized.cache.directory, '/project/.amamo-mdx/cache')
  assert.equal(normalized.mdx.gfm, true)
  assert.deepEqual(normalized.mdx.extensions, {
    abbreviations: { definitions: {}, enabled: false },
    alerts: {
      enabled: false,
      foldable: true,
      types: ['note', 'tip', 'important', 'warning', 'caution'],
    },
    autolinkHeadings: { behavior: 'append', enabled: false, label: '#' },
    autolinkLiterals: true,
    containers: { enabled: false, names: null },
    definitionLists: false,
    emphasisDots: false,
    externalLinks: {
      enabled: false,
      protocols: ['http', 'https'],
      rel: ['noopener', 'noreferrer'],
      target: '_blank',
    },
    figures: { caption: 'title-or-alt', enabled: false },
    footnotes: true,
    headingIds: false,
    inserted: false,
    mark: false,
    ruby: { enabled: false, lang: null },
    singleTildeStrikethrough: true,
    smartypants: { dashes: 'oldschool', ellipses: true, enabled: false, quotes: true },
    spoiler: false,
    strikethrough: true,
    subscripts: false,
    superscripts: false,
    tables: true,
    taskLists: true,
    wikiLinks: { basePath: '/', enabled: false, slugify: 'github', suffix: '' },
  })
  assert.equal(normalized.highlight.unknownLanguage, 'error')
  assert.throws(
    () => normalizeConfig({ ...config, derived: { readingTime: (() => true) as never } }),
    /AMAMO_CONFIG_NOT_SERIALIZABLE/,
  )
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        collections: {
          posts: { ...config.collections.posts, schema: { type: 'object' } },
        },
      } as never),
    /AMAMO_CONFIG_INVALID: collections\.posts\.schema must be a compatible object schema/,
  )
})

test('rejects cyclic and non-plain configuration', () => {
  const cyclic: Record<string, unknown> = {}
  cyclic.self = cyclic

  assert.throws(() => normalizeConfig(cyclic as never), /AMAMO_CONFIG_NOT_SERIALIZABLE/)
  assert.throws(
    () =>
      normalizeConfig(
        new (class Config {
          value = true
        })() as never,
      ),
    /AMAMO_CONFIG_NOT_SERIALIZABLE/,
  )
})

test('accepts a structurally compatible object schema', () => {
  const schema: IFrontmatterSchema = {
    shape: { title: {} },
    toJSONSchema: () => ({
      type: 'object',
      properties: { title: { type: 'string' } },
      required: ['title'],
    }),
  }

  const normalized = normalizeConfig({
    root: '/project',
    collections: { posts: { directory: 'content/posts', schema } },
  })

  assert.deepEqual(normalized.collections.posts?.schema, schema.toJSONSchema())
})

test('rejects Zod transforms that JSON Schema cannot represent', () => {
  assert.throws(
    () =>
      normalizeConfig({
        root: '/project',
        collections: {
          posts: {
            directory: 'content/posts',
            schema: z.object({ title: z.string().transform((value) => value.length) }),
          },
        },
      }),
    /AMAMO_CONFIG_INVALID: collections\.posts\.schema Transforms cannot be represented/,
  )
})

test('normalizes math configuration', () => {
  const config = defineConfig({
    root: '/project',
    collections: {
      posts: {
        directory: 'content/posts',
        schema: emptySchema,
      },
    },
  })

  assert.deepEqual(normalizeConfig(config).mdx.math, {
    enabled: false,
    macros: {},
    singleDollar: true,
  })
  assert.deepEqual(normalizeConfig({ ...config, mdx: { math: false } }).mdx.math, {
    enabled: false,
    macros: {},
    singleDollar: true,
  })
  assert.deepEqual(normalizeConfig({ ...config, mdx: { math: {} } }).mdx.math, {
    enabled: true,
    macros: {},
    singleDollar: true,
  })

  const macros = { '\\RR': '\\mathbb{R}' }
  const normalized = normalizeConfig({
    ...config,
    mdx: { math: { macros, singleDollar: false } },
  })
  assert.deepEqual(normalized.mdx.math, {
    enabled: true,
    macros,
    singleDollar: false,
  })
  assert.notEqual(normalized.mdx.math.macros, macros)
})

test('rejects the removed top-level math and mdx.ruby locations', () => {
  const base = {
    root: '/project',
    collections: {
      posts: {
        directory: 'content/posts',
        schema: emptySchema,
      },
    },
  }

  assert.throws(
    () => normalizeConfig({ ...base, math: {} } as never),
    /AMAMO_CONFIG_INVALID: math moved to mdx\.math/,
  )
  assert.throws(
    () => normalizeConfig({ ...base, mdx: { ruby: { lang: 'ja' } } } as never),
    /AMAMO_CONFIG_INVALID: mdx\.ruby moved to mdx\.extensions\.ruby/,
  )
})

test('normalizes optional MDX extensions with GFM inheritance', () => {
  const config = defineConfig({
    root: '/project',
    collections: {
      posts: {
        directory: 'content/posts',
        schema: emptySchema,
      },
    },
  })

  const gfmOff = normalizeConfig({ ...config, mdx: { gfm: false } }).mdx.extensions
  assert.equal(gfmOff.autolinkLiterals, false)
  assert.equal(gfmOff.definitionLists, false)
  assert.equal(gfmOff.footnotes, false)
  assert.equal(gfmOff.headingIds, false)
  assert.equal(gfmOff.strikethrough, false)
  assert.equal(gfmOff.tables, false)
  assert.equal(gfmOff.taskLists, false)
  assert.equal(gfmOff.singleTildeStrikethrough, true)

  const overriddenOn = normalizeConfig({
    ...config,
    mdx: {
      gfm: false,
      extensions: {
        autolinkLiterals: true,
        definitionLists: true,
        footnotes: true,
        headingIds: true,
        strikethrough: true,
        tables: true,
        taskLists: true,
      },
    },
  }).mdx.extensions
  assert.equal(overriddenOn.autolinkLiterals, true)
  assert.equal(overriddenOn.definitionLists, true)
  assert.equal(overriddenOn.footnotes, true)
  assert.equal(overriddenOn.headingIds, true)
  assert.equal(overriddenOn.strikethrough, true)
  assert.equal(overriddenOn.tables, true)
  assert.equal(overriddenOn.taskLists, true)

  const overriddenOff = normalizeConfig({
    ...config,
    mdx: {
      extensions: {
        autolinkLiterals: false,
        footnotes: false,
        singleTildeStrikethrough: false,
        strikethrough: false,
        tables: false,
        taskLists: false,
      },
    },
  }).mdx.extensions
  assert.equal(overriddenOff.autolinkLiterals, false)
  assert.equal(overriddenOff.footnotes, false)
  assert.equal(overriddenOff.singleTildeStrikethrough, false)
  assert.equal(overriddenOff.strikethrough, false)
  assert.equal(overriddenOff.tables, false)
  assert.equal(overriddenOff.taskLists, false)
})

test('normalizes and validates all extended Markdown syntax options', () => {
  const config = defineConfig({
    root: '/project',
    collections: {
      posts: {
        directory: 'content/posts',
        schema: emptySchema,
      },
    },
  })

  // Subscripts automatically disable single-tilde strikethrough by default.
  const withSubscripts = normalizeConfig({
    ...config,
    mdx: { extensions: { subscripts: true } },
  }).mdx.extensions
  assert.equal(withSubscripts.subscripts, true)
  assert.equal(withSubscripts.singleTildeStrikethrough, false)

  // Explicit singleTildeStrikethrough + subscripts is rejected.
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { extensions: { singleTildeStrikethrough: true, subscripts: true } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.extensions\.singleTildeStrikethrough cannot be enabled together with mdx\.extensions\.subscripts/,
  )

  // autolinkHeadings auto-enables headingIds when omitted, but rejects explicit headingIds: false.
  const autoHeadings = normalizeConfig({
    ...config,
    mdx: { extensions: { autolinkHeadings: true } },
  }).mdx.extensions
  assert.equal(autoHeadings.headingIds, true)
  assert.deepEqual(autoHeadings.autolinkHeadings, {
    behavior: 'append',
    enabled: true,
    label: '#',
  })
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { extensions: { autolinkHeadings: true, headingIds: false } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.extensions\.autolinkHeadings requires mdx\.extensions\.headingIds/,
  )

  // Object options normalize cleanly.
  const rich = normalizeConfig({
    ...config,
    mdx: {
      extensions: {
        abbreviations: { definitions: { HTML: '  HyperText Markup Language  ' } },
        alerts: { foldable: false, types: ['NOTE', 'Info', 'note'] },
        autolinkHeadings: { behavior: 'wrap' },
        containers: { names: ['Note', 'details'] },
        emphasisDots: true,
        externalLinks: { protocols: ['HTTPS', 'http'], rel: ['noopener'], target: '' },
        figures: { caption: 'alt' },
        inserted: true,
        mark: true,
        ruby: { lang: 'ja' },
        smartypants: { dashes: 'inverted', ellipses: false, quotes: true },
        spoiler: true,
        superscripts: true,
        wikiLinks: { basePath: '/notes/', slugify: 'preserve', suffix: '.html' },
      },
    },
  }).mdx.extensions
  assert.deepEqual(rich.abbreviations, {
    definitions: { HTML: 'HyperText Markup Language' },
    enabled: true,
  })
  assert.deepEqual(rich.alerts, {
    enabled: true,
    foldable: false,
    types: ['note', 'info'],
  })
  assert.deepEqual(rich.autolinkHeadings, {
    behavior: 'wrap',
    enabled: true,
    label: '#',
  })
  assert.deepEqual(rich.containers, { enabled: true, names: ['note', 'details'] })
  assert.deepEqual(rich.externalLinks, {
    enabled: true,
    protocols: ['https', 'http'],
    rel: ['noopener'],
    target: '',
  })
  assert.deepEqual(rich.figures, { caption: 'alt', enabled: true })
  assert.deepEqual(rich.ruby, { enabled: true, lang: 'ja' })
  assert.deepEqual(
    normalizeConfig({ ...config, mdx: { extensions: { ruby: true } } }).mdx.extensions.ruby,
    { enabled: true, lang: null },
  )
  assert.deepEqual(
    normalizeConfig({ ...config, mdx: { extensions: { ruby: {} } } }).mdx.extensions.ruby,
    { enabled: true, lang: null },
  )
  assert.deepEqual(rich.smartypants, {
    dashes: 'inverted',
    ellipses: false,
    enabled: true,
    quotes: true,
  })
  assert.deepEqual(rich.wikiLinks, {
    basePath: '/notes/',
    enabled: true,
    slugify: 'preserve',
    suffix: '.html',
  })

  // Invalid values fail fast with AMAMO_CONFIG_INVALID.
  assert.throws(
    () => normalizeConfig({ ...config, mdx: { extensions: { alerts: { types: [] } } } }),
    /AMAMO_CONFIG_INVALID: mdx\.extensions\.alerts\.types must not be empty/,
  )
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { extensions: { alerts: { types: ['bad type'] } } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.extensions\.alerts\.types contains invalid entry/,
  )
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { extensions: { wikiLinks: { basePath: 'javascript:alert(1)' } } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.extensions\.wikiLinks\.basePath/,
  )
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { extensions: { abbreviations: { definitions: { 'bad]term': 'Title' } } } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.extensions\.abbreviations\.definitions/,
  )
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { extensions: { ruby: { lang: '' } } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.extensions\.ruby\.lang/,
  )
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { extensions: { ruby: { lang: 'ja jp' } } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.extensions\.ruby\.lang/,
  )
})

test('rejects math macro names without a leading backslash', () => {
  const config = defineConfig({
    root: '/project',
    collections: {
      posts: {
        directory: 'content/posts',
        schema: emptySchema,
      },
    },
    mdx: { math: { macros: { RR: '\\mathbb{R}' } } },
  })

  assert.throws(
    () => normalizeConfig(config),
    /AMAMO_CONFIG_INVALID: mdx\.math\.macros\.RR must start with a backslash/,
  )
})

test('bounds configured math macro bytes', () => {
  const config = defineConfig({
    root: '/project',
    collections: {
      posts: {
        directory: 'content/posts',
        schema: emptySchema,
      },
    },
  })
  const exactLimit = Object.fromEntries(
    Array.from({ length: 15 }, (_, index) => [
      `\\M${String.fromCharCode('A'.charCodeAt(0) + index)}`,
      'x'.repeat(1024),
    ]),
  )
  const usedBytes = Object.entries(exactLimit).reduce(
    (total, [name, expansion]) => total + name.length + expansion.length,
    0,
  )
  const finalName = '\\final'
  exactLimit[finalName] = 'x'.repeat(16384 - usedBytes - finalName.length)

  assert.deepEqual(
    normalizeConfig({ ...config, mdx: { math: { macros: exactLimit } } }).mdx.math.macros,
    exactLimit,
  )
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { math: { macros: { '\\oversized': 'é'.repeat(513) } } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.math\.macros\.\\oversized exceeds the 1024-byte limit/,
  )
  assert.throws(
    () =>
      normalizeConfig({
        ...config,
        mdx: { math: { macros: { ...exactLimit, '\\extra': '' } } },
      }),
    /AMAMO_CONFIG_INVALID: mdx\.math\.macros exceeds the 16384-byte total limit/,
  )
})
