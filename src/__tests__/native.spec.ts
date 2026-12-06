import assert from 'node:assert/strict'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import type { ComponentType } from 'react'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { test } from 'vitest'
import type { IAmamoMdxConfig } from '../config.js'
import { normalizeConfig, z } from '../config.js'
import {
  AmamoMdxError,
  prepareNativeBatch,
  pruneNativeCache,
  renderNativeManifests,
} from '../native.js'
import { createShikiRenderer } from '../shiki.js'

const sourceConfig: IAmamoMdxConfig = {
  cache: false,
  root: '/project',
  collections: {
    posts: {
      directory: 'content/posts',
      schema: z.object({
        title: z.string(),
        draft: z.boolean().default(false),
        category: z.string().optional(),
      }),
    },
  },
}
const config = normalizeConfig(sourceConfig)

test('loads the real addon and returns validated frontmatter', () => {
  const batch = prepareNativeBatch(config, [
    {
      collection: 'posts',
      file: '/project/content/posts/hello.mdx',
      key: 'hello',
      source: '---\ntitle: Hello\ncategory: article\n---\n# Hello\n',
    },
  ])

  assert.deepEqual(batch.codeBlocks, [])
  const records = batch.finish([])
  assert.equal(records[0]?.frontmatter.title, 'Hello')
  assert.equal(records[0]?.frontmatter.draft, false)
  assert.equal(records[0]?.frontmatter.category, 'article')
})

test('maps schema failures to structured diagnostics', () => {
  assert.throws(
    () =>
      prepareNativeBatch(config, [
        {
          collection: 'posts',
          file: '/project/content/posts/bad.mdx',
          key: 'bad',
          source: '---\ndraft: true\n---\n',
        },
      ]),
    (error: unknown) => {
      assert.ok(error instanceof AmamoMdxError)
      assert.equal(error.diagnostics[0]?.code, 'AMAMO_SCHEMA_INVALID')
      return true
    },
  )
})

test('counts CJK text but excludes code from reading time', () => {
  const readingConfig = normalizeConfig({
    cache: false,
    highlight: false,
    root: '/project',
    collections: {
      posts: {
        directory: 'content/posts',
        schema: z.object({ title: z.string() }),
      },
    },
    derived: { readingTime: true },
  })
  const batch = prepareNativeBatch(readingConfig, [
    {
      collection: 'posts',
      file: '/project/content/posts/cjk.mdx',
      key: 'cjk',
      source: `---\ntitle: CJK\n---\n${'字'.repeat(201)}\n\n\`\`\`text\n${'字'.repeat(500)}\n\`\`\`\n`,
    },
  ])

  assert.deepEqual(batch.finish([])[0]?.derived.readingTime, { minutes: 1, words: 201 })
})

test('injects real Shiki HAST into the compiled module', async () => {
  const batch = prepareNativeBatch(config, [
    {
      collection: 'posts',
      file: '/project/content/posts/code.mdx',
      key: 'code',
      source: '---\ntitle: Code\n---\n```ts\nconst n: number = 1\n```\n```text\nplain text\n```\n',
    },
  ])
  assert.equal(batch.codeBlocks.length, 2)
  const renderer = await createShikiRenderer(config.highlight)

  try {
    const records = batch.finish(await renderer.highlight(batch.codeBlocks))
    assert.match(records[0]?.module ?? '', /--shiki-dark/)
    assert.match(records[0]?.module ?? '', /"backgroundColor": "#ffffff"/)
    assert.match(records[0]?.module ?? '', /style: \{/)
    assert.doesNotMatch(records[0]?.module ?? '', /style: "--shiki-dark/)
    assert.match(records[0]?.module ?? '', /language-ts/)
    assert.doesNotMatch(records[0]?.module ?? '', /language-text/)
  } finally {
    renderer.dispose()
  }
})

test('leaves dollar-delimited text unchanged when math is disabled', () => {
  const batch = prepareNativeBatch(config, [
    {
      collection: 'posts',
      file: '/project/content/posts/plain-dollar.mdx',
      key: 'plain-dollar',
      source: '---\ntitle: Plain dollar\n---\nThe value is $x$.\n',
    },
  ])
  const module = batch.finish([])[0]?.module ?? ''

  assert.match(module, /The value is \$x\$/)
  assert.doesNotMatch(module, /amamo-math/)
})

test('changes cache keys when math macros change', () => {
  const input = {
    collection: 'posts',
    file: '/project/content/posts/cache-math.mdx',
    key: 'cache-math',
    source: '---\ntitle: Cache math\n---\n$\\numberSet$\n',
  }
  const natural = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx: { ...sourceConfig.mdx, math: { macros: { '\\numberSet': '\\mathbb{N}' } } },
  })
  const real = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx: { ...sourceConfig.mdx, math: { macros: { '\\numberSet': '\\mathbb{R}' } } },
  })

  const naturalKey = prepareNativeBatch(natural, [input]).finish([])[0]?.cacheKey
  const realKey = prepareNativeBatch(real, [input]).finish([])[0]?.cacheKey

  assert.notEqual(naturalKey, realKey)
})

