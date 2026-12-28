// @vitest-environment jsdom
import { Blob as LocalBlob, File as LocalFile } from 'node:buffer'

import { createCanvas, loadImage } from '@napi-rs/canvas'
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import JSZip from 'jszip'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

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
      if (data.input.action === 'attachmentTargets')
        return [
          { id: 'system_default', kind: 'system_default' },
          { id: 'file_manager', kind: 'file_manager' },
          { id: 'native:editor', kind: 'application', name: '编辑器' }
        ]
      if (data.input.action === 'openAttachment') {
        if (data.input.target !== 'native:editor') throw new Error('此打开方式不可用。')
        return
      }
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
afterEach(() => {
  clearMocks()
  vi.unstubAllGlobals()
})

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
  expect(parsed.getElementsByTagName('m:oMath')[0].textContent).toBe('7')
  const body = parsed.documentElement.textContent
  for (const text of ['覆盖结果', '最小值', '4.', '5.', 'for i in range(120):', '    print(i)', '图片说明'])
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
  const file = stage(new LocalFile(['hello'], '内容.md', { type: 'text/markdown' }) as unknown as File)
  const target = { targetPath: file.path, pathKind: 'file' as const }
  const result = await ipcApi.request('external_app.target.list', target)
  expect(result.targets.map((item) => item.kind)).toEqual(['system_default', 'file_manager', 'application'])
  await expect(ipcApi.request('external_app.target.open', { ...target, targetId: 'native:arbitrary' })).rejects.toThrow(
    '不可用'
  )
  await ipcApi.request('external_app.target.open', { ...target, targetId: 'native:editor' })
  expect(actions.at(-1)).toMatchObject({
    action: 'openAttachment',
    file: { mime: 'text/plain', data: 'hello' },
    target: 'native:editor'
  })
  expect(actions.at(-1)).not.toHaveProperty('path')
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

async function documentParts(markdown: string) {
  await ipcApi.request('export.word.from_markdown', { fileName: '研究', markdown })
  const zip = await JSZip.loadAsync(decode(saved.at(-1)!.data))
  const xml = await zip.file('word/document.xml')!.async('text')
  const doc = new DOMParser().parseFromString(xml, 'application/xml')
  expect(doc.getElementsByTagName('parsererror')).toHaveLength(0)
  return { zip, doc }
}

it('preserves nested Office Math structures and keeps invalid formulas and verbatim code readable', async () => {
  const { doc } = await documentParts(
    [
      '行内 $x_i^2+\\frac{a}{\\sqrt{b}}$。',
      '\\(A=\\begin{pmatrix}1&2\\\\3&4\\end{pmatrix}\\)',
      '$$\n\\sum_{i=1}^{n}i = \\frac{n(n+1)}{2}\n$$',
      '\\[\\hat{v}=\\sqrt[3]{8}\\]',
      '$$a^2+b^2=c^2$$',
      '脚本 \u0060$x$\u0060 和错误 $\\undefinedControl{z}$',
      '~~~js\nconst formula = "$n$"\n~~~'
    ].join('\n\n')
  )
  const count = (tag: string) =>
    doc.getElementsByTagNameNS('http://schemas.openxmlformats.org/officeDocument/2006/math', tag).length
  expect(count('oMath')).toBe(5)
  expect(count('f')).toBe(2)
  expect(count('sSubSup')).toBe(1)
  expect(count('rad')).toBe(2)
  expect(count('mr')).toBe(2)
  expect(count('acc')).toBe(1)
  for (const literal of ['$x$', '$\\undefinedControl{z}$', '"$n$"'])
    expect(doc.documentElement.textContent).toContain(literal)
})

it('embeds actual bytes from managed and inline images and never fetches a URL or arbitrary local file', async () => {
  const make = (fill: string) => {
    const canvas = createCanvas(9, 5)
    const ctx = canvas.getContext('2d')
    ctx.fillStyle = fill
    ctx.fillRect(0, 0, 9, 5)
    return canvas.toBuffer('image/png')
  }
  const red = make('red'),
    blue = make('blue')
  const noFetch = vi.fn(() => {
    throw new Error('unexpected resource access')
  })
  vi.stubGlobal('fetch', noFetch)
  vi.stubGlobal('Blob', LocalBlob)
  vi.stubGlobal('createImageBitmap', async (blob: LocalBlob) => {
    const { width, height } = await loadImage(Buffer.from(await blob.arrayBuffer()))
    return { width, height, close() {} }
  })
  const file = stage(new LocalFile([red], '曲线 图.png', { type: 'image/png' }) as unknown as File)
  const { zip, doc } = await documentParts(
    [
      '![红色](<file://' + encodeURI(file.path) + '>)',
      '![蓝色](data:image/png;base64,' + blue.toString('base64') + ')',
      '![仅保留说明](https://remote.invalid/image.png)',
      '![未授权路径](file:///unauthorized/unknown.png)'
    ].join('\n\n')
  )
  expect(doc.getElementsByTagName('w:drawing')).toHaveLength(2)
  const media = await Promise.all(zip.file(/^word\/media\/.+\.png$/).map((f) => f.async('nodebuffer')))
  expect(media).toHaveLength(2)
  expect(media.some((b) => b.equals(red))).toBe(true)
  expect(media.some((b) => b.equals(blue))).toBe(true)
  expect(doc.documentElement.textContent).toContain('仅保留说明')
  expect(doc.documentElement.textContent).toContain('未授权路径')
  expect(noFetch).not.toHaveBeenCalled()
})

it('converts a WebP to a decodable PNG for Word while preserving the aspect ratio', async () => {
  const source = createCanvas(1200, 30)
  const ctx = source.getContext('2d')
  ctx.fillStyle = 'red'
  ctx.fillRect(0, 0, 1200, 30)
  vi.stubGlobal('Blob', LocalBlob)
  vi.stubGlobal('createImageBitmap', async (blob: LocalBlob) => {
    const image = await loadImage(Buffer.from(await blob.arrayBuffer()))
    return Object.assign(image, { close() {} })
  })
  vi.stubGlobal(
    'OffscreenCanvas',
    class {
      private canvas
      constructor(width: number, height: number) {
        this.canvas = createCanvas(width, height)
      }
      getContext() {
        return this.canvas.getContext('2d')
      }
      convertToBlob() {
        return new LocalBlob([this.canvas.toBuffer('image/png')])
      }
    }
  )
  const webp = source.toBuffer('image/webp').toString('base64')
  const { zip, doc } = await documentParts('![等比](data:image/webp;base64,' + webp + ')')
  const media = zip.file(/^word\/media\/.+\.png$/)
  expect(media).toHaveLength(1)
  const image = await loadImage(await media[0].async('nodebuffer'))
  expect([image.width, image.height]).toEqual([1200, 30])
  const extent = doc.getElementsByTagName('wp:extent')[0]
  expect(Number(extent.getAttribute('cx'))).toBe(600 * 9525)
  expect(Number(extent.getAttribute('cy'))).toBe(15 * 9525)
})
