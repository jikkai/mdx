import type { IAmamoMDXConfig } from './config.js'
import type { IDocumentRecord, INativeDocumentInput, IPackedHighlights } from './native.js'
import type { IShikiRenderer } from './shiki.js'
import { configurationFingerprint, prepareNativeBatch } from './native.js'
import { createShikiRenderer } from './shiki.js'

const renderers = new Map<string, Promise<IShikiRenderer>>()
const EMPTY_PACKED_HIGHLIGHTS: IPackedHighlights = { mappings: [], uniqueHasts: [] }

export async function compileNextDocument(
  config: IAmamoMDXConfig,
  input: INativeDocumentInput,
): Promise<IDocumentRecord> {
  const batch = prepareNativeBatch(config, [input])
  let highlights: IPackedHighlights = EMPTY_PACKED_HIGHLIGHTS
  if (config.highlight.enabled && batch.codeBlocks.length > 0) {
    const fingerprint = configurationFingerprint(config)
    let renderer = renderers.get(fingerprint)
    if (!renderer) {
      renderer = createShikiRenderer(config.highlight)
      renderers.set(fingerprint, renderer)
    }
    highlights = await (await renderer).highlightPacked(batch.codeBlocks)
  }
  const record = batch.finishPacked(highlights, { includeModules: true })[0]
  if (!record) throw new Error(`AMAMO_NATIVE_RESULT_MISSING: ${input.file}`)
  return record
}
