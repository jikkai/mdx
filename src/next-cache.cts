import { createHash } from 'node:crypto'
import { existsSync } from 'node:fs'
import { readFile } from 'node:fs/promises'
import path from 'node:path'
import { zstdDecompressSync } from 'node:zlib'
import type { IDocumentMetadata, IDocumentRecord, INativeDocumentInput } from './native.js'

// Mirrors the split frame in native/src/cache.rs. The checksum binds the entire
// frame to the normalized config and the actual source received by the loader.
const MAGIC = Buffer.from('AMMC\x02')
const HEADER_SIZE = 14
const CHECKSUM_SIZE = 32
const MAX_DECOMPRESSED_BYTES = 64 * 1024 * 1024

type NextModule = Pick<IDocumentRecord, 'dependencies' | 'missingDependencies' | 'module'>

export async function readNextCache(
  directory: string,
  configFingerprint: string,
  key: string,
  input: INativeDocumentInput,
): Promise<NextModule | undefined> {
  if (input.source === undefined) return undefined
  try {
    const bytes = await readFile(path.join(directory, key.slice(0, 2), key + '.cache'))
    if (
      bytes.length < HEADER_SIZE + CHECKSUM_SIZE ||
      !bytes.subarray(0, MAGIC.length).equals(MAGIC)
    )
      return undefined
    const flags = bytes[5]
    if (flags !== 0 && flags !== 1) return undefined
    const compressed = flags === 1
    if (compressed && typeof zstdDecompressSync !== 'function') return undefined

    const frame = bytes.subarray(0, -CHECKSUM_SIZE)
    const digest = createHash('sha256')
      .update(configFingerprint, 'hex')
      .update(input.source)
      .digest()
    const checksum = createHash('sha256').update(digest).update(frame).digest()
    if (!checksum.equals(bytes.subarray(-CHECKSUM_SIZE))) return undefined

    const offset = HEADER_SIZE + frame.readUInt32LE(6)
    const size = frame.readUInt32LE(10)
    if (offset > frame.length || (compressed && size > MAX_DECOMPRESSED_BYTES)) return undefined
    const meta = JSON.parse(frame.toString('utf8', HEADER_SIZE, offset)) as IDocumentMetadata
    if (
      meta.cacheKey !== key ||
      meta.file !== input.file ||
      meta.collection !== input.collection ||
      meta.key !== input.key ||
      meta.modifiedAt !== input.modifiedAt ||
      meta.locale !== input.locale ||
      meta.slug !== input.slug ||
      !meta.dependencies.every(existsSync) ||
      meta.missingDependencies.some(existsSync)
    )
      return undefined

    const payload = frame.subarray(offset)
    const code = compressed ? zstdDecompressSync(payload, { maxOutputLength: size }) : payload
    if (code.length !== size) return undefined
    return {
      dependencies: meta.dependencies,
      missingDependencies: meta.missingDependencies,
      module: code.toString('utf8'),
    }
  } catch {
    // The compiler owns cache repair and surfaces persistent I/O errors.
    return undefined
  }
}
