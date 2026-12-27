// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createInstance } from 'i18next'
import { I18nextProvider } from 'react-i18next'
import { afterEach, expect, it, vi } from 'vitest'

import { toMessageListItem } from '@renderer/components/chat/messages/utils/messageListItem'
import translations from '@renderer/i18n/locales/zh-cn.json'
import { sharedMessageToUIMessage } from '@renderer/utils/message/messageProjection'

import type { Message } from '../../src/types'
import { install as installPreferences } from '../preferences'
import { toMessage, toUIMessage } from '../projection'
import { createBridge } from '../runtime'

vi.mock('@renderer/components/chat/messages/markdown/ChatMarkdown', () => ({
  default: ({ block }: { block: { content: string } }) => <p>{block.content}</p>
}))

const usage = { input: 23, output: 11, cached: 2, reasoning: 3, cost: 0.015625 }
const empty = { input: 0, output: 0, cached: 0, reasoning: 0, cost: null }

afterEach(() => {
  cleanup()
  window.dispatchEvent(new Event('pagehide'))
  vi.unstubAllGlobals()
  clearMocks()
})

function example(): Message {
  return {
    id: 'a',
    topicId: 't',
    parentId: 'q',
    createdAt: 10,
    role: 'assistant',
    status: 'interrupted',
    attemptId: 'step',
    revision: 3,
    sequence: 4,
    groupId: null,
    model: null,
    attachments: [],
    segments: [{ kind: 'text', text: '尚未完成的答复' }],
    usage,
    roundUsage: [usage],
    error: '响应传输中断',
    finishReason: null,
    remainingRounds: 3,
    pro: {
      state: { system: 'private-coordinator', history: ['private-event'] },
      routes: [
        {
          id: 'A',
          step: 1,
          status: 'done',
          answer: '不成立',
          evidence: '2 是偶素数',
          usage,
          history: ['private-turn']
        },
        { id: 'B', step: 2, status: 'failed', error: 'HTTP 503', usage: empty },
        { id: 'C', step: 1, status: 'running', usage: empty }
      ],
      summaryUsage: { ...usage, cost: 0.078125 },
      synthesisUsage: empty
    }
  }
}

it('实时与重开的公开路径内容一致，运行中强退后不把过期状态投影成正在生成', () => {
  const answer = example()
  const replay = sharedMessageToUIMessage(toMessage(answer))
  const live = toUIMessage({ ...answer, status: 'streaming' })
  expect(live.metadata?.proDetails?.routes[2].status).toBe('running')
  expect(replay.metadata?.proDetails?.routes[2].status).toBe('stopped')
  expect(replay.metadata?.proDetails?.routes[0]).toEqual(live.metadata?.proDetails?.routes[0])
  expect(JSON.stringify([replay, live])).not.toContain('private-')
  expect(replay.parts).toEqual(
    expect.arrayContaining([expect.objectContaining({ type: 'text', text: '尚未完成的答复' })])
  )
  expect(JSON.stringify(replay.parts)).not.toContain('2 是偶素数')
  expect(toUIMessage({ ...answer, pro: null }).metadata?.proDetails).toBeUndefined()
})

it('只有公开摘要的历史消息保留原始估算，不显示虚构的分支', () => {
  const thinkingTokens = { count: 12789, estimated: true }
  const restored = toUIMessage({
    ...example(),
    status: 'complete',
    error: null,
    pro: { thinkingTokens },
    segments: [
      { kind: 'thinking', text: '核对反例。' },
      { kind: 'text', text: '2 是偶素数。' }
    ]
  })
  expect(restored.metadata?.thinkingTokens).toEqual(thinkingTokens)
  expect(restored.metadata?.proDetails).toBeUndefined()
  expect(restored.metadata?.proMode).toBe(true)
})

