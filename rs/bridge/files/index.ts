import { invoke } from '@tauri-apps/api/core'

import type { FileHandle } from '@shared/data/types/file'
import type { CreateInternalEntryIpcParams } from '@shared/types/file'

import { DOCX_MIME, extractPdfText, MAX_BYTES, readDocx } from '../../src/composer/attachments'
import type { Bridge } from '../contract'
import { importManual, installLibrary, load } from './library'
import { readPdfResource } from './pdfResources'
import {
  bytesOf,
  decode,
  encode,
  entry,
  fileChanged,
  get,
  legacy,
  lookup,
  metadata,
  observeFile,
  prepare,
  previewUrl,
  requireFile,
  stage
} from './registry'

export { fileParts, releaseSentAttachments, resolveAttachments } from './registry'
export { importManual as persistFileEntry } from './library'

type Options = { properties?: string[]; filters?: { extensions: string[] }[] }
type InputBytes = string | ArrayBufferView
type ReadOptions = { mode: 'range'; offset: number; length: number } | { mode: 'full'; withContentHash?: boolean }
type Selection = { name: string; data: string }

function asBytes(data: InputBytes) {
  if (typeof data === 'string') return new TextEncoder().encode(data)
  return new Uint8Array(data.buffer, data.byteOffset, data.byteLength)
}

function fromDataUrl(data: string, name?: string) {
  const match = /^data:([^;,]+);base64,([A-Za-z0-9+/=]+)$/.exec(data)
  if (!match || match[2].length > Math.ceil(MAX_BYTES / 3) * 4) throw new Error('文件格式不受支持或超过 100 MiB。')
  const [, type, payload] = match
  if (type !== DOCX_MIME && !/^(image\/(?:png|jpeg|webp|gif)|application\/pdf)$/.test(type))
    throw new Error('文件格式不受支持。')
  const ext = type === DOCX_MIME ? 'docx' : type.split('/')[1]
  const filename = name
    ? name.includes('.')
      ? name
      : name + '.' + ext
    : type === DOCX_MIME
      ? 'document.docx'
      : 'image.' + ext
  return new File([decode(payload)], filename, { type })
}

function existing(id: string) {
  return requireFile({ kind: 'entry', entryId: id })
}

async function select(options?: Options) {
  const input = {
    action: 'select',
    multiple: options?.properties?.includes('multiSelections') ?? false,
    extensions: options?.filters?.flatMap((group) => group.extensions) ?? []
  }
  const picked = await invoke<Selection[]>('file_open', { input })
  return picked.map(({ name, data }) => stage(new File([decode(data)], name)))
}

async function choose(options?: Options) {
  try {
    const picked = await select(options)
    return picked.length ? Promise.all(picked.map(legacy)) : null
  } catch (error) {
    // AttachmentButton owns its busy state until select() resolves, including unreadable choices.
    const { toast } = await import('@renderer/services/toast')
    toast.error(error instanceof Error ? error.message : String(error))
    return null
  }
}

export async function saveFile(name: string, content: InputBytes) {
  return invoke<string | null>('file_save', { name, data: encode(asBytes(content)) })
}

export async function openFile(handle: string | FileHandle, reveal = false): Promise<void> {
  const { attachment } = await prepare(requireFile(handle))
  await invoke('file_open', { input: { action: 'preview', file: attachment, reveal } })
}

async function read(handle: FileHandle, options: ReadOptions) {
  if (options.mode === 'full' && options.withContentHash) throw new Error('此附件未启用内容摘要。')
  const file = requireFile(handle)
  const bytes = await bytesOf(file)
  let content = bytes
  if (options.mode === 'range') {
    const { offset, length } = options
    if (
      !Number.isSafeInteger(offset) ||
      offset < 0 ||
      !Number.isSafeInteger(length) ||
      length < 1 ||
      length > 4 * 1024 * 1024 ||
      offset > bytes.length
    )
      throw new Error('文件读取范围无效。')
    content = bytes.subarray(offset, offset + length)
  }
  return { content, mime: file.mime, version: { mtime: file.updatedAt ?? file.createdAt, size: bytes.length } }
}

