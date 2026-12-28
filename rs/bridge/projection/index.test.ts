import { afterEach, describe, expect, it } from 'vitest'

import { buildToolResponseFromPart, findToolPartByCallId } from '@renderer/components/chat/messages/tools/toolResponse'
import { getMessageListPartId, toMessageListItem } from '@renderer/components/chat/messages/utils/messageListItem'
import { providerErrorText } from '@renderer/utils/error'
import { resolveMessageCitations } from '@renderer/utils/message/citations'
import { sharedMessageToUIMessage } from '@renderer/utils/message/messageProjection'
import { getTextFromParts, getTranslationFromParts } from '@renderer/utils/message/partsHelpers'
import { chatProgress } from '@shared/ai/chatProgress'
import { MessageSchema } from '@shared/data/types/message'
import { hasClearContextPart, isBlankUserTurn } from '@shared/data/types/uiParts'

import type { Message as RustMessage, ModelConfig, Usage } from '../../src/types'
import { parseApprovalId, replaceToolInfo, type ToolSegment } from '../mcp/approval'
import { rootId, toGroupId, toMessage, toParts, toUIMessage } from './index'

const model: ModelConfig = {
  id: 'router-flash',
  name: 'DeepSeek Flash 1214',
  model: 'deepseek/deepseek-v4.1-flash-1214',
  protocol: 'openRouter',
  endpoint: 'https://example.invalid',
  provider: null,
  effort: 'high',
  vision: true,
  pdf: false,
  tools: true,
  retries: 1,
  maxToolRounds: 10,
  temperature: null,
  maxTokens: null,
  contextWindow: null
}
const usage: Usage = { input: 23, output: 11, cached: 2, reasoning: 3, cost: 0.002 }
const assistant = { id: 'math', name: '数学家', emoji: '📐' }
const questionId = '02350000-0000-4000-8000-000000000001'
const messageId = '02350000-0000-4000-8000-000000000002'
const tool: ToolSegment = {
  kind: 'tool',
  call: { id: 'a/1:算术', name: 'python_execute', arguments: { code: 'print(120)' } },
  status: 'pending',
  approved: null,
  progress: null,
  result: null,
  image: null
}

function answer(overrides: Partial<RustMessage> = {}): RustMessage {
  return {
    id: messageId,
    topicId: 'default',
    parentId: questionId,
    role: 'assistant',
    createdAt: 1797609600000,
    status: 'complete',
    finishReason: 'stop',
    error: null,
    groupId: null,
    attemptId: 'first',
    sequence: 1,
    revision: 1,
    model,
    segments: [],
    attachments: [],
    remainingRounds: 10,
    pro: null,
    usage,
    roundUsage: [usage],
    ...overrides
  }
}

