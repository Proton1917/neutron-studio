import { ImageRun, TextRun } from 'docx'

import { MAX_BYTES } from '../../src/composer/attachments'
import { bytesOf, decode, lookup } from '../files/registry'

const formats = new Map<string, 'png' | 'jpg' | 'gif' | 'bmp' | 'webp'>([
  ['image/png', 'png'],
  ['image/jpeg', 'jpg'],
  ['image/gif', 'gif'],
  ['image/bmp', 'bmp'],
  ['image/webp', 'webp']
] as const)

async function imageData(source: string) {
  if (source.startsWith('data:')) {
    const parsed = /^data:image\/(png|jpeg|gif|webp|bmp);base64,([A-Za-z0-9+/=]+)$/i.exec(source)
    if (!parsed || parsed[2].length > Math.ceil(MAX_BYTES / 3) * 4) return
    return { mime: 'image/' + parsed[1].toLowerCase(), data: decode(parsed[2]) }
  }
  const file = lookup(source)
  if (!file || !file.mime.startsWith('image/') || file.deletedAt) return
  return { mime: file.mime, data: await bytesOf(file) }
}

export async function picture(source: string, description: string) {
  try {
    const content = await imageData(source)
    if (!content || content.data.length > MAX_BYTES) return new TextRun(description)
    const { mime, data } = content
    const type = formats.get(mime)
    if (!type) return new TextRun(description)
    const bitmap = await createImageBitmap(new Blob([data], { type: mime }))
    try {
      const scale = Math.min(1, 600 / bitmap.width, 800 / bitmap.height)
      const transformation = {
        width: Math.max(1, Math.round(bitmap.width * scale)),
        height: Math.max(1, Math.round(bitmap.height * scale))
      }
      const altText = { title: description, description, name: description }
      if (type !== 'webp') return new ImageRun({ data, type, transformation, altText })
      const canvas = new OffscreenCanvas(bitmap.width, bitmap.height)
      const context = canvas.getContext('2d')
      if (!context) return new TextRun(description)
      context.drawImage(bitmap, 0, 0)
      const png = await canvas.convertToBlob({ type: 'image/png' })
      return new ImageRun({ data: new Uint8Array(await png.arrayBuffer()), type: 'png', transformation, altText })
    } finally {
      bitmap.close()
    }
  } catch {
    return new TextRun(description)
  }
}
