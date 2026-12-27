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
import MarkdownIt from 'markdown-it'
import type Token from 'markdown-it/lib/token.mjs'

// Keep the desktop Word export's textual image descriptions. Never fetch Markdown resources.
function inlines(tokens: Token[], strong = false, quote = false) {
  const out: ParagraphChild[] = []
  let bold = 0
  let italics = 0
  let strike = 0
  let link: { href: string; children: TextRun[] } | undefined
  function run(value: IRunOptions) {
    const item = new TextRun({
      bold: strong || bold > 0 || undefined,
      italics: quote || italics > 0 || undefined,
      strike: strike > 0 || undefined,
      ...(link && { style: 'Hyperlink' }),
      ...value
    })
    if (link) link.children.push(item)
    else out.push(item)
  }
  for (const token of tokens) {
    switch (token.type) {
      case 'strong_open':
      case 'strong_close':
        bold += token.nesting
        break
      case 'em_open':
      case 'em_close':
        italics += token.nesting
        break
      case 's_open':
      case 's_close':
        strike += token.nesting
        break
      case 'link_open': {
        const href = token.attrGet('href')
        if (href && /^(?:https?:\/\/|mailto:)/i.test(href)) link = { href, children: [] }
        break
      }
      case 'link_close':
        if (link?.children.length) out.push(new ExternalHyperlink({ link: link.href, children: link.children }))
        link = undefined
        break
      case 'hardbreak':
        run({ break: 1 })
        break
      case 'softbreak':
        run({ text: ' ' })
        break
      case 'text':
      case 'image':
        run({ text: token.content })
        break
      case 'code_inline':
        run({ text: token.content, font: 'Consolas', size: 20 })
        break
    }
  }
  return out
}

const headings = [
  HeadingLevel.HEADING_1,
  HeadingLevel.HEADING_2,
  HeadingLevel.HEADING_3,
  HeadingLevel.HEADING_4,
  HeadingLevel.HEADING_5,
  HeadingLevel.HEADING_6
]

export async function wordDocument(markdown: string) {
  const blocks: (Paragraph | Table)[] = []
  const counters: (number | null)[] = []
  let marker = ''
  let quote = 0
  let rows: TableRow[] = []
  let cells: TableCell[] = []
  let header = false
  let insideTable = false
  let heading = 0
  const line = { style: BorderStyle.SINGLE, size: 2, color: 'CCCCCC' }
  for (const token of new MarkdownIt().parse(markdown, {})) {
    const indent = { left: (counters.length + quote) * 720 }
    switch (token.type) {
      case 'blockquote_open':
      case 'blockquote_close':
        quote += token.nesting
        break
      case 'bullet_list_open':
        counters.push(null)
        break
      case 'ordered_list_open':
        counters.push(Number(token.attrGet('start') ?? 1))
        break
      case 'bullet_list_close':
      case 'ordered_list_close':
        counters.pop()
        break
      case 'list_item_open': {
        const n = counters.at(-1)
        marker = n == null ? '•' : n + '.'
        if (n != null) counters[counters.length - 1] = n + 1
        break
      }
      case 'list_item_close':
        marker = ''
        break
      case 'heading_open':
        heading = Number(token.tag.slice(1))
        break
      case 'heading_close':
        heading = 0
        break
      case 'table_open':
        rows = []
        insideTable = true
        break
      case 'thead_open':
        header = true
        break
      case 'thead_close':
        header = false
        break
      case 'tr_open':
        cells = []
        break
      case 'tr_close':
        rows.push(new TableRow({ children: cells, tableHeader: header }))
        break
      case 'table_close':
        blocks.push(new Table({ width: { size: 100, type: WidthType.PERCENTAGE }, rows }))
        insideTable = false
        break
      case 'inline': {
        const children = inlines(token.children ?? [], insideTable && (header || !cells.length), quote > 0)
        if (insideTable) {
          cells.push(new TableCell({ children: [new Paragraph({ children, alignment: AlignmentType.CENTER })] }))
          break
        }
        if (marker) children.unshift(new TextRun({ text: marker + '\t', bold: true }))
        marker = ''
        blocks.push(
          new Paragraph({
            children,
            indent,
            heading: headings[heading - 1],
            ...(quote && { border: { left: line } }),
            spacing: { before: heading ? 240 : 120, after: 120 }
          })
        )
        break
      }
      case 'fence':
      case 'code_block': {
        const children = token.content
          .replace(/\n$/, '')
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
      case 'hr':
        blocks.push(new Paragraph({ border: { bottom: line } }))
        break
    }
  }
  const doc = new Document({
    styles: { default: { document: { run: { font: 'Arial', size: 24 } } } },
    sections: [{ children: blocks }]
  })
  return new Uint8Array(await Packer.toArrayBuffer(doc))
}
