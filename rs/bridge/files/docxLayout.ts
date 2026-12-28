import { toUint8Array } from 'js-base64'

import { MAX_BYTES, readDocx, toBase64 } from '../../src/composer/attachments'

type Format = 'images' | 'pdf'
type Result = { pages: number; content: string[] }

const PAGE_LIMIT = 100
const IMAGE_SCALE = 2
const XHTML = 'http://www.w3.org/1999/xhtml'
const sizeError = 'Word 排版结果超过 100 MiB，请拆分文档。'
const pageError = 'Word 排版超过 100 页，请拆分文档。'

function check(signal?: AbortSignal) {
  if (signal?.aborted) throw new DOMException('已取消 Word 转换。', 'AbortError')
}

// WebKit flows unmarked continuations into equal-width columns at line and table row boundaries.
// Explicit Word page and section breaks have already split the document into separate sections.
function paginate(section: HTMLElement) {
  const articles = Array.from(section.querySelectorAll<HTMLElement>(':scope > article'))
  const article = articles[0]
  if (!article) throw new Error('Word 中没有可以排版的正文区域。')
  for (const next of articles.slice(1)) {
    if (next.style.columnCount !== article.style.columnCount) throw new Error('无法在同一页转换不同的分栏设置。')
    article.append(...next.childNodes)
    next.remove()
  }
  const layout = document.createElement('div')
  layout.style.cssText = 'height:100%;column-count:1;column-fill:auto;column-gap:0px'
  if (article.style.columnCount) layout.style.columnCount = article.style.columnCount
  if (article.style.columnGap) layout.style.columnGap = article.style.columnGap
  if (article.style.columnRule) layout.style.columnRule = article.style.columnRule
  article.style.cssText = 'flex:1 1 0;min-height:0;overflow:hidden'
  layout.append(...article.childNodes)
  article.append(layout)
  const box = section.getBoundingClientRect()
  const { width, height } = layout.getBoundingClientRect()
  if (width <= 0 || height <= 0 || width > box.width || height > box.height)
    throw new Error('无法确定 Word 正文范围，请检查纸张尺寸和页边距。')
  if (box.width * box.height * IMAGE_SCALE ** 2 > 16777216 || Math.max(box.width, box.height) * IMAGE_SCALE > 8192)
    throw new Error('Word 纸张尺寸过大，无法转换为清晰的页面图片。')
  const frame = getComputedStyle(layout)
  const gap = parseFloat(frame.columnGap) || 0
  const column = (width + gap) / (Number(frame.columnCount) || 1) - gap
  for (const item of layout.querySelectorAll('img,math,table')) {
    for (const rect of item.getClientRects()) {
      if (rect.width > column + 1 || rect.height > height + 1)
        throw new Error('图片、公式或表格超出 Word 可用页面，请调整尺寸后再试。')
    }
  }
  const stride = width + gap
  const count = Math.max(1, Math.ceil((layout.scrollWidth + gap - 1) / stride))
  if (count > PAGE_LIMIT) throw new Error(pageError)
  if (layout.scrollHeight > height + 1 || section.scrollWidth > box.width + 1 || section.scrollHeight > box.height + 1)
    throw new Error('Word 中的对象超出纸张范围，请调整尺寸后再试。')
  return { layout, stride, count, width: box.width, height: box.height }
}

async function rasterize(
  section: HTMLElement,
  styles: HTMLElement,
  width: number,
  height: number,
  signal?: AbortSignal
) {
  const canvas = document.createElement('canvas')
  canvas.width = Math.round(width * IMAGE_SCALE)
  canvas.height = Math.round(height * IMAGE_SCALE)
  const context = canvas.getContext('2d')
  if (!context) throw new Error('无法创建 Word 排版画布。')
  const image = new Image()
  try {
    const xml = new XMLSerializer()
    const html = xml.serializeToString(styles) + xml.serializeToString(section)
    // WebKit clips overflowing XHTML to an empty rectangle when the SVG viewBox is scaled.
    // Scale the page within the foreignObject instead, keeping its original CSS layout width.
    const dimensions = `width="${canvas.width}" height="${canvas.height}"`
    const style = `width:${width}px;height:${height}px;transform-origin:0 0;transform:scale(${IMAGE_SCALE})`
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" ${dimensions}><foreignObject ${dimensions}><div xmlns="${XHTML}" class="paper-wrapper" style="${style}">${html}</div></foreignObject></svg>`
    image.src = 'data:image/svg+xml;base64,' + toBase64(new TextEncoder().encode(svg))
    try {
      await image.decode()
    } catch {
      throw new Error('Word 页面无法绘制，请检查其中的图片和样式。')
    }
    check(signal)
    context.fillStyle = 'white'
    context.fillRect(0, 0, canvas.width, canvas.height)
    context.drawImage(image, 0, 0)
    const png = canvas.toDataURL('image/png')
    if (!png.startsWith('data:image/png;base64,')) throw new Error('无法生成 Word 页面图片。')
    return png.slice('data:image/png;base64,'.length)
  } finally {
    canvas.width = canvas.height = 0
  }
}

export async function renderDocxLayout(data: string, format: Format, signal?: AbortSignal): Promise<Result> {
  check(signal)
  try {
    await readDocx(data, false)
  } catch (reason) {
    throw reason instanceof Error ? reason : new Error(String(reason))
  }
  check(signal)
  const { compose } = await import('./docxPage')
  const { body, styles, sections } = await compose(toUint8Array(data))
  check(signal)
  if (!sections.length) throw new Error('未找到可排版的 Word 页面。')
  if (sections.length > PAGE_LIMIT) throw new Error(pageError)
  const pdf = format === 'pdf' ? await (await import('pdf-lib')).PDFDocument.create() : undefined
  const host = document.createElement('div')
  host.style.cssText = 'all:initial;position:fixed;top:0;right:100%;opacity:0;pointer-events:none'
  host.setAttribute('inert', '')
  host.attachShadow({ mode: 'closed' }).append(styles, body)
  document.body.append(host)
  const content: string[] = []
  let total = 0
  let pages = 0
  try {
    for (const section of sections) {
      check(signal)
      const { layout, stride, count, width, height } = paginate(section)
      if (pages + count > PAGE_LIMIT) throw new Error(pageError)
      for (let i = 0; i < count; ++i) {
        check(signal)
        layout.style.transform = `translateX(${-stride * i}px)`
        const png = await rasterize(section, styles, width, height, signal)
        if (pdf) {
          const image = await pdf.embedPng(png)
          const page = pdf.addPage([(width * 72) / 96, (height * 72) / 96])
          page.drawImage(image, page.getSize())
          // Release each raw RGB buffer before rasterizing the next page.
          await image.embed()
          total += pdf.context.lookup(image.ref)?.sizeInBytes() ?? 0
        } else {
          total += Math.floor((png.replace(/=+$/, '').length * 3) / 4)
          content.push(png)
        }
        if (total > MAX_BYTES) throw new Error(sizeError)
        pages++
      }
    }
    if (pdf) {
      const bytes = await pdf.save()
      if (bytes.length > MAX_BYTES) throw new Error(sizeError)
      content.push(toBase64(bytes))
    }
    check(signal)
    return { pages, content }
  } finally {
    host.remove()
  }
}