test('renders configured math as self-contained SVG without shifting Shiki blocks', async () => {
  const mathConfig = normalizeConfig({
    ...sourceConfig,
    mdx: { ...sourceConfig.mdx, math: { macros: { '\\RR': '\\mathbb{R}' } } },
  })
  const batch = prepareNativeBatch(mathConfig, [
    {
      collection: 'posts',
      file: '/project/content/posts/math.mdx',
      key: 'math',
      source:
        '---\ntitle: Math\n---\nThe set $\\RR$ is infinite.\n\n$$\n\\sum_{i=1}^n i\n$$\n\n```ts\nconst n = 1\n```\n',
    },
  ])
  assert.equal(batch.codeBlocks.length, 1)
  assert.equal(batch.codeBlocks[0]?.lang, 'ts')
  const renderer = await createShikiRenderer(mathConfig.highlight)

  try {
    const module = batch.finish(await renderer.highlight(batch.codeBlocks))[0]?.module ?? ''
    assert.match(module, /amamo-math-inline/)
    assert.match(module, /amamo-math-display/)
    assert.match(module, /currentColor/)
    assert.match(module, /verticalAlign/)
    assert.match(module, /role: "math"/)
    assert.match(module, /"aria-label": "\\\\RR"/)
    assert.match(module, /language-ts/)
    assert.doesNotMatch(module, /language-math/)
    assert.doesNotMatch(module, /dangerouslySetInnerHTML|katex|ratex|<text/)
  } finally {
    renderer.dispose()
  }
})

test('reports invalid math through the native diagnostic interface', () => {
  const mathConfig = normalizeConfig({
    ...sourceConfig,
    mdx: { ...sourceConfig.mdx, math: {} },
  })

  assert.throws(
    () =>
      prepareNativeBatch(mathConfig, [
        {
          collection: 'posts',
          file: '/project/content/posts/bad-math.mdx',
          key: 'bad-math',
          source: '---\ntitle: Bad math\n---\n$\\frac{$\n',
        },
      ]),
    (error: unknown) => {
      assert.ok(error instanceof AmamoMdxError)
      assert.equal(error.diagnostics[0]?.code, 'AMAMO_MATH_PARSE')
      assert.equal(error.diagnostics[0]?.file, '/project/content/posts/bad-math.mdx')
      return true
    },
  )
})

test('keeps fenced math code separate from rendered formulas', async () => {
  const mathConfig = normalizeConfig({
    ...sourceConfig,
    highlight: {
      provider: 'shiki',
      themes: { dark: 'vitesse-dark', light: 'vitesse-light' },
      unknownLanguage: 'plain',
    },
    mdx: { ...sourceConfig.mdx, math: {} },
  })
  const batch = prepareNativeBatch(mathConfig, [
    {
      collection: 'posts',
      file: '/project/content/posts/math-code.mdx',
      key: 'math-code',
      source: '---\ntitle: Math code\n---\n```math\nx + y\n```\n',
    },
  ])
  assert.equal(batch.codeBlocks.length, 1)
  assert.equal(batch.codeBlocks[0]?.lang, 'math')
  const renderer = await createShikiRenderer(mathConfig.highlight)

  try {
    const module = batch.finish(await renderer.highlight(batch.codeBlocks))[0]?.module ?? ''
    assert.match(module, /language-math/)
    assert.doesNotMatch(module, /amamo-math-(?:inline|display)/)
  } finally {
    renderer.dispose()
  }
})

