import { invoke } from '@tauri-apps/api/core'
import { omit } from 'es-toolkit'

import { DataApiErrorFactory } from '@shared/data/api/errors'
import type { OrderRequest } from '@shared/data/api/schemas/_endpointHelpers'
import { DEFAULT_ASSISTANT_SEED } from '@shared/data/presets/defaultAssistant'
import type { Assistant } from '@shared/data/types/assistant'
import type { Group } from '@shared/data/types/group'
import type { UniqueModelId } from '@shared/data/types/model'
import type { Pin } from '@shared/data/types/pin'
import type { Prompt } from '@shared/data/types/prompt'
import type { Tag } from '@shared/data/types/tag'
import type { Topic } from '@shared/data/types/topic'
import { plainConversationTitle } from '@shared/utils/conversationTitle'

import {
  generateOrderKeyBetween,
  generateOrderKeySequenceBetween
} from '../../../src/main/data/services/utils/orderKey'
import type { Assistant as RowAssistant, Topic as RowTopic } from '../../src/types'

type AssistantMeta = Omit<Assistant, 'id' | 'name' | 'prompt' | 'createdAt' | 'modelName'>
export type TopicMeta = Omit<Topic, 'id' | 'name' | 'assistantId' | 'activeNodeId' | 'lastActivityAt'>
export type Binding = Pick<Pin, 'entityType' | 'entityId'>
export type BoundTag = Tag & { entities: Binding[] }
interface Index {
  assistants: RowAssistant[]
  topics: RowTopic[]
  records?: Metadata
  revision: number
  unchanged: boolean
}
export interface Catalog {
  assistants: Assistant[]
  topics: Topic[]
  pins: Pin[]
  groups: Group[]
  tags: BoundTag[]
  prompts: Prompt[]
  bindings: Record<string, string[]>
}
export type Edit =
  | ({ op: 'createAssistant' | 'updateAssistant' } & Pick<Assistant, 'id' | 'name' | 'prompt'>)
  | { op: 'createTopic'; id: string; assistantId?: string; name: string; createdAt: number }
  | { op: 'updateTopic'; id: string; assistantId?: string; name?: string }
  | { op: 'deleteAssistant' | 'setArchived' | 'deleteTopic'; id: string; archived: boolean }
  | { op: 'duplicateTopic'; id: string; sourceId: string; nodeId: string; name?: string }
  | { op: 'activeNode'; id: string; nodeId: string }

export interface Changes {
  edits?: Edit[]
  updates?: Record<string, unknown>
  deletions?: string[]
}

export const iso = (stamp = Date.now()) => new Date(stamp).toISOString()
export const compare = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)
export const ordered = (a: { orderKey: string }, b: { orderKey: string }) => compare(a.orderKey, b.orderKey)
export const temporary = new Map<string, TopicMeta>()
// Closing the panel can precede delivery of the final cancellation frame.
const runningTemporary = new Set<string>()
export const isTemporary = (id: string) => temporary.has(id) || runningTemporary.has(id)

export function retainTemporaryRun(id: string, modelId?: UniqueModelId) {
  const meta = temporary.get(id)
  if (!meta) return
  runningTemporary.add(id)
  if (modelId) meta.modelId = modelId
}

export function finishTemporaryRun(id: string) {
  runningTemporary.delete(id)
}

export function requireRow<T extends { id: string; deletedAt?: string }>(rows: T[], id: string, archived = false): T {
  const row = rows.find((r) => r.id === id && Boolean(r.deletedAt) === archived)
  if (!row) throw DataApiErrorFactory.notFound('Record', id)
  return row
}

export function assistantMeta(row: Assistant): AssistantMeta {
  return omit(row, ['id', 'name', 'prompt', 'createdAt', 'modelName'])
}

export function topicMeta(row: Topic): TopicMeta {
  return omit(row, ['id', 'name', 'assistantId', 'activeNodeId', 'lastActivityAt'])
}

