// @vitest-environment jsdom
import { File as NodeFile } from 'node:buffer'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, render, renderHook, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import i18n from 'i18next'
import { initReactI18next } from 'react-i18next'
import { afterEach, beforeAll, beforeEach, expect, test, vi } from 'vitest'

import translations from '@renderer/i18n/locales/zh-cn.json'
import { ipcApi } from '@renderer/ipc'
import { buildFilePartsForAttachments } from '@renderer/utils/file/buildFileParts'
import { toComposerAttachments } from '@renderer/utils/message/composerAttachment'
import { readCherryMeta } from '@shared/data/types/uiParts'
import { AbsoluteFilePathSchema } from '@shared/types/file'
import { createFilePathHandle } from '@shared/utils/file'

import { DOCX_MIME, readAttachment } from '../../src/composer/attachments'
import { registerImportMessages } from '../../src/legacy/importMessages'
import type { Attachment, ModelConfig } from '../../src/types'
import { install as installPreferences } from '../preferences'
import { createBridge } from '../runtime'
import { renderDocxLayout } from './docxLayout'
import { fileParts, install, resolveAttachments } from './index'
import { entry, get } from './registry'

const bytes = readFileSync(resolve(import.meta.dirname, '../../tests/compare/fixtures/04.docx'))
const original = { name: '方格.DOCX', mime: DOCX_MIME, data: bytes.toString('base64') }
const text = '方格覆盖\n排列数\t120\n5!=120'
const model: ModelConfig = {
  id: 'local',
  model: 'local',
  name: '本地模型',
  protocol: 'chat',
  endpoint: 'http://127.0.0.1',
  temperature: null,
  maxTokens: null,
  contextWindow: null,
  effort: null,
  provider: null,
  vision: true,
  pdf: true,
  tools: false,
  retries: 0,
  maxToolRounds: 1
}

vi.mock('./docxLayout', () => ({ renderDocxLayout: vi.fn() }))

async function savedFiles(attachments: Attachment[]) {
  const { PopupHost } = await import('@renderer/components/PopupHost')
  render(<PopupHost />)
  const id = crypto.randomUUID()
  mockIPC((command, args) => {
    if (command === 'file_index')
      return attachments.map(({ name, mime }, index) => ({
        name,
        mime,
        createdAt: 1,
        size: bytes.length,
        messageId: id,
        index
      }))
    if (command === 'file_attachment') return attachments[(args as { index: number }).index]
    throw new Error(command)
  })
  return fileParts({ id, attachments, createdAt: 1 })
}

beforeAll(async () => {
  await i18n
    .use(initReactI18next)
    .init({ lng: 'zh-CN', keySeparator: false, resources: { 'zh-CN': { translation: translations } } })
  registerImportMessages()
  const { bridge } = createBridge()
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  installPreferences(bridge)
  install(bridge)
})

beforeEach(() => {
  vi.stubGlobal('File', NodeFile)
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
})
afterEach(() => {
  cleanup()
  clearMocks()
  vi.mocked(renderDocxLayout).mockReset()
  vi.unstubAllGlobals()
})

test('仅正文历史不会自动附带图像，并排只提供共同支持的方式，转换不改变原件或同名文件顺序', async () => {
  const user = userEvent.setup()
  const second = { ...original }
  const parts = await savedFiles([original, second])
  const textModel = { ...model, vision: false, pdf: false }
  expect(await resolveAttachments(parts, [model, textModel])).toEqual([original, second])
  expect(screen.queryByRole('dialog')).toBeNull()
  const image = readFileSync(resolve(import.meta.dirname, '../../../build/icons/128x128.png')).toString('base64')
  const layout = { pages: 1, content: [image] }
  vi.mocked(renderDocxLayout).mockResolvedValueOnce(layout)
  const sending = resolveAttachments(parts, [model, { ...model, protocol: 'xai', name: '视觉模型' }])
  await screen.findByRole('dialog', { name: '选择 Word 发送方式' })
  expect(screen.getByRole('radiogroup', { name: '2. 方格.DOCX' })).toBeTruthy()
  expect(screen.queryByRole('radio', { name: /PDF/ })).toBeNull()
  expect(screen.getAllByRole('radio', { name: '仅正文', checked: true })).toHaveLength(2)
  expect(screen.getByText(/按视觉输入计费/)).toBeTruthy()
  await user.click(screen.getAllByRole('radio', { name: '按页发送图片' })[1])
  await user.click(screen.getByRole('button', { name: '确认发送' }))
  expect(await sending).toEqual([original, { ...second, layout: { format: 'images', ...layout } }])
  expect(await resolveAttachments(parts)).toEqual([original, second])
})

