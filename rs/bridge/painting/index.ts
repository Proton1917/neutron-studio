import { Channel, invoke } from '@tauri-apps/api/core'
import { generateKeyBetween } from 'fractional-indexing'

import {
  OrderBatchRequestSchema,
  OrderRequestSchema,
  type OrderRequest
} from '@shared/data/api/schemas/_endpointHelpers'
import {
  CreatePaintingSchema,
  DeletePaintingQuerySchema,
  ListPaintingsQuerySchema,
  UpdatePaintingSchema
} from '@shared/data/api/schemas/paintings'
import { createUniqueModelId, isUniqueModelId } from '@shared/data/types/model'
import type { Painting, PaintingFiles } from '@shared/data/types/painting'
import type { InputFor } from '@shared/ipc/types'
import { Sequencer } from '@shared/utils/async/Sequencer'

import type { Bridge } from '../contract'
import { persistFileEntry } from '../files'
import { entry, manual, type RecordFile } from '../files/registry'
import { registerArchiveDomain } from '../library/archives'
import { getModel, getModelConfig, getProvider } from '../providers'
import { list, patch, read } from '../records'
import { paintingTemplates } from './templates'

const scope = 'paintings'

type DownloadEvent =
  | { kind: 'confirm'; ticket: string; origin: string; provider: boolean; authenticated: boolean }
  | { kind: 'partial'; skipped: number; reason: string }

async function handleDownload(requestId: string, event: DownloadEvent, signal: AbortSignal) {
  if (signal.aborted) return
  if (event.kind === 'partial') {
    const { toast } = await import('@renderer/services/toast')
    toast.warning('有 ' + event.skipped + ' 张图片未能保存。' + event.reason)
    return
  }
  let allow = false
  try {
    const { popup } = await import('@renderer/services/popup')
    if (signal.aborted) return
    const explanation = event.authenticated
      ? '该来源要求身份验证。重试时只向原供应商发送当前 API 密钥，不附加自定义请求头。'
      : event.provider
        ? '这是当前绘图供应商的地址。本次下载不附加 API 密钥或自定义请求头。'
        : '这与绘图供应商的地址不同。应用将直接连接该来源，不使用代理，不发送供应商密钥或自定义请求头。'
    allow = await popup.confirm({
      title: event.authenticated ? '向原供应商验证身份并下载图片？' : '下载本次绘图的图片？',
      content:
        event.origin +
        '\n\n' +
        explanation +
        (event.origin.startsWith('http:') ? ' 连接未加密。' : '') +
        '\n\n仅对本次绘图中来自此地址的图片有效。图片将保存在本机文件库。',
      okText: event.authenticated ? '验证并下载' : '下载图片',
      cancelText: '不下载',
      autoFocusConfirm: false,
      centered: true
    })
  } finally {
    if (!signal.aborted) await invoke('painting_download_decision', { requestId, ticket: event.ticket, allow })
  }
}

function modelKey(provider: string, model?: string | null) {
  return model && !isUniqueModelId(model) ? createUniqueModelId(provider, model) : (model ?? null)
}

async function ordered(inTrash: boolean | null = false) {
  const rows = Object.values(await list<Painting>(scope)).filter(
    (row) => inTrash === null || Boolean(row.deletedAt) === inTrash
  )
  return rows.sort((a, b) => (a.orderKey < b.orderKey ? -1 : a.orderKey > b.orderKey ? 1 : a.id.localeCompare(b.id)))
}

function move(rows: Painting[], id: string, anchor: OrderRequest) {
  const from = rows.findIndex((row) => row.id === id && !row.deletedAt)
  if (from < 0) throw new Error('找不到需要移动的绘图。')
  const [row] = rows.splice(from, 1)
  let to: number
  if ('position' in anchor) {
    to = anchor.position === 'first' ? 0 : rows.length
  } else {
    const ref = 'before' in anchor ? anchor.before : anchor.after
    to = rows.findIndex((item) => item.id === ref && !item.deletedAt)
    if (to < 0) throw new Error('找不到绘图排序参照项。')
    if ('after' in anchor) to++
  }
  row.orderKey = generateKeyBetween(rows[to - 1]?.orderKey ?? null, rows[to]?.orderKey ?? null)
  row.updatedAt = new Date().toISOString()
  rows.splice(to, 0, row)
  return row
}

