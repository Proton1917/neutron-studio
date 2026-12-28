import { invoke } from '@tauri-apps/api/core'

import type { Attachment, ModelConfig } from '../types'

const PHOTO_TYPES = ['image/png', 'image/jpeg', 'image/webp', 'image/gif']
const textExtensions = [
  'txt',
  'md',
  'markdown',
  'csv',
  'tsv',
  'tex',
  'json',
  'jsonl',
  'xml',
  'yaml',
  'yml',
  'log',
  'py',
  'js',
  'ts',
  'rs'
]
export const DOCX_MIME = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
export const ACCEPT = [
  ...PHOTO_TYPES,
  'application/pdf',
  DOCX_MIME,
  '.docx',
  'text/*',
  ...textExtensions.map((ext) => '.' + ext)
].join(',')
export const MAX_BYTES = 100 * 1024 * 1024

export interface PreparedFile {
  attachment: Attachment
  dimensions?: { width: number; height: number }
  skipped?: number
}

export function supportsPdf(model: ModelConfig) {
  return model.pdf && model.protocol !== 'deepSeek' && model.protocol !== 'xai'
}

export function attachmentWarning(models: readonly ModelConfig[], items: Partial<PreparedFile>[]) {
  for (const model of models) {
    for (const { attachment, dimensions } of items) {
      if (!attachment) continue
      const { mime, name } = attachment
      const subject = model.name + ' 无法接收「' + name + '」。'
      if (mime === 'application/pdf' && !supportsPdf(model)) return subject + '不支持 PDF 原件，请提取文字或更换模型。'
      if (!mime.startsWith('image/')) continue
      if (!model.vision) return subject + '不支持图片，请更换模型或移除图片。'
      if (model.protocol !== 'xai') continue
      if (mime === 'image/gif') return subject + 'xAI 不支持 GIF，请使用 PNG、JPEG 或 WebP。'
      if (
        dimensions &&
        (Math.min(dimensions.width, dimensions.height) < 8 || dimensions.width * dimensions.height < 512)
      ) {
        return subject + 'xAI 要求图片每边至少 8 像素，总计至少 512 像素。'
      }
    }
  }
  return undefined
}

function binaryType(bytes: Uint8Array) {
  const head = String.fromCharCode(...bytes.subarray(0, 12))
  if (head.startsWith('%PDF-')) return 'application/pdf'
  if (head.startsWith('\x89PNG\r\n\x1a\n')) return 'image/png'
  if (head.startsWith('\xff\xd8\xff')) return 'image/jpeg'
  if (/^GIF8[79]a/.test(head)) return 'image/gif'
  if (head.startsWith('RIFF') && head.endsWith('WEBP')) return 'image/webp'
  return undefined
}

export function toBase64(bytes: Uint8Array) {
  // Use a multiple of three so only the final chunk has base64 padding.
  let data = ''
  for (let i = 0; i < bytes.length; i += 24576) {
    data += btoa(String.fromCharCode(...bytes.subarray(i, i + 24576)))
  }
  return data
}

function decodeText(bytes: Uint8Array) {
  let text: string
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  } catch {
    throw new Error('无法按 UTF-8 读取，请转换编码后再添加。')
  }
  if (!text.trim()) throw new Error('文件没有可读文字。')
  if (text.includes('\0')) throw new Error('文件包含二进制数据，请提供 UTF-8 文本。')
  return text
}

async function readBytes(file: File) {
  try {
    return new Uint8Array(await file.arrayBuffer())
  } catch {
    throw new Error('读取失败，请检查文件是否已移动或没有访问权限。')
  }
}

export async function readAttachment(file: File): Promise<PreparedFile> {
  const { name, type } = file
  if (!file.size) throw new Error('文件为空。')
  if (file.size > MAX_BYTES) throw new Error('附件总大小不能超过 100 MiB。')
  const bytes = await readBytes(file)
  if (bytes.length !== file.size) throw new Error('文件在读取时发生变化，请重新添加。')
  if (type === DOCX_MIME || /\.docx$/i.test(name)) {
    const data = toBase64(bytes)
    await readDocx(data, false)
    return { attachment: { name, mime: DOCX_MIME, data } }
  }
  const mime = binaryType(bytes)
  if (!mime) {
    if (type === 'application/pdf' || /\.pdf$/i.test(name)) throw new Error('无法识别 PDF 文件。')
    if (type.startsWith('image/') || /\.(png|jpe?g|gif|webp)$/i.test(name)) {
      throw new Error('图片损坏或格式不受支持，请使用 PNG、JPEG、WebP 或 GIF。')
    }
    if (!type.startsWith('text/') && !textExtensions.includes(name.split('.').pop()!.toLowerCase())) {
      throw new Error('仅支持图片、UTF-8 文本、PDF 和 DOCX。')
    }
    return { attachment: { name, mime: 'text/plain', data: decodeText(bytes) } }
  }

  const data = toBase64(bytes)
  const attachment = { name, mime, data }
  if (mime === 'application/pdf') {
    await invoke('pdf_read', { data, extract: false })
    return { attachment }
  }
  const image = new Image()
  image.src = 'data:' + mime + ';base64,' + data
  try {
    await image.decode()
  } catch {
    throw new Error('图片解码失败，请检查文件是否损坏。')
  }
  return { attachment, dimensions: { width: image.naturalWidth, height: image.naturalHeight } }
}

export function readDocx(data: string, extract: boolean) {
  return invoke<string>('docx_read', { data, extract })
}

export async function extractPdfText(file: Attachment) {
  const { text, skipped } = await invoke<{ text: string; skipped: number }>('pdf_read', {
    data: file.data,
    extract: true
  })
  return { attachment: { name: file.name, mime: 'text/plain', data: text }, skipped }
}
