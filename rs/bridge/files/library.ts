import { invoke } from '@tauri-apps/api/core'

import type { FileEntry, FileHandle } from '@shared/data/types/file'
import type { CreateInternalEntryIpcParams } from '@shared/types/file'
import { getFileTypeByExt } from '@shared/utils/file'

import type { Bridge } from '../contract'
import { registerArchiveDomain } from '../library/archives'
import { list } from '../records'
import { bytesOf, encode, entry, forget, get, indexFiles, manual, type RecordFile } from './registry'

type ManualFile = Omit<RecordFile, 'path'>
type Params = Record<string, any>
const ref = (id: string): FileHandle => ({ kind: 'entry', entryId: id })

async function item<T>(input: object) {
  return invoke<T>('file_item', { input })
}

export async function load(id: string) {
  return get(ref(id)) ?? manual(await item<ManualFile>({ action: 'get', id }))
}

interface Painting {
  id: string
  files: { input: string[]; output: string[] }
  createdAt: string
  updatedAt: string
}

const paintingRefs = new Map<string, string>()
async function references() {
  const paintings = Object.values(await list<Painting>('paintings'))
  return paintings.flatMap((p) =>
    (['input', 'output'] as const).flatMap((role) =>
      (p.files?.[role] ?? []).map((fileEntryId) => {
        const key = [p.id, role, fileEntryId].join('/')
        const id = paintingRefs.get(key) ?? crypto.randomUUID()
        paintingRefs.set(key, id)
        return {
          id,
          fileEntryId,
          sourceType: 'painting',
          role,
          sourceId: p.id,
          createdAt: Date.parse(p.createdAt),
          updatedAt: Date.parse(p.updatedAt)
        }
      })
    )
  )
}

function refs(file: RecordFile) {
  if (!file.slot) return []
  return [
    {
      id: file.id,
      fileEntryId: file.id,
      createdAt: file.createdAt,
      updatedAt: file.createdAt,
      sourceType: 'chat_message',
      sourceId: file.slot.messageId,
      role: 'attachment'
    }
  ]
}

async function all(inTrash = false) {
  const standalone = (await item<ManualFile[]>({ action: 'list' })).map(manual)
  const files = standalone.filter((file) => Boolean(file.deletedAt) === inTrash)
  return inTrash ? files : [...files, ...(await indexFiles())]
}

async function entries(query: Params) {
  const files = query.origin === 'external' ? [] : await all(query.inTrash)
  const ids = query.ids ? new Set<string>(query.ids) : undefined
  const rows = (await Promise.all(files.filter((file) => !ids || ids.has(file.id)).map(entry))).filter(
    (row) => !query.fileType || getFileTypeByExt(row.ext ?? '') === query.fileType
  )
  const field = query.sortBy ?? 'createdAt'
  const value = (row: FileEntry) => {
    switch (field) {
      case 'ext':
        return row.ext ?? ''
      case 'name':
        return row.name
      case 'size':
        return row.origin === 'internal' ? row.size : 0
      case 'updatedAt':
        return row.updatedAt
      default:
        return row.createdAt
    }
  }
  rows.sort((a, b) => {
    const left = value(a),
      right = value(b)
    const diff =
      typeof left === 'number' && typeof right === 'number' ? left - right : String(left).localeCompare(String(right))
    if (diff) return query.sortOrder === 'asc' ? diff : -diff
    // Window-local handles are regenerated on launch. Tie-break on the persisted message and attachment order.
    const first = get(ref(a.id))?.slot
    const second = get(ref(b.id))?.slot
    if (first && second) return first.messageId.localeCompare(second.messageId) || first.index - second.index
    if (first || second) return first ? 1 : -1
    return a.id.localeCompare(b.id)
  })
  const start = query.cursor ? rows.findIndex((row) => row.id === query.cursor) + 1 : 0
  const items = rows.slice(start, start + Math.min(100, Math.max(1, query.limit ?? 50)))
  return { items, total: rows.length, ...(start + items.length < rows.length ? { nextCursor: items.at(-1)?.id } : {}) }
}

