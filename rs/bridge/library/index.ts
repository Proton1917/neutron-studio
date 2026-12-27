import { invoke } from '@tauri-apps/api/core'

import { ARTIFACT_LIST_LIMIT, ListArtifactsQuerySchema, type ArtifactEntity } from '@shared/data/api/schemas/artifacts'
import {
  CreateAssistantSchema,
  DuplicateAssistantSchema,
  DeleteAssistantQuerySchema,
  ImportAssistantSchema,
  UpdateAssistantSchema
} from '@shared/data/api/schemas/assistants'
import {
  CreateTopicSchema,
  DeleteTopicQuerySchema,
  DuplicateTopicSchema,
  MoveTopicSchema,
  ReuseOrCreateTopicSchema,
  SetActiveNodeSchema,
  UpdateTopicSchema,
  type CreateTopicDto
} from '@shared/data/api/schemas/topics'
import type { DataRequest } from '@shared/data/api/types'
import { DEFAULT_ASSISTANT_SEED } from '@shared/data/presets/defaultAssistant'
import type { Assistant } from '@shared/data/types/assistant'
import type { UniqueModelId } from '@shared/data/types/model'
import type { Topic } from '@shared/data/types/topic'

import type { Topic as RowTopic } from '../../src/types'
import type { Bridge } from '../contract'
import { getDefaultModelId, listModels } from '../providers'
import { otherArchives } from './archives'
import { installPrompts, preparePhrases } from './prompts'
import { archives, latest, listAssistants, listTopics } from './queries'
import { changed, groupsOrPins, reorder, tags } from './relations'
import {
  type Catalog,
  type Edit,
  assistantMeta,
  compare,
  finishTemporaryRun,
  getTopic,
  getTopicContext,
  lookup,
  iso,
  position,
  projectTopic,
  readCatalog,
  requireRow,
  save,
  serialized,
  snapshot,
  temporary,
  topicMeta
} from './state'
import { installTrash, remove } from './trash'

export { getAssistant, getTopic, getTopicContext, isTemporary } from './state'

async function resolveNames(rows: Assistant[]) {
  if (!rows.some((r) => r.modelId)) return
  const models = new Map((await listModels()).map((m) => [m.id, m.name]))
  for (const r of rows) r.modelName = r.modelId ? (models.get(r.modelId) ?? null) : null
}

