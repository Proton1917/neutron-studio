// @vitest-environment jsdom
import { File as NodeFile } from 'node:buffer'

import { afterEach, beforeAll, beforeEach, expect, test, vi } from 'vitest'

import { ipcApi } from '@renderer/ipc'
import { buildFilePartsForAttachments } from '@renderer/utils/file/buildFileParts'
import { toComposerAttachments } from '@renderer/utils/message/composerAttachment'
import { AbsoluteFilePathSchema } from '@shared/types/file'
import { createFilePathHandle } from '@shared/utils/file'

import { createBridge } from '../runtime'
import { fileParts, install, releaseSentAttachments, resolveAttachments } from './index'
import { forget, lookup, previewUrl, stage } from './registry'

beforeEach(() => {
  vi.stubGlobal('File', NodeFile)
})
afterEach(() => {
  vi.unstubAllGlobals()
})

beforeAll(() => {
  const { bridge } = createBridge()
  install(bridge)
})

test('原输入框将同名文件转成独立条目，按插入顺序保留 UTF-8 与换行，已提交的句柄不能重发', async () => {
  const source = new File(['甲行\n乙行\n'], '甲 1#.txt', { type: 'text/plain' })
  const { getFilesFromDropEvent } = await import('@renderer/utils/input')
  const metadata = await getFilesFromDropEvent({
    dataTransfer: { files: [source, new File(['附件二'], source.name)] }
  } as unknown as React.DragEvent<HTMLDivElement>)
  const [path, second] = metadata.map((file) => file.path)
  expect(second).not.toBe(path)
  const parts = await buildFilePartsForAttachments(toComposerAttachments(metadata))
  expect(await resolveAttachments(parts)).toEqual([
    { name: source.name, mime: 'text/plain', data: '甲行\n乙行\n' },
    { name: source.name, mime: 'text/plain', data: '附件二' }
  ])
  expect(await window.api.fs.readText(parts[0].url)).toBe('甲行\n乙行\n')
  const handle = createFilePathHandle(AbsoluteFilePathSchema.parse(path))
  const result = await ipcApi.request('file.read', { handle, options: { mode: 'range', offset: 7, length: 6 } })
  expect(result.version.size).toBe(14)
  expect(new TextDecoder().decode(result.content)).toBe('乙行')
  releaseSentAttachments(parts)
  await expect(resolveAttachments(parts)).rejects.toThrow('不可用')
})

test('只允许受管稿件写入；拖入路径文字、未知 URL 和伪装的图片都不能读取或发送', async () => {
  const temp = await window.api.file.createTempFile('pasted_text.txt')
  await window.api.file.write(temp, '中文草稿')
  expect(await window.api.fs.readText(temp)).toBe('中文草稿')
  await expect(window.api.fs.readText(temp + '/../../other')).rejects.toThrow()
  expect(await window.api.file.get('/not-selected.txt')).toBeNull()
  const readOnly = window.api.file.getPathForFile(new File(['原文'], '只读.txt'))
  await expect(window.api.file.write(readOnly, '写入')).rejects.toThrow('只读')
  expect(await window.api.fs.readText(readOnly)).toBe('原文')
  await expect(
    resolveAttachments([{ type: 'file', mediaType: 'image/png', url: 'https://example.invalid/p.png' }])
  ).rejects.toThrow()
  const image = new File(['not an image'], '02.png')
  const picked = await window.api.file.get(window.api.file.getPathForFile(image))
  await expect(buildFilePartsForAttachments(toComposerAttachments([picked!]))).rejects.toThrow('图片')
})

test('消息投影不把图片数据塞进 DOM，重复切换分支仍指向同一条目', () => {
  const message = {
    id: 'sample',
    createdAt: 100,
    attachments: [
      { name: '01.txt', mime: 'text/plain', data: '' },
      { name: '02.png', mime: 'image/png', data: '' }
    ]
  }
  const parts = fileParts(message)
  expect(parts[1].url).toBe('rsfile://localhost/sample/1')
  const image = lookup(parts[1].url)!
  expect(previewUrl(image.path)).toBe(parts[1].url)
  expect(lookup(parts[0].url)).toBeUndefined()
  expect(lookup(parts[1].url + '/extra')).toBeUndefined()
  expect(fileParts(message)).toEqual(parts)
  expect(fileParts({ ...message, id: 'another' })[1].providerMetadata).not.toEqual(parts[1].providerMetadata)
  const [extracted] = fileParts({
    ...message,
    id: 'converted',
    attachments: [{ name: '03.pdf', mime: 'text/plain', data: '' }]
  })
  expect(extracted.filename).toBe('03.pdf.txt')
})

test('拖入草稿的图片复用本地预览，丢弃后不能继续读取旧地址', async () => {
  const { URL: NodeURL } = await import('node:url')
  const file = stage(new File(['draft'], '照片.png', { type: 'image/png' }))
  vi.stubGlobal('URL', NodeURL)
  const url = previewUrl(file.path)!
  expect(url).toMatch(/^blob:/)
  expect(previewUrl(file.path)).toBe(url)
  expect(await (await fetch(url)).text()).toBe('draft')
  forget(file.id)
  expect(previewUrl(file.path)).toBeUndefined()
  await expect(fetch(url)).rejects.toThrow()
})

test('PDF 字体名称中的路径不会被用来访问未打包的本机文件', async () => {
  await expect(ipcApi.request('pdfjs.resource.read', { kind: 'cmap', name: '../unknown' })).rejects.toThrow('名称无效')
  await expect(ipcApi.request('pdfjs.resource.read', { kind: 'standard_font', name: 'none.ttf' })).rejects.toThrow(
    '未找到'
  )
})

test('文件预览丢弃旧版本，激活后只收到同一条目的变动，关闭后不再接收', async () => {
  const path = await window.api.file.createTempFile('稿件.txt')
  const handle = createFilePathHandle(AbsoluteFilePathSchema.parse(path))
  const first = await ipcApi.request('file.observe.open', { handle })
  await window.api.file.write(path, '甲')
  expect(await ipcApi.request('file.observe.activate', first)).toBe(false)
  await ipcApi.request('file.observe.close', { subscriptionId: first.subscriptionId })
  const next = await ipcApi.request('file.observe.open', { handle })
  const seen: number[] = []
  const off = ipcApi.on('file.observe.changed', (event) => {
    if (event.subscriptionId === next.subscriptionId) seen.push(event.revision)
  })
  expect(await ipcApi.request('file.observe.activate', next)).toBe(true)
  await window.api.file.write(path, '乙')
  await window.api.file.write(await window.api.file.createTempFile('其他.txt'), '丙')
  await ipcApi.request('file.observe.close', { subscriptionId: next.subscriptionId })
  await window.api.file.write(path, '丁')
  off()
  expect(seen).toEqual([1])
})
