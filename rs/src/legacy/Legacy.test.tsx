// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, test } from 'vitest'

import { Legacy } from './Legacy'

afterEach(() => {
  cleanup()
  clearMocks()
})

test('旧消息只读显示工具、模型和数学内容，选择其他分支不会继续执行记录中的代码', async () => {
  const user = userEvent.setup()
  mockIPC((command, args) => {
    if (command === 'legacy_assistants') return { wal: true, data: [{ id: 'a', name: '数学家' }] }
    if (command === 'legacy_topics')
      return {
        data: [
          { id: 't', assistantId: 'a', name: '矩形覆盖' },
          { id: 'old', assistantId: null, archived: true, name: '其他话题' }
        ]
      }
    if (command !== 'legacy_messages') throw new Error('意外操作')
    const selected = (args as { branchId: string | null }).branchId ?? 'answer'
    return {
      data: {
        active: 'answer',
        selected,
        total: 1,
        pages: 1,
        branches: [
          { id: 'answer', createdAt: 1 },
          { id: 'other', createdAt: 2 }
        ],
        messages: [
          {
            id: selected,
            role: 'assistant',
            status: 'success',
            createdAt: 1,
            model: '旧模型',
            parts:
              selected === 'answer'
                ? [
                    {
                      kind: 'tool',
                      name: 'python',
                      id: 'call-1',
                      state: 'output-available',
                      input: 'print(7)',
                      output: '7',
                      error: null
                    },
                    {
                      kind: 'text',
                      text: '$5 \\times 5$\n\n![图](https://example.invalid/image)\n\n```python\nprint(42)\n```'
                    }
                  ]
                : [{ kind: 'text', text: '另一个答案' }]
          }
        ]
      }
    }
  })
  const { container } = render(<Legacy />)
  await user.selectOptions(await screen.findByLabelText('旧版助手'), 'a')
  expect(screen.queryByText(/其他话题/)).toBeNull()
  await user.selectOptions(screen.getByLabelText('旧版话题'), 't')
  await screen.findByText('旧模型')
  expect(screen.getByRole('status').textContent).toContain('最新记录')
  expect(container.querySelector('math')).toBeTruthy()
  expect(container.querySelector('img, a[href]')).toBeNull()
  expect(screen.queryByRole('button', { name: /运行|执行|批准|重试|删除/ })).toBeNull()
  const toggle = screen.getByRole('button', { name: /工具 · python/ })
  expect(toggle.getAttribute('aria-expanded')).toBe('false')
  toggle.focus()
  await user.keyboard('{Enter}')
  expect(toggle.getAttribute('aria-expanded')).toBe('true')
  expect(document.getElementById(toggle.getAttribute('aria-controls')!)?.hidden).toBe(false)
  expect(screen.getByRole('region').textContent).toContain('call-1')
  expect(screen.getByRole('region').textContent).toContain('print(7)')
  await user.keyboard(' ')
  expect(toggle.getAttribute('aria-expanded')).toBe('false')
  await user.selectOptions(screen.getByLabelText('历史分支'), 'other')
  await screen.findByText('另一个答案')
  expect(screen.queryByText(/工具 · python/)).toBeNull()
  await user.click(screen.getByRole('button', { name: '上一分支' }))
  await screen.findByText('旧模型')
  await user.click(screen.getByRole('button', { name: '下一分支' }))
  await screen.findByText('另一个答案')
  await user.click(screen.getByRole('button', { name: '刷新旧资料' }))
  await screen.findByText(/工具 · python/)
  expect((screen.getByLabelText('历史分支') as HTMLSelectElement).value).toBe('answer')
})

test('缺失旧库时只读面板可刷新重试', async () => {
  const user = userEvent.setup()
  mockIPC(async () => {
    throw new Error('未找到旧版资料库')
  })
  render(<Legacy />)
  expect((await screen.findByRole('alert')).textContent).toContain('未找到旧版资料库')
  mockIPC(() => ({ data: [] }))
  await user.click(screen.getByRole('button', { name: '刷新旧资料' }))
  await screen.findByText('没有匹配的话题')
  expect(screen.queryByRole('alert')).toBeNull()
})