export function projectTopic(row: RowTopic, meta: TopicMeta): Topic {
  const activity = iso(row.updatedAt)
  const name = meta.isNameManuallyEdited ? row.title : plainConversationTitle(row.title)
  return {
    ...meta,
    id: row.id,
    name,
    assistantId: row.assistantId === '__unlinked__' ? undefined : row.assistantId,
    activeNodeId: row.activeLeafId ?? undefined,
    lastActivityAt: activity,
    updatedAt: activity > meta.updatedAt ? activity : meta.updatedAt,
    deletedAt: row.archived ? (meta.deletedAt ?? activity) : undefined
  }
}

type Metadata = Record<string, unknown>
function collection<T>(records: Metadata, prefix: string): T[] {
  return Object.entries(records)
    .filter(([k]) => k.startsWith(prefix + ':'))
    .map(([, v]) => v as T)
}

function missingKeys(records: Metadata, rows: { id: string }[], kind: 'assistant' | 'topic') {
  const missing: string[] = []
  let edge: string | null = null
  for (const { id } of rows) {
    const item = records[kind + ':' + id] as { orderKey: string } | undefined
    if (!item?.orderKey) missing.push(id)
    else if (!edge || (kind === 'topic' ? item.orderKey < edge : item.orderKey > edge)) edge = item.orderKey
  }
  const keys = generateOrderKeySequenceBetween(
    kind === 'assistant' ? edge : null,
    kind === 'topic' ? edge : null,
    missing.length
  )
  return new Map(missing.map((id, i) => [id, keys[i]]))
}

export async function save(patch: Changes) {
  const prior = cached
  const delta = await invoke<[number, RowTopic] | null>('library_change', {
    change: { kind: 'bridge', patch },
    revision: prior?.revision
  })
  if (!prior || prior !== cached || !delta) return
  const [revision, row] = delta
  const index = prior.result.topics.findIndex((t) => t.id === row.id)
  const meta = patch.updates?.['topic:' + row.id] as TopicMeta | undefined
  if (index < 0 || !meta) return
  const topics = prior.result.topics.slice()
  topics[index] = projectTopic(row, meta)
  cached = { revision, result: { ...prior.result, topics } }
}

function project(rows: Index, seedModel?: UniqueModelId) {
  const records = rows.records ?? {}
  const seed: Metadata = {}
  const assistants = rows.assistants.filter((a) => a.id !== '__unlinked__')
  const aKeys = missingKeys(records, assistants, 'assistant')
  const tKeys = missingKeys(records, rows.topics, 'topic')
  const result = {
    assistants: assistants.map((a): Assistant => {
      const key = 'assistant:' + a.id
      const saved = records[key] as AssistantMeta | undefined
      const dto: Assistant = {
        ...DEFAULT_ASSISTANT_SEED,
        groupId: null,
        mcpServerIds: [],
        knowledgeBaseIds: [],
        orderKey: aKeys.get(a.id)!,
        updatedAt: iso(a.createdAt),
        modelId: seedModel ?? null,
        ...saved,
        ...a,
        settings: { ...DEFAULT_ASSISTANT_SEED.settings, ...saved?.settings },
        createdAt: iso(a.createdAt),
        modelName: null
      }
      if (!saved?.orderKey) seed[key] = assistantMeta(dto)
      return dto
    }),
    topics: rows.topics.map((t) => {
      const key = 'topic:' + t.id
      const saved = records[key] as TopicMeta | undefined
      const owner = records['assistant:' + t.assistantId] as AssistantMeta | undefined
      const meta: TopicMeta = {
        orderKey: tKeys.get(t.id)!,
        createdAt: iso(t.updatedAt),
        updatedAt: iso(t.updatedAt),
        isNameManuallyEdited: false,
        modelId: saved?.orderKey ? saved.modelId : (owner?.modelId ?? seedModel),
        ...saved
      }
      if (!saved?.orderKey) seed[key] = meta
      return projectTopic(t, meta)
    }),
    prompts: collection<Prompt>(records, 'prompt').sort(ordered),
    bindings: Object.fromEntries(
      Object.entries(records)
        .filter(([k]) => k.startsWith('binding:'))
        .map(([k, v]) => [k.slice(8), v as string[]])
    ),
    groups: collection<Group>(records, 'group').sort(ordered),
    pins: collection<Pin>(records, 'pin').sort(ordered),
    tags: collection<BoundTag>(records, 'tag').sort((a, b) => compare(a.name, b.name))
  }
  return { result, seed }
}

