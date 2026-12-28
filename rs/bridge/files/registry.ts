import { invoke } from '@tauri-apps/api/core'

import type { FileEntry, FileHandle } from '@shared/data/types/file'
import { FileEntrySchema } from '@shared/data/types/file'
import type { FileMetadata } from '@shared/data/types/legacyFile'
import type { CherryMessagePart, FileUIPart } from '@shared/data/types/message'
import { readCherryMeta } from '@shared/data/types/uiParts'
import type { PhysicalFileMetadata } from '@shared/types/file'

import {
  attachmentWarning,
  DOCX_MIME,
  extractPdfText,
  MAX_BYTES,
  readAttachment,
  supportsPdf,
  type PreparedFile
} from '../../src/composer/attachments'
import type { Attachment, Message, ModelConfig } from '../../src/types'
export { toBase64 as encode } from '../../src/composer/attachments'

interface Slot {
  messageId: string
  index: number
}
interface Metadata {
  name: string
  mime: string
  createdAt: number
  size?: number
}
interface Indexed extends Metadata, Slot {
  size: number
}
export interface RecordFile extends Metadata {
  id: string
  path: string
  manual?: boolean
  updatedAt?: number
  deletedAt?: number
  slot?: Slot
  draft?: File
  draftUrl?: string
  writable?: boolean
}

const byId = new Map<string, RecordFile>()
const slots = new Map<string, RecordFile>()
const picked = new WeakMap<File, RecordFile>()
const watchers = new Map<string, Set<() => void>>()

export function observeFile(id: string, notify: () => void) {
  const listeners = watchers.get(id) ?? new Set()
  listeners.add(notify)
  watchers.set(id, listeners)
  return () => {
    listeners.delete(notify)
    if (!listeners.size) watchers.delete(id)
  }
}

export function fileChanged(id: string) {
  for (const notify of watchers.get(id) ?? []) notify()
}

export function decode(data: string): Uint8Array<ArrayBuffer> {
  const str = atob(data)
  const bytes = new Uint8Array(str.length)
  for (let n = 0; n < str.length; n++) bytes[n] = str.charCodeAt(n)
  return bytes
}

function extension(name: string) {
  return name.lastIndexOf('.') > 0 ? name.slice(name.lastIndexOf('.') + 1).toLowerCase() : ''
}

const mimeTypes: Record<string, string> = {
  png: 'image/png',
  jpeg: 'image/jpeg',
  jpg: 'image/jpeg',
  gif: 'image/gif',
  webp: 'image/webp',
  pdf: 'application/pdf',
  docx: DOCX_MIME,
  txt: 'text/plain',
  md: 'text/markdown',
  csv: 'text/csv',
  tex: 'text/plain',
  json: 'text/plain',
  jsonl: 'text/plain',
  tsv: 'text/plain',
  xml: 'text/plain',
  rs: 'text/plain',
  py: 'text/plain',
  js: 'text/plain',
  ts: 'text/plain',
  log: 'text/plain',
  yaml: 'text/plain',
  yml: 'text/plain'
}

function kind(mime: string) {
  return mime.startsWith('image/')
    ? 'image'
    : mime === 'application/pdf' || mime === DOCX_MIME
      ? 'document'
      : mime.startsWith('text/')
        ? 'text'
        : 'other'
}

// The preview chooses its reader by extension, including for extracted text with an Office filename.
function displayName(file: Metadata) {
  const ext = extension(file.name)
  if (file.mime === DOCX_MIME && ext !== 'docx') return file.name + '.docx'
  return file.mime === 'text/plain' && (ext === 'pdf' || ext === 'docx') ? file.name + '.txt' : file.name
}

function register(meta: Metadata, slot?: Slot): RecordFile {
  if (!meta.name.trim() || meta.name === '.' || meta.name === '..' || /[\\/\0]/.test(meta.name)) {
    throw new Error('附件名称无效。')
  }
  const id = crypto.randomUUID()
  const file = { ...meta, id, slot, path: '/NeutronFiles/' + id + '/' + displayName(meta) }
  byId.set(id, file)
  return file
}

export function manual(file: Omit<RecordFile, 'path'>) {
  const old = byId.get(file.id)
  const value = { ...file, manual: true, path: '/NeutronFiles/' + file.id + '/' + displayName(file) }
  byId.set(file.id, value)
  if (old && (old.updatedAt !== file.updatedAt || old.name !== file.name || old.deletedAt !== file.deletedAt)) {
    fileChanged(file.id)
  }
  return value
}

