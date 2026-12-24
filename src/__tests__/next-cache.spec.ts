import assert from 'node:assert/strict'
import { readFile, realpath, unlink, writeFile } from 'node:fs/promises'
import { createRequire } from 'node:module'
import path from 'node:path'
import zlib from 'node:zlib'
import { test } from 'vitest'
import { normalizeConfig } from '../config.js'
import { configurationFingerprint, prepareNativeBatch } from '../native.js'
import type * as NextCache from '../next-cache.cjs'
import { createCompilerFixture } from './fixture.js'

const { readNextCache } = createRequire(import.meta.url)(
  '../../dist/next-cache.cjs',
) as typeof NextCache

test('loads native module frames only for matching source, metadata and media dependencies', async () => {
  const fixture = await createCompilerFixture()
  try {
    const config = normalizeConfig({ ...fixture.config, highlight: false })
    const fingerprint = configurationFingerprint(config)
    const directory = config.cache.directory
    const file = await realpath(fixture.post)
    const image = path.join(path.dirname(file), 'image.png')
    const input = { collection: 'posts', file, key: 'hello', source: fixture.source }
    const [record] = prepareNativeBatch(config, [input]).finish([])
    assert.ok(record)
    const key = record.cacheKey
    assert.deepEqual(await readNextCache(directory, fingerprint, key, input), {
      dependencies: [image],
      missingDependencies: [],
      module: record.module,
    })
    assert.equal(
      await readNextCache(directory, fingerprint, key, { ...input, source: fixture.updatedSource }),
      undefined,
    )
    assert.equal(
      await readNextCache(directory, fingerprint, key, { ...input, modifiedAt: '2026-01-01' }),
      undefined,
    )
    await unlink(image)
    assert.equal(await readNextCache(directory, fingerprint, key, input), undefined)
  } finally {
    await fixture.cleanup()
  }
})

test('round-trips large modules and rejects a damaged cache entry before returning JS', async () => {
  const fixture = await createCompilerFixture()
  try {
    const config = normalizeConfig({ ...fixture.config, highlight: false })
    const fingerprint = configurationFingerprint(config)
    const directory = config.cache.directory
    const file = await realpath(fixture.post)
    const input = {
      collection: 'posts',
      file,
      key: 'hello',
      source: fixture.source + '\n\nUnicode 文本\n'.repeat(800),
    }
    const [record] = prepareNativeBatch(config, [input]).finish([])
    assert.ok(record)
    const key = record.cacheKey
    const cached = await readNextCache(directory, fingerprint, key, input)
    if (typeof zlib.zstdDecompressSync === 'function') assert.equal(cached?.module, record.module)
    else assert.equal(cached, undefined)

    const entry = path.join(directory, key.slice(0, 2), key + '.cache')
    const frame = await readFile(entry)
    const position = Math.floor(frame.length / 2)
    frame.writeUInt8(frame.readUInt8(position) ^ 1, position)
    await writeFile(entry, frame)
    assert.equal(await readNextCache(directory, fingerprint, key, input), undefined)
    const [rebuilt] = prepareNativeBatch(config, [input]).finish([])
    assert.equal(rebuilt?.module, record.module)
    assert.equal(rebuilt?.cached, false)
  } finally {
    await fixture.cleanup()
  }
})
