// @vitest-environment jsdom
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createInstance } from 'i18next'
import { I18nextProvider } from 'react-i18next'
import { expect, it, vi } from 'vitest'

import MessageProDetails from '@renderer/components/chat/messages/frame/MessageProDetails'
import { toMessageListItem } from '@renderer/components/chat/messages/utils/messageListItem'
import translations from '@renderer/i18n/locales/zh-cn.json'
import { sharedMessageToUIMessage } from '@renderer/utils/message/messageProjection'

import type { Message } from '../../src/types'
import { toMessage, toUIMessage } from '../projection'

vi.mock('@renderer/components/chat/messages/markdown/ChatMarkdown', () => ({
  default: ({ block }: { block: { content: string } }) => <p>{block.content}</p>
}))

const usage = { input: 23, output: 11, cached: 2, reasoning: 3, cost: 0.015625 }
const empty = { input: 0, output: 0, cached: 0, reasoning: 0, cost: null }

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

it('同一答复能展开候选、依据、失败原因和阶段用量，未收到计费回执不显示为零费用', async () => {
  const i18n = createInstance()
  await i18n.init({ lng: 'zh-CN', resources: { 'zh-CN': { translation: translations } }, keySeparator: false })
  const user = userEvent.setup()
  const item = toMessageListItem(toUIMessage(example()), { topicId: 't' })
  render(
    <I18nextProvider i18n={i18n}>
      <MessageProDetails messageId={item.id} details={item.proDetails!} />
    </I18nextProvider>
  )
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
})
