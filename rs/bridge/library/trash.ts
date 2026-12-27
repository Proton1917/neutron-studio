import type { Bridge } from '../contract'
import { otherArchives, purgeExtra } from './archives'
import { changed } from './relations'
import { type Catalog, type Edit, requireRow, assistantMeta, topicMeta, iso, save, snapshot, serialized } from './state'

interface TrashChange {
  topicIds?: string[]
  assistantIds?: string[]
  permanent?: boolean
  archived?: boolean
}

export async function remove(
  bridge: Bridge,
  db: Catalog,
  { topicIds = [], assistantIds = [], permanent = false, archived = false }: TrashChange
) {
  const edits: Edit[] = []
  const updates: Record<string, unknown> = {}
  const deletions: string[] = []
  const deletedAt = iso()
  const topics = new Set(topicIds)
  const assistants = new Set(assistantIds)
  for (const id of topics) {
    const topic = requireRow(db.topics, id, archived)
    if (permanent) {
      edits.push({ op: 'deleteTopic', id, archived })
      deletions.push('topic:' + id)
    } else {
      edits.push({ op: 'setArchived', id, archived: true })
      updates['topic:' + id] = { ...topicMeta(topic), deletedAt, updatedAt: deletedAt }
    }
  }
  for (const id of assistants) {
    const assistant = requireRow(db.assistants, id, archived)
    deletions.push('binding:assistant:' + id)
    if (permanent) {
      edits.push({ op: 'deleteAssistant', id, archived })
      deletions.push('assistant:' + id)
    } else updates['assistant:' + id] = { ...assistantMeta(assistant), deletedAt, groupId: null, updatedAt: deletedAt }
  }
  const purged = (type: string, id: string) =>
    type === 'topic' ? topics.has(id) : type === 'assistant' && assistants.has(id)
  for (const pin of db.pins) if (purged(pin.entityType, pin.entityId)) deletions.push('pin:' + pin.id)
  for (const tag of db.tags) {
    const entities = tag.entities.filter((e) => !purged(e.entityType, e.entityId))
    if (entities.length !== tag.entities.length) updates['tag:' + tag.id] = { ...tag, entities }
  }
  await save({ edits, updates, deletions })
  changed(
    bridge,
    [...topics, ...db.topics.filter((t) => t.assistantId && assistants.has(t.assistantId)).map((t) => t.id)],
    [...assistants]
  )
  bridge.changed([
    { endpoint: '/archives', kind: 'membership' },
    { endpoint: '/pins', kind: 'membership' },
    { endpoint: '/tags/entities/:entityType/:entityId', kind: 'membership' }
  ])
  if (topics.size && permanent) {
    bridge.emit('trash.topics.purged', { topicIds: [...topics] })
    const { purgeTopics } = await import('../notifications')
    await purgeTopics([...topics])
  }
  return { deletedIds: [...topics], deletedCount: topics.size }
}

export function installTrash(bridge: Bridge) {
  for (const action of ['archive', 'delete_permanently']) {
    const permanent = action === 'delete_permanently'
    bridge.rpc('trash.topic.' + action, ({ topicIds }) =>
      serialized(async () => {
        if (!Array.isArray(topicIds) || !topicIds.length) throw new Error('请选择话题')
        return remove(bridge, await snapshot(), { topicIds, permanent })
      })
    )
    bridge.rpc('trash.assistant.' + action, ({ assistantId, deleteTopics }) =>
      serialized(async () => {
        const db = await snapshot()
        const topicIds = deleteTopics
          ? db.topics.filter((t) => t.assistantId === assistantId && !t.deletedAt).map((t) => t.id)
          : []
        const deleted = await remove(bridge, db, { assistantIds: [assistantId], topicIds, permanent })
        return { deleted: true, deletedTopicIds: deleteTopics ? deleted.deletedIds : undefined }
      })
    )
  }
  bridge.rpc('trash.assistant_topics.archive', ({ assistantId }) =>
    serialized(async () => {
      const db = await snapshot()
      requireRow(db.assistants, assistantId)
      return remove(bridge, db, {
        topicIds: db.topics.filter((t) => t.assistantId === assistantId && !t.deletedAt).map((t) => t.id)
      })
    })
  )
  bridge.rpc('trash.purge_now', () =>
    serialized(async () => {
      const db = await snapshot()
      const assistantIds = db.assistants.filter((a) => a.deletedAt).map((a) => a.id)
      const topicIds = db.topics.filter((t) => t.deletedAt).map((t) => t.id)
      const external = await otherArchives()
      await remove(bridge, db, { topicIds, assistantIds, permanent: true, archived: true })
      const extra = await purgeExtra(external)
      return { status: 'completed', ...extra, deletedCount: assistantIds.length + topicIds.length + extra.deletedCount }
    })
  )
}