it('发布首段时开始计时，后续摘要合并为一块，保留估计标记并排除摘要本身的用量', () => {
  const row = example()
  const pro = { ...(row.pro as object), thinkingTokens: { count: 256700, estimated: true } }
  const timings = {
    startedAt: 100,
    completedAt: null,
    rounds: [],
    spans: [],
    thinking: [{ startedAt: 100, durationMs: null }]
  }
  const pending = { ...row, pro, timings, segments: [], status: 'streaming' as const, error: null }
  expect(toUIMessage(pending).parts).toEqual([])
  const active = toUIMessage({ ...pending, segments: [{ kind: 'thinking', text: '核对定义。' }] })
  expect(active.parts).toEqual([
    { type: 'step-start' },
    {
      type: 'reasoning',
      text: '核对定义。',
      state: 'streaming',
      providerMetadata: { cherry: { startedAt: 100, reasoningKind: 'summary' } }
    }
  ])
  const saved = toUIMessage({
    ...row,
    pro,
    status: 'complete',
    error: null,
    timings: { ...timings, completedAt: 350000, thinking: [{ startedAt: null, durationMs: 346400 }] },
    segments: [
      { kind: 'thinking', text: '**第一节**\n\n核对定义。' },
      { kind: 'thinking', text: '\n\n**第二节**\n\n核对反例。' },
      { kind: 'text', text: '2 是偶素数。' }
    ]
  })
  expect(saved.parts).toMatchObject([
    { type: 'step-start' },
    {
      type: 'reasoning',
      state: 'done',
      text: '**第一节**\n\n核对定义。\n\n**第二节**\n\n核对反例。',
      providerMetadata: { cherry: { thinkingMs: 346400, reasoningKind: 'summary' } }
    },
    { type: 'text', text: '2 是偶素数。' }
  ])
  expect(saved.metadata?.thinkingTokens).toEqual(pro.thinkingTokens)
  expect(toUIMessage({ ...row, pro, status: 'stopped', segments: [], error: null }).parts).toEqual([])
})

it('默认隐藏分支，切换后同一回答可查看候选、依据、失败与用量，关闭后恢复原视图', async () => {
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  mockIPC((command, args) => {
    if (command === 'get_settings')
      return {
        models: [{ id: 'model', model: 'sample', protocol: 'chat', endpoint: 'https://example.invalid/v1' }],
        defaultModel: 'model',
        proxy: ''
      }
    if (command === 'read_records') return (args as { key?: string }).key ? null : {}
    if (command === 'library_index') return { topicId: 't' }
    if (['apply_window_appearance', 'patch_records', 'has_api_key'].includes(command)) return
    throw new Error(command)
  })
  const runtime = createBridge()
  installPreferences(runtime.bridge)
  await runtime.start()
  const { default: MessageProDetails } = await import('@renderer/components/chat/messages/frame/MessageProDetails')
  const { preferenceService } = await import('@data/PreferenceService')
  await preferenceService.preloadAll()
  const toggle = (value: boolean) => act(() => preferenceService.set('app.developer_mode.pro_branch_view', value))
  const i18n = createInstance()
  await i18n.init({ lng: 'zh-CN', resources: { 'zh-CN': { translation: translations } }, keySeparator: false })
  const user = userEvent.setup()
  const item = toMessageListItem(toUIMessage(example()), { topicId: 't' })
  render(
    <I18nextProvider i18n={i18n}>
      <MessageProDetails messageId={item.id} details={item.proDetails!} />
    </I18nextProvider>
  )
  expect(screen.queryByRole('button', { name: /协作 Pro/ })).toBeNull()
  await toggle(true)
  expect(screen.queryByText('2 是偶素数')).toBeNull()
  await user.click(screen.getByRole('button', { name: /协作 Pro.*分支 3/ }))
  expect(screen.getByText(/0\.078125/)).toBeTruthy()
  await user.click(screen.getByRole('button', { name: /A.*完成/ }))
  await user.click(screen.getByRole('button', { name: /B.*失败/ }))
  expect(screen.getByText('2 是偶素数')).toBeTruthy()
  expect(screen.getByText('不成立')).toBeTruthy()
  expect(screen.getByText('HTTP 503')).toBeTruthy()
  expect(screen.getByText(/输入 23.*输出 11.*0\.015625/)).toBeTruthy()
  expect(screen.queryByText(/输入 0.*输出 0/)).toBeNull()
  expect(screen.getByRole('button', { name: /C.*已中断/ })).toBeTruthy()
  await toggle(false)
  expect(screen.queryByText('2 是偶素数')).toBeNull()
  expect(screen.queryByRole('button', { name: /协作 Pro/ })).toBeNull()
  preferenceService.cleanup()
})
