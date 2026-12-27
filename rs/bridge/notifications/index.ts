import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

import { ipcApi } from '@renderer/ipc'
import type { NotificationRecord, NotificationTarget } from '@shared/data/types/notification'
import type { Notification } from '@shared/types/notification'
import { Sequencer } from '@shared/utils/async/Sequencer'
import { redactSecretText, redactSecretTokens } from '@shared/utils/redaction'

import { isActive, type Message } from '../../src/types'
import type { Bridge } from '../contract'
import { isConversationActive } from '../desktop/navigation'
import { getTopic, isTemporary } from '../library/state'
import { approvalId } from '../mcp/approval'
import { entries } from '../messages/usage'
import { getPreference } from '../preferences'
import { read, write } from '../records'
import { History, preview } from './history'

const locales = import.meta.glob<Record<string, string>>('../../../src/main/i18n/locales/*.json', { import: 'default' })
const budgetKeys = ['app.notification.daily_budget.tokens', 'app.notification.daily_budget.threshold'] as const
const budgetUpdates = new Sequencer()
let bridge: Bridge
let history: History
let cycle = ''
let lastBudget = ''
const approvals = new Map<string, string>()

async function labels() {
  const language = (getPreference('app.language') || navigator.language).toLowerCase()
  const dir = '../../../src/main/i18n/locales/'
  const fallback = language.startsWith('zh') ? 'zh-cn' : 'en-us'
  return (locales[dir + language + '.json'] ?? locales[dir + fallback + '.json'])()
}

async function openTopic(conversationId: string, messageId?: string | null) {
  const topic = await getTopic(conversationId)
  if (topic.deletedAt) throw new Error((await labels())['notification.center.target_unavailable'])
  await ipcApi.request('navigation.focus_or_open_conversation', {
    target: { conversationType: 'assistant', conversationId },
    title: topic.name,
    messageId
  })
}

async function activate(id: string) {
  const target = await history.activate(id)
  if (!target) return
  if (target.kind === 'conversation' && target.conversationType === 'assistant') {
    return openTopic(target.conversationId, target.messageId)
  }
  if (target.kind === 'settings')
    return ipcApi.request('navigation.open_route_in_main', { path: '/settings/' + target.tab })
  if (target.kind === 'announcement' || target.kind === 'release') return bridge.emit('notification.open', { id })
  throw new Error((await labels())['notification.center.target_unavailable'])
}

function native(id: string, title: string, body: string, silent = false) {
  return invoke<void>('show_notification', { id, title, body, silent })
}

async function send(input: Notification) {
  if (!getPreference(`app.notification.${input.source}.enabled`)) return
  const id =
    input.actionKey === 'conversation.open' && input.meta?.conversationType === 'assistant'
      ? 'topic:' + input.meta.conversationId
      : 'app:' + input.id
  await native(id, input.title, input.message, input.silent)
}

async function present(record: NotificationRecord, completion = false) {
  const sound = completion && getPreference('app.notification.completion_sound.enabled')
  if (sound) bridge.emit('notification.completion_sound', { id: record.id })
  if (document.hasFocus()) return bridge.emit('notification.present', record)
  if (
    getPreference(
      record.category === 'usage' ? 'app.notification.usage.os.enabled' : 'app.notification.assistant.enabled'
    )
  ) {
    await native(record.id, record.title, record.message, sound)
  }
}

async function checkBudget() {
  const budget = getPreference(budgetKeys[0])
  const threshold = getPreference(budgetKeys[1])
  if (
    !getPreference('app.notification.center.usage.enabled') ||
    !Number.isSafeInteger(budget) ||
    budget <= 0 ||
    !Number.isInteger(threshold) ||
    threshold < 1 ||
    threshold > 100
  )
    return
  const now = new Date()
  const midnight = new Date(now.getFullYear(), now.getMonth(), now.getDate())
  const from = midnight.getTime()
  const to = midnight.setDate(midnight.getDate() + 1) - 1
  const eventKey = `daily-budget:${from}:${cycle}`
  if (lastBudget === eventKey) return
  const data = await invoke<Parameters<typeof entries>[0]>('usage_records', { from, to })
  const total = entries(data).reduce((sum, row) => sum + (row.totalTokens ?? 0), 0)
  if (total < (budget * threshold) / 100) return
  const text = await labels()
  const record = await history.add({
    category: 'usage',
    kind: 'daily-budget',
    eventKey,
    createdAt: Date.now(),
    title: text['notification.center.budget_title'],
    message: text['notification.center.budget_message']
      .replace('{{percent}}', String(Math.round((100 * total) / budget)))
      .replace('{{used}}', total / 1000 + 'k')
      .replace('{{budget}}', budget / 1000 + 'k'),
    target: { kind: 'settings', tab: 'usage' }
  })
  lastBudget = eventKey
  if (record) await present(record)
}

