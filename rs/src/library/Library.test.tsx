// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeAll, expect, test, vi } from 'vitest'

import { Library, type LibraryHandle, type LibraryIndex } from './Library'

const index: LibraryIndex = {
  assistants: [
    { id: 'a', name: '数学家', prompt: '', createdAt: 1 },
    { id: 'b', name: '助手', prompt: '', createdAt: 2 }
  ],
  topics: [
    { id: 't', assistantId: 'a', title: '矩形覆盖', activeLeafId: 'answer', updatedAt: 3, archived: false },
    { id: 'other', assistantId: 'b', title: '旧问题', activeLeafId: 'prior', updatedAt: 4, archived: true }
  ],
  topicId: 't'
}

beforeAll(() => {
  // jsdom does not implement dialog display or measuring layout.
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    }
  )
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true
  }
  HTMLDialogElement.prototype.close = function () {
    this.open = false
  }
})

afterEach(() => {
  cleanup()
  clearMocks()
})

test('侧栏只过滤当前助手的话题，双击改名后可取消，也可用回车保存', async () => {
  const user = userEvent.setup()
  const requests: unknown[] = []
  mockIPC((_, payload) => {
    requests.push(payload)
    return null
  })
  render(<Library {...index} onOpen={() => {}} onChanged={() => {}} />)
  await user.click(screen.getByRole('button', { name: '数学家' }))
  const topic = () => screen.getByRole('button', { name: '矩形覆盖' })
  expect(document.activeElement).toBe(topic())
  const search = screen.getByRole('searchbox', { name: '搜索对话' })
  await user.type(search, '旧问题')
  expect(screen.getByRole('status').textContent).toBe('暂无对话')
  await user.clear(search)
  await user.dblClick(topic())
  await user.keyboard('取消改名{Escape}')
  expect(requests).toEqual([])
  expect(document.activeElement).toBe(topic())
  await user.dblClick(topic())
  await user.keyboard('最小矩形覆盖{Enter}')
  await waitFor(() => expect(requests).toEqual([{ change: { kind: 'renameTopic', id: 't', title: '最小矩形覆盖' } }]))
})

test('取消永久删除不会移除话题，保存失败时保留名称并显示错误', async () => {
  const user = userEvent.setup()
  const requests: unknown[] = []
  mockIPC(async (_, payload) => {
    requests.push(payload)
    throw new Error('记录已不存在')
  })
  render(<Library {...index} onOpen={() => {}} onChanged={() => {}} />)
  await user.click(screen.getByRole('radio', { name: '话题' }))
  await user.click(screen.getByRole('button', { name: /管理话题/ }))
  await user.click(screen.getByRole('button', { name: '删除话题' }))
  await user.click(screen.getByRole('button', { name: '取消' }))
  expect(requests).toEqual([])
  await user.click(screen.getByRole('button', { name: /管理话题/ }))
  await user.type(screen.getByLabelText('话题名称'), '问题')
  await user.click(screen.getByRole('button', { name: '保存' }))
  expect((await screen.findByRole('alert')).textContent).toContain('记录已不存在')
  expect((screen.getByLabelText('话题名称') as HTMLInputElement).value).toBe('矩形覆盖问题')
  expect(requests).toEqual([{ change: { kind: 'renameTopic', id: 't', title: '矩形覆盖问题' } }])
})

test('创建助手后打开同一事务创建的首个话题', async () => {
  const user = userEvent.setup()
  let destination: string | undefined
  mockIPC((cmd, payload) => {
    expect(cmd).toBe('library_change')
    expect(payload).toEqual({ change: { kind: 'createAssistant', name: '几何学家', prompt: '证明最优性' } })
    return 'first'
  })
  render(
    <Library
      {...index}
      onOpen={() => {}}
      onChanged={(id) => {
        destination = id
      }}
    />
  )
  await user.click(screen.getByRole('button', { name: '新建助手' }))
  await user.type(screen.getByLabelText('助手名称'), '几何学家')
  await user.type(screen.getByLabelText('系统提示词'), '证明最优性')
  await user.click(screen.getByRole('button', { name: '创建' }))
  expect(destination).toBe('first')
  expect(screen.queryByRole('dialog')).toBeNull()
})