async function assistants(bridge: Bridge, db: Catalog, req: DataRequest, id?: string, action?: string) {
  const { method, body } = req
  if (method === 'GET') {
    if (!id) {
      const result = listAssistants(db, req.params)
      await resolveNames(result.items)
      return result
    }
    const row = requireRow(db.assistants, id)
    if (action === 'stats') return invoke('library_stats', { assistantId: id })
    if (action === 'artifacts') {
      const { kind } = ListArtifactsQuerySchema.parse(req.params ?? {})
      const rows = await invoke<ArtifactEntity[]>('library_stats', { assistantId: id, artifacts: true })
      return {
        items: kind && kind !== 'media' ? [] : rows.slice(0, ARTIFACT_LIST_LIMIT),
        counts: { all: rows.length, media: rows.length, page: 0, file: 0 }
      }
    }
    await resolveNames([row])
    return row
  }
  if (id && method === 'DELETE') {
    DeleteAssistantQuerySchema.parse(req.params)
    await remove(bridge, db, { assistantIds: [id], permanent: true, archived: true })
    return { deleted: true }
  }
  const now = iso()
  const updates: Record<string, unknown> = {}
  const edits: Edit[] = []
  let row: Assistant
  const duplicate = action === 'duplicate'
  const importing = req.path === '/assistants:import'
  if (method === 'POST' && (!id || duplicate)) {
    const source = id ? requireRow(db.assistants, id) : undefined
    const { groupName, regularPhrases, ...imported } = importing ? ImportAssistantSchema.parse(body) : {}
    const fields = source
      ? { ...source, ...DuplicateAssistantSchema.parse(body) }
      : CreateAssistantSchema.parse(importing ? imported : body)
    const modelId = fields.modelId !== undefined ? fields.modelId : (await getDefaultModelId()) || null
    let groupId = fields.groupId ?? null
    if (groupName) {
      const groups = db.groups.filter((g) => g.entityType === 'assistant')
      groupId = groups.find((g) => g.name === groupName)?.id ?? null
      if (!groupId) {
        groupId = crypto.randomUUID()
        const group = {
          id: groupId,
          name: groupName,
          entityType: 'assistant' as const,
          orderKey: position(groups, { position: 'last' }),
          createdAt: now,
          updatedAt: now
        }
        updates['group:' + groupId] = group
        db.groups.push(group)
      }
    }
    row = {
      ...DEFAULT_ASSISTANT_SEED,
      ...fields,
      id: crypto.randomUUID(),
      createdAt: now,
      updatedAt: now,
      modelId,
      modelName: null,
      groupId,
      orderKey: position(
        db.assistants.filter((a) => !a.deletedAt),
        { position: 'last' }
      ),
      mcpServerIds: [...new Set(fields.mcpServerIds ?? [])],
      knowledgeBaseIds: [...new Set(fields.knowledgeBaseIds ?? [])]
    }
    edits.push({ op: 'createAssistant', id: row.id, name: row.name, prompt: row.prompt })
    if (source || regularPhrases?.length) Object.assign(updates, preparePhrases(db, row.id, source?.id, regularPhrases))
  } else if (id && method === 'PATCH') {
    const current = requireRow(db.assistants, id)
    const fields = UpdateAssistantSchema.parse(body)
    row = { ...current, ...fields, settings: { ...current.settings, ...fields.settings }, updatedAt: now }
    if (fields.name !== undefined || fields.prompt !== undefined)
      edits.push({ op: 'updateAssistant', id, name: row.name, prompt: row.prompt })
  } else if (id && method === 'POST' && action === 'restore') {
    row = { ...requireRow(db.assistants, id, true), deletedAt: undefined, updatedAt: now }
  } else throw new Error('不支持此项助手操作')
  if (!row.name.trim()) throw new Error('助手名称不能为空')
  if (row.groupId && requireRow(db.groups, row.groupId).entityType !== 'assistant') throw new Error('助手分组无效')
  await resolveNames([row])
  if (body?.modelId && !row.modelName) throw new Error('请选择已配置的模型')
  updates['assistant:' + row.id] = assistantMeta(row)
  await save({ edits, updates })
  changed(bridge, [], [row.id])
  if (importing || duplicate)
    bridge.changed([
      { endpoint: '/groups', kind: 'membership' },
      { endpoint: '/prompts', kind: 'membership' }
    ])
  if (action === 'restore') bridge.changed([{ endpoint: '/archives', kind: 'membership' }])
  return row
}

async function newTopic(db: Catalog, dto: CreateTopicDto, transient = false, reuse = false, except?: string) {
  const assistant = dto.assistantId ? requireRow(db.assistants, dto.assistantId) : null
  const modelId: UniqueModelId | undefined =
    dto.modelId ?? assistant?.modelId ?? ((await getDefaultModelId()) || undefined)
  const active = db.topics.filter((t) => !t.deletedAt)
  if (reuse) {
    const topic = active
      .filter(
        (t) =>
          t.assistantId === dto.assistantId &&
          t.modelId === modelId &&
          t.id !== except &&
          !t.activeNodeId &&
          !t.isNameManuallyEdited &&
          !t.name.trim()
      )
      .sort((a, b) => compare(b.updatedAt, a.updatedAt) || compare(a.id, b.id))[0]
    if (topic) return { topic, created: false }
  }
  const id = crypto.randomUUID()
  const createdAt = Date.now()
  const now = iso(createdAt)
  const meta = {
    modelId,
    orderKey: transient ? '' : position(active, { position: 'first' }),
    createdAt: now,
    updatedAt: now,
    isNameManuallyEdited: false
  }
  const name = dto.name ?? ''
  const fields = { id, assistantId: dto.assistantId, name, createdAt }
  let topic: Topic
  if (transient) {
    const raw = await invoke<RowTopic>('temporary_topic', { action: { kind: 'create', ...fields } })
    temporary.set(id, meta)
    topic = projectTopic(raw, meta)
  } else {
    await save({ edits: [{ op: 'createTopic', ...fields }], updates: { ['topic:' + id]: meta } })
    topic = { id, assistantId: dto.assistantId, name, lastActivityAt: now, ...meta }
  }
  return { topic, created: true }
}

