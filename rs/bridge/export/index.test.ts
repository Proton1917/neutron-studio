// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import JSZip from 'jszip'
import { afterEach, beforeEach, expect, it } from 'vitest'

import { ipcApi } from '@renderer/ipc'

import { install as installFiles } from '../files'
import { decode, stage } from '../files/registry'
import { createBridge } from '../runtime'
import { install } from './index'

const saved: { name: string; data: string }[] = []
const actions: Record<string, unknown>[] = []
let cancelled = false
beforeEach(() => {
  saved.length = 0
  actions.length = 0
  cancelled = false
  mockIPC((name, args) => {
    const data = args as Record<string, any>
    if (name === 'file_save') {
      saved.push({ name: data.name, data: data.data })
      return cancelled ? null : data.name
    }
    if (name === 'export_action') {
      actions.push(data.input)
      if (data.input.action === 'vaults') return []
      if (data.input.action === 'chooseVault') return null
      if (data.input.action === 'writeNote') throw new Error('未授权')
      if (data.input.action === 'writeMarkdown' || data.input.action === 'makeAssets') return
      throw new Error('不应打开外部文件')
    }
    throw new Error(name)
  })
  const { bridge } = createBridge()
  install(bridge)
})

it('sends the configured Markdown path and its image bytes through the restricted native writer', async () => {
  const { bridge } = createBridge()
  installFiles(bridge)
  install(bridge)
  const folder = '/selected/assets'
  const image = folder + '/img-264d2b3e-90cd-4dbb-aa7d-31b0c57ef57f.png'
  await window.api.file.write('/selected/记录.md', '# 研究')
  await window.api.file.mkdir(folder)
  await window.api.file.write(image, new Uint8Array([1, 2, 3]))
  expect(actions).toEqual([
    { action: 'writeMarkdown', path: '/selected/记录.md', data: expect.any(String) },
    { action: 'makeAssets', path: folder },
    { action: 'writeMarkdown', path: image, data: 'AQID' }
  ])
  expect(new TextDecoder().decode(decode(String(actions[0].data)))).toBe('# 研究')
})
afterEach(() => clearMocks())

it('produces an editable Word document with headings, code, lists, table rows and only explicit web links', async () => {
  const markdown = [
    '## 覆盖结果',
    '**最小值** $7$，见[示例](https://example.invalid/reference)。',
    '4. 第一个\n5. 第二个',
    '|列一|列二|\n|---|---|\n|甲|乙|',
    '~~~python\nfor i in range(120):\n    print(i)\n~~~',
    '![图片说明](https://example.invalid/image.png)'
  ].join('\n\n')
  expect(await ipcApi.request('export.word.from_markdown', { fileName: '../测试.docx', markdown })).toBe(true)
  expect(saved[0].name).toBe('测试.docx')
  const zip = await JSZip.loadAsync(decode(saved[0].data))
  const xml = await zip.file('word/document.xml')!.async('text')
  const parsed = new DOMParser().parseFromString(xml, 'application/xml')
  expect(parsed.getElementsByTagName('parsererror')).toHaveLength(0)
  expect(parsed.getElementsByTagName('w:tr')).toHaveLength(2)
  expect(parsed.getElementsByTagName('w:b').length).toBeGreaterThan(0)
  expect(xml).toContain('Heading2')
  const body = parsed.documentElement.textContent
  for (const text of ['覆盖结果', '最小值', '$7$', '4.', '5.', 'for i in range(120):', '    print(i)', '图片说明'])
    expect(body).toContain(text)
  const links = await zip.file('word/_rels/document.xml.rels')!.async('text')
  expect(links).toContain('https://example.invalid/reference')
  expect(links).not.toContain('image.png')
})

it('reports cancellation and preserves a valid UTF-8 suffix for long titles', async () => {
  cancelled = true
  expect(await ipcApi.request('export.word.from_markdown', { fileName: '数学'.repeat(90), markdown: '正文' })).toBe(
    false
  )
  expect(saved[0].name.endsWith('.docx')).toBe(true)
  expect(new TextEncoder().encode(saved[0].name).length).toBeLessThanOrEqual(255)
})

it('only offers the supported preview handlers for an application file handle', async () => {
  const file = stage(new File(['hello'], '内容.md', { type: 'text/markdown' }))
  const target = { targetPath: file.path, pathKind: 'file' as const }
  const result = await ipcApi.request('external_app.target.list', target)
  expect(result.targets.map((item) => item.kind)).toEqual(['system_default', 'file_manager'])
  await expect(ipcApi.request('external_app.target.open', { ...target, targetId: 'native:arbitrary' })).rejects.toThrow(
    '不可用'
  )
  expect(actions).toHaveLength(0)
})

it('never launches a picker while reading the authorized vault list and never masks a rejected note write', async () => {
  expect(await ipcApi.request('export.obsidian.get_vaults')).toEqual([])
  expect(actions).toEqual([{ action: 'vaults' }])
  expect(await window.electron.ipcRenderer.invoke('export:choose-vault')).toBeNull()
  const note = {
    vault: 'Notes',
    title: '正文',
    processingMethod: '1',
    destination: { type: 'markdown', path: '文章/已有.md' },
    content: '追加内容'
  }
  await expect(window.electron.ipcRenderer.invoke('export:obsidian', note)).rejects.toThrow('未授权')
  expect(actions.at(-1)).toEqual({
    action: 'writeNote',
    name: 'Notes',
    path: '文章/已有.md',
    content: '追加内容',
    method: '1'
  })
})
