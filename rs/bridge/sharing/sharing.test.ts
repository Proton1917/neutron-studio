// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import {
  COMPOSER_CLIPBOARD_FRAGMENT_MIME,
  createComposerClipboardFragment,
  readComposerClipboardFragmentFromSessionCache,
  writeComposerRichClipboardContent
} from '@renderer/utils/message/composerClipboard'

import { createBridge } from '../runtime'
import { install } from './index'

const capture = vi.hoisted(() => ({
  image:
    'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLttAAAAABJRU5ErkJggg==',
  captured: [] as string[]
}))
vi.mock('@renderer/services/ExportService', () => ({
  exportService: {
    async captureScrollableAsDataUrl(ref: { current: HTMLElement }) {
      capture.captured.push(ref.current.textContent ?? '')
      return capture.image
    }
  }
}))

// Match WebKit's in-memory custom MIME behavior without a system pasteboard.
class LocalItem {
  static supports(type: string) {
    return type === 'text/plain' || type === 'text/html' || type === 'image/png'
  }
  constructor(private readonly values: Record<string, Blob | Promise<Blob>>) {}
  get types() {
    return Object.keys(this.values)
  }
  async getType(key: string) {
    return this.values[key]
  }
}

const written: unknown[] = []
const urls = new Map<string, Blob>()
beforeEach(() => {
  capture.captured = []
  written.length = 0
  vi.stubGlobal('ClipboardItem', LocalItem)
  Object.defineProperty(navigator, 'clipboard', { value: {}, configurable: true })
  Object.defineProperty(URL, 'createObjectURL', {
    value: (blob: Blob) => {
      urls.set('blob:local', blob)
      return 'blob:local'
    },
    configurable: true
  })
  Object.defineProperty(URL, 'revokeObjectURL', { value: (url: string) => urls.delete(url), configurable: true })
  mockIPC((command, input) => {
    if (command !== 'sharing_write') throw new Error(command)
    written.push(input)
    return null
  })
  install(createBridge().bridge)
})

afterEach(() => {
  window.dispatchEvent(new Event('pagehide'))
  window.getSelection()?.removeAllRanges()
  document.body.replaceChildren()
  urls.clear()
  clearMocks()
  vi.unstubAllGlobals()
})

test('原组件复制保留中文、换行、富文本和可恢复的编辑器片段', async () => {
  const text = '核对公式\n$x$'
  const html = '<b>核对公式</b><br>$x$'
  const fragment = createComposerClipboardFragment([{ type: 'text', text }])
  await writeComposerRichClipboardContent({
    plainText: text,
    html,
    customFormats: { [COMPOSER_CLIPBOARD_FRAGMENT_MIME]: fragment }
  })
  expect(written).toEqual([{ data: { kind: 'text', text, html, fragment } }])
  expect(readComposerClipboardFragmentFromSessionCache(text)?.segments).toEqual([{ type: 'text', text }])
  expect(readComposerClipboardFragmentFromSessionCache('其他内容')).toBeNull()
})

test('原格式兼容延迟生成的 PNG，拒绝无效类型并把写入失败传回调用方', async () => {
  const { dataUrlToBlob } = await import('@renderer/utils/image')
  await navigator.clipboard.write([new ClipboardItem({ 'image/png': Promise.resolve(dataUrlToBlob(capture.image)) })])
  expect(written).toEqual([{ data: { kind: 'image', png: capture.image.split(',')[1] } }])
  await expect(navigator.clipboard.write([new ClipboardItem({ 'application/xml': new Blob() })])).rejects.toThrow()
  expect(written).toHaveLength(1)
  mockIPC(() => {
    throw new Error('写入失败')
  })
  await expect(navigator.clipboard.writeText('未复制')).rejects.toThrow('写入失败')
})

function selectMessage() {
  const context = document.createElement('aside')
  context.textContent = '外部文字'
  const answer = document.createElement('div')
  answer.dataset.ui = 'chat.message'
  answer.dataset.messageId = 'answer'
  answer.textContent = '最少矩形数是 7'
  document.body.append(context, answer)
  window.getSelection()!.selectAllChildren(answer)
  return { context, answer }
}

test('只发送选中的消息给当前输入框，匹配回执后立即释放图片', async () => {
  const api = window.api.ipcApi
  await api.request('chat.screenshot.target', { scopeKey: 'math' })
  selectMessage()
  let size = 0
  let pending = false
  api.on('chat.screenshot.attachment', (payload) => {
    const { scopeKey, imageUrl, deliveryId } = payload as { scopeKey: string; imageUrl: string; deliveryId: string }
    expect(scopeKey).toBe('math')
    size = urls.get(imageUrl)!.size
    void api.request('chat.screenshot.received', { deliveryId: 'other', accepted: false })
    pending = urls.has(imageUrl)
    void api.request('chat.screenshot.received', { deliveryId, accepted: true })
  })
  expect(await api.request('chat.screenshot.capture')).toMatchObject({ ok: true })
  expect(capture.captured).toEqual(['最少矩形数是 7'])
  expect(size).toBe(atob(capture.image.split(',')[1]).length)
  expect(pending).toBe(true)
  expect(urls.size).toBe(0)
  expect(written).toEqual([])
})

test('拒绝桌面和跨消息选择，切换话题后不把旧内容附到新草稿', async () => {
  const api = window.api.ipcApi
  await api.request('chat.screenshot.target', { scopeKey: 'math' })
  const { context, answer } = selectMessage()
  window.getSelection()!.setBaseAndExtent(context, 0, answer, 1)
  expect(await api.request('chat.screenshot.capture')).toMatchObject({ ok: false })
  expect(capture.captured).toEqual([])
  window.getSelection()!.selectAllChildren(answer)
  api.on('chat.screenshot.attachment', () => {
    void api.request('chat.screenshot.target', { scopeKey: 'other' })
  })
  expect(await api.request('chat.screenshot.capture')).toMatchObject({ ok: false })
  expect(urls.size).toBe(0)
})