async function topics(bridge: Bridge, db: Catalog, req: DataRequest, id?: string, action?: string) {
  const { method, body } = req
  if (method === 'GET') {
    if (id === 'latest') return latest(db, req.params)
    return listTopics(db, req.params)
  }
  if (method === 'POST' && (!id || id === 'reusable-placeholder')) {
    const reuse = id === 'reusable-placeholder'
    const args = reuse ? ReuseOrCreateTopicSchema.parse(body) : undefined
    const dto = args
      ? { assistantId: args.assistantId ?? undefined, modelId: args.modelId }
      : CreateTopicSchema.parse(body)
    const result = await newTopic(db, dto, false, reuse, args?.excludeTopicId)
    if (result.created) changed(bridge, [result.topic.id])
    return reuse ? result : result.topic
  }
  if (!id) throw new Error('请选择话题')
  if (method === 'DELETE') {
    DeleteTopicQuerySchema.parse(req.params)
    await remove(bridge, db, { topicIds: [id], permanent: true, archived: true })
    return
  }
  const prior = requireRow(db.topics, id, action === 'restore')
  if (method === 'PUT' && action === 'active-node') {
    const { nodeId } = SetActiveNodeSchema.parse(body)
    await save({
      edits: [{ op: 'activeNode', id, nodeId }],
      updates: { ['topic:' + id]: { ...topicMeta(prior), updatedAt: iso() } }
    })
    bridge.changed([
      { endpoint: '/topics/:topicId/messages', kind: 'membership', routeParams: { topicId: id }, entityIds: [nodeId] },
      { endpoint: '/topics/:topicId/tree', routeParams: { topicId: id }, entityIds: [nodeId] },
      { endpoint: '/topics', kind: 'projection', entityIds: [id] },
      { endpoint: '/topics/:id', routeParams: { id }, entityIds: [id] }
    ])
    const { refreshProjection } = await import('../streams')
    await refreshProjection(id)
    return { activeNodeId: nodeId }
  }
  const now = iso()
  const updated: Topic = { ...prior, updatedAt: now }
  const edits: Edit[] = []
  if (method === 'POST' && action === 'duplicate') {
    const fields = DuplicateTopicSchema.parse(body)
    const copy = crypto.randomUUID()
    const extras = {
      ...topicMeta(prior),
      createdAt: now,
      updatedAt: now,
      orderKey: position(
        db.topics.filter((t) => !t.deletedAt),
        { position: 'first' }
      ),
      isNameManuallyEdited: fields.name !== undefined || prior.isNameManuallyEdited
    }
    await save({
      edits: [{ op: 'duplicateTopic', id: copy, sourceId: id, nodeId: fields.nodeId, name: fields.name }],
      updates: { ['topic:' + copy]: extras }
    })
    changed(bridge, [copy])
    return getTopic(copy)
  } else if (method === 'POST' && action === 'restore') {
    updated.deletedAt = undefined
    edits.push({ op: 'setArchived', id, archived: false })
  } else if (method === 'PATCH' && !action) {
    const fields = UpdateTopicSchema.parse(body)
    if (fields.assistantId) requireRow(db.assistants, fields.assistantId)
    if (fields.name !== undefined) updated.name = fields.name
    if (fields.assistantId !== undefined) updated.assistantId = fields.assistantId ?? undefined
    if (fields.modelId !== undefined) updated.modelId = fields.modelId ?? undefined
    updated.isNameManuallyEdited =
      fields.isNameManuallyEdited ?? (fields.name !== undefined || prior.isNameManuallyEdited)
    if (fields.name !== undefined || fields.assistantId !== undefined)
      edits.push({ op: 'updateTopic', id, name: fields.name, assistantId: updated.assistantId })
  } else if (method === 'POST' && action === 'move') {
    const target = body.assistantId
    const { order } = MoveTopicSchema.omit({ assistantId: true }).parse({ order: body.order })
    requireRow(db.assistants, target)
    const anchor = 'before' in order ? order.before : 'after' in order ? order.after : null
    if (anchor && requireRow(db.topics, anchor).assistantId !== target) throw new Error('目标话题不属于该助手')
    updated.assistantId = target
    updated.orderKey = position(
      db.topics.filter((t) => !t.deletedAt),
      order,
      id
    )
    edits.push({ op: 'updateTopic', id, assistantId: target })
  } else throw new Error('不支持此项话题操作')
  await save({ edits, updates: { ['topic:' + updated.id]: topicMeta(updated) } })
  changed(bridge, [updated.id])
  if (action === 'restore') bridge.changed([{ endpoint: '/archives', kind: 'membership' }])
  return updated
}