test('编辑原 Word 附件保留已选 PDF；确认改为正文后不沿用 PDF', async () => {
  const user = userEvent.setup()
  const pdf = readFileSync(resolve(import.meta.dirname, '../../tests/compare/fixtures/03.pdf')).toString('base64')
  const previous = { ...original, layout: { format: 'pdf' as const, pages: 1, content: [pdf] } }
  const parts = await savedFiles([previous])
  const reuse = resolveAttachments(parts, [model])
  await screen.findByRole('radio', { name: '保留版式的 PDF', checked: true })
  await user.click(screen.getByRole('button', { name: '确认发送' }))
  expect(await reuse).toEqual([previous])
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  const edit = resolveAttachments(parts, [{ ...model, pdf: false, vision: false }])
  expect((await screen.findByRole('status')).textContent).toContain('当前模型不支持上次的发送方式')
  expect(screen.getByRole('radio', { name: '仅正文', checked: true })).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '确认发送' }))
  expect(await edit).toEqual([original])
  expect(await resolveAttachments(parts)).toEqual([previous])
})

test('排版失败可换方式；取消运行中的排版会停止任务，保留原附件', async () => {
  const user = userEvent.setup()
  const parts = await savedFiles([original])
  vi.mocked(renderDocxLayout).mockRejectedValueOnce(new Error('超过页数上限'))
  let rendering: AbortSignal | undefined
  vi.mocked(renderDocxLayout).mockImplementationOnce((_data, _format, signal) => {
    rendering = signal
    return new Promise((_resolve, reject) => signal?.addEventListener('abort', () => reject(signal.reason)))
  })
  const cancelled = expect(resolveAttachments(parts, [model])).rejects.toThrow('已取消发送')
  await user.click(await screen.findByRole('radio', { name: '保留版式的 PDF' }))
  await user.click(screen.getByRole('button', { name: '确认发送' }))
  expect((await screen.findByRole('alert')).textContent).toContain('超过页数上限')
  await user.click(screen.getByRole('radio', { name: '按页发送图片' }))
  await user.click(screen.getByRole('button', { name: '确认发送' }))
  await screen.findByText(/正在排版/)
  await user.click(screen.getByRole('button', { name: '取消' }))
  await cancelled
  expect(rendering?.aborted).toBe(true)
  expect(await resolveAttachments(parts)).toEqual([original])
})

function readDocument(args: unknown) {
  const { data, extract } = args as { data: string; extract: boolean }
  if (data !== original.data) throw new Error('DOCX 文件损坏')
  return extract ? text : ''
}

test('DOCX 拖入和发送保留原件，正文提示仅在新草稿中出现一次', async () => {
  mockIPC((command, args) => {
    if (command === 'docx_read') return readDocument(args)
    throw new Error(command)
  })
  const { getFilesFromDropEvent } = await import('@renderer/utils/input')
  const file = new File([new Uint8Array(bytes)], original.name, { type: 'application/zip' })
  const picked = await getFilesFromDropEvent({
    dataTransfer: { files: [file] }
  } as unknown as React.DragEvent<HTMLDivElement>)
  expect(picked[0]).toMatchObject({ type: 'document', ext: '.docx', size: bytes.length })
  const files = toComposerAttachments(picked)
  const parts = await buildFilePartsForAttachments(files)
  expect(parts[0].mediaType).toBe(DOCX_MIME)
  expect(await resolveAttachments(parts)).toEqual([original])
  await expect(readAttachment(new File(['invalid'], '损坏.docx'))).rejects.toThrow('损坏')
  const { AttachmentToolRuntime } = await import('@renderer/components/composer/tools/components/AttachmentButton')
  const { toast } = await import('@renderer/services/toast')
  const control = (
    <AttachmentToolRuntime
      files={files}
      launcher={{ registerLaunchers: () => () => {} }}
      couldAddImageFile
      extensions={['.docx']}
      setFiles={() => {}}
    />
  )
  const pane = render(control)
  expect(toast.getToastQueue().toasts.at(-1)).toMatchObject({
    title: 'DOCX 默认只发送正文',
    description: expect.stringContaining('原件留在本机')
  })
  toast.closeAll()
  pane.unmount()
  render(control)
  expect(toast.getToastQueue().toasts).toHaveLength(0)
})

