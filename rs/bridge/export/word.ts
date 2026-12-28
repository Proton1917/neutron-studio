import {
  AlignmentType,
  BorderStyle,
  Document,
  ExternalHyperlink,
  HeadingLevel,
  Packer,
  Paragraph,
  Table,
  TableCell,
  TableRow,
  TextRun,
  WidthType,
  type IRunOptions,
  type ParagraphChild
} from 'docx'
import type { PhrasingContent, RootContent } from 'mdast'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import remarkParse from 'remark-parse'
import { unified } from 'unified'
import { visit } from 'unist-util-visit'

import { remarkLatexMath } from '@renderer/utils/remarkLatexMath'

import { equation } from './equation'
import { picture } from './picture'

const parser = unified().use(remarkParse).use(remarkGfm).use(remarkMath).use(remarkLatexMath).freeze()
const headings = [
  HeadingLevel.HEADING_1,
  HeadingLevel.HEADING_2,
  HeadingLevel.HEADING_3,
  HeadingLevel.HEADING_4,
  HeadingLevel.HEADING_5,
  HeadingLevel.HEADING_6
]
const line = { style: BorderStyle.SINGLE, size: 2, color: 'CCCCCC' }

export async function wordDocument(markdown: string) {
  const tree = parser.runSync(parser.parse(markdown), markdown)
  const links = new Map<string, string>()
  visit(tree, 'definition', (node) => {
    links.set(node.identifier, node.url)
  })
  const original = (node: RootContent) => markdown.slice(node.position!.start.offset, node.position!.end.offset)
  const blocks: (Paragraph | Table)[] = []

  async function inlines(nodes: PhrasingContent[], style: IRunOptions = {}): Promise<ParagraphChild[]> {
    const runs: ParagraphChild[] = []
    for (const node of nodes) {
      switch (node.type) {
        case 'text':
          runs.push(new TextRun({ ...style, text: node.value.replaceAll('\n', ' ') }))
          break
        case 'break':
          runs.push(new TextRun({ break: 1 }))
          break
        case 'inlineMath':
          runs.push(equation(node.value, original(node), false))
          break
        case 'inlineCode':
          runs.push(new TextRun({ ...style, text: node.value, font: 'Consolas', size: 20 }))
          break
        case 'emphasis':
        case 'strong':
        case 'delete': {
          const key = node.type === 'strong' ? 'bold' : node.type === 'emphasis' ? 'italics' : 'strike'
          runs.push(...(await inlines(node.children, { ...style, [key]: true })))
          break
        }
        case 'image':
        case 'imageReference': {
          const source = node.type === 'image' ? node.url : links.get(node.identifier)
          runs.push(await picture(source ?? '', node.alt || '图片'))
          break
        }
        case 'link':
        case 'linkReference': {
          const href = node.type === 'link' ? node.url : links.get(node.identifier)
          if (href && /^(?:https?:\/\/|mailto:)/i.test(href)) {
            const children = await inlines(node.children, { ...style, style: 'Hyperlink' })
            runs.push(new ExternalHyperlink({ children, link: href }))
          } else runs.push(...(await inlines(node.children, style)))
          break
        }
        default:
          runs.push(new TextRun({ ...style, text: original(node) }))
      }
    }
    return runs
  }

  async function render(nodes: RootContent[], depth = 0, quote = false, marker = '') {
    const indent = { left: depth * 720 }
    for (const node of nodes) {
      if (marker && node.type !== 'paragraph') {
        blocks.push(new Paragraph({ indent, text: marker }))
        marker = ''
      }
      switch (node.type) {
        case 'heading':
        case 'paragraph': {
          const children = await inlines(node.children, quote ? { italics: true } : {})
          if (marker) children.unshift(new TextRun({ text: marker + '\t', bold: true }))
          marker = ''
          const heading = node.type === 'heading' ? headings[node.depth - 1] : undefined
          blocks.push(
            new Paragraph({
              children,
              indent,
              heading,
              ...(quote && { border: { left: line } }),
              spacing: { before: heading ? 240 : 120, after: 120 }
            })
          )
          break
        }
        case 'math':
          blocks.push(
            new Paragraph({
              indent,
              alignment: AlignmentType.CENTER,
              children: [equation(node.value, original(node), true)]
            })
          )
          break
        case 'blockquote':
          await render(node.children, depth + 1, true)
          break
        case 'list':
          for (const [index, item] of node.children.entries()) {
            const prefix = node.ordered ? (node.start ?? 1) + index + '.' : '•'
            await render(item.children, depth + 1, quote, prefix)
          }
          break
        case 'table': {
          const rows: TableRow[] = []
          for (const [index, row] of node.children.entries()) {
            const cells: TableCell[] = []
            for (const cell of row.children) {
              const children = await inlines(cell.children, { bold: index === 0 || !cells.length })
              cells.push(new TableCell({ children: [new Paragraph({ children, alignment: AlignmentType.CENTER })] }))
            }
            rows.push(new TableRow({ children: cells, tableHeader: index === 0 }))
          }
          blocks.push(new Table({ width: { size: 100, type: WidthType.PERCENTAGE }, rows }))
          break
        }
        case 'code': {
          const children = node.value
            .split('\n')
            .map((text, index) => new TextRun({ text, font: 'Consolas', size: 20, break: index ? 1 : 0 }))
          blocks.push(
            new Paragraph({
              children,
              indent,
              shading: { fill: 'F5F5F5' },
              border: { left: line, right: line, top: line, bottom: line }
            })
          )
          break
        }
        case 'thematicBreak':
          blocks.push(new Paragraph({ border: { bottom: line } }))
          break
        case 'definition':
          break
        default:
          blocks.push(new Paragraph({ indent, text: original(node) }))
      }
    }
  }
  await render(tree.children)
  const doc = new Document({
    styles: { default: { document: { run: { font: 'Arial', size: 24 } } } },
    sections: [{ children: blocks }]
  })
  return new Uint8Array(await Packer.toArrayBuffer(doc))
}
