import '@cherrystudio/ui/components/composites/markdown/styles'
import type { Root } from 'mdast'
import { useId, type ComponentProps } from 'react'
import { visit } from 'unist-util-visit'

import { defaultMarkdownPlugins, Markdown, withMath } from '@cherrystudio/ui'

import { remarkLatexMath } from '../../../src/renderer/utils/remarkLatexMath'

const plugins = { ...defaultMarkdownPlugins, math: withMath({ singleDollar: true }) }

// Archived HTML and remote resources are evidence to read, never content to fetch or execute.
function literalHtml() {
  return (tree: Root) => {
    visit(tree, 'html', (node, index, parent) => {
      if (parent && index !== undefined) parent.children[index] = { type: 'text', value: node.value }
    })
  }
}

const components: ComponentProps<typeof Markdown>['components'] = {
  a: ({ children, href }) => (
    <span>
      {children}
      {href && children !== href && `（${href}）`}
    </span>
  ),
  img: ({ alt, src }) => (
    <span>
      {alt || '图片'}
      {src && `（${src}）`}
    </span>
  )
}

export function ReadOnlyMarkdown({ source }: { source: string }) {
  return (
    <Markdown id={useId()} components={components} plugins={plugins} remarkPlugins={[literalHtml, remarkLatexMath]}>
      {source}
    </Markdown>
  )
}