async function readFs(path: string, encoding?: string) {
  const bytes = await bytesOf(requireFile(path))
  if (!encoding) return bytes
  if (encoding === 'base64') return encode(bytes)
  return new TextDecoder(encoding, { fatal: true }).decode(bytes)
}

async function readText(path: string) {
  const file = requireFile(path)
  if (file.mime === DOCX_MIME) {
    const { attachment } = await prepare(file)
    return readDocx(attachment.data, true)
  }
  return new TextDecoder('utf-8', { fatal: true }).decode(await bytesOf(file))
}

function staged(params: CreateInternalEntryIpcParams) {
  switch (params.source) {
    case 'path':
      return requireFile(params.path)
    case 'base64':
      return stage(fromDataUrl(params.data, params.name))
    case 'bytes': {
      const suffix = params.ext ? '.' + params.ext : ''
      const name = params.name.endsWith(suffix) ? params.name : params.name + suffix
      if (params.data.byteLength > MAX_BYTES) throw new Error('文件超过 100 MiB。')
      return stage(new File([new Uint8Array(params.data)], name))
    }
    default:
      throw new Error('请先在本机选择文件。')
  }
}

export async function createEntry(params: CreateInternalEntryIpcParams) {
  const file = staged(params)
  await prepare(file)
  return params.cleanupPolicy === 'manual' ? importManual(file.id) : entry(file)
}

function write(path: string, content: InputBytes) {
  const file = requireFile(path)
  if (!file.writable) throw new Error('所选文件为只读，请使用另存为。')
  const bytes = asBytes(content)
  if (bytes.byteLength > MAX_BYTES) throw new Error('文件超过 100 MiB。')
  if (file.draftUrl) URL.revokeObjectURL(file.draftUrl)
  file.draftUrl = undefined
  file.draft = new File([new Uint8Array(bytes)], file.name, { type: file.mime })
  file.size = file.draft.size
  file.updatedAt = Math.max(Date.now(), (file.updatedAt ?? file.createdAt) + 1)
  fileChanged(file.id)
}

// A preview subscribes before reading. Reject activation if the file changed between these two calls.
function installObservation(bridge: Bridge) {
  const subscriptions = new Map<string, { revision: number; active: boolean; close(): void }>()
  bridge.rpc('file.observe.open', ({ handle }: { handle: FileHandle }) => {
    const file = requireFile(handle)
    const subscriptionId = crypto.randomUUID()
    const subscription = {
      revision: 0,
      active: false,
      close: observeFile(file.id, () => {
        subscription.revision++
        if (subscription.active)
          bridge.emit('file.observe.changed', {
            subscriptionId,
            revision: subscription.revision,
            coverage: get(handle) ? 'live' : 'unavailable'
          })
      })
    }
    subscriptions.set(subscriptionId, subscription)
    return { subscriptionId, revision: subscription.revision, coverage: 'live' }
  })
  bridge.rpc('file.observe.activate', ({ subscriptionId, revision }) => {
    const subscription = subscriptions.get(subscriptionId)
    if (!subscription || subscription.revision !== revision) return false
    subscription.active = true
    return true
  })
  bridge.rpc('file.observe.close', ({ subscriptionId }) => {
    subscriptions.get(subscriptionId)?.close()
    subscriptions.delete(subscriptionId)
  })
}

const richTextPreviews = new WeakSet<File>()

