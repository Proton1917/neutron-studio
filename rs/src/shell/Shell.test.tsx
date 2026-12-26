/// <reference types="vitest/jsdom" />
// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import { Messages } from '../messages/Messages'
import type { Message } from '../types'
import { Shell } from './Shell'

const empty = () => {}
const props = {
  topicId: 'math',
  title: '数学',
  sidebar: null,
  composer: null,
  empty: false,
  onSearch: empty,
  onNewTopic: empty,
  onSettings: empty
}

function message(id: string, parentId: string | null, role: Message['role'], text: string): Message {
  return {
    id,
    role,
    topicId: 'math',
    parentId,
    groupId: null,
    revision: 1,
    sequence: 1,
    attemptId: '1',
    createdAt: 1,
    model: null,
    attachments: [],
    status: 'complete',
    finishReason: null,
    error: null,
    usage: { input: 0, output: 0, reasoning: 0, cached: 0, cost: null },
    roundUsage: [],
    remainingRounds: 4,
    pro: null,
    segments: [{ kind: 'text', text }]
  }
}

let narrow: boolean
beforeEach(() => {
  narrow = false
  vi.stubGlobal('localStorage', jsdom.window.localStorage)
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    }
  )
  vi.stubGlobal('matchMedia', (query: string) => ({
    matches: query.includes('reduce') || (query.includes('max-width') && narrow),
    addEventListener: empty,
    removeEventListener: empty
  }))
})

afterEach(() => {
  cleanup()
  localStorage.clear()
  vi.unstubAllGlobals()
})

test('轮次预览随回答分支变化，键盘跳转对准问题且不显示思考内容', async () => {
  const user = userEvent.setup()
  const messages = [
    message('q1', null, 'user', '问题一'),
    message('a1', 'q1', 'assistant', '回答一'),
    message('q2', 'a1', 'user', '问题二'),
    message('a2', 'q2', 'assistant', '原答案'),
    message('a3', 'q2', 'assistant', '新答案')
  ]
  messages[4].segments.unshift({ kind: 'thinking', text: '仅思考' })
  const page = (leafId: string) => (
    <Shell {...props}>
      <Messages
        messages={messages}
        leafId={leafId}
        onEdit={empty}
        onDelete={empty}
        onStop={empty}
        onRegenerate={empty}
        onContinue={empty}
        onApprove={empty}
        onBranch={empty}
      />
    </Shell>
  )
  const view = render(page('a2'))
  const last = screen.getByRole('button', { name: '跳转到第 2 轮对话' })
  await user.hover(last)
  expect(screen.getByRole('tooltip').textContent).toBe('问题二原答案')
  view.rerender(page('a3'))
  expect(screen.getByRole('tooltip').textContent).toBe('问题二新答案')
  await user.unhover(last)
  expect(screen.queryByRole('tooltip')).toBeNull()
  vi.stubGlobal('CSS', { escape: (id: string) => id })
  const firstQuestion = screen.getAllByRole('article', { name: '你' })[0]
  let position: ScrollLogicalPosition | undefined
  firstQuestion.scrollIntoView = (opts) => {
    if (typeof opts === 'object') position = opts.block
  }
  act(() => last.focus())
  await user.keyboard('{ArrowUp}{Enter}')
  expect(position).toBe('start')
  expect(screen.getByRole('tooltip').textContent).toBe('问题一回答一')
  messages.push({ ...message('draft', 'a3', 'user', ''), awaitingInput: true })
  view.rerender(page('draft'))
  expect(screen.queryByRole('button', { name: '跳转到第 3 轮对话' })).toBeNull()
})

function ResizableShell() {
  const [width, setWidth] = useState(275)
  return (
    <Shell {...props} sidebarWidth={width} onSidebarWidth={setWidth}>
      对话
    </Shell>
  )
}

test('键盘和双击可调整侧栏宽度，读屏数值与上下限同步', async () => {
  const user = userEvent.setup()
  render(<ResizableShell />)
  const handle = screen.getByRole('separator', { name: '调整侧栏宽度' })
  handle.focus()
  await user.keyboard('{Home}{ArrowLeft}')
  expect(handle.getAttribute('aria-valuenow')).toBe('200')
  await user.keyboard('{ArrowRight}')
  expect(handle.getAttribute('aria-valuenow')).toBe('216')
  await user.keyboard('{End}{ArrowRight}')
  expect(handle.getAttribute('aria-valuenow')).toBe('360')
  await user.keyboard('{ArrowLeft}')
  expect(handle.getAttribute('aria-valuenow')).toBe('344')
  await user.dblClick(handle)
  expect(handle.getAttribute('aria-valuenow')).toBe('275')
})

test('侧栏失焦后停止拖动，大幅左拖才收起，重开使用收起后的宽度', async () => {
  const user = userEvent.setup()
  render(<ResizableShell />)
  const handle = screen.getByRole('separator')
  const pane = screen.getByRole('complementary', { name: '助手与话题' })
  vi.spyOn(pane, 'getBoundingClientRect').mockReturnValue(new DOMRect(44, 0, 275, 500))
  fireEvent.mouseDown(handle, { clientX: 319 })
  fireEvent.mouseMove(document, { clientX: 294 })
  expect(handle.getAttribute('aria-valuenow')).toBe('250')
  fireEvent.blur(window)
  fireEvent.mouseMove(document, { clientX: 540 })
  expect(handle.getAttribute('aria-valuenow')).toBe('250')
  fireEvent.mouseDown(handle, { clientX: 294 })
  fireEvent.mouseMove(document, { clientX: 190 })
  expect(handle.getAttribute('aria-valuenow')).toBe('200')
  fireEvent.mouseMove(document, { clientX: 94 })
  expect(screen.queryByRole('separator')).toBeNull()
  fireEvent.mouseMove(document, { clientX: 450 })
  await user.click(screen.getByRole('button', { name: '显示侧栏' }))
  expect(screen.getByRole('separator').getAttribute('aria-valuenow')).toBe('240')
})

test('窄窗退出侧栏后焦点回到开关，重开宽窗时恢复侧栏并应用所选主题', async () => {
  const user = userEvent.setup()
  narrow = true
  localStorage.setItem('rs.sidebar', 'visible')
  let theme: 'light' | 'dark' = 'light'
  const page = () => (
    <Shell
      {...props}
      sidebar={<button aria-current="page">当前话题</button>}
      theme={theme}
      onTheme={(value) => {
        theme = value
      }}
      onSidebarWidth={empty}>
      对话
    </Shell>
  )
  const view = render(page())
  await user.click(screen.getByRole('button', { name: '显示侧栏' }))
  expect(document.activeElement).toBe(screen.getByRole('button', { name: '当前话题' }))
  expect(screen.queryByRole('separator')).toBeNull()
  await user.keyboard('{Escape}')
  expect(document.activeElement).toBe(screen.getByRole('button', { name: '显示侧栏' }))
  await user.click(screen.getByRole('button', { name: '切换到深色模式' }))
  view.unmount()
  narrow = false
  render(page())
  expect(screen.getByRole('button', { name: '当前话题' })).toBeTruthy()
  expect(screen.getByRole('button', { name: '切换到浅色模式' })).toBeTruthy()
})