let cached: { revision: number; result: Catalog } | undefined

// An old RS library has no manual order or creation timestamp on topics. Seed them exactly once.
export async function readCatalog(seedModel?: UniqueModelId): Promise<Catalog> {
  const previous = seedModel ? undefined : cached
  const rows = await invoke<Index>('library_index', { revision: previous?.revision })
  let catalog: Catalog
  if (previous && rows.unchanged) {
    catalog = previous.result
  } else {
    const { result, seed } = project(rows, seedModel)
    if (seedModel && Object.keys(seed).length) await save({ updates: seed })
    cached = { revision: rows.revision, result }
    catalog = result
  }
  return catalog
}

export async function snapshot(seedModel?: UniqueModelId): Promise<Catalog> {
  // Reordering and prompt edits work on a private copy until SQLite accepts the transaction.
  const db = await readCatalog(seedModel)
  return {
    topics: db.topics.map((t) => ({ ...t })),
    assistants: db.assistants.map((a) => ({
      ...a,
      settings: { ...a.settings, customParameters: a.settings.customParameters.map((p) => ({ ...p })) },
      mcpServerIds: [...a.mcpServerIds],
      knowledgeBaseIds: [...a.knowledgeBaseIds]
    })),
    pins: db.pins.map((p) => ({ ...p })),
    groups: db.groups.map((g) => ({ ...g })),
    prompts: db.prompts.map((p) => ({ ...p })),
    tags: db.tags.map((t) => ({ ...t, entities: t.entities.map((e) => ({ ...e })) })),
    bindings: Object.fromEntries(Object.entries(db.bindings).map(([key, ids]) => [key, [...ids]]))
  }
}

// Coalesce callers from the same synchronous refresh, never a later checkpoint or clock event.
const currentReads = new Map<string, Promise<Catalog>>()
export function lookup(ids: { topicId: string } | { assistantId: string }): Promise<Catalog> {
  const key = 'topicId' in ids ? 'topic:' + ids.topicId : 'assistant:' + ids.assistantId
  const current = currentReads.get(key)
  if (current) return current
  const result = invoke<Index>('library_index', ids).then((rows) => project(rows).result)
  currentReads.set(key, result)
  queueMicrotask(() => currentReads.delete(key))
  return result
}

let tail: Promise<unknown> = Promise.resolve()
export function serialized<T>(body: () => Promise<T>): Promise<T> {
  const result = tail.then(body)
  tail = result.then(
    () => undefined,
    () => undefined
  )
  return result
}

export async function getAssistant(id: string): Promise<Assistant> {
  return requireRow((await lookup({ assistantId: id })).assistants, id)
}

export async function getTopicContext(id: string) {
  const meta = temporary.get(id)
  let topic: Topic
  let owners: Assistant[]
  if (meta) {
    topic = projectTopic(await invoke<RowTopic>('temporary_topic', { action: { kind: 'get', id } }), meta)
    owners = topic.assistantId ? (await lookup({ assistantId: topic.assistantId })).assistants : []
  } else {
    const data = await lookup({ topicId: id })
    topic = requireRow(data.topics, id)
    owners = data.assistants
  }
  const assistant = owners.find((a) => a.id === topic.assistantId && !a.deletedAt)
  return { topic, assistant }
}

export async function getTopic(id: string): Promise<Topic> {
  const { topic, assistant } = await getTopicContext(id)
  return topic.assistantId && !assistant ? { ...topic, assistantId: undefined } : topic
}

type Ordered = { id: string; orderKey: string }
export function position(rows: Ordered[], anchor: OrderRequest, id?: string): string {
  const items = rows.filter((row) => row.id !== id).sort(ordered)
  let index: number
  if ('position' in anchor) index = anchor.position === 'first' ? 0 : items.length
  else {
    const target = 'before' in anchor ? anchor.before : anchor.after
    index = items.findIndex((r) => r.id === target)
    if (index === -1) throw new Error('目标位置已变更，请重新选择')
    if ('after' in anchor) index++
  }
  return generateOrderKeyBetween(items[index - 1]?.orderKey ?? null, items[index]?.orderKey ?? null)
}
