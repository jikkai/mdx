// Fixture-only declaration: real projects should rely on generated collection
// types for per-document frontmatter shapes.
declare module '*.mdx' {
  import type { ComponentType } from 'react'

  const MdxComponent: ComponentType<{ components?: Record<string, unknown> }>
  export default MdxComponent
  export const frontmatter: Readonly<{ title: string; [key: string]: unknown }>
}
