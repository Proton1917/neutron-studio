// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import i18n from 'i18next'
import { initReactI18next } from 'react-i18next'
import { afterEach, beforeAll, expect, test, vi } from 'vitest'

import { installNavigation } from '../desktop/navigation'
import { install as installPreferences } from '../preferences'
import { createBridge } from '../runtime'
import { install, openLegacy } from './index'

beforeAll(async () => {
  await i18n.use(initReactI18next).init({ lng: 'zh-CN', resources: {}, interpolation: { escapeValue: false } })
})

afterEach(() => {
  cleanup()
  clearMocks()
  vi.unstubAllGlobals()
})

test('菜单在原版弹窗中只读展示记录，重复打开不叠加，关闭保留当前草稿', async () => {
  const user = userEvent.setup()
  const calls: string[] = []
  mockIPC((command) => {
    calls.push(command)
    if (command === 'legacy_assistants') return { wal: false, data: [{ id: 'a', name: '数学家' }] }
    if (command === 'legacy_topics') return { wal: false, data: [{ id: 'q', assistantId: 'a', name: '旧题' }] }
    if (command === 'legacy_messages')
      return {
        wal: false,
        data: {
          total: 1,
          pages: 1,
          branches: [],
          messages: [
            {
              id: 'r',
              createdAt: 10,
              role: 'assistant',
              model: '留档模型',
              status: 'success',
              parts: [
                {
                  kind: 'text',
                  text: '已保存的正文 [链接](https://example.invalid) ![图](https://example.invalid/image)'
                },
                {
                  kind: 'text',
                  text: '<img src="https://example.invalid/raw"><svg><image href="https://example.invalid/old" /></svg>'
                },
                {
                  kind: 'tool',
                  name: 'python_execute',
                  state: 'approval-requested',
                  input: '{"code":"print(42)"}',
                  output: null
                }
              ]
            }
          ]
        }
      }
    throw new Error('未授权操作')
  })

  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  const runtime = createBridge()
  installPreferences(runtime.bridge)
  install(runtime.bridge)
  const { PopupHost } = await import('@renderer/components/PopupHost')
  render(
    <>
      <textarea aria-label="当前对话" defaultValue="未发草稿" />
      <PopupHost />
    </>
  )
  const draft = screen.getByRole<HTMLTextAreaElement>('textbox', { name: '当前对话' })
  draft.focus()
  expect(calls).toEqual([])
  const closed = openLegacy()
  const repeat = openLegacy()
  await user.click(await screen.findByRole('button', { name: '旧题' }))
  await screen.findByText('留档模型')
  const dialog = screen.getByRole('dialog', { name: '旧版资料与导入' })
  expect(dialog.querySelector('img, image, a[href], iframe')).toBeNull()
  await user.click(screen.getByText('等待审批'))
  expect(dialog.textContent).toContain('print(42)')
  expect(screen.queryByRole('button', { name: /批准|运行|发送|删除/ })).toBeNull()
  await user.keyboard('{Escape}')
  await Promise.all([closed, repeat])
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  await waitFor(() => expect(document.activeElement).toBe(draft))
  expect(draft.value).toBe('未发草稿')
  expect(calls).toEqual(['legacy_assistants', 'legacy_topics', 'legacy_messages'])
})

async function openCatalog() {
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  const { bridge } = createBridge()
  installPreferences(bridge)
  installNavigation(bridge)
  install(bridge)
  const { PopupHost } = await import('@renderer/components/PopupHost')
  render(<PopupHost />)
  void openLegacy()
  await screen.findByRole('button', { name: '原题' })
  return userEvent.setup()
}

const catalog = {
  legacy_assistants: { wal: false, data: [{ id: 'a', name: '数学家' }] },
  legacy_topics: {
    wal: false,
    data: [
      { id: 'q', assistantId: 'a', name: '原题' },
      { id: 'archived', assistantId: 'a', name: '归档题', archived: true },
      { id: 'other', assistantId: null, name: '其他题' }
    ]
  }
}

function catalogResponse(command: string) {
  if (command === 'get_settings') {
    const model = {
      id: 'local',
      model: 'example',
      name: 'Example',
      protocol: 'chat',
      endpoint: 'http://127.0.0.1:8899/v1'
    }
    return { defaultModel: model.id, models: [model], proxy: '' }
  }
  if (command === 'read_records') return null
  if (command === 'has_api_key') return false
  if (command === 'library_change') return null
  if (command === 'library_index') {
    return {
      assistants: [{ id: 'rs-a', name: '数学家', prompt: '', createdAt: 1 }],
      topics: [{ id: 'rs-q', assistantId: 'rs-a', title: '原题', activeLeafId: 'rs-second', updatedAt: 2 }]
    }
  }
  throw new Error(command)
}