export function install(bridge: Bridge) {
  bridge.ready(async () => {
    await readCatalog(await getDefaultModelId())
  })
  bridge.data(/^\/(assistants|topics|groups|pins)\/(order:batch|[^/]+\/order)$/, (req, [, bucket, path]) =>
    serialized(async () => {
      if (req.method !== 'PATCH') throw new Error('不支持此项排序操作')
      return reorder(
        bridge,
        await snapshot(),
        bucket as 'assistants' | 'topics' | 'pins' | 'groups',
        path.split('/')[0],
        req.body
      )
    })
  )
  bridge.data(/^\/assistants(?::import|\/([^/]+)(?:\/(duplicate|stats|artifacts|restore))?)?$/, (req, [, id, action]) =>
    serialized(async () =>
      assistants(
        bridge,
        req.method === 'GET' && id ? await lookup({ assistantId: id }) : await snapshot(),
        req,
        id,
        action
      )
    )
  )
  bridge.data(/^\/topics(?:\/([^/]+)(?:\/(move|duplicate|active-node|restore))?)?$/, (req, [, id, action]) =>
    serialized(async () => {
      if (req.method === 'GET' && id && id !== 'latest') return (await getTopicContext(id)).topic
      const db =
        action === 'active-node'
          ? await lookup({ topicId: id })
          : req.method === 'GET'
            ? await readCatalog()
            : await snapshot()
      return topics(bridge, db, req, id, action)
    })
  )
  bridge.data(/^\/(groups|pins)(?:\/([^/]+))?$/, (req, [, bucket, id]) =>
    serialized(async () => groupsOrPins(bridge, await snapshot(), req, bucket as 'pins' | 'groups', id))
  )
  bridge.data(/^\/tags(?:\/([^/]+)(?:\/([^/]+)(?:\/([^/]+))?)?)?$/, (req, [, id, type, entityId]) =>
    serialized(async () => tags(bridge, await snapshot(), req, id, type, entityId))
  )
  bridge.data(/^\/archives$/, (req) =>
    serialized(async () => archives(await readCatalog(), req.params, await otherArchives(req.params?.domain)))
  )
  installTrash(bridge)
  installPrompts(bridge)
  bridge.rpc('ai.temporary_topic.create', (input) =>
    serialized(async () => {
      return (await newTopic(await snapshot(), CreateTopicSchema.parse(input), true)).topic
    })
  )
  for (const kind of ['delete', 'persist']) {
    bridge.rpc('ai.temporary_topic.' + kind, ({ id }) =>
      serialized(async () => {
        const meta = temporary.get(id)
        if (!meta) {
          if (kind === 'delete') return
          throw new Error('临时会话不存在')
        }
        if (kind === 'delete') {
          await invoke('temporary_topic', { action: { kind, id } })
          temporary.delete(id)
          return
        }
        const db = await snapshot()
        const orderKey = position(
          db.topics.filter((t) => !t.deletedAt),
          { position: 'last' }
        )
        await invoke('temporary_topic', { action: { kind, id, extras: { ...meta, orderKey } } })
        temporary.delete(id)
        finishTemporaryRun(id)
        changed(bridge, [id])
        bridge.changed([
          { endpoint: '/ai-usage-records', kind: 'membership' },
          { endpoint: '/ai-usage-records/stats' },
          { endpoint: '/ai-usage-records/timeline' },
          { endpoint: '/assistants/:id/stats' }
        ])
      })
    )
  }
}