test('从归档列表恢复其他话题时打开被恢复的话题', async () => {
  const user = userEvent.setup()
  let destination: string | undefined
  mockIPC((cmd, payload) => {
    expect(cmd).toBe('library_change')
    expect(payload).toEqual({ change: { kind: 'archiveTopic', id: 'prior', archived: false } })
    return 'prior'
  })
  const archived = { ...index.topics[0], id: 'prior', title: '历史话题', archived: true }
  render(
    <Library
      {...index}
      topics={[...index.topics, archived]}
      onOpen={() => {}}
      onChanged={(id) => {
        destination = id
      }}
    />
  )
  await user.click(screen.getByRole('radio', { name: '话题' }))
  await user.click(screen.getByRole('button', { name: '已归档' }))
  expect(screen.queryByText('矩形覆盖')).toBeNull()
  await user.click(screen.getByRole('button', { name: '恢复话题' }))
  expect(destination).toBe('prior')
})

test('侧栏搜索使已有查询获得焦点并全选，便于键盘替换', async () => {
  const ref: { current: LibraryHandle | null } = { current: null }
  const user = userEvent.setup()
  mockIPC(() => [])
  render(<Library ref={ref} {...index} onOpen={() => {}} onChanged={() => {}} />)
  await user.click(screen.getByRole('radio', { name: '话题' }))
  const input = screen.getByRole<HTMLInputElement>('searchbox')
  await user.type(input, '数学')
  await user.tab()
  ref.current!.search()
  await waitFor(() => expect(document.activeElement).toBe(input))
  await user.keyboard('矩形')
  expect(input.value).toBe('矩形')
})

test('从键盘打开删除确认时焦点停在取消，回车不会删除话题', async () => {
  const user = userEvent.setup()
  const changes: unknown[] = []
  mockIPC((_, payload) => {
    changes.push(payload)
  })
  render(<Library {...index} onOpen={() => {}} onChanged={() => {}} />)
  await user.click(screen.getByRole('radio', { name: '话题' }))
  await user.click(screen.getByRole('button', { name: /管理话题/ }))
  screen.getByRole('button', { name: '删除话题' }).focus()
  await user.keyboard('{Enter}')
  expect(document.activeElement).toBe(screen.getByRole('button', { name: '取消' }))
  await user.keyboard('{Enter}')
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(changes).toEqual([])
})

test('键盘可从搜索框进入结果，Esc 先清空搜索并保留侧栏', async () => {
  const user = userEvent.setup()
  let dismissed = false
  render(
    <div
      onKeyDown={(event) => {
        if (event.key === 'Escape' && !event.defaultPrevented) dismissed = true
      }}>
      <Library {...index} onOpen={() => {}} onChanged={() => {}} />
    </div>
  )
  await user.click(screen.getByRole('radio', { name: '话题' }))
  const field = screen.getByRole<HTMLInputElement>('searchbox')
  await user.type(field, '矩形')
  const result = await screen.findByRole('button', { name: '矩形覆盖' })
  await user.keyboard('{ArrowDown}')
  expect(document.activeElement).toBe(result)
  await user.keyboard('{Escape}')
  expect(field.value).toBe('')
  expect(document.activeElement).toBe(field)
  expect(dismissed).toBe(false)
  await user.keyboard('{Escape}')
  expect(dismissed).toBe(true)
})

test('全局搜索跳转到其他助手的归档话题时，不受原助手的侧栏筛选限制', async () => {
  const user = userEvent.setup()
  const view = render(<Library {...index} onOpen={() => {}} onChanged={() => {}} />)
  await user.click(screen.getByRole('radio', { name: '话题' }))
  await user.type(screen.getByRole('searchbox'), '矩形')
  view.rerender(<Library {...index} topicId="other" onOpen={() => {}} onChanged={() => {}} />)
  expect(screen.getByRole('button', { name: '旧问题' }).getAttribute('aria-current')).toBe('page')
})