test('导入所选历史分支后，打开失败仅重试导航，并提示缺失附件', async () => {
  const requests: unknown[] = []
  const opened: string[] = []
  mockIPC((command, args) => {
    if (command === 'legacy_assistants' || command === 'legacy_topics') return catalog[command]
    if (command === 'legacy_messages') {
      const { branchId } = args as { branchId: string | null }
      return {
        wal: true,
        data: {
          active: 'first',
          selected: branchId ?? 'first',
          branches: [
            { id: 'first', createdAt: 1 },
            { id: 'second', createdAt: 2 }
          ],
          messages: [
            {
              id: branchId ?? 'first',
              createdAt: 1,
              role: 'assistant',
              status: 'success',
              parts: [{ kind: 'text', text: branchId ? '第二解' : '第一解' }]
            }
          ],
          total: 1,
          pages: 1
        }
      }
    }
    if (command === 'legacy_import') {
      requests.push(args)
      return {
        topicId: 'rs-q',
        assistantId: 'rs-a',
        imported: 1,
        existing: 0,
        messages: 3,
        attachments: 1,
        missingAttachments: 2,
        wal: false
      }
    }
    return catalogResponse(command)
  })
  const user = await openCatalog()
  const changes: string[] = []
  window.api.dataApi.onDataChanged((effects) => changes.push(...effects.map((item) => item.endpoint)))
  window.api.ipcApi.on('navigation.conversation_focus_or_open_requested', (event) => {
    const { target, requestId } = event as { target: { conversationId: string }; requestId: string }
    opened.push(target.conversationId)
    void window.api.ipcApi.request('navigation.report_conversation_ownership', {
      requestId,
      ownsTarget: opened.length > 1
    })
  })
  await user.click(screen.getByRole('button', { name: '原题' }))
  await user.click(await screen.findByRole('button', { name: '下一分支' }))
  await screen.findByText('第二解')
  await user.click(await screen.findByRole('button', { name: '导入并继续' }))
  await screen.findByText(/打开分支 2/)
  expect(screen.getByText(/一并读取旧版写入日志中已提交/)).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '取消' }))
  expect(requests).toEqual([])
  await user.click(screen.getByRole('button', { name: '导入并继续' }))
  await user.click(screen.getByRole('button', { name: '确认导入' }))
  expect((await screen.findByRole('alert')).textContent).toContain('资料已导入')
  expect(changes).toEqual(
    expect.arrayContaining([
      '/assistants',
      '/topics',
      '/topics/:topicId/messages',
      '/topics/:topicId/tree',
      '/tags',
      '/groups',
      '/pins',
      '/ai-usage-records'
    ])
  )
  await user.click(screen.getByRole('button', { name: '重新打开话题' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(requests).toEqual([{ topicId: 'q', assistantId: null, branchId: 'second' }])
  expect(opened).toEqual(['rs-q', 'rs-q'])
  const { toast } = await import('@renderer/services/toast')
  expect(toast.getToastQueue().toasts.at(-1)).toMatchObject({
    type: 'warning',
    description: expect.stringContaining('2 个附件')
  })
  toast.closeAll()
})

test('筛选只影响浏览，批量确认显示实际范围，失败后可以取消并重新选择', async () => {
  const requests: unknown[] = []
  mockIPC((command, args) => {
    if (command === 'legacy_assistants' || command === 'legacy_topics') return catalog[command]
    if (command === 'legacy_import') {
      requests.push(args)
      throw new Error('旧版资料已变更')
    }
    throw new Error(command)
  })
  const user = await openCatalog()
  await user.click(screen.getByRole('button', { name: '数学家' }))
  await user.type(screen.getByLabelText('筛选旧话题'), '原题')
  await user.click(screen.getByRole('button', { name: '导入此助手' }))
  await screen.findByText(/助手「数学家」及其全部 2 个话题/)
  await user.click(screen.getByRole('button', { name: '确认导入' }))
  expect((await screen.findByRole('alert')).textContent).toContain('旧版资料已变更')
  await user.click(screen.getByRole('button', { name: '取消' }))
  await user.click(screen.getByRole('button', { name: '导入全部' }))
  await screen.findByText(/全部助手和话题（共 3 个话题）/)
  await user.click(screen.getByRole('button', { name: '确认导入' }))
  await screen.findByRole('alert')
  expect(requests).toEqual([
    { assistantId: 'a', topicId: null, branchId: null },
    { assistantId: null, topicId: null, branchId: null }
  ])
  await user.click(screen.getByRole('button', { name: '取消' }))
  await user.click(screen.getByRole('button', { name: '关闭旧版资料' }))
})

test('批量导入期间不会重复提交，没有可打开的话题时提示归档位置', async () => {
  let finish!: () => void
  const pending = new Promise<void>((resolve) => {
    finish = resolve
  })
  let imports = 0
  mockIPC(async (command) => {
    if (command === 'legacy_assistants' || command === 'legacy_topics') return catalog[command]
    if (command !== 'legacy_import') return catalogResponse(command)
    imports++
    await pending
    return {
      topicId: null,
      assistantId: null,
      imported: 0,
      existing: 3,
      messages: 0,
      attachments: 0,
      missingAttachments: 0,
      wal: true
    }
  })
  const user = await openCatalog()
  await user.click(screen.getByRole('button', { name: '导入全部' }))
  const button = screen.getByRole<HTMLButtonElement>('button', { name: '确认导入' })
  await user.dblClick(button)
  await user.keyboard('{Escape}')
  expect(button.disabled).toBe(true)
  expect(imports).toBe(1)
  finish()
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  const { toast } = await import('@renderer/services/toast')
  const result = toast.getToastQueue().toasts.at(-1)?.description
  expect(result).toContain('已存在 3 个话题')
  expect(result).toContain('设置 → 归档')
  expect(result).toContain('已读取旧版写入日志中已提交的记录')
  toast.closeAll()
})
