import type { Root } from 'mdast'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import remarkParse from 'remark-parse'
import { type Plugin, unified } from 'unified'
import { EXIT, visit } from 'unist-util-visit'

import { remarkLatexMath } from './remarkLatexMath'

// mdast drops the structural line break before a closing fence. At EOF
// without a closer that break is still part of the user's code.
const preserveOpenFence: Plugin<[], Root> = () => (tree, file) => {
  const source = String(file)
  const eol = /(?:\r\n|\n|\r)$/.exec(source)?.[0]
  if (!eol) return
  visit(tree, 'code', (node) => {
    if (!node.position) return
    const { start, end } = node.position
    if (end.offset !== source.length || end.line < start.line + 2) return
    if (/^(?:~{3,}|\x60{3,})/.test(source.slice(start.offset))) node.value += eol
  })
}

export const markdownPlugins = [remarkGfm, remarkMath, remarkLatexMath, preserveOpenFence]
const parser = unified().use(remarkParse).use(markdownPlugins).freeze()
const BLOCK_SIZE = 1024

// Keep only completed top-level blocks of this message. Re-parse the open
// tail with the same Markdown grammar, including fenced code and lists.
export function createMarkdownBlocks() {
  let prefix = ''
  let blocks: string[] = []
  let lastBoundary = -1

  return (source: string) => {
    // A later reference definition can change any earlier paragraph.
    if (source.length < BLOCK_SIZE || source.includes('[^') || source.includes(']:')) return [source]
    if (!source.startsWith(prefix)) {
      prefix = ''
      blocks = []
      lastBoundary = -1
    }
    const boundary = Math.max(source.lastIndexOf('\n\n'), source.lastIndexOf('\r\n\r\n'))
    if (boundary >= prefix.length + BLOCK_SIZE && lastBoundary !== boundary) {
      lastBoundary = boundary
      const tail = source.slice(prefix.length)
      const tree = parser.parse(tail)
      let pending = tail.length
      // An unclosed display can span blank lines and absorb earlier paragraphs.
      visit(tree, 'text', (node) => {
        if (/\$\$|\\\[|\\begin\{/.test(node.value)) {
          pending = node.position?.start.offset ?? 0
          return EXIT
        }
      })
      let cut = 0
      for (const node of tree.children) {
        const start = node.position?.start.offset
        if (start === undefined || start > pending) break
        if (start - cut < BLOCK_SIZE || !/\r?\n\r?\n$/.test(tail.slice(Math.max(0, start - 4), start))) continue
        if (/^[ \t>+*-]|^\d+[.)]/.test(tail.slice(start, start + 12))) continue
        blocks.push(tail.slice(cut, start))
        cut = start
      }
      prefix += tail.slice(0, cut)
    }
    return [...blocks, source.slice(prefix.length)]
  }
}