test('旧资料点击 DOCX 只展示提取文字，关闭后不保留正文', async () => {
  mockIPC((command, args) => {
    if (command === 'legacy_assistants') return { data: [] }
    if (command === 'legacy_topics') return { data: [{ id: 'topic', name: '方格覆盖' }] }
    if (command === 'legacy_messages')
      return {
        data: {
          branches: [],
          total: 1,
          pages: 1,
          messages: [
            {
              id: 'question',
              role: 'user',
              status: 'success',
              createdAt: 1,
              parts: [{ kind: 'attachment', index: 0, name: original.name }]
            }
          ]
        }
      }
    if (command === 'legacy_attachment') return original
    if (command === 'docx_read') return readDocument(args)
    throw new Error(command)
  })
  const { Legacy } = await import('../../src/legacy/Legacy')
  const user = userEvent.setup()
  const { container } = render(<Legacy />)
  await user.click(await screen.findByRole('button', { name: '方格覆盖' }))
  const doc = await screen.findByRole('button', { name: original.name })
  await user.click(doc)
  await waitFor(() => expect(container.querySelector('pre')?.textContent).toBe(text))
  expect(container.querySelector('a[href],image,img,iframe')).toBeNull()
  await user.click(doc)
  expect(container.querySelector('pre')).toBeNull()
})

test('已保存 DOCX 预览与另存为使用原始字节，编辑沿用同一附件', async () => {
  const saves: unknown[] = []
  mockIPC((command, args) => {
    if (command === 'file_index')
      return [{ ...original, createdAt: 1, size: bytes.length, messageId: 'docx', index: 0 }]
    if (command === 'file_attachment') return original
    if (command === 'docx_read') return readDocument(args)
    if (command === 'file_save') {
      saves.push(args)
      return null
    }
    throw new Error(command)
  })
  const parts = fileParts({ id: 'docx', attachments: [original], createdAt: 1 })
  const id = readCherryMeta(parts[0])?.fileEntryId
  if (!id) throw new Error('已保存的 DOCX 缺少文件条目')
  const item = get({ kind: 'entry', entryId: id })!
  const file = await entry(item)
  expect(file).toMatchObject({ name: '方格', ext: 'docx', size: bytes.length })
  const path = AbsoluteFilePathSchema.parse(item.path)
  const handle = createFilePathHandle(path)
  const metadata = await ipcApi.request('file.get_metadata', handle)
  if (metadata?.kind !== 'file') throw new Error('未找到 DOCX')
  expect(metadata.mime).toBe(DOCX_MIME)
  expect(await window.api.fs.readText(path)).toBe(text)
  const { createElectronPreviewSource } = await import('@renderer/components/FilePreview/electronPreviewSource')
  const preview = await createElectronPreviewSource(path, original.name, metadata).open()
  expect(await preview.readRange(0, bytes.length)).toEqual(new Uint8Array(bytes))
  await preview.close()
  expect(await resolveAttachments(parts)).toEqual([original])
  const { PopupHost } = await import('@renderer/components/PopupHost')
  const { useMessageLeafCapabilities } =
    await import('@renderer/components/chat/messages/hooks/useMessageLeafCapabilities')
  const user = userEvent.setup()
  render(<PopupHost />)
  const hook = renderHook(() => useMessageLeafCapabilities({ partsByMessageId: {} }))
  await act(async () => {
    await hook.result.current.previewFile?.({ handle: { kind: 'entry', entryId: id }, name: file.name, ext: 'docx' })
  })
  await screen.findByRole('dialog', { name: '预览' })
  await user.click(await screen.findByRole('button', { name: '另存为' }))
  expect(saves).toEqual([{ name: original.name, data: original.data }])
})