export function forget(id: string) {
  const url = byId.get(id)?.draftUrl
  if (url) URL.revokeObjectURL(url)
  byId.delete(id)
  fileChanged(id)
}

export function previewUrl(path: string) {
  const file = lookup(path)
  if (!file?.mime.startsWith('image/')) return undefined
  if (file.draft) return (file.draftUrl ??= URL.createObjectURL(file.draft))
  if (file.manual) return 'rsfile://localhost/' + file.id + '/item'
  if (file.slot) return 'rsfile://localhost/' + file.slot.messageId + '/' + file.slot.index
  return undefined
}

// The absolute-looking handle is only an in-window capability. No native API accepts it as a path.
export function stage(blob: File, writable = false): RecordFile {
  const previous = picked.get(blob)
  if (previous && byId.has(previous.id)) return previous
  const ext = extension(blob.name)
  const file = register({
    name: blob.name,
    mime: ext === 'docx' ? DOCX_MIME : blob.type || mimeTypes[ext] || 'application/octet-stream',
    createdAt: Date.now(),
    size: blob.size
  })
  file.draft = blob
  file.writable = writable
  picked.set(blob, file)
  return file
}

export function lookup(path: string): RecordFile | undefined {
  if (path.startsWith('rsfile://localhost/')) {
    const key = path.slice('rsfile://localhost/'.length)
    const file = key.endsWith('/item') ? byId.get(key.slice(0, -5)) : slots.get(key)
    return file && !file.draft && previewUrl(file.path) === path ? file : undefined
  }
  if (path.startsWith('file:///NeutronFiles/')) {
    try {
      path = decodeURIComponent(path.slice('file://'.length))
    } catch {
      return undefined
    }
  }
  const file = byId.get(path.split('/')[2])
  return file?.path === path ? file : undefined
}

export function get(handle: FileHandle | string): RecordFile | undefined {
  if (typeof handle === 'string') return lookup(handle)
  return handle.kind === 'path' ? lookup(handle.path) : byId.get(handle.entryId)
}

export function requireFile(handle: FileHandle | string): RecordFile {
  const file = get(handle)
  if (!file) throw new Error('找不到此附件，请重新选择文件。')
  return file
}

function remember(meta: Metadata, slot: Slot) {
  const key = slot.messageId + '/' + slot.index
  let file = slots.get(key)
  if (!file || file.name !== meta.name || file.mime !== meta.mime) {
    if (file) forget(file.id)
    file = register(meta, slot)
    slots.set(key, file)
  }
  if (meta.size !== undefined) file.size = meta.size
  return file
}

export function fileParts(message: Pick<Message, 'id' | 'attachments' | 'createdAt'>): FileUIPart[] {
  return message.attachments.map(({ mime, name }, index) => {
    const file = remember({ name, mime, createdAt: message.createdAt }, { messageId: message.id, index })
    return {
      type: 'file',
      filename: displayName(file),
      mediaType: mime,
      url: 'rsfile://localhost/' + message.id + '/' + index,
      providerMetadata: { cherry: { fileEntryId: file.id, fileTokenSourceId: file.id } }
    }
  })
}

export async function indexFiles(messageId?: string): Promise<RecordFile[]> {
  const entries = await invoke<Indexed[]>('file_index', { messageId })
  return entries.map(({ messageId, index, ...meta }) => remember(meta, { messageId, index }))
}

async function sizeOf(file: RecordFile): Promise<number> {
  if (file.size === undefined && file.slot) await indexFiles(file.slot.messageId)
  if (file.size === undefined) throw new Error('附件已经删除。')
  return file.size
}

export async function metadata(file: RecordFile | undefined): Promise<PhysicalFileMetadata | null> {
  if (!file) return null
  return {
    kind: 'file',
    type: kind(file.mime),
    mime: file.mime,
    size: await sizeOf(file),
    createdAt: file.createdAt,
    modifiedAt: file.updatedAt ?? file.createdAt
  }
}

export async function legacy(file: RecordFile): Promise<FileMetadata> {
  const name = displayName(file)
  const ext = extension(name)
  return {
    id: file.id,
    name,
    origin_name: name,
    path: file.path,
    size: await sizeOf(file),
    ext: ext ? '.' + ext : '',
    type: kind(file.mime),
    count: 1,
    created_at: new Date(file.createdAt).toISOString()
  }
}

