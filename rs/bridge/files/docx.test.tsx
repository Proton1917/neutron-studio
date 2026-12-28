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
import { install as installPreferences } from '../preferences'
import { createBridge } from '../runtime'
import { fileParts, install, resolveAttachments } from './index'
import { entry, get } from './registry'

const bytes = readFileSync(resolve(import.meta.dirname, '../../tests/compare/fixtures/04.docx'))
const original = { name: '方格.DOCX', mime: DOCX_MIME, data: bytes.toString('base64') }
const text = '方格覆盖\n排列数\t120\n5!=120'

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
  vi.unstubAllGlobals()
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
    title: 'DOCX 仅将正文发送给模型',
    description: expect.stringContaining('不发送嵌入的图片')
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