test('can disable single-dollar inline math without disabling display math', () => {
  const mathConfig = normalizeConfig({
    ...sourceConfig,
    mdx: { ...sourceConfig.mdx, math: { singleDollar: false } },
  })
  const batch = prepareNativeBatch(mathConfig, [
    {
      collection: 'posts',
      file: '/project/content/posts/currency.mdx',
      key: 'currency',
      source: '---\ntitle: Currency\n---\nCosts $5 today.\n\n$$\nx + 1\n$$\n',
    },
  ])
  const module = batch.finish([])[0]?.module ?? ''

  assert.match(module, /Costs \$5 today/)
  assert.match(module, /amamo-math-display/)
  assert.doesNotMatch(module, /amamo-math-inline/)
})

async function renderRubyPost(body: string, ruby?: false | { lang?: string }) {
  const options = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx: ruby === undefined ? {} : { ruby },
  })
  const input = {
    collection: 'posts',
    file: '/project/content/posts/ruby.mdx',
    key: 'ruby',
    source: `---\ntitle: Ruby\n---\n${body}`,
  }
  const [record] = prepareNativeBatch(options, [input]).finish([])
  assert.ok(record)
  const code = record.module.replace(
    '"react/jsx-runtime"',
    JSON.stringify(import.meta.resolve('react/jsx-runtime')),
  )
  const { default: Post } = (await import(
    `data:text/javascript;base64,${Buffer.from(code).toString('base64')}`
  )) as {
    default: ComponentType<{ components: Record<string, string> }>
  }
  return renderToStaticMarkup(createElement(Post, { components: { a: 'mark', p: 'article' } }))
}

test('renders inline ruby like authored markup while preserving code, MDX and literal text', async () => {
  const article = [
    '｜華燭《かしょく》｜祝《はふり》[^note]',
    '',
    '| 詞 |',
    '| --- |',
    '| **｜咳き上ぐ《せきあぐ》** |',
    '',
    '[^note]: ｜相好《そうごう》',
  ].join('\n')
  const markup = article.replaceAll(
    /｜([^《]+)《([^》]+)》/gu,
    '<ruby lang="ja">$1<rt>$2</rt></ruby>',
  )
  const html = await renderRubyPost(article, { lang: 'ja' })
  assert.equal(html, await renderRubyPost(markup))
  assert.match(html, /<ruby lang="ja">相好<rt>そうごう<\/rt><\/ruby>/u)
  assert.match(html, /<td><strong><ruby/u)
  assert.match(html, /<mark[^>]+data-footnote-ref/u)
  assert.match(await renderRubyPost('｜字《じ》', {}), /<ruby>字<rt>じ<\/rt><\/ruby>/u)
  assert.match(await renderRubyPost('｜字《じ》'), /｜字《じ》/u)

  const literal = [
    '`｜字《じ》`',
    '~~~text',
    '｜字《じ》',
    '~~~',
    '<i title="｜字《じ》">{"｜字《じ》"}</i>',
    '<pre>｜字《じ》</pre>',
    'https://example.org/｜字《じ》',
    '《书名》 ｜字《》 ｜《じ》 ｜未闭合 ｜跨\n行《じ》',
  ].join('\n\n')
  assert.equal(await renderRubyPost(literal, {}), await renderRubyPost(literal))
})