export function install(bridge: Bridge) {
  bridge.expose('paintingTemplates', paintingTemplates)
  bridge.rpc('ovms.is_supported', () => false)
  // Commit draft images before the history row. Later updates still carry the original draft IDs.
  const inputs = new Map<string, string>()
  async function persist(files: PaintingFiles): Promise<PaintingFiles> {
    const input = await Promise.all(
      files.input.map(async (id) => {
        const saved = inputs.get(id)
        if (saved) return saved
        const stored = await persistFileEntry(id)
        if (stored.id !== id) inputs.set(id, stored.id)
        return stored.id
      })
    )
    return { input, output: files.output }
  }

  const history = new Sequencer()

  async function commit(rows: Painting[], deleted: string[] = []) {
    await patch(scope, Object.fromEntries(rows.map((row) => [row.id, row])), deleted)
    const entityIds = [...rows.map((row) => row.id), ...deleted]
    bridge.changed([
      { endpoint: '/paintings', kind: 'membership', entityIds },
      { endpoint: '/paintings/:id', entityIds },
      { endpoint: '/archives', kind: 'membership' }
    ])
  }

  async function purge(ids: string[]) {
    const trash = new Set((await ordered(true)).map((row) => row.id))
    if (ids.some((id) => !trash.has(id))) throw new Error('只能彻底删除已移入回收站的绘图。')
    await commit([], ids)
    // Output files are separate file-library entries and may still be in use.
    return { deletedCount: ids.length, reclaimed: false, retainedReferencedFileCount: 0 }
  }

  registerArchiveDomain(
    scope,
    async () =>
      (await ordered(true)).map((row) => ({
        id: 'paintings:' + row.id,
        entityId: row.id,
        domain: scope,
        name: row.prompt,
        parentName: null,
        deletedAt: Date.parse(row.deletedAt ?? row.updatedAt)
      })),
    (ids) => history.queue(() => purge(ids))
  )

  bridge.data(/^\/paintings(?:\/([^/]+)(?:\/(restore|order))?)?$/, ({ method, params, body }, [, raw, action]) =>
    history.queue(async () => {
      const id = raw && decodeURIComponent(raw)
      if (!id && method === 'GET') {
        const query = ListPaintingsQuerySchema.parse(params ?? {})
        const rows = (await ordered(query.inTrash)).filter(
          (row) => !query.providerId || row.providerId === query.providerId
        )
        const start = query.cursor ? rows.findIndex((row) => row.id === query.cursor) + 1 : 0
        const items = rows.slice(start, start + query.limit)
        return {
          items,
          total: rows.length,
          nextCursor: start + items.length < rows.length ? items.at(-1)?.id : undefined
        }
      }
      const now = new Date().toISOString()
      if (!id && method === 'POST') {
        const input = CreatePaintingSchema.parse(body)
        const key = input.id ?? crypto.randomUUID()
        if (await read(scope, key)) throw new Error('该绘图已存在。')
        // Trashed paintings keep their sort keys until restored or deleted permanently.
        const first = (await ordered(null))[0]
        const row: Painting = {
          ...input,
          id: key,
          modelId: modelKey(input.providerId, input.modelId),
          files: await persist(input.files),
          orderKey: generateKeyBetween(null, first?.orderKey ?? null),
          createdAt: now,
          updatedAt: now
        }
        await commit([row])
        return row
      }
      if (id && method === 'PATCH' && (id === 'order:batch' || action === 'order')) {
        const moves = action
          ? [{ id, anchor: OrderRequestSchema.parse(body) }]
          : OrderBatchRequestSchema.parse(body).moves
        const rows = await ordered(null)
        await commit(moves.map(({ id, anchor }) => move(rows, id, anchor)))
        return
      }
      const row = id ? await read<Painting>(scope, id) : null
      if (!row) throw new Error('找不到绘图记录。')
      if (action === 'restore' && method === 'POST' && row.deletedAt) {
        delete row.deletedAt
      } else if (!action && method === 'DELETE' && DeletePaintingQuerySchema.parse(params ?? {}).permanent) {
        await purge([row.id])
        return
      } else if (!action && !row.deletedAt) {
        if (method === 'GET') return row
        if (method === 'PATCH') {
          const update = UpdatePaintingSchema.parse(body)
          if (update.providerId && update.providerId !== row.providerId) row.modelId = null
          if (update.modelId !== undefined)
            update.modelId = modelKey(update.providerId ?? row.providerId, update.modelId)
          if (update.files) update.files = await persist(update.files)
          Object.assign(row, update)
        } else if (method === 'DELETE') {
          row.deletedAt = now
        } else throw new Error('不支持的绘图操作。')
      } else throw new Error('绘图已删除或状态发生变化。')
      row.updatedAt = now
      await commit([row])
      return method === 'DELETE' ? undefined : row
    })
  )

  const jobs = new Map<string, AbortController>()
  bridge.rpc('ai.image.abort', async ({ requestId }: InputFor<'ai.image.abort'>) => {
    const job = jobs.get(requestId)
    if (!job) return
    job.abort()
    await invoke('painting_abort', { requestId })
  })
  bridge.rpc('ai.image.generate', async ({ requestId, payload }: InputFor<'ai.image.generate'>) => {
    if (!payload.uniqueModelId) throw new Error('请先选择绘图模型。')
    if (jobs.has(requestId)) throw new Error('同一绘图正在生成。')
    const job = new AbortController()
    jobs.set(requestId, job)
    try {
      const [config, model] = await Promise.all([
        getModelConfig(payload.uniqueModelId),
        getModel(payload.uniqueModelId)
      ])
      if (!model.isEnabled || !(await getProvider(model.providerId)).isEnabled)
        throw new Error('绘图模型或供应商已停用。')
      job.signal.throwIfAborted()
      const rows = await invoke<Omit<RecordFile, 'path'>[]>('painting_generate', {
        requestId,
        events: new Channel<DownloadEvent>((event) => {
          void handleDownload(requestId, event, job.signal).catch(() => {
            if (!job.signal.aborted) void invoke('painting_abort', { requestId }).catch(() => {})
          })
        }),
        input: {
          modelId: config.id,
          prompt: payload.prompt,
          mode: payload.mode,
          paramValues: payload.paramValues,
          inputImages: payload.inputImages ?? [],
          mask: payload.mask,
          requestTimeoutMs: payload.requestTimeoutMs
        }
      })
      const files = await Promise.all(rows.map((row) => entry(manual(row))))
      bridge.changed([
        { endpoint: '/files/entries', kind: 'membership', entityIds: files.map((file) => file.id) },
        { endpoint: '/files/entries/stats' }
      ])
      return { files }
    } finally {
      job.abort()
      jobs.delete(requestId)
    }
  })
}