test('长对话可以直接跳到最早和最新一页，保留选中的分支和工具审批记录', async () => {
  const user = userEvent.setup()
  mockIPC((command, args) => {
    if (command === 'legacy_assistants') return { data: [] }
    if (command === 'legacy_topics')
      return {
        data: [{ id: 't', name: '旧对话', modelId: 'example::old', modelName: '自定义模型' }]
      }
    if (command !== 'legacy_messages') throw new Error('意外操作')
    const { branchId, page } = args as { branchId: string | null; page: number }
    const selected = branchId || 'a'
    const text = selected === 'a' ? '默认分支' : page === 250 ? '第一条提问' : '另一分支最新回答'
    return {
      data: {
        active: 'a',
        selected,
        total: 10003,
        pages: 251,
        branches: [
          { id: 'a', createdAt: 1 },
          { id: 'b', createdAt: 2 }
        ],
        messages: [
          {
            id: 'm',
            role: 'assistant',
            status: 'success',
            createdAt: 2,
            parts: [
              { kind: 'text', text },
              {
                kind: 'tool',
                name: 'python',
                wire: 'mcp__lab__python',
                server: '实验室',
                id: 'request',
                reason: '未获准运行',
                state: 'output-denied',
                input: '{}',
                output: null,
                error: null
              },
              { kind: 'tool', name: 'python', state: 'preliminary', input: '{}', output: '处理中', error: null }
            ]
          }
        ]
      }
    }
  })
  render(<Legacy />)
  await user.selectOptions(await screen.findByLabelText('旧版话题'), 't')
  await screen.findByText('默认分支')
  expect(screen.getByText(/自定义模型/).textContent).toContain('example::old')
  await user.selectOptions(screen.getByLabelText('历史分支'), 'b')
  await screen.findByText('另一分支最新回答')
  await user.click(screen.getByRole('button', { name: '最早一页' }))
  await screen.findByText('第一条提问')
  await user.click(screen.getByRole('button', { name: '最新一页' }))
  await screen.findByText('另一分支最新回答')
  await user.click(screen.getByText(/实验室.*python/))
  expect(screen.getByText('已拒绝')).toBeTruthy()
  expect(screen.getByText('未获准运行')).toBeTruthy()
  expect(screen.getByText(/mcp__lab__python/)).toBeTruthy()
  expect(screen.getByText('临时结果')).toBeTruthy()
})

test('打开归档工具记录可以阅读完整代码和结果，不能重新执行或丢失额外参数', async () => {
  const user = userEvent.setup()
  const code = 'for i in range(2):\n    print(i)'
  const extra = JSON.stringify({ code, timeout: 120000 })
  mockIPC((command) => {
    if (command === 'legacy_assistants') return { data: [{ id: 'a', name: '数学家' }] }
    if (command === 'legacy_topics')
      return {
        data: [
          { id: 't', name: '公开工具', assistantId: 'a', archived: true },
          { id: 'u', name: '其他话题', assistantId: 'a' }
        ]
      }
    if (command !== 'legacy_messages') throw new Error('意外操作')
    return {
      data: {
        total: 1,
        pages: 1,
        branches: [],
        messages: [
          {
            id: 'm',
            role: 'assistant',
            status: 'success',
            createdAt: 1,
            parts: [JSON.stringify({ code }), extra].map((input, i) => ({
              kind: 'tool',
              name: 'python_execute',
              input,
              output: '0\n1',
              state: 'output-available',
              id: 'call-' + i
            }))
          }
        ]
      }
    }
  })
  render(<Legacy />)
  await user.click(await screen.findByRole('button', { name: '数学家' }))
  await user.type(await screen.findByLabelText('筛选旧话题'), '公开')
  expect(screen.queryByRole('option', { name: '其他话题' })).toBeNull()
  await user.click(screen.getByRole('button', { name: '已归档 · 公开工具' }))
  for (const title of await screen.findAllByText(/python_execute/)) await user.click(title)
  const content = screen.getByRole('region').textContent
  expect(content).toContain(code)
  expect(content).toContain(extra)
  expect(content).toContain('0\n1')
  expect(screen.queryByRole('button', { name: /运行|执行|批准|重试|删除/ })).toBeNull()
  await user.click(screen.getByRole('button', { name: '返回话题列表' }))
  expect(screen.getByRole('button', { name: '数学家', pressed: true })).toBeTruthy()
  expect(screen.queryByRole('button', { name: '其他话题' })).toBeNull()
})
