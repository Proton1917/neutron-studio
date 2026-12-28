import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

import type {
  MessageProjectionUpdate,
  MessageProjectionView,
  ProjectedExecution,
  ProjectionTarget,
  TopicProjectionState
} from '@shared/ai/messageProjection'
import type { ActiveExecution, TopicStatusSnapshotEntry } from '@shared/ai/transport'
import type { CherryUIMessage } from '@shared/data/types/message'

import { AnswerFeed, type AnswerFrame } from '../../src/answerFeed'
import { isActive, type Message } from '../../src/types'
import type { Bridge } from '../contract'
import { finishTemporaryRun, retainTemporaryRun } from '../library/state'
import { emitToolProgress } from '../mcp/approval'
import { author, messagesChanged } from '../messages'
import { onAnswer } from '../notifications'
import { setSharedCache } from '../preferences/cache'
import { type ProjectionOptions, toStatus, toUIMessage } from '../projection'
import { toModelId } from '../providers/identity'

type Subscription = { target: ProjectionTarget; subscriptionId: string }
type Row = { raw: Message; ui: CherryUIMessage; execution: ProjectedExecution }
type View = MessageProjectionView<TopicProjectionState>
type Update = MessageProjectionUpdate<TopicProjectionState>

// Only live topics survive renderer unmounts. History remains owned by the messages DataApi.
const topics = new Map<string, Topic>()
let attempt = 0
let bridge: Bridge

function topic(id: string) {
  let entry = topics.get(id)
  if (!entry) {
    entry = new Topic(id)
    topics.set(id, entry)
  }
  return entry
}

export function activeMessages(topicId: string): Message[] {
  return [...(topics.get(topicId)?.rows.values() ?? [])].map((row) => row.raw).filter(isActive)
}

function identity({ executionId, attemptId, anchorMessageId }: ActiveExecution): ActiveExecution {
  return { executionId, attemptId, anchorMessageId }
}

function streamStatus(rows: Row[], active: Row[], waiting: Row[]): TopicStatusSnapshotEntry['status'] {
  if (waiting.length) return 'awaiting-approval'
  if (active.length) return active.some((row) => row.raw.segments.length) ? 'streaming' : 'pending'
  if (rows.some((row) => row.execution.status === 'error')) return 'error'
  return rows.some((row) => row.execution.status === 'paused') ? 'aborted' : 'done'
}

export function activeExecutions(topicId: string): ActiveExecution[] {
  return [...(topics.get(topicId)?.rows.values() ?? [])]
    .filter((row) => isActive(row.raw))
    .map((row) => identity(row.execution))
}

// A fast reply may already be newer than the reservation read inside chat_send.
export function receiveReservations(id: string, rows: Message[], assistant: ProjectionOptions['assistant']) {
  const projection = topic(id)
  projection.assistant = assistant
  for (const row of rows) {
    if (row.role === 'assistant' && isActive(row)) projection.receive(row)
  }
  projection.release()
}

export function refreshProjection(topicId: string, changedIds?: string[]): Promise<void> {
  if (changedIds && !topics.has(topicId)) return Promise.resolve()
  return topic(topicId).refresh(changedIds)
}

class Topic {
  readonly rows = new Map<string, Row>()
  readonly listeners = new Map<string, boolean>()
  private feed = new AnswerFeed()
  private revision = 0
  private load = 0
  private turnId?: string
  private completedAt?: number
  assistant?: ProjectionOptions['assistant']

  constructor(readonly id: string) {}

  private state(): TopicProjectionState {
    return { kind: 'topic', topicId: this.id, executions: [...this.rows.values()].map((row) => row.execution) }
  }

  snapshot(): View {
    return { ...this.state(), revision: this.revision, messages: [...this.rows.values()].map((row) => row.ui) }
  }

  private emit(update: Update) {
    this.revision = update.revision
    for (const [subscriptionId, ready] of this.listeners) {
      if (ready) bridge.emit('ai.projection.changed', { subscriptionId, update })
    }
  }