async function renderMdxPost(
  body: string,
  mdx: IAmamoMdxConfig['mdx'] = {},
  components: Record<string, string> = {},
) {
  const options = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx,
  })
  const input = {
    collection: 'posts',
    file: '/project/content/posts/deflist.mdx',
    key: 'deflist',
    source: `---\ntitle: Definition Lists\n---\n${body}`,
  }
  const [record] = prepareNativeBatch(options, [input]).finish([])
  assert.ok(record)
  const code = record.module.replace(
    '"react/jsx-runtime"',
    JSON.stringify(import.meta.resolve('react/jsx-runtime')),
  )
  const { default: Post } = (await import(
    `data:text/javascript;base64,${Buffer.from(code).toString('base64')}`
  )) as {
    default: ComponentType<{ components: Record<string, string> }>
  }
  return renderToStaticMarkup(createElement(Post, { components }))
}

test('renders definition lists only when enabled, preserving stanzas, inline syntax, and component overrides', async () => {
  const lyrics = [
    'それぞれの夜を越えて[^note]',
    ': 跨越每一个的夜晚',
    '｜星《ほし》は謳うだろう',
    ': 　群星依然讴歌',
    '',
    '<span>怒</span><span>怒</span>',
    ': <span>怒</span><span>怒</span>',
    '',
    '<section>',
    '',
    'かなしいね',
    ': 悲伤呢',
    '',
    '</section>',
    '',
    '[^note]: *nirvāṇa*',
  ].join('\n')

  const rendered = await Promise.all(
    [false, true].map((hardBreaks) =>
      renderMdxPost(lyrics, {
        extensions: { definitionLists: true, footnotes: true },
        hardBreaks,
        ruby: { lang: 'ja' },
      }),
    ),
  )

  for (const html of rendered) {
    assert.equal(html.match(/<dl>/g)?.length, 3)
    assert.match(
      html,
      /<dl><div><dt>それぞれの夜を越えて<sup><a[^>]+data-footnote-ref[^>]*>1<\/a><\/sup><\/dt><dd>跨越每一个的夜晚<\/dd><\/div><div><dt><ruby lang="ja">星<rt>ほし<\/rt><\/ruby>は謳うだろう<\/dt><dd>\u3000群星依然讴歌<\/dd><\/div><\/dl>/u,
    )
    assert.match(
      html,
      /<dl><div><dt><span>怒<\/span><span>怒<\/span><\/dt><dd><span>怒<\/span><span>怒<\/span><\/dd><\/div><\/dl>/u,
    )
    assert.match(
      html,
      /<section><dl><div><dt>かなしいね<\/dt><dd>悲伤呢<\/dd><\/div><\/dl><\/section>/u,
    )
    assert.match(html, /<em>nirvāṇa<\/em>/u)
  }

  const disabledHtml = await renderMdxPost('Term\n: Definition', { hardBreaks: true })
  assert.doesNotMatch(disabledHtml, /<dl>|<dt>|<dd>/)

  const overriddenHtml = await renderMdxPost(
    'Term\n: Definition',
    { extensions: { definitionLists: true } },
    { dd: 'p', dl: 'section', dt: 'h4' },
  )
  assert.equal(overriddenHtml, '<section><div><h4>Term</h4><p>Definition</p></div></section>')
})

test('handles multi-term, multi-definition, indented continuations, loose definitions, and non-definition colons', async () => {
  const doc = [
    ': Leading colon without term',
    '',
    'Term A',
    'Term B',
    ': Def 1',
    '  Def 1 cont',
    ': Def 2',
    'Term C',
    ': Def 3 line 1',
    'Def 3 lazy wrap',
    '',
    'Loose Term',
    '',
    ': Loose Def 1',
    '',
    ': Loose Def 2',
    '',
    'Note: ordinary colon and :emoji:',
    '',
    '```text',
    'Code term',
    ': Code def',
    '```',
  ].join('\n')

  const html = await renderMdxPost(doc, {
    extensions: { definitionLists: true },
    hardBreaks: true,
  })

  assert.match(html, /^<p>: Leading colon without term<\/p>/)
  assert.match(
    html,
    /<dl><div><dt>Term A<\/dt><dt>Term B<\/dt><dd>Def 1<br\/>Def 1 cont<\/dd><dd>Def 2<\/dd><\/div><div><dt>Term C<\/dt><dd>Def 3 line 1<br\/>Def 3 lazy wrap<\/dd><\/div><\/dl>/,
  )
  assert.match(
    html,
    /<dl><div><dt>Loose Term<\/dt><dd>Loose Def 1<\/dd><dd>Loose Def 2<\/dd><\/div><\/dl>/,
  )
  assert.match(html, /<p>Note: ordinary colon and :emoji:<\/p>/)
  assert.match(html, /<pre><code class="language-text">Code term\n: Code def\n<\/code><\/pre>/)
})

