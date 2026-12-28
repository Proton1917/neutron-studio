import { invoke } from '@tauri-apps/api/core'
import { mutate as invalidate } from 'swr'

import { DataApiError, ErrorCode } from '@shared/data/api/errors'
import type {
  BranchMessagesQueryParams,
  CreateMessageDto,
  DeleteMessageResponse,
  UpdateMessageDto
} from '@shared/data/api/schemas/messages'
import type { DataApiDataChangeEffect } from '@shared/data/api/types'
import type { BranchMessagesResponse, CherryMessagePart, Message, MessageStatus } from '@shared/data/types/message'

import type { Message as RustMessage, Status } from '../../src/types'
import type { Bridge } from '../contract'
import { resolveAttachments } from '../files'
import { getTopic, getTopicContext, isTemporary } from '../library/state'
import { rootId, toGroupId, toMessage, toParts } from '../projection'
import { getModelConfig } from '../providers'
import { refreshProjection } from '../streams'
import { search } from './search'
import { branchRange, treeResponse, type RawTree } from './tree'
import { usage } from './usage'

interface Page {
  items: { message: RustMessage; siblingsGroup: RustMessage[] }[]
  activeNodeId: string | null
  nextCursor?: string
}

async function request<T>(input: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>('message_data', { request: input })
  } catch (error) {
    const reason = String(error)
    if (reason.includes('找不到')) throw new DataApiError(ErrorCode.NOT_FOUND, reason, 404)
    throw error
  }
}

export async function author(topicId: string) {
  const { topic, assistant } = await getTopicContext(topicId)
  return {
    assistant,
    assistantId: topic.assistantId ?? null,
    project: (row: RustMessage) => toMessage(row, { assistant })
  }
}

export async function getMessage(id: string): Promise<Message> {
  const row = await request<RustMessage>({ kind: 'one', id })
  return (await author(row.topicId)).project(row)
}

export async function getPath(topicId: string, nodeId: string): Promise<Message[]> {
  const [rows, { project }] = await Promise.all([
    request<RustMessage[]>({ kind: 'path', topicId, nodeId }),
    author(topicId)
  ])
  return rows.map(project)
}

async function getPage(topicId: string, params: BranchMessagesQueryParams): Promise<BranchMessagesResponse> {
  const { limit = 20, nodeId, cursor, includeSiblings = true } = params
  const [page, { assistantId, project }] = await Promise.all([
    request<Page>({ kind: 'page', topicId, limit, nodeId, cursor, includeSiblings }),
    author(topicId)
  ])
  return {
    ...page,
    assistantId,
    rootId: rootId(topicId),
    items: page.items.map(({ message, siblingsGroup }) => ({
      message: project(message),
      ...(siblingsGroup.length && { siblingsGroup: siblingsGroup.map(project) })
    }))
  }
}

export function messagesChanged(bridge: Bridge, topicId: string, ids: string[], membership = false) {
  const routeParams = { topicId }
  const kind = membership ? 'membership' : 'projection'
  const effects: DataApiDataChangeEffect[] = [
    { endpoint: '/topics/:topicId/messages', routeParams, kind, entityIds: ids },
    { endpoint: '/topics/:topicId/tree', routeParams },
    { endpoint: '/topics/:topicId/path', routeParams, kind },
    { endpoint: '/messages/:id', entityIds: ids }
  ]
  if (!isTemporary(topicId)) {
    effects.push(
      { endpoint: '/topics/:id', routeParams: { id: topicId }, entityIds: [topicId] },
      { endpoint: '/topics', kind: 'projection', entityIds: [topicId] },
      { endpoint: '/topics', kind: 'order', dimension: 'lastActivityAt', entityIds: [topicId] },
      { endpoint: '/search/contents' },
      { endpoint: '/ai-usage-records', kind: 'membership' },
      { endpoint: '/ai-usage-records/stats' },
      { endpoint: '/ai-usage-records/timeline' }
    )
  }
  bridge.changed(effects)
}

const status: Record<MessageStatus, Status> = {
  pending: 'streaming',
  success: 'complete',
  paused: 'stopped',
  error: 'error'
}

function partInput(part: CherryMessagePart) {
  switch (part.type) {
    case 'text':
      return { kind: 'text', text: part.text }
    case 'reasoning':
      return { kind: 'thinking', text: part.text }
    case 'data-compact':
      return { kind: 'notice', text: part.data.content }
    case 'data-imported-status':
      return { kind: 'notice', text: part.data.status }
    case 'file':
    case 'step-start':
    case 'data-clear':
    case 'data-error':
    case 'data-translation':
      return undefined
    default:
      if ('toolCallId' in part) return { kind: 'tool', callId: part.toolCallId }
      throw new Error('暂不支持修改这种消息内容（' + part.type + '）')
  }
}