test('按快捷键在当前助手的未归档话题间循环，改名时不切换目标', async () => {
  const user = userEvent.setup()
  const opened: string[] = []
  const topics = [
    ...index.topics,
    { ...index.topics[0], id: 'history', title: '已归档的计算', archived: true },
    { ...index.topics[0], id: 'second', title: '第二题' }
  ]
  render(<Library {...index} topics={topics} onOpen={(id) => opened.push(id)} onChanged={() => {}} />)
  await user.keyboard('{Meta>}{Alt>}{ArrowUp}{ArrowDown}{/Alt}{/Meta}')
  expect(opened).toEqual(['second', 'second'])
  await user.keyboard('{Meta>}t{/Meta}')
  expect((screen.getByLabelText('话题名称') as HTMLInputElement).value).toBe('矩形覆盖')
  await user.keyboard('{Meta>}{Alt>}{ArrowDown}{/Alt}{/Meta}')
  expect(opened).toHaveLength(2)
})

test('输入法确认候选字时不会提前提交行内改名，随后回车才保存', async () => {
  const user = userEvent.setup()
  const requests: unknown[] = []
  mockIPC((_, payload) => {
    requests.push(payload)
    return null
  })
  render(<Library {...index} onOpen={() => {}} onChanged={() => {}} />)
  await user.click(screen.getByRole('radio', { name: '话题' }))
  await user.dblClick(screen.getByRole('button', { name: '矩形覆盖' }))
  const field = screen.getByLabelText('编辑对话名')
  fireEvent.compositionStart(field)
  fireEvent.change(field, { target: { value: '证明' } })
  fireEvent.compositionEnd(field)
  fireEvent.keyDown(field, { key: 'Enter' })
  expect(document.activeElement).toBe(field)
  expect(requests).toEqual([])
  await user.keyboard('{Enter}')
  expect(requests).toEqual([{ change: { kind: 'renameTopic', id: 't', title: '证明' } }])
})

test('行内改名失败时原地保留草稿，回车能重试同一话题', async () => {
  const user = userEvent.setup()
  let failed = false
  let saved: unknown
  mockIPC((_, payload) => {
    if (!failed) {
      failed = true
      throw new Error('数据库忙')
    }
    saved = payload
    return null
  })
  render(<Library {...index} onOpen={() => {}} onChanged={() => {}} />)
  await user.click(screen.getByRole('radio', { name: '话题' }))
  await user.dblClick(screen.getByRole('button', { name: '矩形覆盖' }))
  await user.keyboard('新标题{Enter}')
  expect((await screen.findByRole('alert')).textContent).toContain('数据库忙')
  expect((screen.getByLabelText('编辑对话名') as HTMLInputElement).value).toBe('新标题')
  await user.keyboard('{Enter}')
  expect(saved).toEqual({ change: { kind: 'renameTopic', id: 't', title: '新标题' } })
  expect(screen.queryByRole('alert')).toBeNull()
})

test('切换助手的快捷键复用空白话题，不打开归档或重复新建', async () => {
  const user = userEvent.setup()
  const opened: string[] = []
  const writes: unknown[] = []
  mockIPC((_, payload) => {
    writes.push(payload)
    return 'created'
  })
  const blank = { ...index.topics[1], id: 'blank', title: '新话题', activeLeafId: null, archived: false }
  render(<Library {...index} topics={[...index.topics, blank]} onOpen={(id) => opened.push(id)} onChanged={() => {}} />)
  await user.keyboard('{Meta>}{Alt>}{ArrowRight}{/Alt}{/Meta}')
  expect(opened).toEqual(['blank'])
  expect(writes).toEqual([])
})