test('adds stable automatic heading IDs only when enabled', () => {
  const headings =
    '## Route *Planning*\n\n## Route Planning\n\n## 路线 规划\n\n## ![Route map](https://example.com/map.png)\n\n## API `merge` [#merge]\n\nMerge details.\n'
  const source = `---\ntitle: Extensions\n---\n<h2 id="route-planning">Manual route</h2>\n\n${headings}`
  const extensionConfig = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx: {
      extensions: { headingIds: true },
    },
  })
  const module =
    prepareNativeBatch(extensionConfig, [
      {
        collection: 'posts',
        file: '/project/content/posts/extensions.mdx',
        key: 'extensions',
        source,
      },
    ]).finish([])[0]?.module ?? ''

  assert.match(module, /id: "route-planning"/)
  assert.match(module, /id: "route-planning-1"/)
  assert.match(module, /id: "路线-规划"/)
  assert.match(module, /id: ""/)
  assert.match(module, /id: "merge"/)
  assert.doesNotMatch(module, /\[#merge]/)
  assert.match(module, /export const toc = \[/)
  assert.match(module, /"url": "#route-planning-1"/)
  assert.match(module, /"url": "#merge"/)
  assert.match(module, /"title": _jsxs\(_Fragment/)
  assert.match(module, /_jsx\("code",/)

  const prefix = 'export const structuredData = '
  const structuredDataExport = module.split('\n').find((line) => line.startsWith(prefix))
  assert.ok(structuredDataExport)
  const structuredData = JSON.parse(structuredDataExport.slice(prefix.length, -1)) as {
    contents: Array<{ content: string; heading?: string }>
    headings: Array<{ content: string; id: string }>
  }
  assert.deepEqual(structuredData.contents.at(-1), {
    content: 'Merge details.',
    heading: 'merge',
  })
  assert.deepEqual(structuredData.headings.at(-1), { content: 'API `merge`', id: 'merge' })

  const disabledModule = prepareNativeBatch(
    normalizeConfig({ ...sourceConfig, highlight: false }),
    [
      {
        collection: 'posts',
        file: '/project/content/posts/default-headings.mdx',
        key: 'default-headings',
        source: `---\ntitle: Extensions\n---\n${headings}`,
      },
    ],
  ).finish([])[0]?.module

  assert.doesNotMatch(disabledModule ?? '', /id: "(?:route-planning|路线-规划|route-map)"/)
})

test('lets footnotes and task lists override the GFM bundle', () => {
  const source =
    '---\ntitle: GFM overrides\n---\n| a | b |\n| - | - |\n| 1 | 2 |\n\n- [x] Done\n\nReference[^note].\n\n[^note]: Footnote.\n'
  const enabled = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx: {
      extensions: { footnotes: true, taskLists: true },
      gfm: false,
    },
  })
  const enabledModule = prepareNativeBatch(enabled, [
    {
      collection: 'posts',
      file: '/project/content/posts/enabled-gfm-parts.mdx',
      key: 'enabled-gfm-parts',
      source,
    },
  ]).finish([])[0]?.module

  assert.match(enabledModule ?? '', /type: "checkbox"/)
  assert.match(enabledModule ?? '', /"data-footnotes": true/)
  assert.doesNotMatch(enabledModule ?? '', /_components\.table/)

  const disabled = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx: {
      extensions: { footnotes: false, taskLists: false },
      gfm: true,
    },
  })
  const disabledModule = prepareNativeBatch(disabled, [
    {
      collection: 'posts',
      file: '/project/content/posts/disabled-gfm-parts.mdx',
      key: 'disabled-gfm-parts',
      source,
    },
  ]).finish([])[0]?.module

  assert.doesNotMatch(disabledModule ?? '', /type: "checkbox"/)
  assert.doesNotMatch(disabledModule ?? '', /data-footnote-ref|data-footnotes/)
  assert.match(disabledModule ?? '', /_components\.table/)
})