  private structural(row?: Row) {
    this.emit({
      ...this.state(),
      revision: this.revision + 1,
      order: [...this.rows.keys()],
      patches: row ? [{ type: 'message', message: row.ui }] : []
    })
  }

  private status() {
    const rows = [...this.rows.values()]
    const active = rows.filter((row) => isActive(row.raw))
    const waiting = active.filter((row) => row.raw.status === 'approval')
    const status = streamStatus(rows, active, waiting)
    if (status === 'done') this.completedAt = Date.now()
    const state: TopicStatusSnapshotEntry = {
      status,
      turnId: this.turnId,
      lastCompletedAt: this.completedAt,
      activeExecutions: active.map((row) => identity(row.execution)),
      awaitingApprovalAnchors: waiting.map((row) => identity(row.execution))
    }
    setSharedCache(`topic.stream.statuses.${this.id}`, state)
    return active.length === 0
  }

  private append(row: Row, raw: Message, delta: string): boolean {
    const last = row.ui.parts.at(-1)
    const partId = row.ui.partIds?.at(-1)
    if (!partId || (last?.type !== 'text' && last?.type !== 'reasoning') || last.state !== 'streaming') return false
    const parts = row.ui.parts.slice()
    parts[parts.length - 1] = { ...last, text: last.text + delta }
    row.raw = raw
    row.ui = { ...row.ui, parts }
    this.emit({
      kind: 'topic',
      type: 'parts',
      revision: this.revision + 1,
      patches: [{ type: 'part-append', partId, text: delta }]
    })
    return true
  }

  receive(frame: AnswerFrame) {
    const old = this.rows.get(frame.id)
    if (
      old &&
      (frame.revision < old.raw.revision || (frame.revision === old.raw.revision && frame.sequence <= old.raw.sequence))
    )
      return
    let raw = this.feed.receive(frame)
    if (!raw) return this.release()
    // A peer can be added after launch. Older in-flight frames don't yet carry the new group.
    if (!raw.groupId && old?.raw.groupId) raw = { ...raw, groupId: old.raw.groupId }
    if ('delta' in frame && old && this.append(old, raw, frame.delta)) return

    // Rust changes its HTTP attempt on each tool round. The renderer follows one whole generation.
    const continuing = old && isActive(old.raw)
    if (!continuing && !activeMessages(this.id).length) {
      this.rows.clear()
      this.turnId = raw.attemptId
    }
    const status = toStatus(raw.status)
    const execution: ProjectedExecution = {
      executionId: raw.model ? toModelId(raw.model) : `runtime:${raw.id}`,
      attemptId: continuing ? old.execution.attemptId : ++attempt,
      messageId: raw.id,
      anchorMessageId: raw.id,
      userMessageId: raw.parentId ?? undefined,
      ...(status === 'pending'
        ? { status: 'active' }
        : {
            status: status === 'success' ? 'done' : status,
            savedMessageId: raw.id
          })
    }
    const row = { raw, execution, ui: toUIMessage(raw, { assistant: this.assistant }) }
    this.rows.set(raw.id, row)
    const finished = !isActive(raw)
    if (!finished && !continuing) retainTemporaryRun(this.id, raw.model ? toModelId(raw.model) : undefined)
    const started = !old?.raw.segments.length && raw.segments.length > 0
    const isTopicDone = (finished || started || old?.raw.status !== raw.status) && this.status()
    this.structural(row)
    emitToolProgress(bridge, raw)
    for (const part of raw.segments) {
      if (part.kind !== 'tool' || part.status !== 'running' || !part.progress?.startsWith('web-fallback:')) continue
      if (part.call.name !== 'web_search' && part.call.name !== 'web_fetch') continue
      const [, primaryProviderId, fallbackProviderId, capability] = part.progress.split(':')
      bridge.emit('web_search.fallback', { primaryProviderId, fallbackProviderId, capability })
    }
    if (finished || raw.status === 'approval') void onAnswer(raw, isTopicDone, this.turnId)
    if (!finished) return

    messagesChanged(bridge, this.id, [raw.id])
    const terminal = {
      topicId: this.id,
      ...identity(execution),
      userMessageId: execution.userMessageId,
      isTopicDone,
      topicAttemptWatermark: Math.max(...[...this.rows.values()].map((r) => r.execution.attemptId))
    }
    if (status === 'error') {
      const error = { name: 'Error', message: raw.error ?? raw.finishReason ?? '生成失败', stack: null }
      bridge.emit('ai.stream.error', { ...terminal, error })
    } else bridge.emit('ai.stream.done', { ...terminal, status })
    if (isTopicDone) finishTemporaryRun(this.id)
    this.release()
  }

