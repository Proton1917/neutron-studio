import { assertZipLimits } from '../../../packages/file-preview/src/officeZipPreflight'
import { parseAsync, renderDocument } from '../../../packages/file-preview/src/plugins/word/docxRenderer'
import { restoreMath } from './docxMath'

const options = {
  className: 'paper',
  inWrapper: true,
  breakPages: true,
  ignoreLastRenderedPageBreak: false,
  useBase64URL: true,
  ignoreFonts: true,
  renderAltChunks: false,
  normalizeSymbolBullets: true
}

const unsafe = 'Word 含有无法安全排版的对象或外部资源。'
const invalidPicture = 'Word 含有缺失、损坏或不支持的嵌入图片。'

function picture(source: string | null) {
  const data = source?.split(';base64,')[1]
  if (!data) throw new Error(invalidPicture)
  const header = atob(data.slice(0, 16))
  const type = header.startsWith('\x89PNG\r\n\x1a\n')
    ? 'png'
    : header.startsWith('\xff\xd8\xff')
      ? 'jpeg'
      : /^GIF8[79]a/.test(header)
        ? 'gif'
        : header.startsWith('RIFF') && header.endsWith('WEBP')
          ? 'webp'
          : header.startsWith('BM')
            ? 'bmp'
            : undefined
  if (!type) throw new Error(invalidPicture)
  return 'data:image/' + type + ';base64,' + data
}

// The renderer interpolates document styling into a stylesheet. Never attach a stylesheet
// that can initiate resource loads. Images are decoded separately from the archive.
function checkStyle(value: string) {
  const css = value
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .replace(/\\([\da-f]{1,6})\s?/gi, (_, hex) => String.fromCodePoint(parseInt(hex, 16)))
    .replaceAll('\\', '')
  if (/@|(?:url|src|image|image-set|cross-fade|paint)\s*\(/i.test(css)) throw new Error(unsafe)
}

interface WordElement {
  type: string
  char?: string
  pageBreakBefore?: boolean
  keepLines?: boolean
  keepNext?: boolean
  cssStyle?: Record<string, string>
  children?: WordElement[]
}

function prepareNodes(element: WordElement | undefined, body = false) {
  // Reserve an empty <math> node. restoreMath handles complete OMML after pagination markers split.
  if (body && element?.type === 'mmlMath') element.children = []
  // docx-preview handles explicit breaks and style rules but omits local paragraph rules.
  if (element?.pageBreakBefore) (element.cssStyle ??= {})['break-before'] = 'column'
  if (element?.keepLines) (element.cssStyle ??= {})['break-inside'] = 'avoid'
  if (element?.keepNext) (element.cssStyle ??= {})['break-after'] = 'avoid'
  // Symbol runs become numeric HTML entities in docx-preview. Only hex codes are valid.
  if (element?.type === 'symbol' && !/^[0-9a-f]{1,6}$/i.test(element.char ?? '')) throw new Error(unsafe)
  if (element?.type === 'vmlElement' || element?.type === 'altChunk') throw new Error(unsafe)
  for (const child of element?.children ?? []) prepareNodes(child, body)
}

export async function compose(bytes: Uint8Array) {
  assertZipLimits(bytes, 'DOCX')
  const doc = await parseAsync(bytes, options)
  for (const part of doc.parts) {
    prepareNodes(part.body ?? part.rootElement, part === doc.documentPart)
    for (const note of part.notes ?? []) prepareNodes(note)
  }
  const source = new DOMParser().parseFromString(await doc._package.load('word/document.xml'), 'application/xml')
  for (const graphic of source.getElementsByTagNameNS('*', 'graphicData')) {
    if (!graphic.getElementsByTagNameNS('*', 'pic').length)
      throw new Error('此 Word 文档含有当前无法排版的图表或绘图对象。')
  }
  const styles = document.createElement('div')
  const body = document.createElement('div')
  const load = doc.loadDocumentImage.bind(doc)
  doc.loadDocumentImage = async (id: string, part: unknown) => picture(await load(id, part))
  try {
    await renderDocument(doc, body, styles, options)
  } catch {
    throw new Error('Word 排版失败，请检查文档中的图片、公式和样式。')
  }
  for (const a of body.querySelectorAll('[href]')) a.removeAttribute('href')
  if (body.querySelector('iframe,object,script,embed,link,svg,video,audio,source,style')) throw new Error(unsafe)
  for (const tag of body.querySelectorAll('[style]')) checkStyle(tag.getAttribute('style') ?? '')
  for (const sheet of styles.querySelectorAll('style')) checkStyle(sheet.textContent ?? '')
  for (const img of body.querySelectorAll('img')) {
    if (!img.getAttribute('src')?.startsWith('data:image/')) throw new Error(invalidPicture)
    try {
      await img.decode()
    } catch {
      throw new Error(invalidPicture)
    }
  }
  if (source.getElementsByTagNameNS('*', 'blip').length > body.querySelectorAll('article img').length)
    throw new Error(invalidPicture)
  restoreMath(source, body)
  const sections = Array.from(body.querySelectorAll<HTMLElement>('section.paper'))
  for (const section of sections) {
    section.style.width ||= '210mm'
    section.style.height = section.style.minHeight || '297mm'
    if (!section.style.paddingLeft) section.style.padding = '25.4mm'
  }
  const baseline = document.createElement('style')
  baseline.textContent = `
  .paper-wrapper { display: block; background: white; padding: 0; font: 11pt "Times New Roman","Songti SC",serif; line-height: normal; }
  .paper-wrapper > section.paper { box-shadow:none; margin:0; }
  .paper tr, .paper math, .paper img { break-inside: avoid; }
  .paper math { font-family: math; }
  `
  styles.append(baseline)
  return { body, styles, sections }
}