describe('Rust to 2.3.5 message projection', () => {
  afterEach(() => replaceToolInfo([]))

  it.each(['web_search', 'web_fetch'])('客户端 %s 的原始结果可用于正文引用', (name) => {
    const source = { id: 'abab1234-1', url: 'https://example.org/theorem', title: '直角三角形', content: '勾股定理' }
    const call = {
      id: 'lookup',
      name,
      arguments: name === 'web_search' ? { query: '勾股定理' } : { urls: [source.url] }
    }
    const parts = toParts(
      answer({ segments: [{ ...tool, call, status: 'success', approved: true, result: JSON.stringify([source]) }] })
    )
    expect(resolveMessageCitations(parts).byId.get(source.id)).toMatchObject({ url: source.url, title: source.title })
  })

  it('keeps the local missing stream marker readable without exposing secrets or provider payloads', () => {
    const source = '聊天流中断，缺少 [DONE] 结束帧'
    function display(status: RustMessage['status'], error: string) {
      const part = toParts(answer({ status, error, finishReason: null })).find((p) => p.type === 'data-error')
      if (!part) throw new Error('missing error part')
      return providerErrorText({ name: null, message: null, stack: null, ...part.data })
    }
    expect(display('interrupted', source)).toBe(source)
    expect(display('interrupted', source + ' apiKey=private-value')).not.toContain('private-value')
    expect(display('error', '{"prompt":"private-value"}')).toBe('')
  })

  it('keeps the same attachment slots and sibling number after a history refresh', () => {
    const message = answer({
      role: 'user',
      model: null,
      parentId: null,
      id: questionId,
      attachments: [
        { name: '01.txt', mime: 'text/plain', data: '文字' },
        { name: '02.pdf', mime: 'application/pdf', data: '' }
      ]
    })
    const files = toParts(message)
    expect(files).toMatchObject([
      { type: 'file', filename: '01.txt', url: 'rsfile://localhost/' + questionId + '/0' },
      { type: 'file', filename: '02.pdf', url: 'rsfile://localhost/' + questionId + '/1' }
    ])
    expect(toParts(message)).toEqual(files)
    const number = toGroupId('02350000-0000-4000-8000-abcdef123456')
    expect(toGroupId(number.toString(16))).toBe(number)
    expect(toGroupId('1a')).toBe(26)
  })

  it('restores saved translations without letting derived data add tools or change source Markdown', () => {
    const translated = { content: 'Seven rectangles.', targetLanguage: 'en', sourceLanguage: 'zh' }
    const message = answer({
      segments: [{ kind: 'text', text: '最少 **7** 个矩形。' }],
      translations: [
        { type: 'data-translation', data: translated },
        { type: 'dynamic-tool', state: 'approval-requested' }
      ]
    })
    const history = sharedMessageToUIMessage(toMessage(message))
    expect(getTranslationFromParts(history.parts)).toEqual([translated])
    expect(getTextFromParts(history.parts)).toBe('最少 **7** 个矩形。')
    expect(history.parts.some((part) => part.type === 'dynamic-tool')).toBe(false)
  })

  it('keeps one streaming math document across deltas and retains its identity when history takes over', () => {
    const start = '共有 $5! = 120$ 种排列。\n\n$$\\min_{\\pi \\in S_5} R('
    const end = '\\pi) = 7$$\n\n~~~python\nprint(7)\n~~~'
    const live = answer({
      status: 'streaming',
      segments: [
        { kind: 'thinking', text: '分解' },
        { kind: 'thinking', text: '区间' },
        { kind: 'text', text: start }
      ]
    })
    const streaming = toUIMessage(live, { assistant })
    expect(streaming.parts).toEqual([
      { type: 'step-start' },
      { type: 'reasoning', text: '分解区间', state: 'done' },
      { type: 'text', text: start, state: 'streaming' }
    ])
    const complete = answer({ segments: [...live.segments, { kind: 'text', text: end }] })
    const persisted = MessageSchema.parse(toMessage(complete, { assistant }))
    const history = sharedMessageToUIMessage(persisted)
    expect(history.parts.at(-1)).toEqual({ type: 'text', text: start + end, state: 'done' })
    expect(history.parts).toEqual(toUIMessage(complete, { assistant }).parts)
    const item = toMessageListItem(history, { topicId: live.topicId })
    expect(streaming.partIds?.[2]).toBe(getMessageListPartId(item, 2))
    expect(item.messageSnapshot?.name).toBe('数学家')
    expect(item.modelId).toBe('openrouter::deepseek/deepseek-v4.1-flash-1214')
    expect(item.stats).toMatchObject({
      totalTokens: 34,
      inputTokenDetails: { cacheReadTokens: 2 },
      outputTokenDetails: { reasoningTokens: 3 },
      costs: [{ amount: 0.002, currency: 'USD' }]
    })
    expect(item.thinkingTokens).toEqual({ count: 3, estimated: false })
  })

  it('only enables the pending decision in its own answer and preserves input and call identity', () => {
    replaceToolInfo([
      [tool.call.name, { serverId: 'py', serverName: 'Python', name: 'python_execute', description: '执行 Python' }]
    ])
    const pending = answer({ status: 'approval', segments: [tool] })
    const parts = toParts(pending)
    const match = findToolPartByCallId({ [messageId]: parts }, tool.call.id)
    expect(match?.state).toBe('approval-requested')
    expect(parseApprovalId(match!.approvalId)).toEqual({ messageId, callId: tool.call.id })
    const otherId = '02350000-0000-4000-8000-000000000003'
    const other = findToolPartByCallId({ [otherId]: toParts({ ...pending, id: otherId }) }, tool.call.id)
    expect(parseApprovalId(other!.approvalId)).toEqual({ messageId: otherId, callId: tool.call.id })
    expect(buildToolResponseFromPart(match!.part)).toMatchObject({
      status: 'pending',
      tool: { serverName: 'Python', type: 'mcp', name: 'python_execute' },
      arguments: { code: 'print(120)' }
    })
    for (const status of ['streaming', 'stopped', 'interrupted'] as const) {
      const other = toParts({ ...pending, status })
      expect(findToolPartByCallId({ [messageId]: other }, tool.call.id)?.state).not.toBe('approval-requested')
    }
  })

  it('keeps tool rounds separate, restores text and image, and distinguishes refusal from success', () => {
    const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLttAAAAABJRU5ErkJggg=='
    const success: ToolSegment = {
      ...tool,
      status: 'success',
      approved: true,
      result: '120',
      image: 'data:image/png;base64,' + png
    }
    const refused: ToolSegment = {
      ...tool,
      status: 'rejected',
      approved: false,
      result: '未批准',
      call: { ...tool.call, id: 'b' }
    }
    const parts = toParts(
      answer({
        segments: [success, { kind: 'thinking', text: '核对结果。' }, refused, { kind: 'text', text: '完成。' }]
      })
    )
    expect(chatProgress(parts)?.toolRounds).toBe(2)
    const tools = parts.filter((part) => part.type === 'dynamic-tool')
    expect(buildToolResponseFromPart(tools[0])).toMatchObject({
      status: 'done',
      response: {
        content: [
          { type: 'text', text: '120' },
          { type: 'image', data: png, mimeType: 'image/png' }
        ]
      }
    })
    expect(buildToolResponseFromPart(tools[1])).toMatchObject({
      status: 'cancelled',
      approval: { approved: false, reason: '未批准' }
    })
  })

  it('distinguishes Pro mode from a normal reasoning effort and never exposes private coordinator state', () => {
    const collaborative = answer({
      pro: { state: { privateMarker: 'private-route' } },
      status: 'stopped',
      segments: [{ kind: 'thinking', text: '公开进度' }]
    })
    const summary = toUIMessage(collaborative)
    expect(summary.parts[1]).toMatchObject({ providerMetadata: { cherry: { reasoningKind: 'summary' } } })
    expect(JSON.stringify(summary)).not.toContain('private-route')
    const astra = toUIMessage(
      answer({ model: { ...model, protocol: 'responses', id: 'astra', model: 'gpt-6.3-astra', effort: 'pro' } })
    )
    expect(astra.metadata?.turnOptions).toEqual({ proModeModelId: 'openai::gpt-6.3-astra' })
    expect(toUIMessage(answer()).metadata?.turnOptions).toEqual({ reasoningEffort: 'high' })
    const item = (row: RustMessage) =>
      toMessageListItem(sharedMessageToUIMessage(toMessage(row)), { topicId: row.topicId })
    expect(item(collaborative).canResume).toBe(true)
    expect(item({ ...collaborative, segments: [{ ...tool, status: 'uncertain' }] }).canResume).toBe(false)
  })

  it('hides resume for a blocked tool replay but preserves retries after a successful tool and a transport error', () => {
    const row = answer({
      status: 'error',
      segments: [{ ...tool, status: 'success', approved: true, result: '120' }],
      error: '传输中断',
      finishReason: null
    })
    const item = (message: RustMessage) => toMessageListItem(toUIMessage(message), { topicId: row.topicId })
    expect(item(row).canResume).toBe(true)
    const conflict = { ...row, toolResumeBlocked: true, finishReason: 'tool_calls', error: '重复调用的参数已改变' }
    expect(item(conflict).canResume).toBe(false)
  })

  it('keeps empty branch slots out of the transcript while retaining a real context boundary', () => {
    const question = answer({ id: questionId, parentId: null, role: 'user', model: null, awaitingInput: true })
    const slot = toUIMessage(question)
    expect(slot.metadata?.parentId).toBe(rootId(question.topicId))
    expect(isBlankUserTurn({ ...slot, status: slot.metadata?.status })).toBe(true)
    expect(hasClearContextPart(toParts({ ...question, awaitingInput: false, contextBoundary: true }))).toBe(true)
    expect(toGroupId(null)).toBe(0)
    expect(toGroupId(questionId)).not.toBe(toGroupId(messageId))
  })
})

it('回读聊天用量时分别汇总协作阶段的报价和按价目表计算的费用', () => {
  const snapshot = {
    currency: 'CNY' as const,
    capturedAt: new Date(0).toISOString(),
    inputPerMillionTokens: 2,
    outputPerMillionTokens: 8
  }
  const msg = answer({
    usagePricing: { snapshot: null, reportedCurrency: 'USD' },
    roundUsage: [usage, { ...usage, cost: null }, { ...usage, cost: null }],
    summaryModels: {
      1: { id: 'quick::fast', name: '快速', model: 'fast', protocol: 'chat', usagePricing: { snapshot } }
    }
  })
  const stats = MessageSchema.parse(toMessage(msg, { assistant })).stats
  expect(stats?.unpricedRequestCount).toBe(1)
  expect(stats?.costs).toMatchObject([
    { currency: 'CNY', computedRequestCount: 1, providerReportedRequestCount: 0 },
    { currency: 'USD', amount: 0.002, computedRequestCount: 0, providerReportedRequestCount: 1 }
  ])
  expect(stats?.costs?.[0].amount).toBeCloseTo((23 * 2 + 11 * 8) / 1e6, 12)
})
