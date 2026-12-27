import { OrderBatchRequestSchema, OrderRequestSchema } from '@shared/data/api/schemas/_endpointHelpers'
import { CreatePromptSchema, UpdatePromptSchema } from '@shared/data/api/schemas/prompts'
import type { Prompt, PromptBindingTarget } from '@shared/data/types/prompt'

import type { Bridge } from '../contract'
import { type Catalog, iso, position, requireRow, save, serialized, snapshot } from './state'

function bound(db: Catalog, key: string) {
  const byId = new Map(db.prompts.map((p) => [p.id, p]))
  return (db.bindings[key] ?? []).map((id) => byId.get(id)).filter((p): p is Prompt => Boolean(p))
}

function targets(db: Catalog, id: string): PromptBindingTarget[] {
  return Object.keys(db.bindings)
    .filter((k) => db.bindings[k].includes(id))
    .map((k) => ({
      type: k.slice(0, k.indexOf(':')) as 'assistant' | 'agent',
      id: k.slice(k.indexOf(':') + 1)
    }))
}

export function preparePhrases(
  db: Catalog,
  id: string,
  source?: string,
  phrases: Pick<Prompt, 'title' | 'content'>[] = []
) {
  const updates: Record<string, unknown> = {}
  const ids = source ? [...(db.bindings['assistant:' + source] ?? [])] : []
  const now = iso()
  for (const part of phrases) {
    const prompt: Prompt = {
      ...part,
      id: crypto.randomUUID(),
      visibility: 'restricted',
      orderKey: position(db.prompts, { position: 'last' }),
      createdAt: now,
      updatedAt: now
    }
    db.prompts.push(prompt)
    ids.push(prompt.id)
    updates['prompt:' + prompt.id] = prompt
  }
  if (ids.length) updates['binding:assistant:' + id] = ids
  return updates
}

function notify(bridge: Bridge) {
  bridge.changed([
    { endpoint: '/prompts', kind: 'membership' },
    { endpoint: '/prompts/:id' },
    { endpoint: '/prompt-bindings', kind: 'membership' },
    { endpoint: '/prompts/:id/bindings', kind: 'membership' },
    { endpoint: '/prompt-bindings/:targetType/:targetId', kind: 'membership' }
  ])
}

function moves(id: string, body: unknown) {
  return id === 'order:batch'
    ? OrderBatchRequestSchema.parse(body).moves
    : [{ id, anchor: OrderRequestSchema.parse(body) }]
}

export function installPrompts(bridge: Bridge) {
  bridge.data(
    /^\/prompts(?:\/([^/]+)(?:\/(order|bindings)(?:\/(assistant)\/([^/]+))?)?)?$/,
    (req, [, id, action, type, target]) =>
      serialized(async () => {
        const db = await snapshot()
        const { method, body } = req
        const updates: Record<string, unknown> = {}
        const deletions: string[] = []
        let result: Prompt | undefined
        if (method === 'GET') {
          if (id) {
            const row = requireRow(db.prompts, id)
            return action === 'bindings' ? targets(db, id) : row
          }
          const q = req.params ?? {}
          const needle = q.search?.trim().toLowerCase()
          const items = q.targetType
            ? [
                ...bound(db, q.targetType + ':' + q.targetId),
                ...(q.includeGlobal ? db.prompts.filter((p) => p.visibility === 'global') : [])
              ]
            : db.prompts
          return items.filter(
            (p) =>
              (!q.visibility || p.visibility === q.visibility) &&
              (!needle || p.content.toLowerCase().includes(needle) || p.title.toLowerCase().includes(needle))
          )
        }
        const now = iso()
        if (!id && method === 'POST') {
          const dto = CreatePromptSchema.parse(body)
          const { bindingTarget, ...fields } = dto
          result = {
            ...fields,
            id: crypto.randomUUID(),
            createdAt: now,
            updatedAt: now,
            orderKey: position(db.prompts, { position: 'last' })
          }
          if (bindingTarget) {
            if (bindingTarget.type !== 'assistant') throw new Error('请选择聊天助手')
            requireRow(db.assistants, bindingTarget.id)
            const key = 'assistant:' + bindingTarget.id
            updates['binding:' + key] = [...(db.bindings[key] ?? []), result.id]
          }
        } else if (method === 'PATCH' && (action === 'order' || id === 'order:batch')) {
          for (const move of moves(id, body)) {
            const p = requireRow(db.prompts, move.id)
            p.orderKey = position(db.prompts, move.anchor, p.id)
            updates['prompt:' + p.id] = p
          }
        } else {
          const p = requireRow(db.prompts, id)
          if (action === 'bindings' && type && target && (method === 'PUT' || method === 'DELETE')) {
            requireRow(db.assistants, target)
            if (p.visibility !== 'restricted') throw new Error('全局提示词无需绑定')
            const key = type + ':' + target
            const ids = new Set(db.bindings[key])
            if (method === 'PUT') ids.add(id)
            else ids.delete(id)
            updates['binding:' + key] = [...ids]
          } else {
            if (method === 'DELETE') deletions.push('prompt:' + id)
            else if (method === 'PATCH') {
              const { expectedBindings, ...fields } = UpdatePromptSchema.parse(body)
              if (fields.visibility === 'global' && p.visibility === 'restricted') {
                const keys = (rows: PromptBindingTarget[]) => rows.map((t) => t.type + ':' + t.id).sort()
                if (JSON.stringify(keys(targets(db, id))) !== JSON.stringify(keys(expectedBindings ?? [])))
                  throw new Error('绑定的助手已更改，请刷新后重试')
              }
              result = { ...p, ...fields, updatedAt: now }
            } else throw new Error('不支持的提示词操作')
            if (!result || result.visibility === 'global') {
              for (const [key, ids] of Object.entries(db.bindings))
                if (ids.includes(id)) updates['binding:' + key] = ids.filter((x) => x !== id)
            }
          }
        }
        if (result) updates['prompt:' + result.id] = result
        await save({ updates, deletions })
        notify(bridge)
        return result
      })
  )
  bridge.data(
    /^\/prompt-bindings(?:\/(assistant)\/([^/]+)(?:\/(order:batch|[^/]+)(?:\/order)?)?)?$/,
    (req, [, type, target, id]) =>
      serialized(async () => {
        const db = await snapshot()
        if (!target)
          return Object.entries(db.bindings).flatMap(([k, ids]) =>
            ids.map((promptId) => ({ promptId, targetType: 'assistant', targetId: k.slice(10) }))
          )
        const key = type + ':' + target
        if (req.method === 'GET') return bound(db, key)
        if (req.method !== 'PATCH' || !id) throw new Error('不支持的提示词操作')
        const ids = [...(db.bindings[key] ?? [])]
        for (const move of moves(id, req.body)) {
          const at = ids.indexOf(move.id)
          if (at < 0) throw new Error('提示词未绑定')
          ids.splice(at, 1)
          const a = move.anchor
          const targetIndex =
            'position' in a
              ? a.position === 'first'
                ? 0
                : ids.length
              : ids.indexOf('before' in a ? a.before : a.after)
          if (targetIndex < 0) throw new Error('目标提示词未绑定')
          ids.splice(targetIndex + Number('after' in a), 0, move.id)
        }
        await save({ updates: { ['binding:' + key]: ids } })
        notify(bridge)
        return undefined
      })
  )
}