export function install(bridge: Bridge) {
  installObservation(bridge)
  bridge.rpc('pdfjs.resource.read', readPdfResource)
  // A rich-text clipboard may contain an image rendition, unlike a file copied in Finder.
  window.addEventListener(
    'paste',
    (event) => {
      const data = event.clipboardData
      if (
        !data ||
        !data.getData('text/plain') ||
        !data.getData('text/html') ||
        data.getData('text/uri-list').startsWith('file:')
      )
        return
      for (const file of data.files) if (file.type.startsWith('image/')) richTextPreviews.add(file)
    },
    true
  )

  const file = {
    select: choose,
    async open(options?: Options) {
      const [picked] = await select(options)
      return picked
        ? { filePath: picked.path, fileName: picked.name, size: picked.size, content: await bytesOf(picked) }
        : null
    },
    selectFolder: () => invoke<string | null>('file_open', { input: { action: 'folder' } }),
    getPathForFile: (value: File) => (richTextPreviews.has(value) ? '' : stage(value).path),
    getDraftBlob: (path: string) => lookup(path)?.draft,
    getPreviewUrl: previewUrl,
    async get(path: string) {
      const picked = lookup(path)
      return picked ? legacy(picked) : null
    },
    createInternalEntry: createEntry,
    async ensureExternalEntry({ externalPath }: { externalPath: string }) {
      return entry(requireFile(externalPath))
    },
    async getPhysicalPath({ id }: { id: string }) {
      return (await load(id)).path
    },
    async createTempFile(name: string) {
      return stage(new File([], name), true).path
    },
    async write(path: string, content: InputBytes) {
      if (lookup(path)) return write(path, content)
      const { writeMarkdownExport } = await import('../export')
      return writeMarkdownExport(path, asBytes(content))
    },
    async mkdir(path: string) {
      const { makeAssets } = await import('../export')
      await makeAssets(path)
      return path
    },
    async readExternal(path: string) {
      const file = requireFile(path)
      if (file.mime !== 'application/pdf' && !/\.pdf$/i.test(path)) return readText(path)
      const { attachment } = await extractPdfText({
        name: file.name,
        mime: 'application/pdf',
        data: encode(await bytesOf(file))
      })
      return attachment.data
    },
    save: saveFile,
    async saveImage(name: string, data: string) {
      const image = fromDataUrl(data, name)
      return Boolean(await saveFile(image.name, new Uint8Array(await image.arrayBuffer())))
    },
    async binaryImage(id: string) {
      const item = existing(id.split('.')[0])
      if (!item.mime.startsWith('image/')) throw new Error('此附件不是图片。')
      return { mime: item.mime, data: await bytesOf(item) }
    }
  }
  const fs = { read: readFs, readText }
  bridge.expose('file', file)
  bridge.expose('fs', fs)
  for (const [name, fn] of Object.entries(file)) {
    if (name !== 'getPathForFile' && name !== 'getDraftBlob') bridge.handle('file:' + name, fn)
  }
  for (const [name, fn] of Object.entries(fs)) bridge.handle('fs:' + name, fn)
  bridge.rpc('file.get_metadata', (handle) => metadata(get(handle)))
  bridge.rpc('file.batch_get_metadata', async ({ items }: { items: { key: string; handle: FileHandle }[] }) =>
    Object.fromEntries(await Promise.all(items.map(async (item) => [item.key, await metadata(get(item.handle))])))
  )
  bridge.rpc('file.batch_get_physical_paths', ({ ids }: { ids: string[] }) =>
    Object.fromEntries(
      ids.map((id) => {
        const file = get({ kind: 'entry', entryId: id })
        return [id, file?.path ?? null]
      })
    )
  )
  bridge.rpc('file.batch_get_dangling_states', ({ ids }: { ids: string[] }) =>
    Object.fromEntries(ids.map((id) => [id, get({ kind: 'entry', entryId: id }) ? 'present' : 'missing']))
  )
  bridge.rpc('file.read', ({ handle, options }) => read(handle, options))
  bridge.rpc('file.write_if_unchanged', ({ handle, data, expectedVersion, expectedContentHash }) => {
    const item = requireFile(handle)
    if (
      expectedContentHash ||
      (item.updatedAt ?? item.createdAt) !== expectedVersion.mtime ||
      item.size !== expectedVersion.size
    ) {
      throw new Error('文件已更改，请重新打开。')
    }
    write(item.path, data)
    return { mtime: item.updatedAt, size: item.size }
  })
  bridge.rpc('file.open', (handle) => openFile(handle))
  bridge.rpc('file.show_in_folder', (handle) => openFile(handle, true))
  bridge.rpc('file.copy', async ({ sourcePath, destPath }) => {
    const source = requireFile(sourcePath)
    const target = lookup(destPath)
    if (!target) {
      const { writeMarkdownExport } = await import('../export')
      return writeMarkdownExport(destPath, await bytesOf(source))
    }
    if (target.size || !target.writable) throw new Error('目标文件已存在。')
    write(destPath, await bytesOf(source))
  })
  installLibrary(bridge, createEntry)
}
