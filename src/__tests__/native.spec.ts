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

async function renderRubyPost(body: string, ruby?: boolean | { lang?: string }) {
  const options = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx: ruby === undefined ? {} : { extensions: { ruby } },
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
  assert.match(await renderRubyPost('｜字《じ》', true), /<ruby>字<rt>じ<\/rt><\/ruby>/u)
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
        extensions: { definitionLists: true, footnotes: true, ruby: { lang: 'ja' } },
        hardBreaks,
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

test('lets footnotes and task lists override the GFM bundle', async () => {
  const body =
    '| a | b |\n| - | - |\n| 1 | 2 |\n\n- [x] Done\n\nReference[^note].\n\n[^note]: Footnote.\n'
  const enabled = await renderMdxPost(body, {
    extensions: { footnotes: true, taskLists: true },
    gfm: false,
  })
  assert.match(enabled, /type="checkbox"/)
  assert.match(enabled, /data-footnotes/)
  assert.doesNotMatch(enabled, /<table/)

  const disabled = await renderMdxPost(body, {
    extensions: { footnotes: false, taskLists: false },
    gfm: true,
  })
  assert.doesNotMatch(disabled, /type="checkbox"/)
  assert.doesNotMatch(disabled, /data-footnote-ref|data-footnotes/)
  assert.match(disabled, /<table>.*<td>1<\/td><td>2<\/td>.*<\/table>/s)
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

test('supports fine-grained GFM construct toggles including single-tilde strikethrough', async () => {
  const body = [
    'Visit https://example.com today.',
    '',
    'Range 10~20 and ~~removed~~.',
    '',
    '| a | b |',
    '| - | - |',
    '| 1 | 2 |',
  ].join('\n')

  const strictTildeHtml = await renderMdxPost(body, {
    extensions: {
      autolinkLiterals: false,
      singleTildeStrikethrough: false,
      tables: false,
    },
  })
  assert.doesNotMatch(strictTildeHtml, /<a href="https:\/\/example\.com">/)
  assert.match(strictTildeHtml, /Range 10~20 and <del>removed<\/del>\./)
  assert.doesNotMatch(strictTildeHtml, /<table>/)

  const onlyTablesHtml = await renderMdxPost(body, {
    gfm: false,
    extensions: { tables: true },
  })
  assert.match(onlyTablesHtml, /<table>/)
  assert.doesNotMatch(onlyTablesHtml, /<del>/)
  assert.doesNotMatch(onlyTablesHtml, /<a href=/)
})

test('renders inline semantic extensions with escaping, nesting, and non-false-positive guards', async () => {
  const body = [
    'Mark ==important **bold** and `code`== and \\==escaped== and &#61;=entity== and ===triple===.',
    '',
    'Insert ++added **item**++ and 中文++新增++文本, but keep C++11 and C++20 and C++ and G++ and i++ + j++.',
    '',
    'Math-free H~2~O, x^2^, 2^x~i~^, x^a\\ b^, and ~~del~~; keep 2^3 and 2^4, ~10 to ~20, \\~lit~, \\^lit^.',
    '',
    'Spoiler ||hidden **secret**|| and ||==nested mark==||; keep A || B || C and \\||lit||.',
    '',
    'CJK ｜漢字《かんじ》的《《強調》》与《《**重点**》》；保留《红楼梦》和《《红楼梦》与《西游记》》。',
    '',
    'Autolink https://example.com/~a~b/==c==/++d++ and `==code== ++code++ ||code|| H~2~O x^2^ 《《code》》`.',
  ].join('\n')

  const rendered = await Promise.all(
    [false, true].map((hardBreaks) =>
      renderMdxPost(body, {
        extensions: {
          emphasisDots: true,
          inserted: true,
          mark: true,
          ruby: { lang: 'ja' },
          spoiler: true,
          subscripts: true,
          superscripts: true,
        },
        hardBreaks,
      }),
    ),
  )

  for (const html of rendered) {
    assert.match(
      html,
      /<mark>important <strong>bold<\/strong> and <code>code<\/code><\/mark> and ==escaped== and ==entity== and ===triple===/,
    )
    assert.match(
      html,
      /<ins>added <strong>item<\/strong><\/ins> and 中文<ins>新增<\/ins>文本, but keep C\+\+11 and C\+\+20 and C\+\+ and G\+\+ and i\+\+ \+ j\+\+\./,
    )
    assert.match(
      html,
      /H<sub>2<\/sub>O, x<sup>2<\/sup>, 2<sup>x<sub>i<\/sub><\/sup>, x<sup>a b<\/sup>, and <del>del<\/del>; keep 2\^3 and 2\^4, ~10 to ~20, ~lit~, \^lit\^\./,
    )
    assert.match(
      html,
      /<span class="amamo-spoiler" data-spoiler="" tabindex="0">hidden <strong>secret<\/strong><\/span> and <span class="amamo-spoiler" data-spoiler="" tabindex="0"><mark>nested mark<\/mark><\/span>; keep A \|\| B \|\| C and \|\|lit\|\|\./,
    )
    assert.match(
      html,
      /<ruby lang="ja">漢字<rt>かんじ<\/rt><\/ruby>的<span class="amamo-emphasis-dots" data-emphasis-dots="">強調<\/span>与<span class="amamo-emphasis-dots" data-emphasis-dots=""><strong>重点<\/strong><\/span>；保留《红楼梦》和《《红楼梦》与《西游记》》。/u,
    )
    assert.match(html, /href="https:\/\/example\.com\/~a~b\/==c==\/\+\+d\+\+"/)
    assert.match(html, /<code>==code== \+\+code\+\+ \|\|code\|\| H~2~O x\^2\^ 《《code》》<\/code>/)
  }

  // Component overrides work via _components.
  const overridden = await renderMdxPost(
    '==hi== ++ins++ H~2~O x^2^',
    { extensions: { inserted: true, mark: true, subscripts: true, superscripts: true } },
    { ins: 'u', mark: 'em', sub: 'small', sup: 'strong' },
  )
  assert.equal(overridden, '<p><em>hi</em> <u>ins</u> H<small>2</small>O x<strong>2</strong></p>')
})

test('expands abbreviations from config and document definitions without leaking into metadata', async () => {
  const source = [
    '---',
    'title: Abbr',
    '---',
    '*[HTML]: HyperText Markup Language',
    '*[HTML5]: HTML Version 5',
    '*[缩写]: 完整含义',
    '',
    'HTML and HTML5 and CSS, not XHTML, plus 中文缩写测试 and `HTML`.',
  ].join('\n')

  const abbrConfig = normalizeConfig({
    ...sourceConfig,
    derived: { readingTime: true },
    highlight: false,
    mdx: {
      extensions: {
        abbreviations: {
          definitions: {
            CSS: 'Cascading Style Sheets',
            HTML: 'Overridden By Document',
          },
        },
      },
    },
  })
  const record = prepareNativeBatch(abbrConfig, [
    {
      collection: 'posts',
      file: '/project/content/posts/abbr.mdx',
      key: 'abbr',
      source,
    },
  ]).finish([])[0]
  assert.ok(record)

  // Definition lines were stripped before reading time & structuredData.
  assert.doesNotMatch(record.module, /\*\[HTML\]/)
  const structuredLine = record.module
    .split('\n')
    .find((line) => line.startsWith('export const structuredData = '))
  assert.ok(structuredLine)
  assert.doesNotMatch(structuredLine, /HyperText Markup Language/)
  assert.equal((record.derived.readingTime as { words: number }).words, 15)

  const html = await renderMdxPost(source.split('---\n').slice(2).join('---\n'), {
    extensions: {
      abbreviations: {
        definitions: {
          CSS: 'Cascading Style Sheets',
          HTML: 'Overridden By Document',
        },
      },
    },
  })
  assert.equal(
    html,
    '<p><abbr title="HyperText Markup Language">HTML</abbr> and <abbr title="HTML Version 5">HTML5</abbr> and <abbr title="Cascading Style Sheets">CSS</abbr>, not XHTML, plus 中文<abbr title="完整含义">缩写</abbr>测试 and <code>HTML</code>.</p>',
  )
})

test('applies smartypants quotes, dashes, and ellipses while respecting escapes and code', async () => {
  const body = [
    '"Hello," she said -- in the \'90s --- don\'t stop... "*nested*"!',
    '',
    'Escaped \\"quote\\" and \\--dash and \\...dots and `"code" -- ...`.',
  ].join('\n')

  const html = await renderMdxPost(body, {
    extensions: { smartypants: true },
  })
  assert.match(html, /<p>“Hello,” she said – in the ’90s — don’t stop… “<em>nested<\/em>”!<\/p>/u)
  assert.match(
    html,
    /<p>Escaped &quot;quote&quot; and --dash and \.\.\.dots and <code>&quot;code&quot; -- \.\.\.<\/code>\.<\/p>/,
  )

  const inverted = await renderMdxPost('a -- b --- c ... "d"', {
    extensions: { smartypants: { dashes: 'inverted', ellipses: false, quotes: false } },
  })
  assert.equal(inverted, '<p>a — b – c ... &quot;d&quot;</p>')
})

test('renders case-sensitive GitHub alerts and foldable callouts without inline styles', async () => {
  const body = [
    '> [!NOTE]',
    '> Standard note.',
    '',
    '> [!TIP] Custom **Title**',
    '> Helpful advice.',
    '',
    '> [!WARNING]- Collapsed warning',
    '> Hidden body.',
    '',
    '> [!CAUTION]+ Open caution',
    '>',
    '> Visible body.',
    '',
    '> [!note]',
    '> Lowercase must remain blockquote.',
    '',
    '> [!Note]',
    '> Mixed case must remain blockquote.',
    '',
    '> \\[!NOTE]',
    '> Escaped must remain blockquote.',
  ].join('\n')

  const rendered = await Promise.all(
    [false, true].map((hardBreaks) =>
      renderMdxPost(body, {
        extensions: { alerts: true },
        hardBreaks,
      }),
    ),
  )

  for (const html of rendered) {
    assert.match(
      html,
      /<div class="amamo-alert amamo-alert-note" data-alert="note"><p class="amamo-alert-title" data-alert-title="">Note<\/p><p>Standard note\.<\/p><\/div>/,
    )
    assert.match(
      html,
      /<div class="amamo-alert amamo-alert-tip" data-alert="tip"><p class="amamo-alert-title" data-alert-title="">Custom <strong>Title<\/strong><\/p><p>Helpful advice\.<\/p><\/div>/,
    )
    assert.match(
      html,
      /<details class="amamo-alert amamo-alert-warning" data-alert="warning"><summary class="amamo-alert-title" data-alert-title="">Collapsed warning<\/summary><p>Hidden body\.<\/p><\/details>/,
    )
    assert.match(
      html,
      /<details class="amamo-alert amamo-alert-caution" data-alert="caution" open=""><summary class="amamo-alert-title" data-alert-title="">Open caution<\/summary><p>Visible body\.<\/p><\/details>/,
    )
    assert.match(html, /<blockquote>[\s\S]*\[!note\][\s\S]*Lowercase must remain blockquote\./)
    assert.match(html, /<blockquote>[\s\S]*\[!Note\][\s\S]*Mixed case must remain blockquote\./)
    assert.match(html, /<blockquote>[\s\S]*\[!NOTE\][\s\S]*Escaped must remain blockquote\./)
    assert.doesNotMatch(html, /style=/)
  }
})

test('renders fenced containers including details, nesting, definition lists, and unclosed fallback', async () => {
  const body = [
    ':::note Tight **Header**',
    'Term',
    ': Definition inside container',
    ':::',
    '',
    '::::info Outer',
    'Outer paragraph.',
    '',
    ':::details Click to expand',
    'Inner hidden text.',
    '',
    '```text',
    ':::',
    '```',
    ':::',
    '::::',
    '',
    ':::details',
    'Default summary.',
    ':::',
    '',
    '\\:::note',
    'Escaped fence.',
    ':::',
    '',
    ':::warning',
    'Unclosed stays paragraph.',
  ].join('\n')

  const html = await renderMdxPost(body, {
    extensions: { containers: true, definitionLists: true },
    hardBreaks: true,
  })

  assert.match(
    html,
    /<div class="amamo-container amamo-container-note" data-container="note"><p class="amamo-container-title" data-container-title="">Tight <strong>Header<\/strong><\/p><dl><div><dt>Term<\/dt><dd>Definition inside container<\/dd><\/div><\/dl><\/div>/,
  )
  assert.match(
    html,
    /<div class="amamo-container amamo-container-info" data-container="info"><p class="amamo-container-title" data-container-title="">Outer<\/p><p>Outer paragraph\.<\/p><details class="amamo-container amamo-container-details" data-container="details"><summary class="amamo-container-title" data-container-title="">Click to expand<\/summary><p>Inner hidden text\.<\/p><pre><code class="language-text">:::\n<\/code><\/pre><\/details><\/div>/,
  )
  assert.match(
    html,
    /<details class="amamo-container amamo-container-details" data-container="details"><summary class="amamo-container-title" data-container-title="">Details<\/summary><p>Default summary\.<\/p><\/details>/,
  )
  assert.match(html, /<p>:::note<br\/>Escaped fence\.<br\/>:::<\/p>/)
  assert.match(html, /<p>:::warning<br\/>Unclosed stays paragraph\.<\/p>/)
})

test('renders implicit figures and rewrites relative media inside figures', async () => {
  const body = [
    '![Alt text](https://example.com/a.png "Title caption")',
    '',
    '![Fallback alt](https://example.com/b.png)',
    '',
    '![](https://example.com/c.png)',
    '',
    '[![Linked alt](https://example.com/d.png "Linked caption")](https://example.com)',
    '',
    'Inline ![icon](https://example.com/e.png) stays inline.',
    '',
    '<img src="https://example.com/jsx.png" alt="Authored JSX" />',
  ].join('\n')

  const html = await renderMdxPost(body, {
    extensions: { externalLinks: true, figures: true },
  })
  assert.match(
    html,
    /<figure><img src="https:\/\/example\.com\/a\.png" alt="Alt text" title="Title caption"\/><figcaption>Title caption<\/figcaption><\/figure>/,
  )
  assert.match(
    html,
    /<figure><img src="https:\/\/example\.com\/b\.png" alt="Fallback alt"\/><figcaption>Fallback alt<\/figcaption><\/figure>/,
  )
  assert.match(html, /<p><img src="https:\/\/example\.com\/c\.png" alt=""\/><\/p>/)
  assert.match(
    html,
    /<figure><a href="https:\/\/example\.com" target="_blank" rel="noopener noreferrer"><img src="https:\/\/example\.com\/d\.png" alt="Linked alt" title="Linked caption"\/><\/a><figcaption>Linked caption<\/figcaption><\/figure>/,
  )
  assert.match(
    html,
    /<p>Inline <img src="https:\/\/example\.com\/e\.png" alt="icon"\/> stays inline\.<\/p>/,
  )
  assert.match(html, /<img src="https:\/\/example\.com\/jsx\.png" alt="Authored JSX"\/>/)
  assert.doesNotMatch(html, /<figcaption>Authored JSX<\/figcaption>/)

  // Verify relative image import rewriting works seamlessly inside <figure>.
  const root = await mkdtemp(path.join(tmpdir(), 'amamo-mdx-figure-'))
  try {
    await writeFile(path.join(root, 'photo.png'), 'png')
    const mediaFigureConfig = normalizeConfig({
      cache: false,
      highlight: false,
      root,
      collections: {
        posts: {
          directory: '.',
          schema: z.object({ title: z.string() }),
        },
      },
      mdx: { extensions: { figures: { caption: 'alt' } } },
    })
    const record = prepareNativeBatch(mediaFigureConfig, [
      {
        collection: 'posts',
        file: path.join(mediaFigureConfig.root, 'post.mdx'),
        key: 'post',
        source: '---\ntitle: Fig\n---\n![Local Photo](./photo.png)\n',
      },
    ]).finish([])[0]
    assert.ok(record)
    assert.match(record.module, /import _amamoMedia0 from "\.\/photo\.png"/)
    assert.match(record.module, /_components\.figure/)
    assert.match(record.module, /_components\.figcaption/)
    assert.match(record.module, /src: _amamoMedia0/)
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})

test('injects autolink heading anchors without polluting toc and enhances external links', async () => {
  const body = [
    '## Hello World',
    '',
    '## See [Guide](/guide)',
    '',
    '## ![Only image](https://example.com/img.png)',
    '',
    '[External](https://example.com) and [Proto](//cdn.example.com) and [Local](/docs) and [Mail](mailto:a@b.c) and <a href="https://authored.example.com">JSX</a>.',
  ].join('\n')

  const appendHtml = await renderMdxPost(body, {
    extensions: {
      autolinkHeadings: { behavior: 'append', label: '§' },
      externalLinks: true,
    },
  })
  assert.match(
    appendHtml,
    /<h2 id="hello-world">Hello World<a href="#hello-world" class="amamo-heading-anchor" aria-hidden="true" tabindex="-1">§<\/a><\/h2>/,
  )
  assert.match(
    appendHtml,
    /<h2 id=""><img src="https:\/\/example\.com\/img\.png" alt="Only image"\/><\/h2>/,
  )
  assert.match(
    appendHtml,
    /<a href="https:\/\/example\.com" target="_blank" rel="noopener noreferrer">External<\/a>/,
  )
  assert.match(
    appendHtml,
    /<a href="\/\/cdn\.example\.com" target="_blank" rel="noopener noreferrer">Proto<\/a>/,
  )
  assert.match(appendHtml, /<a href="\/docs">Local<\/a>/)
  assert.match(appendHtml, /<a href="mailto:a@b\.c">Mail<\/a>/)
  assert.match(appendHtml, /<a href="https:\/\/authored\.example\.com">JSX<\/a>/)

  const wrapHtml = await renderMdxPost(body, {
    extensions: { autolinkHeadings: { behavior: 'wrap' } },
  })
  assert.match(
    wrapHtml,
    /<h2 id="hello-world"><a href="#hello-world" class="amamo-heading-anchor">Hello World<\/a><\/h2>/,
  )
  // Heading that already contains an anchor must not create nested <a>.
  assert.match(wrapHtml, /<h2 id="see-guide">See <a href="\/guide">Guide<\/a><\/h2>/)

  // Verify `toc` does NOT contain the injected anchor link.
  const tocConfig = normalizeConfig({
    ...sourceConfig,
    highlight: false,
    mdx: { extensions: { autolinkHeadings: true } },
  })
  const mod =
    prepareNativeBatch(tocConfig, [
      {
        collection: 'posts',
        file: '/project/content/posts/toc-anchor.mdx',
        key: 'toc-anchor',
        source: '---\ntitle: TOC\n---\n## Section One\n',
      },
    ]).finish([])[0]?.module ?? ''
  const tocLine = mod.split('\n').find((line) => line.startsWith('export const toc = '))
  assert.ok(tocLine)
  assert.doesNotMatch(tocLine, /amamo-heading-anchor/)
})

test('renders wiki links with aliases, fragments, table cells, and safety guards', async () => {
  const body = [
    'See [[Getting Started]], [[guides/My Page|Custom **Label**]], [[Page#Route Planning|Jump]], [[#Local Section]].',
    '',
    'Skip ![[embed]], \\[[escaped]], [[]], [[../secret]], [[javascript:alert(1)]], [[https://evil.com]].',
    '',
    '| Ref |',
    '| --- |',
    '| [[Table Page\\|Table Alias]] |',
  ].join('\n')

  const html = await renderMdxPost(body, {
    extensions: {
      wikiLinks: { basePath: '/notes', suffix: '.html' },
    },
  })

  assert.match(
    html,
    /<a href="\/notes\/getting-started\.html" data-wikilink="Getting Started">Getting Started<\/a>/,
  )
  assert.match(
    html,
    /<a href="\/notes\/guides\/my-page\.html" data-wikilink="guides\/My Page">Custom <strong>Label<\/strong><\/a>/,
  )
  assert.match(
    html,
    /<a href="\/notes\/page\.html#route-planning" data-wikilink="Page#Route Planning">Jump<\/a>/,
  )
  assert.match(html, /<a href="#local-section" data-wikilink="#Local Section">Local Section<\/a>/)
  assert.match(
    html,
    /Skip !\[\[embed\]\], \[\[escaped\]\], \[\[\]\], \[\[\.\.\/secret\]\], \[\[javascript:alert\(1\)\]\], \[\[<a href="https:\/\/evil\.com">https:\/\/evil\.com<\/a>\]\]\./,
  )
  assert.match(
    html,
    /<td><a href="\/notes\/table-page\.html" data-wikilink="Table Page">Table Alias<\/a><\/td>/,
  )
})

test('keeps Shiki block alignment and cache invalidation intact with all extensions enabled', async () => {
  const source = [
    '---',
    'title: All Extensions',
    '---',
    '*[MDX]: Markdown with JSX',
    '',
    '## Intro',
    '',
    '> [!TIP] Code inside alert',
    '> ```ts',
    '> const a = 1',
    '> ```',
    '',
    ':::details Code inside container',
    '```ts',
    'const b = 2',
    '```',
    ':::',
    '',
    'Formula $x^2$ plus H~2~O and ==MDX== and "quotes" -- [[Intro]].',
  ].join('\n')

  const allConfig = normalizeConfig({
    ...sourceConfig,
    mdx: {
      extensions: {
        abbreviations: true,
        alerts: true,
        autolinkHeadings: true,
        containers: true,
        definitionLists: true,
        emphasisDots: true,
        externalLinks: true,
        figures: true,
        inserted: true,
        mark: true,
        ruby: { lang: 'ja' },
        smartypants: true,
        spoiler: true,
        subscripts: true,
        superscripts: true,
        wikiLinks: true,
      },
      hardBreaks: true,
      math: {},
    },
  })
  const input = {
    collection: 'posts',
    file: '/project/content/posts/all.mdx',
    key: 'all',
    source,
  }
  const batch = prepareNativeBatch(allConfig, [input])
  assert.equal(batch.codeBlocks.length, 2)
  const renderer = await createShikiRenderer(allConfig.highlight)
  try {
    const record = batch.finish(await renderer.highlight(batch.codeBlocks))[0]
    assert.ok(record)
    assert.match(record.module, /data-alert/)
    assert.match(record.module, /data-container/)
    assert.match(record.module, /amamo-math-inline/)
    assert.match(record.module, /_components\.mark/)
    assert.match(record.module, /_components\.abbr/)
    assert.match(record.module, /_components\.sub/)
    assert.match(record.module, /--shiki-dark/)

    // Changing any extension config changes the BLAKE3 cache key.
    const toggledConfig = normalizeConfig({
      ...sourceConfig,
      mdx: {
        extensions: {
          abbreviations: true,
          alerts: true,
          autolinkHeadings: true,
          containers: true,
          definitionLists: true,
          emphasisDots: true,
          externalLinks: true,
          figures: true,
          inserted: true,
          mark: false,
          ruby: { lang: 'ja' },
          smartypants: true,
          spoiler: true,
          subscripts: true,
          superscripts: true,
          wikiLinks: true,
        },
        hardBreaks: true,
        math: {},
      },
    })
    const batch2 = prepareNativeBatch(toggledConfig, [input])
    const record2 = batch2.finish(await renderer.highlight(batch2.codeBlocks))[0]
    assert.ok(record2)
    assert.notEqual(record.cacheKey, record2.cacheKey)
  } finally {
    renderer.dispose()
  }
})

test('renders large static containers with overrides and keeps authored MDX expressions live', async () => {
  const rows = Array.from({ length: 12 }, (_, i) => '| ' + i + ' | **你好** |').join('\n')
  const table = '| ID | Label |\n| -- | -- |\n' + rows
  const overrides = { td: 'mark', strong: 'em', ul: 'ol' }
  const list = Array.from({ length: 12 }, (_, i) => '- item ' + i).join('\n')
  const html = await renderMdxPost(table + '\n\n' + list, {}, overrides)
  assert.equal(html.match(/<mark><em>你好<\/em><\/mark>/gu)?.length, 12)
  assert.match(html, /<ol>\s*<li>item 0<\/li>/)
  const live = await renderMdxPost(table + '\n| {6 * 7} | <i>live</i> |', {}, overrides)
  assert.match(live, /<mark>42<\/mark><mark><i>live<\/i><\/mark>/)
  const shadowed = await renderMdxPost(
    'export const globalThis = null\n\n' + table + '\n\n' + list,
    {},
    overrides,
  )
  assert.equal(shadowed, html)
})

test('preserves highlighted text, repeated styles and per-render component overrides', async () => {
  const source = '---\ntitle: Tokens\n---\n~~~ts\n' + 'const value = "<你好>"\n'.repeat(20) + '~~~'
  const batch = prepareNativeBatch(config, [
    { collection: 'posts', file: '/project/content/posts/snippet.mdx', key: 'snippet', source },
  ])
  const renderer = await createShikiRenderer(config.highlight)
  try {
    const [record] = batch.finishPacked(await renderer.highlightPacked(batch.codeBlocks))
    assert.ok(record)
    const code = record.module.replace(
      '"react/jsx-runtime"',
      JSON.stringify(import.meta.resolve('react/jsx-runtime')),
    )
    const { default: Post } = (await import(
      `data:text/javascript;base64,${Buffer.from(code).toString('base64')}`
    )) as { default: ComponentType<{ components: Record<string, string> }> }
    const render = (span: string) =>
      renderToStaticMarkup(createElement(Post, { components: { pre: 'section', span } }))
    const html = render('b')
    assert.match(html, /<section[^>]+language-ts/)
    assert.match(html, /<b style="[^"]*--shiki-dark:/)
    assert.equal(html.match(/&lt;你好&gt;/gu)?.length, 20)
    assert.equal(render('i'), html.replaceAll('<b ', '<i ').replaceAll('</b>', '</i>'))
  } finally {
    renderer.dispose()
  }
})