async function conversation(row: Message, done: boolean, turnId: string) {
  const { topicId, status } = row
  const approval = status === 'approval'
  const complete = status === 'complete'
  if (!approval && ((complete && !done) || !getPreference('app.notification.center.system.enabled'))) return
  const active = await isConversationActive(topicId)
  if (active && (approval || complete)) return
  const [topic, text] = await Promise.all([getTopic(topicId), labels()])
  const title = text[approval ? 'notification.action_required.assistant' : 'notification.completion.assistant']
  const name = topic.name.trim() || title
  const target = { conversationType: 'assistant', conversationId: topicId } as const
  if (approval) {
    const part = row.segments.find((segment) => segment.kind === 'tool' && segment.status === 'pending')
    if (part?.kind !== 'tool') return
    const id = approvalId(row.id, part.call.id)
    if (approvals.get(row.id) === id) return
    approvals.set(row.id, id)
    const prompt = {
      id: 'approval-request:' + id,
      kind: 'approval-request',
      type: 'warning',
      source: 'assistant',
      title,
      conversationName: name,
      message: name,
      timestamp: Date.now(),
      actionKey: 'conversation.open',
      meta: target
    } as const
    if (document.hasFocus()) bridge.emit('notification.conversation', prompt)
    else await send(prompt)
    return
  }
  const outcome = status === 'stopped' ? 'cancelled' : status === 'error' ? 'failed' : 'interrupted'
  const details: NotificationTarget = { kind: 'conversation', ...target, messageId: row.id }
  if (!complete) {
    const errorSummary = row.error
      ? Array.from(redactSecretTokens(redactSecretText(row.error)))
          .slice(0, 500)
          .join('')
      : undefined
    details.result = { status: outcome, source: 'assistant', name, errorSummary }
  }
  const recordOnly = active || status === 'stopped'
  const record = await history.add(
    {
      eventKey: complete ? 'task-completion:' + topicId + ':' + turnId : 'task-result:' + row.id + ':' + row.attemptId,
      category: 'system',
      kind: complete ? 'task-completion' : 'task-result',
      title: complete ? title : text['notification.result.' + outcome],
      message: details.result?.errorSummary ? name + '：' + details.result.errorSummary : name,
      createdAt: Date.now(),
      target: details
    },
    recordOnly
  )
  if (record && !recordOnly) await present(await preview(record, row), complete)
}

export async function onAnswer(row: Message, isTopicDone = true, turnId = row.attemptId) {
  if (!history || row.role !== 'assistant' || isTemporary(row.topicId)) return
  if (row.status !== 'approval') {
    approvals.delete(row.id)
    if (isActive(row)) return
  }
  await Promise.all([
    row.status !== 'approval' && budgetUpdates.queue(checkBudget),
    conversation(row, isTopicDone, turnId)
  ]).catch((error) => reportError(error))
}

export async function purgeTopics(ids: string[]) {
  await history?.purgeTopics(ids)
}

export function install(target: Bridge) {
  bridge = target
  history = new History(bridge)
  history.install()
  bridge.rpc('notification.send', send)
  bridge.rpc('notification.activate', ({ id }) => activate(id))
  bridge.ready(async () => {
    await history.load()
    cycle = (await read<string>('notification-policy', 'cycle')) ?? ''
    await window.api.preference.subscribe([...budgetKeys])
    window.api.preference.onChanged((key) => {
      if (key !== budgetKeys[0] && key !== budgetKeys[1]) return
      void budgetUpdates
        .queue(async () => {
          const next = crypto.randomUUID()
          await write('notification-policy', 'cycle', next)
          cycle = next
        })
        .catch((error) => reportError(error))
    })
    await listen<string>('notification-activated', ({ payload }) => {
      if (payload.startsWith('app:')) return
      void (payload.startsWith('topic:') ? openTopic(payload.slice(6)) : activate(payload)).catch((error) =>
        reportError(error)
      )
    })
  })
}