export function installLibrary(bridge: Bridge, create: (params: CreateInternalEntryIpcParams) => Promise<FileEntry>) {
  const changed = (ids: string[]) => {
    if (ids.length)
      bridge.changed([
        { endpoint: '/files/entries', kind: 'membership', entityIds: ids },
        { endpoint: '/files/entries/stats' },
        { endpoint: '/files/entries/:id', entityIds: ids },
        { endpoint: '/archives', kind: 'membership' }
      ])
  }
  registerArchiveDomain(
    'files',
    async () =>
      (await all(true)).map((file) => ({
        id: 'files:' + file.id,
        entityId: file.id,
        domain: 'files',
        name: file.name,
        deletedAt: file.deletedAt!,
        parentName: null
      })),
    async (ids) => {
      const deleted: string[] = []
      const used = new Set((await references()).map((row) => row.fileEntryId))
      for (const id of ids) {
        if (used.has(id)) continue
        await item({ action: 'delete', id })
        forget(id)
        deleted.push(id)
      }
      changed(deleted)
      return {
        deletedCount: deleted.length,
        reclaimed: deleted.length > 0,
        retainedReferencedFileCount: ids.length - deleted.length
      }
    }
  )
  bridge.data(
    /^\/files\/(entries|refs)(?:\/([^/]+)(\/refs)?)?$/,
    async ({ method, params = {} }, [, kind, id, associated]) => {
      if (method !== 'GET') throw new Error('附件资料为只读。')
      if (kind === 'refs') {
        if (params.sourceType === 'painting')
          return (await references()).filter((row) => row.sourceId === params.sourceId)
        if (params.sourceType !== 'chat_message') return []
        return (await indexFiles(params.sourceId)).flatMap(refs)
      }
      if (!id) return entries(params)
      if (id === 'stats') {
        const active = await all()
        const counts = new Map<string | null, number>()
        for (const file of active) {
          const { ext } = await entry(file)
          counts.set(ext, (counts.get(ext) ?? 0) + 1)
        }
        return {
          activeTotal: active.length,
          trashTotal: (await all(true)).length,
          extCounts: Array.from(counts, ([ext, count]) => ({ ext, count }))
        }
      }
      if (id === 'ref-counts') {
        const counts = new Map<string, number>()
        for (const { fileEntryId } of await references()) counts.set(fileEntryId, 1 + (counts.get(fileEntryId) ?? 0))
        return (params.entryIds as string[]).map((entryId) => ({
          entryId,
          refCount: get(ref(entryId))?.slot ? 1 : (counts.get(entryId) ?? 0)
        }))
      }
      if (id === 'by-content-hash') return [] // Entries have no content hashes.
      const file = await load(id)
      if (!associated) return entry(file)
      return file.slot ? refs(file) : (await references()).filter((row) => row.fileEntryId === id)
    }
  )

  bridge.rpc('file.batch_create_internal_entries', async ({ items }: { items: CreateInternalEntryIpcParams[] }) => {
    const succeeded: { id: string; sourceRef: string }[] = []
    const failed: { sourceRef: string; error: string }[] = []
    for (const params of items) {
      const sourceRef = params.source === 'path' ? params.path : params.source
      try {
        const { id } = await create(params)
        succeeded.push({ id, sourceRef })
      } catch (error) {
        failed.push({ sourceRef, error: String(error) })
      }
    }
    changed(succeeded.map((item) => item.id))
    return { succeeded, failed }
  })

  bridge.rpc('file.rename', async ({ id, newName }) => {
    const renamed = manual(await item<ManualFile>({ action: 'rename', id, name: newName }))
    changed([id])
    return entry(renamed)
  })
  for (const [route, action] of [
    ['batch_trash', 'trash'],
    ['batch_restore', 'restore'],
    ['batch_permanent_delete_from_trash', 'delete'],
    ['batch_remove_from_library', 'remove']
  ]) {
    bridge.rpc('file.' + route, async ({ ids }: { ids: string[] }) => {
      const succeeded: string[] = []
      const failed: { id: string; error: string }[] = []
      for (const id of ids) {
        try {
          if (get(ref(id))?.slot) throw new Error('请在原对话管理消息附件。')
          const result = await item<ManualFile | null>({ action, id })
          if (result) manual(result)
          else forget(id)
          succeeded.push(id)
        } catch (error) {
          failed.push({ id, error: String(error) })
        }
      }
      changed(succeeded)
      return { succeeded, failed }
    })
  }
}

export async function importManual(id: string) {
  const file = await load(id)
  if (file.manual) return entry(file)
  await entry(file)
  const result = await item<ManualFile>({
    action: 'import',
    name: file.name,
    mime: file.mime,
    data: encode(await bytesOf(file))
  })
  return entry(manual(result))
}
