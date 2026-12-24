import { parentPort, workerData } from 'node:worker_threads'
import type { INormalizedHighlightConfig } from './config.js'
import type { ICodeBlock } from './native.js'
import { createShikiRenderer } from './shiki.js'

const { blocks, config } = workerData as {
  blocks: ICodeBlock[]
  config: INormalizedHighlightConfig
}
const renderer = await createShikiRenderer(config, { parallel: false })
try {
  const { uniqueHasts } = await renderer.highlightPacked(blocks)
  parentPort?.postMessage(uniqueHasts, [])
} finally {
  renderer.dispose()
}