export async function entry(file: RecordFile): Promise<FileEntry> {
  const name = displayName(file)
  const ext = extension(name)
  return FileEntrySchema.parse({
    id: file.id,
    origin: 'internal',
    name: ext ? name.slice(0, -ext.length - 1) : name,
    ext: ext || null,
    size: await sizeOf(file),
    contentHash: null,
    cleanupPolicy: file.manual ? 'manual' : 'delete_when_unreferenced',
    createdAt: file.createdAt,
    updatedAt: file.updatedAt ?? file.createdAt,
    ...(file.deletedAt ? { deletedAt: file.deletedAt } : {})
  })
}

async function stored(file: RecordFile): Promise<Attachment> {
  if (file.manual) return invoke('file_item', { input: { action: 'read', id: file.id } })
  if (!file.slot) throw new Error('附件未保存。')
  const attachment = await invoke<Attachment>('file_attachment', { ...file.slot })
  if (attachment.mime !== file.mime || attachment.name !== file.name) throw new Error('附件已更改，请重新选择。')
  return attachment
}

export async function bytesOf(file: RecordFile) {
  if (file.draft) {
    if (file.draft.size > MAX_BYTES) throw new Error('附件超过 100 MiB。')
    return new Uint8Array(await file.draft.arrayBuffer())
  }
  const { mime, data } = await stored(file)
  return mime.startsWith('image/') || mime === 'application/pdf' || mime === DOCX_MIME
    ? decode(data)
    : new TextEncoder().encode(data)
}

export async function prepare(file: RecordFile): Promise<PreparedFile> {
  if (file.draft) {
    const prepared = await readAttachment(file.draft)
    file.mime = prepared.attachment.mime
    return prepared
  }
  return { attachment: await stored(file) }
}

function forPart(part: FileUIPart) {
  const id = readCherryMeta(part)?.fileEntryId
  const file = id ? byId.get(id) : lookup(part.url)
  if (!file) throw new Error('附件「' + (part.filename ?? '文件') + '」不可用，请重新添加。')
  return file
}

export async function resolveAttachments(
  parts: readonly CherryMessagePart[],
  models: readonly ModelConfig[] = []
): Promise<Attachment[]> {
  const files = parts.filter((part): part is FileUIPart => part.type === 'file').map(forPart)
  const sizes = await Promise.all(files.map(sizeOf))
  if (sizes.reduce((a, b) => a + b, 0) > MAX_BYTES) throw new Error('每条消息的附件合计不能超过 100 MiB。')
  const prepared = await Promise.all(files.map(prepare))
  // Reject unsupported images before asking to convert a PDF for the entire group.
  const images = prepared.filter((file) => file.attachment.mime.startsWith('image/'))
  if (models.some((model) => model.protocol === 'xai')) {
    for (const file of images) {
      if (file.dimensions) continue
      const { name, mime, data } = file.attachment
      file.dimensions = (await readAttachment(new File([decode(data)], name, { type: mime }))).dimensions
    }
  }
  const reason = attachmentWarning(models, images)
  if (reason) throw new Error(reason)
  const target = models.find((model) => !supportsPdf(model))
  for (const file of prepared) {
    if (file.attachment.mime !== 'application/pdf' || !target) continue
    const { attachment, skipped } = await extractPdfText(file.attachment)
    const { popup } = await import('@renderer/services/popup')
    const confirmed = await popup.confirm({
      title: target.name + ' 不支持 PDF 原件，改为发送提取的文字？',
      content:
        '「' +
        attachment.name +
        '」仅发送文字，图片、公式和版面可能丢失。' +
        (models.length > 1 ? '本次并排回答的所有模型都会收到这份文字。' : '') +
        (skipped ? skipped + ' 页没有可读文字。' : '') +
        '\n\n' +
        attachment.data.slice(0, 320),
      centered: true
    })
    if (!confirmed) throw new Error('已取消发送，PDF 原件仍保留在草稿中。')
    file.attachment = attachment
  }
  const attachments = prepared.map((item) => item.attachment)
  if (models.length && attachments.some((file) => file.mime === DOCX_MIME)) {
    const { chooseDocxInput } = await import('./docxInput')
    return chooseDocxInput(attachments, models)
  }
  return attachments
}

export function releaseSentAttachments(parts: readonly CherryMessagePart[]) {
  for (const part of parts) {
    if (part.type !== 'file') continue
    const id = readCherryMeta(part)?.fileEntryId
    if (id && byId.get(id)?.draft) forget(id)
  }
}
