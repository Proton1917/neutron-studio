// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import { Branches } from './Branches'

beforeEach(() => {
  HTMLElement.prototype.hasPointerCapture = () => false
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true
  }
  HTMLDialogElement.prototype.close = function () {
    this.open = false
  }
  vi.stubGlobal(
    'ResizeObserver',
    class {
      constructor(private resize: () => void) {}
      observe(node: HTMLElement) {
        Object.defineProperties(node, { clientWidth: { value: 279 }, clientHeight: { value: 652 } })
        this.resize()
      }
      disconnect() {}
    }
  )
})

afterEach(() => {
  cleanup()
  clearMocks()
  vi.unstubAllGlobals()
})

const topic = { id: 't', assistantId: 'a', title: '回答分支', archived: false, activeLeafId: 'second', updatedAt: 1 }
const nodes = [
  { id: 'q', parentId: null, role: 'user', preview: '有多少种排列？' },
  { id: 'first', parentId: 'q', role: 'assistant', preview: '第一种论证' },
  { id: 'second', parentId: 'q', role: 'assistant', preview: '第二种论证' }
].map((node) => ({ ...node, status: 'complete', createdAt: 1 }))

function setup() {
  const user = userEvent.setup()
  const actions: unknown[] = []
  let outline = nodes
  mockIPC((command, payload) => {
    if (command === 'branch_outline') return outline
    if (command === 'branch_action') {
      actions.push(payload)
      if ((payload as { action: { kind: string } }).action.kind === 'delete') outline = [nodes[0], nodes[2]]
      return
    }
    throw Error(command)
  })
  render(
    <Branches
      topic={topic}
      onClose={() => {}}
      onChanged={() => {}}
      onBranch={(id) => actions.push(['branch', id])}
      onLocate={(id) => actions.push(['locate', id])}
      onFocusComposer={() => actions.push('focus')}
    />
  )
  return { user, actions }
}

test('非当前分支的右键命令以所点消息为准，取消不触发切换，删除后即使当前路径未变也要重读分支图', async () => {
  const { user, actions } = setup()
  const answer = await screen.findByRole('button', { name: /第一种论证/ })
  await user.pointer({ target: answer, keys: '[MouseRight]' })
  await user.click(screen.getByRole('menuitem', { name: '删除分支' }))
  await user.click(screen.getByRole('button', { name: '取消' }))
  expect(actions).toEqual([])
  await user.pointer({ target: answer, keys: '[MouseRight]' })
  await user.click(screen.getByRole('menuitem', { name: '删除分支' }))
  const dialog = within(screen.getByRole('dialog', { name: '删除此分支？' }))
  await user.click(dialog.getByRole('button', { name: '删除分支' }))
  await screen.findByText(/0 分支 · 2 节点/)
  expect(actions).toEqual([
    { topicId: 't', messageId: 'first', action: { kind: 'delete', rangeIds: ['first'], awaitingInputOnly: false } }
  ])
  expect(screen.queryByRole('button', { name: /第一种论证/ })).toBeNull()
  expect(screen.getByRole('button', { name: /第二种论证/, current: true })).toBeTruthy()
})

test('共享问题只可复制，助手回答可预留分支并返回输入框，单击仍区分定位和换分支', async () => {
  const { user, actions } = setup()
  const question = await screen.findByRole('button', { name: /有多少种排列/ })
  await user.pointer({ target: question, keys: '[MouseRight]' })
  expect(screen.queryByRole('menuitem', { name: '删除分支' })).toBeNull()
  expect(screen.queryByRole('menuitem', { name: '分支' })).toBeNull()
  await user.click(screen.getByRole('menuitem', { name: '复制为新对话' }))
  await screen.findByText('已复制为新对话')
  const answer = screen.getByRole('button', { name: /第一种论证/ })
  await user.click(question)
  await user.click(answer)
  await user.keyboard('{Shift>}{F10}{/Shift}')
  await user.click(screen.getByRole('menuitem', { name: '分支' }))
  await screen.findByText('新分支已创建')
  expect(actions).toEqual([
    { topicId: 't', messageId: 'q', action: { kind: 'copy' } },
    ['locate', 'q'],
    ['branch', 'first'],
    { topicId: 't', messageId: 'first', action: { kind: 'reserve' } },
    'focus'
  ])
})