test('namespaces footnote anchors per document', () => {
  const footnoteConfig = normalizeConfig({ ...sourceConfig, highlight: false })
  const source =
    '---\ntitle: Notes\n---\nReference[^note], then reuse it[^note].\n\n[^note]: Footnote.\n'
  const modules = prepareNativeBatch(footnoteConfig, [
    {
      collection: 'posts',
      file: '/project/content/posts/first.mdx',
      key: 'first',
      source,
    },
    {
      collection: 'posts',
      file: '/project/content/posts/second.mdx',
      key: 'second',
      source,
    },
  ]).finish([])
  const first = modules[0]?.module ?? ''
  const second = modules[1]?.module ?? ''
  const firstTarget = /href: "#([^"]+-note)"/.exec(first)?.[1]
  const secondTarget = /href: "#([^"]+-note)"/.exec(second)?.[1]

  assert.ok(firstTarget)
  assert.ok(secondTarget)
  assert.notEqual(firstTarget, secondTarget)
  assert.match(first, new RegExp(`id: "${firstTarget}"`))
  assert.match(second, new RegExp(`id: "${secondTarget}"`))
  const firstReference = /id: "(fnref-[^"]+-note)"/.exec(first)?.[1]
  const secondReference = /id: "(fnref-[^"]+-note-2)"/.exec(first)?.[1]
  const footnoteLabel = /id: "(footnote-label-[^"]+)"/.exec(first)?.[1]
  assert.ok(firstReference)
  assert.ok(secondReference)
  assert.ok(footnoteLabel)
  assert.match(first, new RegExp(`href: "#${firstReference}"`))
  assert.match(first, new RegExp(`href: "#${secondReference}"`))
  assert.match(first, new RegExp(`"aria-describedby": "${footnoteLabel}"`))
  assert.doesNotMatch(first, /id: "#fn-/)
  assert.doesNotMatch(second, /id: "#fn-/)
})

test('persists complete records and recovers a corrupt cache entry', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'amamo-mdx-native-'))
  const cachedConfig = normalizeConfig({
    highlight: false,
    root,
    collections: {
      posts: {
        directory: 'content/posts',
        schema: z.object({
          title: z.string(),
          category: z.string().optional(),
        }),
      },
    },
    manifests: {
      server: {
        output: 'server.json',
        key: 'title',
        fields: {
          title: 'title',
          category: 'category',
          categoryHash: { from: 'category', transform: 'sha256' },
          categorized: { from: 'category', transform: 'exists' },
        },
      },
    },
  })
  const input = {
    collection: 'posts',
    file: path.join(root, 'content/posts/hello.mdx'),
    key: 'hello',
    source: '---\ntitle: Hello\ncategory: article\n---\n# Hello\n',
  }

  try {
    const first = prepareNativeBatch(cachedConfig, [input]).finish([])
    const record = first[0]
    assert.ok(record)
    const cacheFile = path.join(
      cachedConfig.cache.directory,
      record.cacheKey.slice(0, 2),
      `${record.cacheKey}.cache`,
    )
    assert.deepEqual(prepareNativeBatch(cachedConfig, [input]).finish([])[0], {
      ...record,
      cached: true,
    })

    const rendered = renderNativeManifests(cachedConfig, first)
    assert.equal(rendered.length, 1)
    assert.match(rendered[0]?.contents ?? '', /84393add8c489d33/)
    assert.match(rendered[0]?.contents ?? '', /article/)

    await writeFile(cacheFile, '{truncated')
    const recovered = prepareNativeBatch(cachedConfig, [input]).finish([])
    assert.equal(recovered[0]?.diagnostics[0]?.code, 'AMAMO_CACHE_CORRUPT')
    assert.equal(prepareNativeBatch(cachedConfig, [input]).finish([])[0]?.cached, true)
    assert.equal(pruneNativeCache(cachedConfig.cache.directory, []), 1)
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
