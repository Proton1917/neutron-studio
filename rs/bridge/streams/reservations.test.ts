// @vitest-environment jsdom
import { renderHook } from '@testing-library/react'
import { afterAll, expect, it, vi } from 'vitest'

import type { BranchMessagesResponse, CherryUIMessage } from '@shared/data/types/message'

import { install } from '../preferences'
import { createBridge } from '../runtime'

vi.stubGlobal('matchMedia', () => new EventTarget())
install(createBridge().bridge)
afterAll(() => {
  window.dispatchEvent(new Event('pagehide'))
  vi.unstubAllGlobals()
})
const { projectBranchMessagesToUI } = await import('@renderer/hooks/useTopicMessages')
const { useTopicMessagesCache } = await import('@renderer/pages/home/hooks/useTopicMessagesCache')

const question: CherryUIMessage = {
  id: 'q',
  role: 'user',
  parts: [{ type: 'text', text: '5!' }],
  metadata: { parentId: 'root' }
}
function reply(id: string, modelId = 'deepseek::deepseek-flash'): CherryUIMessage {
  return {
    id,
    role: 'assistant',
    parts: [{ type: 'text', text: id }],
    metadata: { modelId, parentId: question.id, status: 'success' }
  }
}

function cache() {
  let pages: BranchMessagesResponse[] = []
  const { result } = renderHook(() =>
    useTopicMessagesCache({
      topicId: 'topic',
      mutate: async (update) => {
        if (typeof update !== 'function') throw new Error('Expected a local page edit')
        pages = (await update(pages)) ?? []
        return pages
      }
    })
  )
  return {
    seed: result.current.seedReservedMessages,
    page: () => pages[0],
    display: () => projectBranchMessagesToUI(pages[0].items)
  }
}

it('shows only the selected same-model regeneration on the first render and retains earlier replies', async () => {
  const { seed, display, page } = cache()
  await seed([question, reply('first')])
  await seed([question, reply('second')])
  expect(display().map((m) => m.id)).toEqual(['q', 'second'])
  expect(display().filter((m) => m.role === 'assistant' && m.metadata?.isActiveBranch)).toHaveLength(1)
  expect(page().activeNodeId).toBe('second')
  await seed([question, reply('third')])
  expect(display().map((m) => m.id)).toEqual(['q', 'third'])
  expect(
    page()
      .items.at(-1)
      ?.siblingsGroup?.map((s) => s.id)
      .sort()
  ).toEqual(['first', 'second'])
})

it('does not replace a different parallel reply or move the selected answer on retry', async () => {
  const { seed, display, page } = cache()
  await seed([question, reply('left')])
  await seed([reply('right', 'grok::grok-4.7')], { preserveActiveNode: true })
  await seed([reply('right', 'grok::grok-4.7')], { preserveActiveNode: true })
  expect(display().map((m) => m.id)).toEqual(['q', 'left', 'right'])
  expect(page().activeNodeId).toBe('left')
  await seed([question, reply('replacement')])
  expect(display().map((m) => m.id)).toContain('right')
  expect(page().activeNodeId).toBe('replacement')
})

it('drops only the old descendants when regenerating an earlier answer', async () => {
  const { seed, display, page } = cache()
  await seed([question, reply('first')])
  await seed([
    { ...question, id: 'q2', metadata: { parentId: 'first' } },
    { ...reply('follow-up'), metadata: { ...reply('follow-up').metadata, parentId: 'q2' } }
  ])
  expect(display().map((m) => m.id)).toEqual(['q', 'first', 'q2', 'follow-up'])
  await seed([question, reply('second')])
  expect(display().map((m) => m.id)).toEqual(['q', 'second'])
  expect(page().items.at(-1)?.siblingsGroup?.[0].id).toBe('first')
})