  async refresh(changedIds: string[] = []) {
    const generation = ++this.load
    const invalidated = changedIds.map((id) => this.rows.get(id))
    const active = activeMessages(this.id)
    const [rows, { assistant }] = await Promise.all([
      invoke<Message[]>('messages', { topicId: this.id, activeOnly: true }),
      author(this.id)
    ])
    if (generation !== this.load || topics.get(this.id) !== this) return
    // If the listener missed a terminal frame, recover just that row from the committed branch.
    const missing = active.filter(
      (item) => this.rows.get(item.id)?.raw === item && !rows.some((row) => row.id === item.id)
    )
    if (missing.length) {
      const saved = await Promise.all(
        missing.map(({ id }) => invoke<Message>('message_data', { request: { kind: 'one', id } }))
      )
      if (generation !== this.load || topics.get(this.id) !== this) return
      rows.push(...saved)
    }
    this.assistant = assistant
    for (const raw of rows) {
      if (raw.role !== 'assistant' || raw.topicId !== this.id) continue
      const old = this.rows.get(raw.id)
      if (old && !old.raw.groupId && raw.groupId) {
        old.raw = { ...old.raw, groupId: raw.groupId }
        old.ui = toUIMessage(old.raw, { assistant })
        this.structural(old)
      }
      if (isActive(raw) || old?.execution.status === 'active') this.receive(raw)
    }
    let removed = false
    for (const row of invalidated) {
      if (row && !isActive(row.raw) && this.rows.get(row.raw.id) === row) {
        this.rows.delete(row.raw.id)
        removed = true
      }
    }
    if (removed) this.structural()
    // A first native event can precede the metadata lookup, even a whole short reply.
    if (assistant) {
      for (const row of this.rows.values()) {
        if (!row.ui.metadata?.messageSnapshot) {
          row.ui = toUIMessage(row.raw, { assistant })
          this.structural(row)
        }
      }
    }
    this.release()
  }

  release() {
    if (!this.listeners.size && !activeMessages(this.id).length && topics.get(this.id) === this) topics.delete(this.id)
  }
}

export function install(target: Bridge) {
  bridge = target
  bridge.ready(async () => {
    const target = document.documentElement.dataset.rsWindow === 'quick' ? 'quick' : 'main'
    await listen<AnswerFrame>('answer', ({ payload }) => topic(payload.topicId).receive(payload), { target })
  })
  bridge.rpc('ai.projection.attach', async ({ target, subscriptionId }: Subscription) => {
    const entry = topic(target.topicId)
    // The baseline incorporates concurrent events. Only later edits belong in this subscription's queue.
    entry.listeners.set(subscriptionId, false)
    try {
      await entry.refresh()
      if (entry.listeners.has(subscriptionId)) entry.listeners.set(subscriptionId, true)
      return entry.snapshot()
    } catch (error) {
      entry.listeners.delete(subscriptionId)
      entry.release()
      throw error
    }
  })
  bridge.rpc('ai.projection.detach', ({ target, subscriptionId }: Subscription) => {
    const entry = topics.get(target.topicId)
    entry?.listeners.delete(subscriptionId)
    entry?.release()
  })
}
