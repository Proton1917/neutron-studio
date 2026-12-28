// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import i18next, { createInstance } from 'i18next'
import { I18nextProvider, initReactI18next } from 'react-i18next'
import { afterEach, beforeAll, expect, test } from 'vitest'

import { ImportedStatusBlock } from '@renderer/components/chat/messages/blocks/ImportedStatusBlock'
import translations from '@renderer/i18n/locales/zh-cn.json'

import { registerImportMessages } from './importMessages'
import { Legacy } from './Legacy'

beforeAll(async () => {
  await i18next.use(initReactI18next).init({ lng: 'zh-CN', resources: { 'zh-CN': { translation: translations } } })
  registerImportMessages()
})

afterEach(() => {
  cleanup()
  clearMocks()
})

test('主聊天直接显示旧版缺失附件的文件名，文件名中的标签不解释为 HTML', () => {
  const status = '未能导入旧版附件：<img src=x>.pdf'
  const { container } = render(<ImportedStatusBlock status={status} />)
  expect(screen.getByText(status)).toBeTruthy()
  expect(container.querySelector('img')).toBeNull()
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
  expect(screen.getByLabelText<HTMLSelectElement>('历史分支').value).toBe('answer')
})

test('预览只读所点的原始附件位置，收起后释放内容，损坏和缺失时可重试', async () => {
  const user = userEvent.setup()
  const reads: unknown[] = []
  mockIPC((command, args) => {
    if (command === 'legacy_assistants') return { data: [] }
    if (command === 'legacy_topics') return { data: [{ id: 't', name: '旧对话' }] }
    if (command === 'legacy_messages')
      return {
        data: {
          branches: [],
          total: 1,
          pages: 1,
          messages: [
            {
              id: 'm',
              role: 'user',
              status: 'success',
              createdAt: 1,
              parts: [
                { kind: 'attachment', index: 1, name: '同名.txt' },
                { kind: 'attachment', index: 4, name: '同名.txt' },
                { kind: 'attachment', index: 7, name: '图.png' }
              ]
            }
          ]
        }
      }
    if (command !== 'legacy_attachment') throw new Error('未授权的操作')
    reads.push(args)
    const { index } = args as { index: number }
    if (index === 1) throw new Error('旧版附件缺失')
    if (index === 7) return { name: '图.png', mime: 'image/png', data: 'iVBORw0KGgo=' }
    return { name: '同名.txt', mime: 'text/plain', data: '<img src="https://example.invalid">' }
  })
  const { container } = render(<Legacy />)
  await user.selectOptions(await screen.findByLabelText('旧版话题'), 't')
  const [first, second] = await screen.findAllByRole('button', { name: '同名.txt' })
  expect(reads).toHaveLength(0)
  await user.click(second)
  await screen.findByText('<img src="https://example.invalid">')
  expect(container.querySelector('img, a[href]')).toBeNull()
  expect(reads).toEqual([{ topicId: 't', messageId: 'm', index: 4 }])
  await user.click(second)
  expect(screen.queryByText(/https:/)).toBeNull()
  await user.click(first)
  expect((await screen.findByRole('alert')).textContent).toContain('缺失')
  await user.click(first)
  const image = screen.getByRole('button', { name: '图.png' })
  image.focus()
  await user.keyboard('{Enter}')
  const img = await screen.findByRole('img', { name: '图.png' })
  expect(img.getAttribute('src')).toBe('data:image/png;base64,iVBORw0KGgo=')
  fireEvent.error(img)
  expect(screen.getByRole('alert').textContent).toContain('损坏')
  await user.click(image)
  await user.click(image)
  await screen.findByRole('img', { name: '图.png' })
  await user.click(screen.getByRole('button', { name: '返回话题列表' }))
  expect(screen.queryByRole('img', { name: '图.png' })).toBeNull()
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
test('旧版 Pro 保留分节、计时与估计标记，展开公式时不加载历史外链', async () => {
  const i18n = createInstance()
  await i18n.init({ lng: 'zh-CN', resources: { 'zh-CN': { translation: translations } }, keySeparator: false })
  const user = userEvent.setup()
  const calls: string[] = []
  const text =
    '**核对素数定义**\n\n素数恰有两个正因数。\n\n**核实偶数反例**\n\n$2$ 是偶素数。' +
    '\n\n<img src="https://example.invalid/raw"> [链接](https://example.invalid) ![图](https://example.invalid/pic)'
  const answer = {
    id: 'a',
    role: 'assistant',
    status: 'success',
    createdAt: 1,
    model: 'DeepSeek V4.1 Flash 1214',
    proMode: true,
    thinkingTokens: { count: 25, estimated: false },
    parts: [
      { kind: 'thinking', text, summary: true, thinkingMs: 4040 },
      { kind: 'text', text: '并非如此。' }
    ]
  }
  mockIPC((command) => {
    calls.push(command)
    if (command === 'legacy_assistants') return { data: [{ id: 'a', name: '数学家' }] }
    if (command === 'legacy_topics') return { data: [{ id: 't', name: '素数', assistantId: 'a' }] }
    if (command !== 'legacy_messages') throw new Error('意外操作')
    const estimated = {
      ...answer,
      id: 'b',
      model: 'GPT-5.5 Pro',
      modelId: 'openai::gpt-5.5-pro',
      proMode: undefined,
      thinkingTokens: { count: 1251, estimated: true },
      parts: [{ kind: 'thinking', text: '验证边界。', summary: false }]
    }
    return { data: { total: 2, pages: 1, branches: [], messages: [answer, estimated] } }
  })
  render(
    <I18nextProvider i18n={i18n}>
      <Legacy />
    </I18nextProvider>
  )
  await user.click(await screen.findByRole('button', { name: '素数' }))
  const section = await screen.findByRole('button', { name: /Reasoned.*4\.0 秒.*25 tokens/ })
  expect(screen.getAllByText('Pro')).toHaveLength(2)
  expect(screen.getByText('GPT-5.5')).toBeTruthy()
  expect(screen.getByRole('button', { name: /Reasoned.*≈1\.3k tokens/ })).toBeTruthy()
  expect(screen.getByText('并非如此。')).toBeTruthy()
  expect(section.getAttribute('aria-expanded')).toBe('false')
  expect(screen.queryByText('核对素数定义')).toBeNull()
  await user.click(section)
  expect(screen.getByText('核对素数定义')).toBeTruthy()
  expect(screen.getByText('核实偶数反例')).toBeTruthy()
  const panel = screen.getByRole('region', { name: '旧版消息' })
  expect(panel.querySelector('math')).toBeTruthy()
  expect(panel.querySelector('img, a[href], iframe, script')).toBeNull()
  await user.keyboard('{Enter}')
  expect(section.getAttribute('aria-expanded')).toBe('false')
  expect(calls).toEqual(['legacy_assistants', 'legacy_topics', 'legacy_messages'])
})
