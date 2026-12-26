/// <reference types="vitest/jsdom" />
// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { afterAll, afterEach, beforeAll, expect, test, vi } from 'vitest'

import type { LibraryIndex } from '../library/Library'
import { GlobalSearch, useRecentTopic } from './GlobalSearch'

const library: LibraryIndex = {
  topicId: 't',
  assistants: [
    { id: 'a', name: '数学家', prompt: '', createdAt: Date.now() },
    { id: 'b', name: '程序员', prompt: '', createdAt: 1 }
  ],
  topics: [
    { id: 't', assistantId: 'a', title: '矩形覆盖', archived: false, updatedAt: Date.now(), activeLeafId: 'answer' },
    { id: 'old', assistantId: 'b', title: '历史记录', archived: true, updatedAt: Date.now(), activeLeafId: 'latest' }
  ]
}
const question = { topicId: 'old', messageId: 'prior', role: 'user', createdAt: 12, snippet: '求最少矩形数' }
const title = { topicId: 't', messageId: null, role: null, createdAt: Date.now(), snippet: '矩形覆盖' }

beforeAll(() => {
  // Node 24 exposes an unavailable global until a storage file is configured.
  vi.stubGlobal('localStorage', jsdom.window.localStorage)
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true
  }
  HTMLDialogElement.prototype.close = function () {
    this.open = false
  }
})

afterAll(() => {
  vi.unstubAllGlobals()
})

afterEach(() => {
  cleanup()
  clearMocks()
  window.localStorage.clear()
})

function setup() {
  const opened: string[] = []
  function Screen() {
    const [active, setActive] = useState(true)
    return (
      <>
        <textarea aria-label="消息" defaultValue="草稿235" />
        {active && (
          <GlobalSearch
            library={library}
            onOpen={(t, m) => opened.push(m ? t + '/' + m : t)}
            onAssistant={(id) => opened.push(id)}
            onClose={() => setActive(false)}
          />
        )}
      </>
    )
  }
  render(<Screen />)
  return { user: userEvent.setup(), opened, input: screen.getByRole<HTMLInputElement>('combobox') }
}

test('在输入法确认前不检索，等待新结果时按回车或迟到的旧结果都不会打开旧对话', async () => {
  const requests: string[] = []
  let finish: () => void
  mockIPC((_, payload) => {
    const query = (payload as { query: string }).query
    requests.push(query)
    if (query === '矩形')
      return new Promise((resolve) => {
        finish = () => resolve([title])
      })
    return []
  })
  const { user, input, opened } = setup()
  expect(document.activeElement).toBe(input)
  fireEvent.compositionStart(input)
  await user.type(input, 'juxing')
  fireEvent.keyDown(input, { key: 'Enter', isComposing: true })
  await new Promise((resolve) => setTimeout(resolve, 240))
  expect(requests).toEqual([])
  fireEvent.compositionEnd(input, { target: { value: '矩形' } })
  await waitFor(() => expect(requests).toEqual(['矩形']))
  await user.clear(input)
  await user.type(input, '数学家{Enter}')
  expect(opened).toEqual([])
  await screen.findByRole('option', { name: /数学家/ })
  await act(async () => finish())
  await user.keyboard(' {Enter}')
  expect(opened).toEqual(['a'])
})

test('方向键选归档消息，回车仅预览该分支，点打开才定位消息，取消不影响草稿', async () => {
  const commands: string[] = []
  mockIPC((command, payload) => {
    commands.push(command)
    if (command === 'library_search') return [title, question]
    expect(payload).toEqual({ topicId: 'old', messageId: 'prior', single: false })
    return [
      {
        id: 'prior',
        role: 'user',
        segments: [{ kind: 'text', text: '恰好覆盖其余格子，求最少矩形数。' }],
        attachments: []
      }
    ]
  })
  const { user, input, opened } = setup()
  await user.type(input, '矩形')
  await screen.findByText('已归档')
  await user.keyboard('{ArrowDown}{Enter}')
  await screen.findByText(/恰好覆盖其余格子/)
  expect(opened).toEqual([])
  expect(commands).toEqual(['library_search', 'search_preview'])
  await user.click(screen.getByRole('button', { name: '关闭预览' }))
  expect(document.activeElement).toBe(input)
  await user.keyboard('{Enter}')
  await screen.findByText(/恰好覆盖其余格子/)
  await user.click(screen.getByRole('button', { name: '打开' }))
  expect(opened).toEqual(['old/prior'])
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(screen.getByRole<HTMLTextAreaElement>('textbox').value).toBe('草稿235')
})