async function editInput(topicId: string, body: CreateMessageDto | UpdateMessageDto, previous?: RustMessage) {
  const parts = body.data?.parts
  const content = (part: CherryMessagePart) => part.type !== 'data-translation' && part.type !== 'data-error'
  const original = previous && parts && toParts(previous)
  const unchanged = original && JSON.stringify(original.filter(content)) === JSON.stringify(parts?.filter(content))
  const { parentId, siblingsGroupId, status: next } = body
  const useRoot = parentId === null || parentId === rootId(topicId)
  if ('role' in body && body.role === 'system') throw new Error('暂不支持导入系统消息')
  return {
    role: 'role' in body ? body.role : undefined,
    model: 'modelId' in body && body.modelId ? await getModelConfig(body.modelId) : undefined,
    activate: 'setAsActive' in body ? body.setAsActive : undefined,
    parentId: useRoot ? undefined : parentId,
    useRoot,
    groupId:
      siblingsGroupId && siblingsGroupId !== toGroupId(previous?.groupId) ? siblingsGroupId.toString(16) : undefined,
    ungroup: siblingsGroupId === 0,
    status: next && status[next],
    expectedRevision: previous?.revision,
    clearError: !!original?.some((p) => p.type === 'data-error') && !parts?.some((p) => p.type === 'data-error'),
    translations: parts?.filter((part) => part.type === 'data-translation'),
    parts: unchanged ? undefined : parts?.map(partInput).filter(Boolean),
    contextBoundary: parts?.some((p) => p.type === 'data-clear'),
    attachments: unchanged ? undefined : parts && (await resolveAttachments(parts))
  }
}

type Deletion = DeleteMessageResponse & { topicId: string }

export function install(bridge: Bridge) {
  const tree = (topicId: string) => request<RawTree>({ kind: 'tree', topicId })
  bridge.ready(() => {
    // A closed search panel cannot revalidate cached results when an item is renamed, archived or restored.
    window.api.dataApi.onDataChanged((effects) => {
      const paths = effects
        .map(({ endpoint }) => endpoint)
        .filter((path) => path === '/search/contents' || path === '/search/entities')
      if (paths.length) void invalidate((key) => Array.isArray(key) && paths.includes(key[0]), undefined)
    })
  })

  async function changed(topicId: string, ids: string[], membership = true) {
    messagesChanged(bridge, topicId, ids, membership)
    await refreshProjection(topicId, ids)
  }

  async function mutate(kind: string, args: Record<string, unknown>) {
    const row = await request<RustMessage>({ kind, ...args })
    await changed(row.topicId, [row.id], kind !== 'update')
    return (await author(row.topicId)).project(row)
  }

  async function remove(kind: string, args: Record<string, unknown>) {
    const { topicId, ...result } = await request<Deletion>({ kind, ...args })
    await changed(topicId, [...result.deletedIds, ...(result.reparentedIds ?? [])])
    return result
  }

  bridge.data(
    /^\/topics\/([^/]+)\/(tree|path|messages)$/,
    async ({ method, params = {}, body }, [, topicId, resource]) => {
      if (method === 'GET') {
        if (resource === 'tree') return treeResponse(topicId, await tree(topicId))
        if (resource === 'path') return getPath(topicId, params.nodeId)
        return getPage(topicId, params)
      }
      if (resource === 'messages') {
        if (method === 'POST') return mutate('create', { topicId, input: await editInput(topicId, body) })
        if (method === 'DELETE') return remove('clear', { topicId })
      }
      throw new Error('不支持此话题操作')
    }
  )

  bridge.data(
    /^\/messages\/([^/]+)(?:\/(branches|branch|siblings|reply-group))?$/,
    async ({ method, params = {}, body }, [, id, action]) => {
      if (method === 'GET' && !action) return getMessage(id)
      if (method === 'PATCH' && !action) {
        const row = await request<RustMessage>({ kind: 'one', id })
        return mutate('update', { id, input: await editInput(row.topicId, body, row) })
      }
      if (method === 'POST') {
        if (action === 'branches') return mutate('reserve', { id, activate: body?.activate !== false })
        if (action === 'siblings') {
          const row = await request<RustMessage>({ kind: 'one', id })
          return mutate('sibling', { id, input: await editInput(row.topicId, { data: body }) })
        }
      }
      if (method === 'DELETE') {
        if (action === 'branch' || (!action && params.awaitingInputOnly)) {
          const topicId = action ? params.topicId : (await request<RustMessage>({ kind: 'one', id })).topicId
          const range = action ? branchRange(await tree(topicId), id) : { rangeIds: [id], awaitingInputOnly: true }
          await invoke('branch_action', { topicId, messageId: id, action: { kind: 'delete', ...range } })
          await changed(topicId, range.rangeIds)
          return { deletedIds: range.rangeIds, newActiveNodeId: (await getTopic(topicId)).activeNodeId ?? null }
        }
        if (!action || action === 'reply-group') {
          return remove('delete', {
            id,
            group: action === 'reply-group',
            cascade: !action && params.cascade === true,
            clear: params.activeNodeStrategy === 'clear'
          })
        }
      }
      throw new Error('不支持此消息操作')
    }
  )
  bridge.data(/^\/search\/(entities|contents)$/, search)
  bridge.data(/^\/ai-usage-records(?:\/(local|stats|timeline))?$/, usage)
}
