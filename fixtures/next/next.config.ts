import { z } from '../../dist/index.js'
import { withAmamoMdx } from '../../dist/next.js'

// Next transpiles `next.config.ts` to CommonJS before loading it, so `import.meta`
// is unavailable here; `__dirname` resolves to this fixture directory instead.
const root = __dirname

export default withAmamoMdx({
  root,
  collections: {
    posts: {
      directory: 'content/posts',
      schema: z.object({ title: z.string() }),
    },
  },
  manifests: {
    public: {
      output: '.amamo-mdx/public.json',
      fields: {
        key: 'key',
        title: 'title',
      },
    },
  },
})({
  output: 'export',
  reactStrictMode: true,
})