test('按消息创建时间筛掉今天刚更新话题里的旧消息，取消筛选后直接跳至原消息', async () => {
  mockIPC(() => [title, question])
  const { user, input, opened } = setup()
  await user.type(input, '矩形')
  await screen.findByText('已归档')
  await user.click(screen.getByRole('radio', { name: '消息' }))
  const range = screen.getByLabelText('创建时间')
  await user.selectOptions(range, 'today')
  expect(screen.getByText('无结果')).toBeTruthy()
  await user.selectOptions(range, 'any')
  await user.click(screen.getByRole('button', { name: '跳转到消息' }))
  expect(opened).toEqual(['old/prior'])
})

test('重开保留最近访问顺序，Esc 退出不切换对话也不清空草稿', async () => {
  function Visit({ id }: { id: string }) {
    useRecentTopic(id)
    return null
  }
  const app = render(<Visit id="old" />)
  app.rerender(<Visit id="t" />)
  app.unmount()
  const { user, opened } = setup()
  expect(within(screen.getByRole('listbox')).getByRole('option', { selected: true }).textContent).toContain('矩形覆盖')
  await user.keyboard('{ArrowUp}')
  expect(within(screen.getByRole('listbox')).getByRole('option', { selected: true }).textContent).toContain('历史记录')
  await user.keyboard('最少矩形数{Escape}')
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(screen.getByRole<HTMLTextAreaElement>('textbox').value).toBe('草稿235')
  expect(opened).toEqual([])
})

test('从混合结果返回消息列表后仍选中预览过的消息，显式退出不切换分支', async () => {
  const answer = { ...question, messageId: 'next', role: 'assistant', createdAt: 13, snippet: '最少 7 个矩形' }
  mockIPC((command) =>
    command === 'library_search'
      ? [title, answer, question]
      : [question, answer].map((hit) => ({
          id: hit.messageId,
          role: hit.role,
          segments: [{ kind: 'text', text: hit.snippet }],
          attachments: []
        }))
  )
  const { user, input, opened } = setup()
  await user.type(input, '矩形')
  await screen.findByText('已归档')
  await user.keyboard('{ArrowDown}{Enter}')
  await screen.findByText('求最少矩形数')
  expect(screen.queryByText('最少 7 个矩形')).toBeNull()
  await user.click(screen.getByRole('button', { name: '关闭预览' }))
  expect(document.activeElement).toBe(input)
  expect(within(screen.getByRole('listbox')).getByRole('option', { selected: true }).textContent).toContain(
    '求最少矩形数'
  )
  await user.click(screen.getByRole('button', { name: '关闭全局搜索' }))
  expect(opened).toEqual([])
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(screen.getByRole<HTMLTextAreaElement>('textbox').value).toBe('草稿235')
})

test('预览第四条命中后能在消息范围继续定位，清空后退出不会误开最近话题', async () => {
  const hits = Array.from({ length: 5 }, (_, i) => ({
    ...question,
    messageId: String(i),
    createdAt: i + 10,
    snippet: '矩形计算' + (i + 1)
  }))
  mockIPC((command) =>
    command === 'library_search'
      ? hits
      : hits.map((hit) => ({
          id: hit.messageId,
          role: hit.role,
          segments: [{ kind: 'text', text: hit.snippet }],
          attachments: []
        }))
  )
  const { user, input, opened } = setup()
  await user.type(input, '矩形')
  await screen.findByText('已归档')
  await user.keyboard('{ArrowDown}{ArrowDown}{ArrowDown}{Enter}')
  await screen.findByText('矩形计算4')
  expect(screen.queryByText('矩形计算5')).toBeNull()
  await user.click(screen.getByRole('button', { name: '关闭预览' }))
  expect(within(screen.getByRole('listbox')).getByRole('option', { selected: true }).textContent).toContain('矩形计算4')
  await user.click(screen.getByRole('button', { name: '清空搜索' }))
  expect(document.activeElement).toBe(input)
  await user.click(screen.getByRole('button', { name: '关闭全局搜索' }))
  expect(opened).toEqual([])
  expect(screen.queryByRole('dialog')).toBeNull()
})

test('在预览中用方向键和回车查看下一条命中，打开时定位到对应分支', async () => {
  const next = { ...question, messageId: 'next', createdAt: 13, snippet: '矩形新解' }
  mockIPC((command, payload) => {
    if (command === 'library_search') return [question, next]
    const item = (payload as { messageId: string }).messageId === 'next' ? next : question
    return [{ id: item.messageId, role: 'user', segments: [{ kind: 'text', text: item.snippet }], attachments: [] }]
  })
  const { user, input, opened } = setup()
  await user.type(input, '矩形')
  await screen.findByText('已归档')
  await user.keyboard('{Enter}')
  await screen.findByText('求最少矩形数')
  await user.keyboard('{ArrowDown}{Enter}')
  await screen.findByText('矩形新解')
  expect(screen.queryByText('求最少矩形数')).toBeNull()
  expect(opened).toEqual([])
  await user.click(screen.getByRole('button', { name: '打开' }))
  expect(opened).toEqual(['old/next'])
})
